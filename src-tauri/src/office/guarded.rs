//! The company page, the guard on it and on what each employee owns, and carrying out the cards that propose a change
//! to either.

use super::*;
use super::skills::{record, words, FileCalls, SkillEdit};
use crate::cards;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// The guarded files (`own_skills::guarded_snapshot`) as an attempt of a run found them.
#[derive(Clone)]
pub(super) struct Found {
    since: Ts,
    /// Where the attempt's lines start in the run's transcript.
    from: u64,
    /// As they were on disk.
    disk: own_skills::Snapshot,
    /// As they should have been: without what the runs at work then that you were not watching had written in them
    /// directly, which each of those runs' own end puts back.
    accepted: own_skills::Snapshot,
    /// The lines of each (its skill, its file) that a run at work then that you were watching had taken out, and put in.
    in_hand: HashMap<(String, String), [HashSet<String>; 2]>,
}

/// A change to the guarded file at `path` that has no revision: your own save of the company page, or a run's change
/// put back.
pub(super) struct Unrecorded {
    at: Ts,
    path: PathBuf,
    before: Option<String>,
    after: Option<String>,
}

/// One guarded file, by its place in the history (`skill`, `file`) and on disk.
struct GuardedFile {
    skill: String,
    file: String,
    path: PathBuf,
}

impl GuardedFile {
    /// The name of the shared reference it is, if it is one.
    fn reference(&self) -> Option<&str> {
        self.file.strip_prefix("references/").filter(|_| self.skill == own_skills::COMPANY)
    }

    /// What it is, as a report says it in a run of `e`'s.
    fn said(&self, e: &Employee) -> String {
        match self.reference() {
            Some(name) => format!("the shared file {name}"),
            None if self.skill == own_skills::COMPANY => "the company page".into(),
            None => format!("what {} owns", e.name),
        }
    }
}

/// Another run at work while one starts or ends.
struct Other {
    employee_id: String,
    /// You are watching it, so what it writes in a guarded file stands.
    watched: bool,
    found: Found,
    calls: FileCalls,
}

/// How sure it is that a run made a change to a line.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Made {
    No,
    /// It may have written the file since it started, in a way that does not show which lines (`FileCalls::hides`).
    Maybe,
    /// Its calls show it.
    Yes,
}

/// One run's part in a guarded file, for telling whose a change to a line of it is.
struct Part<'a> {
    calls: &'a FileCalls,
    path: &'a Path,
    hides: bool,
    /// The lines taken out, and the lines put in, since the run found the file.
    since: [HashSet<String>; 2],
    /// The lines a run you were watching had taken out, and put in, when this one found the file (`Found`).
    in_hand: Option<&'a [HashSet<String>; 2]>,
    deleted: bool,
}

impl<'a> Part<'a> {
    /// The part in `f` of the run that `found` it and made `calls`: `was` is the file as the run found it, with each
    /// change OmegaStar recorded or made since applied, and `now` as it is.
    fn new(found: &'a Found, calls: &'a FileCalls, f: &'a GuardedFile, was: Option<&String>, now: Option<&String>) -> Self {
        let in_hand = found.in_hand.get(&(f.skill.clone(), f.file.clone()));
        Self { calls, path: &f.path, hides: calls.hides(&f.path), since: changes(was, now), in_hand, deleted: now.is_none() }
    }

    /// Whether the run put `line` in (`put_in`) or took it out. Never when the file read so when the run found it. Nor
    /// `Maybe` when it only undoes what your conversation had done by then: that may have changed its mind.
    fn made(&self, line: &str, put_in: bool) -> Made {
        let undoes = || self.in_hand.is_some_and(|lines| lines[usize::from(!put_in)].contains(line));
        if !self.since[usize::from(put_in)].contains(line) {
            Made::No
        } else if self.calls.show(self.path, line, &self.since) || (self.deleted && self.calls.removes(self.path)) {
            Made::Yes
        } else if self.hides && !undoes() {
            Made::Maybe
        } else {
            Made::No
        }
    }
}

/// What a run's end left in a guarded file: the text a change to it is offered against, `was`, and the changes that were
/// the run's own, from `before` to `after`.
struct Settled {
    was: Option<String>,
    before: Option<String>,
    after: Option<String>,
}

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

    /// Writes the company page as you would in You: no revision, but noted for the runs working now. Hold
    /// `company_writing`.
    fn write_company_page(&self, text: &str) -> Result<()> {
        let path = own_skills::company_page_path(&self.0.data_dir.join("employees"));
        let before = fs::read_to_string(&path).ok();
        fs::write(&path, text)?;
        self.note_unrecorded(&path, before, Some(text.to_string()));
        Ok(())
    }

    /// Notes a write that has no revision. It returns in the next millisecond, so a revision made after it is also later
    /// than it in `expected`, which goes by the millisecond. Hold a lock every writer of the file holds.
    fn note_unrecorded(&self, path: &Path, before: Option<String>, after: Option<String>) {
        let at = now();
        lock(&self.0.unrecorded).push(Unrecorded { at, path: path.to_path_buf(), before, after });
        while now().timestamp_millis() == at.timestamp_millis() {
            std::thread::sleep(Duration::from_micros(100));
        }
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

    /// Notes the guarded files as run `run_id` of employee `employee_id` finds them when an attempt of it starts, for its
    /// end (`settle_guarded`) and its `edit_reference` (`accepted_reference`). `from` is where the attempt's lines start
    /// in its transcript. Read under the locks each OmegaStar writer of them holds, so no write is half done.
    pub(super) fn note_found(&self, run_id: &str, employee_id: &str, from: u64) {
        let dir = self.employee_dir(employee_id);
        let seen = own_skills::guarded_snapshot(&dir);
        // Only a run that found one of them other than it is now may have written in it.
        let others = self.others_at_work(run_id, |id, found| {
            let noted = |key: &&(String, String)| key.0 != own_skills::OWN || id == employee_id;
            seen.keys().chain(found.accepted.keys()).filter(noted).any(|key| seen.get(key) != found.accepted.get(key))
        });
        let found = {
            let db = self.db();
            let _writing = lock(&self.0.company_writing);
            let disk = own_skills::guarded_snapshot(&dir);
            let mut found = Found { since: now(), from, accepted: disk.clone(), disk, in_hand: HashMap::new() };
            let files = guarded_files(&dir, found.disk.keys().chain(others.iter().flat_map(|o| o.found.accepted.keys())));
            for f in files {
                if let Err(err) = self.tell_apart(&db, employee_id, &others, &mut found, &f) {
                    log!("run {run_id}: telling what the runs at work wrote in {}/{} from what it found failed: {err}", f.skill, f.file);
                }
            }
            found
        };
        if let Some(a) = lock(&self.0.active).get_mut(run_id) {
            a.found = Some(found);
        }
    }

    /// Tells what the runs at work, `others`, have written directly in the guarded file `f` of employee `employee_id` from
    /// what it held before, for a run that starts now and `found` it: what one you are not watching wrote goes out of
    /// `accepted`, by the rule its own end puts it back by (`is_own`), and what one you are watching wrote is `in_hand`.
    fn tell_apart(&self, db: &Store, employee_id: &str, others: &[Other], found: &mut Found, f: &GuardedFile) -> Result<()> {
        let key = (f.skill.clone(), f.file.clone());
        let (mut parts, now) = (vec![], found.disk.get(&key));
        for o in others.iter().filter(|o| (f.skill != own_skills::OWN || o.employee_id == employee_id) && o.calls.may_have_written(&f.path)) {
            let was = self.expected(db, employee_id, &o.found.disk, o.found.since, f)?;
            parts.push((o, Part::new(&o.found, &o.calls, f, was.as_ref(), now)));
        }
        for (n, (o, part)) in parts.iter().enumerate() {
            if o.watched {
                let in_hand = found.in_hand.entry(key.clone()).or_default();
                for (put_in, lines) in in_hand.iter_mut().enumerate() {
                    lines.extend(part.since[put_in].iter().filter(|line| part.made(line, put_in == 1) != Made::No).cloned());
                }
                continue;
            }
            let expected = self.expected(db, employee_id, &o.found.accepted, o.found.since, f)?;
            let own = |line: &str, put_in: bool| {
                let beside = parts.iter().enumerate().filter(|(i, _)| *i != n).map(|(_, (o, part))| (o.watched, part.made(line, put_in)));
                is_own(false, part.made(line, put_in), beside)
            };
            match without(expected.as_ref(), found.accepted.get(&key), own) {
                Some(text) => found.accepted.insert(key.clone(), text),
                None => found.accepted.remove(&key),
            };
        }
        Ok(())
    }

    /// The guarded file `f` of employee `employee_id` as it read in `texts` at `since`, with each change recorded since
    /// then, and each OmegaStar wrote with no record, applied in turn. From the texts a run accepted, this is how it
    /// should read now: what the file holds beyond it was written directly by a run still at work, or by hand.
    fn expected(&self, db: &Store, employee_id: &str, texts: &own_skills::Snapshot, since: Ts, f: &GuardedFile) -> Result<Option<String>> {
        let revisions = if f.skill == own_skills::OWN {
            db.file_revisions(employee_id, &f.skill, &f.file, since)?
        } else {
            db.shared_file_revisions(&f.skill, &f.file, since)?
        };
        let mut changes: Vec<_> = revisions.into_iter().map(|r| (r.at.timestamp_millis(), r.before, r.after)).collect();
        let since = since.timestamp_millis();
        let unrecorded = lock(&self.0.unrecorded);
        changes.extend(unrecorded.iter().filter(|u| u.path == f.path && u.at.timestamp_millis() >= since).map(|u| (u.at.timestamp_millis(), u.before.clone(), u.after.clone())));
        changes.sort_by_key(|(at, ..)| *at);
        let text = texts.get(&(f.skill.clone(), f.file.clone()));
        Ok(applied(text, changes.into_iter().map(|(_, before, after)| (before, after))))
    }

    /// Settles what `run`, which has ended, wrote directly in the company page, the shared references and what its
    /// employee owns: only a conversation you are watching may. Its own changes there are recorded as its own, and
    /// given back for its report. Any other run's are put back, and put to whoever decides (`offer`); what the report
    /// should say of that is given back too. A change another run still at work made stays for that run's end.
    pub(super) fn settle_guarded(&self, run: &Run, e: &Employee, calls: &FileCalls) -> (Vec<own_skills::FileChange>, Vec<String>) {
        let _settling = lock(&self.0.settling);
        let (mut recorded, mut notes) = (vec![], vec![]);
        let Some(found) = lock(&self.0.active).get(&run.id).and_then(|a| a.found.clone()) else { return (recorded, notes) };
        let dir = self.employee_dir(&e.id);
        let mut files = guarded_files(&dir, found.accepted.keys().chain(own_skills::guarded_snapshot(&dir).keys()));
        files.retain(|f| calls.may_have_written(&f.path));
        let others = if files.is_empty() { vec![] } else { self.others_at_work(&run.id, |_, _| true) };
        for f in files {
            match self.settle_file(run, e, calls, &others, &found, &f) {
                Ok(None) => {}
                Ok(Some(s)) if super::ceo_watching(run) => recorded.extend(own_skills::file_change(&f.skill, &f.file, s.before, s.after)),
                Ok(Some(s)) => notes.extend(self.offer(run, e, &f, s).unwrap_or_else(|err| {
                    log!("run {}: putting its change to {}/{} to you failed: {err}", run.id, f.skill, f.file);
                    Some(format!("OmegaStar put back a change to {}. Ask {} about it.", f.said(e), e.name))
                })),
                Err(err) => log!("run {}: settling {}/{} failed: {err}", run.id, f.skill, f.file),
            }
        }
        // It has nothing more in these files, so another run's end takes what is left.
        if let Some(a) = lock(&self.0.active).get_mut(&run.id) {
            a.found = None;
        }
        (recorded, notes)
    }

    /// The runs at work beside `run_id` that `matter`, by their employee and what they found, each with what its attempt
    /// did so far.
    fn others_at_work(&self, run_id: &str, matter: impl Fn(&str, &Found) -> bool) -> Vec<Other> {
        let others: Vec<(String, String, Found)> = {
            let active = lock(&self.0.active);
            let others = active.iter().filter(|(id, _)| *id != run_id).filter_map(|(id, a)| Some((id, &a.employee_id, a.found.as_ref()?)));
            others.filter(|(_, employee_id, found)| matter(employee_id, found)).map(|(id, employee_id, found)| (id.clone(), employee_id.clone(), found.clone())).collect()
        };
        let other = |(id, employee_id, found): (String, String, Found)| {
            let watched = super::ceo_watching(&self.run(&id).ok()?);
            let calls = FileCalls::of(&super::runs::attempt_text(&self.transcript_path(&id), found.from), &self.employee_dir(&employee_id));
            Some(Other { employee_id, watched, found, calls })
        };
        others.into_iter().filter_map(other).collect()
    }

    /// Records `run`'s own change to the guarded file `f` when you are watching the run, and else puts it back. `None`
    /// when it made none.
    fn settle_file(&self, run: &Run, e: &Employee, calls: &FileCalls, others: &[Other], found: &Found, f: &GuardedFile) -> Result<Option<Settled>> {
        let watched = super::ceo_watching(run);
        // Every OmegaStar writer of these files holds one of these, so none lands between the read and the write.
        let db = self.db();
        let _writing = lock(&self.0.company_writing);
        let expected = self.expected(&db, &e.id, &found.accepted, found.since, f)?;
        let after = own_skills::read_guarded(&f.path);
        if after == expected {
            return Ok(None);
        }
        let at_start = self.expected(&db, &e.id, &found.disk, found.since, f)?;
        let part = Part::new(found, calls, f, at_start.as_ref(), after.as_ref());
        let mut beside = vec![];
        for o in others.iter().filter(|o| o.calls.may_have_written(&f.path)) {
            // A run of another employee's noted no text of what this one owns, so it may have made any change there.
            let noted = f.skill != own_skills::OWN || o.employee_id == e.id;
            let was = if noted { self.expected(&db, &e.id, &o.found.disk, o.found.since, f)? } else { expected.clone() };
            beside.push((o.watched, Part::new(&o.found, &o.calls, f, was.as_ref(), after.as_ref())));
        }
        // A line is judged on its own, so two runs' lines side by side each go their own way.
        let own = |line: &str, put_in: bool| is_own(watched, part.made(line, put_in), beside.iter().map(|(watched, o)| (*watched, o.made(line, put_in))));
        let before = without(expected.as_ref(), after.as_ref(), own);
        if before == after {
            return Ok(None);
        }
        if !watched {
            own_skills::write_recorded(&f.path, &f.skill, before.as_deref())?;
            self.note_unrecorded(&f.path, after.clone(), before.clone());
        } else if let Some(change) = own_skills::file_change(&f.skill, &f.file, before.clone(), after.clone()) {
            db.insert_revision(&e.id, &own_skills::revision(change, Some(run.id.clone()), now()))?;
        }
        // `edit_reference` starts from a reference as the run found it (`accepted_reference`), so the offer does too.
        let was = if f.reference().is_some() { at_start } else { expected };
        Ok(Some(Settled { was, before, after }))
    }

    /// Puts a change to the guarded file `f`, which `run` wrote with nobody watching and OmegaStar put back, to whoever
    /// decides. A shared reference's goes the way its `edit_reference` does (`edit_reference_tool`), or as news to the
    /// colleague who keeps it; any other file's to you on a card (`guarded_card`). Gives back what the run's report
    /// should say. Nothing when only blank lines or headings changed, or who keeps a reference.
    fn offer(&self, run: &Run, e: &Employee, f: &GuardedFile, s: Settled) -> Result<Option<String>> {
        let wanted = applied(s.was.as_ref(), [(s.before, s.after)]);
        let was = s.was.as_deref();
        let Some(wanted) = wanted else {
            return Ok(Some(format!("OmegaStar put back {}, which {} had deleted.", f.said(e), e.name)));
        };
        let Some(name) = f.reference() else {
            if line_changes(was, Some(&wanted)) == Default::default() {
                return Ok(None);
            }
            let card = {
                let _writing = (f.skill == own_skills::COMPANY).then(|| lock(&self.0.company_writing));
                self.guarded_card(e, &f.skill, was, &wanted)?
            };
            self.ask_card(&run.id, e, card, false)?;
            return Ok(None);
        };
        let (front, body) = own_skills::front_matter(was.unwrap_or_default());
        let wanted_body = own_skills::front_matter(&wanted).1;
        let (added, removed) = line_changes(Some(body), Some(wanted_body));
        if added.is_empty() && removed.is_empty() {
            return Ok(None);
        }
        let keeper = self.db().reference_keeper(name)?.filter(|k| *k != e.slug.to_lowercase());
        let Some(keeper) = keeper.and_then(|k| self.db().employees().ok()?.into_iter().find(|c| c.slug.to_lowercase() == k)) else {
            self.edit_reference_tool(&run.id, e, &json!({ "name": name, "text": format!("{front}{wanted_body}") }))?;
            return Ok(None);
        };
        let text = [
            Some(format!("{} wants the shared reference {name}, which you keep, to change. Nothing has changed yet: make the change with edit_reference if it is right.", e.name)),
            (!added.is_empty()).then(|| format!("Add: \"{added}\"")),
            (!removed.is_empty()).then(|| format!("Remove: \"{removed}\"")),
        ];
        let text = text.into_iter().flatten().collect::<Vec<_>>().join(" ");
        let id = format!("reference-wanted:{name}:{}", run.id);
        let news = News { id, employee_id: keeper.id, from: e.id.clone(), text, created_at: now(), read_at: None, read_in: None, sent_in: Some(run.id.clone()), task: None };
        self.db().save_news(&news)?;
        Ok(Some(format!("{0} keeps the shared file {name}, so {1}'s change to it went to {0}.", keeper.name, e.name)))
    }

    /// Tells the change `keeper` made with `edit_reference` to the shared reference `name`, from `was` to `now_text`,
    /// unless no line other than a blank line or a heading changed: as news to each colleague whose skills point to it by
    /// its path in the references folder, and to you as a news card. Each gets one row per reference per day, holding
    /// the sum of the keeper's recorded changes to it that day, and unseen again when it changes. Gives back the names
    /// of the colleagues told.
    pub(super) fn tell_reference_change(&self, run: &Run, keeper: &Employee, name: &str, was: &str, now_text: &str) -> Result<Vec<String>> {
        let (added, removed) = changed_lines(own_skills::front_matter(was).1, own_skills::front_matter(now_text).1);
        if added.is_empty() && removed.is_empty() {
            return Ok(vec![]);
        }
        let at = now();
        let tz = self.settings()?.zone();
        let day = at.with_timezone(&tz).format("%Y-%m-%d").to_string();
        let file = format!("{}/{name}", own_skills::REFERENCES);
        let today = self.db().file_revisions(&keeper.id, own_skills::COMPANY, &file, super::handoffs::day_start(at, &tz))?;
        let (added, removed) = summed_lines(today.iter().filter(|r| self.kept_change(r)).map(|r| (r.before.as_deref().unwrap_or_default(), r.after.as_deref().unwrap_or_default())));
        let employees = self.db().employees()?;
        let told: Vec<Employee> = employees.into_iter().filter(|e| e.id != keeper.id && self.references_used(&e.id).contains(name)).collect();
        let quote = |ls: &[String]| claude::clip(&ls.join("; "), 500);
        let text = [
            Some(format!("{} changed the shared reference {name} today, which your skills point to.", keeper.name)),
            (!added.is_empty()).then(|| format!("Added: \"{}\"", quote(&added))),
            (!removed.is_empty()).then(|| format!("Removed: \"{}\"", quote(&removed))),
        ];
        let text = text.into_iter().flatten().collect::<Vec<_>>().join(" ");
        {
            let db = self.db();
            db.tx(|| {
                for e in &told {
                    let id = format!("reference:{name}:{day}:{}", e.id);
                    let news = News { id, employee_id: e.id.clone(), from: keeper.id.clone(), text: text.clone(), created_at: at, read_at: None, read_in: None, sent_in: Some(run.id.clone()), task: None };
                    db.save_news(&news)?;
                }
                Ok(())
            })?;
        }
        let list = |ls: &[String]| claude::clip(&ls.iter().map(|l| format!("- {}", bare(l))).collect::<Vec<_>>().join("\n"), 1500);
        let names: Vec<String> = told.iter().map(|e| e.name.clone()).collect();
        let told_row = match names.split_last() {
            None => "Nobody else: no colleague's skills point to it.".to_string(),
            Some((last, [])) => format!("{last}, whose skills point to it."),
            Some((last, rest)) => format!("{} and {last}, whose skills point to it.", rest.join(", ")),
        };
        let rows = [
            ("Added", (!added.is_empty()).then(|| list(&added))),
            ("Removed", (!removed.is_empty()).then(|| list(&removed))),
            ("Told", Some(told_row)),
            ("Undo", Some(format!("Open the file from {}'s page: its history has the undo.", keeper.name))),
        ];
        let message = claude::clip(&format!("{} changed the shared reference {name}", keeper.name), 80);
        let why = format!("{0} keeps it, so the change stands. These are {0}'s changes to it today.", keeper.name);
        let mut card = Card::new(&message, Some(claude::clip(&why, cards::WHY_CHARS)), Some(format!("reference:{name}:{day}")), CardAsk::News);
        card.brief = rows.into_iter().filter_map(|(label, text)| Some(BriefRow { label: label.into(), text: text?, shows: None })).collect();
        self.tell_once(&run.id, keeper, card)?;
        Ok(names)
    }

    /// The names of the shared references `employee_id`'s skills point to by their path in the references folder.
    pub(super) fn references_used(&self, employee_id: &str) -> BTreeSet<String> {
        let folder = own_skills::references_dir(&self.0.data_dir.join("employees")).to_string_lossy().replace('\\', "/");
        own_skills::snapshot(&self.skills_dir(employee_id)).values().flat_map(|t| named_references(&t.replace('\\', "/"), &folder)).collect()
    }

    /// Whether revision `r` was recorded by `edit_reference`, the only revision of a shared file a run nobody was
    /// watching records.
    fn kept_change(&self, r: &SkillRevision) -> bool {
        r.run_id.as_ref().is_some_and(|id| self.run(id).is_ok_and(|run| !super::ceo_watching(&run)))
    }

    /// The shared reference `file` as run `run_id` accepts it: as the run found it when it started, with each change
    /// recorded since then applied in turn (`expected`). As it is on disk when the run noted none. `None` when it does
    /// not exist.
    pub(super) fn accepted_reference(&self, run_id: &str, file: &str) -> Result<Option<String>> {
        let path = self.0.data_dir.join("employees").join(file);
        let found = lock(&self.0.active).get(run_id).and_then(|a| a.found.clone());
        // Under the locks every OmegaStar writer of a company file holds, so a write half done is never read.
        let db = self.db();
        let _writing = lock(&self.0.company_writing);
        match found {
            Some(found) => self.expected(&db, "", &found.disk, found.since, &GuardedFile { skill: own_skills::COMPANY.into(), file: file.into(), path }),
            None => Ok(fs::read_to_string(path).ok()),
        }
    }

    /// `edit_reference`. With `keeper` (`hand_reference_on`), names who keeps the shared reference `name`. Otherwise,
    /// for the caller's run nobody is watching, changes a reference the caller keeps by the office's record
    /// (`Store::reference_keeper`), the only place a keeper is read from: no text on disk or in a revision makes anyone
    /// its keeper. The change starts from the text the run accepts (`accepted_reference`), and its front matter stays
    /// as it is there. OmegaStar ends each line of prose the change adds or rewrites with the caller's name and today's
    /// date in place of any it had (`signed`), takes its top line from the record (`with_keeper`), writes it, records it
    /// as the run's change from the accepted text to the new one, and tells it (`tell_reference_change`). Another run's
    /// direct write still on disk stays there for that run's own end to settle (`merged`). Refused when
    /// the reference is not on disk now, as when another run deleted or moved it. One that never was there, sent whole, is
    /// put to you on a card instead (`propose_reference`), and so is a change to one nobody keeps
    /// (`propose_reference_change`). `name` is first resolved to the one
    /// file on disk it means, whatever its case (`reference_on_disk`), and that exact name is the one every keeper
    /// record, write and answer uses, so `Forums.md` never makes a second record beside `forums.md`.
    pub fn edit_reference_tool(&self, caller_run: &str, caller: &Employee, args: &Value) -> Result<Value> {
        let run = self.run(caller_run)?;
        let ceo = ceo_of(&self.db())?;
        let name = args.get("name").and_then(Value::as_str).unwrap_or_default().trim();
        if !own_skills::reference_name(name) {
            return Err(AppError::invalid(format!("\"{name}\" is not a reference name: send its file name, such as forums.md.")));
        }
        let on_disk = self.reference_on_disk(name)?;
        let name = on_disk.as_deref().unwrap_or(name);
        let file = format!("{}/{name}", own_skills::REFERENCES);
        let path = own_skills::recorded_path(&self.employee_dir(&caller.id), own_skills::COMPANY, &file)?;
        if args.get("keeper").is_some() {
            if on_disk.is_none() {
                return Err(AppError::invalid(absent(name)));
            }
            return self.hand_reference_on(&run, caller, name, &path, args);
        }
        if super::ceo_watching(&run) {
            return Err(AppError::invalid(format!(
                "{ceo} is in this conversation, so change the reference directly. A `keeper:` line you write changes nothing: to hand it on, send `keeper` on its own with `edit_reference`."
            )));
        }
        let edit = SkillEdit::from_args(args)?;
        let Some(accepted) = self.accepted_reference(caller_run, &file)? else {
            return match edit {
                SkillEdit::Whole { text, .. } if on_disk.is_none() => self.propose_reference(&run, caller, name, text),
                _ => Err(AppError::not_found(format!("There is no shared reference {name}."))),
            };
        };
        if on_disk.is_none() {
            return Err(AppError::invalid(absent(name)));
        }
        let keeper = self.db().reference_keeper(name)?;
        let mine = keeper == Some(caller.slug.to_lowercase());
        if let Some(who) = self.keeper_name(keeper.as_deref()).filter(|_| !mine) {
            return Err(AppError::invalid(format!("{who} keeps {name}, so ask them to change it.")));
        }
        let crlf = accepted.contains("\r\n");
        let lf = |t: &str| t.replace("\r\n", "\n");
        let base = lf(&accepted);
        let wanted = match edit {
            SkillEdit::Whole { text, .. } => lf(text),
            SkillEdit::Replace { old, new } => SkillEdit::Replace { old: &lf(old), new: &lf(new) }.apply(name, Some(&base))?,
        };
        if own_skills::front_matter(&wanted).0.trim_end() != own_skills::front_matter(&base).0.trim_end() {
            return Err(AppError::invalid(format!("Leave the front matter of {name} as it is: only a conversation with {ceo} changes who keeps it.")));
        }
        if !mine && wanted != base {
            let (old, new) = match edit {
                SkillEdit::Replace { old, new } => (lf(old), lf(new)),
                SkillEdit::Whole { .. } => changed_stretch(&base, &wanted),
            };
            return self.propose_reference_change(&run, caller, name, old, new);
        }
        let signed = signed(&wanted, &base, &caller.name, &self.signing_date()?, &signers(&self.db())?);
        if signed == base {
            return Ok(json!({ "changed": false, "reference": name }));
        }
        let kept = with_keeper(&signed, keeper.as_deref());
        let crlf_of = |t: String| if crlf { t.replace('\n', "\r\n") } else { t };
        let kept_on_disk = crlf_of(kept.clone());
        {
            // Read, merged, written and recorded under the lock every other company page writer holds, so none lands
            // between, and a run's end sees the write and its revision together or neither.
            let db = self.db();
            let _writing = lock(&self.0.company_writing);
            let Ok(disk) = fs::read_to_string(&path) else { return Err(AppError::invalid(absent(name))) };
            let write = if lf(&disk) == base { kept.clone() } else { merged(&base, &kept, &lf(&disk)) };
            own_skills::write_recorded(&path, own_skills::COMPANY, Some(&crlf_of(write)))?;
            if let Some(change) = own_skills::file_change(own_skills::COMPANY, &file, Some(accepted.clone()), Some(kept_on_disk.clone())) {
                db.insert_revision(&caller.id, &own_skills::revision(change, Some(caller_run.to_string()), now()))?;
            }
        }
        let kept = kept_on_disk;
        let told = self.tell_reference_change(&run, caller, name, &accepted, &kept).unwrap_or_else(|err| {
            log!("run {caller_run}: telling the change to {file} failed: {err}");
            vec![]
        });
        Ok(json!({ "changed": true, "reference": name, "told": told }))
    }

    /// Puts the new shared reference `name` to you on a card that shows its whole `text`, its prose signed and `caller`
    /// named as its keeper, for Use it to make it (`carry_out`). Nothing is written to the shared references until then.
    /// The card's topic names the caller, so a newer version of theirs takes its place, and a colleague's is another card.
    fn propose_reference(&self, run: &Run, caller: &Employee, name: &str, text: &str) -> Result<Value> {
        if text.trim().is_empty() {
            return Err(AppError::invalid("text is the whole reference as it should read"));
        }
        let ceo = ceo_of(&self.db())?;
        let signed = signed(&text.replace("\r\n", "\n"), "", &caller.name, &self.signing_date()?, &signers(&self.db())?);
        let full = with_keeper(&signed, Some(&caller.slug.to_lowercase()));
        let lower = name.to_lowercase();
        let message = claude::clip(&format!("Add {}'s new shared file {name}?", caller.name), 80);
        let why = format!("Everyone can read it, and {} keeps it up to date.", caller.name);
        let proposal = Proposal::Reference { name: name.to_string() };
        let card = self.proposal_card(caller, (&format!("new-references/{lower}"), &full), format!("new-reference:{}:{lower}", caller.slug), &message, Some(why), proposal)?;
        self.ask_card(&run.id, caller, card, false)?;
        let note = format!("{name} is new, so {ceo} sees it on a card. It is made, and yours to keep, when they press Use it, and their answer comes back to you here. Do not write it yourself.");
        Ok(json!({ "changed": false, "proposed": true, "reference": name, "note": note }))
    }

    /// Puts `new` in place of `old`, which is once in the shared reference `name` that nobody keeps, to you on a card
    /// that shows both, for Use it to write it in (`carry_out`). Nothing is written until then. The card's topic names the
    /// caller and `old`, so a newer change of theirs to the same text takes its place, and any other is another card.
    fn propose_reference_change(&self, run: &Run, caller: &Employee, name: &str, old: String, new: String) -> Result<Value> {
        let ceo = ceo_of(&self.db())?;
        let which = format!("{}:{}", name.to_lowercase(), cards::short_hash(&old));
        let shown = format!("**Now**\n\n{}\n\n**With the change**\n\n{}\n", old.trim(), if new.trim().is_empty() { "(taken out)" } else { new.trim() });
        let message = claude::clip(&format!("Use {}'s change to the shared file {name}?", caller.name), 80);
        let why = changes_said(Some(&old), &new);
        let proposal = Proposal::ReferenceChange { name: name.to_string(), old, new };
        let file = format!("reference-changes/{}.md", which.replace(':', "-"));
        let card = self.proposal_card(caller, (&file, &shown), format!("reference:{}:{which}", caller.slug), &message, why, proposal)?;
        self.ask_card(&run.id, caller, card, false)?;
        let note = format!("Nobody keeps {name}, so {ceo} sees your change on a card. OmegaStar writes it in when they press Use it, and their answer comes back to you here. Do not write it yourself or ask them on a card of your own.");
        Ok(json!({ "changed": false, "proposed": true, "reference": name, "note": note }))
    }

    /// Today in the office's time zone, as a signed line dates it (`signed`).
    fn signing_date(&self) -> Result<String> {
        signing_date(&self.db())
    }

    /// `edit_reference` with `keeper` in `args`: makes the colleague with that slug keeper of the shared reference
    /// `name` at `path`, or nobody when it is empty. Only in a conversation you are watching while it works
    /// (`ceo_watching` and `Store::ceo_watching_running`): not a run nobody watches, the turn a tap on a card starts,
    /// or a due check. It records the keeper, which takes effect at once, and writes the reference's top line from it
    /// (`with_keeper`), recorded as the run's change. Refused when the reference is not on disk now.
    fn hand_reference_on(&self, run: &Run, caller: &Employee, name: &str, path: &Path, args: &Value) -> Result<Value> {
        let ceo = ceo_of(&self.db())?;
        let watched = super::ceo_watching(run) && self.db().ceo_watching_running(Some(&caller.id))?;
        if !watched {
            let keeper = self.db().reference_keeper(name)?;
            let who = self.keeper_name(keeper.as_deref()).unwrap_or_else(|| "Nobody".into());
            return Err(AppError::invalid(format!("{who} keeps {name}: only a conversation with {ceo} changes who keeps it.")));
        }
        if ["old", "new", "text"].iter().any(|k| args.get(k).is_some()) {
            return Err(AppError::invalid("Send keeper on its own, with no old, new or text."));
        }
        let Some(slug) = args.get("keeper").and_then(Value::as_str).map(|k| k.trim().to_lowercase()) else { return Err(AppError::invalid("keeper is a colleague's slug, or empty for nobody.")) };
        let slug = Some(slug).filter(|s| !s.is_empty());
        if let Some(s) = &slug {
            let colleagues = self.db().employees()?;
            if !colleagues.iter().any(|e| e.slug.to_lowercase() == *s) {
                return Err(AppError::invalid(format!("\"{s}\" is no colleague's slug. Use one from colleagues, or an empty keeper for nobody.")));
            }
        }
        let file = format!("{}/{name}", own_skills::REFERENCES);
        {
            let db = self.db();
            let _writing = lock(&self.0.company_writing);
            let Ok(disk) = fs::read_to_string(path) else { return Err(AppError::invalid(absent(name))) };
            let crlf = disk.contains("\r\n");
            let topped = with_keeper(&disk.replace("\r\n", "\n"), slug.as_deref());
            let topped = if crlf { topped.replace('\n', "\r\n") } else { topped };
            if let Some(change) = own_skills::file_change(own_skills::COMPANY, &file, Some(disk), Some(topped.clone())) {
                own_skills::write_recorded(path, own_skills::COMPANY, Some(&topped))?;
                db.insert_revision(&caller.id, &own_skills::revision(change, Some(run.id.clone()), now()))?;
            }
            db.set_reference_keeper(name, slug.as_deref())?;
        }
        Ok(json!({ "changed": true, "reference": name, "keeper": slug }))
    }

    /// The shared reference on disk that the reference name `name` means, by its exact name there
    /// (`own_skills::resolve_reference`), or `None` when no file matches. Refused when more than one does, as
    /// `Forums.md` and `forums.md` on a disk that tells case apart, so no keeper is read or written for either.
    fn reference_on_disk(&self, name: &str) -> Result<Option<String>> {
        match own_skills::resolve_reference(&self.0.data_dir.join("employees"), name) {
            own_skills::ReferenceMatch::One(exact) => Ok(Some(exact)),
            own_skills::ReferenceMatch::None => Ok(None),
            own_skills::ReferenceMatch::Many(names) => {
                let ceo = ceo_of(&self.db())?;
                Err(AppError::invalid(format!(
                    "More than one shared reference matches {name} ({}), so OmegaStar cannot tell which one is meant: only a conversation with {ceo} sorts them out.",
                    names.join(" and ")
                )))
            }
        }
    }

    /// The name of the colleague whose slug is `keeper`, a reference's keeper by the record. `None` for nobody.
    fn keeper_name(&self, keeper: Option<&str>) -> Option<String> {
        let k = keeper?;
        self.db().employees().ok()?.into_iter().find(|e| e.slug.to_lowercase() == k).map(|e| e.name)
    }

    /// Shows you the news `card` once per topic: in place of the news card about the same topic on whichever run has
    /// it, unseen again and with no new notification, or else on run `run_id` with one. It is OmegaStar's news, not the
    /// run's own ask, so the run's limit on cards does not hold it back.
    fn tell_once(&self, run_id: &str, who: &Employee, card: Card) -> Result<()> {
        let topic = card.topic();
        let swap = |cards: &mut Vec<Card>, needs_you: &mut Vec<String>| -> bool {
            let Some(old) = cards.iter_mut().find(|c| matches!(c.ask, CardAsk::News) && c.topic() == topic) else { return false };
            needs_you.retain(|m| *m != old.message);
            needs_you.push(card.message.clone());
            *old = card.clone();
            true
        };
        if lock(&self.0.active).values_mut().any(|a| swap(&mut a.cards, &mut a.needs_you)) {
            return Ok(());
        }
        let runs = match &topic {
            Some(t) => self.db().topic_runs(t)?,
            None => vec![],
        };
        for mut r in runs.into_iter().rev() {
            if swap(&mut r.cards, &mut r.needs_you) {
                r.archived_at = None;
                self.db().save_run(&r)?;
                self.sink().run_updated(&r);
                return Ok(());
            }
        }
        let message = card.message.clone();
        let pushed = match lock(&self.0.active).get_mut(run_id) {
            Some(a) => {
                a.needs_you.push(message.clone());
                a.cards.push(card.clone());
                true
            }
            None => false,
        };
        if !pushed {
            return self.ask_card(run_id, who, card, false).map(|_| ());
        }
        self.sink().notify(&format!("{} needs you", who.name), &message);
        Ok(())
    }

    /// Puts a tidy's version of the whole company page to you on a card, with Use it to write it in (`carry_out`). `args`
    /// may add the shared references it adds or changes, as they should read, and `lines`: where each line of the page
    /// or of a changed reference went when it is not kept word for word (`line_fates`). A proposal that would lose a line
    /// is refused, naming every such line (`proposal_losses`), and so is one whose `keeper:` line in a reference does not
    /// name its keeper by the office's record (`Store::reference_keeper`, nobody for a new one), each read by the name on
    /// disk the proposed name means (`reference_on_disk`). Only a tidy proposes one, and it never writes the page or a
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
        let mut refs = BTreeMap::new();
        for (name, t) in proposed_references(args.get("references"))? {
            let name = self.reference_on_disk(&name)?.unwrap_or(name);
            refs.insert(name, t);
        }
        refs.retain(|name, t| refs_now.get(name).is_none_or(|now| now.trim() != t.trim()));
        let page = self.company_page()?.text;
        if text == page.trim() && refs.is_empty() {
            return Err(AppError::invalid("That is the page as it is now, so there is nothing to propose."));
        }
        for (n, t) in &refs {
            let recorded = if refs_now.contains_key(n) { self.db().reference_keeper(n)? } else { None };
            if own_skills::reference_keeper(t) != recorded {
                let ceo = ceo_of(&self.db())?;
                return Err(AppError::invalid(match recorded.as_deref() {
                    Some(slug) => format!("Leave the top line of {n} as `keeper: {slug}`: that is who keeps it by the office's record, and who keeps a reference changes only in a conversation with {ceo}."),
                    None => format!("Leave out a keeper line in {n}: nobody keeps it by the office's record, and who keeps a reference changes only in a conversation with {ceo}."),
                }));
            }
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
        self.proposal_card(e, (name, text), key, &message, changes_said(before, text), proposal)
    }

    /// A card that puts `e`'s proposal to you, its `file` (name, text) saved in `workspace/proposals/` in their folder for
    /// the card to show: Use it carries it out (`carry_out`).
    pub(super) fn proposal_card(&self, e: &Employee, (name, text): (&str, &str), key: String, message: &str, why: Option<String>, proposal: Proposal) -> Result<Card> {
        let dir = self.employee_dir(&e.id).join("workspace").join("proposals");
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap_or(&dir))?;
        own_skills::write_recorded(&path, own_skills::NOTES, Some(text))?;
        let why = why.map(|w| claude::clip(&w, cards::WHY_CHARS));
        let mut card = Card::new(message, why, Some(key), CardAsk::Choices { choices: vec!["Use it".into()], recommended: 0, details: vec![] });
        card.file = Some(fs::canonicalize(&path)?.to_string_lossy().into_owned());
        card.proposal = Some(proposal);
        Ok(card)
    }

    /// Changes an employee's own title or description as `change` says. The caller tells the app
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

    /// The text an older build's card about one of `e`'s responsibilities shows (`cards::duty_text`), each schedule by
    /// its label.
    pub(super) fn duty_text(db: &Store, e: &Employee, before: Option<&Responsibility>, after: Option<&Responsibility>) -> Result<String> {
        let schedules = db.schedules(&e.id)?;
        let label = |id: &str| schedules.iter().find(|s| s.id == id).map_or_else(|| id.to_string(), |s| claude::one_line(&s.label));
        Ok(cards::duty_text(before, after, label))
    }

    /// Carries out a proposal card `run` raised, now that you went ahead: adds a line to the company page, writes the
    /// employee's saved version (the card's file) into what they own, the company page or a new shared reference, or
    /// changes their profile exactly as the card shows. You decided, so it stands like your own edit: a run that
    /// changed the same file meanwhile has only its own change put back. The company page and its shared
    /// references keep what changed on them since the proposal (`reconciled`). When that cannot be done safely, or a
    /// later proposal of the same employee's took its files' place (the base kept beside them is not its own), nothing is
    /// written and both the proposer and you are told why (`Carried::Stale`). One made before bases were kept is used
    /// only when it can be told safe without one (`proposal_losses`, `unseen_lines`).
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
                    self.record_together(db, &run.employee_id, own_skills::COMPANY, None, &texts)?;
                }
                return Ok(carried);
            }
            Some(Proposal::Reference { name: file }) => {
                let text = saved()?;
                let e = db.employee(&run.employee_id)?.ok_or_else(|| AppError::not_found("employee not found"))?;
                let _writing = lock(&self.0.company_writing);
                if own_skills::resolve_reference(&self.0.data_dir.join("employees"), file) != own_skills::ReferenceMatch::None {
                    return Ok(Carried::Stale {
                        told: format!("Not used, and nothing was changed: a shared reference called {file} was made since you proposed this. Read it, and ask its keeper to add what is missing."),
                        why: format!("Nothing was changed, because a shared file called {file} was made since {} proposed this. {} was told to read that one.", e.name, e.name),
                    });
                }
                // The keeper is whoever proposed it, by the run's own record, whatever the saved text names now.
                let slug = e.slug.to_lowercase();
                self.record_together(db, &e.id, own_skills::COMPANY, None, &[(format!("{}/{file}", own_skills::REFERENCES), with_keeper(&text, Some(&slug)))])?;
                db.set_reference_keeper(file, Some(&slug))?;
            }
            Some(Proposal::ReferenceChange { name: file, old, new }) => {
                let e = db.employee(&run.employee_id)?.ok_or_else(|| AppError::not_found("employee not found"))?;
                let _writing = lock(&self.0.company_writing);
                let path = format!("{}/{file}", own_skills::REFERENCES);
                let now = self.company_file(&path);
                let base = now.as_deref().map(|t| t.replace("\r\n", "\n"));
                let (Some(base), Ok(wanted)) = (&base, SkillEdit::Replace { old, new }.apply(file, base.as_deref())) else {
                    return Ok(Carried::Stale {
                        told: format!("Not used, and nothing was changed: {file} no longer has the text your change replaces. Read it again, and send your change again if it still matters."),
                        why: format!("Nothing was changed, because {file} changed since {} proposed this. {} was told to read it again.", e.name, e.name),
                    });
                };
                let signed = signed(&wanted, base, &e.name, &signing_date(db)?, &signers(db)?);
                let signed = if now.is_some_and(|t| t.contains("\r\n")) { signed.replace('\n', "\r\n") } else { signed };
                self.record_together(db, &e.id, own_skills::COMPANY, None, &[(path, signed)])?;
            }
            Some(Proposal::Owns) => {
                record(db, &self.employee_dir(&run.employee_id), &run.employee_id, own_skills::OWN, own_skills::OWN_FILE, Some(&saved()?), None)?;
            }
            Some(Proposal::Profile(change)) => {
                // Only what the card shows you: not if the file was edited since, or the profile changed under it.
                let e = db.employee(&run.employee_id)?.ok_or_else(|| AppError::not_found("employee not found"))?;
                let changed = || AppError::conflict(format!("{}'s profile or this update changed since the card went up, so nothing was changed. Answer No and ask them to propose it again.", e.name));
                let shown = saved()?;
                let plain = ProfileChange { objective: None, ..change.clone() };
                match &change.objective {
                    // A card from before what they own held their objective: it goes onto that page, over what the
                    // card showed as the objective then.
                    Some(to) => {
                        let was = owns::objective_was(&shown, &plain.text(&e), to).ok_or_else(changed)?;
                        self.put_own_objective(db, &run.employee_id, to, Some(&was).filter(|w| *w != "not set").map(String::as_str))?;
                    }
                    None if shown != plain.text(&e) => return Err(changed()),
                    None => {}
                }
                self.change_profile(db, &run.employee_id, &plain)?;
            }
            Some(Proposal::Responsibility { before, after }) => {
                // A card from before what they own held their responsibilities: exactly the words on the card, as a
                // section of that page, and not if the file was edited since or that section is no longer there.
                let e = db.employee(&run.employee_id)?.ok_or_else(|| AppError::not_found("employee not found"))?;
                let changed = || AppError::conflict(format!("What {} owns or this card changed since it went up, so nothing was changed. Answer No and ask them to write it into what they own.", e.name));
                if saved()? != Self::duty_text(db, &e, before.as_deref(), after.as_deref())? {
                    return Err(changed());
                }
                self.put_own_section(db, &run.employee_id, before.as_deref(), after.as_deref()).map_err(|err| match err.code {
                    crate::error::ErrorCode::Conflict => changed(),
                    _ => err,
                })?;
            }
            // Its reply run, which `answer_card` starts with the rest of the answers, is all it does. A rewritten skill
            // page is put in by `carry_rewrite`.
            Some(Proposal::Resume { .. } | Proposal::Skill { .. }) | None => {}
        }
        Ok(Carried::AsShown)
    }
}

impl Office {
    /// Writes each (file, text) of the recorded skill `skill`, such as the company page and its shared references, then
    /// keeps a revision of each that changed, as `run_id`'s when a run made it, all in one transaction, so they change
    /// together: when a write fails, or the revisions cannot be kept, every file it began to write, even one written only
    /// part way, gets its earlier text back and no revision is kept.
    pub(super) fn record_together(&self, db: &Store, employee_id: &str, skill: &str, run_id: Option<&str>, texts: &[(String, String)]) -> Result<()> {
        self.record_together_with(db, employee_id, skill, run_id, texts, &|path, text| own_skills::write_recorded(path, skill, text))
    }

    /// `record_together`, writing each file with `write`.
    fn record_together_with(&self, db: &Store, employee_id: &str, skill: &str, run_id: Option<&str>, texts: &[(String, String)], write: &dyn Fn(&Path, Option<&str>) -> Result<()>) -> Result<()> {
        let dir = self.employee_dir(employee_id);
        let at = now();
        let mut done: Vec<(PathBuf, SkillRevision)> = vec![];
        let written = texts.iter().try_for_each(|(file, text)| -> Result<()> {
            let path = own_skills::recorded_path(&dir, skill, file)?;
            let Some(fc) = own_skills::file_change(skill, file, fs::read_to_string(&path).ok(), Some(text.clone())) else { return Ok(()) };
            // Remembered before the write, so a write that fails part way is put back too.
            done.push((path.clone(), own_skills::revision(fc, run_id.map(String::from), at)));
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
pub(super) struct Base {
    pub id: String,
    pub files: BTreeMap<String, Option<String>>,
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
pub(super) fn combined(base: Option<&str>, now: Option<&str>, proposed: &str) -> Option<String> {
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

/// The lines of a page or reference as proposals compare them, without blank lines, headings and front matter.
fn bare_lines(text: &str) -> Vec<&str> {
    own_skills::front_matter(text).1.lines().filter(|l| !heading(l)).map(bare).filter(|l| !l.is_empty()).collect()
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

/// The lines added and removed over `changes` (each a before and after text) in turn, front matter aside: a line one
/// change adds and a later one removes is in neither, and the other way round. Pure.
fn summed_lines<'a>(changes: impl Iterator<Item = (&'a str, &'a str)>) -> (Vec<String>, Vec<String>) {
    let (mut added, mut removed): (Vec<String>, Vec<String>) = (vec![], vec![]);
    for (before, after) in changes {
        let (more, fewer) = changed_lines(own_skills::front_matter(before).1, own_skills::front_matter(after).1);
        for l in fewer {
            match added.iter().position(|a| a == l) {
                Some(i) => drop(added.remove(i)),
                None => removed.push(l.to_string()),
            }
        }
        for l in more {
            match removed.iter().position(|r| r == l) {
                Some(i) => drop(removed.remove(i)),
                None => added.push(l.to_string()),
            }
        }
    }
    (added, removed)
}

/// The names that sign lines in this office, folded: each employee's and the CEO's.
pub(super) fn signers(db: &Store) -> Result<HashSet<String>> {
    let ceo = db.company()?.map(|c| c.ceo_name);
    Ok(db.employees()?.into_iter().map(|e| e.name).chain(ceo).map(|n| n.trim().to_lowercase()).filter(|n| !n.is_empty()).collect())
}

/// `line` without the `(name, date)` endings company lines carry, a full stop after one allowed. The name is one of
/// `signers` and the date reads as "9 Mar 2026" or "9 March 2026", so "(due, 28 Feb 2027)" and "(from $8, 1 Jan 2027)"
/// are part of what the line says. Pure.
fn unsigned<'a>(line: &'a str, signers: &HashSet<String>) -> &'a str {
    let mut line = line.trim_end();
    loop {
        let bare = line.strip_suffix('.').unwrap_or(line);
        let Some((said, sign)) = bare.strip_suffix(')').and_then(|l| l.rsplit_once('(')) else { return line };
        let Some((who, date)) = sign.split_once(',') else { return line };
        let dated = ["%d %b %Y", "%d %B %Y"].iter().any(|f| chrono::NaiveDate::parse_from_str(date.trim(), f).is_ok());
        if !dated || !signers.contains(&who.trim().to_lowercase()) {
            return line;
        }
        line = said.trim_end();
    }
}

/// `text` with each line of its body that is not in `base` (compared trimmed) ending with `({name}, {date})` in place of
/// any such endings it had, so OmegaStar, not the writer, says who changed it and when. Blank lines, headings, code, the
/// rows of a table and front matter stay as they are, and so do line endings. Pure.
fn signed(text: &str, base: &str, name: &str, date: &str, signers: &HashSet<String>) -> String {
    let had: HashSet<&str> = own_skills::front_matter(base).1.lines().map(str::trim).collect();
    let (front, body) = own_skills::front_matter(text);
    let mut out = front.to_string();
    for (line, verbatim) in body.split_inclusive('\n').zip(crate::rewrite::verbatim(body)) {
        let content = line.trim_end_matches(['\n', '\r']);
        if verbatim || content.trim().is_empty() || heading(content) || had.contains(content.trim()) {
            out += line;
        } else {
            out += &format!("{} ({name}, {date}){}", unsigned(content, signers), &line[content.len()..]);
        }
    }
    out
}

/// `text` (with `\n` line endings) whose front matter names `keeper` as the office records it: the first `keeper:`
/// line says it and any other goes, a block is added at the top when there is none, and one left empty goes. As it
/// is when it already names that keeper. Pure.
fn with_keeper(text: &str, keeper: Option<&str>) -> String {
    if own_skills::reference_keeper(text).as_deref() == keeper {
        return text.to_string();
    }
    let (front, body) = own_skills::front_matter(text);
    let is_keeper = |l: &str| l.split_once(':').is_some_and(|(key, _)| key.trim().eq_ignore_ascii_case("keeper"));
    let inner: Vec<&str> = front.lines().skip(1).take(front.lines().count().saturating_sub(2)).collect();
    let mut lines: Vec<String> = vec![];
    let mut said = false;
    for l in inner {
        if !is_keeper(l) {
            lines.push(l.to_string());
        } else if !said {
            said = true;
            lines.extend(keeper.map(|k| format!("keeper: {k}")));
        }
    }
    if !said {
        lines.splice(0..0, keeper.map(|k| format!("keeper: {k}")));
    }
    if lines.is_empty() {
        return body.to_string();
    }
    format!("---\n{}\n---\n{body}", lines.join("\n"))
}

/// Why `edit_reference` changed nothing in the shared reference `name` that is not on disk now.
fn absent(name: &str) -> String {
    format!("{name} is not in the shared references folder now, as when another run deleted or moved it, so nothing changed.")
}

/// What goes on disk when a keeper changes `base` to `kept` while the file holds `disk`: the lines of `base` that both
/// still have, with the lines each added where it added them. In one place, those of `disk` come first, and those both
/// added are there once. So another run's direct write is still there for that run's own end to settle, and one change
/// can be applied to a text it was not made to, or that holds it already. Lines are matched in order (`matched`), so a
/// repeated line, such as a blank one, counts each time. Texts end lines with `\n`, and the result ends in one when
/// `kept` does. Pure.
fn merged(base: &str, kept: &str, disk: &str) -> String {
    let [base, kept_lines, disk] = [base, kept, disk].map(|t| t.lines().collect::<Vec<_>>());
    let (in_kept, in_disk) = (matched(&base, &kept_lines), matched(&base, &disk));
    let (ours, theirs) = (added(&kept_lines, &in_kept, base.len()), added(&disk, &in_disk, base.len()));
    let in_disk: HashMap<usize, usize> = in_disk.into_iter().collect();
    let stay = in_kept.into_iter().filter_map(|(i, k)| Some((k, *in_disk.get(&i)?)));
    let (mut out, mut k, mut d) = (vec![], 0, 0);
    for (to_k, to_d) in stay.chain([(kept_lines.len(), disk.len())]) {
        // What each added between two lines that stay: the ones in both once, the others in the order of their places.
        let (our_places, our): (Vec<usize>, Vec<&str>) = ours[k..to_k].iter().copied().flatten().unzip();
        let (their_places, their): (Vec<usize>, Vec<&str>) = theirs[d..to_d].iter().copied().flatten().unzip();
        let (mut i, mut j) = (0, 0);
        for (to_i, to_j) in matched(&our, &their).into_iter().chain([(our.len(), their.len())]) {
            let mut between: Vec<(usize, &str)> = (j..to_j).map(|n| (their_places[n], their[n])).chain((i..to_i).map(|n| (our_places[n], our[n]))).collect();
            between.sort_by_key(|(place, _)| *place);
            out.extend(between.into_iter().map(|(_, line)| line).chain(our.get(to_i).copied()));
            (i, j) = (to_i + 1, to_j + 1);
        }
        out.extend(kept_lines.get(to_k));
        (k, d) = (to_k + 1, to_d + 1);
    }
    out.join("\n") + if kept.ends_with('\n') && !out.is_empty() { "\n" } else { "" }
}

/// Each line of `text` with its place among the `base` lines it was made from, or `None` for one of those (`pairs`, from
/// `matched`). A line put in for the one before another comes before a line put in for that one. Pure.
fn added<'a>(text: &[&'a str], pairs: &[(usize, usize)], base: usize) -> Vec<Option<(usize, &'a str)>> {
    let (mut pairs, mut after) = (pairs.iter().peekable(), 0);
    let place = |(at, line): (usize, &&'a str)| {
        if let Some((i, _)) = pairs.next_if(|(_, there)| *there == at) {
            after = i + 1;
            return None;
        }
        Some((after + pairs.peek().map_or(base, |(i, _)| *i), *line))
    };
    text.iter().enumerate().map(place).collect()
}

/// The pairs of indices of a longest run of lines `a` and `b` share in order, oldest first. Pure.
pub(super) fn matched(a: &[&str], b: &[&str]) -> Vec<(usize, usize)> {
    let mut longest = vec![vec![0u32; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            longest[i][j] = if a[i] == b[j] { longest[i + 1][j + 1] + 1 } else { longest[i + 1][j].max(longest[i][j + 1]) };
        }
    }
    let (mut i, mut j, mut pairs) = (0, 0, vec![]);
    while i < a.len() && j < b.len() {
        if a[i] == b[j] {
            pairs.push((i, j));
            (i, j) = (i + 1, j + 1);
        } else if longest[i + 1][j] >= longest[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    pairs
}

/// `text` with each change (`before`, `after`, `None` for no file) applied in turn: a change made to `text` as it is
/// gives its `after`, and one made to another text has the lines it removed taken out and the lines it added put in
/// (`merged`). Where `text` or `after` is no file, `after` stands. Line endings follow `text`. Pure.
fn applied(text: Option<&String>, changes: impl IntoIterator<Item = (Option<String>, Option<String>)>) -> Option<String> {
    let lf = |t: Option<&String>| t.map_or(String::new(), |t| t.replace("\r\n", "\n"));
    let mut out = text.cloned();
    for (before, after) in changes {
        if out == before || out.is_none() || after.is_none() {
            out = after;
            continue;
        }
        let crlf = out.as_ref().is_some_and(|t| t.contains("\r\n"));
        let text = merged(&lf(before.as_ref()), &lf(out.as_ref()), &lf(after.as_ref()));
        out = Some(if crlf { text.replace('\n', "\r\n") } else { text });
    }
    out
}

/// The guarded files with these `keys` (skill, file) of the employee whose folder is `dir`, each once.
fn guarded_files<'a>(dir: &Path, keys: impl Iterator<Item = &'a (String, String)>) -> Vec<GuardedFile> {
    let file = |(skill, file): &(String, String)| Some(GuardedFile { path: own_skills::recorded_path(dir, skill, file).ok()?, skill: skill.clone(), file: file.clone() });
    keys.collect::<BTreeSet<_>>().into_iter().filter_map(file).collect()
}

/// Whether a change to a line is the ending run's own, which you are `watching` or not: `mine` is how sure that is, and
/// `beside` how sure it is of each other run at work, with whether you are watching that one. It is when the run's calls
/// show it, or when they may hide it and no other run's show it. Not when a conversation you are watching made it too, or
/// may have where the run's calls do not show it: you may have asked for it. Pure.
fn is_own(watching: bool, mine: Made, beside: impl Iterator<Item = (bool, Made)>) -> bool {
    let (mut asked, mut any) = (Made::No, Made::No);
    for (watched, made) in beside {
        any = any.max(made);
        asked = asked.max(if watched { made } else { Made::No });
    }
    match mine {
        Made::Yes => watching || asked < Made::Yes,
        Made::Maybe => any < Made::Yes && (watching || asked == Made::No),
        Made::No => false,
    }
}

/// The lines taken out of `was`, and those put in, to make `now` (`matched`). Pure.
pub(super) fn changes(was: Option<&String>, now: Option<&String>) -> [HashSet<String>; 2] {
    let [was, now] = [was, now].map(|t| t.map_or(vec![], |t| t.lines().collect::<Vec<_>>()));
    let (stay_was, stay_now): (HashSet<usize>, HashSet<usize>) = matched(&was, &now).into_iter().unzip();
    let rest = |lines: &[&str], stay: &HashSet<usize>| lines.iter().enumerate().filter(|(i, _)| !stay.contains(i)).map(|(_, l)| l.to_string()).collect();
    [rest(&was, &stay_was), rest(&now, &stay_now)]
}

/// What `now` would be without the run's own part of what changed in it from `expected`: each line that is its own and
/// was put in is out, and each it took out is back in place. `own` tells whether a line put in (`true`) or taken out is
/// the run's; one with no words goes with the others changed in its place. All of them being its own gives `expected`
/// exactly. Line endings follow `now`. Pure.
fn without(expected: Option<&String>, now: Option<&String>, own: impl Fn(&str, bool) -> bool) -> Option<String> {
    let [was, is] = [expected, now].map(|t| t.map_or(vec![], |t| t.lines().collect::<Vec<_>>()));
    let (mut out, mut all, mut i, mut j) = (vec![], true, 0, 0);
    for (a, b) in matched(&was, &is).into_iter().chain([(was.len(), is.len())]) {
        let owned = |lines: &[&str], put_in: bool| lines.iter().map(|l| (!words(l).is_empty()).then(|| own(l, put_in))).collect::<Vec<_>>();
        let (gone, new) = (owned(&was[i..a], false), owned(&is[j..b], true));
        let whole = gone.iter().chain(&new).flatten().all(|own| *own);
        all &= whole;
        let mut stay = is[j..b].iter().zip(new).filter(|(_, own)| !own.unwrap_or(whole)).map(|(line, _)| *line);
        for (line, own) in was[i..a].iter().zip(gone) {
            // Its own line goes back where it was, and one another run took out gives its place to one that run put in.
            out.extend(if own.unwrap_or(whole) { Some(*line) } else { stay.next() });
        }
        out.extend(stay);
        out.extend(was.get(a));
        (i, j) = (a + 1, b + 1);
    }
    if all {
        return expected.cloned();
    }
    if out.is_empty() && (expected.is_none() || now.is_none()) {
        return None;
    }
    let text = now.or(expected).map_or("", String::as_str);
    let end = if text.contains("\r\n") { "\r\n" } else { "\n" };
    Some(out.join(end) + if text.ends_with('\n') && !out.is_empty() { end } else { "" })
}

/// The smallest run of whole lines in which `wanted` differs from `base`, as it reads in each, with as many lines
/// around it as it takes for the first to be in `base` once and not blank. Pure.
fn changed_stretch(base: &str, wanted: &str) -> (String, String) {
    let (a, b): (Vec<&str>, Vec<&str>) = (base.split_inclusive('\n').collect(), wanted.split_inclusive('\n').collect());
    let mut start = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let mut end = a[start..].iter().rev().zip(b[start..].iter().rev()).take_while(|(x, y)| x == y).count();
    loop {
        let old = a[start..a.len() - end].concat();
        if (start == 0 && end == 0) || (!old.trim().is_empty() && base.matches(&old).count() == 1) {
            return (old, b[start..b.len() - end].concat());
        }
        if start > 0 {
            start -= 1;
        } else {
            end -= 1;
        }
    }
}

/// Whether a change to a shared reference can wait for the next tidy: once heading lines are set aside, every line
/// taken out pairs with one put in at the same place that rewords it, and every line put in with one taken out
/// (`rewords`). A line added or removed outright, replaced by one that may say something else, or taken out in one
/// place and put in at another, as is or reworded, makes it false: the same words in another place, whatever the list
/// mark, are a move. A change only to heading lines, or only to a line's `(Name, 5 Nov 2026)` ending by one of
/// `signers`, can wait. Pure.
pub(super) fn only_rewordings(hunks: &[claude::ReferenceHunk], signers: &HashSet<String>) -> bool {
    let body = |side: fn(&claude::ReferenceHunk) -> &Vec<String>| {
        hunks.iter().enumerate().flat_map(|(at, h)| side(h).iter().filter(|l| heading_level(l).is_none()).map(move |l| (at, l))).collect::<Vec<_>>()
    };
    let (gone, new) = (body(|h| &h.gone), body(|h| &h.new));
    let said = |l: &str| tidy::words(unsigned(l, signers)).iter().map(|w| w.to_lowercase()).collect::<Vec<_>>();
    if gone.len() != new.len() || gone.iter().any(|(at, g)| new.iter().any(|(there, n)| at != there && said(g) == said(n))) {
        return false;
    }
    let mut new: Vec<Option<(usize, &String)>> = new.into_iter().map(Some).collect();
    gone.iter().all(|(at, g)| match new.iter_mut().find(|n| n.is_some_and(|(there, n)| there == *at && rewords(g, n, signers))) {
        Some(n) => n.take().is_some(),
        None => false,
    })
}

/// Whether `a` and `b` say the same thing in other words, leaning towards no: they share at least 3 in 4 of the longer
/// line's words (case folded, punctuation and a `(Name, 5 Nov 2026)` ending by one of `signers` dropped), and no word only one of them
/// has holds a digit, says no ("not", "never", "don't"), or starts with a capital letter past the line's first word, as
/// a name does. Pure.
fn rewords(a: &str, b: &str, signers: &HashSet<String>) -> bool {
    let (wa, wb) = (tidy::words(unsigned(a, signers)), tidy::words(unsigned(b, signers)));
    let fold = |ws: &[&str]| ws.iter().map(|w| w.to_lowercase()).collect::<HashSet<_>>();
    let (fa, fb) = (fold(&wa), fold(&wb));
    let longer = fa.len().max(fb.len());
    if longer == 0 || fa.intersection(&fb).count() * 4 < longer * 3 {
        return false;
    }
    let telling = |ws: &[&str], other: &HashSet<String>| {
        ws.iter().enumerate().any(|(i, w)| {
            let folded = w.to_lowercase();
            !other.contains(&folded) && (w.chars().any(char::is_numeric) || tidy::is_negation(&folded) || (i > 0 && w.chars().next().is_some_and(char::is_uppercase)))
        })
    };
    !telling(&wa, &fb) && !telling(&wb, &fa)
}

/// What a proposal's card says it changes: the lines `now` adds to `before` and the ones it removes, or None when it
/// does neither. Pure.
fn changes_said(before: Option<&str>, now: &str) -> Option<String> {
    match line_changes(before, Some(now)) {
        (a, r) if a.is_empty() && r.is_empty() => None,
        (a, r) if r.is_empty() => Some(format!("Adds \"{a}\"")),
        (a, r) if a.is_empty() => Some(format!("Removes \"{r}\"")),
        (a, r) => Some(format!("Adds \"{a}\", removes \"{r}\"")),
    }
}

/// Today in the office's time zone, as a signed line dates it (`signed`).
fn signing_date(db: &Store) -> Result<String> {
    Ok(now().with_timezone(&db.settings()?.unwrap_or_default().zone()).format("%-d %b %Y").to_string())
}

/// (added, removed): the lines only `now` has and the lines only `before` has, trimmed, without blank lines and
/// headings, each joined with "; " and clipped to 500 characters. Pure.
fn line_changes(before: Option<&str>, now: Option<&str>) -> (String, String) {
    let (added, removed) = changed_lines(before.unwrap_or_default(), now.unwrap_or_default());
    (claude::clip(&added.join("; "), 500), claude::clip(&removed.join("; "), 500))
}

/// `line` with its spacing made single. Pure.
fn spaced(line: &str) -> String {
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// How deep a Markdown heading `line` is, the number of `#` before a space or the end, or None for a line that is not
/// a heading. Pure.
fn heading_level(line: &str) -> Option<usize> {
    let rest = line.trim_start_matches('#');
    let marks = line.len() - rest.len();
    ((1..=6).contains(&marks) && (rest.is_empty() || rest.starts_with(char::is_whitespace))).then_some(marks)
}

/// The heading lines above the line at `at` in `lines`, outermost first: each heading closes those at its own level
/// or deeper. Pure.
fn headings_above(lines: &[(&str, String)], at: usize) -> Vec<String> {
    let mut path: Vec<(usize, &str)> = vec![];
    for (line, _) in &lines[..at] {
        if let Some(level) = heading_level(line) {
            path.retain(|(above, _)| *above < level);
            path.push((level, line));
        }
    }
    path.into_iter().map(|(_, line)| line.to_string()).collect()
}

/// The lines of a shared reference's body after its front matter, trimmed, without blank lines, each with the form it
/// is compared in (`spaced`). Pure.
fn body_lines(text: &str) -> Vec<(&str, String)> {
    own_skills::front_matter(text).1.lines().map(str::trim).filter(|l| !l.is_empty()).map(|l| (l, spaced(l))).collect()
}

/// The most lines taken out times lines put in that `reference_diff` lines up one by one; past it the whole changed
/// stretch shows as taken out and put in, so a huge reference costs no more than about 32 MB to compare.
const DIFF_CELLS: usize = 4_000_000;

/// What changed in a shared reference's body from `before` to `now`, in the order it stands: each run of lines taken
/// out and put in, under the heading lines above it in `now`. Lines are trimmed, blank lines and front matter skipped,
/// and compared without their spacing, so the change is empty exactly when the two read the same that way. The lines kept in place are those of a longest common
/// run in which one heading outweighs every other line, so headings stay put and a line moved to another section
/// shows as taken out under one heading and put in under another. A renamed heading shows as that line taken out and
/// put in. Pure.
pub(super) fn reference_diff(before: &str, now: &str) -> Vec<claude::ReferenceHunk> {
    let (was, is) = (body_lines(before), body_lines(now));
    let same = was.iter().zip(&is).take_while(|(a, b)| a.1 == b.1).count();
    let end = was[same..].iter().rev().zip(is[same..].iter().rev()).take_while(|(a, b)| a.1 == b.1).count();
    let (a, b) = (&was[same..was.len() - end], &is[same..is.len() - end]);
    if a.len().saturating_mul(b.len()) > DIFF_CELLS {
        let own = |xs: &[(&str, String)]| xs.iter().map(|(l, _)| l.to_string()).collect();
        return vec![claude::ReferenceHunk { headings: headings_above(&is, same), gone: own(a), new: own(b) }];
    }
    let heading = a.len() as u64 + 1;
    let mut kept = vec![vec![0u64; b.len() + 1]; a.len() + 1];
    for (i, (line, x)) in a.iter().enumerate().rev() {
        for (j, (_, y)) in b.iter().enumerate().rev() {
            let weight = if heading_level(line).is_some() { heading } else { 1 };
            kept[i][j] = if x == y { kept[i + 1][j + 1] + weight } else { kept[i + 1][j].max(kept[i][j + 1]) };
        }
    }
    let (mut hunks, mut open, mut i, mut j) = (vec![], None::<claude::ReferenceHunk>, 0, 0);
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i].1 == b[j].1 {
            hunks.extend(open.take());
            (i, j) = (i + 1, j + 1);
            continue;
        }
        let hunk = open.get_or_insert_with(|| claude::ReferenceHunk { headings: headings_above(&is, same + j), gone: vec![], new: vec![] });
        if i < a.len() && (j == b.len() || kept[i + 1][j] >= kept[i][j + 1]) {
            hunk.gone.push(a[i].0.to_string());
            i += 1;
        } else {
            hunk.new.push(b[j].0.to_string());
            j += 1;
        }
    }
    hunks.extend(open);
    hunks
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

    /// A run's end puts a line back, then an `edit_reference` writes it again at once.
    #[tokio::test]
    async fn a_line_put_back_and_then_recorded_is_expected_to_stay() {
        let dir = temp_path("put-back-then-recorded");
        let office = open_office(&dir).await;
        let f = GuardedFile { skill: own_skills::COMPANY.into(), file: "references/forums.md".into(), path: dir.join("forums.md") };
        let (without, with) = ("# Forums\n".to_string(), "# Forums\n- Zoë answers café threads\n".to_string());
        let texts = own_skills::Snapshot::from([((f.skill.clone(), f.file.clone()), without.clone())]);
        for _ in 0..50 {
            let since = now();
            office.note_unrecorded(&f.path, Some(with.clone()), Some(without.clone()));
            let change = own_skills::file_change(&f.skill, &f.file, Some(without.clone()), Some(with.clone())).unwrap();
            let db = office.db();
            db.insert_revision("ada", &own_skills::revision(change, None, now())).unwrap();
            assert_eq!(office.expected(&db, "ada", &texts, since, &f).unwrap().as_ref(), Some(&with));
        }
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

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
        fs::write(&own, &before).unwrap();
        starts(&office, &run, &e);
        writes(&office, &run, &own, &theirs);
        assert!(ends(&office, &run, &e).is_empty());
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

    /// Starts `run` of `e`'s as the office does: at work, with the guarded files noted as it finds them.
    fn starts(office: &Office, run: &Run, e: &Employee) {
        lock(&office.0.active).entry(run.id.clone()).or_insert_with(|| Active { token: "t".into(), employee_id: e.id.clone(), ..Default::default() });
        office.note_found(&run.id, &e.id, 0);
    }

    /// `run` writes `text` straight to the file at `path`.
    fn writes(office: &Office, run: &Run, path: &Path, text: &str) {
        fs::write(path, text).unwrap();
        let call = json!({ "type": "assistant", "message": { "content": [{ "type": "tool_use", "id": "t1", "name": "Write", "input": { "file_path": path, "content": text } }] } });
        let log = office.transcript_path(&run.id);
        fs::create_dir_all(log.parent().unwrap()).unwrap();
        fs::write(log, format!("{call}\n")).unwrap();
    }

    /// `run` of `e`'s ends: what it wrote in the guarded files is settled and its cards are saved on it. Gives back what its
    /// report should say of that.
    fn ends(office: &Office, run: &Run, e: &Employee) -> Vec<String> {
        let calls = FileCalls::of(&super::super::runs::attempt_text(&office.transcript_path(&run.id), 0), &office.employee_dir(&e.id));
        let (recorded, notes) = office.settle_guarded(run, e, &calls);
        assert!(recorded.is_empty(), "nobody is watching it");
        let a = lock(&office.0.active).remove(&run.id).unwrap();
        assert!(a.needs_you.iter().all(|m| a.cards.iter().any(|c| c.message == *m)), "no flag: {:?}", a.needs_you);
        let mut saved = office.run(&run.id).unwrap();
        (saved.cards, saved.needs_you) = (a.cards, a.needs_you);
        saved.state = RunState::Succeeded;
        office.db().save_run(&saved).unwrap();
        notes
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
    async fn a_profile_save_on_top_of_a_background_edit_stands_and_the_edit_comes_to_you_as_a_card() {
        let dir = temp_path("owns-overlap");
        let (office, e, run, _) = tidy_office(&dir).await;
        let own = office.employee_dir(&e.id).join(own_skills::OWN_FILE);
        fs::create_dir_all(own.parent().unwrap()).unwrap();
        let before = "# What Ada owns\n\nOrders.\n";
        let theirs = format!("{before}Refunds.\n");
        let saved = format!("{theirs}Stock.\n");
        fs::write(&own, before).unwrap();
        starts(&office, &run, &e);
        writes(&office, &run, &own, &theirs);
        office.save_profile(&e.id, e.draft(), e.draft(), Some(OwnEdit { base: Some(theirs.clone()), text: saved.clone() })).unwrap();
        assert!(ends(&office, &run, &e).is_empty());
        assert_eq!(office.own_page(&e.id), Some(format!("{before}Stock.\n")), "your line stands, and only the run's is put back");
        let card = card_of(&office, &run, 0);
        assert_eq!((card.message.as_str(), card.why.as_deref()), ("Use Ada's update to what they own?", Some("Adds \"Refunds.\"")));
        drop(office);
        let _ = fs::remove_dir_all(&dir);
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
        assert!(office.record_together(&db, &e.id, own_skills::COMPANY, None, &texts).is_err());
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

    /// Run `run` of `e`'s, which nobody is watching, starts and writes `text` straight over the company page.
    fn writes_page(office: &Office, run: &Run, e: &Employee, text: &str) {
        starts(office, run, e);
        writes(office, run, &own_skills::company_page_path(&office.0.data_dir.join("employees")), text);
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
        writes_page(&office, &week, &e, &theirs);
        assert!(ends(&office, &week, &e).is_empty());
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
        writes_page(&office, &week, &e, &theirs);
        assert!(ends(&office, &week, &e).is_empty());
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
    async fn a_save_in_you_beside_a_runs_line_stands_and_the_line_comes_to_you_as_a_card() {
        for at_once in [false, true] {
            let dir = temp_path("put-back-and-save");
            let (office, e, tidy, _) = tidy_office(&dir).await;
            office.save_company_page(SELL, None).unwrap();
            let (theirs, mine) = run_and_yours();
            writes_page(&office, &tidy, &e, &theirs);
            if at_once {
                let rt = tokio::runtime::Handle::current();
                let start = std::sync::Barrier::new(2);
                std::thread::scope(|s| {
                    let (office, rt, start, e, tidy, theirs, mine) = (&office, &rt, &start, &e, &tidy, &theirs, &mine);
                    s.spawn(move || {
                        let _rt = rt.enter();
                        start.wait();
                        ends(office, tidy, e);
                    });
                    s.spawn(move || {
                        start.wait();
                        office.save_company_page(mine, Some(theirs)).unwrap();
                    });
                });
            } else {
                office.save_company_page(&mine, Some(&theirs)).unwrap();
                ends(&office, &tidy, &e);
            }
            assert_eq!(office.company_page().unwrap().text, mine.replace(RUN_WROTE, ""), "your line, whichever went first, and not the run's");
            let card = card_of(&office, &tidy, 0);
            assert_eq!((card.message.as_str(), card.why.as_deref()), ("Use Ada's change to the company page?", Some("Adds \"- Kofi closes the café.\"")));
            drop(office);
            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[tokio::test]
    async fn an_undo_and_a_save_in_you_at_once_lose_nothing() {
        let dir = temp_path("undo-and-save");
        let (office, e, tidy, _, _) = finished_tidy(&dir, SELL).await;
        let tidied = propose_merge(&office, &e, &tidy);
        office.answer_card(&tidy.id, 0, USE).unwrap();
        let rev = office.skill_history(&e.id).unwrap().remove(0);
        let mine = tidied.replace("## What we sell\n\n", &format!("## What we sell\n\n{YOU_ADD}"));
        let start = std::sync::Barrier::new(2);
        let (undone, saved) = std::thread::scope(|s| {
            let (office, start, rev, mine, tidied) = (&office, &start, &rev, &mine, &tidied);
            let undo = s.spawn(move || {
                start.wait();
                office.revert_revision(&rev.id).is_ok()
            });
            let save = s.spawn(move || {
                start.wait();
                office.save_company_page(mine, Some(tidied)).map_err(|e| e.to_string())
            });
            (undo.join().unwrap(), save.join().unwrap())
        });
        let page = office.company_page().unwrap().text;
        match saved {
            Ok(_) => {
                assert!(page.contains(YOU_ADD), "your save is kept, whichever went first: {page}");
                if undone {
                    assert!(page.contains("- Garden tools (Ada, 5 Nov 2026)\n"), "and so is the undo: {page}");
                }
            }
            // The undo went first and changed the place you edited: you are told to redo it, and the undo stands.
            Err(e) => {
                assert!(e.contains("nothing was saved. Copy your edit, press Cancel, and make it again"), "{e}");
                assert!(undone && page == SELL, "{page}");
            }
        }
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn an_undo_that_read_the_page_half_written_goes_by_the_page_once_it_is_whole() {
        let dir = temp_path("undo-half-read");
        let (office, e, tidy, _, _) = finished_tidy(&dir, SELL).await;
        let tidied = propose_merge(&office, &e, &tidy);
        office.answer_card(&tidy.id, 0, USE).unwrap();
        let rev = office.skill_history(&e.id).unwrap().remove(0);
        let path = own_skills::company_page_path(&office.0.data_dir.join("employees"));
        let half = &tidied[..tidied.find("- Garden").unwrap() + 5];
        fs::write(&path, half).unwrap();
        assert!(office.revert_revision(&rev.id).is_err(), "the half-written page clashes with the undo");
        let hang = std::time::Duration::from_secs(60);
        let (told, editing) = std::sync::mpsc::channel();
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let wait = Mutex::new(wait);
        *lock(&office.0.edit_hook) = Some(Arc::new(move |point| {
            if point == super::super::skills::EditPoint::Editing {
                let _ = told.send(());
                lock(&wait).recv_timeout(hang).expect("the test lets the undo go on");
            }
        }));
        let undo = std::thread::scope(|s| {
            let undo = s.spawn(|| office.revert_revision(&rev.id));
            // The undo has read the half-written page and not yet taken the store: the write finishes now.
            editing.recv_timeout(hang).expect("an undo that read a half-written page goes on to read it again");
            fs::write(&path, &tidied).unwrap();
            go.send(()).unwrap();
            undo.join().unwrap()
        });
        assert!(undo.is_ok(), "{undo:?}");
        assert_eq!(office.company_page().unwrap().text, SELL);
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
        assert!(office.record_together_with(&db, &e.id, own_skills::COMPANY, None, &texts, &disk_full).is_err());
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
    async fn a_run_that_changes_a_shared_reference_has_it_put_back_and_put_to_you_on_a_card() {
        let dir = temp_path("reference-put-back");
        let (office, e, _, manual) = tidy_office(&dir).await;
        let folder = own_skills::references_dir(&office.0.data_dir.join("employees"));
        fs::create_dir_all(&folder).unwrap();
        let before = "# Forums\n\n- Replies are one line (Ada, 2 Nov 2026)\n- Reply within a day.\n";
        fs::write(folder.join("forums.md"), before).unwrap();
        starts(&office, &manual, &e);
        writes(&office, &manual, &folder.join("forums.md"), &before.replace("are one line (Ada, 2 Nov 2026)", "can be long."));
        assert!(ends(&office, &manual, &e).is_empty());
        assert_eq!(fs::read_to_string(folder.join("forums.md")).unwrap(), before, "put back until you decide");
        let card = card_of(&office, &manual, 0);
        assert_eq!(card.message, "Use Ada's change to the shared file forums.md?");
        assert_eq!(fs::read_to_string(card.file.unwrap()).unwrap(), "**Now**\n\n- Replies are one line (Ada, 2 Nov 2026)\n\n**With the change**\n\n- Replies can be long.\n", "only the lines that change");
        office.answer_card(&manual.id, 0, USE).unwrap();
        assert!(fs::read_to_string(folder.join("forums.md")).unwrap().contains("- Replies can be long"));

        starts(&office, &manual, &e);
        writes(&office, &manual, &folder.join("new.md"), "- A line nobody approved.\n");
        assert!(ends(&office, &manual, &e).is_empty());
        assert!(!folder.join("new.md").exists(), "a new reference is taken away until you decide");
        assert_eq!(card_of(&office, &manual, 0).message, "Add Ada's new shared file new.md?");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn office_signs_each_line_a_keeper_adds_or_rewrites_with_their_name_and_today() {
        let signers: HashSet<String> = ["ada", "bo", "zoë"].map(String::from).into();
        let base = "---\nkeeper: ada\n---\n# Forums\n\n- Replies are one line (Ada, 2 Nov 2026)\n";
        let text = "---\nkeeper: ada\n---\n# Forums\n\n- Replies are one line (Ada, 2 Nov 2026)\n\n## Café\n- Zoë answers (Bo, 9 Dec 2026)\n- Two lines are fine (Ada, 1 Jan 2020).\n";
        assert_eq!(
            signed(text, base, "Ada", "13 Dec 2026", &signers),
            "---\nkeeper: ada\n---\n# Forums\n\n- Replies are one line (Ada, 2 Nov 2026)\n\n## Café\n- Zoë answers (Ada, 13 Dec 2026)\n- Two lines are fine (Ada, 13 Dec 2026)\n",
            "a line already there, a heading and a blank line stay; a forged or old ending gives way to the office's"
        );
        let crlf = "# Forums\r\n\r\n- Old (Ada, 2 Nov 2026)\r\n- New";
        assert_eq!(signed(crlf, "# Forums\r\n\r\n- Old (Ada, 2 Nov 2026)\r\n", "Ada", "13 Dec 2026", &signers), "# Forums\r\n\r\n- Old (Ada, 2 Nov 2026)\r\n- New (Ada, 13 Dec 2026)", "line endings and a missing last newline stay");
        let long = format!("- {}é", "ü".repeat(9000));
        assert_eq!(signed(&format!("{long}\n"), "", "Zoë", "1 Jan 2027", &signers), format!("{long} (Zoë, 1 Jan 2027)\n"));
        assert_eq!(signed("- Pay the BAS (due, 28 Feb 2027)\n", "", "Ada", "13 Dec 2026", &signers), "- Pay the BAS (due, 28 Feb 2027) (Ada, 13 Dec 2026)\n", "a date the line gives is kept");
        assert_eq!(unsigned("- A rule (ada, 9 Dec 2026) (Bo, 9 December 2026).", &signers), "- A rule", "every ending goes");
        for line in ["- Ask (Bo)", "- Ask (later, maybe)", "- (Ada, 9 Dec 2026", "- Café (, 9 Dec 2026)", "- Price rises to $10 (from $8, 1 Jan 2027)", "- Pay the BAS (due, 28 Feb 2027)", "- Closed (the shop and the café, 25 Dec 2026)"] {
            assert_eq!(unsigned(line, &signers), line, "not an ending: {line}");
        }
    }

    /// A name on the end of a command or a row breaks it for whoever copies it.
    #[test]
    fn office_signs_no_line_of_code_and_no_row_of_a_table() {
        let signers: HashSet<String> = ["ada"].map(String::from).into();
        let by_ada = |text: &str| signed(text, "", "Ada", "13 Dec 2026", &signers);
        for set in [
            "```sh\n./café.sh --all \\\n  --quiet\n\n# then the till\n./till.sh\n```\n",
            "```\r\n./till.sh\r\n```\r\n",
            "~~~\n```\n./till.sh\n~~~\n",
            "````\n```sh\n./till.sh\n```\n./café.sh\n````\n",
            "```\n```sh\n./till.sh\n```\n",
            "```\n./never-closed.sh",
            "- ```\n  ./till.sh\n  ```\n",
            "    ./café.sh\n\n    ./till.sh\n",
            "| Café | Price |\n|:---|---:|\n| Zoë's | $4 |\n",
        ] {
            assert_eq!(by_ada(set), set);
        }
        assert_eq!(
            by_ada("# Till\nRun this:\n\n```sh\n./till.sh\n```\nThen look:\n\n| Day | Sum |\n|---|---|\n| Mon | $4 |\n\n- Close up\n    - Lights first\n\n  Then the door:\n\n      ./door.sh\n\n  Go home\n"),
            "# Till\nRun this: (Ada, 13 Dec 2026)\n\n```sh\n./till.sh\n```\nThen look: (Ada, 13 Dec 2026)\n\n| Day | Sum |\n|---|---|\n| Mon | $4 |\n\n- Close up (Ada, 13 Dec 2026)\n    - Lights first (Ada, 13 Dec 2026)\n\n  Then the door: (Ada, 13 Dec 2026)\n\n      ./door.sh\n\n  Go home (Ada, 13 Dec 2026)\n",
            "the words around them are signed, however far in they start"
        );
        for page in [
            "```md\n1. Count\n\n    ```sh\n    ./till.sh\n    ```\n```\nGo home\n",
            "```sh (Zoë, 2 Nov 2026)\n./till.sh\n``` (Zoë, 2 Nov 2026)\nGo home\n",
        ] {
            assert_eq!(by_ada(page), page.replace("Go home", "Go home (Ada, 13 Dec 2026)"), "the words after a block are signed");
        }
    }

    #[test]
    fn a_keepers_change_leaves_another_runs_direct_write_where_it_was() {
        let base = "---\nkeeper: ada\n---\n# Forums\n\n- One\n- Two\n";
        let kept = "---\nkeeper: ada\n---\n# Forums\n\n- One\n- Two\n- Ada's (Ada, 13 Dec 2026)\n";
        let disk = "---\nkeeper: ada\n---\n# Forums\n\n- One\n- Bo's\n";
        assert_eq!(merged(base, kept, disk), "---\nkeeper: ada\n---\n# Forums\n\n- One\n- Bo's\n- Ada's (Ada, 13 Dec 2026)\n", "Bo's line after the one it followed, the line Bo removed gone");
        assert_eq!(merged("---\n---\nA", "---\n---\nA\nB", "---\nC\n---\nA"), "---\nC\n---\nA\nB", "the second --- is not taken for the first");
        assert_eq!(merged(base, base, base), base);
        assert_eq!(merged("# Café\n\n- One\n", "# Café\n\n- One\n- Ada's\n", "# Café\n\n- Zoë's\n\n- One\n"), "# Café\n\n- Zoë's\n\n- One\n- Ada's\n", "a blank line added again counts");
    }

    #[test]
    fn a_keepers_changes_apply_in_turn_to_the_text_a_run_found() {
        let s = |t: &str| Some(t.to_string());
        let was = "# Forums\n\n- One\n";
        let changes = || [(s("# Forums\n\n- One\n- Bo's\n"), s("# Forums\n\n- One\n- Bo's\n- Zoë's (Ada, 13 Dec 2026)\n")), (s("# Forums\n\n- One\n- Bo's\n- Zoë's (Ada, 13 Dec 2026)\n"), s("# Forums\n\n- Bo's\n- Zoë's (Ada, 13 Dec 2026)\n"))];
        assert_eq!(applied(Some(&was.to_string()), changes()).as_deref(), Some("# Forums\n\n- Zoë's (Ada, 13 Dec 2026)\n"), "the keeper's lines come and go, Bo's line never comes");
        assert_eq!(applied(changes()[0].0.as_ref(), changes()), changes()[1].1, "a change made to the very text gives its after");
        assert_eq!(applied(Some(&was.replace('\n', "\r\n")), changes()).as_deref(), Some("# Forums\r\n\r\n- Zoë's (Ada, 13 Dec 2026)\r\n"), "line endings follow the text");
        assert_eq!(applied(None, changes()), changes()[1].1);
        assert_eq!(applied(Some(&was.to_string()), []).as_deref(), Some(was));
    }

    #[test]
    fn a_days_changes_sum_each_change_in_turn() {
        let changes = [("A\nB\n", "A\nB\nC\n"), ("A\nB\nC\nZ\n", "A\nC\nZ\nD\n"), ("A\nC\nZ\nD\n", "A\nZ\nD\nB\n")];
        let (added, removed) = summed_lines(changes.into_iter());
        assert_eq!((added, removed), (vec!["D".to_string()], vec![] as Vec<String>), "C came and went, B went and came back, and Z was not the keeper's");
    }

    /// The top line is rewritten to name the recorded keeper, in place, and goes when nobody keeps the reference.
    #[test]
    fn the_top_line_names_the_keeper_the_office_records() {
        let body = "# Forums\n- Replies are one line\n";
        assert_eq!(with_keeper(&format!("---\nKeeper: Ada\n---\n{body}"), Some("ada")), format!("---\nKeeper: Ada\n---\n{body}"), "already named");
        assert_eq!(with_keeper(&format!("---\ntitle: x\nkeeper: bo\nkeeper: kofi\n---\n{body}"), Some("ada")), format!("---\ntitle: x\nkeeper: ada\n---\n{body}"));
        assert_eq!(with_keeper(body, Some("ada")), format!("---\nkeeper: ada\n---\n{body}"));
        assert_eq!(with_keeper(&format!("---\nkeeper: bo\n---\n{body}"), None), body, "an empty block goes");
        assert_eq!(with_keeper(&format!("---\ntitle: x\nkeeper: bo\n---\n{body}"), None), format!("---\ntitle: x\n---\n{body}"));
        assert_eq!(with_keeper(body, None), body);
    }

    #[test]
    fn a_references_front_matter_is_not_a_line_a_tidy_must_account_for() {
        let folder = "/office/employees/references";
        let page = format!("# Page\n\n- Cards stay plain.\n- Before a post, read {folder}/posts.md.\n");
        let now = BTreeMap::from([("posts.md".to_string(), "- Posts go out Mondays, café first.\n".to_string())]);
        let kept = BTreeMap::from([("posts.md".to_string(), "---\nkeeper: zoë\n---\n- Posts go out Mondays, café first.\n".to_string())]);
        assert_eq!(proposal_losses(&page, &now, &page, &kept, &[], folder), Vec::<String>::new(), "naming a keeper adds no line");
        assert_eq!(proposal_losses(&page, &kept, &page, &now, &[], folder), Vec::<String>::new(), "nor does dropping one lose a line");
        assert_eq!(bare_lines("---\nkeeper: zoë\n---\n# Posts\n\n- Posts go out Mondays.\n"), ["Posts go out Mondays."]);
    }

    /// A company page tidy whose reference's keeper line is not its keeper by the office's record is refused, whatever
    /// the file says: one that adds, changes or drops it, one that gives a new reference one, and one that keeps a line
    /// written by hand. A name in another case means the one file on disk it matches. One that names the recorded
    /// keeper passes.
    #[tokio::test]
    async fn a_tidy_leaves_each_references_keeper_line_as_the_record_has_it() {
        let dir = temp_path("page-keeper");
        let (office, e, tidy, _) = tidy_office(&dir).await;
        let folder = own_skills::references_dir(&office.0.data_dir.join("employees"));
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("forums.md"), "---\nkeeper: ada\n---\n- Forum replies are one line, café rule (Ada, 2 Nov 2026)\n").unwrap();
        office.db().set_reference_keeper("forums.md", Some("ada")).unwrap();
        let page = format!("# Company page\n\n- Before a forum reply, read `{}/forums.md`.\n", folder.display());
        office.save_company_page(&page, None).unwrap();
        let propose = |name: &str, front: &str| {
            let text = format!("{front}- Forum replies are one line, café rule (Ada, 2 Nov 2026)\n");
            office.propose_company_page_tool(&tidy.id, &e, &json!({ "text": page, "references": { name: text } })).map_err(|err| err.message)
        };
        let ceo = "who keeps a reference changes only in a conversation with the person you work for.";
        let kept_by = |name: &str, slug: &str| format!("Leave the top line of {name} as `keeper: {slug}`: that is who keeps it by the office's record, and {ceo}");
        let nobody = |name: &str| format!("Leave out a keeper line in {name}: nobody keeps it by the office's record, and {ceo}");
        assert_eq!(propose("forums.md", "---\nkeeper: bo\n---\n").unwrap_err(), kept_by("forums.md", "ada"));
        assert_eq!(propose("forums.md", "").unwrap_err(), kept_by("forums.md", "ada"), "nor take it away");
        assert_eq!(propose("cafe.md", "---\nkeeper: ada\n---\n").unwrap_err(), nobody("cafe.md"), "nor give a new reference one");
        assert_eq!(propose("Forums.md", "---\nkeeper: bo\n---\n").unwrap_err(), kept_by("forums.md", "ada"), "Forums.md means forums.md");
        office.db().set_reference_keeper("forums.md", Some("bo")).unwrap();
        assert_eq!(propose("forums.md", "---\nKeeper: ada\n---\n").unwrap_err(), kept_by("forums.md", "bo"), "the line on disk is not the record");
        office.db().set_reference_keeper("forums.md", Some("ada")).unwrap();
        propose("forums.md", "---\nKeeper: Ada\n---\n").unwrap();
        assert!(lock(&office.0.active)[&tidy.id].cards[0].brief.is_empty());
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

    #[test]
    fn a_runs_own_lines_are_told_from_the_others_changed_beside_them() {
        let text = |t: &str| Some(t.to_string());
        let (was, now) = (text("# Forums\n\n- One.\n- Two.\n- Three.\n"), text("# Forums\n\n- One.\n- 2.\n- Three.\n- Four.\n- Five.\n"));
        let own = |lines: &'static [&'static str]| move |line: &str, _: bool| lines.contains(&line);
        assert_eq!(without(was.as_ref(), now.as_ref(), own(&["- Two.", "- 2.", "- Four.", "- Five."])), was);
        assert_eq!(without(was.as_ref(), now.as_ref(), own(&[])), now);
        assert_eq!(without(was.as_ref(), now.as_ref(), own(&["- Five."])), text("# Forums\n\n- One.\n- 2.\n- Three.\n- Four.\n"), "two runs' lines side by side");
        assert_eq!(without(was.as_ref(), now.as_ref(), own(&["- Two.", "- 2."])), text("# Forums\n\n- One.\n- Two.\n- Three.\n- Four.\n- Five.\n"));
        let spaced = text("# Forums\n\n- One.\n\n- 2.\n\n- Two.\n- Three.\n");
        assert_eq!(without(was.as_ref(), spaced.as_ref(), own(&["- 2."])), was, "the blank lines around its line go with it");
        assert_eq!(without(None, now.as_ref(), |_, _| true), None, "a file it made goes");
        assert_eq!(without(was.as_ref(), None, |_, _| true), was, "one it deleted comes back");
        assert_eq!(without(was.as_ref(), None, |_, _| false), None);
        let crlf = text("- One.\r\n- Two.\r\n- Three.\r\n");
        assert_eq!(without(text("- One.\r\n").as_ref(), crlf.as_ref(), own(&["- Three."])), text("- One.\r\n- Two.\r\n"));
        let (was, now) = (text("- One.\n- Two.\n- Three.\n"), text("- 1.\n- 2.\n- Three.\n"));
        assert_eq!(without(was.as_ref(), now.as_ref(), own(&["- Two.", "- 2."])), text("- 1.\n- Two.\n- Three.\n"), "each line where it stood");
        assert_eq!(without(was.as_ref(), text("- 1.\n- Three.\n").as_ref(), own(&["- Two."])), text("- 1.\n- Two.\n- Three.\n"));
        let added = text("- One.\n- One.\n- Two.\n- Three.\n");
        assert_eq!(without(was.as_ref(), added.as_ref(), |_, put_in| put_in), was);
        assert_eq!(without(was.as_ref(), added.as_ref(), |_, put_in| !put_in), added, "a line put in is told from one taken out");
        assert_eq!(without(text("- One.\n").as_ref(), text("").as_ref(), |_, _| false), text(""), "a text with no lines has no line end");
    }

    /// Of a change to a line, how sure it is that the ending run made it, then each run beside it.
    #[test]
    fn a_change_is_the_ending_runs_unless_another_shows_it_or_you_may_have_asked_for_it() {
        use Made::{Maybe, No, Yes};
        for (watching, mine, beside, want) in [
            (false, Yes, vec![], true),
            (false, Maybe, vec![], true),
            (false, No, vec![], false),
            (false, Maybe, vec![(false, Maybe)], true),
            (false, Maybe, vec![(false, Yes)], false),
            (false, Yes, vec![(false, Yes), (true, Maybe)], true),
            (false, Maybe, vec![(false, No), (true, Maybe)], false),
            (false, Maybe, vec![(true, No)], true),
            (false, Yes, vec![(true, Yes)], false),
            (true, Yes, vec![(true, Yes), (false, Yes)], true),
            (true, Maybe, vec![(true, Maybe), (false, Maybe)], true),
            (true, Maybe, vec![(false, Yes)], false),
            (true, No, vec![], false),
        ] {
            let said = |made: Made| ["no", "maybe", "yes"][made as usize];
            let case = format!("watching: {watching}, its own: {}, beside: {:?}", said(mine), beside.iter().map(|(w, m)| (*w, said(*m))).collect::<Vec<_>>());
            assert_eq!(is_own(watching, mine, beside.into_iter()), want, "{case}");
        }
    }

    #[test]
    fn a_change_applied_to_a_text_that_holds_it_already_adds_nothing() {
        let base = "# Forums\n\n- One.\n";
        let change = |after: &str| [(Some(base.to_string()), Some(after.to_string()))];
        for (text, after, want) in [
            ("# Forums\n\n- One.\n\n- Two.\n", "# Forums\n\n- One.\n\n- Two.\n", "# Forums\n\n- One.\n\n- Two.\n"),
            ("# Forums\n\n- One.\n- Two.\n- Three.\n", "# Forums\n\n- One.\n- Two.\n", "# Forums\n\n- One.\n- Two.\n- Three.\n"),
            ("# Forums\n\n- 1.\n- Three.\n", "# Forums\n\n- 1.\n", "# Forums\n\n- 1.\n- Three.\n"),
            ("# Forums\n\n", "# Forums\n\n", "# Forums\n\n"),
        ] {
            assert_eq!(applied(Some(&text.to_string()), change(after)).as_deref(), Some(want));
        }
    }

    #[test]
    fn a_change_applied_beside_another_to_the_next_line_doubles_no_line() {
        for (base, text, after, want) in [
            ("- Two\n- Fri\n", "- Two\n- Mon\n", "- 2\n- Mon\n", "- 2\n- Mon\n"),
            ("- Two\n- Fri\n", "- Two\n- Mon\n", "- 2\n- Fri\n", "- 2\n- Mon\n"),
            ("- Two\n- Fri\n", "- 2\n- Fri\n", "- Two\n- Mon\n", "- 2\n- Mon\n"),
            ("- Two\n- Fri\n", "- Fri\n", "- Two\n", ""),
            ("- 2\n- Mon\n", "- Two\n- Fri\n", "- Two\n- Fri\n", "- Two\n- Fri\n"),
        ] {
            assert_eq!(applied(Some(&text.to_string()), [(Some(base.to_string()), Some(after.to_string()))]).as_deref(), Some(want), "{base:?} to {after:?}, on {text:?}");
        }
    }

    #[test]
    fn a_whole_text_shows_only_the_lines_it_changes() {
        let base = "# Forums\n\n- One.\n- Two.\n\n- One.\n";
        let stretch = |wanted: &str| changed_stretch(base, wanted);
        let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
        assert_eq!(stretch(&base.replace("Two", "2")), pair("- Two.\n", "- 2.\n"));
        assert_eq!(stretch(&format!("{base}- Three.\n")), pair("- Two.\n\n- One.\n", "- Two.\n\n- One.\n- Three.\n"), "with enough above it to be one place");
        assert_eq!(stretch(&format!("- Zero.\n{base}")), pair("# Forums\n", "- Zero.\n# Forums\n"));
        assert_eq!(stretch(""), pair(base, ""));
        assert_eq!(changed_stretch("", "- One.\n"), pair("", "- One.\n"));
    }

    #[test]
    fn line_changes_quote_added_and_removed_lines() {
        let before = "# Company page\n\n## Who to ask\n\n- Releases: Sam.\n";
        assert_eq!(line_changes(Some(before), Some(&format!("{before}- Billing: Kim.\n- Copy: Lee.\n"))), ("- Billing: Kim.; - Copy: Lee.".into(), String::new()));
        assert_eq!(line_changes(Some(before), Some("# Company page\n\n## Who to ask\n")), (String::new(), "- Releases: Sam.".into()));
        assert_eq!(line_changes(Some(before), Some("# Company\n\n## Ask\n\n- Releases: Kim.\n")), ("- Releases: Kim.".into(), "- Releases: Sam.".into()));
        assert_eq!(line_changes(None, Some("# Page\n## Decisions\n")), (String::new(), String::new()), "headings are skipped");
    }

    #[test]
    fn a_line_reworded_in_a_reference_is_told_apart_from_one_added_removed_or_replaced() {
        let signers: HashSet<String> = ["ada", "bo"].map(String::from).into();
        let changes = |gone: &[&str], new: &[&str]| vec![claude::ReferenceHunk { headings: vec![], gone: gone.iter().map(|x| x.to_string()).collect(), new: new.iter().map(|x| x.to_string()).collect() }];
        let was = "- Say crème brûlée on the menu, never creme brulee (Ada, 3 Nov 2026)";
        let reworded = "- On the menu, say Crème Brûlée and never creme brulee (Bo, 12 Dec 2026)";
        assert!(only_rewordings(&changes(&[was], &[reworded]), &signers), "the same words in another order, case and signature");
        assert!(only_rewordings(&changes(&[was, "- Prices are in euros."], &["- All prices are in euros!", reworded]), &signers), "each pairs with its own rewording");
        assert!(!only_rewordings(&changes(&["- Prices are in euros."], &["- Never quote a price by phone."]), &signers), "replaced by a line that says something else");
        assert!(!only_rewordings(&changes(&[was], &[reworded, "- Orders ship from Zürich on Mondays."]), &signers), "a line added outright");
        assert!(!only_rewordings(&changes(&[was, "- Prices are in euros."], &[reworded]), &signers), "a line removed outright");
        assert!(!only_rewordings(&changes(&[was, was], &[reworded, "- Orders ship from Zürich on Mondays."]), &signers), "one new line rewords only one gone line");
        for (gone, new, why) in [
            ("- Prices are in euros.", "- Prices are in euros, and never quote a price by phone or give any discount without Pat's OK.", "a clause added"),
            ("- Merge a pull request once the checks pass.", "- Never merge a pull request once the checks pass.", "a negation added"),
            ("- Never quote a price by phone.", "- Always quote a price by phone.", "a negation taken out"),
            ("- Prices are in euros.", "- Prices aren't in euros.", "a negation with an apostrophe"),
            ("- Refunds are given within 30 days of purchase.", "- Refunds are given within 14 days of purchase.", "a number changed"),
            ("- Cancellations go to Pat, who writes the note and keeps the log.", "- Cancellations go to Zoë, who writes the note and keeps the log.", "a name changed"),
            ("- Releases: Sam.", "- Releases: Kim.", "a name in a short line"),
        ] {
            assert!(!only_rewordings(&changes(&[gone], &[new]), &signers), "{why} is a change: {new}");
        }
    }

    #[test]
    fn a_reference_diff_shows_each_change_in_order_under_the_headings_above_it() {
        let signers: HashSet<String> = ["ada", "bo"].map(String::from).into();
        let hunk = |headings: &[&str], gone: &[&str], new: &[&str]| {
            let own = |xs: &[&str]| xs.iter().map(|x| x.to_string()).collect::<Vec<_>>();
            claude::ReferenceHunk { headings: own(headings), gone: own(gone), new: own(new) }
        };
        let before = "---\nkeeper: ada\n---\n# Menu\n\n## Always say\n\n- Crème brûlée (Ada, 3 Nov 2026)\n\n## Never say\n\n- Creme brulee.\n";
        assert_eq!(reference_diff(before, "# Menu\n## Always say\n-   Crème brûlée (Ada, 3 Nov 2026)\n## Never say\n- Creme brulee.\n"), vec![], "front matter and spacing");
        let c = reference_diff(before, "# Menu\n## Always say\n- Crème brûlée (Bo, 9 Dec 2026)\n## Never say\n- Creme brulee.\n");
        assert_eq!(c, vec![hunk(&["# Menu", "## Always say"], &["- Crème brûlée (Ada, 3 Nov 2026)"], &["- Crème brûlée (Bo, 9 Dec 2026)"])], "a new signature is shown");
        assert!(only_rewordings(&c, &signers), "and can wait");
        for (was, is, material) in [
            ("- Price rises to $10 (from $8, 1 Jan 2027)", "- Price rises to $10 (from $8, 1 Mar 2027)", true),
            ("- Closed all day (Christmas, 25 Dec 2026)", "- Closed all day (New Year, 1 Jan 2027)", true),
            ("- Pay the BAS (due, 28 Oct 2026)", "- Pay the BAS (due, 28 Feb 2027)", true),
            ("- Pay the BAS (due, 28 Oct 2026) (Ada, 3 Nov 2026)", "- Pay the BAS (due, 28 Oct 2026) (Bo, 9 Dec 2026)", false),
        ] {
            let c = reference_diff(&format!("# Hours\n{was}\n"), &format!("# Hours\n{is}\n"));
            assert_eq!(c, vec![hunk(&["# Hours"], &[was], &[is])], "a date in a line is never dropped");
            assert_eq!(only_rewordings(&c, &signers), !material, "{is}");
        }
        let c = reference_diff(before, "# Menu\n\n## Always say\n\n- Crème brûlée (Ada, 3 Nov 2026)\n- Creme brulee.\n\n## Never say\n");
        assert_eq!(c, vec![hunk(&["# Menu", "## Always say"], &[], &["- Creme brulee."]), hunk(&["# Menu", "## Never say"], &["- Creme brulee."], &[])], "a line moved keeps the headings in place");
        assert!(!only_rewordings(&c, &signers), "a move is material");
        let moved = |line: &str| reference_diff(before, &format!("# Menu\n\n## Always say\n\n- Crème brûlée (Ada, 3 Nov 2026)\n{line}\n\n## Never say\n"));
        assert!(!only_rewordings(&moved("* Creme brulee."), &signers), "so is one whose list mark changed on the way");
        assert!(!only_rewordings(&moved("- Brulee creme."), &signers), "and one reworded on the way");
        let lines = |n: usize, tag: &str| (0..n).map(|i| format!("- Line {i} {tag}\n")).collect::<String>();
        let huge = reference_diff(&lines(2_100, "was"), &lines(2_100, "is"));
        assert_eq!((huge.len(), huge[0].gone.len(), huge[0].new.len()), (1, 2_100, 2_100), "past the limit the whole stretch shows as changed");
        let c = reference_diff(before, "# Menu\n\n### Always say\n\n- Crème brûlée (Ada, 3 Nov 2026)\n\n## Never say\n\n- Creme brulee.\n");
        assert_eq!(c, vec![hunk(&["# Menu"], &["## Always say"], &["### Always say"])], "a heading changed is shown as that line");
        assert!(only_rewordings(&c, &signers), "a change to headings alone can wait");
        assert_eq!(heading_level("#1 rule: be kind"), None);
        assert_eq!(heading_level("##"), Some(2));
    }
}
