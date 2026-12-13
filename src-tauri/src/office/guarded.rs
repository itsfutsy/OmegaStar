//! The company page, the guard on it and on what each employee owns, and carrying out the cards that propose a change
//! to either.

use super::*;
use super::skills::record;
use crate::cards;
use std::collections::BTreeMap;

impl Office {
    /// The page every employee reads at the start of every run; empty until it exists.
    pub fn company_page(&self) -> Result<CompanyPage> {
        let text = fs::read_to_string(own_skills::company_page_path(&self.0.data_dir.join("employees"))).unwrap_or_default();
        Ok(CompanyPage { findings: health::page(&text), text })
    }

    /// You edit the company page yourself. A plain write with no revision: you are its author. `before` is the page your
    /// edit started from: what changed on it since (a card you went ahead with, a run) is kept beside your edit, and
    /// when it touched the same lines nothing is saved.
    pub fn save_company_page(&self, text: &str, before: Option<&str>) -> Result<CompanyPage> {
        let _writing = lock(&self.0.company_writing);
        let text = match before {
            Some(before) => combined(Some(before), Some(&self.company_page()?.text), text).ok_or_else(|| {
                AppError::conflict("The company page changed while you were editing it, in the lines you changed, so nothing was saved. Copy your edit, press Cancel, and make it again on the page as it is now.")
            })?,
            None => text.to_string(),
        };
        self.write_company_page(&text)?;
        self.company_page()
    }

    /// Writes the company page as you would in You: a plain write, which a run's guard counts as your edit. Hold
    /// `company_writing`.
    fn write_company_page(&self, text: &str) -> Result<()> {
        fs::write(own_skills::company_page_path(&self.0.data_dir.join("employees")), text)?;
        *lock(&self.0.company_saved) = Some(now());
        Ok(())
    }

    /// The company page (`CLAUDE.md`) or a shared reference (`references/<name>`) as it is now; None when it does not
    /// exist.
    fn company_file(&self, file: &str) -> Option<String> {
        let employees = self.0.data_dir.join("employees");
        let path = match file.strip_prefix("references/") {
            Some(name) if own_skills::reference_name(name) => own_skills::references_dir(&employees).join(name),
            Some(_) => return None,
            None => own_skills::company_page_path(&employees),
        };
        fs::read_to_string(path).ok()
    }

    /// You saved the company page in You at or after `since`, in this session.
    pub(super) fn company_saved_since(&self, since: Ts) -> bool {
        lock(&self.0.company_saved).is_some_and(|at| at >= since)
    }

    /// The company page or a shared reference at `path` no longer holds what `run` left in it (`now`), or you saved the
    /// page in You since the run started: something changed it after the put-back was decided, so writing the run's
    /// `before` back would lose that change. Hold `company_writing`, so nothing lands between this and the write.
    fn company_changed_since_run(&self, run: &Run, path: &Path, file: &str, now: Option<&String>) -> bool {
        fs::read_to_string(path).ok().as_ref() != now
            || (file == own_skills::COMPANY_FILE && self.company_saved_since(run.started_at.unwrap_or(run.created_at)))
    }

    /// Raises a flag on a live run without a desktop notification.
    fn flag(&self, run_id: &str, message: String) {
        if let Some(a) = lock(&self.0.active).get_mut(run_id) {
            a.needs_you.push(message);
        }
    }

    /// Handles a run that changed the company page or what its employee owns while you were not in it:
    /// `PutBack` writes `before` back (`None` removes the file) and puts the employee's version to you on a card you can
    /// use with one tap (`propose_guarded`), and `FlagOnly`, or a put-back that removed the file, shows you what it tried
    /// in one headline. `Leave` does nothing. The caller decides before taking `company_writing`, so a put-back of the
    /// company page checks again under it: when the page changed since the run left it (a save in You, a card used), it
    /// is left as it is and shown like `FlagOnly`, so neither change is lost.
    pub(super) fn put_back_guarded(
        &self,
        run: &Run,
        e: &Employee,
        key: &(String, String),
        before: Option<&String>,
        now: Option<&String>,
        action: GuardedAction,
    ) -> Result<()> {
        let (skill, file) = (key.0.as_str(), key.1.as_str());
        let mut put_back = match action {
            GuardedAction::Leave => return Ok(()),
            GuardedAction::PutBack => true,
            GuardedAction::FlagOnly => false,
        };
        // A shared reference changes only with the page, so its put-back is shown, not proposed on its own.
        let reference = file.strip_prefix("references/").filter(|_| skill == own_skills::COMPANY);
        if put_back {
            let card = {
                // Let go before `ask_card`, which takes the database: never the database while holding this.
                let _writing = (skill == own_skills::COMPANY).then(|| lock(&self.0.company_writing));
                let path = own_skills::recorded_path(&self.employee_dir(&e.id), skill, file)?;
                if skill == own_skills::COMPANY && self.company_changed_since_run(run, &path, file, now) {
                    put_back = false;
                    None
                } else {
                    own_skills::write_recorded(&path, skill, before.map(String::as_str))?;
                    now.filter(|_| reference.is_none()).map(|text| self.guarded_card(e, skill, before.map(String::as_str), text))
                }
            };
            if let Some(card) = card {
                match card.and_then(|card| self.ask_card(&run.id, e, card, false)) {
                    Ok(_) => return Ok(()),
                    Err(err) => log!("run {}: proposing {skill}/{file} to you failed: {err}", run.id),
                }
            }
        }
        let name = &e.name;
        let parts: Vec<String> = if skill == own_skills::COMPANY {
            let (added, removed) = line_changes(before.map(String::as_str), now.map(String::as_str));
            let what = reference.map_or("the company page".to_string(), |r| format!("the shared reference {r}"));
            let head = if put_back {
                format!("{name} tried to change {what} in a run nobody was watching, so it was put back.")
            } else {
                format!("{name} changed {what} in a run nobody was watching while you were also changing it, so it was not put back.")
            };
            let tail = match (put_back, reference) {
                (true, None) => format!("If you want this, tell {name} in a conversation or edit the page in You."),
                (true, Some(_)) => format!("If you want this, tell {name} in a conversation."),
                (false, None) => "Check the page in You.".to_string(),
                (false, Some(_)) => format!("Check it in a conversation with {name}."),
            };
            let added = (!added.is_empty()).then(|| format!("It added: \"{added}\""));
            let removed = (!removed.is_empty()).then(|| format!("It removed: \"{removed}\""));
            [Some(head), added, removed, Some(tail)].into_iter().flatten().collect()
        } else {
            let text = claude::clip(&claude::one_line(now.map(String::as_str).unwrap_or_default()), 500);
            if put_back {
                vec![format!("{name} proposes what they own: \"{text}\" It was put back until you agree. To use it, edit What {name} owns on their profile, or tell them in a conversation.")]
            } else {
                vec![format!("{name} changed what they own in a run nobody was watching while you were also changing it, so it was not put back: \"{text}\" Check it on their profile.")]
            }
        };
        self.flag(&run.id, parts.join(" "));
        Ok(())
    }

    /// Puts a tidy's version of the whole company page to you on a card, with Use it to write it in (`carry_out`). `args`
    /// may add the shared references it adds or changes, as they should read, and `lines`: where each line of the page
    /// or of a changed reference went when it is not kept word for word (`line_fates`). A proposal that would lose a line
    /// is refused, naming every such line (`proposal_losses`). Only a tidy proposes one, and it never writes the page or a
    /// reference itself, so nothing races a conversation you are in.
    pub fn propose_company_page_tool(&self, caller_run: &str, caller: &Employee, args: &Value) -> Result<Value> {
        let run = self.run(caller_run)?;
        if !matches!(run.kind, RunKind::Tidy { .. }) {
            return Err(AppError::invalid("propose_company_page is only for a tidy run that is asked to tidy the company page"));
        }
        let text = args.get("text").and_then(Value::as_str).unwrap_or_default().trim();
        if text.is_empty() {
            return Err(AppError::invalid("text is the whole company page as it should read"));
        }
        let lines = line_fates(args.get("lines"))?;
        let employees = self.0.data_dir.join("employees");
        let refs_now = own_skills::references(&employees);
        let mut refs = proposed_references(args.get("references"))?;
        refs.retain(|name, t| refs_now.get(name).is_none_or(|now| now.trim() != t.trim()));
        let page = self.company_page()?.text;
        if text == page.trim() && refs.is_empty() {
            return Err(AppError::invalid("That is the page as it is now, so there is nothing to propose."));
        }
        let folder = own_skills::references_dir(&employees);
        let lost = proposal_losses(&page, &refs_now, text, &refs, &lines, &folder.to_string_lossy());
        if !lost.is_empty() {
            let lost: Vec<String> = lost.iter().map(|l| format!("- {l}")).collect();
            return Err(AppError::invalid(format!(
                "Nothing was proposed, because it would lose lines:\n{}\nKeep each word for word, or say in lines where it went, and call propose_company_page again.",
                lost.join("\n")
            )));
        }
        let base = refs.keys().map(|n| (format!("{}/{n}", own_skills::REFERENCES), refs_now.get(n).cloned()));
        let base = base.chain([(own_skills::COMPANY_FILE.to_string(), Some(page.clone()))]).collect();
        let mut card = {
            // Let go before `ask_card`, which takes the database: never the database while holding this.
            let _writing = lock(&self.0.company_writing);
            self.company_card(caller, Some(&page), &format!("{text}\n"), &refs, base)?
        };
        if !lines.is_empty() {
            card.why = Some(claude::clip(&fates_summary(&lines), cards::WHY_CHARS));
            card.brief = fates_brief(&lines);
        }
        self.ask_card(&run.id, caller, card, false)?;
        let ceo = ceo_of(&self.db())?;
        Ok(json!({ "recorded": true, "note": format!("{ceo} sees what changes on a card and can use it with one tap. Do not write the page or a reference yourself.") }))
    }

    /// The card that puts the version of what `e` owns (`skill` OWN) or of the company page in `text` to you, saved to
    /// `workspace/proposals/` in their folder: Use it writes it in (`carry_out`). A newer proposal about the same file
    /// takes the older one's place, with no new notification. The company page's is made against `before`
    /// (`company_card`). Hold `company_writing` for the company page.
    fn guarded_card(&self, e: &Employee, skill: &str, before: Option<&str>, text: &str) -> Result<Card> {
        if skill == own_skills::COMPANY {
            let base = BTreeMap::from([(own_skills::COMPANY_FILE.to_string(), before.map(String::from))]);
            return self.company_card(e, before, text, &BTreeMap::new(), base);
        }
        self.guarded_card_saved(e, skill, before, text)
    }

    /// The card that puts `e`'s version of the company page in `text`, made against `before`, and the shared
    /// references in `refs` (name, text) to you. Each employee has one proposal folder, so what an earlier proposal left
    /// in it goes first, and the files it was made against (`base`) are kept beside it under a new id the card carries
    /// too (`save_base`): an earlier card can then never use this one's files. Hold `company_writing`.
    fn company_card(&self, e: &Employee, before: Option<&str>, text: &str, refs: &BTreeMap<String, String>, base: BTreeMap<String, Option<String>>) -> Result<Card> {
        let dir = self.employee_dir(&e.id).join("workspace").join("proposals");
        let (base_path, saved) = (dir.join(BASE), dir.join(own_skills::REFERENCES));
        if base_path.exists() {
            fs::remove_file(&base_path)?;
        }
        if saved.exists() {
            fs::remove_dir_all(&saved)?;
        }
        let mut card = self.guarded_card_saved(e, own_skills::COMPANY, before, text)?;
        if !refs.is_empty() {
            fs::create_dir_all(&saved)?;
        }
        for (name, t) in refs {
            own_skills::write_recorded(&saved.join(name), own_skills::NOTES, Some(t))?;
        }
        let id = uuid::Uuid::new_v4().to_string();
        self.save_base(e, &Base { id: id.clone(), files: base })?;
        card.proposal = Some(Proposal::CompanyPage { references: refs.keys().cloned().collect(), id: Some(id) });
        Ok(card)
    }

    /// `guarded_card`, with the proposed file saved.
    fn guarded_card_saved(&self, e: &Employee, skill: &str, before: Option<&str>, text: &str) -> Result<Card> {
        let (name, key, message, proposal) = if skill == own_skills::COMPANY {
            ("company-page.md", format!("company-page:{}", e.slug), format!("Use {}'s change to the company page?", e.name), Proposal::CompanyPage { references: vec![], id: None })
        } else {
            ("what-you-own.md", format!("owns:{}", e.slug), format!("Use {}'s update to what they own?", e.name), Proposal::Owns)
        };
        let why = match line_changes(before, Some(text)) {
            (a, r) if a.is_empty() && r.is_empty() => None,
            (a, r) if r.is_empty() => Some(format!("Adds \"{a}\"")),
            (a, r) if a.is_empty() => Some(format!("Removes \"{r}\"")),
            (a, r) => Some(format!("Adds \"{a}\", removes \"{r}\"")),
        };
        self.proposal_card(e, (name, text), key, &message, why, proposal)
    }

    /// A card that puts `e`'s proposal to you, its `file` (name, text) saved in `workspace/proposals/` in their folder for
    /// the card to show: Use it carries it out (`carry_out`).
    pub(super) fn proposal_card(&self, e: &Employee, (name, text): (&str, &str), key: String, message: &str, why: Option<String>, proposal: Proposal) -> Result<Card> {
        let dir = self.employee_dir(&e.id).join("workspace").join("proposals");
        fs::create_dir_all(&dir)?;
        let path = dir.join(name);
        own_skills::write_recorded(&path, own_skills::NOTES, Some(text))?;
        let why = why.map(|w| claude::clip(&w, cards::WHY_CHARS));
        let mut card = Card::new(message, why, Some(key), CardAsk::Choices { choices: vec!["Use it".into()], recommended: 0, details: vec![] });
        card.file = Some(fs::canonicalize(&path)?.to_string_lossy().into_owned());
        card.proposal = Some(proposal);
        Ok(card)
    }

    /// Changes an employee's own title, description or objective as `change` says. The caller tells the app
    /// (`org_changed`) once it lets go of `db`.
    pub(super) fn change_profile(&self, db: &Store, employee_id: &str, change: &ProfileChange) -> Result<Employee> {
        let mut e = db.employee(employee_id)?.ok_or_else(|| AppError::not_found("employee not found"))?;
        change.apply(&mut e);
        Self::edit_org(db, |org| {
            org.employees.retain(|x| x.id != e.id);
            org.employees.push(e.clone());
            Ok(())
        })?;
        Ok(e)
    }

    /// Keeps `base`, the files of the company page a proposal of `e`'s changes, beside the proposal, so using it later
    /// keeps what changed since.
    fn save_base(&self, e: &Employee, base: &Base) -> Result<()> {
        let path = self.employee_dir(&e.id).join("workspace").join("proposals").join(BASE);
        own_skills::write_recorded(&path, own_skills::NOTES, Some(&serde_json::to_string(base)?))
    }

    /// The base kept beside `card`'s proposal folder now (`save_base`), which may be a later proposal's. None when there
    /// is none, as for a proposal made before bases were kept, or when it cannot be read.
    fn proposal_base(card: &Card) -> Option<Base> {
        let dir = Path::new(card.file.as_deref()?).parent()?;
        serde_json::from_str(&fs::read_to_string(dir.join(BASE)).ok()?).ok()
    }

    /// Carries out a proposal card `run` raised, now that you went ahead: adds a line to the company page, or writes the
    /// employee's saved version (the card's file) into what they own or the company page. You decided, so it stands like
    /// your own edit: a run that changed the same file meanwhile has its change shown to you, not put back over it. The
    /// company page and its shared references keep what changed on them since the proposal (`reconciled`). When that
    /// cannot be done safely, or a later proposal of the same employee's took its files' place (the base kept beside
    /// them is not its own), nothing is written and both the proposer and you are told why (`Carried::Stale`). One made
    /// before bases were kept is used only when it can be told safe without one (`proposal_losses`, `unseen_lines`).
    pub(super) fn carry_out(&self, db: &Store, run: &Run, card: &Card) -> Result<Carried> {
        let saved = || -> Result<String> {
            let path = card.file.as_deref().ok_or_else(|| AppError::invalid("That proposal has no saved version."))?;
            fs::read_to_string(path).map_err(|_| AppError::not_found(format!("Nothing is at {path} any more.")))
        };
        let name = || -> Result<String> { Ok(db.employee(&run.employee_id)?.map_or_else(|| "the employee".to_string(), |e| e.name)) };
        match &card.proposal {
            Some(p @ Proposal::CompanyLine { section, line, replaces }) => {
                let _writing = lock(&self.0.company_writing);
                let text = self.company_page()?.text;
                if let Some(why) = cards::settled_by(p, &text, &[]) {
                    return Ok(Carried::Stale { told: format!("Not used, and nothing was changed. {why}"), why: changed_since(&name()?) });
                }
                self.write_company_page(&with_line(&text, section, line, replaces))?;
            }
            Some(Proposal::CompanyPage { references, id }) => {
                let dir = card.file.as_deref().map(Path::new).and_then(Path::parent).map(Path::to_path_buf);
                let mut texts = vec![];
                for name in references {
                    let path = dir.as_ref().map(|d| d.join(own_skills::REFERENCES).join(name)).filter(|_| own_skills::reference_name(name));
                    let text = path.and_then(|p| fs::read_to_string(p).ok()).ok_or_else(|| AppError::not_found(format!("The proposed {name} is gone, so nothing was changed.")))?;
                    texts.push((format!("{}/{name}", own_skills::REFERENCES), text));
                }
                texts.push((own_skills::COMPANY_FILE.to_string(), saved()?));
                let _writing = lock(&self.0.company_writing);
                let tidy = matches!(run.kind, RunKind::Tidy { .. });
                let now: BTreeMap<String, Option<String>> = texts.iter().map(|(f, _)| (f.clone(), self.company_file(f))).collect();
                let employees = self.0.data_dir.join("employees");
                let refs_now = own_skills::references(&employees);
                let page_now = now.get(own_skills::COMPANY_FILE).cloned().flatten().unwrap_or_default();
                let present: Vec<&str> = std::iter::once(&page_now).chain(refs_now.values()).flat_map(|t| bare_lines(t)).collect();
                let carried = match (id, Self::proposal_base(card)) {
                    // Its own base, covering exactly the files it writes.
                    (Some(id), Some(base)) if base.id == *id => match reconciled(&base.files, &now, &texts, &present) {
                        Some(merged) if base.files.keys().eq(texts.iter().map(|(f, _)| f).collect::<std::collections::BTreeSet<_>>()) => {
                            let carried = if merged == texts { Carried::AsShown } else { Carried::Combined(TOLD_COMBINED.into()) };
                            texts = merged;
                            carried
                        }
                        _ => page_not_used(&name()?, tidy, false),
                    },
                    // A later proposal of the same employee's took the folder.
                    (Some(_), Some(_)) | (None, Some(_)) => page_not_used(&name()?, tidy, true),
                    // Its base is gone, so what changed since cannot be told.
                    (Some(_), None) => page_not_used(&name()?, tidy, false),
                    // Made before bases were kept: used only when it loses nothing, brings nothing back and adds only
                    // what its card says.
                    (None, None) => {
                        let (page_new, new_refs) = texts.split_last().map(|((_, page), refs)| {
                            (page.as_str(), refs.iter().map(|(f, t)| (f.trim_start_matches("references/").to_string(), t.clone())).collect::<BTreeMap<_, _>>())
                        }).unwrap_or_default();
                        let folder = own_skills::references_dir(&employees).to_string_lossy().into_owned();
                        let saved_refs: Vec<String> = dir.map(|d| d.join(own_skills::REFERENCES)).and_then(|d| fs::read_dir(d).ok()).into_iter().flatten().flatten().map(|f| f.file_name().to_string_lossy().into_owned()).collect();
                        let its_own = saved_refs.len() == references.len() && saved_refs.iter().all(|n| references.contains(n));
                        match brief_fates(&card.brief) {
                            Some(lines) if its_own
                                && proposal_losses(&page_now, &refs_now, page_new, &new_refs, &lines, &folder).is_empty()
                                && unseen_lines(&present, page_new, &new_refs, &lines, &folder).is_empty() => Carried::AsShown,
                            _ => page_not_used(&name()?, tidy, false),
                        }
                    }
                };
                if !matches!(carried, Carried::Stale { .. }) {
                    self.record_together(db, &run.employee_id, &texts)?;
                }
                return Ok(carried);
            }
            Some(Proposal::Owns) => {
                record(db, &self.employee_dir(&run.employee_id), &run.employee_id, own_skills::OWN, own_skills::OWN_FILE, Some(&saved()?), None)?;
            }
            Some(Proposal::Profile(change)) => {
                // Only what the card shows you: not if the file was edited since, or the profile changed under it.
                let e = db.employee(&run.employee_id)?.ok_or_else(|| AppError::not_found("employee not found"))?;
                if saved()? != change.text(&e) {
                    return Err(AppError::conflict(format!("{}'s profile or this update changed since the card went up, so nothing was changed. Answer No and ask them to propose it again.", e.name)));
                }
                self.change_profile(db, &run.employee_id, change)?;
            }
            // Its reply run, which `answer_card` starts with the rest of the answers, is all it does.
            Some(Proposal::Resume { .. }) | None => {}
        }
        Ok(Carried::AsShown)
    }
}

impl Office {
    /// Writes each (file, text) of the company page and its shared references, then keeps a revision of each that
    /// changed, all in one transaction, so they change together: when a write fails, or the revisions cannot be kept,
    /// every file it began to write, even one written only part way, gets its earlier text back and no revision is kept.
    fn record_together(&self, db: &Store, employee_id: &str, texts: &[(String, String)]) -> Result<()> {
        self.record_together_with(db, employee_id, texts, &|path, text| own_skills::write_recorded(path, own_skills::COMPANY, text))
    }

    /// `record_together`, writing each file with `write`.
    fn record_together_with(&self, db: &Store, employee_id: &str, texts: &[(String, String)], write: &dyn Fn(&Path, Option<&str>) -> Result<()>) -> Result<()> {
        let dir = self.employee_dir(employee_id);
        let at = now();
        let mut done: Vec<(PathBuf, SkillRevision)> = vec![];
        let written = texts.iter().try_for_each(|(file, text)| -> Result<()> {
            let path = own_skills::recorded_path(&dir, own_skills::COMPANY, file)?;
            let Some(fc) = own_skills::file_change(own_skills::COMPANY, file, fs::read_to_string(&path).ok(), Some(text.clone())) else { return Ok(()) };
            // Remembered before the write, so a write that fails part way is put back too.
            done.push((path.clone(), own_skills::revision(fc, None, at)));
            write(&path, Some(text))
        });
        let kept = written.and_then(|()| db.tx(|| done.iter().try_for_each(|(_, rev)| db.insert_revision(employee_id, rev))));
        if let Err(err) = kept {
            for (path, rev) in done.iter().rev() {
                if let Err(e) = write(path, rev.before.as_deref()) {
                    log!("putting {} back after a failed write: {e}", path.display());
                }
            }
            return Err(err);
        }
        Ok(())
    }
}

/// The file beside a company page proposal that keeps the files it was made against (`save_base`).
const BASE: &str = "company-page-base.json";

/// What a tidy hears when its company page proposal could not be used.
const TOLD_STALE: &str = "Not used, and nothing was changed: the company page or a shared reference changed since you proposed this, in a way your version cannot be combined with. Propose it again against the page as it is now.";

/// What a run whose edit to the company page was put back hears when that edit could not be used. Only a tidy proposes
/// the whole page, so it is pointed to a line.
const TOLD_PUT_BACK: &str = "Not used, and nothing was changed: the company page changed since your edit to it was put back, in a way your edit cannot be combined with. If a line of it still matters, propose that line with propose_company_line.";

/// What its proposer hears when a later proposal of theirs took a company page proposal's place.
const TOLD_REPLACED: &str = "Not used, and nothing was changed: a newer proposal of yours to the company page took this one's place.";

/// What its proposer hears when a company page proposal was used together with what changed since.
const TOLD_COMBINED: &str = "Used: your change to the company page is on it now, combined with what changed on it since you proposed it.";

/// The files of the company page a proposal was made against, each (`CLAUDE.md`, `references/<name>`) with its text
/// then (None: it did not exist), under the id its card carries (`Proposal::CompanyPage`).
#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct Base {
    id: String,
    files: BTreeMap<String, Option<String>>,
}

/// What carrying out a proposal did, for the answer its proposer hears.
#[derive(Debug, PartialEq)]
pub(super) enum Carried {
    /// Written as the card showed it, or nothing to write.
    AsShown,
    /// Written together with what changed in the same files since it was proposed; what its proposer is told.
    Combined(String),
    /// Nothing written: `told` is what its proposer hears, `why` what you are told.
    Stale { told: String, why: String },
}

/// What you are told when a proposal of `name`'s was not used because the company page changed since. Pure.
fn changed_since(name: &str) -> String {
    format!("Nothing was changed, because the company page changed since {name} proposed this. {name} was told to propose it again against the page as it is now.")
}

/// A company page proposal of `name`'s that was not used: `replaced` by a later proposal of theirs, or out of date with
/// the page. A `tidy` can propose the whole page again; any other run had its edit put back, and can propose a line.
/// Pure.
fn page_not_used(name: &str, tidy: bool, replaced: bool) -> Carried {
    let (told, why) = match (replaced, tidy) {
        (true, _) => (TOLD_REPLACED, format!("Nothing was changed, because a newer proposal of {name}'s to the company page took this one's place.")),
        (false, true) => (TOLD_STALE, changed_since(name)),
        (false, false) => (TOLD_PUT_BACK, format!("Nothing was changed, because the company page changed since {name}'s edit was put back. {name} was told to propose any line of it that still matters on its own.")),
    };
    Carried::Stale { told: told.into(), why }
}

/// `proposed`, made against `base`, with what changed from `base` to `now` kept beside it: `proposed` itself when
/// nothing did, a three-way merge of the lines when something did, and None when both changed the same lines. A
/// missing file reads as empty. A missing final newline is no change: each is compared and merged with one, and a
/// merge keeps the ending `now` has. Pure.
fn combined(base: Option<&str>, now: Option<&str>, proposed: &str) -> Option<String> {
    let ended = |t: &str| if t.is_empty() || t.ends_with('\n') { t.to_string() } else { format!("{t}\n") };
    let (base, now_text) = (ended(base.unwrap_or_default()), now.unwrap_or_default());
    let (now_ended, proposed_ended) = (ended(now_text), ended(proposed));
    if now_ended == base || now_ended == proposed_ended {
        return Some(proposed.to_string());
    }
    let merged = diffy::merge(&base, &now_ended, &proposed_ended).ok()?;
    if now_text.is_empty() || now_text.ends_with('\n') {
        return Some(merged);
    }
    Some(merged.strip_suffix('\n').map(String::from).unwrap_or(merged))
}

/// The (file, text) to write for a proposal's `texts`, made against `base`, now that the files read `now`, each
/// `combined`. None when one cannot be combined, or when a line in `base` that is in none of the files now (`present`,
/// the page and every shared reference as `bare_lines`) would be written back: taken off since, it stays off. Pure.
fn reconciled(base: &BTreeMap<String, Option<String>>, now: &BTreeMap<String, Option<String>>, texts: &[(String, String)], present: &[&str]) -> Option<Vec<(String, String)>> {
    let mut out = vec![];
    for (file, text) in texts {
        out.push((file.clone(), combined(base.get(file)?.as_deref(), now.get(file).cloned().flatten().as_deref(), text)?));
    }
    let gone: Vec<&str> = base.values().flatten().flat_map(|t| bare_lines(t)).filter(|l| !present.contains(l)).collect();
    let back = out.iter().any(|(_, t)| bare_lines(t).iter().any(|l| gone.contains(l)));
    (!back).then_some(out)
}

/// The lines' fates as `fates_brief` wrote them on a card, for a proposal kept without its base. None when a row does
/// not read as `fates_brief` writes it. Pure.
fn brief_fates(brief: &[BriefRow]) -> Option<Vec<LineFate>> {
    let quoted = |l: &str| l.strip_prefix("- \"").map(String::from);
    let mut out = vec![];
    for row in brief {
        let lines = row.text.lines().filter(|l| !l.trim().is_empty());
        match row.label.as_str() {
            "Moved" => {
                let mut to = None;
                for l in lines {
                    match l.strip_prefix("To ").and_then(|n| n.strip_suffix(':')) {
                        Some(name) => to = Some(name.to_string()),
                        None => out.push(LineFate { line: l.strip_prefix("- ")?.to_string(), fate: Fate::Moved(to.clone()?) }),
                    }
                }
            }
            "Merged" | "Shortened" => {
                let (between, fate): (&str, fn(String) -> Fate) = if row.label == "Merged" { ("\" into \"", Fate::Merged) } else { ("\" now reads \"", Fate::Shortened) };
                for l in lines {
                    let rest = quoted(l)?;
                    let (line, new) = rest.strip_suffix('"')?.split_once(between)?;
                    out.push(LineFate { line: line.into(), fate: fate(new.into()) });
                }
            }
            "Dropped" => {
                for l in lines {
                    let (line, why) = quoted(l)?.split_once("\": ").map(|(a, b)| (a.to_string(), b.to_string()))?;
                    out.push(LineFate { line, fate: Fate::Dropped(why) });
                }
            }
            _ => return None,
        }
    }
    Some(out)
}

/// Where a line of the company page, or of a shared reference, went in a tidy's proposal, as the tidy says.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Fate {
    /// Word for word into this shared reference, by file name.
    Moved(String),
    /// Into this line, which now says it together with another.
    Merged(String),
    /// Now reads as this line.
    Shortened(String),
    /// Taken off, for this reason.
    Dropped(String),
}

/// A line not kept word for word, as the page or reference has it now, and where it went.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct LineFate {
    pub line: String,
    pub fate: Fate,
}

/// The `lines` input of `propose_company_page`: each item a `line` and exactly one of `moved`, `merged`, `shortened` or
/// `dropped`, none of them empty. Missing or null is none.
fn line_fates(raw: Option<&Value>) -> Result<Vec<LineFate>> {
    let Some(raw) = raw.filter(|v| !v.is_null()) else { return Ok(vec![]) };
    let shape = || AppError::invalid("lines is a list of { line, and one of moved, merged, shortened or dropped }");
    raw.as_array().ok_or_else(shape)?.iter().map(|item| {
        let s = |k: &str| item.get(k).and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()).map(String::from);
        let line = s("line").ok_or_else(shape)?;
        let given: Vec<Fate> = [s("moved").map(Fate::Moved), s("merged").map(Fate::Merged), s("shortened").map(Fate::Shortened), s("dropped").map(Fate::Dropped)].into_iter().flatten().collect();
        match <[Fate; 1]>::try_from(given) {
            Ok([fate]) => Ok(LineFate { line, fate }),
            Err(_) => Err(AppError::invalid(format!("Give \"{line}\" exactly one of moved (the reference's file name), merged (the line it is now part of), shortened (its new wording) or dropped (why)."))),
        }
    }).collect()
}

/// The `references` input of `propose_company_page`: each reference's file name and its whole text, ending in a newline.
/// Missing or null is none.
fn proposed_references(raw: Option<&Value>) -> Result<BTreeMap<String, String>> {
    let Some(raw) = raw.filter(|v| !v.is_null()) else { return Ok(BTreeMap::new()) };
    let shape = || AppError::invalid("references maps each reference's file name to its whole text as it should read");
    raw.as_object().ok_or_else(shape)?.iter().map(|(name, t)| Ok((name.trim().to_string(), format!("{}\n", t.as_str().ok_or_else(shape)?.trim())))).collect()
}

/// A line as proposals compare it: trimmed, and a bullet by its text.
fn bare(line: &str) -> &str {
    cards::page_bullet(line).unwrap_or(line.trim())
}

/// A line is a heading, not a bullet whose text starts with `#`.
fn heading(line: &str) -> bool {
    line.trim_start().starts_with('#')
}

/// The lines of a page or reference as proposals compare them, without blank lines and headings.
fn bare_lines(text: &str) -> Vec<&str> {
    text.lines().filter(|l| !heading(l)).map(bare).filter(|l| !l.is_empty()).collect()
}

/// The shared references `page` points to by their path in `folder`. Pure.
fn named_references(page: &str, folder: &str) -> Vec<String> {
    let needle = format!("{folder}/");
    let name = |rest: &str| rest.chars().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')).collect::<String>().trim_end_matches('.').to_string();
    page.match_indices(&needle).map(|(i, _)| name(&page[i + needle.len()..])).filter(|n| !n.is_empty()).collect()
}

/// What a tidy's proposal would lose, one line each, quoting the line; empty when nothing is lost. Every line of the
/// page now must be on the new page word for word or in `lines`, and every line of a reference it changes must still be
/// on the page or in a reference, or in `lines`. A moved line must be word for word in its reference, which the new page
/// names by its path in `folder`; a merged or shortened line's new form must be on the new page or in a reference; a
/// reference the new page names must exist, and one the proposal writes lines to must be named by the new page; and a
/// line new in a reference must be one `lines` accounts for, so nothing enters a reference unseen. Lines are compared as `bare_lines`, and a heading in `lines` is let be. Pure.
pub(super) fn proposal_losses(page: &str, refs_now: &BTreeMap<String, String>, new_page: &str, new_refs: &BTreeMap<String, String>, lines: &[LineFate], folder: &str) -> Vec<String> {
    let mut out: Vec<String> = new_refs.keys().filter(|n| !own_skills::reference_name(n)).map(|n| format!("\"{n}\" is not a reference name: use letters, digits, - and _, ending in .md.")).collect();
    let after: BTreeMap<&str, Vec<&str>> = refs_now.iter().chain(new_refs).map(|(n, t)| (n.as_str(), bare_lines(t))).collect();
    let named = named_references(new_page, folder);
    out.extend(named.iter().filter(|n| !after.contains_key(n.as_str())).map(|n| format!("The new page points to {folder}/{n}, which does not exist.")));
    let new_page_lines = bare_lines(new_page);
    let anywhere = |l: &str| new_page_lines.contains(&l) || after.values().any(|ls| ls.contains(&l));
    let listed = |l: &str| lines.iter().any(|f| bare(&f.line) == l);
    let page_lines = bare_lines(page);
    out.extend(page_lines.iter().filter(|l| !new_page_lines.contains(l) && !listed(l)).map(|l| format!("Not on the new page and not in lines: \"{l}\"")));
    for (name, now) in refs_now.iter().filter(|(n, _)| new_refs.contains_key(*n)) {
        out.extend(bare_lines(now).into_iter().filter(|l| !anywhere(l) && !listed(l)).map(|l| format!("Not in the new {name} and not in lines: \"{l}\"")));
    }
    let was = |l: &str| page_lines.contains(&l) || refs_now.values().any(|t| bare_lines(t).contains(&l));
    for f in lines {
        let l = bare(&f.line);
        if heading(&f.line) {
            continue;
        }
        if !was(l) {
            out.push(format!("In lines but not on the page now: \"{l}\""));
            continue;
        }
        match &f.fate {
            Fate::Moved(name) => {
                if !after.get(name.as_str()).is_some_and(|ls| ls.contains(&l)) {
                    out.push(format!("Moved to {name} but not in it word for word: \"{l}\""));
                }
                if !named.contains(name) {
                    out.push(format!("Moved to {name}, but the new page does not point to {folder}/{name}: \"{l}\""));
                }
            }
            Fate::Merged(new) | Fate::Shortened(new) if !anywhere(bare(new)) => out.push(format!("Its new form is on neither the new page nor a reference: \"{new}\"")),
            _ => {}
        }
    }
    let accounted: Vec<&str> = lines.iter().filter_map(|f| match &f.fate {
        Fate::Moved(_) => Some(bare(&f.line)),
        Fate::Merged(new) | Fate::Shortened(new) => Some(bare(new)),
        Fate::Dropped(_) => None,
    }).collect();
    let moved_to = |n: &str| lines.iter().any(|f| matches!(&f.fate, Fate::Moved(m) if m == n));
    out.extend(new_refs.iter().filter(|(n, t)| !bare_lines(t).is_empty() && !named.contains(n) && !moved_to(n)).map(|(n, _)| format!("The new page does not point to {folder}/{n}, so nobody would open it.")));
    for (name, text) in new_refs {
        let now = refs_now.get(name).map(|t| bare_lines(t)).unwrap_or_default();
        out.extend(bare_lines(text).into_iter().filter(|l| !now.contains(l) && !accounted.contains(l)).map(|l| format!("New in {name}, which holds only lines moved from the page: \"{l}\"")));
    }
    out
}

/// The lines a proposal made before bases were kept would write that are in no file now (`present`, the page and every
/// shared reference as `bare_lines`), quoted; empty when there are none. Without its base nobody can tell a line new in
/// it from one taken off since, so only the new form of a line its card says was merged or shortened, and a line that
/// points into the references `folder`, may be new. Pure.
fn unseen_lines(present: &[&str], new_page: &str, new_refs: &BTreeMap<String, String>, lines: &[LineFate], folder: &str) -> Vec<String> {
    let new_forms: Vec<&str> = lines.iter().filter_map(|f| match &f.fate {
        Fate::Merged(new) | Fate::Shortened(new) => Some(bare(new)),
        Fate::Moved(_) | Fate::Dropped(_) => None,
    }).collect();
    let pointer = format!("{folder}/");
    std::iter::once(new_page)
        .chain(new_refs.values().map(String::as_str))
        .flat_map(bare_lines)
        .filter(|l| !present.contains(l) && !new_forms.contains(l) && !l.contains(&pointer))
        .map(|l| format!("\"{l}\""))
        .collect()
}

/// The card's one line on where the lines went, such as "Moves 12 lines to shared references, merges 2, drops 1." Pure.
fn fates_summary(lines: &[LineFate]) -> String {
    let count = |want: fn(&Fate) -> bool| lines.iter().filter(|f| want(&f.fate)).count();
    let moved = count(|f| matches!(f, Fate::Moved(_)));
    let parts = [
        (moved > 0).then(|| format!("moves {moved} {} to shared references", if moved == 1 { "line" } else { "lines" })),
        Some(count(|f| matches!(f, Fate::Merged(_)))).filter(|&n| n > 0).map(|n| format!("merges {n}")),
        Some(count(|f| matches!(f, Fate::Shortened(_)))).filter(|&n| n > 0).map(|n| format!("shortens {n}")),
        Some(count(|f| matches!(f, Fate::Dropped(_)))).filter(|&n| n > 0).map(|n| format!("drops {n}")),
    ];
    let text = parts.into_iter().flatten().collect::<Vec<_>>().join(", ");
    let mut chars = text.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect::<String>() + ".").unwrap_or_default()
}

/// The card's brief: a row for each kind of change, listing every line it touches, the moved ones under their
/// reference. Pure.
fn fates_brief(lines: &[LineFate]) -> Vec<BriefRow> {
    let mut moved: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let (mut merged, mut shortened, mut dropped) = (vec![], vec![], vec![]);
    for f in lines {
        let l = bare(&f.line);
        match &f.fate {
            Fate::Moved(name) => moved.entry(name.as_str()).or_default().push(format!("- {l}")),
            Fate::Merged(new) => merged.push(format!("- \"{l}\" into \"{}\"", bare(new))),
            Fate::Shortened(new) => shortened.push(format!("- \"{l}\" now reads \"{}\"", bare(new))),
            Fate::Dropped(why) => dropped.push(format!("- \"{l}\": {why}")),
        }
    }
    let moved: Vec<String> = moved.into_iter().map(|(name, ls)| format!("To {name}:\n\n{}", ls.join("\n"))).collect();
    [("Moved", moved.join("\n\n")), ("Merged", merged.join("\n")), ("Shortened", shortened.join("\n")), ("Dropped", dropped.join("\n"))]
        .into_iter()
        .filter(|(_, text)| !text.is_empty())
        .map(|(label, text)| BriefRow { label: label.into(), text, shows: None })
        .collect()
}

/// What happens to a guarded file a run changed while you were not in it.
#[derive(Debug, PartialEq)]
pub(super) enum GuardedAction {
    /// The run did not write it: someone else did, and their run or editor records it.
    Leave,
    PutBack,
    /// Shown to you but kept: putting it back could lose your own edit.
    FlagOnly,
}

/// Decides by what this run did, not by what else is running. Pure.
pub(super) fn guarded_action(wrote: bool, ceo_talking: bool, revised_since_start: bool) -> GuardedAction {
    match (wrote, ceo_talking || revised_since_start) {
        (false, _) => GuardedAction::Leave,
        (true, true) => GuardedAction::FlagOnly,
        (true, false) => GuardedAction::PutBack,
    }
}

/// (added, removed): the lines only `now` has and the lines only `before` has, trimmed, without blank lines and
/// headings, each joined with "; " and clipped to 500 characters. Pure.
fn line_changes(before: Option<&str>, now: Option<&str>) -> (String, String) {
    let (added, removed) = changed_lines(before.unwrap_or_default(), now.unwrap_or_default());
    (claude::clip(&added.join("; "), 500), claude::clip(&removed.join("; "), 500))
}

/// (added, removed): the lines only `now` has and the lines only `before` has, trimmed, without blank lines and
/// headings, in page order. Pure.
pub(super) fn changed_lines<'a>(before: &'a str, now: &'a str) -> (Vec<&'a str>, Vec<&'a str>) {
    fn lines(t: &str) -> Vec<&str> {
        t.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).collect()
    }
    fn only<'a>(xs: &[&'a str], ys: &[&str]) -> Vec<&'a str> {
        xs.iter().filter(|x| !ys.contains(x)).copied().collect()
    }
    let (b, n) = (lines(before), lines(now));
    (only(&n, &b), only(&b, &n))
}

/// `page` with `line` as a bullet under its `## <section>` heading (any case), in place of the bullets it `replaces`.
/// Each replaced bullet is removed wherever it sits, and one already gone is skipped. The line takes the place of
/// the first replaced bullet still there when that bullet is under `section`, and otherwise goes in as `added_line`
/// puts it. Pure.
fn with_line(page: &str, section: &str, line: &str, replaces: &[String]) -> String {
    let bullet = format!("- {line}");
    let mut lines: Vec<String> = page.lines().map(String::from).collect();
    let replaced = |l: &str| cards::page_bullet(l).is_some_and(|b| replaces.iter().any(|r| r == b));
    let mut gone: Vec<usize> = (0..lines.len()).filter(|&i| replaced(&lines[i])).collect();
    if gone.is_empty() {
        return added_line(page, section, line);
    }
    let under = |lines: &[String], i: usize| {
        let heading = lines[..i].iter().rev().find(|l| l.starts_with("# ") || l.starts_with("## "));
        heading.and_then(|h| h.strip_prefix("## ")).is_some_and(|h| h.trim().eq_ignore_ascii_case(section))
    };
    let first = replaces.iter().find_map(|r| gone.iter().copied().find(|&i| cards::page_bullet(&lines[i]) == Some(r.as_str())));
    let there = (0..lines.len()).any(|i| !gone.contains(&i) && lines[i].trim() == bullet && under(&lines, i));
    let placed = first.filter(|&i| !there && under(&lines, i));
    if let Some(i) = placed {
        lines[i] = bullet;
        gone.retain(|&g| g != i);
    }
    for &i in gone.iter().rev() {
        lines.remove(i);
        // A section left empty keeps one blank line between its heading and the next, not two.
        if i > 0 && lines[i - 1].trim().is_empty() && lines.get(i).is_none_or(|l| l.trim().is_empty()) {
            lines.remove(if i < lines.len() { i } else { i - 1 });
        }
    }
    let text = lines.join("\n") + "\n";
    if placed.is_some() { text } else { added_line(&text, section, line) }
}

/// `page` with `line` as a bullet under its `## <section>` heading (any case): first in a section that says it is
/// newest first, else after the section's last line. A missing section is added at the end, and a line already
/// there is not added again. Pure.
fn added_line(page: &str, section: &str, line: &str) -> String {
    let bullet = format!("- {line}");
    let mut lines: Vec<String> = page.lines().map(String::from).collect();
    let heading = |l: &str| l.strip_prefix("## ").is_some_and(|h| h.trim().eq_ignore_ascii_case(section));
    let Some(start) = lines.iter().position(|l| heading(l)) else {
        let mut out = page.trim_end().to_string();
        if !out.is_empty() {
            out += "\n\n";
        }
        return format!("{out}## {section}\n\n{bullet}\n");
    };
    let end = lines[start + 1..].iter().position(|l| l.starts_with("# ") || l.starts_with("## ")).map_or(lines.len(), |i| start + 1 + i);
    let body = &lines[start + 1..end];
    if body.iter().any(|l| l.trim() == bullet) {
        return page.to_string();
    }
    let bulleted = |l: &str| l.trim_start().starts_with("- ");
    let first = body.iter().position(|l| bulleted(l)).filter(|_| body.iter().any(|l| l.to_lowercase().contains("newest first")));
    let (at, after) = match first {
        Some(i) => (start + 1 + i, None),
        None => match body.iter().rposition(|l| !l.trim().is_empty()) {
            Some(i) => (start + 2 + i, Some(body[i].clone())),
            None => (start + 1, None),
        },
    };
    // A bullet goes straight under another; after a heading or a line of text, a blank line comes first.
    let mut add = vec![bullet];
    if first.is_none() && !after.is_some_and(|l| bulleted(&l)) {
        add.insert(0, String::new());
    }
    for (k, l) in add.into_iter().enumerate() {
        lines.insert(at + k, l);
    }
    lines.join("\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{self, open_office, temp_path};

    #[tokio::test]
    async fn a_change_to_what_they_own_put_back_comes_to_you_as_a_card_to_use() {
        let dir = temp_path("own-proposal");
        let e = fixtures::employee();
        let mut run = Run::new(&e.id, RunKind::Manual, "Review your week.".into(), now());
        run.state = RunState::Succeeded;
        run.ended_at = Some(now());
        {
            fs::create_dir_all(&dir).unwrap();
            let db = Store::open(&dir.join("office.db")).unwrap();
            db.save_employee(&e).unwrap();
            db.set_held_until(Some(now() + chrono::Duration::hours(1))).unwrap();
            assert!(db.insert_run(&run, &run.id).unwrap());
        }
        let office = open_office(&dir).await;
        let own = office.employee_dir(&e.id).join(own_skills::OWN_FILE);
        let (before, theirs) = ("The signups.".to_string(), "The signups and the churn.".to_string());
        fs::create_dir_all(own.parent().unwrap()).unwrap();
        fs::write(&own, &theirs).unwrap();
        let key = (own_skills::OWN.to_string(), own_skills::OWN_FILE.to_string());
        office.put_back_guarded(&run, &e, &key, Some(&before), Some(&theirs), GuardedAction::PutBack).unwrap();
        assert_eq!(fs::read_to_string(&own).unwrap(), before, "put back until you decide");
        let card = office.run(&run.id).unwrap().cards.remove(0);
        assert_eq!((card.message.as_str(), card.key.as_deref(), card.proposal.clone()), ("Use Ada's update to what they own?", Some("owns:ada"), Some(Proposal::Owns)));
        assert_eq!(card.why.as_deref(), Some("Adds \"The signups and the churn.\", removes \"The signups.\""));
        let saved = card.file.clone().unwrap();
        assert!(Path::new(&saved).ends_with("workspace/proposals/what-you-own.md") && fs::read_to_string(&saved).unwrap() == theirs, "{saved}");
        assert!(office.run(&run.id).unwrap().flags().next().is_none(), "a card in place of the flag");

        let told = office.answer_card(&run.id, 0, CardReply::Choice { index: 0 }).unwrap();
        assert_eq!(fs::read_to_string(&own).unwrap(), theirs, "Use it writes their version in");
        assert!(told[0].prompt.ends_with("Used: your update to what you own is in what-you-own.md now."), "{}", told[0].prompt);
        assert_eq!(office.skill_history(&e.id).unwrap()[0].after.as_deref(), Some(theirs.as_str()), "recorded, so it can be undone");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    /// A tidy run of Ada's, running, and a manual run beside it, in an office at `dir`.
    async fn tidy_office(dir: &Path) -> (Office, Employee, Run, Run) {
        let e = fixtures::employee();
        let mut tidy = Run::new(&e.id, RunKind::Tidy { reason: TidyReason::Auto, signature: vec![], plan: None }, "Tidy your skills.".into(), now());
        tidy.state = RunState::Running;
        let manual = Run::new(&e.id, RunKind::Manual, "Review your week.".into(), now());
        {
            fs::create_dir_all(dir).unwrap();
            let db = Store::open(&dir.join("office.db")).unwrap();
            db.save_employee(&e).unwrap();
            db.set_held_until(Some(now() + chrono::Duration::hours(1))).unwrap();
            assert!(db.insert_run(&tidy, &tidy.id).unwrap() && db.insert_run(&manual, &manual.id).unwrap());
        }
        let office = open_office(dir).await;
        lock(&office.0.active).insert(tidy.id.clone(), Active { token: "t".into(), employee_id: e.id.clone(), ..Default::default() });
        (office, e, tidy, manual)
    }

    #[tokio::test]
    async fn a_tidy_puts_its_version_of_the_company_page_to_you_and_leaves_the_page_alone() {
        let dir = temp_path("page-proposal");
        let (office, e, tidy, manual) = tidy_office(&dir).await;
        let page = "## What we sell\n\n- Garden tools (Ada, 5 Nov 2026)\n- Garden tools and seeds (Ada, 9 Nov 2026)\n";
        office.save_company_page(page, None).unwrap();
        let tidied = "## What we sell\n\n- Garden tools and seeds (Ada, 9 Nov 2026)";
        let propose = |run: &Run, args: Value| office.propose_company_page_tool(&run.id, &e, &args).map_err(|err| err.message);
        assert_eq!(propose(&manual, json!({ "text": tidied })).unwrap_err(), "propose_company_page is only for a tidy run that is asked to tidy the company page");
        assert_eq!(propose(&tidy, json!({ "text": page })).unwrap_err(), "That is the page as it is now, so there is nothing to propose.");
        let silent = propose(&tidy, json!({ "text": tidied })).unwrap_err();
        assert!(silent.starts_with("Nothing was proposed, because it would lose lines:\n- Not on the new page and not in lines: \"Garden tools (Ada, 5 Nov 2026)\"\n"), "{silent}");
        let merged = json!([{ "line": "- Garden tools (Ada, 5 Nov 2026)", "merged": "Garden tools and seeds (Ada, 9 Nov 2026)" }]);
        propose(&tidy, json!({ "text": tidied, "lines": merged })).unwrap();
        assert_eq!(office.company_page().unwrap().text, page, "only your tap writes it");
        let card = lock(&office.0.active)[&tidy.id].cards[0].clone();
        assert_eq!((card.message.as_str(), card.key.as_deref()), ("Use Ada's change to the company page?", Some("company-page:ada")));
        let Some(Proposal::CompanyPage { references, id: Some(id) }) = card.proposal.clone() else { panic!("{:?}", card.proposal) };
        assert!(references.is_empty());
        let base: Base = serde_json::from_str(&fs::read_to_string(Path::new(card.file.as_deref().unwrap()).with_file_name(BASE)).unwrap()).unwrap();
        assert_eq!((base.id, base.files), (id, BTreeMap::from([(own_skills::COMPANY_FILE.to_string(), Some(page.to_string()))])), "kept beside it under the card's id");
        assert_eq!(card.why.as_deref(), Some("Merges 1."));
        assert_eq!(card.brief, [BriefRow { label: "Merged".into(), text: "- \"Garden tools (Ada, 5 Nov 2026)\" into \"Garden tools and seeds (Ada, 9 Nov 2026)\"".into(), shows: None }]);
        assert_eq!(fs::read_to_string(card.file.as_deref().unwrap()).unwrap(), format!("{tidied}\n"));
        assert!(!office.0.data_dir.join("employees").join(own_skills::REFERENCES).exists(), "a page with no references makes none");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_tidy_moves_a_line_to_a_shared_reference_and_your_tap_writes_both() {
        let dir = temp_path("page-references");
        let (office, e, tidy, _) = tidy_office(&dir).await;
        let employees = office.0.data_dir.join("employees");
        let folder = own_skills::references_dir(&employees);
        let page = "# Company page\n\n## How things work here\n\n- Cards stay plain (Ada, 1 Nov 2026)\n- Forum replies are one line, then why Zoë made it (Ada, 2 Nov 2026)\n- Café orders go to Kofi, every Monday, before noon (Ada, 3 Nov 2026)\n- The old fax is checked daily (Ada, 4 Nov 2026)\n";
        office.save_company_page(page, None).unwrap();
        let pointer = format!("- Before you write a forum reply, read `{}/forums.md`.", folder.display());
        let tidied = format!("# Company page\n\n## How things work here\n\n- Cards stay plain (Ada, 1 Nov 2026)\n- Café orders go to Kofi on Mondays (Ada, 3 Nov 2026)\n{pointer}\n");
        let forums = "# Forums\n\n- Forum replies are one line, then why Zoë made it (Ada, 2 Nov 2026)";
        let lines = json!([
            { "line": "Forum replies are one line, then why Zoë made it (Ada, 2 Nov 2026)", "moved": "forums.md" },
            { "line": "Café orders go to Kofi, every Monday, before noon (Ada, 3 Nov 2026)", "shortened": "Café orders go to Kofi on Mondays (Ada, 3 Nov 2026)" },
            { "line": "The old fax is checked daily (Ada, 4 Nov 2026)", "dropped": "The fax is gone." }
        ]);
        office.propose_company_page_tool(&tidy.id, &e, &json!({ "text": tidied, "references": { "forums.md": forums }, "lines": lines })).unwrap();
        assert_eq!(office.company_page().unwrap().text, page, "only your tap writes it");
        assert!(!folder.exists(), "nor any reference");
        let card = lock(&office.0.active)[&tidy.id].cards[0].clone();
        assert!(matches!(&card.proposal, Some(Proposal::CompanyPage { references, id: Some(_) }) if references == &["forums.md"]), "{:?}", card.proposal);
        assert_eq!(card.why.as_deref(), Some("Moves 1 line to shared references, shortens 1, drops 1."));
        let rows: Vec<(&str, &str)> = card.brief.iter().map(|r| (r.label.as_str(), r.text.as_str())).collect();
        assert_eq!(rows, [
            ("Moved", "To forums.md:\n\n- Forum replies are one line, then why Zoë made it (Ada, 2 Nov 2026)"),
            ("Shortened", "- \"Café orders go to Kofi, every Monday, before noon (Ada, 3 Nov 2026)\" now reads \"Café orders go to Kofi on Mondays (Ada, 3 Nov 2026)\""),
            ("Dropped", "- \"The old fax is checked daily (Ada, 4 Nov 2026)\": The fax is gone."),
        ]);

        office.carry_out(&office.db(), &tidy, &card).unwrap();
        assert_eq!(office.company_page().unwrap().text, tidied);
        assert_eq!(own_skills::references(&employees), BTreeMap::from([("forums.md".to_string(), format!("{forums}\n"))]));
        let mut changed: Vec<String> = office.skill_history(&e.id).unwrap().into_iter().map(|r| format!("{}/{}", r.change.skill, r.change.file)).collect();
        changed.sort();
        assert_eq!(changed, ["@company/CLAUDE.md", "@company/references/forums.md"], "each is a revision, so it can be undone");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn the_page_and_its_references_change_together_or_not_at_all() {
        let dir = temp_path("page-together");
        let (office, e, _, _) = tidy_office(&dir).await;
        let folder = own_skills::references_dir(&office.0.data_dir.join("employees"));
        fs::create_dir_all(folder.join("b.md")).unwrap();
        fs::write(folder.join("a.md"), "- Old ünïcode line.\n").unwrap();
        let texts = [("references/a.md".to_string(), "- New line.\n".to_string()), ("references/b.md".to_string(), "- Cannot be written.\n".to_string())];
        let db = office.db();
        assert!(office.record_together(&db, &e.id, &texts).is_err());
        assert_eq!(fs::read_to_string(folder.join("a.md")).unwrap(), "- Old ünïcode line.\n", "put back when a later write fails");
        drop(db);
        assert!(office.skill_history(&e.id).unwrap().is_empty(), "and no revision says otherwise");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Ada's tidy, finished so its cards wait for you, and Bo's finished run, in an office at `dir` whose company page
    /// reads `page`.
    async fn finished_tidy(dir: &Path, page: &str) -> (Office, Employee, Run, Employee, Run) {
        let (e, bo) = (fixtures::employee(), fixtures::employee_named("Bo"));
        let (tidy, bos) = {
            fs::create_dir_all(dir).unwrap();
            let db = Store::open(&dir.join("office.db")).unwrap();
            db.save_employee(&e).unwrap();
            db.save_employee(&bo).unwrap();
            db.set_held_until(Some(now() + chrono::Duration::hours(1))).unwrap();
            let tidy = fixtures::saved_run(&db, &e, RunKind::Tidy { reason: TidyReason::Auto, signature: vec![], plan: None }, "Tidy your skills.", RunState::Succeeded, 5, None);
            (tidy, fixtures::saved_run(&db, &bo, RunKind::Manual, "Review your week.", RunState::Succeeded, 5, None))
        };
        let office = open_office(dir).await;
        office.save_company_page(page, None).unwrap();
        (office, e, tidy, bo, bos)
    }

    const SELL: &str = "# Company page\n\n## What we sell\n\n- Garden tools (Ada, 5 Nov 2026)\n- Garden tools and seeds (Ada, 9 Nov 2026)\n\n## Who to ask\n\n- Refunds: Bo.\n";

    /// Ada's tidy of `SELL`, which merges its first line into the second, on a card.
    fn propose_merge(office: &Office, e: &Employee, tidy: &Run) -> String {
        let tidied = SELL.replace("- Garden tools (Ada, 5 Nov 2026)\n", "");
        let lines = json!([{ "line": "Garden tools (Ada, 5 Nov 2026)", "merged": "Garden tools and seeds (Ada, 9 Nov 2026)" }]);
        office.propose_company_page_tool(&tidy.id, e, &json!({ "text": tidied, "lines": lines })).unwrap();
        tidied
    }

    /// The card of `run` at `index`, as saved.
    fn card_of(office: &Office, run: &Run, index: usize) -> Card {
        office.run(&run.id).unwrap().cards.remove(index)
    }

    /// Writes `text` over the company page as a run leaves it: straight to the file, with your last save in You made
    /// before that run started.
    fn run_left_page(office: &Office, text: &str) {
        fs::write(own_skills::company_page_path(&office.0.data_dir.join("employees")), text).unwrap();
        *lock(&office.0.company_saved) = None;
    }

    const USE: CardReply = CardReply::Choice { index: 0 };
    const STALE: &str = "Nothing was changed, because the company page changed since Ada proposed this. Ada was told to propose it again against the page as it is now.";

    #[tokio::test]
    async fn using_an_old_tidy_keeps_a_company_line_approved_since() {
        let dir = temp_path("page-stale-line");
        let (office, e, tidy, bo, bos) = finished_tidy(&dir, SELL).await;
        let tidied = propose_merge(&office, &e, &tidy);
        let line = "Café orders: Zoë, before noon.";
        office.propose_company_line_tool(&bos.id, &bo, &json!({ "section": "Who to ask", "line": line, "why": "Asked twice." })).unwrap();
        office.answer_card(&bos.id, 0, USE).unwrap();
        assert!(office.company_page().unwrap().text.ends_with(&format!("- {line}\n")));

        let told = office.answer_card(&tidy.id, 0, USE).unwrap();
        assert_eq!(office.company_page().unwrap().text, format!("{tidied}- {line}\n"), "the tidy and the line approved since");
        assert!(told[0].prompt.ends_with("Used: your change to the company page is on it now, combined with what changed on it since you proposed it."), "{}", told[0].prompt);
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn using_an_old_tidy_keeps_hand_edits_to_the_page_and_a_shared_reference() {
        let dir = temp_path("page-stale-hand");
        let (office, e, tidy, _, _) = finished_tidy(&dir, "").await;
        let folder = own_skills::references_dir(&office.0.data_dir.join("employees"));
        let page = format!("# Company page\n\n## How things work here\n\n- Cards stay plain (Ada, 1 Nov 2026)\n- Forum replies are one line (Ada, 2 Nov 2026)\n- Before a forum reply, read `{}/forums.md`.\n", folder.display());
        office.save_company_page(&page, None).unwrap();
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("forums.md"), "# Forums\n\n- Reply within a day.\n- Never post a price.\n").unwrap();
        let tidied = page.replace("- Forum replies are one line (Ada, 2 Nov 2026)\n", "");
        let forums = "# Forums\n\n- Reply within a day.\n- Never post a price.\n- Forum replies are one line (Ada, 2 Nov 2026)\n";
        let lines = json!([{ "line": "Forum replies are one line (Ada, 2 Nov 2026)", "moved": "forums.md" }]);
        office.propose_company_page_tool(&tidy.id, &e, &json!({ "text": tidied, "references": { "forums.md": forums }, "lines": lines })).unwrap();

        office.save_company_page(&format!("{page}\n## Who to ask\n\n- Café orders: Kofi.\n"), None).unwrap();
        fs::write(folder.join("forums.md"), "# Forums\n\n- Zoë answers forum questions first.\n- Reply within a day.\n- Never post a price.\n").unwrap();
        office.answer_card(&tidy.id, 0, USE).unwrap();
        assert_eq!(office.company_page().unwrap().text, format!("{tidied}\n## Who to ask\n\n- Café orders: Kofi.\n"));
        assert_eq!(fs::read_to_string(folder.join("forums.md")).unwrap(), "# Forums\n\n- Zoë answers forum questions first.\n- Reply within a day.\n- Never post a price.\n- Forum replies are one line (Ada, 2 Nov 2026)\n");
        assert_eq!(office.skill_history(&e.id).unwrap().len(), 2, "one revision each");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_tidy_that_cannot_be_combined_with_a_change_since_changes_nothing() {
        let dir = temp_path("page-stale-conflict");
        let (office, e, tidy, _, _) = finished_tidy(&dir, "").await;
        let folder = own_skills::references_dir(&office.0.data_dir.join("employees"));
        let page = format!("# Company page\n\n## How things work here\n\n- Cards stay plain (Ada, 1 Nov 2026)\n- Forum replies are one line (Ada, 2 Nov 2026)\n- Before a forum reply, read `{}/forums.md`.\n", folder.display());
        office.save_company_page(&page, None).unwrap();
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("forums.md"), "# Forums\n\n- Reply within a day.\n").unwrap();
        let tidied = page.replace("- Forum replies are one line (Ada, 2 Nov 2026)\n", "");
        let lines = json!([{ "line": "Forum replies are one line (Ada, 2 Nov 2026)", "moved": "forums.md" }]);
        let forums = "# Forums\n\n- Reply within a day.\n- Forum replies are one line (Ada, 2 Nov 2026)\n";
        office.propose_company_page_tool(&tidy.id, &e, &json!({ "text": tidied, "references": { "forums.md": forums }, "lines": lines })).unwrap();

        let theirs = "# Forums\n\n- Reply within a day.\n- Zoë answers forum questions first.\n";
        fs::write(folder.join("forums.md"), theirs).unwrap();
        let err = office.answer_card(&tidy.id, 0, USE).unwrap_err();
        assert_eq!(err.message, STALE);
        assert_eq!((office.company_page().unwrap().text, fs::read_to_string(folder.join("forums.md")).unwrap()), (page.clone(), theirs.to_string()), "neither file changes");
        assert!(office.skill_history(&e.id).unwrap().is_empty());
        let answer = card_of(&office, &tidy, 0).answer.unwrap();
        assert_eq!(answer.text, TOLD_STALE, "Ada hears why, and the card is closed so the next tidy can propose again");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_line_taken_off_since_does_not_come_back_through_a_reference() {
        let dir = temp_path("page-stale-gone");
        let (office, e, tidy, _, _) = finished_tidy(&dir, "").await;
        let folder = own_skills::references_dir(&office.0.data_dir.join("employees"));
        let page = format!("# Company page\n\n## How things work here\n\n- Cards stay plain (Ada, 1 Nov 2026)\n- Forum replies are one line (Ada, 2 Nov 2026)\n- Before a forum reply, read `{}/forums.md`.\n", folder.display());
        office.save_company_page(&page, None).unwrap();
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("forums.md"), "# Forums\n\n- Reply within a day.\n").unwrap();
        let tidied = page.replace("- Forum replies are one line (Ada, 2 Nov 2026)\n", "");
        let lines = json!([{ "line": "Forum replies are one line (Ada, 2 Nov 2026)", "moved": "forums.md" }]);
        let forums = "# Forums\n\n- Reply within a day.\n- Forum replies are one line (Ada, 2 Nov 2026)\n";
        office.propose_company_page_tool(&tidy.id, &e, &json!({ "text": tidied, "references": { "forums.md": forums }, "lines": lines })).unwrap();

        office.save_company_page(&tidied, None).unwrap();
        assert_eq!(office.answer_card(&tidy.id, 0, USE).unwrap_err().message, STALE);
        assert_eq!(fs::read_to_string(folder.join("forums.md")).unwrap(), "# Forums\n\n- Reply within a day.\n", "the line you took off stays off");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Makes `run`'s first card look like one raised before proposals kept their base: no base file, no proposal id.
    fn old_shape(office: &Office, run: &Run) {
        let mut r = office.run(&run.id).unwrap();
        let card = &mut r.cards[0];
        let _ = fs::remove_file(Path::new(card.file.as_deref().unwrap()).with_file_name("company-page-base.json"));
        let mut p = serde_json::to_value(&card.proposal).unwrap();
        p.as_object_mut().unwrap().remove("id");
        card.proposal = serde_json::from_value(p).unwrap();
        office.db().save_run(&r).unwrap();
    }

    #[tokio::test]
    async fn a_tidy_proposed_before_bases_were_kept_is_used_only_when_it_loses_nothing() {
        let dir = temp_path("page-no-base");
        let (office, e, tidy, _, _) = finished_tidy(&dir, SELL).await;
        propose_merge(&office, &e, &tidy);
        old_shape(&office, &tidy);
        let edited = format!("{SELL}- Café orders: Zoë.\n");
        office.save_company_page(&edited, None).unwrap();
        assert_eq!(office.answer_card(&tidy.id, 0, USE).unwrap_err().message, STALE, "a line on the page now that it would lose");
        assert_eq!(office.company_page().unwrap().text, edited);

        office.save_company_page(SELL, None).unwrap();
        let again = {
            let db = office.db();
            fixtures::saved_run(&db, &e, RunKind::Tidy { reason: TidyReason::Auto, signature: vec![], plan: None }, "Tidy your skills.", RunState::Succeeded, 1, None)
        };
        let tidied = propose_merge(&office, &e, &again);
        old_shape(&office, &again);
        office.answer_card(&again.id, 0, USE).unwrap();
        assert_eq!(office.company_page().unwrap().text, tidied, "every line it drops is one its card says where it went");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn an_old_tidy_with_no_base_never_brings_back_a_line_taken_off_since() {
        let dir = temp_path("page-no-base-back");
        let (office, e, tidy, _, _) = finished_tidy(&dir, SELL).await;
        propose_merge(&office, &e, &tidy);
        old_shape(&office, &tidy);
        let edited = SELL.replace("- Refunds: Bo.\n", "");
        office.save_company_page(&edited, None).unwrap();
        assert_eq!(office.answer_card(&tidy.id, 0, USE).unwrap_err().message, STALE);
        assert_eq!(office.company_page().unwrap().text, edited, "the line you took off stays off");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn an_older_card_never_uses_a_newer_proposals_files() {
        let dir = temp_path("page-replaced");
        let (office, e, tidy, _, _) = finished_tidy(&dir, "").await;
        let folder = own_skills::references_dir(&office.0.data_dir.join("employees"));
        let page = format!("# Company page\n\n## How things work here\n\n- Cards stay plain (Ada, 1 Nov 2026)\n- Forum replies are one line (Ada, 2 Nov 2026)\n- Before a forum reply, read `{}/forums.md`.\n", folder.display());
        office.save_company_page(&page, None).unwrap();
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("forums.md"), "# Forums\n\n- Reply within a day.\n").unwrap();
        let week = {
            let db = office.db();
            fixtures::saved_run(&db, &e, RunKind::Manual, "Review your week.", RunState::Succeeded, 1, None)
        };
        let theirs = format!("{page}- Kofi opens the café.\n");
        run_left_page(&office, &theirs);
        let key = (own_skills::COMPANY.to_string(), own_skills::COMPANY_FILE.to_string());
        office.put_back_guarded(&week, &e, &key, Some(&page), Some(&theirs), GuardedAction::PutBack).unwrap();
        assert_eq!(office.company_page().unwrap().text, page, "put back until you decide");

        let tidied = page.replace("- Forum replies are one line (Ada, 2 Nov 2026)\n", "");
        let forums = "# Forums\n\n- Reply within a day.\n- Forum replies are one line (Ada, 2 Nov 2026)\n";
        let lines = json!([{ "line": "Forum replies are one line (Ada, 2 Nov 2026)", "moved": "forums.md" }]);
        office.propose_company_page_tool(&tidy.id, &e, &json!({ "text": tidied, "references": { "forums.md": forums }, "lines": lines })).unwrap();

        let err = office.answer_card(&week.id, 0, USE).unwrap_err();
        assert_eq!(err.message, "Nothing was changed, because a newer proposal of Ada's to the company page took this one's place.");
        assert_eq!(office.company_page().unwrap().text, page, "not the tidy's page");
        assert_eq!(fs::read_to_string(folder.join("forums.md")).unwrap(), "# Forums\n\n- Reply within a day.\n");
        assert_eq!(card_of(&office, &week, 0).answer.unwrap().text, "Not used, and nothing was changed: a newer proposal of yours to the company page took this one's place.");
        assert!(card_of(&office, &tidy, 0).answer.is_none(), "the tidy's card is a different proposal, so it still waits");

        office.answer_card(&tidy.id, 0, USE).unwrap();
        assert_eq!(office.company_page().unwrap().text, tidied);
        assert_eq!(fs::read_to_string(folder.join("forums.md")).unwrap(), forums, "the moved line is in the reference the page points to");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_put_back_that_clashes_with_a_change_since_tells_its_run_what_it_can_do() {
        let dir = temp_path("page-put-back-clash");
        let (office, e, _, _, _) = finished_tidy(&dir, SELL).await;
        let week = {
            let db = office.db();
            fixtures::saved_run(&db, &e, RunKind::Manual, "Review your week.", RunState::Succeeded, 1, None)
        };
        let theirs = SELL.replace("- Refunds: Bo.", "- Refunds: Bo, by Friday.");
        run_left_page(&office, &theirs);
        let key = (own_skills::COMPANY.to_string(), own_skills::COMPANY_FILE.to_string());
        office.put_back_guarded(&week, &e, &key, Some(&SELL.to_string()), Some(&theirs), GuardedAction::PutBack).unwrap();
        let edited = SELL.replace("- Refunds: Bo.", "- Refunds: Zoë.");
        office.save_company_page(&edited, None).unwrap();

        let err = office.answer_card(&week.id, 0, USE).unwrap_err();
        assert_eq!(err.message, "Nothing was changed, because the company page changed since Ada's edit was put back. Ada was told to propose any line of it that still matters on its own.");
        assert_eq!(office.company_page().unwrap().text, edited);
        let told = card_of(&office, &week, 0).answer.unwrap().text;
        assert_eq!(told, "Not used, and nothing was changed: the company page changed since your edit to it was put back, in a way your edit cannot be combined with. If a line of it still matters, propose that line with propose_company_line.");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    /// The page a run of Ada's wrote over `SELL` in a run nobody was watching, and your edit of that page in You.
    const RUN_WROTE: &str = "- Kofi closes the café.\n";
    const YOU_ADD: &str = "- Seeds ship on Fridays (Zoë).\n";

    /// `SELL` with the run's line, as the run left it, and that page with your line added in You.
    fn run_and_yours() -> (String, String) {
        let theirs = format!("{SELL}{RUN_WROTE}");
        let mine = theirs.replace("## What we sell\n\n", &format!("## What we sell\n\n{YOU_ADD}"));
        (theirs, mine)
    }


    #[tokio::test]
    async fn a_save_in_you_after_a_put_back_was_decided_is_kept() {
        let dir = temp_path("put-back-after-save");
        let (office, e, tidy, _) = tidy_office(&dir).await;
        let (theirs, mine) = run_and_yours();
        run_left_page(&office, &theirs);
        office.save_company_page(&mine, Some(&theirs)).unwrap();
        let key = (own_skills::COMPANY.to_string(), own_skills::COMPANY_FILE.to_string());
        office.put_back_guarded(&tidy, &e, &key, Some(&SELL.to_string()), Some(&theirs), GuardedAction::PutBack).unwrap();
        assert_eq!(office.company_page().unwrap().text, mine, "your save stands");
        let active = lock(&office.0.active);
        let a = &active[&tidy.id];
        assert!(a.cards.is_empty());
        assert!(a.needs_you.iter().any(|m| m.contains("so it was not put back") && m.contains("Kofi closes the café.")), "{:?}", a.needs_you);
        drop(active);
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_put_back_and_a_save_in_you_at_once_keep_both() {
        let dir = temp_path("put-back-and-save");
        let (office, e, tidy, _) = tidy_office(&dir).await;
        let (theirs, mine) = run_and_yours();
        run_left_page(&office, &theirs);
        let key = (own_skills::COMPANY.to_string(), own_skills::COMPANY_FILE.to_string());
        let rt = tokio::runtime::Handle::current();
        let start = std::sync::Barrier::new(2);
        std::thread::scope(|s| {
            let (office, rt, start, e, tidy, key, theirs, mine) = (&office, &rt, &start, &e, &tidy, &key, &theirs, &mine);
            s.spawn(move || {
                let _rt = rt.enter();
                start.wait();
                office.put_back_guarded(tidy, e, key, Some(&SELL.to_string()), Some(theirs), GuardedAction::PutBack).unwrap();
            });
            s.spawn(move || {
                start.wait();
                office.save_company_page(mine, Some(theirs)).unwrap();
            });
        });
        let page = office.company_page().unwrap().text;
        assert!(page.contains(YOU_ADD), "your line, whichever went first: {page}");
        let active = lock(&office.0.active);
        let a = &active[&tidy.id];
        if page.contains(RUN_WROTE) {
            assert!(a.cards.is_empty() && a.needs_you.iter().any(|m| m.contains("so it was not put back")), "kept and shown: {:?}", a.needs_you);
        } else {
            assert_eq!(fs::read_to_string(a.cards[0].file.as_deref().unwrap()).unwrap(), theirs, "put back and on a card");
        }
        drop(active);
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn an_undo_and_a_save_in_you_at_once_keep_your_save() {
        let dir = temp_path("undo-and-save");
        let (office, e, tidy, _, _) = finished_tidy(&dir, SELL).await;
        let tidied = propose_merge(&office, &e, &tidy);
        office.answer_card(&tidy.id, 0, USE).unwrap();
        let rev = office.skill_history(&e.id).unwrap().remove(0);
        let mine = tidied.replace("## What we sell\n\n", &format!("## What we sell\n\n{YOU_ADD}"));
        let start = std::sync::Barrier::new(2);
        std::thread::scope(|s| {
            let (office, start, rev, mine, tidied) = (&office, &start, &rev, &mine, &tidied);
            s.spawn(move || {
                start.wait();
                let _ = office.revert_revision(&rev.id);
            });
            s.spawn(move || {
                start.wait();
                office.save_company_page(mine, Some(tidied)).unwrap();
            });
        });
        let page = office.company_page().unwrap().text;
        assert!(page.contains(YOU_ADD), "your line, whichever went first: {page}");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_write_that_fails_part_way_is_put_back() {
        let dir = temp_path("page-part-way");
        let (office, e, _, _) = tidy_office(&dir).await;
        let employees = office.0.data_dir.join("employees");
        let folder = own_skills::references_dir(&employees);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("a.md"), "- Old ünïcode line.\n").unwrap();
        office.save_company_page("# Café\n\n- Zoë opens.\n", None).unwrap();
        let texts = [
            ("references/a.md".to_string(), "- New line.\n".to_string()),
            (own_skills::COMPANY_FILE.to_string(), "# Café\n\n- Zoë opens.\n- Kofi closes, after the last café order of the day.\n".to_string()),
        ];
        let failed = std::cell::Cell::new(false);
        let disk_full = |path: &Path, text: Option<&str>| -> Result<()> {
            match text {
                Some(t) if path.ends_with(own_skills::COMPANY_FILE) && !failed.get() => {
                    failed.set(true);
                    fs::write(path, t.chars().take(t.chars().count() / 2).collect::<String>())?;
                    Err(std::io::Error::other("disk full").into())
                }
                _ => own_skills::write_recorded(path, own_skills::COMPANY, text),
            }
        };
        let db = office.db();
        assert!(office.record_together_with(&db, &e.id, &texts, &disk_full).is_err());
        drop(db);
        assert_eq!(office.company_page().unwrap().text, "# Café\n\n- Zoë opens.\n", "the half-written page gets its text back");
        assert_eq!(fs::read_to_string(folder.join("a.md")).unwrap(), "- Old ünïcode line.\n");
        assert!(office.skill_history(&e.id).unwrap().is_empty());
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_with_no_final_newline_still_combines() {
        assert_eq!(combined(Some("a\nb"), Some("a\nb\nc"), "x\nb\n").as_deref(), Some("x\nb\nc"), "keeps the file's own ending");
        assert_eq!(combined(Some("a\nb"), Some("a\nb"), "x\nb\n").as_deref(), Some("x\nb\n"), "nothing changed since: as proposed");
        assert_eq!(combined(Some("a\nb\n"), Some("a\nb"), "x\nb\n").as_deref(), Some("x\nb\n"), "only the ending changed since");
        assert_eq!(combined(Some("a\nb\n"), Some("z\nb\n"), "x\nb\n"), None, "the same line changed both ways");
    }

    #[tokio::test]
    async fn a_company_line_whose_replaced_line_is_gone_is_not_added() {
        let dir = temp_path("line-stale");
        let (office, _, _, bo, bos) = finished_tidy(&dir, SELL).await;
        let args = json!({ "section": "Who to ask", "line": "Refunds and returns: Bo.", "why": "Bo does both.", "replaces": ["Refunds: Bo."] });
        office.propose_company_line_tool(&bos.id, &bo, &args).unwrap();
        let edited = SELL.replace("- Refunds: Bo.", "- Refunds: Kofi, from Monday.");
        office.save_company_page(&edited, None).unwrap();
        let err = office.answer_card(&bos.id, 0, USE).unwrap_err();
        assert_eq!(err.message, "Nothing was changed, because the company page changed since Bo proposed this. Bo was told to propose it again against the page as it is now.");
        assert_eq!(office.company_page().unwrap().text, edited, "no second line on refunds");
        let told = card_of(&office, &bos, 0).answer.unwrap().text;
        assert!(told.starts_with("Not used, and nothing was changed. It replaced \"Refunds: Bo.\", which is no longer on the company page."), "{told}");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn two_approvals_at_once_keep_both() {
        let dir = temp_path("page-two-at-once");
        let (office, e, tidy, bo, bos) = finished_tidy(&dir, SELL).await;
        let tidied = propose_merge(&office, &e, &tidy);
        let line = "Café orders: Zoë, before noon.";
        office.propose_company_line_tool(&bos.id, &bo, &json!({ "section": "Who to ask", "line": line, "why": "Asked twice." })).unwrap();
        let rt = tokio::runtime::Handle::current();
        let start = std::sync::Barrier::new(2);
        std::thread::scope(|s| {
            for run in [&tidy, &bos] {
                let (office, rt, start) = (&office, &rt, &start);
                s.spawn(move || {
                    let _rt = rt.enter();
                    start.wait();
                    office.answer_card(&run.id, 0, USE).unwrap();
                });
            }
        });
        assert_eq!(office.company_page().unwrap().text, format!("{tidied}- {line}\n"), "whichever went first");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn an_approval_while_you_save_the_page_keeps_both() {
        let dir = temp_path("page-save-and-approve");
        let (office, e, tidy, _, _) = finished_tidy(&dir, SELL).await;
        let tidied = propose_merge(&office, &e, &tidy);
        let line = "- Café orders: Zoë, before noon.\n";
        let rt = tokio::runtime::Handle::current();
        let start = std::sync::Barrier::new(2);
        std::thread::scope(|s| {
            let (office, rt, start) = (&office, &rt, &start);
            s.spawn(move || {
                let _rt = rt.enter();
                start.wait();
                office.answer_card(&tidy.id, 0, USE).unwrap();
            });
            s.spawn(move || {
                start.wait();
                office.save_company_page(&format!("{SELL}{line}"), Some(SELL)).unwrap();
            });
        });
        assert_eq!(office.company_page().unwrap().text, format!("{tidied}{line}"), "whichever went first");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_save_in_you_that_clashes_with_a_change_since_saves_nothing() {
        let dir = temp_path("page-save-clash");
        let (office, e, tidy, _, _) = finished_tidy(&dir, SELL).await;
        let tidied = propose_merge(&office, &e, &tidy);
        office.answer_card(&tidy.id, 0, USE).unwrap();
        let mine = SELL.replace("- Garden tools (Ada, 5 Nov 2026)", "- Garden tools, now with café gloves (Ada, 5 Nov 2026)");
        let err = office.save_company_page(&mine, Some(SELL)).unwrap_err();
        assert_eq!(err.message, "The company page changed while you were editing it, in the lines you changed, so nothing was saved. Copy your edit, press Cancel, and make it again on the page as it is now.");
        assert_eq!(office.company_page().unwrap().text, tidied, "the approved tidy stands");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_cards_brief_reads_back_as_the_lines_it_lists() {
        let fate = |line: &str, fate: Fate| LineFate { line: line.into(), fate };
        let lines = vec![
            fate("Forum replies are one line (Zoë, 2 Nov 2026)", Fate::Moved("forums.md".into())),
            fate("Posts go out Mondays.", Fate::Moved("posts.md".into())),
            fate("Garden tools (Ada, 5 Nov 2026)", Fate::Merged("Garden tools and seeds (Ada, 9 Nov 2026)".into())),
            fate("Refunds are always handled by Bo.", Fate::Shortened("Refunds: Bo.".into())),
            fate("Old fax line.", Fate::Dropped("The fax is gone: nobody has one.".into())),
        ];
        let mut back = brief_fates(&fates_brief(&lines)).unwrap();
        back.sort_by(|a, b| a.line.cmp(&b.line));
        let mut want = lines.clone();
        want.sort_by(|a, b| a.line.cmp(&b.line));
        assert_eq!(back, want);
        let odd = [BriefRow { label: "Moved".into(), text: "- A line with no reference.".into(), shows: None }];
        assert_eq!(brief_fates(&odd), None, "a row it cannot read means no safe reading");
    }

    #[tokio::test]
    async fn a_run_that_changes_a_shared_reference_has_it_put_back_and_shown() {
        let dir = temp_path("reference-put-back");
        let (office, e, _, manual) = tidy_office(&dir).await;
        lock(&office.0.active).insert(manual.id.clone(), Active { token: "m".into(), employee_id: e.id.clone(), ..Default::default() });
        let folder = own_skills::references_dir(&office.0.data_dir.join("employees"));
        fs::create_dir_all(&folder).unwrap();
        let (before, theirs) = ("- Forum replies are one line (Ada, 2 Nov 2026)\n".to_string(), "- Forum replies can be long.\n".to_string());
        fs::write(folder.join("forums.md"), &theirs).unwrap();
        fs::write(folder.join("new.md"), "- A line nobody approved.\n").unwrap();
        let key = |f: &str| (own_skills::COMPANY.to_string(), format!("references/{f}"));
        office.put_back_guarded(&manual, &e, &key("forums.md"), Some(&before), Some(&theirs), GuardedAction::PutBack).unwrap();
        office.put_back_guarded(&manual, &e, &key("new.md"), None, Some(&"- A line nobody approved.\n".to_string()), GuardedAction::PutBack).unwrap();
        assert_eq!(fs::read_to_string(folder.join("forums.md")).unwrap(), before);
        assert!(!folder.join("new.md").exists(), "a new reference is taken away");
        let active = lock(&office.0.active);
        assert!(active[&manual.id].cards.is_empty(), "a reference is never proposed on its own");
        let flags = &active[&manual.id].needs_you;
        assert!(flags[0].starts_with("Ada tried to change the shared reference forums.md in a run nobody was watching, so it was put back.") && flags[0].ends_with("If you want this, tell Ada in a conversation."), "{flags:?}");
        drop(active);
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_proposal_that_loses_a_line_is_refused_and_one_that_says_where_each_went_is_not() {
        let folder = "/office/zoë's/employees/references";
        let page = "# Page\n\n## Rules\n\n- Everyone: cards stay plain.\n- Forum replies are one line, café rule (Ada, 2 Nov 2026)\n- Old fax line.\n";
        let now = BTreeMap::from([("posts.md".to_string(), "- Posts go out Mondays.\n".to_string())]);
        let fate = |line: &str, fate: Fate| LineFate { line: line.into(), fate };
        let moved = fate("- Forum replies are one line, café rule (Ada, 2 Nov 2026)", Fate::Moved("forums.md".into()));
        let dropped = fate("Old fax line.", Fate::Dropped("The fax is gone.".into()));
        let new_page = format!("# Page\n\n## Rules\n\n- Everyone: cards stay plain.\n- Before a forum reply, read {folder}/forums.md.\n- Before a post, read {folder}/posts.md.\n");
        let refs = BTreeMap::from([("forums.md".to_string(), "# Forums\n\n- Forum replies are one line, café rule (Ada, 2 Nov 2026)\n".to_string())]);
        assert_eq!(proposal_losses(page, &now, &new_page, &refs, &[moved.clone(), dropped.clone()], folder), Vec::<String>::new(), "every line kept or said where it went");

        let losses = |new_page: &str, refs: &BTreeMap<String, String>, lines: &[LineFate]| proposal_losses(page, &now, new_page, refs, lines, folder);
        assert_eq!(losses(&new_page, &refs, std::slice::from_ref(&moved)), ["Not on the new page and not in lines: \"Old fax line.\""], "a line gone with no word on where");
        let reworded = BTreeMap::from([("forums.md".to_string(), "- Forum replies are short, café rule (Ada, 2 Nov 2026)\n".to_string())]);
        assert_eq!(losses(&new_page, &reworded, &[moved.clone(), dropped.clone()]), [
            "Moved to forums.md but not in it word for word: \"Forum replies are one line, café rule (Ada, 2 Nov 2026)\"",
            "New in forums.md, which holds only lines moved from the page: \"Forum replies are short, café rule (Ada, 2 Nov 2026)\"",
        ]);
        let unpointed = new_page.replace(&format!("read {folder}/forums.md"), "read the forums file");
        assert_eq!(losses(&unpointed, &refs, &[moved.clone(), dropped.clone()]), [format!("Moved to forums.md, but the new page does not point to {folder}/forums.md: \"Forum replies are one line, café rule (Ada, 2 Nov 2026)\"")]);
        let missing = format!("{new_page}- Before a launch, read {folder}/launch.md.\n");
        assert_eq!(losses(&missing, &refs, &[moved.clone(), dropped.clone()]), [format!("The new page points to {folder}/launch.md, which does not exist.")]);
        let sneaked = BTreeMap::from([("forums.md".to_string(), format!("{}- A rule nobody saw.\n", refs["forums.md"]))]);
        assert_eq!(losses(&new_page, &sneaked, &[moved.clone(), dropped.clone()]), ["New in forums.md, which holds only lines moved from the page: \"A rule nobody saw.\""]);
        let emptied = BTreeMap::from([("forums.md".to_string(), refs["forums.md"].clone()), ("posts.md".to_string(), "# Posts\n".to_string())]);
        assert_eq!(losses(&new_page, &emptied, &[moved.clone(), dropped.clone()]), ["Not in the new posts.md and not in lines: \"Posts go out Mondays.\""]);
        let made_up = fate("A line the page never had.", Fate::Dropped("Old.".into()));
        assert_eq!(losses(&new_page, &refs, &[moved.clone(), dropped.clone(), made_up]), ["In lines but not on the page now: \"A line the page never had.\""]);
        let heading = fate("## Rules", Fate::Dropped("Empty now.".into()));
        assert_eq!(losses(&new_page, &refs, &[moved.clone(), dropped.clone(), heading]), Vec::<String>::new(), "a heading in lines is no loss");
        let nowhere = fate("Old fax line.", Fate::Merged("A line on neither.".into()));
        assert_eq!(losses(&new_page, &refs, &[moved.clone(), nowhere]), ["Its new form is on neither the new page nor a reference: \"A line on neither.\""]);
        let hidden = BTreeMap::from([("forums.md".to_string(), refs["forums.md"].clone()), ("hidden.md".to_string(), "- Fax on Fridays.\n".to_string())]);
        let shortened = fate("Old fax line.", Fate::Shortened("Fax on Fridays.".into()));
        assert_eq!(losses(&new_page, &hidden, &[moved.clone(), shortened]), [format!("The new page does not point to {folder}/hidden.md, so nobody would open it.")]);
        let hash_page = "# Page\n\n- #general is for launches only.\n";
        assert_eq!(proposal_losses(hash_page, &BTreeMap::new(), "# Page\n", &BTreeMap::new(), &[], folder), ["Not on the new page and not in lines: \"#general is for launches only.\""], "a bullet that starts with # is a line, not a heading");
        let bad_name = BTreeMap::from([("../x.md".to_string(), "- x\n".to_string())]);
        assert_eq!(losses(&new_page, &bad_name, &[moved.clone(), dropped.clone()])[0], "\"../x.md\" is not a reference name: use letters, digits, - and _, ending in .md.");
    }

    #[test]
    fn each_listed_line_says_exactly_one_place_it_went() {
        let parse = |v: Value| line_fates(Some(&v)).map_err(|e| e.message);
        assert_eq!(parse(json!([{ "line": "Café rule.", "dropped": "Gone." }])).unwrap(), [LineFate { line: "Café rule.".into(), fate: Fate::Dropped("Gone.".into()) }]);
        let one = "Give \"Café rule.\" exactly one of moved (the reference's file name), merged (the line it is now part of), shortened (its new wording) or dropped (why).";
        assert_eq!(parse(json!([{ "line": "Café rule.", "dropped": " " }])).unwrap_err(), one, "a drop says why");
        assert_eq!(parse(json!([{ "line": "Café rule.", "moved": "a.md", "dropped": "Gone." }])).unwrap_err(), one);
        assert!(parse(json!({ "line": "x" })).is_err() && line_fates(None).unwrap().is_empty());
        assert_eq!(named_references("Read `/r/a.md`, then /r/b_2.md. Not /r/ or /rx/c.md", "/r"), ["a.md", "b_2.md"]);
    }

    #[test]
    fn a_company_line_goes_under_its_heading_newest_first_where_the_section_says_so() {
        let page = "# Company page\n\nIntro.\n\n## Who to ask\n\n- Bo: refunds.\n\n## Right now\n\nDated lines, newest first.\n\n- 1 Oct: old news.\n";
        let added = with_line(page, "who to ask", "Cy: the rota.", &[]);
        assert!(added.contains("## Who to ask\n\n- Bo: refunds.\n- Cy: the rota.\n\n## Right now"), "{added}");
        let newest = with_line(page, "Right now", "2 Oct: new news.", &[]);
        assert!(newest.contains("Dated lines, newest first.\n\n- 2 Oct: new news.\n- 1 Oct: old news.\n"), "{newest}");
        assert_eq!(with_line(&added, "Who to ask", "Cy: the rota.", &[]), added, "a line already there is not added again");
        let new_section = with_line(page, "Tools", "We use Acme Mail.", &[]);
        assert!(new_section.ends_with("- 1 Oct: old news.\n\n## Tools\n\n- We use Acme Mail.\n"), "{new_section}");
        assert_eq!(with_line("## What we sell\n\n## Who to ask\n", "What we sell", "Cakes.", &[]), "## What we sell\n\n- Cakes.\n\n## Who to ask\n");
        assert_eq!(
            with_line("## Right now\n\nDated lines, newest first.\n\n## Decisions\n", "Right now", "3 Oct: moved.", &[]),
            "## Right now\n\nDated lines, newest first.\n\n- 3 Oct: moved.\n\n## Decisions\n"
        );
        assert_eq!(with_line("", "Tools", "We use Acme Mail.", &[]), "## Tools\n\n- We use Acme Mail.\n");
    }

    #[test]
    fn a_company_line_takes_the_place_of_the_lines_it_replaces() {
        let page = "# Company page\n\n## What we sell\n\n- Garden tools for Fernbrook (Ada, 5 Nov 2026)\n- Seeds.\n\n## Who to ask\n\n- Refunds: Bo.\n- Garden tools for Fernbrook and Maren (Ada, 9 Nov 2026)\n";
        let one = with_line(page, "What we sell", "Garden tools and seeds for Fernbrook", &["Garden tools for Fernbrook (Ada, 5 Nov 2026)".into()]);
        assert_eq!(one, page.replace("- Garden tools for Fernbrook (Ada, 5 Nov 2026)", "- Garden tools and seeds for Fernbrook"), "in its place");

        let merged = with_line(page, "What we sell", "Garden tools for Fernbrook and Maren", &["Garden tools for Fernbrook (Ada, 5 Nov 2026)".into(), "Garden tools for Fernbrook and Maren (Ada, 9 Nov 2026)".into()]);
        assert_eq!(merged, "# Company page\n\n## What we sell\n\n- Garden tools for Fernbrook and Maren\n- Seeds.\n\n## Who to ask\n\n- Refunds: Bo.\n", "two lines become one");

        let elsewhere = with_line(page, "Who to ask", "Refunds and returns: Kofi.", &["Seeds.".into(), "Refunds: Bo.".into()]);
        assert_eq!(elsewhere, "# Company page\n\n## What we sell\n\n- Garden tools for Fernbrook (Ada, 5 Nov 2026)\n\n## Who to ask\n\n- Garden tools for Fernbrook and Maren (Ada, 9 Nov 2026)\n- Refunds and returns: Kofi.\n", "the first replaced line sits in another section, so the line goes in as an added one");

        let moved = with_line("## Tools\n\n- Mail: Acme.\n\n## Who to ask\n\n- Refunds: Bo.\n", "Who to ask", "Mail questions: Bo.", &["Mail: Acme.".into()]);
        assert_eq!(moved, "## Tools\n\n## Who to ask\n\n- Refunds: Bo.\n- Mail questions: Bo.\n", "an emptied section keeps one blank line");

        let gone = with_line(page, "Who to ask", "Payroll: Kofi.", &["Payroll: Cy.".into()]);
        assert_eq!(gone, with_line(page, "Who to ask", "Payroll: Kofi.", &[]), "a replaced line already gone is skipped");
    }

    #[tokio::test]
    async fn a_save_in_you_is_seen_by_a_runs_guard() {
        let dir = temp_path("page");
        let office = open_office(&dir).await;
        let started = now();
        assert!(!office.company_saved_since(started), "nothing saved yet");
        office.save_company_page("# Company page\n\n- Releases: Sam.\n", None).unwrap();
        assert!(office.company_saved_since(started), "a run that started before the save counts it as your edit");
        assert!(!office.company_saved_since(now() + chrono::Duration::seconds(1)), "a run that started after it does not");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn guarded_action_puts_back_only_what_this_run_wrote_alone() {
        assert_eq!(guarded_action(false, false, false), GuardedAction::Leave);
        assert_eq!(guarded_action(false, true, true), GuardedAction::Leave);
        assert_eq!(guarded_action(true, false, false), GuardedAction::PutBack);
        assert_eq!(guarded_action(true, true, false), GuardedAction::FlagOnly);
        assert_eq!(guarded_action(true, false, true), GuardedAction::FlagOnly);
    }

    #[test]
    fn line_changes_quote_added_and_removed_lines() {
        let before = "# Company page\n\n## Who to ask\n\n- Releases: Sam.\n";
        assert_eq!(line_changes(Some(before), Some(&format!("{before}- Billing: Kim.\n- Copy: Lee.\n"))), ("- Billing: Kim.; - Copy: Lee.".into(), String::new()));
        assert_eq!(line_changes(Some(before), Some("# Company page\n\n## Who to ask\n")), (String::new(), "- Releases: Sam.".into()));
        assert_eq!(line_changes(Some(before), Some("# Company\n\n## Ask\n\n- Releases: Kim.\n")), ("- Releases: Kim.".into(), "- Releases: Sam.".into()));
        assert_eq!(line_changes(None, Some("# Page\n## Decisions\n")), (String::new(), String::new()), "headings are skipped");
    }
}
