//! Employees and their schedules, people, and hire proposals.

use super::*;

impl Store {
    // ---- employees ----

    pub fn employees(&self) -> Result<Vec<Employee>> {
        let mut st = self.conn.prepare("SELECT data FROM employees WHERE departed_at IS NULL")?;
        let mut v: Vec<Employee> = readable("employees", st.query_map([], |r| from_row(r, 0))?)?;
        v.sort_by_key(|e| e.hired_at);
        Ok(v)
    }

    pub fn employee(&self, id: &str) -> Result<Option<Employee>> {
        Ok(self.conn.query_row("SELECT data FROM employees WHERE id = ? AND departed_at IS NULL", [id], |r| from_row(r, 0)).optional()?)
    }

    /// Every slug ever used, departed employees included (the column is UNIQUE).
    pub fn slugs(&self) -> Result<Vec<String>> {
        let mut st = self.conn.prepare("SELECT slug FROM employees")?;
        let v = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(v)
    }

    pub fn save_employee(&self, e: &Employee) -> Result<()> {
        self.conn.execute(
            "INSERT INTO employees(id, slug, data) VALUES (?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET data = ?3",
            params![e.id, e.slug, to_json(e)?],
        )?;
        Ok(())
    }

    pub fn depart_employee(&self, id: &str, at: Ts) -> Result<()> {
        self.conn.execute("UPDATE employees SET departed_at = ? WHERE id = ?", params![ms(at), id])?;
        Ok(())
    }

    // ---- people ----

    pub fn people(&self) -> Result<Vec<Person>> {
        let mut st = self.conn.prepare("SELECT data FROM people WHERE removed_at IS NULL")?;
        let mut v: Vec<Person> = readable("people", st.query_map([], |r| from_row(r, 0))?)?;
        v.sort_by_key(|p| p.added_at);
        Ok(v)
    }

    pub fn person(&self, id: &str) -> Result<Option<Person>> {
        Ok(self
            .conn
            .query_row("SELECT data FROM people WHERE id = ? AND removed_at IS NULL", [id], |r| from_row(r, 0))
            .optional()?)
    }

    pub fn save_person(&self, p: &Person) -> Result<()> {
        self.conn.execute(
            "INSERT INTO people(id, data) VALUES (?1, ?2) ON CONFLICT(id) DO UPDATE SET data = ?2",
            params![p.id, to_json(p)?],
        )?;
        Ok(())
    }

    pub fn remove_person(&self, id: &str, at: Ts) -> Result<()> {
        self.conn.execute("UPDATE people SET removed_at = ? WHERE id = ?", params![ms(at), id])?;
        Ok(())
    }

    // ---- schedules ----

    fn schedules_where(&self, clause: &str, p: &[&dyn rusqlite::ToSql]) -> Result<Vec<(Schedule, Ts)>> {
        let mut st = self.conn.prepare(&format!("SELECT data, last_slot FROM schedules {clause}"))?;
        let rows = st.query_map(p, |r| {
            let s: Schedule = from_row(r, 0)?;
            let last: i64 = r.get(1)?;
            Ok((s, Ts::from_timestamp_millis(last).unwrap_or_default()))
        })?;
        let v = readable("schedules", rows)?;
        Ok(v)
    }

    /// Schedules with the slot they last fired (or were anchored) at.
    pub fn all_schedules(&self) -> Result<Vec<(Schedule, Ts)>> {
        self.schedules_where("", &[])
    }

    pub fn schedules(&self, employee_id: &str) -> Result<Vec<Schedule>> {
        Ok(self.schedules_where("WHERE employee_id = ?", &[&employee_id])?.into_iter().map(|(s, _)| s).collect())
    }

    pub fn schedule(&self, id: &str) -> Result<Option<(Schedule, Ts)>> {
        Ok(self.schedules_where("WHERE id = ?", &[&id])?.into_iter().next())
    }

    /// Saves `s` without what its condition came to, which lives in its own table (`record_condition`).
    pub fn save_schedule(&self, s: &Schedule, last_slot: Ts) -> Result<()> {
        let row = Schedule { condition_log: None, ..s.clone() };
        self.conn.execute(
            "INSERT INTO schedules(id, employee_id, last_slot, data) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(id) DO UPDATE SET employee_id = ?2, last_slot = ?3, data = ?4",
            params![s.id, s.employee_id, ms(last_slot), to_json(&row)?],
        )?;
        Ok(())
    }

    pub fn set_last_slot(&self, schedule_id: &str, slot: Ts) -> Result<()> {
        self.conn.execute("UPDATE schedules SET last_slot = ? WHERE id = ?", params![ms(slot), schedule_id])?;
        Ok(())
    }

    /// A new office time zone anchors all routines at the same instant.
    pub fn reset_schedule_slots(&self, at: Ts) -> Result<()> {
        self.conn.execute("UPDATE schedules SET last_slot = ?", [ms(at)])?;
        Ok(())
    }

    /// Puts the last slot of `schedule_id` back to `last` while it is still `slot`, so a slot whose run could not be
    /// made is due again. An edit or a later slot saved since stands.
    pub fn unspend_slot(&self, schedule_id: &str, slot: Ts, last: Ts) -> Result<()> {
        self.conn.execute("UPDATE schedules SET last_slot = ?1 WHERE id = ?2 AND last_slot = ?3", params![ms(last), schedule_id, ms(slot)])?;
        Ok(())
    }

    /// Deletes routine `id` and what its condition came to.
    pub fn delete_schedule(&self, id: &str) -> Result<()> {
        self.tx(|| {
            self.forget_condition(id)?;
            self.conn.execute("DELETE FROM schedules WHERE id = ?", [id])?;
            Ok(())
        })
    }

    /// Deletes every routine of `employee_id` and what their conditions came to.
    pub fn delete_schedules_of(&self, employee_id: &str) -> Result<()> {
        self.tx(|| {
            self.conn.execute(
                "DELETE FROM condition_results WHERE schedule_id IN (SELECT id FROM schedules WHERE employee_id = ?)",
                [employee_id],
            )?;
            self.conn.execute(
                "DELETE FROM meta WHERE key IN (SELECT 'pending_poll/' || id FROM schedules WHERE employee_id = ?)",
                [employee_id],
            )?;
            self.conn.execute("DELETE FROM schedules WHERE employee_id = ?", [employee_id])?;
            Ok(())
        })
    }

    /// Adds what `condition` came to at `at` to its routine's record in one statement, so settles racing on any
    /// connection all count, unless the routine was deleted, turned off or given another condition meanwhile. A record
    /// kept for another condition starts again. Returns whether it was recorded.
    pub fn record_condition(&self, schedule_id: &str, condition: &str, at: Ts, outcome: ConditionOutcome, failure: Option<&str>) -> Result<bool> {
        let n = self.conn.execute(
            "INSERT INTO condition_results(schedule_id, condition, last_at, last_outcome, last_failure, saved, failures)
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7 WHERE EXISTS (
               SELECT 1 FROM schedules WHERE id = ?1 AND json_valid(data)
                 AND json_extract(data, '$.enabled') = 1 AND json_extract(data, '$.condition') = ?2)
             ON CONFLICT(schedule_id) DO UPDATE SET
               saved = CASE WHEN condition = excluded.condition THEN saved + excluded.saved ELSE excluded.saved END,
               failures = CASE WHEN condition = excluded.condition THEN failures + excluded.failures ELSE excluded.failures END,
               last_failure = CASE WHEN condition = excluded.condition AND excluded.last_failure IS NULL THEN last_failure
                                   ELSE excluded.last_failure END,
               condition = excluded.condition, last_at = excluded.last_at, last_outcome = excluded.last_outcome",
            params![
                schedule_id,
                condition,
                ms(at),
                outcome.as_str(),
                failure,
                i64::from(outcome == ConditionOutcome::Nothing),
                i64::from(outcome == ConditionOutcome::Failed)
            ],
        )?;
        Ok(n > 0)
    }

    /// What `condition` came to since it was set on routine `schedule_id`; `None` before it first ran.
    pub fn condition_log(&self, schedule_id: &str, condition: &str) -> Result<Option<ConditionLog>> {
        let row = self
            .conn
            .query_row(
                "SELECT last_at, last_outcome, last_failure, saved, failures FROM condition_results WHERE schedule_id = ?1 AND condition = ?2",
                params![schedule_id, condition],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get(2)?, r.get::<_, i64>(3)?, r.get::<_, i64>(4)?)),
            )
            .optional()?;
        Ok(row.and_then(|(at, outcome, last_failure, saved, failures)| {
            Some(ConditionLog {
                last_at: Ts::from_timestamp_millis(at)?,
                last_outcome: ConditionOutcome::parse(&outcome)?,
                last_failure,
                saved: u32::try_from(saved).unwrap_or(u32::MAX),
                failures: u32::try_from(failures).unwrap_or(u32::MAX),
            })
        }))
    }

    /// Forgets what routine `schedule_id`'s condition came to, so its count starts again.
    /// The slot and this marker commit together before starting the command.
    /// Save the planned run, never shell output. No schema migration is needed.
    pub fn begin_poll(&self, id: &str, condition: &str, run: &Run) -> Result<()> {
        // A failed settlement can leave evidence of the last slot. Preserve
        // that run before claiming another slot in the same transaction.
        self.recover_poll(id, run.created_at)?;
        self.set_meta(&format!("pending_poll/{id}"), &(condition, run))
    }

    pub fn finish_poll(&self, id: &str, run_id: &str) -> Result<bool> {
        let removed = self.conn.execute(
            "DELETE FROM meta WHERE key = ? AND json_extract(value, '$[1].id') = ?",
            params![format!("pending_poll/{id}"), run_id],
        )?;
        Ok(removed == 1)
    }

    /// A command may already have had external effects. Show the interrupted
    /// slot in history and let the user decide whether to run the work again.
    pub fn recover_polls(&self, at: Ts) -> Result<()> {
        let mut st = self.conn.prepare("SELECT key FROM meta WHERE key GLOB 'pending_poll/*'")?;
        let keys = st.query_map([], |row| row.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        for key in keys {
            self.tx(|| self.recover_poll(&key["pending_poll/".len()..], at))?;
        }
        Ok(())
    }

    fn recover_poll(&self, id: &str, at: Ts) -> Result<()> {
        let Some((condition, mut run)) = self.meta::<(String, Run)>(&format!("pending_poll/{id}"))? else { return Ok(()) };
        if self.schedule(id)?.is_some_and(|(s, _)| s.enabled && s.employee_id == run.employee_id && s.condition.as_ref() == Some(&condition)) {
            run.state = RunState::Lost;
            run.ended_at = Some(at);
            run.error = Some("The routine's condition was interrupted. Check what the command did before retrying this work.".into());
            self.insert_run(&run, &run.id)?;
        }
        self.finish_poll(id, &run.id)?;
        Ok(())
    }

    pub fn forget_condition(&self, schedule_id: &str) -> Result<()> {
        self.conn.execute("DELETE FROM meta WHERE key = ?", [format!("pending_poll/{schedule_id}")])?;
        self.conn.execute("DELETE FROM condition_results WHERE schedule_id = ?", [schedule_id])?;
        Ok(())
    }

    // ---- hire proposals ----

    pub fn save_proposal(&self, p: &HireProposal) -> Result<()> {
        self.conn.execute(
            "INSERT INTO proposals(id, employee_id, state, created_at, data) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET state = ?3, data = ?5",
            params![p.id, p.employee_id, p.state.as_str(), ms(p.created_at), to_json(p)?],
        )?;
        Ok(())
    }

    pub fn proposal(&self, id: &str) -> Result<Option<HireProposal>> {
        Ok(self
            .conn
            .query_row("SELECT data FROM proposals WHERE id = ?", [id], |r| from_row(r, 0))
            .optional()?)
    }

    /// Newest first.
    pub fn proposals(&self, employee_id: Option<&str>, state: Option<ProposalState>) -> Result<Vec<HireProposal>> {
        let mut st = self.conn.prepare(
            "SELECT data FROM proposals WHERE (?1 IS NULL OR employee_id = ?1) AND (?2 IS NULL OR state = ?2)
             ORDER BY created_at DESC, rowid DESC",
        )?;
        let v = readable("proposals", st.query_map(params![employee_id, state.map(|s| s.as_str())], |r| from_row(r, 0))?)?;
        Ok(v)
    }
}
