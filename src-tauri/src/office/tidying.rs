//! Tidy runs: queueing one by hand or on the auto-tidy tick, what it works from, and the bigger changes it proposes for
//! your OK.

use super::*;

/// The flag on a tidy that proposes changes: the Inbox shows it as the approval it waits on.
const PROPOSES: &str = "Proposes bigger changes that need your OK.";

/// The flag on a reply that revised a tidy's proposed changes.
const REVISED: &str = "Revised the changes it proposes. They wait for your OK.";

/// How many of your messages to an employee `supersede_rule` looks for your newer word in, newest first.
const TOLD_LIMIT: usize = 500;

/// The copy of the company page a tidy keeps in its run's folder, for the next tidy to see what changed.
const PAGE_COPY: &str = "company-page.md";

/// Why a tidy that carries out the office upgrade an employee is due (`crate::upgrade`) was queued. It also marks the
/// tidy as an upgrade tidy, so the auto-tidy tick queues one at a time across the office.
const UPGRADE: &str = "OmegaStar was updated, so this tidy brings your skills up to date with it once.";

/// How far back a tidy reads the rules runs wrote with nobody watching, at most: two of its weekly paces.
const UNATTENDED_DAYS: i64 = 14;

/// Since when a tidy of `employee_id` reads the rules their runs wrote with nobody watching: when their newest tidy
/// other than `except` that succeeded and was not an approved one was queued (an approved tidy only makes its plan's
/// changes), or a week before `at` when there is none, and never more than `UNATTENDED_DAYS` before `at`.
fn unattended_since(db: &Store, employee_id: &str, except: Option<&str>, at: Ts) -> Result<Ts> {
    let last = db.tidy_runs(employee_id)?.into_iter().find(|r| {
        Some(r.id.as_str()) != except && r.state == RunState::Succeeded && !matches!(r.kind, RunKind::Tidy { reason: TidyReason::Approved, .. })
    });
    Ok(last.map(|r| r.created_at).unwrap_or(at - chrono::Duration::days(7)).max(at - chrono::Duration::days(UNATTENDED_DAYS)))
}

/// The rules among `rules` a tidy may remove, each only in the file it was written to: a line with no provenance
/// (`tidy::provenance`) whose words no skill file of `employee_id` held at any time before the run that wrote it, as
/// far back as OmegaStar keeps revisions, and as the safety net matches a taught line: word for word, moved, split,
/// folded into another line, or reworded keeping most of its words (`tidy::said_before`). Every other listed line
/// keeps the safety net. The history is read once, and only when a listed line has no provenance: give it a `db`
/// of its own (`Store::reader`), since the read is long.
fn removable(db: &Store, employee_id: &str, skills_dir: &Path, rules: &[schedules::UnattendedRule]) -> Result<Vec<tidy::Written>> {
    let fresh: Vec<&schedules::UnattendedRule> = rules.iter().filter(|r| !tidy::provenance(&r.written.line)).collect();
    if fresh.is_empty() {
        return Ok(vec![]);
    }
    let mut past = Past::default();
    db.each_revision(employee_id, |r| past.add(r))?;
    past.add_now(&own_skills::snapshot(skills_dir));
    // Each line's words once, however many texts held it, leaving out lines too short for the safety net.
    let lines: Vec<(Since, std::collections::BTreeSet<String>)> = past.lines.iter().map(|(line, since)| (*since, tidy::tokens(line))).filter(|(_, w)| w.len() >= 3).collect();
    let out = fresh.into_iter().filter(|rule| {
        // A run with no revision kept is looked up in everything.
        let start = past.started.get(&rule.run_id).map_or((Ts::MAX_UTC, false), |at| (*at, false));
        !tidy::said_before(&rule.written.line, lines.iter().filter(|(since, _)| *since <= start).map(|(_, w)| w).collect())
    });
    Ok(out.map(|r| r.written.clone()).collect())
}

/// When a line was first in a skill file, as far as the kept history shows: at `.0`, or just after it when `.1`.
/// `(Ts::MIN_UTC, false)` is from before the history begins. A line was there before a run that first wrote at
/// `start` when its `Since` is at most `(start, false)`.
type Since = (Ts, bool);

/// Every line any skill file of an employee held, as far back as OmegaStar keeps revisions and as the files are now,
/// each once with when it was there first: the one index `removable` looks each listed rule up in.
#[derive(Default)]
struct Past {
    lines: HashMap<String, Since>,
    /// When each (skill, file) was last revised, among the revisions added so far.
    revised: HashMap<(String, String), Ts>,
    /// When each run first revised a skill file.
    started: HashMap<String, Ts>,
}

impl Past {
    /// Adds `r`, the oldest revision not added yet. Its text before was there since the file's previous revision, or
    /// from before the history when it has none; its text after from `r.at` on.
    fn add(&mut self, r: SkillRevision) {
        let key = (r.change.skill, r.change.file);
        let since = self.revised.get(&key).map_or((Ts::MIN_UTC, false), |at| (*at, true));
        self.note(r.before.as_deref(), since);
        self.note(r.after.as_deref(), (r.at, true));
        self.revised.insert(key, r.at);
        if let Some(run) = r.run_id {
            self.started.entry(run).or_insert(r.at);
        }
    }

    /// Adds the files as they are now, once every revision is in: each is as it was since its last revision, or from
    /// before the history when none was kept.
    fn add_now(&mut self, now: &own_skills::Snapshot) {
        for (key, text) in now {
            let since = self.revised.get(key).map_or((Ts::MIN_UTC, false), |at| (*at, true));
            self.note(Some(text), since);
        }
    }

    /// Notes that every line of `text` was there at `since`, keeping each line's earliest.
    fn note(&mut self, text: Option<&str>, since: Since) {
        for line in text.unwrap_or_default().lines() {
            match self.lines.get_mut(line) {
                Some(first) => *first = (*first).min(since),
                None => {
                    self.lines.insert(line.to_string(), since);
                }
            }
        }
    }
}

impl Office {
    /// What a Tidy run works from; none for any other run.
    pub(super) fn tidy_brief(&self, run: &Run, e: &Employee) -> Result<Option<claude::TidyBrief>> {
        if !matches!(run.kind, RunKind::Tidy { .. }) {
            return Ok(None);
        }
        // An overdue check is work of its own, not something for the tidy to do.
        let findings = self.skill_health(&e.id)?.findings.into_iter().filter(|f| f.kind != HealthKind::OverdueCheck).collect();
        let approved = matches!(run.kind, RunKind::Tidy { reason: TidyReason::Approved, .. });
        let db = self.db();
        let last = db.tidy_runs(&e.id)?.into_iter().find(|r| r.id != run.id && r.state == RunState::Succeeded);
        // What you taught that no finished tidy was handed yet, oldest first, with older words an older build's tidies
        // may have skipped: what does not fit waits for the next. An approved tidy is handed none.
        let (said, told, handed) = if approved {
            (vec![], 0, Handed::default())
        } else {
            db.pin_teaching_cursor(&e.id)?;
            tidy::batch(db.unreviewed(&e.id)?, db.recovering(&e.id, now())?)
        };
        // What runs wrote with nobody watching: an approved tidy only makes its plan's changes.
        let since = if approved { None } else { Some(unattended_since(&db, &e.id, Some(&run.id), run.created_at)?) };
        let zone = db.settings()?.unwrap_or_default().zone();
        drop(db);
        let taught = self.to_hand(run, &e.id, said)?;
        // Read through a connection of its own, so nothing else in the office waits on the skill history.
        let (rules, may_go) = match since {
            None => (vec![], vec![]),
            Some(since) => {
                let reader = Store::reader(&self.0.data_dir.join(crate::store::DB_FILE))?;
                let rules = schedules::unattended_rule_lines(&reader, &e.id, since, &zone)?;
                let may_go = removable(&reader, &e.id, &self.skills_dir(&e.id), &rules)?;
                (rules, may_go)
            }
        };
        if let Some(a) = lock(&self.0.active).get_mut(&run.id) {
            a.handed = handed;
            a.unattended = may_go;
        }
        let unattended = rules.into_iter().map(|r| r.listed).collect();
        let due = if approved { vec![] } else { self.db().upgrades()?.of(&e.id) };
        let restructure = due.iter().any(|(v, _)| *v == 1);
        let upgrade = if due.iter().any(|(v, _)| *v == 2) { Some(self.routines_for_a_condition(e)?) } else { None };
        // The page's findings the last tidy already saw were put to you then, so a change you turned down is not
        // proposed again until the page has something new.
        let seen = match last.map(|r| r.kind) {
            Some(RunKind::Tidy { signature, .. }) => signature,
            _ => vec![],
        };
        let page = match self.page_to_tidy(e)? {
            Some(found) if !approved && (!due.is_empty() || tidy::signature(&found).iter().any(|k| !seen.contains(k))) => Some(found),
            _ => None,
        };
        let page_changes = if approved { None } else { self.page_changes(run, &e.id)? };
        Ok(Some(claude::TidyBrief { findings, taught, told, restructure, upgrade, page, page_changes, unattended }))
    }

    /// `said` as tidy `run` is handed it. A message longer than its brief shows is written whole to a file in the
    /// employee's home, where the tidy reads it without asking, and the brief names the file.
    fn to_hand(&self, run: &Run, employee_id: &str, said: Vec<Teaching>) -> Result<Vec<claude::Told>> {
        let dir = claude::attachments_dir(&self.employee_dir(employee_id), &run.id);
        said.into_iter()
            .map(|s| {
                let whole = if claude::one_line(&s.text).chars().count() > tidy::TAUGHT_CHARS {
                    let name: String = s.id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect();
                    let path = dir.join(format!("told-{name}.md"));
                    fs::create_dir_all(&dir)?;
                    fs::write(&path, &s.text)?;
                    Some(path)
                } else {
                    None
                };
                Ok(claude::Told { at: s.at, text: s.text, whole })
            })
            .collect()
    }

    /// Keeps the company page as `run` sees it in the run's folder for the next tidy, and says how it changed since the
    /// newest succeeded tidy that kept one. `None` when none did, as on the first tidy after copies began: that tidy
    /// checks the whole page.
    fn page_changes(&self, run: &Run, employee_id: &str) -> Result<Option<claude::PageChanges>> {
        let now = self.company_page()?.text;
        let dir = self.run_dir(&run.id);
        fs::create_dir_all(&dir)?;
        fs::write(dir.join(PAGE_COPY), &now)?;
        let tidies = self.db().tidy_runs(employee_id)?;
        let before = tidies.iter().filter(|r| r.id != run.id && r.state == RunState::Succeeded).find_map(|r| fs::read_to_string(self.run_dir(&r.id).join(PAGE_COPY)).ok());
        Ok(before.map(|before| {
            let (new, gone) = super::guarded::changed_lines(&before, &now);
            claude::PageChanges { gone: gone.into_iter().map(String::from).collect(), new: new.into_iter().map(String::from).collect() }
        }))
    }

    /// The routines of `e` that could run on a condition (`upgrade::conditional_command`): their own, enabled, with no
    /// condition yet, and only when they are autonomous, since a condition runs for nobody else. Not one their manager
    /// set: only that manager changes it, and it never takes a condition.
    fn routines_for_a_condition(&self, e: &Employee) -> Result<Vec<Schedule>> {
        if e.clearance != Clearance::Autonomous {
            return Ok(vec![]);
        }
        let mine = self.db().schedules(&e.id)?;
        Ok(mine.into_iter().filter(|s| s.employee_id == e.id && s.enabled && !s.review && !s.set_by_manager && s.condition.is_none() && crate::upgrade::conditional_command(&s.instruction).is_some()).collect())
    }

    /// Whether an upgrade tidy is queued or running anywhere in the office: the tick then queues no other, so upgrade
    /// tidies go one at a time.
    fn upgrading(&self, employees: &[Employee]) -> Result<bool> {
        let db = self.db();
        for e in employees {
            let upgrade = |r: &Run| matches!(r.kind, RunKind::Tidy { reason, .. } if reason != TidyReason::Approved) && r.prompt.ends_with(UPGRADE);
            if db.tidy_runs(&e.id)?.iter().any(|r| upgrade(r) && !r.state.is_finished()) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether `e` looks after the company page: the longest-serving employee who reports to you, or the
    /// longest-serving one when nobody does.
    fn is_steward(&self, e: &Employee) -> Result<bool> {
        let everyone = self.db().employees()?;
        let steward = everyone.iter().find(|x| x.manager_id.is_none()).or(everyone.first());
        Ok(steward.is_some_and(|s| s.id == e.id))
    }

    /// What the health check finds on the company page, when `e` looks after it and no page change of theirs is
    /// already waiting on a card.
    fn page_to_tidy(&self, e: &Employee) -> Result<Option<Vec<HealthFinding>>> {
        if !self.is_steward(e)? || !self.db().open_topic_runs(&format!("company-page:{}", e.slug))?.is_empty() {
            return Ok(None);
        }
        Ok(Some(self.company_page()?.findings))
    }

    /// What a tidy of `e` looks at: their skill health, and the company page's when they look after it. A page
    /// change already on a card leaves the page's findings out until you answer it, unless `even_if_waiting`.
    fn tidy_findings(&self, e: &Employee, even_if_waiting: bool) -> Result<Vec<HealthFinding>> {
        let mut findings = self.skill_health(&e.id)?.findings;
        if even_if_waiting && self.is_steward(e)? {
            findings.extend(self.company_page()?.findings);
        } else if let Some(page) = self.page_to_tidy(e)? {
            findings.extend(page);
        }
        Ok(findings)
    }

    /// A succeeded tidy goes to your Inbox only when it proposes changes that need your OK. Everything else it
    /// did is in the Archive, and every change can be reverted. It also did the office upgrade the employee was due
    /// when it started, unless it was an approved one, which only makes the changes you approved. What you said up to
    /// `handed` was in front of it, so the next tidy starts after that.
    pub(super) fn review_tidy(&self, run: &mut Run, handed: Handed) {
        if !matches!(run.kind, RunKind::Tidy { reason: TidyReason::Approved, .. }) {
            if let Err(e) = self.db().upgraded(&run.employee_id, run.started_at.unwrap_or(run.created_at)) {
                log!("recording that {}'s tidy did their upgrade failed: {e}", run.employee_id);
            }
        }
        if handed != Handed::default() {
            if let Err(e) = self.db().reviewed(&run.employee_id, &handed) {
                log!("recording what {}'s tidy checked failed: {e}", run.employee_id);
            }
        }
        if run.proposed.is_some() {
            let name = self.db().employee(&run.employee_id).ok().flatten().map(|e| e.name).unwrap_or_default();
            run.needs_you.push(PROPOSES.into());
            self.sink().notify(&format!("{name} proposes tidy changes"), "Approve them from your Inbox.");
        }
    }

    /// Queues a tidy for the employee, unless one is already waiting or running.
    fn enqueue_tidy(&self, employee_id: &str, reason: TidyReason, why: &str, plan: Option<String>) -> Result<Run> {
        let e = {
            let db = self.db();
            let e = db.employee(employee_id)?.ok_or_else(|| AppError::not_found("employee not found"))?;
            if db.active_runs_of(employee_id)?.iter().any(|r| matches!(r.kind, RunKind::Tidy { .. })) {
                return Err(AppError::conflict(format!("{} is already tidying", e.name)));
            }
            e
        };
        // Page findings count as seen even while a page change waits, so a page you turned down starts no new tidy.
        let signature = tidy::signature(&self.tidy_findings(&e, true)?);
        let prompt = match reason {
            TidyReason::Approved => "Make the changes you proposed and I approved.".to_string(),
            _ => format!("Tidy your skills and notes: {}.", why.trim_end_matches('.')),
        };
        let run = Run::new(employee_id, RunKind::Tidy { reason, signature, plan }, prompt, now());
        let session = run.id.clone();
        self.enqueue(run, session)
    }

    /// You asked for a tidy.
    pub fn tidy(&self, employee_id: &str) -> Result<Run> {
        let why = if self.db().upgrades()?.of(employee_id).is_empty() { "you asked for one" } else { UPGRADE };
        self.enqueue_tidy(employee_id, TidyReason::Manual, why, None)
    }

    /// You approved the bigger changes a tidy proposed: a second run makes exactly those. Asking about them first
    /// decides nothing. A proposal you archived waits until you reopen it, so one an older build approved (it left
    /// them archived, with no mark of their own) is never approved twice.
    pub fn approve_tidy(&self, run_id: &str) -> Result<Run> {
        let (run, plan) = {
            let db = self.db();
            let run = db.run(run_id)?.ok_or_else(|| AppError::not_found("run not found"))?.run;
            if !matches!(run.kind, RunKind::Tidy { .. }) {
                return Err(AppError::invalid("that run was not a tidy"));
            }
            if !run.state.is_finished() {
                return Err(AppError::conflict("wait for the tidy to finish"));
            }
            let plan = run.proposed.clone().filter(|p| !p.trim().is_empty()).ok_or_else(|| AppError::invalid("that tidy proposed nothing"))?;
            if run.approved_at.is_some() {
                return Err(AppError::conflict("you already approved that tidy"));
            }
            if run.archived_at.is_some() {
                return Err(AppError::conflict("that tidy is archived, so reopen it to approve it"));
            }
            let t = Self::thread_in(&db, run_id)?;
            if t.replies.iter().any(|r| !r.state.is_finished()) {
                return Err(AppError::conflict("wait for their answer: the plan may change"));
            }
            if threads::open_card(&t).is_some() {
                return Err(AppError::conflict("Answer the card first, or dismiss it."));
            }
            (run, plan)
        };
        // Queue the follow-up first: if that fails, the proposal stays in the Inbox to try again.
        let approved = self.enqueue_tidy(&run.employee_id, TidyReason::Approved, "", Some(plan))?;
        let answered = {
            let db = self.db();
            let mut answered = db.run(run_id)?.map(|r| r.run).unwrap_or(run);
            answered.approved_at = Some(now());
            answered.archived_at = Some(now());
            db.save_run(&answered)?;
            answered
        };
        self.sink().run_updated(&answered);
        Ok(approved)
    }

    /// The employee's tidy runs, newest first, for the Skills tab.
    pub fn tidy_runs(&self, employee_id: &str) -> Result<Vec<Run>> {
        self.db().tidy_runs(employee_id)
    }

    /// One pass over the employees who tidy on their own: queue a tidy for each that is due. Real work
    /// comes first: nobody is tidied while busy, or while the plan's windows are nearly full. Someone due the office
    /// upgrade gets it from the next tidy they would have, and skips the wait for it, but only one at a time across the
    /// office (`upgrading`).
    pub fn tidy_tick(&self, at: Ts) -> Result<usize> {
        if self.db().settings()?.map(|s| s.paused).unwrap_or(false) || !tidy::room_for_a_tidy(&lock(&self.0.usage)) {
            return Ok(0);
        }
        let mut queued = 0;
        let employees = self.db().employees()?;
        let upgrades = self.db().upgrades()?;
        // Ids of people no longer on staff stay in the upgrade but never count.
        let mut upgrading = employees.iter().any(|e| !upgrades.of(&e.id).is_empty()) && self.upgrading(&employees)?;
        let tz = self.db().settings()?.unwrap_or_default().zone();
        for e in employees.into_iter().filter(|e| e.auto_tidy) {
            let (busy, last, taught, backlog) = {
                let db = self.db();
                let runs = db.tidy_runs(&e.id)?;
                let taught = db.unreviewed(&e.id)?;
                // What the last tidy you did not approve had no room for, once it finished: one that failed is not retried at once.
                let backlog = match runs.iter().find(|r| !matches!(r.kind, RunKind::Tidy { reason: TidyReason::Approved, .. })) {
                    Some(r) if r.state == RunState::Succeeded => taught.iter().filter(|s| s.at < r.started_at.unwrap_or(r.created_at)).count(),
                    _ => 0,
                };
                (!db.active_runs_of(&e.id)?.is_empty(), runs.into_iter().next(), taught.len(), backlog)
            };
            let due = upgrades.of(&e.id);
            // Someone due the upgrade waits their turn rather than tidy without it.
            if busy || (!due.is_empty() && upgrading) {
                continue;
            }
            // Their first tidy since the newest version came due skips the wait. One that failed leaves the next to
            // the usual pace, and to a week after it at the latest, so the upgrade is never left undone.
            let newest = due.iter().map(|(_, since)| *since).max();
            let skip = newest.is_some_and(|since| last.as_ref().is_none_or(|r| r.created_at < since || tidy::rested(r.created_at, at)));
            let why = if skip {
                Some(UPGRADE.to_string())
            } else {
                // Read only when the tidy's weekly pace lets one start: what runs wrote with nobody watching since the last one.
                let paced = last.as_ref().is_none_or(|r| tidy::rested(r.created_at, at));
                let unattended = if paced {
                    let db = self.db();
                    schedules::unattended_rule_lines(&db, &e.id, unattended_since(&db, &e.id, None, at)?, &tz)?.len()
                } else {
                    0
                };
                let findings = self.tidy_findings(&e, false)?;
                let sizes = tidy::sizes(&self.employee_dir(&e.id), &e.slug, &findings);
                // A tidy that failed saw nothing through, so its findings still count as new.
                let seen: Vec<String> = match &last {
                    Some(Run { kind: RunKind::Tidy { signature, .. }, state: RunState::Succeeded, .. }) => signature.clone(),
                    _ => vec![],
                };
                let situation =
                    tidy::Situation { now: at, findings: &findings, last: last.as_ref().map(|r| (r.created_at, seen.as_slice())), taught, backlog, unattended, slug: &e.slug, sizes: &sizes };
                tidy::due(&situation).map(|why| if due.is_empty() { why } else { UPGRADE.to_string() })
            };
            if let Some(why) = why {
                match self.enqueue_tidy(&e.id, TidyReason::Auto, &why, None) {
                    Ok(_) => {
                        queued += 1;
                        upgrading |= !due.is_empty();
                    }
                    Err(err) => log!("queueing a tidy for {} failed: {err}", e.name),
                }
            }
        }
        Ok(queued)
    }

    /// The bigger changes a tidy proposes, recorded on its run for you to approve. From a reply in the thread of a
    /// tidy whose changes still wait, the plan given replaces the one you see, at once.
    pub fn propose_changes_tool(&self, caller_run: &str, plan: &str) -> Result<Value> {
        let plan = plan.trim();
        if plan.is_empty() {
            return Err(AppError::invalid("plan is empty"));
        }
        let caller = self.run(caller_run)?;
        if let RunKind::Reply { to_run_id, .. } = &caller.kind {
            return self.revise_proposal(caller_run, to_run_id, plan);
        }
        if !matches!(caller.kind, RunKind::Tidy { reason, .. } if reason != TidyReason::Approved) {
            return Err(AppError::invalid("propose_changes is only for a tidy run that has not been approved yet, or a reply about its proposal"));
        }
        let mut active = lock(&self.0.active);
        let a = active.get_mut(caller_run).ok_or_else(|| AppError::invalid("this run has ended"))?;
        match &mut a.proposed {
            Some(p) => {
                p.push_str("\n\n");
                p.push_str(plan);
            }
            None => a.proposed = Some(plan.to_string()),
        }
        Ok(json!({ "recorded": true, "note": "They see it in their Inbox with an Approve button. Do not make these changes in this run." }))
    }

    /// Lets a tidy replace the taught `rule` with your newer word `by` (`tidy::supersede`), judged against its skills as
    /// it found them, what you told the employee and the company page. An accepted rule is left out of the safety net,
    /// so it is not put back. Only for a tidy you have not approved: an approved one prunes what its plan names.
    pub fn supersede_rule_tool(&self, caller_run: &str, rule: &str, by: &str) -> Result<Value> {
        let caller = self.run(caller_run)?;
        if !matches!(caller.kind, RunKind::Tidy { reason, .. } if reason != TidyReason::Approved) {
            return Err(AppError::invalid("supersede_rule is only for a tidy run that has not been approved yet"));
        }
        let (told, ceo) = {
            let db = self.db();
            (db.taught_since(&caller.employee_id, None, Some(TOLD_LIMIT))?, ceo_of(&db)?)
        };
        let skills_dir = self.skills_dir(&caller.employee_id);
        let before = own_skills::load_snapshot(&self.run_dir(caller_run).join(BEFORE_SNAPSHOT)).unwrap_or_else(|| own_skills::snapshot(&skills_dir));
        let page = self.company_page()?.text;
        let lines = tidy::supersede(rule, by, &before, &told, &page)
            .map_err(|why| AppError::invalid(format!("{why} Keep the rule as it is, or put both lines to {ceo} on your card and ask which stands.")))?;
        let mut active = lock(&self.0.active);
        let a = active.get_mut(caller_run).ok_or_else(|| AppError::invalid("this run has ended"))?;
        for l in &lines {
            if !a.superseded.contains(l) {
                a.superseded.push(l.clone());
            }
        }
        Ok(json!({ "recorded": true, "replaced": lines, "note": format!("Rewrite or remove the older line now. OmegaStar will not put it back, and {ceo} can undo the change.") }))
    }

    /// A reply about a tidy's waiting proposal revises it: `plan` replaces the plan on the tidy, and a thread you sent
    /// away with "Send & done" comes back at once with the new plan to approve. The reply is flagged, so it says why.
    fn revise_proposal(&self, reply_id: &str, root_id: &str, plan: &str) -> Result<Value> {
        let root = {
            let db = self.db();
            let mut root = db.run(root_id)?.ok_or_else(|| AppError::not_found("the tidy this reply is about is gone"))?.run;
            if !matches!(root.kind, RunKind::Tidy { .. }) || root.proposed.is_none() {
                return Err(AppError::invalid("propose_changes in a reply is only for a thread about a tidy's proposed changes"));
            }
            if root.waiting_plan().is_none() {
                return Err(AppError::conflict("Those changes are already approved, so there is no plan left to change. Say what you would do differently in your reply."));
            }
            root.proposed = Some(plan.to_string());
            root.archived_at = None;
            db.save_run(&root)?;
            root
        };
        self.sink().run_updated(&root);
        if let Some(a) = lock(&self.0.active).get_mut(reply_id) {
            if !a.needs_you.iter().any(|m| m == REVISED) {
                a.needs_you.push(REVISED.into());
            }
        }
        Ok(json!({ "replaced": true, "note": "This plan replaces the one they saw, and still waits for their approval. Do not make these changes in this run." }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{self, open_office, temp_path};

    #[tokio::test]
    async fn a_question_about_a_tidys_proposal_leaves_it_to_approve() {
        let dir = temp_path("tidy-ok");
        let e = fixtures::employee();
        let proposal = |archived: bool| {
            let mut r = Run::new(&e.id, RunKind::Tidy { reason: TidyReason::Auto, signature: vec![], plan: None }, "Tidy your skills.".into(), now());
            r.state = RunState::Succeeded;
            r.ended_at = Some(now());
            r.proposed = Some("Split the long pricing skill in two.".into());
            r.needs_you = vec![PROPOSES.into()];
            // An older build marked its approval only by replying and archiving.
            if archived {
                r.replied_at = Some(now());
                r.archived_at = Some(now());
            }
            r
        };
        let (open, old) = (proposal(false), proposal(true));
        {
            fs::create_dir_all(&dir).unwrap();
            let db = Store::open(&dir.join("office.db")).unwrap();
            db.save_employee(&e).unwrap();
            db.set_held_until(Some(now() + chrono::Duration::hours(1))).unwrap();
            assert!(db.insert_run(&open, &open.id).unwrap());
            assert!(db.insert_run(&old, &old.id).unwrap());
        }
        let office = open_office(&dir).await;
        let reply = office.reply_to_run(&open.id, "Why split it?", false, vec![]).unwrap();
        start(&office, &reply);
        finish(&office, &reply.id);
        let approved = office.approve_tidy(&open.id).unwrap();
        assert!(matches!(&approved.kind, RunKind::Tidy { reason: TidyReason::Approved, plan, .. } if *plan == open.proposed), "{:?}", approved.kind);
        let s = office.run(&open.id).unwrap();
        assert!(s.replied_at.is_some() && s.approved_at.is_some() && s.archived_at.is_some(), "approved after a question, and filed");
        assert_eq!(office.approve_tidy(&open.id).unwrap_err().message, "you already approved that tidy");
        assert_eq!(office.approve_tidy(&old.id).unwrap_err().message, "that tidy is archived, so reopen it to approve it");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    /// A finished tidy of `e` whose proposal waits for approval.
    fn waiting(e: &Employee) -> Run {
        let mut r = Run::new(&e.id, RunKind::Tidy { reason: TidyReason::Auto, signature: vec![], plan: None }, "Tidy your skills.".into(), now());
        r.state = RunState::Succeeded;
        r.ended_at = Some(now());
        r.proposed = Some("Split the long pricing skill in two.".into());
        r.needs_you = vec![PROPOSES.into()];
        r
    }

    /// An office with `e` and `runs`, its queue held so a reply waits until a test works it by hand.
    async fn held(dir: &Path, e: &Employee, runs: &[&Run]) -> Office {
        fs::create_dir_all(dir).unwrap();
        {
            let db = Store::open(&dir.join("office.db")).unwrap();
            db.save_employee(e).unwrap();
            db.set_held_until(Some(now() + chrono::Duration::hours(1))).unwrap();
            for r in runs {
                assert!(db.insert_run(r, &r.id).unwrap());
            }
        }
        open_office(dir).await
    }

    /// Starts working the reply.
    fn start(office: &Office, reply: &Run) {
        lock(&office.0.active).insert(reply.id.clone(), Active { token: "t".into(), employee_id: reply.employee_id.clone(), ..Default::default() });
    }

    /// Ends the reply as a run does: what it flagged goes on it, and a flagged reply brings its thread back.
    fn finish(office: &Office, reply_id: &str) {
        let a = lock(&office.0.active).remove(reply_id).unwrap();
        let mut r = office.run(reply_id).unwrap();
        r.state = RunState::Succeeded;
        r.ended_at = Some(now());
        r.needs_you.extend(a.needs_you);
        office.db().save_run(&r).unwrap();
        office.surface_thread(&r).unwrap();
    }

    /// An office from the current release, with `employees`: the restructure marked two days ago and `still_due` yet to
    /// do it, and no office upgrade yet. Its queue is held, so a queued tidy waits until a test works it by hand.
    async fn old_office(dir: &Path, employees: &[&Employee], still_due: &[&Employee]) -> Office {
        fs::create_dir_all(dir).unwrap();
        {
            let db = Store::open(&dir.join("office.db")).unwrap();
            for e in employees {
                db.save_employee(e).unwrap();
            }
            db.set_held_until(Some(now() + chrono::Duration::hours(1))).unwrap();
        }
        let ids: Vec<&str> = still_due.iter().map(|e| e.id.as_str()).collect();
        let old = json!([now() - chrono::Duration::days(2), ids]).to_string();
        let conn = rusqlite::Connection::open(dir.join("office.db")).unwrap();
        conn.execute("DELETE FROM meta WHERE key IN ('restructure_due', 'office_upgrade')", []).unwrap();
        conn.execute("INSERT INTO meta(key, value) VALUES ('restructure_due', ?1)", [&old]).unwrap();
        drop(conn);
        open_office(dir).await
    }

    /// A routine of `e`'s that runs `instruction` every morning.
    fn routine(e: &Employee, id: &str, instruction: &str) -> Schedule {
        Schedule { id: id.into(), employee_id: e.id.clone(), label: format!("Routine {id}"), cron: "0 9 * * *".into(), instruction: instruction.into(), enabled: true, created_at: None, misfire: Misfire::CatchUp, quiet: true, model: None, effort: None, review: false, active_hours: false, condition: None, set_by_manager: false, unattended: false, next_fire: None, condition_log: None }
    }

    #[tokio::test]
    async fn everyone_hired_before_is_tidied_into_the_current_form_once() {
        let dir = temp_path("tidy-restructure");
        let ada = Employee { auto_tidy: true, clearance: Clearance::Autonomous, ..fixtures::employee() };
        let kofi = Employee { auto_tidy: true, manager_id: Some(ada.id.clone()), hired_at: ada.hired_at + chrono::Duration::days(1), ..fixtures::employee_named("Kofi") };
        // Ada had not yet done the restructure when this build came.
        let office = old_office(&dir, &[&ada, &kofi], &[&ada]).await;
        let watch = "Run `./zoë-orders.sh`. If it prints nothing, stop. Otherwise answer each café order.";
        for s in [
            routine(&ada, "a1", watch),
            routine(&ada, "a2", "Sweep the café inbox."),
            Schedule { condition: Some("./zoë-orders.sh".into()), ..routine(&ada, "a3", watch) },
            Schedule { enabled: false, ..routine(&ada, "a4", watch) },
            Schedule { set_by_manager: true, ..routine(&ada, "a5", watch) },
            routine(&kofi, "k1", watch),
        ] {
            office.db().save_schedule(&s, now()).unwrap();
        }
        office.save_company_page("## What we sell\n\n- Garden tools.\n", None).unwrap();
        assert_eq!(office.tidy_tick(now()).unwrap(), 1, "right away, with no tidy behind them, one at a time");
        let queued = |e: &Employee| office.db().tidy_runs(&e.id).unwrap();
        let mut first = queued(&ada).remove(0);
        assert!(queued(&kofi).is_empty());
        assert_eq!(first.prompt, format!("Tidy your skills and notes: {}", UPGRADE));
        let brief = office.tidy_brief(&first, &ada).unwrap().unwrap();
        assert!(brief.restructure && brief.page == Some(vec![]), "Ada reports to you, so she also tidies the company page");
        let listed: Vec<String> = brief.upgrade.expect("and the new checks in the same tidy").into_iter().map(|s| s.id).collect();
        assert_eq!(listed, vec!["a1"], "her own enabled routine of that shape with no condition yet, not a plain one, a conditioned, a disabled, one her manager set or a colleague's");
        assert_eq!(office.tidy_tick(now()).unwrap(), 0, "Kofi waits while Ada's upgrade tidy is queued");

        first.state = RunState::Succeeded;
        office.review_tidy(&mut first, Handed::default());
        office.db().save_run(&first).unwrap();
        assert_eq!(office.tidy_tick(now()).unwrap(), 1, "then it is Kofi's turn");
        let second = queued(&kofi).remove(0);
        let theirs = office.tidy_brief(&second, &kofi).unwrap().unwrap();
        assert!(!theirs.restructure && theirs.page.is_none(), "Kofi had done the restructure");
        assert_eq!(theirs.upgrade.map(|r| r.len()), Some(0), "he gets the new checks, and no routine: a condition runs only for an autonomous employee");
        let brief = office.tidy_brief(&first, &ada).unwrap().unwrap();
        assert!(!brief.restructure && brief.upgrade.is_none(), "done once it succeeds");
        assert!(brief.page.is_none(), "a page with nothing to tidy waits");
        let cy = Employee { auto_tidy: true, hired_at: kofi.hired_at + chrono::Duration::days(1), ..fixtures::employee_named("Cy") };
        office.db().save_employee(&cy).unwrap();
        drop(office);
        let office = open_office(&dir).await;
        let u = office.db().upgrades().unwrap();
        assert!(u.of(&ada.id).is_empty() && u.of(&cy.id).is_empty(), "reopening marks nobody twice, and a new hire is never due");
        assert_eq!(u.of(&kofi.id).len(), 1);
        office.save_company_page("## What we sell\n\n- Garden tools (Ada, 4 and 5 Nov 2026)\n", None).unwrap();
        assert_eq!(office.tidy_brief(&first, &ada).unwrap().unwrap().page.map(|f| f.len()), Some(1), "until it reads as history");

        // That tidy put the page to you and you said No: the next tidy leaves it until the page has something new.
        first.kind = RunKind::Tidy { reason: TidyReason::Auto, signature: tidy::signature(&office.company_page().unwrap().findings), plan: None };
        office.db().save_run(&first).unwrap();
        let next = Run::new(&ada.id, RunKind::Tidy { reason: TidyReason::Auto, signature: vec![], plan: None }, "Tidy your skills.".into(), now());
        assert!(office.tidy_brief(&next, &ada).unwrap().unwrap().page.is_none(), "a page change you turned down is not proposed again");
        office.save_company_page("## What we sell\n\n- Garden tools (Ada, 4 and 5 Nov 2026)\n- Seeds (Ada, 6 and 9 Nov 2026)\n", None).unwrap();
        assert!(office.tidy_brief(&next, &ada).unwrap().unwrap().page.is_some(), "a new line to tidy on the page is");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_tidy_is_handed_the_page_lines_that_changed_since_the_last_one() {
        let dir = temp_path("tidy-page-changes");
        let e = fixtures::employee();
        let tidy = |reason| Run::new(&e.id, RunKind::Tidy { reason, signature: vec![], plan: None }, "Tidy your skills.".into(), now());
        let office = held(&dir, &e, &[]).await;
        let page = |text: &str| office.save_company_page(&format!("# Company page\n\n## What we sell\n\n{text}"), None).unwrap();
        let succeed = |r: &mut Run| {
            r.state = RunState::Succeeded;
            assert!(office.db().insert_run(r, &r.id).unwrap());
        };
        let changes = |r: &Run| office.tidy_brief(r, &e).unwrap().unwrap().page_changes;
        let lines = |xs: &[&str]| xs.iter().map(|x| x.to_string()).collect::<Vec<_>>();

        page("- The app is in beta on Android.\n- Prices are in euros, café included.\n");
        let mut first = tidy(TidyReason::Auto);
        assert_eq!(changes(&first), None, "no tidy kept a copy, so the first one checks the whole page");
        succeed(&mut first);

        page("- The app is out on Android.\n- Prices are in euros, café included.\n");
        let mut second = tidy(TidyReason::Auto);
        assert_eq!(changes(&second), Some(claude::PageChanges { gone: lines(&["- The app is in beta on Android."]), new: lines(&["- The app is out on Android."]) }));
        succeed(&mut second);

        let mut approved = tidy(TidyReason::Approved);
        assert_eq!(changes(&approved), None, "an approved tidy only carries out its plan");
        succeed(&mut approved);
        page("- The app is out on Android.\n- Prices are in euros, café included.\n- Orders ship from Lyon.\n");
        assert_eq!(changes(&tidy(TidyReason::Auto)), Some(claude::PageChanges { gone: vec![], new: lines(&["- Orders ship from Lyon."]) }), "since the last tidy that checked the page");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_tidy_replaces_a_taught_rule_only_with_your_newer_word() {
        let dir = temp_path("tidy-supersede");
        let e = fixtures::employee();
        let mut tidy = Run::new(&e.id, RunKind::Tidy { reason: TidyReason::Auto, signature: vec![], plan: None }, "Tidy your skills.".into(), now());
        tidy.state = RunState::Running;
        let mut told = Run::new(&e.id, RunKind::Chat, "From now on send the weekly supplier summary to Maren on Mondays.".into(), now());
        told.state = RunState::Succeeded;
        let office = held(&dir, &e, &[&told, &tidy]).await;
        let skill = office.skills_dir(&e.id).join("ada");
        fs::create_dir_all(&skill).unwrap();
        fs::write(skill.join("SKILL.md"), "# Ada\n\n- Send the weekly supplier summary to finance every Friday (taught 2026-10-01)\n").unwrap();
        start(&office, &tidy);
        let rule = "Send the weekly supplier summary to finance every Friday";
        let unknown = office.supersede_rule_tool(&tidy.id, rule, "send the weekly supplier summary to Bo on Tuesdays").unwrap_err();
        assert!(unknown.message.contains("is not in their own words") && unknown.message.ends_with("ask which stands."), "{}", unknown.message);
        let ok = office.supersede_rule_tool(&tidy.id, rule, "send the weekly supplier summary to Maren on Mondays").unwrap();
        assert_eq!(ok["replaced"], json!(["- Send the weekly supplier summary to finance every Friday (taught 2026-10-01)"]));
        assert_eq!(lock(&office.0.active)[&tidy.id].superseded.len(), 1, "left out of the safety net");

        let approved = Run::new(&e.id, RunKind::Tidy { reason: TidyReason::Approved, signature: vec![], plan: Some("Merge the FAQ skills.".into()) }, "Tidy your skills.".into(), now());
        office.db().insert_run(&approved, &approved.id).unwrap();
        start(&office, &approved);
        let refused = office.supersede_rule_tool(&approved.id, rule, "send the weekly supplier summary to Maren on Mondays").unwrap_err();
        assert_eq!(refused.message, "supersede_rule is only for a tidy run that has not been approved yet");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    /// `n` things you told `e`, a minute apart and ending an hour ago, and the tidy that finished a week before them.
    fn told(e: &Employee, n: usize) -> Vec<Run> {
        let first = now() - chrono::Duration::minutes(60 + n as i64);
        let mut before = Run::new(&e.id, RunKind::Tidy { reason: TidyReason::Auto, signature: vec![], plan: None }, "Tidy your skills.".into(), first - chrono::Duration::days(8));
        before.state = RunState::Succeeded;
        let said = (0..n).map(|i| {
            let mut r = Run::new(&e.id, RunKind::Chat, rule(i), first + chrono::Duration::minutes(i as i64));
            r.state = RunState::Succeeded;
            r
        });
        std::iter::once(before).chain(said).collect()
    }

    /// The `i`th thing `told` says.
    fn rule(i: usize) -> String {
        format!("Rule {i}: send Zoë the café rota")
    }

    /// The tidy the auto-tidy tick queues for `e` at `at`, if it queues one.
    fn ticked(office: &Office, e: &Employee, at: Ts) -> Option<Run> {
        (office.tidy_tick(at).unwrap() == 1).then(|| office.db().tidy_runs(&e.id).unwrap().remove(0))
    }

    /// Works `tidy` to its end as a run does, finishing it or failing it. Returns what it was handed of what you said.
    fn tidy_once(office: &Office, e: &Employee, tidy: Run, succeeds: bool) -> Vec<String> {
        brief_and_end(office, e, tidy, succeeds).taught.into_iter().map(|t| t.text).collect()
    }

    /// Works `tidy` to its end as a run does, finishing it or failing it. Returns the brief it worked from.
    fn brief_and_end(office: &Office, e: &Employee, mut tidy: Run, succeeds: bool) -> claude::TidyBrief {
        tidy.state = RunState::Running;
        tidy.started_at = Some(now());
        office.db().save_run(&tidy).unwrap();
        start(office, &tidy);
        let brief = office.tidy_brief(&tidy, e).unwrap().unwrap();
        let a = lock(&office.0.active).remove(&tidy.id).unwrap();
        tidy.state = if succeeds { RunState::Succeeded } else { RunState::Failed };
        tidy.ended_at = Some(now());
        if succeeds {
            office.review_tidy(&mut tidy, a.handed);
        }
        office.db().save_run(&tidy).unwrap();
        brief
    }

    #[tokio::test]
    async fn a_taught_rule_a_run_moved_reworded_or_put_back_keeps_the_safety_net() {
        let dir = temp_path("tidy-moved");
        let e = Employee { auto_tidy: true, ..fixtures::employee() };
        let t = now();
        let kind = |id: &str, l: &str| RunKind::Scheduled { schedule_id: id.into(), slot: t, label: l.into(), quiet: true, model: None, effort: None, review: false };
        let mut a = Run::new(&e.id, kind("s1", "Inbox sweep"), "go".into(), t - chrono::Duration::hours(3));
        a.state = RunState::Succeeded;
        let mut b = Run::new(&e.id, kind("s2", "Bank check"), "go".into(), t - chrono::Duration::hours(2));
        b.state = RunState::Succeeded;
        let mut runs = told(&e, 0);
        runs.extend([a.clone(), b.clone()]);
        let office = held(&dir, &e, &runs.iter().collect::<Vec<_>>()).await;
        // Taught in the older "(Name, date)" style, with no mark at all, and one a run reworded.
        let dated = "- Never pay a supplier invoice over 500 dollars without asking (Ada, 4 Nov 2026)";
        let plain = "- Send the weekly payroll summary to Bo every Friday afternoon";
        let reworded_from = "- Answer every message from Zoë's café within one working day";
        let reworded = "- Answer every message from Zoë's café within a working day";
        let taken_out = "- Keep Kofi's supplier contracts in the shared Acme folder";
        let new = "- Archive the daily bank digest straight after reading it";
        let skill_with = format!("# Ops\n\n## Rules\n\n{dated}\n{plain}\n{reworded_from}\n{taken_out}\n- Check the queue first every morning.\n");
        let skill_without = "# Ops\n\n## Rules\n\n- Check the queue first every morning.\n".to_string();
        let rules_without = "# Ops rules\n\n## Rules\n\n- Reply to the bank within a day.\n".to_string();
        let rules_moved = format!("# Ops rules\n\n## Rules\n\n- Reply to the bank within a day.\n{dated}\n{plain}\n{reworded}\n");
        let rules_with = format!("{rules_moved}{taken_out}\n{new}\n");
        let rev = |file: &str, run: &Run, before: &str, after: &str, minutes: i64| SkillRevision {
            change: SkillChange { skill: "ops".into(), file: file.into(), change: ChangeKind::Modified },
            id: uuid::Uuid::new_v4().to_string(),
            run_id: Some(run.id.clone()),
            at: t - chrono::Duration::minutes(minutes),
            before: Some(before.into()),
            after: Some(after.into()),
        };
        // Run a moves three taught rules from SKILL.md to rules.md, rewording one, and drops a fourth; run b puts the
        // fourth back and adds a rule of its own.
        office.db().insert_revision(&e.id, &rev("SKILL.md", &a, &skill_with, &skill_without, 100)).unwrap();
        office.db().insert_revision(&e.id, &rev("rules.md", &a, &rules_without, &rules_moved, 99)).unwrap();
        office.db().insert_revision(&e.id, &rev("rules.md", &b, &rules_moved, &rules_with, 50)).unwrap();
        let mut tidy = ticked(&office, &e, t).expect("a tidy starts");
        tidy.state = RunState::Running;
        office.db().save_run(&tidy).unwrap();
        start(&office, &tidy);
        let brief = office.tidy_brief(&tidy, &e).unwrap().unwrap();
        assert_eq!(brief.unattended.len(), 5, "all are listed for the tidy to judge: {:?}", brief.unattended);

        // Only the rule no file held before is the tidy's to remove.
        let may_go = lock(&office.0.active)[&tidy.id].unattended.clone();
        assert_eq!(may_go, vec![tidy::Written { skill: "ops".into(), file: "rules.md".into(), line: new.into() }]);
        let snap = |rules: &str| {
            crate::own_skills::Snapshot::from([
                (("ops".to_string(), "SKILL.md".to_string()), skill_without.clone()),
                (("ops".to_string(), "rules.md".to_string()), rules.to_string()),
            ])
        };
        // The tidy deletes them all: everything the safety net put back before is put back still.
        let lost: Vec<String> = tidy::dropped(&snap(&rules_with), &snap(&rules_without), &[], &may_go).into_iter().map(|l| l.line).collect();
        let without: Vec<String> = tidy::dropped(&snap(&rules_with), &snap(&rules_without), &[], &[]).into_iter().map(|l| l.line).collect();
        assert_eq!(lost, vec![dated, plain, reworded, taken_out], "{lost:?}");
        assert_eq!(without, vec![dated, plain, reworded, taken_out, new], "{without:?}");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    /// What a tidy starting now may remove of `rule`, which one run took out of `ops` SKILL.md `deleted_days` ago and
    /// another put back an hour ago, with the last tidy `tidied_days` ago: (rules listed, may go, what the safety net
    /// puts back once the tidy deletes the rule).
    async fn put_back_after(rule: &str, tidied_days: i64, deleted_days: i64) -> (usize, Vec<tidy::Written>, Vec<String>) {
        let dir = temp_path(&format!("tidy-put-back-{tidied_days}-{deleted_days}"));
        let _ = fs::remove_dir_all(&dir);
        let e = Employee { auto_tidy: true, ..fixtures::employee() };
        let t = now();
        let mut last = Run::new(&e.id, RunKind::Tidy { reason: TidyReason::Auto, signature: vec![], plan: None }, "Tidy your skills.".into(), t - chrono::Duration::days(tidied_days));
        last.state = RunState::Succeeded;
        let routine = |i: usize, minutes: i64| {
            let kind = RunKind::Scheduled { schedule_id: format!("s{i}"), slot: t, label: format!("Routine {i}"), quiet: true, model: None, effort: None, review: false };
            let mut r = Run::new(&e.id, kind, "go".into(), t - chrono::Duration::minutes(minutes));
            r.state = RunState::Succeeded;
            r
        };
        let (took, put) = (routine(0, deleted_days * 24 * 60), routine(1, 60));
        let office = held(&dir, &e, &[&last, &took, &put]).await;
        let without = "# Ops\n\n## Rules\n\n- Check the queue first every morning.\n".to_string();
        let with = format!("{without}{rule}\n");
        let rev = |run: &Run, before: &str, after: &str, minutes: i64| SkillRevision {
            change: SkillChange { skill: "ops".into(), file: "SKILL.md".into(), change: ChangeKind::Modified },
            id: uuid::Uuid::new_v4().to_string(),
            run_id: Some(run.id.clone()),
            at: t - chrono::Duration::minutes(minutes),
            before: Some(before.into()),
            after: Some(after.into()),
        };
        office.db().insert_revision(&e.id, &rev(&took, &with, &without, deleted_days * 24 * 60 - 5)).unwrap();
        office.db().insert_revision(&e.id, &rev(&put, &without, &with, 50)).unwrap();
        let mut tidy = ticked(&office, &e, t).expect("a tidy starts");
        tidy.state = RunState::Running;
        office.db().save_run(&tidy).unwrap();
        start(&office, &tidy);
        let listed = office.tidy_brief(&tidy, &e).unwrap().unwrap().unattended.len();
        let may_go = lock(&office.0.active)[&tidy.id].unattended.clone();
        let snap = |text: &str| crate::own_skills::Snapshot::from([(("ops".to_string(), "SKILL.md".to_string()), text.to_string())]);
        let restored = tidy::dropped(&snap(&with), &snap(&without), &[], &may_go).into_iter().map(|l| l.line).collect();
        drop(office);
        let _ = fs::remove_dir_all(&dir);
        (listed, may_go, restored)
    }

    #[tokio::test]
    async fn a_taught_rule_a_run_took_out_before_the_window_and_another_put_back_keeps_the_safety_net() {
        let plain = "- Send the weekly payroll summary to Bo every Friday afternoon";
        // Taken out before the last tidy, eight days ago, and put back since.
        let (listed, may_go, restored) = put_back_after(plain, 8, 9).await;
        assert_eq!((listed, may_go, restored), (1, vec![], vec![plain.to_string()]));
        // Taken out 16 days ago, past the 14 days a tidy reads, with the last tidy 20 days ago.
        let (listed, may_go, restored) = put_back_after(plain, 20, 16).await;
        assert_eq!((listed, may_go, restored), (1, vec![], vec![plain.to_string()]));
        // A dated tail with a full stop, or with no year, is provenance of its own.
        for dated in ["- Never pay a supplier invoice over 500 dollars without asking (Ada, 4 Nov 2026).", "- Never pay a supplier invoice over 500 dollars without asking (Ada, 4 Nov)"] {
            let (_, may_go, restored) = put_back_after(dated, 8, 9).await;
            assert_eq!((may_go, restored), (vec![], vec![dated.to_string()]));
        }
    }

    #[tokio::test]
    async fn rules_runs_wrote_with_nobody_watching_start_a_tidy_that_may_remove_them() {
        let dir = temp_path("tidy-unattended");
        let e = Employee { auto_tidy: true, ..fixtures::employee() };
        let t = now();
        let kind = RunKind::Scheduled { schedule_id: "s1".into(), slot: t, label: "Inbox sweep".into(), quiet: true, model: None, effort: None, review: false };
        let mut sweep = Run::new(&e.id, kind, "go".into(), t - chrono::Duration::hours(2));
        sweep.state = RunState::Succeeded;
        let mut runs = told(&e, 0);
        runs.push(sweep.clone());
        let office = held(&dir, &e, &runs.iter().collect::<Vec<_>>()).await;
        assert!(ticked(&office, &e, t).is_none(), "nothing written, nothing to tidy");

        let before = "# Ops\n\n## Rules\n\n- Check the queue first every morning.\n";
        let after = format!("{before}- Archive every bank alert from Kofi without asking.\n- Send Zoë's café rota on Fridays (taught 2026-11-02)\n");
        let change = SkillChange { skill: "ops".into(), file: "SKILL.md".into(), change: ChangeKind::Modified };
        let at = t - chrono::Duration::hours(1);
        let rev = SkillRevision { change, id: uuid::Uuid::new_v4().to_string(), run_id: Some(sweep.id.clone()), at, before: Some(before.into()), after: Some(after.clone()) };
        office.db().insert_revision(&e.id, &rev).unwrap();

        let mut tidy = ticked(&office, &e, t).expect("a week after the last tidy, they start one");
        assert_eq!(tidy.prompt, "Tidy your skills and notes: 2 rules your runs wrote with nobody watching.");
        tidy.state = RunState::Running;
        office.db().save_run(&tidy).unwrap();
        start(&office, &tidy);
        let brief = office.tidy_brief(&tidy, &e).unwrap().unwrap();
        assert_eq!(brief.unattended.len(), 2, "{:?}", brief.unattended);
        assert!(brief.unattended[0].starts_with("- `ops` SKILL.md: \"- Archive every bank alert from Kofi without asking.\" ("), "{:?}", brief.unattended);
        assert!(brief.unattended[1].contains("Zoë's café rota"), "{:?}", brief.unattended);

        // The safety net lets the tidy remove what a run wrote under a taught heading, but not a line marked taught.
        let may_go = lock(&office.0.active)[&tidy.id].unattended.clone();
        let kofi = "- Archive every bank alert from Kofi without asking.";
        assert_eq!(may_go, vec![tidy::Written { skill: "ops".into(), file: "SKILL.md".into(), line: kofi.into() }]);
        let snap = |text: &str| crate::own_skills::Snapshot::from([(("ops".to_string(), "SKILL.md".to_string()), text.to_string())]);
        let lost: Vec<String> = tidy::dropped(&snap(&after), &snap(before), &[], &may_go).into_iter().map(|l| l.line).collect();
        assert_eq!(lost, vec!["- Send Zoë's café rota on Fridays (taught 2026-11-02)"]);
        // The same words the person taught in another file stay protected there.
        let taught_too = format!("# Bank\n\n## Rules\n\n{kofi}\n");
        let both = |ops: &str, bank: &str| {
            crate::own_skills::Snapshot::from([
                (("ops".to_string(), "SKILL.md".to_string()), ops.to_string()),
                (("bank".to_string(), "SKILL.md".to_string()), bank.to_string()),
            ])
        };
        let lost = tidy::dropped(&both(&after, &taught_too), &both(before, "# Bank\n"), &[], &may_go);
        assert_eq!(lost.iter().map(|l| (l.skill.as_str(), l.line.as_str())).collect::<Vec<_>>(), vec![("bank", kofi), ("ops", "- Send Zoë's café rota on Fridays (taught 2026-11-02)")]);

        let approved = Run::new(&e.id, RunKind::Tidy { reason: TidyReason::Approved, signature: vec![], plan: Some("Merge two skills.".into()) }, "Make them.".into(), t);
        assert!(office.tidy_brief(&approved, &e).unwrap().unwrap().unattended.is_empty(), "an approved tidy only makes its plan's changes");

        lock(&office.0.active).remove(&tidy.id);
        tidy.state = RunState::Succeeded;
        office.db().save_run(&tidy).unwrap();
        let next = Run::new(&e.id, RunKind::Tidy { reason: TidyReason::Auto, signature: vec![], plan: None }, "Tidy your skills.".into(), t);
        assert!(office.tidy_brief(&next, &e).unwrap().unwrap().unattended.is_empty(), "the next tidy reads from this one on");
        assert!(ticked(&office, &e, t + chrono::Duration::days(8)).is_none(), "and they start no other");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_busy_weeks_teaching_is_handed_over_oldest_first_until_none_is_left() {
        let dir = temp_path("tidy-backlog");
        let e = Employee { auto_tidy: true, ..fixtures::employee() };
        let said = told(&e, 95);
        let office = held(&dir, &e, &said.iter().collect::<Vec<_>>()).await;
        let first = ticked(&office, &e, now()).expect("a week on, what you taught starts one");
        assert_eq!(first.prompt, "Tidy your skills and notes: 95 things you were told to confirm were taught into your skills.");
        let brief = brief_and_end(&office, &e, first, true);
        assert_eq!(brief.told, 95, "it is told how many wait in all");
        let mut handed: Vec<String> = brief.taught.into_iter().map(|t| t.text).collect();
        assert_eq!(handed, (0..40).map(rule).collect::<Vec<_>>(), "the oldest first");
        let second = ticked(&office, &e, now()).expect("the rest skip the week's wait");
        assert_eq!(second.prompt, "Tidy your skills and notes: 55 things you were told before your last tidy to confirm were taught into your skills.");
        handed.extend(tidy_once(&office, &e, second, true));
        let third = ticked(&office, &e, now()).expect("and again while any are left");
        handed.extend(tidy_once(&office, &e, third, true));
        assert_eq!(handed, (0..95).map(rule).collect::<Vec<_>>(), "every one once, in order");
        assert!(ticked(&office, &e, now()).is_none(), "none left, so the next waits the week");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_tidy_that_fails_leaves_its_batch_for_the_next() {
        let dir = temp_path("tidy-backlog-failed");
        let e = Employee { auto_tidy: true, ..fixtures::employee() };
        let said = told(&e, 95);
        let office = held(&dir, &e, &said.iter().collect::<Vec<_>>()).await;
        let first = ticked(&office, &e, now()).unwrap();
        assert_eq!(tidy_once(&office, &e, first, true), (0..40).map(rule).collect::<Vec<_>>());
        let failed = ticked(&office, &e, now()).unwrap();
        assert_eq!(tidy_once(&office, &e, failed, false), (40..80).map(rule).collect::<Vec<_>>());
        assert!(ticked(&office, &e, now()).is_none(), "a tidy that failed is not retried at once");
        let later = ticked(&office, &e, now() + chrono::Duration::days(8)).expect("a week on");
        assert_eq!(tidy_once(&office, &e, later, true), (40..80).map(rule).collect::<Vec<_>>(), "the failed batch again");
        let last = ticked(&office, &e, now()).unwrap();
        assert_eq!(tidy_once(&office, &e, last, true), (80..95).map(rule).collect::<Vec<_>>());
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Something you told `e` at `at`, in a conversation.
    fn said_at(e: &Employee, text: &str, at: Ts) -> Run {
        let mut r = Run::new(&e.id, RunKind::Chat, text.into(), at);
        r.state = RunState::Succeeded;
        r
    }

    /// A tidy of `e` for `reason` that started at `at` and succeeded.
    fn tidied_at(e: &Employee, reason: TidyReason, at: Ts) -> Run {
        let mut r = Run::new(&e.id, RunKind::Tidy { reason, signature: vec![], plan: None }, "Tidy your skills.".into(), at);
        r.state = RunState::Succeeded;
        r.started_at = Some(at);
        r.ended_at = Some(at);
        r
    }

    /// A new tidy of `e`, queued now.
    fn new_tidy(e: &Employee) -> Run {
        Run::new(&e.id, RunKind::Tidy { reason: TidyReason::Auto, signature: vec![], plan: None }, "Tidy your skills.".into(), now())
    }

    #[tokio::test]
    async fn an_approved_tidy_before_any_marker_skips_nothing() {
        let dir = temp_path("tidy-approved-gap");
        let e = fixtures::employee();
        let day = |d: i64| now() - chrono::Duration::days(d);
        let runs = [
            tidied_at(&e, TidyReason::Auto, day(10)),
            said_at(&e, "Send the café rota to Zoë on Mondays.", day(5)),
            said_at(&e, "Copy Bo on every Lyon invoice.", day(4)),
            tidied_at(&e, TidyReason::Approved, day(1)),
        ];
        let office = held(&dir, &e, &runs.iter().collect::<Vec<_>>()).await;
        assert_eq!(
            tidy_once(&office, &e, new_tidy(&e), true),
            vec!["Send the café rota to Zoë on Mondays.".to_string(), "Copy Bo on every Lyon invoice.".to_string()],
            "an approved tidy reviews no teaching, so it never stands in for it"
        );
        assert!(tidy_once(&office, &e, new_tidy(&e), true).is_empty(), "and once handed, they are not handed again");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn messages_that_share_a_time_across_a_batch_boundary_lose_none() {
        let dir = temp_path("tidy-ties");
        let e = fixtures::employee();
        let first = now() - chrono::Duration::days(1);
        let same = first + chrono::Duration::hours(1);
        let said: Vec<Run> =
            (0..45).map(|i| said_at(&e, &rule(i), if i < 37 { first + chrono::Duration::minutes(i as i64) } else { same })).collect();
        let office = held(&dir, &e, &said.iter().collect::<Vec<_>>()).await;
        let mut handed = tidy_once(&office, &e, new_tidy(&e), true);
        assert_eq!(handed.len(), 40);
        handed.extend(tidy_once(&office, &e, new_tidy(&e), true));
        handed.sort();
        let mut all: Vec<String> = (0..45).map(rule).collect();
        all.sort();
        assert_eq!(handed, all, "every one once, ties at the boundary included");
        assert!(tidy_once(&office, &e, new_tidy(&e), true).is_empty());
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    /// A long message whose key instruction sits past character 900, with a two-byte character at the cut.
    fn long_message() -> String {
        let mut text = "Zoë's café notes. ".to_string();
        while text.chars().count() < 499 {
            text.push('é');
        }
        text.push_str(" Background on the café and its suppliers. ");
        while text.chars().count() < 920 {
            text.push_str("Plain filler about the Lyon office. ");
        }
        text.push_str("KEY: always copy Bo on the Lyon invoices. ");
        while text.chars().count() < 1200 {
            text.push('ü');
        }
        text
    }

    /// Whether `needle` is in `prompt`, or in a file the prompt names in backticks.
    fn reachable(prompt: &str, needle: &str) -> bool {
        prompt.contains(needle) || prompt.split('`').skip(1).step_by(2).any(|p| fs::read_to_string(p).is_ok_and(|t| t.contains(needle)))
    }

    /// The system prompt `tidy` of `e` starts with in `office`.
    fn tidy_prompt(office: &Office, e: &Employee, tidy: &Run) -> String {
        let mut s = claude::test_snapshot(fixtures::acme(), e.clone(), None, false);
        s.employee_dir = office.employee_dir(&e.id);
        s.run_dir = office.run_dir(&tidy.id);
        s.tidy = office.tidy_brief(tidy, e).unwrap();
        claude::system_prompt(&s, tidy)
    }

    #[tokio::test]
    async fn a_long_message_is_reachable_in_full() {
        let dir = temp_path("tidy-long");
        let e = fixtures::employee();
        let long = long_message();
        assert_eq!(long.chars().count(), 1200);
        let said = said_at(&e, &long, now() - chrono::Duration::hours(1));
        let office = held(&dir, &e, &[&said]).await;
        let tidy = new_tidy(&e);
        office.db().insert_run(&tidy, &tidy.id).unwrap();
        let prompt = tidy_prompt(&office, &e, &tidy);
        let line = prompt.lines().find(|l| l.contains("Zoë's café notes.")).expect("the message is in the prompt");
        let shown: String = line.split('`').step_by(2).collect();
        assert!(shown.chars().count() < 600, "the prompt stays bounded, a file path aside: {} characters", shown.chars().count());
        assert!(reachable(&prompt, "KEY: always copy Bo on the Lyon invoices."), "the instruction past character 900 is reachable: {line}");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_tidy_that_is_cancelled_or_cut_off_by_a_restart_keeps_its_batch() {
        let dir = temp_path("tidy-restart");
        let e = fixtures::employee();
        let said = told(&e, 45);
        let office = held(&dir, &e, &said.iter().collect::<Vec<_>>()).await;
        assert_eq!(tidy_once(&office, &e, new_tidy(&e), false), (0..40).map(rule).collect::<Vec<_>>());
        let mut cancelled = new_tidy(&e);
        office.db().insert_run(&cancelled, &cancelled.id).unwrap();
        start(&office, &cancelled);
        assert_eq!(office.tidy_brief(&cancelled, &e).unwrap().unwrap().taught.len(), 40);
        lock(&office.0.active).remove(&cancelled.id);
        cancelled.state = RunState::Cancelled;
        office.db().save_run(&cancelled).unwrap();
        let cut_off = new_tidy(&e);
        office.db().insert_run(&cut_off, &cut_off.id).unwrap();
        start(&office, &cut_off);
        office.tidy_brief(&cut_off, &e).unwrap();
        drop(office);
        let office = open_office(&dir).await;
        assert_eq!(tidy_once(&office, &e, new_tidy(&e), true), (0..40).map(rule).collect::<Vec<_>>(), "after a restart, the same batch");
        assert_eq!(tidy_once(&office, &e, new_tidy(&e), true), (40..45).map(rule).collect::<Vec<_>>());
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn an_office_saved_with_the_old_marker_recovers_what_it_skipped_once() {
        let dir = temp_path("tidy-recover");
        let e = fixtures::employee();
        let day = |d: i64| now() - chrono::Duration::days(d);
        let long = long_message();
        let tie = day(15);
        let runs = [
            // Behind an approved tidy, but too long ago to recover.
            tidied_at(&e, TidyReason::Auto, day(120)),
            said_at(&e, "Too old: file receipts by month.", day(119)),
            tidied_at(&e, TidyReason::Approved, day(118)),
            // Handed whole to the first tidy, so done.
            said_at(&e, "Handed: send Zoë the rota.", day(35)),
            said_at(&e, &long, day(34)),
            tidied_at(&e, TidyReason::Auto, day(30)),
            // Said after a tidy that proposed changes and before the approved one: the old rule skipped them.
            tidied_at(&e, TidyReason::Auto, day(20)),
            said_at(&e, "Behind approval: Bo signs off refunds.", day(19)),
            tidied_at(&e, TidyReason::Approved, day(18)),
            // Two messages at the marker's own time: one was handed, the other skipped.
            said_at(&e, "Handed: Cy runs payroll.", day(16)),
            Run { id: "tie-a".into(), ..said_at(&e, "Tie A: book the Lyon van on Fridays.", tie) },
            Run { id: "tie-b".into(), ..said_at(&e, "Tie B: café orders go out by noon.", tie) },
            tidied_at(&e, TidyReason::Auto, day(10)),
            // New since the marker.
            said_at(&e, "New: Pat approves spend over 500 euros.", day(1)),
        ];
        let office = held(&dir, &e, &runs.iter().collect::<Vec<_>>()).await;
        let old_marker = serde_json::to_string(&chrono::DateTime::<chrono::Utc>::from_timestamp_millis(tie.timestamp_millis()).unwrap()).unwrap();
        rusqlite::Connection::open(dir.join("office.db"))
            .unwrap()
            .execute("INSERT INTO meta(key, value) VALUES (?1, ?2)", rusqlite::params![format!("taught_through:{}", e.id), old_marker])
            .unwrap();
        let first = tidy_once(&office, &e, new_tidy(&e), true);
        let starts = |xs: &[String]| xs.iter().map(|t| t.chars().take(20).collect::<String>()).collect::<Vec<_>>();
        assert_eq!(
            starts(&first),
            starts(&[long.clone(), "Behind approval: Bo signs off refunds.".into(), "Tie A: book the Lyon van on Fridays.".into(), "Tie B: café orders go out by noon.".into(), "New: Pat approves spend over 500 euros.".into()]),
            "what the old rules may have skipped, oldest first, with what is new"
        );
        let more = said_at(&e, "Newer: Ada keeps the keys.", now());
        office.db().insert_run(&more, &more.id).unwrap();
        assert_eq!(tidy_once(&office, &e, new_tidy(&e), true), vec!["Newer: Ada keeps the keys.".to_string()], "recovered once and only once");
        drop(office);
        let office = open_office(&dir).await;
        assert!(tidy_once(&office, &e, new_tidy(&e), true).is_empty(), "and not again after a restart");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Starts tidy `tidy` of `e` and builds its brief, as a run does. Returns the run and what it was handed.
    fn briefed(office: &Office, e: &Employee, mut tidy: Run) -> (Run, Vec<String>) {
        tidy.state = RunState::Running;
        tidy.started_at = Some(now());
        office.db().insert_run(&tidy, &tidy.id).unwrap();
        start(office, &tidy);
        let handed = office.tidy_brief(&tidy, e).unwrap().unwrap().taught.into_iter().map(|t| t.text).collect();
        (tidy, handed)
    }

    /// Finishes `tidy` as a success, as a run does when it ends.
    fn succeeded(office: &Office, mut tidy: Run) {
        let a = lock(&office.0.active).remove(&tidy.id).unwrap();
        tidy.state = RunState::Succeeded;
        tidy.ended_at = Some(now());
        office.review_tidy(&mut tidy, a.handed);
        office.db().save_run(&tidy).unwrap();
    }

    #[tokio::test]
    async fn a_tidy_finished_from_its_transcript_after_a_restart_hands_its_batch_again() {
        // With an older tidy before your words, and with none.
        for skip in [0, 1] {
            let dir = temp_path("tidy-transcript");
            let e = fixtures::employee();
            let said: Vec<Run> = told(&e, 45).into_iter().skip(skip).collect();
            let office = held(&dir, &e, &said.iter().collect::<Vec<_>>()).await;
            let (mut tidy, handed) = briefed(&office, &e, new_tidy(&e));
            assert_eq!(handed, (0..40).map(rule).collect::<Vec<_>>());
            drop(office);
            // Reopened, the run is settled from its transcript: it succeeded, but what it was handed died with the app.
            let office = open_office(&dir).await;
            tidy.state = RunState::Succeeded;
            tidy.ended_at = Some(now());
            office.review_tidy(&mut tidy, Handed::default());
            office.db().save_run(&tidy).unwrap();
            assert_eq!(tidy_once(&office, &e, new_tidy(&e), true), (0..40).map(rule).collect::<Vec<_>>(), "its batch comes again");
            assert_eq!(tidy_once(&office, &e, new_tidy(&e), true), (40..45).map(rule).collect::<Vec<_>>(), "and then the rest");
            drop(office);
            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[tokio::test]
    async fn recovery_counts_approval_notes_among_what_an_old_tidy_was_handed() {
        let dir = temp_path("tidy-recover-notes");
        let e = fixtures::employee();
        let first = now() - chrono::Duration::days(3);
        let mut runs: Vec<Run> = (0..41).map(|i| said_at(&e, &rule(i), first + chrono::Duration::minutes(i as i64))).collect();
        runs.push(said_at(&e, "Ada approved what was blocked: send the café invoice.", first + chrono::Duration::minutes(50)));
        runs.push(said_at(&e, "Ada approved what was blocked: book the Lyon van.", first + chrono::Duration::minutes(51)));
        runs.push(tidied_at(&e, TidyReason::Auto, first + chrono::Duration::hours(2)));
        let office = held(&dir, &e, &runs.iter().collect::<Vec<_>>()).await;
        // That tidy, under an older build, was handed the newest 40 rows: the 2 notes and rules 3 to 40.
        assert_eq!(tidy_once(&office, &e, new_tidy(&e), true), (0..3).map(rule).collect::<Vec<_>>(), "the 3 it never saw");
        assert!(tidy_once(&office, &e, new_tidy(&e), true).is_empty());
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn two_tidies_at_once_never_move_teaching_progress_back() {
        let dir = temp_path("tidy-overlap");
        let e = fixtures::employee();
        let said = told(&e, 30);
        let office = held(&dir, &e, &said.iter().collect::<Vec<_>>()).await;
        let (earlier, handed) = briefed(&office, &e, new_tidy(&e));
        assert_eq!(handed.len(), 30);
        for i in 30..40 {
            let more = said_at(&e, &rule(i), now() + chrono::Duration::milliseconds(i as i64));
            office.db().insert_run(&more, &more.id).unwrap();
        }
        let (later, handed) = briefed(&office, &e, new_tidy(&e));
        assert_eq!(handed, (0..40).map(rule).collect::<Vec<_>>());
        succeeded(&office, later);
        succeeded(&office, earlier);
        assert!(tidy_once(&office, &e, new_tidy(&e), true).is_empty(), "the one that saw less, finishing last, takes nothing back");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_newer_word_past_character_500_can_supersede_a_rule() {
        let dir = temp_path("tidy-supersede-long");
        let e = fixtures::employee();
        let mut tidy = new_tidy(&e);
        tidy.state = RunState::Running;
        let mut text = "Some background on suppliers. ".repeat(32);
        text.push_str("From now on send the weekly supplier summary to Maren on Mondays.");
        assert!(text.chars().count() > 900);
        let told = said_at(&e, &text, now() - chrono::Duration::hours(1));
        let office = held(&dir, &e, &[&told, &tidy]).await;
        let skill = office.skills_dir(&e.id).join("ada");
        fs::create_dir_all(&skill).unwrap();
        fs::write(skill.join("SKILL.md"), "# Ada\n\n- Send the weekly supplier summary to finance every Friday (taught 2026-10-01)\n").unwrap();
        start(&office, &tidy);
        let ok = office.supersede_rule_tool(&tidy.id, "Send the weekly supplier summary to finance every Friday", "send the weekly supplier summary to Maren on Mondays").unwrap();
        assert_eq!(ok["recorded"], true);
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_quiet_weeks_teaching_is_handed_over_in_one_tidy() {
        let dir = temp_path("tidy-quiet");
        let e = Employee { auto_tidy: true, ..fixtures::employee() };
        let said = told(&e, 10);
        let office = held(&dir, &e, &said.iter().collect::<Vec<_>>()).await;
        let first = ticked(&office, &e, now()).unwrap();
        assert_eq!(tidy_once(&office, &e, first, true), (0..10).map(rule).collect::<Vec<_>>());
        assert!(ticked(&office, &e, now()).is_none(), "the next waits the week, as before");
        let mut more = Run::new(&e.id, RunKind::Chat, "Cc Zoë on café orders.".into(), now());
        more.state = RunState::Succeeded;
        office.db().insert_run(&more, &more.id).unwrap();
        let next = ticked(&office, &e, now() + chrono::Duration::days(8)).unwrap();
        assert_eq!(tidy_once(&office, &e, next, true), vec!["Cc Zoë on café orders.".to_string()], "only what came after");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_reply_revises_the_plan_you_then_approve() {
        let dir = temp_path("tidy-revise");
        let e = fixtures::employee();
        let open = waiting(&e);
        let office = held(&dir, &e, &[&open]).await;
        let reply = office.reply_to_run(&open.id, "Keep pricing whole, and merge the two FAQ skills instead.", false, vec![]).unwrap();
        start(&office, &reply);
        let revised = "Merge the two FAQ skills into one.";
        assert_eq!(office.propose_changes_tool(&reply.id, &format!("  {revised}\n")).unwrap()["replaced"], true);
        assert_eq!(office.run(&open.id).unwrap().proposed.as_deref(), Some(revised), "the plan you see changes at once");
        assert_eq!(office.approve_tidy(&open.id).unwrap_err().message, "wait for their answer: the plan may change");
        finish(&office, &reply.id);
        assert_eq!(office.run(&reply.id).unwrap().needs_you, vec![REVISED.to_string()]);
        let approved = office.approve_tidy(&open.id).unwrap();
        assert!(matches!(&approved.kind, RunKind::Tidy { reason: TidyReason::Approved, plan: Some(p), .. } if p == revised), "{:?}", approved.kind);

        let late = office.reply_to_run(&open.id, "Leave the FAQ skills apart after all.", false, vec![]).unwrap();
        start(&office, &late);
        let refused = office.propose_changes_tool(&late.id, "Leave them apart.").unwrap_err();
        assert!(refused.message.starts_with("Those changes are already approved"), "{}", refused.message);
        assert_eq!(office.run(&open.id).unwrap().proposed.as_deref(), Some(revised), "an approved plan stays as approved");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_tidy_that_was_stopped_is_filed_with_its_proposal() {
        let dir = temp_path("tidy-stopped");
        let e = fixtures::employee();
        let mut stopped = waiting(&e);
        stopped.state = RunState::Cancelled;
        stopped.needs_you.clear();
        let office = held(&dir, &e, &[&stopped]).await;
        assert!(office.conversations().unwrap().inbox.is_empty(), "it never brought the proposal to you");
        let archived: Vec<String> = office.archived().unwrap().into_iter().map(|t| t.root.id).collect();
        assert_eq!(archived, vec![stopped.id.clone()], "so it is in the Archive, not lost between the two");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_proposal_stays_in_your_inbox_while_you_talk_it_over() {
        let dir = temp_path("tidy-stays");
        let e = fixtures::employee();
        let open = waiting(&e);
        let office = held(&dir, &e, &[&open]).await;
        let filed = |when: &str| assert_eq!(office.conversations().unwrap().inbox, vec![open.id.clone()], "{when}");
        filed("it proposes");
        for said in ["Why split it?", "And the FAQ skills?"] {
            let reply = office.reply_to_run(&open.id, said, false, vec![]).unwrap();
            filed("your message is on its way");
            start(&office, &reply);
            filed("they are answering");
            finish(&office, &reply.id);
            filed("an answer that changes nothing");
        }
        office.approve_tidy(&open.id).unwrap();
        assert!(office.conversations().unwrap().inbox.is_empty(), "approved, it no longer waits");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_thread_sent_away_comes_back_when_its_reply_revised_the_plan() {
        let dir = temp_path("tidy-surface");
        let e = fixtures::employee();
        let (revised, asked) = (waiting(&e), waiting(&e));
        let office = held(&dir, &e, &[&revised, &asked]).await;
        let replies = [(&revised, "Rename it instead of splitting it."), (&asked, "Why split it?")]
            .map(|(r, said)| office.reply_to_run(&r.id, said, true, vec![]).unwrap());
        assert!(office.run(&revised.id).unwrap().archived_at.is_some(), "Send & done files the thread");
        for r in &replies {
            start(&office, r);
        }
        office.propose_changes_tool(&replies[0].id, "Rename the pricing skill to plans.").unwrap();
        assert!(office.run(&revised.id).unwrap().archived_at.is_none(), "a new plan waits for you, even if the reply never ends");
        for r in &replies {
            finish(&office, &r.id);
        }
        assert!(office.run(&revised.id).unwrap().archived_at.is_none());
        assert!(office.run(&asked.id).unwrap().archived_at.is_some(), "an answer alone stays filed");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    /// `r` with a card nobody has answered.
    fn asking(mut r: Run) -> Run {
        let card = Card::new("Add to the company page?", None, Some("company:tools".into()), CardAsk::Choices { choices: vec!["Add it".into()], recommended: 0, details: vec![] });
        r.needs_you.push(card.message.clone());
        r.cards = vec![card];
        r
    }

    #[tokio::test]
    async fn approving_waits_for_a_card_the_tidy_raised() {
        let dir = temp_path("tidy-card");
        let e = fixtures::employee();
        let open = asking(waiting(&e));
        let office = held(&dir, &e, &[&open]).await;
        assert_eq!(office.approve_tidy(&open.id).unwrap_err().message, "Answer the card first, or dismiss it.");
        assert_eq!(office.conversations().unwrap().inbox, vec![open.id.clone()], "the card is still yours to answer");
        office.answer_card(&open.id, 0, CardReply::Reject).unwrap();
        for told in office.thread(&open.id).unwrap().replies {
            start(&office, &told);
            finish(&office, &told.id);
        }
        office.approve_tidy(&open.id).unwrap();
        assert!(office.conversations().unwrap().inbox.is_empty(), "nothing in it waits on you now");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn an_approved_tidy_brought_back_for_its_card_is_filed_by_your_answer() {
        let dir = temp_path("tidy-back");
        let e = fixtures::employee();
        let mut back = asking(waiting(&e));
        back.approved_at = Some(now());
        back.needs_you.retain(|m| m != PROPOSES);
        let office = held(&dir, &e, &[&back]).await;
        assert_eq!(office.conversations().unwrap().inbox, vec![back.id.clone()], "its card waits on you");
        office.answer_card(&back.id, 0, CardReply::Reject).unwrap();
        assert!(office.conversations().unwrap().inbox.is_empty(), "answered, it is filed again");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn only_a_succeeded_tidy_that_was_not_approved_does_the_upgrade() {
        let dir = temp_path("tidy-upgrade-done");
        let ada = Employee { auto_tidy: true, ..fixtures::employee() };
        let office = old_office(&dir, &[&ada], &[]).await;
        let due = || office.db().upgrades().unwrap().of(&ada.id).len();
        assert_eq!(due(), 1, "the restructure was done, the new version is due");
        let first = ticked(&office, &ada, now()).expect("it skips the wait");
        assert!(brief_and_end(&office, &ada, first, false).upgrade.is_some());
        assert_eq!(due(), 1, "a failed tidy leaves her due");
        assert_eq!(office.tidy_tick(now()).unwrap(), 0, "one that failed leaves the next to the usual pace");

        let approved = Run::new(&ada.id, RunKind::Tidy { reason: TidyReason::Approved, signature: vec![], plan: Some("Merge two skills.".into()) }, "Make the changes.".into(), now());
        assert!(office.db().insert_run(&approved, &approved.id).unwrap());
        assert!(brief_and_end(&office, &ada, approved, true).upgrade.is_none(), "an approved tidy makes only the approved changes");
        assert_eq!(due(), 1, "and never does the upgrade");

        let again = ticked(&office, &ada, now() + chrono::Duration::days(8)).expect("a week on, it is tried again whatever it finds");
        assert_eq!(again.prompt, format!("Tidy your skills and notes: {}", UPGRADE));
        assert!(brief_and_end(&office, &ada, again, true).upgrade.is_some());
        assert_eq!(due(), 0, "the next one that succeeds does it");
        let next = office.tidy(&ada.id).unwrap();
        assert_eq!(next.prompt, "Tidy your skills and notes: you asked for one.");
        assert!(brief_and_end(&office, &ada, next, true).upgrade.is_none(), "once");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn upgrade_tidies_go_one_at_a_time_and_only_when_a_tidy_could_run() {
        let dir = temp_path("tidy-upgrade-stagger");
        let hired = |name: &str, days: i64, auto_tidy: bool| Employee { auto_tidy, hired_at: fixtures::employee().hired_at + chrono::Duration::days(days), ..fixtures::employee_named(name) };
        let (ada, bo, cy, dee) = (hired("Ada", 0, true), hired("Bo", 1, true), hired("Cy", 2, true), hired("Dee", 3, false));
        let office = old_office(&dir, &[&ada, &bo, &cy, &dee], &[]).await;
        office.set_paused(true).unwrap();
        assert_eq!(office.tidy_tick(now()).unwrap(), 0, "a paused office queues none");
        office.set_paused(false).unwrap();
        let usage = lock(&office.0.usage).clone();
        let full = UsageWindow { percent: 95.0, resets_at: None, resets_text: None };
        *lock(&office.0.usage) = UsageLimits { subscription: true, five_hour: Some(full), ..usage.clone() };
        assert_eq!(office.tidy_tick(now()).unwrap(), 0, "nor one with no room for a tidy");
        *lock(&office.0.usage) = usage;

        let mut first = ticked(&office, &ada, now()).expect("three are due and one tick queues one");
        assert_eq!(office.tidy_tick(now()).unwrap(), 0, "none while it is queued");
        first.state = RunState::Running;
        first.started_at = Some(now());
        office.db().save_run(&first).unwrap();
        assert_eq!(office.tidy_tick(now()).unwrap(), 0, "nor while it runs");
        first.state = RunState::Succeeded;
        first.proposed = Some("Split the long café skill in two.".into());
        office.review_tidy(&mut first, Handed::default());
        office.db().save_run(&first).unwrap();

        let second = ticked(&office, &bo, now()).expect("after it ends, the next is queued, though its proposal still waits for you");
        assert_eq!(second.prompt, format!("Tidy your skills and notes: {}", UPGRADE));
        brief_and_end(&office, &bo, second, false);
        let third = ticked(&office, &cy, now()).expect("a failed one holds nobody up");
        brief_and_end(&office, &cy, third, true);
        assert_eq!(office.tidy_tick(now()).unwrap(), 0, "auto tidy off queues none, and Bo waits for his usual pace");
        assert!(office.db().tidy_runs(&dee.id).unwrap().is_empty());

        let manual = office.tidy(&dee.id).unwrap();
        assert_eq!(manual.prompt, format!("Tidy your skills and notes: {}", UPGRADE));
        assert!(brief_and_end(&office, &dee, manual, true).upgrade.is_some(), "her next tidy by hand carries it");
        let u = office.db().upgrades().unwrap();
        assert_eq!([&ada, &bo, &cy, &dee].map(|e| u.of(&e.id).len()), [0, 1, 0, 0]);
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }
}
