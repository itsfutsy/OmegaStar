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
        // What you taught that no finished tidy was handed yet, oldest first: what does not fit waits for the next.
        let mut taught = if approved { vec![] } else { db.unreviewed(&e.id, last.as_ref().map(|r| r.created_at))? };
        let told = taught.len();
        taught.truncate(tidy::TAUGHT_LIMIT);
        drop(db);
        if let Some(a) = lock(&self.0.active).get_mut(&run.id) {
            a.taught_through = taught.last().map(|(at, _)| *at);
        }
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
        Ok(Some(claude::TidyBrief { findings, taught, told, restructure, upgrade, page, page_changes }))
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
    /// condition yet, and only when they are autonomous, since a condition runs for nobody else.
    fn routines_for_a_condition(&self, e: &Employee) -> Result<Vec<Schedule>> {
        if e.clearance != Clearance::Autonomous {
            return Ok(vec![]);
        }
        let mine = self.db().schedules(&e.id)?;
        Ok(mine.into_iter().filter(|s| s.employee_id == e.id && s.enabled && !s.review && s.condition.is_none() && crate::upgrade::conditional_command(&s.instruction).is_some()).collect())
    }

    /// Whether an upgrade tidy is queued or running anywhere in the office, or one's proposal still waits in your
    /// Inbox: the tick then queues no other, so upgrade tidies go one at a time.
    fn upgrading(&self, employees: &[Employee]) -> Result<bool> {
        let db = self.db();
        for e in employees {
            let upgrade = |r: &Run| matches!(r.kind, RunKind::Tidy { reason, .. } if reason != TidyReason::Approved) && r.prompt.ends_with(UPGRADE);
            let open = |r: &Run| !r.state.is_finished() || (r.state == RunState::Succeeded && r.waiting_plan().is_some() && r.archived_at.is_none());
            if db.tidy_runs(&e.id)?.iter().any(|r| upgrade(r) && open(r)) {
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
    /// `taught_through` was in front of it, so the next tidy starts after that.
    pub(super) fn review_tidy(&self, run: &mut Run, taught_through: Option<Ts>) {
        if !matches!(run.kind, RunKind::Tidy { reason: TidyReason::Approved, .. }) {
            if let Err(e) = self.db().upgraded(&run.employee_id, run.started_at.unwrap_or(run.created_at)) {
                log!("recording that {}'s tidy did their upgrade failed: {e}", run.employee_id);
            }
        }
        if let Some(at) = taught_through {
            if let Err(e) = self.db().reviewed(&run.employee_id, at) {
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
        let mut upgrading = !upgrades.due.is_empty() && self.upgrading(&employees)?;
        for e in employees.into_iter().filter(|e| e.auto_tidy) {
            let (busy, last, taught, backlog) = {
                let db = self.db();
                let runs = db.tidy_runs(&e.id)?;
                let since = runs.iter().find(|r| r.state == RunState::Succeeded).map(|r| r.created_at);
                let taught = db.unreviewed(&e.id, since)?;
                // What the last tidy you did not approve had no room for, once it finished: one that failed is not retried at once.
                let backlog = match runs.iter().find(|r| !matches!(r.kind, RunKind::Tidy { reason: TidyReason::Approved, .. })) {
                    Some(r) if r.state == RunState::Succeeded => taught.iter().filter(|(at, _)| *at < r.started_at.unwrap_or(r.created_at)).count(),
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
                let findings = self.tidy_findings(&e, false)?;
                let sizes = tidy::sizes(&self.employee_dir(&e.id), &e.slug, &findings);
                // A tidy that failed saw nothing through, so its findings still count as new.
                let seen: Vec<String> = match &last {
                    Some(Run { kind: RunKind::Tidy { signature, .. }, state: RunState::Succeeded, .. }) => signature.clone(),
                    _ => vec![],
                };
                let situation =
                    tidy::Situation { now: at, findings: &findings, last: last.as_ref().map(|r| (r.created_at, seen.as_slice())), taught, backlog, slug: &e.slug, sizes: &sizes };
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
        Schedule { id: id.into(), employee_id: e.id.clone(), label: format!("Routine {id}"), cron: "0 9 * * *".into(), instruction: instruction.into(), enabled: true, created_at: None, misfire: Misfire::CatchUp, quiet: true, model: None, effort: None, review: false, active_hours: false, condition: None, next_fire: None }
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
            routine(&kofi, "k1", watch),
        ] {
            office.db().save_schedule(&s, now()).unwrap();
        }
        office.save_company_page("## What we sell\n\n- Garden tools.\n").unwrap();
        assert_eq!(office.tidy_tick(now()).unwrap(), 1, "right away, with no tidy behind them, one at a time");
        let queued = |e: &Employee| office.db().tidy_runs(&e.id).unwrap();
        let mut first = queued(&ada).remove(0);
        assert!(queued(&kofi).is_empty());
        assert_eq!(first.prompt, format!("Tidy your skills and notes: {}", UPGRADE));
        let brief = office.tidy_brief(&first, &ada).unwrap().unwrap();
        assert!(brief.restructure && brief.page == Some(vec![]), "Ada reports to you, so she also tidies the company page");
        let listed: Vec<String> = brief.upgrade.expect("and the new checks in the same tidy").into_iter().map(|s| s.id).collect();
        assert_eq!(listed, vec!["a1"], "her own enabled routine of that shape with no condition yet, not a plain one, a conditioned, a disabled or a colleague's");
        assert_eq!(office.tidy_tick(now()).unwrap(), 0, "Kofi waits while Ada's upgrade tidy is queued");

        first.state = RunState::Succeeded;
        office.review_tidy(&mut first, None);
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
        office.save_company_page("## What we sell\n\n- Garden tools (Ada, 4 and 5 Nov 2026)\n").unwrap();
        assert_eq!(office.tidy_brief(&first, &ada).unwrap().unwrap().page.map(|f| f.len()), Some(1), "until it reads as history");

        // That tidy put the page to you and you said No: the next tidy leaves it until the page has something new.
        first.kind = RunKind::Tidy { reason: TidyReason::Auto, signature: tidy::signature(&office.company_page().unwrap().findings), plan: None };
        office.db().save_run(&first).unwrap();
        let next = Run::new(&ada.id, RunKind::Tidy { reason: TidyReason::Auto, signature: vec![], plan: None }, "Tidy your skills.".into(), now());
        assert!(office.tidy_brief(&next, &ada).unwrap().unwrap().page.is_none(), "a page change you turned down is not proposed again");
        office.save_company_page("## What we sell\n\n- Garden tools (Ada, 4 and 5 Nov 2026)\n- Seeds (Ada, 6 and 9 Nov 2026)\n").unwrap();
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
        let page = |text: &str| office.save_company_page(&format!("# Company page\n\n## What we sell\n\n{text}")).unwrap();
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
        brief_and_end(office, e, tidy, succeeds).taught.into_iter().map(|(_, t)| t).collect()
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
            office.review_tidy(&mut tidy, a.taught_through);
        }
        office.db().save_run(&tidy).unwrap();
        brief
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
        let mut handed: Vec<String> = brief.taught.into_iter().map(|(_, t)| t).collect();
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
        office.review_tidy(&mut first, None);
        office.db().save_run(&first).unwrap();
        assert_eq!(office.tidy_tick(now()).unwrap(), 0, "nor while its proposal waits for you");
        first.archived_at = Some(now());
        office.db().save_run(&first).unwrap();

        let second = ticked(&office, &bo, now()).expect("after it ends, the next is queued");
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
