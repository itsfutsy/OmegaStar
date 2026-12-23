//! Rewriting a skill's page as the principles behind it (`rewrite_skill`). OmegaStar keeps the words behind the rules,
//! tests the rewrite against the page as it is (`crate::rewrite`), and puts it in: each employee's first on a card, before
//! and after, and every later one at once, since you can undo any of them.

use super::guarded::{combined, Base, Carried};
use super::*;
use crate::rewrite::{self, Asks, Draft, Folders, Past, Rewrite, Tested};
use std::collections::BTreeSet;

/// How often one tidy may have the same page tested, so a page that will not shorten does not use up the run.
const TRIES: u32 = 4;
/// A test ends before the tool call it runs in times out (`MCP_TOOL_TIMEOUT`).
const TEST_LIMIT: Duration = Duration::from_secs(13 * 60);
/// In a run's folder: what the tests it asked for tried, by `<skill>/<page>`.
const TESTS: &str = "rewrite-tests.json";
/// In the office folder while a test runs: the copies of a skill it works from. `Office::open` clears what a quit left.
pub(super) const SCRATCH: &str = "rewrites";
/// The file beside a card's Before and After that keeps the files the rewrite was made against (`Base`).
const BASE: &str = "base.json";

/// The model a rewrite is tested with: the office's default harness, as for the reply judge.
pub struct Model {
    harness: Harness,
    program: PathBuf,
    env: Vec<(String, String)>,
}

impl Asks for Model {
    async fn ask(&self, dir: &Path, prompt: &str, schema: &str) -> Result<Value> {
        match self.harness {
            Harness::Claude => claude::ask(&self.program, &self.env, dir, prompt, schema).await,
            Harness::Codex => codex::ask_model(&self.program, dir, prompt, schema).await,
        }
    }
}

/// What a run tried on one page: the situations, which stay good while the skill reads as it did then.
#[derive(serde::Serialize, serde::Deserialize)]
struct Tries {
    /// `skills::version` of the skill's files together.
    version: String,
    count: u32,
    past: Option<Past>,
    /// Whether the last try came out no worse than the page.
    passed: bool,
}

/// A folder of copies, gone when dropped.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The key of the card that puts `slug`'s rewritten page to you: one at a time.
fn topic(slug: &str) -> String {
    format!("skill-rewrite:{slug}")
}

/// How a skill's page is named to people: the skill, and the file when it is not its SKILL.md. Pure.
fn page_name(skill: &str, page: &str) -> String {
    if page == "SKILL.md" { skill.to_string() } else { format!("{skill} ({page})") }
}

/// `n` with a comma every three digits: "19,484". Pure.
fn grouped(n: usize) -> String {
    let digits = n.to_string();
    digits.char_indices().map(|(i, c)| if i > 0 && (digits.len() - i).is_multiple_of(3) { format!(",{c}") } else { c.to_string() }).collect()
}

/// The text files of the skill `skill` in `all`, by file. Pure.
fn files_of(all: &own_skills::Snapshot, skill: &str) -> BTreeMap<String, String> {
    all.iter().filter(|((s, _), _)| s == skill).map(|((_, f), t)| (f.clone(), t.clone())).collect()
}

/// Writes `files` under `dir`, by path.
fn write_all<'a>(dir: &Path, files: impl IntoIterator<Item = (&'a String, &'a String)>) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    for (file, text) in files {
        let path = dir.join(file);
        fs::create_dir_all(path.parent().unwrap_or(dir))?;
        fs::write(path, text)?;
    }
    Ok(())
}

impl Office {
    /// What tests a rewrite (`Model`), or why nothing can.
    pub fn tester(&self) -> Result<Model> {
        let settings = self.settings()?;
        let (program, name) = match settings.harness {
            Harness::Claude => (claude::locate(settings.claude_path.as_deref()), "Claude Code"),
            Harness::Codex => (codex::locate(settings.codex_path.as_deref()), "Codex"),
        };
        let program = program.ok_or_else(|| AppError::invalid(format!("{name} was not found, so no rewrite can be tested. Leave the page as it is.")))?;
        Ok(Model { harness: settings.harness, program, env: settings.proxy.env() })
    }

    /// `rewrite_skill`: the caller's page of a skill, rewritten as the principles behind it. Refused when it would lose
    /// something (`rewrite::draft`) or a test finds a situation it now gets wrong (`rewrite::test`); nothing changes
    /// then. One that passes goes to you on a card when you have not yet said yes to one of theirs, and in at once when
    /// you have. Only a tidy you have not approved asks for one, or a conversation with you.
    pub async fn rewrite_skill_tool(&self, asks: &impl Asks, caller_run: &str, caller: &Employee, args: &Value) -> Result<Value> {
        let run = self.run(caller_run)?;
        let tidies = matches!(run.kind, RunKind::Tidy { reason, .. } if reason != TidyReason::Approved);
        if !tidies && !run.kind.is_conversation() {
            return Err(AppError::invalid("rewrite_skill is only for a tidy run, or a conversation with the person you work for. Leave the page for your next tidy."));
        }
        let rw = asked(args)?;
        for file in std::iter::once(&rw.page).chain(rw.beside.keys()) {
            self.own_file(caller, &rw.skill, file)?;
        }
        let name = page_name(&rw.skill, &rw.page);
        let ceo = ceo_of(&self.db())?;
        self.may_rewrite(caller_run, caller, &rw, &ceo)?;
        let was = files_of(&own_skills::snapshot(&self.skills_dir(&caller.id)), &rw.skill);
        let limit = was.get(&rw.page).and_then(|t| crate::health::page_limit(&caller.slug, &rw.skill, &rw.page, t)).unwrap_or(crate::health::STEPS_CHARS);
        let draft = rewrite::draft(&was, limit, &rw).map_err(AppError::invalid)?;
        let tested = self.test_rewrite(asks, caller_run, caller, &rw, &was, &draft).await?;
        if !tested.lost.is_empty() {
            return Err(AppError::invalid(rewrite::lost_text(&tested)));
        }
        // While the test ran the run may have been stopped, another run of theirs may have put a page to you, and you may have said yes to one.
        if self.run(caller_run)?.state.is_finished() {
            return Err(AppError::conflict("this run has ended, so nothing was changed"));
        }
        let approved = self.may_rewrite(caller_run, caller, &rw, &ceo)?;
        let mut out = json!({
            "page": name, "was": was[&rw.page].chars().count(), "now": draft.files[&rw.page].chars().count(),
            "situations": tested.cases, "rightBefore": tested.was, "rightNow": tested.now, "rulesKeptWordForWord": draft.kept,
        });
        if approved {
            self.put_rewrite_in(caller_run, caller, &rw, &was, &draft)?;
            out["changed"] = true.into();
            out["note"] = format!("It is in. {ceo} can undo it, so name the page in your report and say nothing waits on them.").into();
        } else {
            let card = self.rewrite_card(caller, &rw, &was, &draft, &tested)?;
            self.withdraw(caller, &topic(&caller.slug), AnswerHow::Replaced, "", Some(caller_run))?;
            self.ask_card(caller_run, caller, card, false)?;
            out["proposed"] = true.into();
            out["note"] = format!("{ceo} sees the page before and after on a card. OmegaStar puts it in when they say yes, and from then on your rewrites go in once they pass. Do not write it yourself, and rewrite no other page until then.").into();
        }
        Ok(out)
    }

    /// Whether `e`'s rewrites go in without a card. Refused while their first, of another page than `rw`'s, waits for
    /// `ceo`, and when run `run_id` has no room for the card it needs.
    fn may_rewrite(&self, run_id: &str, e: &Employee, rw: &Rewrite, ceo: &str) -> Result<bool> {
        let approved = self.db().rewrites_approved(&e.id)?;
        if !approved {
            self.may_raise(run_id, &topic(&e.slug))?;
        }
        match self.waiting_rewrite(e)? {
            Some((skill, page)) if !approved && (&skill, &page) != (&rw.skill, &rw.page) => Err(AppError::conflict(format!(
                "Your first rewrite, of {}, still waits for {ceo}'s yes on a card. Rewrite no other page until they answer it.",
                page_name(&skill, &page)
            ))),
            _ => Ok(approved),
        }
    }

    /// The (skill, page) of `e`'s rewrite that waits on a card, if one does.
    pub(super) fn waiting_rewrite(&self, e: &Employee) -> Result<Option<(String, String)>> {
        Ok(self.own_pending(e, &topic(&e.slug))?.into_iter().find_map(|c| match c.proposal {
            Some(Proposal::Skill { skill, page, .. }) => Some((skill, page)),
            _ => None,
        }))
    }

    /// How many pages of `e`'s hold more than they may (`health::page_limit`) and no tidy decided about.
    pub(super) fn pages_to_rewrite(&self, e: &Employee) -> Result<usize> {
        let texts = own_skills::snapshot(&self.skills_dir(&e.id));
        let page = |f: &HealthFinding| {
            let at = f.skill.clone().zip(f.file.clone());
            at.and_then(|at| crate::health::page_limit(&e.slug, &at.0, &at.1, texts.get(&at)?)).is_some()
        };
        Ok(self.skill_health(&e.id)?.findings.iter().filter(|f| f.kind == HealthKind::TooLong && page(f)).count())
    }

    /// Tests `draft` against `was` in copies of the skill, at most `TRIES` times a run for one page.
    async fn test_rewrite(&self, asks: &impl Asks, run_id: &str, e: &Employee, rw: &Rewrite, was: &BTreeMap<String, String>, draft: &Draft) -> Result<Tested> {
        let key = format!("{}/{}", rw.skill, rw.page);
        let version = skills::version(&serde_json::to_string(was)?);
        let (count, past, passed) = match self.tries(run_id).remove(&key) {
            Some(t) if t.version == version => (t.count, t.past, t.passed),
            Some(t) => (t.count, None, t.passed),
            None => (0, None, false),
        };
        if count >= TRIES {
            let then = if passed { "and the last version passed. Rewrite it no further in this run." } else { "and still came out worse. Leave it as it is, and say in your report which situations it lost." };
            return Err(AppError::invalid(format!("{} was tested {TRIES} times in this run {then}", page_name(&rw.skill, &rw.page))));
        }
        let scratch = Scratch(self.0.data_dir.join(SCRATCH).join(uuid::Uuid::new_v4().to_string()));
        // Neutral names: whoever answers never learns which version they work from.
        let (a, b, empty) = (scratch.0.join("a"), scratch.0.join("b"), scratch.0.join("c"));
        write_all(&a, was)?;
        write_all(&b, was.iter().filter(|(f, _)| !draft.files.contains_key(*f)).chain(&draft.files))?;
        fs::create_dir_all(&empty)?;
        let who = if e.title.trim().is_empty() { e.name.clone() } else { format!("{}, {}", e.name, claude::one_line(&e.title)) };
        let done = tokio::time::timeout(TEST_LIMIT, rewrite::test(asks, &who, &rw.page, Folders { was: &a, now: &b, empty: &empty }, &draft.moved, past)).await;
        let failed = |why: &str| AppError::internal(format!("The rewrite could not be tested, so nothing was changed: {why}. Try once more, and otherwise leave the page for your next tidy."));
        let (past, tested) = done.map_err(|_| failed("it took too long"))?.map_err(|e| failed(&e.message))?;
        let mut tries = self.tries(run_id);
        tries.insert(key, Tries { version, count: count + 1, past: Some(past), passed: tested.lost.is_empty() });
        fs::create_dir_all(self.run_dir(run_id))?;
        fs::write(self.run_dir(run_id).join(TESTS), serde_json::to_string(&tries)?)?;
        Ok(tested)
    }

    /// What run `run_id` had tested, by `<skill>/<page>`.
    fn tries(&self, run_id: &str) -> BTreeMap<String, Tries> {
        fs::read_to_string(self.run_dir(run_id).join(TESTS)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    /// The (skill, page) of every rewrite run `run_id` had tested, and whether its last try passed.
    pub(super) fn rewrites_tested(&self, run_id: &str) -> BTreeMap<(String, String), bool> {
        self.tries(run_id).into_iter().filter_map(|(k, t)| k.split_once('/').map(|(s, p)| ((s.to_string(), p.to_string()), t.passed))).collect()
    }

    /// Holds each of `files` in the employee's skill (`Inner::skill_files`), always in the same order so two that hold
    /// several never wait on each other, and once for names that differ only in case, which are one file to it. Take them
    /// before the store.
    fn hold_all(&self, employee_id: &str, skill: &str, files: BTreeSet<String>) -> Result<Vec<skills::FileLock<'_>>> {
        let dir = self.employee_dir(employee_id);
        let files: BTreeSet<String> = files.iter().map(|f| f.to_lowercase()).collect();
        files.iter().map(|f| Ok(self.0.skill_files.hold(&own_skills::recorded_path(&dir, skill, f)?, || ()))).collect()
    }

    /// Whether writing `texts` would leave a rule of the page, as it is now, in none of the skill's files (`now`), as when
    /// the file that also held it changed since the rewrite was made. Pure.
    fn loses_rule(page: &str, mut now: BTreeMap<String, String>, texts: &[(String, String)]) -> bool {
        let was = now.get(page).cloned().unwrap_or_default();
        now.extend(texts.iter().cloned());
        !rewrite::rules_lost(&was, &now.into_values().collect::<Vec<_>>()).is_empty()
    }

    /// Holds the files the card at `index` of run `run_id` would put in, when it proposes a rewritten page, so no edit
    /// of theirs lands between `carry_rewrite` reading and writing them. Empty for any other card.
    pub(super) fn hold_rewrite(&self, run_id: &str, index: usize) -> Result<Vec<skills::FileLock<'_>>> {
        let run = self.run(run_id)?;
        match run.cards.get(index).and_then(|c| c.proposal.as_ref()) {
            Some(Proposal::Skill { skill, page, files, .. }) => self.hold_all(&run.employee_id, skill, files.iter().chain([page]).cloned().collect()),
            _ => Ok(vec![]),
        }
    }

    /// Puts `draft` of `rw` in place of `was` in the caller's skill, all its files together, as the run's own change.
    /// Refused when one of them changed meanwhile, or another file no longer holds a rule it counted on.
    fn put_rewrite_in(&self, run_id: &str, e: &Employee, rw: &Rewrite, was: &BTreeMap<String, String>, draft: &Draft) -> Result<()> {
        let (dir, skill) = (self.employee_dir(&e.id), &rw.skill);
        let _files = self.hold_all(&e.id, skill, draft.files.keys().cloned().collect())?;
        let db = self.db();
        for file in draft.files.keys() {
            if fs::read_to_string(own_skills::recorded_path(&dir, skill, file)?).ok().as_ref() != was.get(file) {
                return Err(AppError::conflict(format!("{skill}/{file} changed while the rewrite was tested, so nothing was changed. Read it again, carry the change into your rewrite, and call this again.")));
            }
        }
        let texts: Vec<(String, String)> = draft.files.clone().into_iter().collect();
        if Self::loses_rule(&rw.page, files_of(&own_skills::snapshot(&self.skills_dir(&e.id)), skill), &texts) {
            return Err(AppError::conflict(format!("A file of {skill} that also held one of the page's rules changed while the rewrite was tested, so nothing was changed. Call this again and OmegaStar keeps that rule too.")));
        }
        self.record_together(&db, &e.id, skill, Some(run_id), &texts)
    }

    /// The card that puts the employee's first rewrite to you: the page as it is and as it would be, side by side, what
    /// the test found, and what goes beside it. Saved in one folder, which an earlier one leaves (`Base::id`).
    fn rewrite_card(&self, e: &Employee, rw: &Rewrite, was: &BTreeMap<String, String>, draft: &Draft, tested: &Tested) -> Result<Card> {
        let dir = self.employee_dir(&e.id).join("workspace").join("proposals").join("skill");
        if dir.exists() {
            fs::remove_dir_all(&dir)?;
        }
        let others: BTreeMap<&String, &String> = draft.files.iter().filter(|(f, _)| **f != rw.page).collect();
        write_all(&dir.join("beside"), others.iter().map(|(f, t)| (*f, *t)))?;
        let (before, after) = (dir.join("before.md"), dir.join("after.md"));
        fs::write(&before, &was[&rw.page])?;
        fs::write(&after, &draft.files[&rw.page])?;
        let id = uuid::Uuid::new_v4().to_string();
        let files = draft.files.keys().map(|f| (f.clone(), was.get(f).cloned())).collect();
        fs::write(dir.join(BASE), serde_json::to_string(&Base { id: id.clone(), files })?)?;

        let size = |t: &str| grouped(t.chars().count());
        let first = e.name.split_whitespace().next().unwrap_or(&e.name);
        let why = format!(
            "{} characters become {}. Tried on {} situations, it got {} right and the page now got {}. After a yes, {first}'s later rewrites go in without asking, once they pass the same test. You can undo any of them.",
            size(&was[&rw.page]), size(&draft.files[&rw.page]), tested.cases, tested.now, tested.was
        );
        let message = claude::clip(&format!("Use {first}'s shorter {} page?", page_name(&rw.skill, &rw.page)), 80);
        let mut card = Card::new(&message, Some(why), Some(topic(&e.slug)), CardAsk::Choices { choices: vec!["Use it".into()], recommended: 0, details: vec![] });
        let full = |p: &Path| -> Result<String> { Ok(fs::canonicalize(p)?.to_string_lossy().into_owned()) };
        card.files = vec![LabelledFile { label: "Before".into(), path: full(&before)? }, LabelledFile { label: "After".into(), path: full(&after)? }];
        let beside: Vec<String> = others
            .iter()
            .map(|(file, text)| {
                let added = text.chars().count().saturating_sub(was.get(*file).map_or(0, |t| t.chars().count()));
                let rules = if *file == rewrite::EXAMPLES && draft.kept > 0 { format!("{} {} word for word, ", draft.kept, if draft.kept == 1 { "rule" } else { "rules" }) } else { String::new() };
                format!("- `{file}`: {rules}{} characters more", grouped(added))
            })
            .collect();
        if !beside.is_empty() {
            card.brief.push(BriefRow { label: "Kept beside it".into(), text: beside.join("\n"), shows: None });
        }
        if !rw.left_out.is_empty() {
            let left: Vec<String> = rw.left_out.iter().map(|d| format!("- `{}`", claude::clip(&claude::one_line(d).replace('`', ""), 160))).collect();
            card.brief.push(BriefRow { label: "Left out".into(), text: left.join("\n"), shows: None });
        }
        card.proposal = Some(Proposal::Skill { skill: rw.skill.clone(), page: rw.page.clone(), files: others.into_keys().cloned().collect(), id });
        Ok(card)
    }

    /// Puts the rewrite on `card` in, now that you said yes, and lets `run`'s employee's later ones in without a card.
    /// Anything that changed in the same files since is kept beside it; when both changed the same lines, or a rule would
    /// now be lost, nothing is written, and the employee is told to carry the change over. Refused when the page is gone.
    /// Returns what it changed too, for the run to show.
    /// With `hold_rewrite`'s locks taken.
    pub(super) fn carry_rewrite(&self, db: &Store, run: &Run, card: &Card) -> Result<(Carried, Vec<SkillChange>)> {
        let Some(Proposal::Skill { skill, page, files, id }) = &card.proposal else { return Ok((Carried::AsShown, vec![])) };
        let e = db.employee(&run.employee_id)?.ok_or_else(|| AppError::not_found("employee not found"))?;
        let gone = || AppError::not_found("The proposed page is gone, so nothing was changed. Answer No, then ask them to rewrite it again.");
        let dir = card.files.last().map(|f| Path::new(&f.path)).and_then(Path::parent).ok_or_else(gone)?;
        let (name, ceo) = (page_name(skill, page), ceo_of(db)?);
        let current = files_of(&own_skills::snapshot(&self.skills_dir(&e.id)), skill);
        if !current.contains_key(page) {
            return Err(AppError::not_found(format!("{name} is gone, so there is no page to make shorter and nothing was changed. Answer No to close this.")));
        }
        let base: Base = fs::read_to_string(dir.join(BASE)).ok().and_then(|t| serde_json::from_str(&t).ok()).filter(|b: &Base| b.id == *id).ok_or_else(gone)?;
        let mut texts = vec![];
        let mut merged = false;
        let mut clash = false;
        for file in files.iter().chain([page]) {
            let saved = if file == page { dir.join("after.md") } else { dir.join("beside").join(file) };
            let proposed = fs::read_to_string(saved).map_err(|_| gone())?;
            let now = fs::read_to_string(own_skills::recorded_path(&self.employee_dir(&e.id), skill, file)?).ok();
            match combined(base.files.get(file).ok_or_else(gone)?.as_deref(), now.as_deref(), &proposed) {
                Some(text) => {
                    merged |= text != proposed;
                    texts.push((file.clone(), text));
                }
                None => clash = true,
            }
        }
        if clash || Self::loses_rule(page, current.clone(), &texts) {
            db.approve_rewrites(&e.id, now())?;
            let first = e.name.split_whitespace().next().unwrap_or(&e.name).to_string();
            let told = format!("{ceo} said yes, but {name} changed since you wrote this, so nothing was changed. Read its files again, carry what changed into your rewrite, and call rewrite_skill: it goes in without a card now.");
            let why = format!("Nothing was changed yet, because {name} changed since {first} rewrote it. {first} is carrying that over now, and it goes in without asking you again.");
            return Ok((Carried::Stale { told, why }, vec![]));
        }
        let changes = texts.iter().filter_map(|(f, t)| own_skills::file_change(skill, f, current.get(f).cloned(), Some(t.clone()))).map(|c| c.change).collect();
        self.record_together(db, &e.id, skill, Some(&run.id), &texts)?;
        db.approve_rewrites(&e.id, now())?;
        let carried = if merged { Carried::Combined(String::new()) } else { Carried::AsShown };
        Ok((carried, changes))
    }
}

/// The rewrite a `rewrite_skill` call's `args` ask for.
fn asked(args: &Value) -> Result<Rewrite> {
    let text = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string();
    let list = |k: &str| -> Vec<String> { args.get(k).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect() };
    let beside = match args.get("beside").filter(|v| !v.is_null()) {
        None => BTreeMap::new(),
        Some(v) => {
            let shape = || AppError::invalid("beside maps each file to the text it gets, e.g. { \"reference.md\": \"...\" }");
            v.as_object().ok_or_else(shape)?.iter().map(|(f, t)| Ok((f.trim().to_string(), t.as_str().ok_or_else(shape)?.to_string()))).collect::<Result<_>>()?
        }
    };
    let rw = Rewrite { skill: text("skill"), page: Some(text("file")).filter(|f| !f.is_empty()).unwrap_or_else(|| "SKILL.md".into()), text: text("text"), beside, left_out: list("leftOut") };
    if rw.skill.is_empty() || rw.text.is_empty() {
        return Err(AppError::invalid("send the skill's name as `skill`, and the whole page as it should read as `text`"));
    }
    Ok(rw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{self, open_office, temp_path};
    use crate::rewrite::fake::Fake;

    const WORDS: [&str; 8] = ["cash", "cards", "coins", "tips", "tax", "rent", "beans", "milk"];

    /// An office whose queue is held, with Ada, whose `ada-billing` page is well over its limit and holds two rules she
    /// was taught.
    async fn billing_office(tag: &str) -> (PathBuf, Office, Employee) {
        let (dir, e) = (temp_path(tag), Employee { auto_tidy: true, ..fixtures::employee() });
        fs::create_dir_all(&dir).unwrap();
        {
            let db = Store::open(&dir.join("office.db")).unwrap();
            db.save_employee(&e).unwrap();
            db.set_held_until(Some(now() + chrono::Duration::hours(1))).unwrap();
        }
        let office = open_office(&dir).await;
        write(&office, &e, "ada", "SKILL.md", "---\nname: ada\ndescription: Everything Ada does.\n---\n\n- Use `ada-billing` to bill a customer.\n");
        write(&office, &e, "ada-billing", "SKILL.md", &long_page());
        (dir, office, e)
    }

    fn write(office: &Office, e: &Employee, skill: &str, file: &str, text: &str) {
        let path = office.skills_dir(&e.id).join(skill).join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn read(office: &Office, e: &Employee, file: &str) -> Option<String> {
        fs::read_to_string(office.skills_dir(&e.id).join("ada-billing").join(file)).ok()
    }

    fn long_page() -> String {
        let steps: String = (b'a'..=b'z').flat_map(|a| ["alpha", "beta", "gamma"].map(|w| format!("- When line {}{w} of the café ledger differs from the bank, ask who wrote it before you change it.\n", a as char))).collect();
        format!("---\nname: ada-billing\ndescription: Use when you bill a customer.\n---\n\n# Billing\n\nTake {}.\n\n## Rules\n\n- Bill the café before noon because Zoë closes the till then (taught 2026-02-01)\n- Never chase a customer twice in one week (taught 2026-03-01)\n\n## Steps\n\n{steps}", WORDS.join(" "))
    }

    fn short(knows: &[&str]) -> String {
        format!("---\nname: ada-billing\ndescription: Use when you bill a customer.\n---\n\n# Billing\n\n- Bill at a time that suits them, and leave them in peace after. Open `examples.md` when unsure.\n- Take {}.\n- When the ledger and the bank differ, ask first.\n", knows.join(" "))
    }

    fn args(text: &str) -> Value {
        json!({ "skill": "ada-billing", "text": text })
    }

    fn model() -> Fake {
        Fake { words: WORDS.to_vec(), ..Default::default() }
    }

    /// The fake model, with something else that happens each time it is asked.
    struct Meanwhile<F>(Fake, F);

    impl<F: Fn() + Send + Sync> Asks for Meanwhile<F> {
        async fn ask(&self, dir: &Path, prompt: &str, schema: &str) -> Result<Value> {
            (self.1)();
            self.0.ask(dir, prompt, schema).await
        }
    }

    /// A tidy of `e`'s at work.
    fn tidying(office: &Office, e: &Employee, reason: TidyReason) -> Run {
        let mut r = Run::new(&e.id, RunKind::Tidy { reason, signature: vec![], plan: None }, "Tidy your skills.".into(), now());
        r.state = RunState::Running;
        r.started_at = Some(now());
        assert!(office.db().insert_run(&r, &r.id).unwrap());
        lock(&office.0.active).insert(r.id.clone(), Active { token: "t".into(), employee_id: e.id.clone(), ..Default::default() });
        r
    }

    /// Ends `run` well, with the cards it raised.
    fn end(office: &Office, run: &Run) -> Run {
        let a = lock(&office.0.active).remove(&run.id).unwrap();
        let mut r = office.run(&run.id).unwrap();
        (r.state, r.ended_at, r.cards, r.needs_you) = (RunState::Succeeded, Some(now()), a.cards, a.needs_you);
        office.db().save_run(&r).unwrap();
        r
    }

    fn runs(office: &Office, e: &Employee) -> usize {
        office.db().active_runs_of(&e.id).unwrap().len()
    }

    #[tokio::test]
    async fn the_first_rewrite_waits_on_a_card_and_a_yes_puts_in_exactly_what_it_showed() {
        let (dir, office, e) = billing_office("rewrite-card").await;
        let old = long_page();
        let run = tidying(&office, &e, TidyReason::Auto);
        let said = office.rewrite_skill_tool(&model(), &run.id, &e, &args(&short(&WORDS))).await.unwrap();
        assert_eq!((said["proposed"].as_bool(), said["changed"].as_bool(), said["rulesKeptWordForWord"].as_u64()), (Some(true), None, Some(2)), "{said}");
        assert_eq!((read(&office, &e, "SKILL.md"), read(&office, &e, "examples.md")), (Some(old.clone()), None), "nothing changes before you say yes");
        assert!(!dir.join(SCRATCH).exists() || fs::read_dir(dir.join(SCRATCH)).unwrap().next().is_none(), "the copies are gone");

        write(&office, &e, "ada-shipping", "SKILL.md", &long_page().replace("ada-billing", "ada-shipping"));
        let other = json!({ "skill": "ada-shipping", "text": short(&WORDS).replace("ada-billing", "ada-shipping") });
        let why = office.rewrite_skill_tool(&model(), &run.id, &e, &other).await.unwrap_err().message;
        assert!(why.contains("Your first rewrite, of ada-billing, still waits"), "{why}");

        let done = end(&office, &run);
        let card = &done.cards[0];
        assert_eq!((card.message.as_str(), card.files.iter().map(|f| f.label.as_str()).collect::<Vec<_>>()), ("Use Ada's shorter ada-billing page?", vec!["Before", "After"]));
        let why = card.why.clone().unwrap();
        assert!(why.contains("Tried on 8 situations, it got 8 right and the page now got 8.") && why.chars().count() <= 280, "{why}");
        assert_eq!(card.brief.iter().map(|b| (b.label.as_str(), b.text.starts_with("- `examples.md`: 2 rules word for word"))).collect::<Vec<_>>(), vec![("Kept beside it", true)]);
        let shown = |i: usize| fs::read_to_string(&card.files[i].path).unwrap();
        assert_eq!((shown(0), shown(1)), (old.clone(), short(&WORDS)));

        assert!(office.answer_card(&run.id, 0, CardReply::Choice { index: 0 }).unwrap().is_empty(), "no run starts: there is nothing left for her to do");
        assert_eq!((read(&office, &e, "SKILL.md").unwrap(), runs(&office, &e)), (shown(1), 0));
        let words = read(&office, &e, "examples.md").unwrap();
        assert!(words.contains("- Bill the café before noon because Zoë closes the till then (taught 2026-02-01)\n- Never chase a customer twice in one week (taught 2026-03-01)"), "{words}");
        let after = office.run(&run.id).unwrap();
        assert_eq!(after.skill_changes.iter().map(|c| c.file.as_str()).collect::<BTreeSet<_>>(), BTreeSet::from(["SKILL.md", "examples.md"]), "the tidy shows them as its own");
        assert!(office.db().rewrites_approved(&e.id).unwrap() && office.waiting_rewrite(&e).unwrap().is_none());

        assert_eq!(office.revert_run(&run.id).unwrap().undone, 2, "and one Undo takes both back");
        assert_eq!((read(&office, &e, "SKILL.md"), read(&office, &e, "examples.md")), (Some(old), None));
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn after_a_yes_a_rewrite_goes_in_once_it_passes() {
        let (dir, office, e) = billing_office("rewrite-trusted").await;
        office.db().approve_rewrites(&e.id, now()).unwrap();
        let run = tidying(&office, &e, TidyReason::Auto);
        let said = office.rewrite_skill_tool(&model(), &run.id, &e, &args(&short(&WORDS))).await.unwrap();
        assert_eq!((said["changed"].as_bool(), said["proposed"].as_bool()), (Some(true), None), "{said}");
        assert_eq!(read(&office, &e, "SKILL.md").unwrap(), short(&WORDS));
        assert!(end(&office, &run).cards.is_empty(), "with nothing for you to answer");
        let by: Vec<Option<String>> = office.db().revisions(&e.id).unwrap().into_iter().map(|r| r.run_id).collect();
        assert_eq!(by, vec![Some(run.id.clone()); 2], "and its history says which run, so you can undo it");
        assert_eq!(office.revert_run(&run.id).unwrap().undone, 2);
        assert_eq!(read(&office, &e, "SKILL.md").unwrap(), long_page());
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_rewrite_that_comes_out_worse_changes_nothing_and_is_tried_only_so_often() {
        let (dir, office, e) = billing_office("rewrite-worse").await;
        office.db().approve_rewrites(&e.id, now()).unwrap();
        let run = tidying(&office, &e, TidyReason::Auto);
        for _ in 0..TRIES {
            let why = office.rewrite_skill_tool(&model(), &run.id, &e, &args(&short(&WORDS[1..]))).await.unwrap_err().message;
            assert!(why.starts_with("Nothing was changed.") && why.contains("A customer brings up cash") && !why.contains("up cards"), "{why}");
        }
        let last = model();
        let why = office.rewrite_skill_tool(&last, &run.id, &e, &args(&short(&WORDS))).await.unwrap_err().message;
        assert!(why.contains("was tested 4 times in this run") && last.asked.lock().unwrap().is_empty(), "{why}");
        assert_eq!((read(&office, &e, "SKILL.md"), read(&office, &e, "examples.md")), (Some(long_page()), None));

        // The tidy said nothing of it, and it still counts as settled, so tidies a day apart come to an end.
        assert_eq!(office.pages_to_rewrite(&e).unwrap(), 1);
        let mut done = end(&office, &run);
        fs::write(office.run_dir(&run.id).join("shown-long.txt"), "ada-billing/SKILL.md\n").unwrap();
        office.review_tidy(&mut done, Handed::default());
        assert_eq!(office.pages_to_rewrite(&e).unwrap(), 0);
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn only_a_tidy_or_a_conversation_with_you_rewrites_a_page() {
        let (dir, office, e) = billing_office("rewrite-who").await;
        let working = |kind: RunKind| {
            let mut r = Run::new(&e.id, kind, "go".into(), now());
            r.state = RunState::Running;
            assert!(office.db().insert_run(&r, &r.id).unwrap());
            r.id
        };
        let approved = working(RunKind::Tidy { reason: TidyReason::Approved, signature: vec![], plan: Some("Merge two.".into()) });
        let routine = working(fixtures::scheduled("s1", true));
        for id in [&approved, &routine] {
            let why = office.rewrite_skill_tool(&model(), id, &e, &args(&short(&WORDS))).await.unwrap_err().message;
            assert!(why.contains("only for a tidy run, or a conversation"), "{why}");
        }
        let run = tidying(&office, &e, TidyReason::Manual);
        for skill in ["omega-skill-craft", "../ada", "nothing"] {
            assert!(office.rewrite_skill_tool(&model(), &run.id, &e, &json!({ "skill": skill, "text": short(&WORDS) })).await.is_err(), "{skill}");
        }
        assert_eq!(read(&office, &e, "SKILL.md").unwrap(), long_page());
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_page_that_changed_since_keeps_the_change_or_goes_back_to_be_carried_over() {
        let (dir, office, e) = billing_office("rewrite-changed").await;
        write(&office, &e, "ada-billing", "examples.md", "# Cases\n\n- The café paid twice.\n\n## Rules word for word\n\n- Bill in euros only (taught 2026-01-01)\n");
        let run = tidying(&office, &e, TidyReason::Auto);
        office.rewrite_skill_tool(&model(), &run.id, &e, &args(&short(&WORDS))).await.unwrap();
        end(&office, &run);
        // A lesson written elsewhere in the same file while the card waited.
        let there = read(&office, &e, "examples.md").unwrap();
        write(&office, &e, "ada-billing", "examples.md", &there.replace("paid twice.", "paid twice.\n- Then it paid in milk."));
        assert!(office.answer_card(&run.id, 0, CardReply::Choice { index: 0 }).unwrap().is_empty());
        let words = read(&office, &e, "examples.md").unwrap();
        assert!(words.contains("- Then it paid in milk.") && words.contains("Zoë closes the till"), "both are there: {words}");
        assert_eq!(read(&office, &e, "SKILL.md").unwrap(), short(&WORDS));
        drop(office);
        let _ = fs::remove_dir_all(&dir);

        let (dir, office, e) = billing_office("rewrite-clash").await;
        let run = tidying(&office, &e, TidyReason::Auto);
        office.rewrite_skill_tool(&model(), &run.id, &e, &args(&short(&WORDS))).await.unwrap();
        end(&office, &run);
        let taught = long_page().replace("before noon", "before ten");
        write(&office, &e, "ada-billing", "SKILL.md", &taught);
        let why = office.answer_card(&run.id, 0, CardReply::Choice { index: 0 }).unwrap_err().message;
        assert!(why.contains("Nothing was changed yet") && why.contains("goes in without asking you again"), "{why}");
        assert_eq!((read(&office, &e, "SKILL.md"), read(&office, &e, "examples.md")), (Some(taught), None));
        assert!(office.db().rewrites_approved(&e.id).unwrap(), "your yes still counts");
        let told = office.db().active_runs_of(&e.id).unwrap();
        assert!(told.len() == 1 && told[0].prompt.contains("call rewrite_skill: it goes in without a card now"), "and she is told to carry it over: {told:?}");
        assert!(told[0].kind.is_conversation(), "in a run that may");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_no_leaves_the_page_and_the_next_rewrite_asks_again() {
        let (dir, office, e) = billing_office("rewrite-no").await;
        let run = tidying(&office, &e, TidyReason::Auto);
        office.rewrite_skill_tool(&model(), &run.id, &e, &args(&short(&WORDS))).await.unwrap();
        let mut done = end(&office, &run);
        fs::write(office.run_dir(&run.id).join("shown-long.txt"), "ada-billing/SKILL.md\n").unwrap();
        office.review_tidy(&mut done, Handed::default());
        office.db().save_run(&done).unwrap();
        fs::remove_dir_all(office.employee_dir(&e.id).join("workspace")).unwrap();
        let why = office.answer_card(&run.id, 0, CardReply::Choice { index: 0 }).unwrap_err().message;
        assert!(why.contains("Answer No, then ask them to rewrite it again."), "a yes to a page that is gone says what to do: {why}");
        assert!(office.answer_card(&run.id, 0, CardReply::Reject).unwrap().is_empty());
        assert_eq!(office.pages_to_rewrite(&e).unwrap(), 0, "no tidy proposes by itself what you said no to");
        assert_eq!((read(&office, &e, "SKILL.md").unwrap(), runs(&office, &e)), (long_page(), 0));
        assert!(!office.db().rewrites_approved(&e.id).unwrap() && office.waiting_rewrite(&e).unwrap().is_none());
        let next = tidying(&office, &e, TidyReason::Auto);
        let said = office.rewrite_skill_tool(&model(), &next.id, &e, &args(&short(&WORDS))).await.unwrap();
        assert_eq!(said["proposed"].as_bool(), Some(true), "{said}");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_page_tried_too_often_hears_how_its_last_version_did() {
        let (dir, office, e) = billing_office("rewrite-often").await;
        let run = tidying(&office, &e, TidyReason::Auto);
        for _ in 0..TRIES {
            office.rewrite_skill_tool(&model(), &run.id, &e, &args(&short(&WORDS))).await.unwrap();
        }
        let why = office.rewrite_skill_tool(&model(), &run.id, &e, &args(&short(&WORDS))).await.unwrap_err().message;
        assert!(why.contains("was tested 4 times in this run and the last version passed") && !why.contains("worse"), "{why}");
        assert!(office.waiting_rewrite(&e).unwrap().is_some(), "and it still waits on its card");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn two_runs_at_once_put_one_first_rewrite_to_you() {
        let (dir, office, e) = billing_office("rewrite-two").await;
        write(&office, &e, "ada-shipping", "SKILL.md", &long_page().replace("ada-billing", "ada-shipping"));
        let (tidy, other) = (tidying(&office, &e, TidyReason::Auto), tidying(&office, &e, TidyReason::Manual));
        let shipping = json!({ "skill": "ada-shipping", "text": short(&WORDS).replace("ada-billing", "ada-shipping") });
        let (billing, asks) = (args(&short(&WORDS)), model());
        let (one, two) = tokio::join!(office.rewrite_skill_tool(&asks, &tidy.id, &e, &billing), office.rewrite_skill_tool(&asks, &other.id, &e, &shipping));
        let refused = [&one, &two].into_iter().filter_map(|r| r.as_ref().err()).map(|e| e.message.as_str()).collect::<Vec<_>>();
        assert!(refused.len() == 1 && refused[0].contains("still waits for"), "the later one hears it must wait: {refused:?}");
        let cards = [end(&office, &tidy), end(&office, &other)].into_iter().flat_map(|r| r.cards).collect::<Vec<_>>();
        assert!(cards.len() == 1 && cards[0].waiting(), "and no card is taken back unseen: {cards:?}");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_page_whose_rewrite_passed_and_did_not_go_in_is_still_due() {
        let (dir, office, e) = billing_office("rewrite-passed").await;
        office.db().approve_rewrites(&e.id, now()).unwrap();
        let run = tidying(&office, &e, TidyReason::Auto);
        let page = office.skills_dir(&e.id).join("ada-billing").join("SKILL.md");
        let asks = Meanwhile(model(), move || fs::write(&page, long_page() + "- Post on Mondays.\n").unwrap());
        let why = office.rewrite_skill_tool(&asks, &run.id, &e, &args(&short(&WORDS))).await.unwrap_err().message;
        assert!(why.contains("changed while the rewrite was tested"), "{why}");
        let mut done = end(&office, &run);
        fs::write(office.run_dir(&run.id).join("shown-long.txt"), "ada-billing/SKILL.md\n").unwrap();
        office.review_tidy(&mut done, Handed::default());
        assert!(office.db().size_decisions(&e.id).unwrap().is_empty(), "it did not come out worse, so nothing says it did");
        assert_eq!(office.pages_to_rewrite(&e).unwrap(), 1);
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_yes_keeps_a_rule_whose_other_copy_went_while_the_card_waited() {
        let (dir, office, e) = billing_office("rewrite-copy").await;
        write(&office, &e, "ada-billing", "till.md", "# Till\n\n- Bill the café before noon because Zoë closes the till then (taught 2026-02-01)\n");
        let run = tidying(&office, &e, TidyReason::Auto);
        let said = office.rewrite_skill_tool(&model(), &run.id, &e, &args(&short(&WORDS))).await.unwrap();
        assert_eq!(said["rulesKeptWordForWord"].as_u64(), Some(1), "till.md holds the other: {said}");
        end(&office, &run);
        fs::remove_file(office.skills_dir(&e.id).join("ada-billing").join("till.md")).unwrap();
        let why = office.answer_card(&run.id, 0, CardReply::Choice { index: 0 }).unwrap_err().message;
        assert!(why.contains("Nothing was changed yet"), "{why}");
        assert_eq!(read(&office, &e, "SKILL.md").unwrap(), long_page(), "the only copy left stays");
        drop(office);
        let _ = fs::remove_dir_all(&dir);

        let (dir, office, e) = billing_office("rewrite-copy-test").await;
        office.db().approve_rewrites(&e.id, now()).unwrap();
        write(&office, &e, "ada-billing", "till.md", "# Till\n\n- Bill the café before noon because Zoë closes the till then (taught 2026-02-01)\n");
        let run = tidying(&office, &e, TidyReason::Auto);
        let till = office.skills_dir(&e.id).join("ada-billing").join("till.md");
        let asks = Meanwhile(model(), move || drop(fs::remove_file(&till)));
        let why = office.rewrite_skill_tool(&asks, &run.id, &e, &args(&short(&WORDS))).await.unwrap_err().message;
        assert!(why.contains("while the rewrite was tested"), "{why}");
        assert_eq!(read(&office, &e, "SKILL.md").unwrap(), long_page());
        let said = office.rewrite_skill_tool(&model(), &run.id, &e, &args(&short(&WORDS))).await.unwrap();
        assert_eq!((said["changed"].as_bool(), said["rulesKeptWordForWord"].as_u64()), (Some(true), Some(2)), "and the next try copies it: {said}");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn undo_takes_a_rewrite_back_whole_or_not_at_all() {
        let (dir, office, e) = billing_office("rewrite-undo").await;
        office.db().approve_rewrites(&e.id, now()).unwrap();
        let run = tidying(&office, &e, TidyReason::Auto);
        office.rewrite_skill_tool(&model(), &run.id, &e, &args(&short(&WORDS))).await.unwrap();
        end(&office, &run);
        let reworded = short(&WORDS).replace("in peace after", "alone after");
        write(&office, &e, "ada-billing", "SKILL.md", &reworded);
        let done = office.revert_run(&run.id).unwrap();
        assert_eq!((done.undone, done.kept.iter().map(|k| k.file.as_str()).collect::<BTreeSet<_>>()), (0, BTreeSet::from(["SKILL.md", "examples.md"])));
        assert_eq!(read(&office, &e, "SKILL.md").unwrap(), reworded);
        assert!(read(&office, &e, "examples.md").unwrap().contains("Zoë closes the till"), "the short page keeps the words behind it");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_run_with_no_room_for_a_card_leaves_the_one_that_waits() {
        let (dir, office, e) = billing_office("rewrite-full").await;
        let first = tidying(&office, &e, TidyReason::Auto);
        office.rewrite_skill_tool(&model(), &first.id, &e, &args(&short(&WORDS))).await.unwrap();
        end(&office, &first);
        let next = tidying(&office, &e, TidyReason::Manual);
        for n in 0..5 {
            office.ask_card(&next.id, &e, Card::new(&format!("Ship {n}?"), None, Some(format!("ship:{n}")), CardAsk::Question), false).unwrap();
        }
        let asks = model();
        let why = office.rewrite_skill_tool(&asks, &next.id, &e, &args(&short(&WORDS))).await.unwrap_err().message;
        assert!(why.contains("already has 5 cards waiting") && asks.asked.lock().unwrap().is_empty(), "before a test is paid for: {why}");
        assert!(office.waiting_rewrite(&e).unwrap().is_some());
        assert!(office.answer_card(&first.id, 0, CardReply::Choice { index: 0 }).unwrap().is_empty(), "and its yes still works");
        assert_eq!(read(&office, &e, "SKILL.md").unwrap(), short(&WORDS));
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_yes_to_a_page_that_is_gone_says_so_and_starts_nothing() {
        let (dir, office, e) = billing_office("rewrite-gone").await;
        let run = tidying(&office, &e, TidyReason::Auto);
        office.rewrite_skill_tool(&model(), &run.id, &e, &args(&short(&WORDS))).await.unwrap();
        end(&office, &run);
        fs::remove_dir_all(office.skills_dir(&e.id).join("ada-billing")).unwrap();
        let why = office.answer_card(&run.id, 0, CardReply::Choice { index: 0 }).unwrap_err().message;
        assert!(why.contains("ada-billing is gone") && why.contains("Answer No"), "{why}");
        assert_eq!((runs(&office, &e), read(&office, &e, "examples.md")), (0, None));
        assert!(!office.db().rewrites_approved(&e.id).unwrap(), "no page went in, so the next still asks");
        assert!(office.answer_card(&run.id, 0, CardReply::Reject).unwrap().is_empty());
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_file_named_like_another_but_for_its_capitals_never_reaches_a_card() {
        let (dir, office, e) = billing_office("rewrite-capitals").await;
        let run = tidying(&office, &e, TidyReason::Auto);
        let text = short(&WORDS).replace("`examples.md`", "`examples.md` or `Examples.md`");
        let why = office.rewrite_skill_tool(&model(), &run.id, &e, &json!({ "skill": "ada-billing", "text": text, "beside": { "Examples.md": "- The café paid twice." } })).await.unwrap_err().message;
        assert!(why.contains("differ only in capitals"), "{why}");
        assert!(end(&office, &run).cards.is_empty());
        // Were one to come through all the same, holding both is holding one, not waiting on itself for good.
        assert_eq!(office.hold_all(&e.id, "ada-billing", ["Examples.md", "examples.md"].map(String::from).into()).unwrap().len(), 1);
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn copies_a_quit_left_behind_go_when_the_office_opens() {
        let dir = temp_path("rewrite-quit");
        write_all(&dir.join(SCRATCH).join("a-test"), &BTreeMap::from([("SKILL.md".to_string(), long_page())])).unwrap();
        drop(open_office(&dir).await);
        assert!(!dir.join(SCRATCH).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn the_rest_of_the_pages_wait_for_your_yes_and_then_come_a_day_apart() {
        let (dir, office, e) = billing_office("rewrite-pace").await;
        write(&office, &e, "ada-shipping", "SKILL.md", &long_page().replace("ada-billing", "ada-shipping"));
        write(&office, &e, "ada", "SKILL.md", "---\nname: ada\ndescription: Everything Ada does.\n---\n\n- Use `ada-billing` to bill a customer and `ada-shipping` to ship.\n");
        // As in an office from the build before: Ada is due the rewrites, and nothing else.
        let due = json!({ "version": 3, "due": [{ "version": 3, "since": now(), "ids": [e.id] }] }).to_string();
        let conn = rusqlite::Connection::open(dir.join("office.db")).unwrap();
        conn.execute("INSERT INTO meta(key, value) VALUES ('office_upgrade', ?1) ON CONFLICT(key) DO UPDATE SET value = ?1", [&due]).unwrap();
        drop(conn);
        let t = now();
        let ticked = |at: Ts| office.tidy_tick(at).unwrap();
        assert_eq!(ticked(t), 1, "she is due the first at once");
        let first = office.db().tidy_runs(&e.id).unwrap().remove(0);
        let work = |run: &Run, skill: &str| {
            let mut r = office.run(&run.id).unwrap();
            (r.state, r.started_at) = (RunState::Running, Some(now()));
            office.db().save_run(&r).unwrap();
            lock(&office.0.active).insert(r.id.clone(), Active { token: "t".into(), employee_id: e.id.clone(), ..Default::default() });
            let brief = office.tidy_brief(&r, &e).unwrap().unwrap();
            (brief.rewrites, json!({ "skill": skill, "text": short(&WORDS).replace("ada-billing", skill) }))
        };
        let finish = |run: &Run| {
            let mut r = end(&office, run);
            office.review_tidy(&mut r, Handed::default());
            office.db().save_run(&r).unwrap();
        };
        let due = || office.db().upgrades().unwrap().of(&e.id).len();

        let (stands, a) = work(&first, "ada-billing");
        assert_eq!(stands, claude::Rewrites::First);
        office.rewrite_skill_tool(&model(), &first.id, &e, &a).await.unwrap();
        finish(&first);
        assert_eq!((due(), ticked(t + chrono::Duration::days(2))), (1, 0), "she is still due the other page, and waits for you");

        office.answer_card(&first.id, 0, CardReply::Choice { index: 0 }).unwrap();
        assert_eq!(ticked(now()), 1, "your yes starts the rest without waiting out the week");
        let second = office.db().tidy_runs(&e.id).unwrap().remove(0);
        write(&office, &e, "ada-returns", "SKILL.md", &long_page().replace("ada-billing", "ada-returns"));
        let (stands, a) = work(&second, "ada-shipping");
        assert_eq!(stands, claude::Rewrites::Trusted);
        office.rewrite_skill_tool(&model(), &second.id, &e, &a).await.unwrap();
        finish(&second);
        let at = office.run(&second.id).unwrap().created_at;
        assert_eq!((due(), ticked(at + chrono::Duration::hours(23))), (1, 0), "one page is left, and it waits a day");
        assert_eq!(ticked(at + chrono::Duration::hours(25)), 1);
        let third = office.db().tidy_runs(&e.id).unwrap().remove(0);
        let (_, a) = work(&third, "ada-returns");
        office.rewrite_skill_tool(&model(), &third.id, &e, &a).await.unwrap();
        finish(&third);
        assert_eq!(due(), 0, "and with none left it is done");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Prints what the real test finds. `was` and `now` in the folder are the skill before and after, each whole.
    /// OMEGASTAR_REWRITE_WITH=codex asks Codex instead.
    #[tokio::test]
    #[ignore = "asks Claude Code: OMEGASTAR_REWRITE=<folder with was/ and now/> cargo test --locked a_real_rewrite -- --ignored --nocapture"]
    async fn a_real_rewrite_is_tested_with_the_real_model() {
        let dir = PathBuf::from(std::env::var_os("OMEGASTAR_REWRITE").expect("OMEGASTAR_REWRITE names the folder"));
        let model = match std::env::var("OMEGASTAR_REWRITE_WITH").as_deref() {
            Ok("codex") => Model { harness: Harness::Codex, program: codex::locate(None).expect("Codex"), env: vec![] },
            _ => Model { harness: Harness::Claude, program: claude::locate(None).expect("Claude Code"), env: vec![] },
        };
        let scratch = Scratch(temp_path("rewrite-live"));
        let (a, b, empty) = (scratch.0.join("a"), scratch.0.join("b"), scratch.0.join("c"));
        for (from, to) in [("was", &a), ("now", &b)] {
            let files: BTreeMap<String, String> = fs::read_dir(dir.join(from)).unwrap().flatten().map(|f| (f.file_name().to_string_lossy().into_owned(), fs::read_to_string(f.path()).unwrap())).collect();
            write_all(to, &files).unwrap();
        }
        fs::create_dir_all(&empty).unwrap();
        let from = std::time::Instant::now();
        let page = |d: &Path| fs::read_to_string(d.join("SKILL.md")).unwrap();
        let moved = rewrite::moved(&page(&a), &page(&b), &[]);
        println!("moved off the page: {moved:?}");
        let (past, tested) = rewrite::test(&model, "Ada, bookkeeper", "SKILL.md", Folders { was: &a, now: &b, empty: &empty }, &moved, None).await.unwrap();
        println!("{} situations in {:?}: {} right before, {} right now\n{}", tested.cases, from.elapsed(), tested.was, tested.now, rewrite::lost_text(&tested));
        for (c, right) in past.cases.iter().zip(past.right) {
            println!("{} {} -> {}", if right { "+" } else { "-" }, c.situation, c.right);
        }
    }
}
