//! OmegaStar's own looks for what employees wait for (`wait_for`): now and then, spaced like a reply check, a short
//! read-only run of the wait's owner looks where its how says, and ends the wait when it has turned up.

use super::*;

/// Who an arrival names when OmegaStar's own look found it.
const LOOKER: &str = "OmegaStar";

/// A wait OmegaStar may look for at `at`: nothing has turned up for it, its owner left looks on, and its date has not come.
pub(super) fn lookable(c: &Check, at: Ts) -> bool {
    c.waiting() && c.wait.as_ref().is_some_and(|w| w.look) && c.due_at > at
}

/// Whether wait `c` is due a look at `at`: spaced from its last look as a reply check is from its last check, and
/// further out after each look in a row that failed.
fn look_due(c: &Check, at: Ts, s: &WatchSettings, tz: &chrono_tz::Tz) -> bool {
    lookable(c, at) && c.wait.as_ref().is_some_and(|w| at >= watch::next_check_at(c.created_at, w.looked_at, w.failures, false, s, tz))
}

/// What a look is given as its first message: the wait it looks for, in its owner's words.
fn look_brief(c: &Check, tz: &chrono_tz::Tz) -> String {
    format!("Your wait (id `{}`), set {}:\n\nWaiting for: {}\nHow: {}", c.id, claude::office_time(c.created_at, tz), c.what, c.how)
}

impl Office {
    /// Queues a look for each wait whose next look has come by `at`, under the store lock. `watch_tick` calls it only when
    /// a model may run (business hours, room in the usage limits). One look at a time per wait, and none for an owner with
    /// a run going (`busy`), so a look never races its owner's own work.
    pub(super) fn queue_looks(db: &Store, busy: &HashSet<String>, s: &WatchSettings, tz: &chrono_tz::Tz, at: Ts) -> Result<Vec<Run>> {
        let mut runs = vec![];
        for mut c in db.open_waits()? {
            if !look_due(&c, at, s, tz) || busy.contains(&c.employee_id) || db.looking_for(&c.id)? || db.employee(&c.employee_id)?.is_none() {
                continue;
            }
            if let Some(w) = c.wait.as_mut() {
                w.looked_at = Some(at);
            }
            let run = Run::new(&c.employee_id, RunKind::WaitLook { check_id: c.id.clone() }, look_brief(&c, tz), at);
            db.insert_run(&run, &run.id)?;
            db.save_check(&c)?;
            runs.push(run);
        }
        Ok(runs)
    }

    /// `look_result`: what a look OmegaStar started found for its own wait, recorded once per run. Found ends the wait as
    /// `arrived` does, by OmegaStar, so its owner gets it in one run of its own; not yet changes nothing but the look's
    /// count of failures in a row.
    pub fn look_result_tool(&self, caller_run: &str, args: &Value) -> Result<Value> {
        let text = |k: &str| args.get(k).and_then(|v| v.as_str()).map(str::trim).unwrap_or("").to_string();
        let RunKind::WaitLook { check_id } = self.run(caller_run)?.kind else {
            return Err(AppError::invalid("look_result is only for a look that OmegaStar started for one of your waits"));
        };
        let found = match text("verdict").as_str() {
            "found" if text("found").is_empty() => {
                return Err(AppError::invalid("found is required: who it is from, its subject or title, when it came, its message id or link, and the gist"))
            }
            "found" => Some(text("found")),
            "notYet" => None,
            _ => return Err(AppError::invalid("verdict must be found or notYet")),
        };
        let note = self.record_verdict(caller_run, |db| {
            let Some(mut c) = db.check(&check_id)?.filter(Check::waiting) else {
                return Ok("Nothing changed: the wait was already handed over or closed. Send nothing; end now with one line.");
            };
            let note = match found {
                Some(found) => {
                    c.arrive(Arrival { at: now(), by: LOOKER.into(), found });
                    "Recorded. The wait comes back to you now in a run of its own, with what you found: do none of it here. End now with one line."
                }
                None => {
                    if let Some(w) = c.wait.as_mut() {
                        w.failures = 0;
                    }
                    "Recorded: not there yet. OmegaStar looks again later. End now with one line."
                }
            };
            db.save_check(&c)?;
            Ok(note)
        })?;
        self.sink().org_changed();
        Ok(json!({ "note": note }))
    }

    /// Refuses `tool` in a look OmegaStar started when it would hand over, close, move or set a check: a look records
    /// what it saw only with `look_result`, so a find always reaches the wait's owner, as a reply check records only
    /// with `check_result`.
    pub fn refuse_in_look(&self, run_id: &str, tool: &str) -> Result<()> {
        if ["arrived", "check_done", "check_later", "wait_for"].contains(&tool) && matches!(self.run(run_id)?.kind, RunKind::WaitLook { .. }) {
            return Err(AppError::invalid(format!("{tool} is not for a look: record what you saw with look_result, found or notYet")));
        }
        Ok(())
    }

    /// A look that ended without recording what it found counts as a failed one: the next look backs off.
    pub(super) fn look_missed(&self, check_id: &str) -> Result<()> {
        let db = self.db();
        let Some(mut c) = db.check(check_id)?.filter(Check::waiting) else { return Ok(()) };
        if let Some(w) = c.wait.as_mut() {
            w.failures += 1;
        }
        db.save_check(&c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{acme, employee_named, open_office, saved_run, temp_dir};

    const SUPPLIER: &str = "Reply from the supplier Northwind to our quote request of 3 March, to the support inbox";
    const HOW: &str = "Search the support inbox for Northwind; if nothing came, email them again";
    const FOUND: &str = "Northwind replied on 4 March, subject 'Re: Quote request', message id <q-7@northwind.example>: they can ship in two weeks.";

    /// `hour` o'clock UTC on Monday 1 March 2027, `days` later.
    fn monday(days: i64, hour: i64) -> Ts {
        "2027-03-01T00:00:00Z".parse::<Ts>().unwrap() + chrono::Duration::days(days) + chrono::Duration::hours(hour)
    }

    /// An office on UTC holding `employees`, where nothing starts, and its folder. `sandbox`: a test copy.
    async fn office_with(employees: &[&Employee], sandbox: bool) -> (Office, PathBuf) {
        let dir = temp_dir("looks");
        {
            let db = Store::open(&dir.join("office.db")).unwrap();
            db.set_company(&acme()).unwrap();
            for e in employees {
                db.save_employee(e).unwrap();
            }
            db.set_held_until(Some(now() + chrono::Duration::days(1))).unwrap();
            db.set_settings(&AppSettings { time_zone: Some("UTC".into()), ..AppSettings::default() }).unwrap();
        }
        if sandbox {
            fs::write(dir.join(crate::sandbox::MARKER), "").unwrap();
        }
        (open_office(&dir).await, dir)
    }

    /// An open wait of `employee_id`'s for `what`, set at `set` and due `days` later, as `wait_for` saves it.
    fn wait(employee_id: &str, what: &str, set: Ts, days: i64) -> Check {
        Check {
            id: uuid::Uuid::new_v4().to_string(),
            employee_id: employee_id.into(),
            what: what.into(),
            how: HOW.into(),
            due_at: set + chrono::Duration::days(days),
            state: CheckState::Open,
            created_at: set,
            run_id: None,
            closed_at: None,
            result: None,
            pr: None,
            wait: Some(Wait::default()),
            work: None,
        }
    }

    /// Saves each of `checks`.
    fn save(office: &Office, checks: &[&Check]) {
        for c in checks {
            office.db().save_check(c).unwrap();
        }
    }

    /// The looks queued or running for `e`.
    fn looks(office: &Office, e: &Employee) -> Vec<Run> {
        office.db().active_runs_of(&e.id).unwrap().into_iter().filter(|r| matches!(r.kind, RunKind::WaitLook { .. })).collect()
    }

    /// Marks `run` as working, so it may record what it found.
    fn working(office: &Office, run: &Run) {
        lock(&office.0.active).insert(run.id.clone(), Active { token: "t".into(), employee_id: run.employee_id.clone(), ..Default::default() });
    }

    /// Saves `run` in `state`, ended now when that is a finished one.
    fn set_state(office: &Office, run: &Run, state: RunState) {
        let ended_at = state.is_finished().then(now);
        office.db().save_run(&Run { state, ended_at, ..run.clone() }).unwrap();
    }

    #[tokio::test]
    async fn a_look_starts_in_working_hours_once_its_time_comes_and_one_at_a_time() {
        let ada = employee_named("Ada");
        let (office, dir) = office_with(&[&ada], false).await;
        let w = wait(&ada.id, SUPPLIER, monday(0, 9), 14);
        save(&office, &[&w]);

        for (at, why) in [(monday(0, 9) + chrono::Duration::minutes(59), "not an hour yet"), (monday(0, 18), "after hours"), (monday(5, 11), "on Saturday")] {
            office.watch_tick(at).await.unwrap();
            assert!(looks(&office, &ada).is_empty(), "{why}");
        }
        office.watch_tick(monday(7, 9)).await.unwrap();
        let queued = looks(&office, &ada);
        assert_eq!(queued.len(), 1, "{queued:?}");
        assert_eq!(queued[0].kind, RunKind::WaitLook { check_id: w.id.clone() });
        assert_eq!(queued[0].prompt, format!("Your wait (id `{}`), set Mon 1 Mar 9:00 am:\n\nWaiting for: {SUPPLIER}\nHow: {HOW}", w.id));

        for state in [RunState::Queued, RunState::Running] {
            set_state(&office, &queued[0], state);
            office.watch_tick(monday(8, 9)).await.unwrap();
            assert_eq!(looks(&office, &ada).len(), 1, "none beside a look {state:?}, though the next one is due");
        }
        set_state(&office, &queued[0], RunState::Succeeded);
        office.watch_tick(monday(7, 16)).await.unwrap();
        assert!(looks(&office, &ada).is_empty(), "a week in, the next look is eight hours on, kept to working hours");
        office.watch_tick(monday(8, 9)).await.unwrap();
        assert_eq!(looks(&office, &ada).len(), 1);

        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn no_look_starts_while_paused_near_the_usage_limits_or_in_a_sandbox() {
        let ada = employee_named("Ada");
        let (office, dir) = office_with(&[&ada], false).await;
        save(&office, &[&wait(&ada.id, SUPPLIER, monday(0, 9), 14)]);
        let due = monday(0, 11);

        let pause = |paused: bool| {
            let s = AppSettings { paused, ..office.settings().unwrap() };
            office.db().set_settings(&s).unwrap();
        };
        pause(true);
        office.watch_tick(due).await.unwrap();
        assert!(looks(&office, &ada).is_empty(), "paused");
        pause(false);
        {
            let mut usage = lock(&office.0.usage);
            usage.subscription = true;
            usage.five_hour = Some(UsageWindow { percent: 90.0, resets_at: None, resets_text: None });
        }
        office.watch_tick(due).await.unwrap();
        assert!(looks(&office, &ada).is_empty(), "near the usage limits");
        lock(&office.0.usage).five_hour = None;
        office.watch_tick(due).await.unwrap();
        assert_eq!(looks(&office, &ada).len(), 1, "and once there is room");

        let (sandbox, sandbox_dir) = office_with(&[&ada], true).await;
        save(&sandbox, &[&wait(&ada.id, SUPPLIER, monday(0, 9), 14)]);
        sandbox.watch_tick(due).await.unwrap();
        assert!(looks(&sandbox, &ada).is_empty(), "a sandbox");

        drop((office, sandbox));
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&sandbox_dir);
    }

    #[tokio::test]
    async fn only_a_wait_still_open_with_looks_on_before_its_date_is_looked_for_and_never_while_its_owner_works() {
        let (ada, bo) = (employee_named("Ada"), employee_named("Bo"));
        let (office, dir) = office_with(&[&ada, &bo], false).await;
        let set = monday(0, 9);
        let open = wait(&ada.id, SUPPLIER, set, 14);
        let arrival = Arrival { at: set, by: "Bo".into(), found: FOUND.into() };
        let arrived = Check { wait: Some(Wait { arrived: Some(arrival), ..Wait::default() }), ..wait(&ada.id, "Did the directory listing go live?", set, 14) };
        let closed = Check { state: CheckState::Done, ..wait(&ada.id, "Did the store review come back?", set, 14) };
        let dated = wait(&ada.id, "Did the trade magazine publish our piece?", monday(-2, 10), 2);
        let off = Check { wait: Some(Wait { look: false, ..Wait::default() }), ..wait(&ada.id, "Did the partner sign the agreement?", set, 14) };
        let plain = Check { wait: None, ..wait(&ada.id, "Did the fix hold?", set, 14) };
        let bos = wait(&bo.id, SUPPLIER, set, 14);
        save(&office, &[&open, &arrived, &closed, &dated, &off, &plain, &bos]);
        let task = saved_run(&office.db(), &bo, RunKind::Manual, "Count the stock.", RunState::Running, 0, None);

        office.watch_tick(monday(0, 11)).await.unwrap();
        let looked = |e: &Employee| looks(&office, e).into_iter().map(|r| r.kind).collect::<Vec<_>>();
        assert_eq!(looked(&ada), vec![RunKind::WaitLook { check_id: open.id.clone() }]);
        assert!(looked(&bo).is_empty(), "Bo is working");
        set_state(&office, &task, RunState::Succeeded);
        office.watch_tick(monday(0, 11)).await.unwrap();
        assert_eq!(looked(&bo), vec![RunKind::WaitLook { check_id: bos.id.clone() }]);

        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_look_that_finds_it_hands_the_wait_to_its_owner_in_exactly_one_run() {
        let ada = employee_named("Ada");
        let (office, dir) = office_with(&[&ada], false).await;
        let w = wait(&ada.id, SUPPLIER, monday(0, 9), 14);
        save(&office, &[&w]);
        office.watch_tick(monday(0, 10)).await.unwrap();
        let look = looks(&office, &ada).remove(0);
        working(&office, &look);

        let before = now();
        let found = office.look_result_tool(&look.id, &json!({ "verdict": "found", "found": FOUND })).unwrap();
        let after = now();
        assert_eq!(found["note"], "Recorded. The wait comes back to you now in a run of its own, with what you found: do none of it here. End now with one line.");
        let stored = office.db().check(&w.id).unwrap().unwrap();
        let arrival = stored.wait.clone().unwrap().arrived.unwrap();
        assert_eq!((arrival.by.as_str(), arrival.found.as_str(), stored.due_at), ("OmegaStar", FOUND, arrival.at));
        assert!(arrival.at >= before && arrival.at <= after);
        let again = office.look_result_tool(&look.id, &json!({ "verdict": "notYet" })).unwrap_err();
        assert_eq!(again.message, "you already recorded what you found in this run");

        set_state(&office, &look, RunState::Succeeded);
        office.tick(now()).unwrap();
        office.tick(now()).unwrap();
        let runs = office.db().active_runs_of(&ada.id).unwrap();
        assert_eq!(runs.len(), 1, "{runs:?}");
        assert_eq!(runs[0].check_id(), Some(w.id.as_str()));
        assert!(runs[0].prompt.starts_with("What you were waiting for has turned up: OmegaStar saw it on "), "{}", runs[0].prompt);
        assert!(runs[0].prompt.contains(&format!("What they found: {FOUND}\n")), "{}", runs[0].prompt);
        office.watch_tick(monday(1, 12)).await.unwrap();
        assert!(looks(&office, &ada).is_empty(), "nothing more to look for");

        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_failed_verdict_can_be_retried_once() {
        let ada = employee_named("Ada");
        let (office, dir) = office_with(&[&ada], false).await;
        save(&office, &[&wait(&ada.id, SUPPLIER, monday(0, 9), 14)]);
        office.watch_tick(monday(0, 10)).await.unwrap();
        let look = looks(&office, &ada).remove(0);
        working(&office, &look);
        let conn = rusqlite::Connection::open(dir.join("office.db")).unwrap();
        conn.execute_batch("CREATE TRIGGER fail_check BEFORE INSERT ON checks BEGIN SELECT RAISE(ABORT,'test failure'); END;").unwrap();
        let args = json!({ "verdict": "notYet" });
        assert!(office.look_result_tool(&look.id, &args).is_err());
        conn.execute_batch("DROP TRIGGER fail_check").unwrap();
        office.look_result_tool(&look.id, &args).unwrap();
        assert!(office.look_result_tool(&look.id, &args).is_err());
        drop(conn);
        drop(office);
        let _ = fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_look_that_finds_nothing_yet_changes_nothing_but_when_the_next_look_comes() {
        let ada = employee_named("Ada");
        let (office, dir) = office_with(&[&ada], false).await;
        save(&office, &[&wait(&ada.id, SUPPLIER, monday(0, 9), 14)]);
        office.watch_tick(monday(0, 10)).await.unwrap();
        let look = looks(&office, &ada).remove(0);
        let RunKind::WaitLook { check_id } = &look.kind else { unreachable!() };
        let mut missed = office.db().check(check_id).unwrap().unwrap();
        missed.wait.as_mut().unwrap().failures = 2;
        save(&office, &[&missed]);
        working(&office, &look);

        let res = office.look_result_tool(&look.id, &json!({ "verdict": "notYet" })).unwrap();
        assert_eq!(res["note"], "Recorded: not there yet. OmegaStar looks again later. End now with one line.");
        let stored = office.db().check(check_id).unwrap().unwrap();
        assert_eq!(stored, Check { wait: Some(Wait { failures: 0, ..missed.wait.clone().unwrap() }), ..missed.clone() });

        set_state(&office, &look, RunState::Succeeded);
        office.tick(now()).unwrap();
        assert!(office.db().active_runs_of(&ada.id).unwrap().is_empty(), "nothing comes to Ada");
        office.watch_tick(monday(0, 10) + chrono::Duration::minutes(59)).await.unwrap();
        assert!(looks(&office, &ada).is_empty());
        office.watch_tick(monday(0, 11)).await.unwrap();
        assert_eq!(looks(&office, &ada).len(), 1, "an hour on, as if no look had failed");

        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_queued_look_is_dropped_once_its_wait_turns_up_or_its_looks_are_turned_off() {
        let (ada, bo) = (employee_named("Ada"), employee_named("Bo"));
        let (office, dir) = office_with(&[&ada, &bo], false).await;
        let (supplier, listing) = (wait(&ada.id, SUPPLIER, monday(0, 9), 14), wait(&ada.id, "Did the directory listing go live?", monday(0, 9), 14));
        save(&office, &[&supplier, &listing]);
        office.watch_tick(monday(0, 10)).await.unwrap();
        let queued = looks(&office, &ada);
        assert_eq!(queued.len(), 2, "{queued:?}");

        office.arrived_tool(&bo, &supplier.id, FOUND).unwrap();
        office.wait_for_tool("run-1", &ada, &json!({ "waitingFor": listing.what, "how": HOW, "inDays": 10, "look": false })).unwrap();
        office.pump();
        for look in &queued {
            let dropped = office.run(&look.id).unwrap();
            assert_eq!((dropped.state, dropped.error.as_deref()), (RunState::Cancelled, Some("No longer needed: the wait turned up, closed or reached its date.")));
        }

        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn look_result_is_refused_outside_a_look_of_its_own_and_once_it_is_over() {
        let ada = employee_named("Ada");
        let (office, dir) = office_with(&[&ada], false).await;
        let w = wait(&ada.id, SUPPLIER, monday(0, 9), 14);
        save(&office, &[&w]);
        let task = saved_run(&office.db(), &ada, RunKind::Manual, "Count the stock.", RunState::Running, 0, None);
        working(&office, &task);
        let err = office.look_result_tool(&task.id, &json!({ "verdict": "found", "found": FOUND })).unwrap_err();
        assert_eq!(err.message, "look_result is only for a look that OmegaStar started for one of your waits");

        set_state(&office, &task, RunState::Succeeded);
        office.watch_tick(monday(0, 10)).await.unwrap();
        let look = looks(&office, &ada).remove(0);
        let queued = office.db().check(&w.id).unwrap().unwrap();
        assert_eq!(office.look_result_tool(&look.id, &json!({ "verdict": "notYet" })).unwrap_err().message, "this run has ended");
        working(&office, &look);
        for (args, error) in [
            (json!({ "verdict": "maybe" }), "verdict must be found or notYet"),
            (json!({ "verdict": "found", "found": "  " }), "found is required: who it is from, its subject or title, when it came, its message id or link, and the gist"),
        ] {
            assert_eq!(office.look_result_tool(&look.id, &args).unwrap_err().message, error);
        }
        for tool in ["arrived", "check_done", "check_later", "wait_for"] {
            assert_eq!(office.refuse_in_look(&look.id, tool).unwrap_err().message, format!("{tool} is not for a look: record what you saw with look_result, found or notYet"));
            assert!(office.refuse_in_look(&task.id, tool).is_ok(), "{tool} outside a look");
        }
        assert!(office.refuse_in_look(&look.id, "my_checks").is_ok());
        assert_eq!(office.db().check(&w.id).unwrap().unwrap(), queued, "nothing recorded");
        assert!(office.look_result_tool(&look.id, &json!({ "verdict": "notYet" })).is_ok(), "a mistake does not use up its one result");

        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }
}
