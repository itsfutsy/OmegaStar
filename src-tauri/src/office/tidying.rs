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

/// Why a tidy that rewrites an employee's skills as how things are now was queued.
const RESTRUCTURE: &str = "OmegaStar now keeps skills as how things are now, so this tidy rewrites yours that way.";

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
        drop(db);
        let taught = self.to_hand(run, &e.id, said)?;
        if let Some(a) = lock(&self.0.active).get_mut(&run.id) {
            a.handed = handed;
        }
        let restructure = !approved && self.restructure_due(&e.id)?;
        // The page's findings the last tidy already saw were put to you then, so a change you turned down is not
        // proposed again until the page has something new.
        let seen = match last.map(|r| r.kind) {
            Some(RunKind::Tidy { signature, .. }) => signature,
            _ => vec![],
        };
        let page = match self.page_to_tidy(e)? {
            Some(found) if !approved && (restructure || tidy::signature(&found).iter().any(|k| !seen.contains(k))) => Some(found),
            _ => None,
        };
        let page_changes = if approved { None } else { self.page_changes(run, &e.id)? };
        Ok(Some(claude::TidyBrief { findings, taught, told, restructure, page, page_changes }))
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

    /// Whether `employee_id` is still due the tidy that rewrites their skills as how things are now.
    fn restructure_due(&self, employee_id: &str) -> Result<bool> {
        Ok(self.db().restructure_due()?.1.iter().any(|id| id == employee_id))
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

    /// A finished tidy goes to your Inbox only when it proposes changes that need your OK. Everything else it
    /// did is in the Archive, and every change can be reverted. It also rewrote the employee's skills as how things
    /// are now, unless it was an approved one, which only makes the changes you approved. What you said up to
    /// `handed` was in front of it, so the next tidy starts after that.
    pub(super) fn review_tidy(&self, run: &mut Run, handed: Handed) {
        if !matches!(run.kind, RunKind::Tidy { reason: TidyReason::Approved, .. }) {
            if let Err(e) = self.db().restructured(&run.employee_id) {
                log!("recording that {}'s skills were restructured failed: {e}", run.employee_id);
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
        let why = if self.restructure_due(employee_id)? { RESTRUCTURE } else { "you asked for one" };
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
    /// comes first: nobody is tidied while busy, or while the plan's windows are nearly full.
    pub fn tidy_tick(&self, at: Ts) -> Result<usize> {
        if self.db().settings()?.map(|s| s.paused).unwrap_or(false) || !tidy::room_for_a_tidy(&lock(&self.0.usage)) {
            return Ok(0);
        }
        let mut queued = 0;
        let employees = self.db().employees()?;
        let (restructure_since, restructure) = self.db().restructure_due()?;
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
            if busy {
                continue;
            }
            // Their first tidy since restructures came due skips the wait. One that failed leaves the next to the usual pace.
            let why = if restructure.contains(&e.id) && last.as_ref().is_none_or(|r| r.created_at < restructure_since) {
                Some(RESTRUCTURE.to_string())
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
                tidy::due(&situation)
            };
            if let Some(why) = why {
                match self.enqueue_tidy(&e.id, TidyReason::Auto, &why, None) {
                    Ok(_) => queued += 1,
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

    #[tokio::test]
    async fn everyone_hired_before_is_tidied_into_the_current_form_once() {
        let dir = temp_path("tidy-restructure");
        let ada = Employee { auto_tidy: true, ..fixtures::employee() };
        let kofi = Employee { auto_tidy: true, manager_id: Some(ada.id.clone()), hired_at: ada.hired_at + chrono::Duration::days(1), ..fixtures::employee_named("Kofi") };
        fs::create_dir_all(&dir).unwrap();
        {
            let db = Store::open(&dir.join("office.db")).unwrap();
            db.save_employee(&ada).unwrap();
            db.save_employee(&kofi).unwrap();
            db.set_held_until(Some(now() + chrono::Duration::hours(1))).unwrap();
        }
        // As an office from an older build: its employees, and no restructure marked yet.
        rusqlite::Connection::open(dir.join("office.db")).unwrap().execute("DELETE FROM meta WHERE key = 'restructure_due'", []).unwrap();
        let office = open_office(&dir).await;
        office.save_company_page("## What we sell\n\n- Garden tools.\n").unwrap();
        assert_eq!(office.tidy_tick(now()).unwrap(), 2, "right away, with no tidy behind them");
        let queued = |e: &Employee| office.db().tidy_runs(&e.id).unwrap().remove(0);
        let (mut first, second) = (queued(&ada), queued(&kofi));
        assert_eq!(first.prompt, format!("Tidy your skills and notes: {}", RESTRUCTURE));
        let brief = office.tidy_brief(&first, &ada).unwrap().unwrap();
        assert!(brief.restructure && brief.page == Some(vec![]), "Ada reports to you, so she also tidies the company page");
        let theirs = office.tidy_brief(&second, &kofi).unwrap().unwrap();
        assert!(theirs.restructure && theirs.page.is_none());

        first.state = RunState::Succeeded;
        office.review_tidy(&mut first, Handed::default());
        assert!(!office.tidy_brief(&first, &ada).unwrap().unwrap().restructure, "done once it succeeds");
        assert!(office.tidy_brief(&first, &ada).unwrap().unwrap().page.is_none(), "a page with nothing to tidy waits");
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
}
