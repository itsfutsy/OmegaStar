//! Runs: saving them, finding them, and what they did and cost.

use super::*;

use crate::harness::Execution;

impl Store {
    pub fn execution(&self, id: &str) -> Result<Option<Execution>> {
        Ok(self.conn.query_row("SELECT config FROM run_execution WHERE run_id = ?", [id], |r| from_row(r, 0)).optional()?)
    }

    /// Manual Retry and redelivery get new run ids but continue the original
    /// assignment. Legacy runs without a snapshot capture one at first claim.
    pub fn insert_retry(&self, run: &Run, session: &str, original: &str) -> Result<()> {
        self.tx(|| {
            if !self.insert_run(run, session)? {
                return Err(AppError::conflict("This retry has already been queued."));
            }
            self.conn.execute(
                "INSERT INTO run_execution(run_id, config, attempts)
                 SELECT ?, config, 0 FROM run_execution WHERE run_id = ?",
                params![run.id, original],
            )?;
            Ok(())
        })
    }

    pub fn attempt_number(&self, id: &str) -> Result<u32> {
        Ok(self.conn.query_row("SELECT attempts FROM run_execution WHERE run_id = ?", [id], |r| r.get(0)).optional()?.unwrap_or(1))
    }

    /// First claim wins. A retry advances the attempt without changing its launch settings.
    pub fn claim_execution(&self, id: &str, config: &Execution) -> Result<()> {
        self.conn.execute(
            "INSERT INTO run_execution(run_id, config, attempts) VALUES (?, ?, 1)
             ON CONFLICT(run_id) DO UPDATE SET attempts = attempts + 1",
            params![id, to_json(config)?],
        )?;
        Ok(())
    }

    /// Inserts a queued run. Returns false when an equivalent run already exists (same schedule slot,
    /// or a follow-up for the same request): that unique constraint is the claim. A run with no piece of work
    /// takes one from where it came (`inherited_work`).
    pub fn insert_run(&self, run: &Run, session: &str) -> Result<bool> {
        let inherited;
        let run = match run.work {
            None => {
                inherited = Run { work: self.inherited_work(run)?, ..run.clone() };
                &inherited
            }
            Some(_) => run,
        };
        let (schedule_id, slot) = match &run.kind {
            RunKind::Scheduled { schedule_id, slot, .. } => (Some(schedule_id.as_str()), Some(ms(*slot))),
            _ => (None, None),
        };
        let request_id = match &run.kind {
            RunKind::FollowUp { request_id, .. } => Some(request_id.as_str()),
            _ => None,
        };
        let n = self.conn.execute(
            "INSERT INTO runs(id, employee_id, lane, state, schedule_id, slot, parent_run_id, request_id, session, created_at, data)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT DO NOTHING",
            params![
                run.id,
                run.employee_id,
                run.kind.lane().as_str(),
                run.state.as_str(),
                schedule_id,
                slot,
                run.parent_run_id(),
                request_id,
                session,
                ms(run.created_at),
                to_json(run)?
            ],
        )?;
        if n == 1 && run.kind.is_conversation() && !run.omega_wrote {
            self.count_asks()?;
        }
        Ok(n == 1)
    }

    pub fn save_run(&self, run: &Run) -> Result<()> {
        self.conn.execute(
            "UPDATE runs SET state = ?2, data = ?3 WHERE id = ?1",
            params![run.id, run.state.as_str(), to_json(run)?],
        )?;
        Ok(())
    }

    /// Saves a run whose kind moved it to another lane, with that lane.
    pub fn save_run_moved(&self, run: &Run) -> Result<()> {
        self.conn.execute("UPDATE runs SET lane = ?2, data = ?3 WHERE id = ?1", params![run.id, run.kind.lane().as_str(), to_json(run)?])?;
        Ok(())
    }

    /// Marks every run still running as lost, in SQL, so it reaches rows this build cannot read; JSON
    /// that is not valid is left as it is. `recover` calls it after saving the readable ones, so a row
    /// from another build never holds its session's running slot.
    pub fn lose_unreadable_running(&self, at: Ts, error: &str) -> Result<usize> {
        let at = serde_json::to_value(at)?;
        Ok(self.conn.execute(
            "UPDATE runs SET state = 'lost',
               data = CASE WHEN json_valid(data) THEN json_set(data, '$.state', 'lost', '$.endedAt', ?1, '$.error', ?2) ELSE data END
             WHERE state = 'running'",
            params![at.as_str(), error],
        )?)
    }

    /// Records that the run's session started on `harness`: `inited` is 1 for Claude Code (every run before Codex) and
    /// 2 for Codex.
    pub fn mark_inited(&self, run_id: &str, harness: Harness) -> Result<()> {
        self.conn.execute("UPDATE runs SET inited = ? WHERE id = ?", params![inited_code(harness), run_id])?;
        Ok(())
    }

    /// Whether this session started on the harness its employee runs on now, so the next turn must resume it. A
    /// session last started on the other harness counts as not started: that harness holds the conversation, so the
    /// next turn starts afresh with what it needs quoted.
    pub fn session_started(&self, session: &str) -> Result<bool> {
        self.session_started_for(session, None)
    }

    pub fn session_started_for(&self, session: &str, pinned: Option<Harness>) -> Result<bool> {
        let last = self
            .conn
            .query_row(
                "SELECT inited, employee_id FROM runs WHERE session = ? AND inited <> 0 ORDER BY created_at DESC, rowid DESC LIMIT 1",
                [session],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?;
        let Some((code, employee_id)) = last else { return Ok(false) };
        if let Some(harness) = pinned {
            return Ok(code == inited_code(harness));
        }
        let Some(e) = self.employee(&employee_id)? else { return Ok(true) };
        Ok(code == inited_code(harness_for(&e, &self.settings()?.unwrap_or_default())))
    }

    /// Whether any turn of this session started, on either harness.
    pub fn session_used(&self, session: &str) -> Result<bool> {
        Ok(self.conn.query_row("SELECT 1 FROM runs WHERE session = ? AND inited <> 0 LIMIT 1", [session], |_| Ok(())).optional()?.is_some())
    }

    pub fn run(&self, id: &str) -> Result<Option<RunRecord>> {
        Ok(self.conn.query_row("SELECT data, session FROM runs WHERE id = ?", [id], record).optional()?)
    }

    pub fn runs_in_state(&self, state: RunState) -> Result<Vec<Run>> {
        self.runs_where("WHERE state = ? ORDER BY created_at, rowid", &[&state.as_str()])
    }

    /// The same runs with their sessions.
    pub fn records_in_state(&self, state: RunState) -> Result<Vec<RunRecord>> {
        self.records_where("WHERE state = ? ORDER BY created_at, rowid", &[&state.as_str()])
    }

    pub fn recent_runs(&self, employee_id: Option<&str>, limit: u32) -> Result<Vec<Run>> {
        match employee_id {
            Some(e) => self.runs_where("WHERE employee_id = ? ORDER BY created_at DESC, rowid DESC LIMIT ?", &[&e, &limit]),
            None => self.runs_where(
                "WHERE employee_id IN (SELECT id FROM employees WHERE departed_at IS NULL)
                 ORDER BY created_at DESC, rowid DESC LIMIT ?",
                &[&limit],
            ),
        }
    }

    /// The latest finished runs of an employee that were work of theirs, newest first: not the ones you stopped, nor
    /// OmegaStar's own looks for a reply or for what a wait is for.
    pub fn finished_work(&self, employee_id: &str, limit: u32) -> Result<Vec<Run>> {
        self.runs_where(
            "WHERE employee_id = ? AND state IN ('succeeded', 'failed', 'lost') AND json_valid(data)
               AND json_extract(data, '$.kind.type') NOT IN ('replyCheck', 'waitLook')
             ORDER BY created_at DESC, rowid DESC LIMIT ?",
            &[&employee_id, &limit],
        )
    }

    pub fn children(&self, parent_run_id: &str) -> Result<Vec<Run>> {
        self.runs_where("WHERE parent_run_id = ? ORDER BY created_at, rowid", &[&parent_run_id])
    }

    /// The hand-offs any of these runs made, oldest first.
    pub fn children_of(&self, parents: &[String]) -> Result<Vec<Run>> {
        self.runs_where("WHERE parent_run_id IN (SELECT value FROM json_each(?)) ORDER BY created_at, rowid", &[&to_json(&parents)?])
    }

    /// Latest work-lane runs of an employee, newest first.
    pub fn work_runs(&self, employee_id: &str, limit: u32) -> Result<Vec<Run>> {
        self.runs_where(
            "WHERE employee_id = ? AND lane = 'work' ORDER BY created_at DESC, rowid DESC LIMIT ?",
            &[&employee_id, &limit],
        )
    }

    /// An employee's finished runs created since `since`, both lanes, with their sessions, newest first.
    pub fn finished_since(&self, employee_id: &str, since: Ts) -> Result<Vec<RunRecord>> {
        self.records_where(
            concat!("WHERE employee_id = ?1 AND created_at >= ?2 AND state NOT IN ", active!(), "
             ORDER BY created_at DESC, rowid DESC"),
            &[&employee_id, &ms(since)],
        )
    }

    /// When the last turn of a conversation ended: its newest finished run other than `except`.
    pub fn last_turn_ended(&self, session: &str, except: &str) -> Result<Option<Ts>> {
        Ok(self
            .runs_where(
                concat!("WHERE session = ? AND id != ? AND state NOT IN ", active!(), " ORDER BY created_at DESC, rowid DESC LIMIT 1"),
                &[&session, &except],
            )?
            .pop()
            .and_then(|r| r.ended_at))
    }

    /// The finished runs of a session other than `except`, newest first.
    pub fn turns_of_session(&self, session: &str, except: &str) -> Result<Vec<Run>> {
        self.runs_where(concat!("WHERE session = ? AND id != ? AND state NOT IN ", active!(), " ORDER BY created_at DESC, rowid DESC"), &[&session, &except])
    }

    /// The ids of runs that asked a colleague something or delegated work since `since`.
    pub fn parents_since(&self, since: Ts) -> Result<HashSet<String>> {
        let mut st = self.conn.prepare("SELECT DISTINCT parent_run_id FROM runs WHERE parent_run_id IS NOT NULL AND created_at >= ?")?;
        let v = st.query_map([ms(since)], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(v)
    }

    pub fn active_runs_of(&self, employee_id: &str) -> Result<Vec<Run>> {
        self.runs_where(
            concat!("WHERE employee_id = ? AND state IN ", active!(), " ORDER BY created_at, rowid"),
            &[&employee_id],
        )
    }

    /// Raw SQL on purpose: a queued row this build cannot read is a newer build's run, which that build will start.
    pub fn schedule_has_queued_run(&self, schedule_id: &str) -> Result<bool> {
        Ok(self
            .conn
            .query_row(
                "SELECT 1 FROM runs WHERE schedule_id = ? AND state = 'queued' LIMIT 1",
                [schedule_id],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    /// Only add alerts to a run that has never started and belongs to the same piece of work as this slot.
    /// A routine can move to another piece while its previous run is still queued.
    pub fn unstarted_run_of(&self, slot: &Run) -> Result<Option<Run>> {
        let RunKind::Scheduled { schedule_id, .. } = &slot.kind else { return Ok(None) };
        let waiting = self.runs_where(
            "WHERE schedule_id = ? AND state = 'queued'
               AND NOT EXISTS (SELECT 1 FROM run_execution WHERE run_id = runs.id)
             ORDER BY created_at, rowid",
            &[schedule_id],
        )?;
        if waiting.is_empty() {
            return Ok(None);
        }
        let work = self.inherited_work(slot)?;
        Ok(waiting.into_iter().find(|r| r.work == work))
    }

    /// The schedule of each routine run of `employee_id` created since `since`, one per run, finished or not. Reviews,
    /// the office review, due checks and the runs you stopped are left out.
    pub fn routine_runs_since(&self, employee_id: &str, since: Ts) -> Result<Vec<String>> {
        let mut st = self.conn.prepare(concat!(
            "SELECT schedule_id FROM runs
             WHERE employee_id = ?1 AND schedule_id IS NOT NULL AND schedule_id NOT LIKE ", check_run!(), " AND created_at >= ?2
               AND state != 'cancelled' AND json_valid(data) AND COALESCE(json_extract(data, '$.kind.review'), 0) = 0
               AND COALESCE(json_extract(data, '$.kind.office'), 0) = 0",
        ))?;
        let rows = st.query_map(params![employee_id, ms(since)], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The label, owner and quiet flag describe the latest finished run in the period.
    /// Finished routine runs since `since`, of one employee or with `None` everyone's, one count per schedule, busiest
    /// first. Reviews, the office review and due checks are not routines. A run reached someone when it notified you or
    /// handed work to a colleague. `useful` counts the runs that reached someone, changed a skill or failed.
    pub fn routine_counts(&self, employee_id: Option<&str>, since: Ts) -> Result<Vec<RoutineUsage>> {
        let mut st = self.conn.prepare(concat!(
            "SELECT schedule_id, MAX(employee_id) FILTER (WHERE latest = 1), MAX(label) FILTER (WHERE latest = 1),
                    MAX(quiet) FILTER (WHERE latest = 1), COUNT(*),
                    SUM(reached), SUM(failed), SUM(reached OR failed OR changed), TOTAL(cost), SUM(changed)
             FROM (SELECT r.schedule_id, r.employee_id, json_extract(r.data, '$.kind.label') AS label,
                     COALESCE(json_extract(r.data, '$.kind.quiet'), 0) AS quiet, json_extract(r.data, '$.costUsd') AS cost,
                     ROW_NUMBER() OVER (PARTITION BY r.schedule_id ORDER BY r.created_at DESC, r.rowid DESC) AS latest,
                     r.state IN ('failed', 'lost') AS failed, COALESCE(json_array_length(r.data, '$.skillChanges'), 0) > 0 AS changed,
                     ", routine_reached!(), " AS reached
                   FROM runs r
                   WHERE (?1 IS NULL OR r.employee_id = ?1) AND r.schedule_id IS NOT NULL AND r.schedule_id NOT LIKE ", check_run!(), " AND r.created_at >= ?2
                     AND r.state NOT IN ", active!(), " AND json_valid(r.data)
                     AND COALESCE(json_extract(r.data, '$.kind.review'), 0) = 0 AND COALESCE(json_extract(r.data, '$.kind.office'), 0) = 0)
             GROUP BY schedule_id ORDER BY 5 DESC",
        ))?;
        let rows = st.query_map(params![employee_id, ms(since)], |r| {
            Ok(RoutineUsage {
                schedule_id: r.get(0)?,
                employee_id: r.get(1)?,
                label: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                quiet: r.get::<_, i64>(3)? != 0,
                runs: r.get(4)?,
                reached: r.get(5)?,
                skill_changed: r.get(9)?,
                failed: r.get(6)?,
                useful: r.get(7)?,
                cost_usd: r.get(8)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Every routine of `employee_id` (with `None`, of everyone still here) and what its finished runs did since it
    /// began, in the order the routines were set up. The office review is no routine, so it has no line. Who a run
    /// reached mirrors `threads::reaches_you`: an employee with no manager at all (`Office::top_ids`) reports to you,
    /// so every run of theirs that is not quiet reaches you; anyone with a manager reaches you only when a run flags
    /// something, or with a weekly review. `approved_in_a_row` is left `None` for `Office::routine_lines` to read from
    /// the cards. A routine's condition log is its current condition's, as `condition_log` reads it, and only an
    /// autonomous employee's routine checks first.
    pub fn routine_lines(&self, employee_id: Option<&str>) -> Result<Vec<RoutineLine>> {
        let mut st = self.conn.prepare(concat!(
            "SELECT s.data, json_extract(m.data, '$.name'), COUNT(r.id),
               COALESCE(SUM(CASE WHEN json_extract(e.data, '$.managerId') IS NULL THEN r.reach_top ELSE r.reach_below END), 0),
               COALESCE(SUM(r.handed), 0),
               COALESCE(SUM(r.failed), 0), COALESCE(SUM(r.newest AND r.failed), 0), COALESCE(SUM(r.asked), 0), TOTAL(r.cost),
               COALESCE(json_extract(e.data, '$.clearance') = 'autonomous', 0)
             FROM schedules s
             JOIN employees e ON e.id = s.employee_id AND e.departed_at IS NULL
             LEFT JOIN employees m ON m.id = json_extract(e.data, '$.managerId') AND m.departed_at IS NULL
             LEFT JOIN (SELECT id, schedule_id, failed, asked, handed, cost,
                          flagged OR steered OR NOT quiet_ok AS reach_top, flagged OR steered OR (NOT quiet_ok AND review) AS reach_below,
                          ROW_NUMBER() OVER (PARTITION BY schedule_id ORDER BY created_at DESC, rowid DESC) = 1 AS newest
                        FROM (SELECT r.id, r.rowid, r.schedule_id, r.created_at,
                                r.state IN ('failed', 'lost') AND NOT COALESCE(json_extract(r.data, '$.limited'), 0) AS failed,
                                COALESCE(json_extract(r.data, '$.costUsd'), 0) AS cost,
                                COALESCE(json_extract(r.data, '$.steered'), 0) AS steered,
                                COALESCE(json_extract(r.data, '$.kind.review'), 0) AS review,
                                COALESCE(json_extract(r.data, '$.kind.quiet'), 0) AND r.state = 'succeeded' AS quiet_ok,
                                COALESCE(json_array_length(r.data, '$.needsYou'), 0) > 0 OR COALESCE(json_array_length(r.data, '$.denials'), 0) > 0 AS flagged,
                                EXISTS (SELECT 1 FROM json_each(r.data, '$.cards') c WHERE json_extract(c.value, '$.ask.type') IN ('choices', 'items')) AS asked,
                                EXISTS (SELECT 1 FROM runs h WHERE h.parent_run_id = r.id AND json_valid(h.data)
                                          AND (json_extract(h.data, '$.kind.type') = 'delegated' OR json_extract(h.data, '$.kind.task') = 1)) AS handed
                              FROM runs r
                              WHERE r.schedule_id IS NOT NULL AND r.schedule_id NOT LIKE ", check_run!(), "
                                AND r.state NOT IN ", active!(), " AND json_valid(r.data))) r ON r.schedule_id = s.id
             WHERE (?1 IS NULL OR s.employee_id = ?1) AND NOT COALESCE(json_extract(s.data, '$.office'), 0)
             GROUP BY s.id ORDER BY s.rowid",
        ))?;
        let rows = st.query_map(params![employee_id], |r| {
            let s: Schedule = from_row(r, 0)?;
            let manager: Option<String> = r.get(1)?;
            // A condition runs only for an autonomous employee (`Office::tick`); anyone else's routine runs every slot.
            let autonomous = r.get::<_, i64>(9)? != 0;
            let condition = s.condition.filter(|c| autonomous && !c.trim().is_empty());
            let line = RoutineLine {
                set_by: manager.filter(|_| s.set_by_manager),
                schedule_id: s.id,
                employee_id: s.employee_id,
                label: s.label,
                quiet: s.quiet,
                enabled: s.enabled,
                review: s.review,
                created_at: s.created_at,
                checks_first: condition.is_some(),
                runs: r.get(2)?,
                reached_you: r.get(3)?,
                handed_on: r.get(4)?,
                failed: r.get(5)?,
                last_failed: r.get::<_, i64>(6)? != 0,
                asked: r.get(7)?,
                approved_in_a_row: None,
                cost_usd: r.get(8)?,
                condition_log: None,
            };
            Ok((line, condition))
        })?;
        readable("schedules", rows)?
            .into_iter()
            .map(|(mut line, condition)| {
                if let Some(c) = condition {
                    line.condition_log = self.condition_log(&line.schedule_id, &c)?;
                }
                Ok(line)
            })
            .collect()
    }

    /// The newest `limit` finished runs of one schedule, newest first.
    pub fn newest_schedule_runs(&self, schedule_id: &str, limit: u32) -> Result<Vec<Run>> {
        self.runs_where(
            concat!("WHERE schedule_id = ? AND state NOT IN ", active!(), " ORDER BY created_at DESC, rowid DESC LIMIT ?"),
            &[&schedule_id, &limit],
        )
    }

    /// `employee_id`'s routine `schedule_id` since it began, as `routine_counts` counts its finished runs (a review,
    /// the office review or a due check is no routine, and a run reached someone when it notified you or handed work to
    /// a colleague), or None before its first. Counted in the database, so only the three numbers are read.
    pub fn routine_total(&self, employee_id: &str, schedule_id: &str) -> Result<Option<RoutineTotal>> {
        // `+` keeps the employee test off runs_by_employee: the (schedule_id, slot) index reads only this routine's runs.
        let (runs, reached, began): (u32, u32, Option<i64>) = self.conn.query_row(
            concat!(
                "SELECT COUNT(*), COALESCE(SUM(", routine_reached!(), "), 0), MIN(r.created_at)
                 FROM runs r
                 WHERE r.schedule_id = ?1 AND +r.employee_id = ?2 AND r.schedule_id NOT LIKE ", check_run!(), "
                   AND r.state NOT IN ", active!(), " AND json_valid(r.data)
                   AND COALESCE(json_extract(r.data, '$.kind.review'), 0) = 0 AND COALESCE(json_extract(r.data, '$.kind.office'), 0) = 0",
            ),
            params![schedule_id, employee_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        Ok(began.map(|b| RoutineTotal { runs, reached, began: Ts::from_timestamp_millis(b).unwrap_or_default() }))
    }

    /// The newest `limit` finished runs of `employee_id`'s routine `schedule_id`, newest first, as `routine_total`
    /// counts them, with their cards. Read through the (schedule_id, slot) index, so the cost does not grow with the
    /// routine's age. A run whose cards this build cannot read is left out and logged.
    pub fn recent_routine_runs(&self, employee_id: &str, schedule_id: &str, limit: usize) -> Result<Vec<RoutineRun>> {
        let mut st = self.conn.prepare(concat!(
            "SELECT r.created_at, ", routine_reached!(), ", COALESCE(json_extract(r.data, '$.cards'), '[]')
             FROM runs r
             WHERE r.schedule_id = ?1 AND +r.employee_id = ?2 AND r.schedule_id NOT LIKE ", check_run!(), "
               AND r.state NOT IN ", active!(), " AND json_valid(r.data)
               AND COALESCE(json_extract(r.data, '$.kind.review'), 0) = 0 AND COALESCE(json_extract(r.data, '$.kind.office'), 0) = 0
             ORDER BY r.slot DESC
             LIMIT ?3",
        ))?;
        let rows = st.query_map(params![schedule_id, employee_id, limit as i64], |r| {
            Ok(RoutineRun { at: Ts::from_timestamp_millis(r.get(0)?).unwrap_or_default(), reached: r.get(1)?, cards: from_row(r, 2)? })
        })?;
        readable("runs", rows)
    }

    /// The proposals to change what `employee_id` owns (`Proposal::Owns`, and an older build's
    /// `Proposal::Responsibility`) that you answered (a tap, your own words or No) on the cards of the runs of schedule
    /// `schedule_id`, each with when its run started. Read through the (schedule_id, slot) index, so it reads one run a
    /// week for a weekly review.
    pub fn answered_role_proposals(&self, employee_id: &str, schedule_id: &str) -> Result<Vec<(Ts, Card)>> {
        let mut st = self.conn.prepare(concat!(
            "SELECT r.created_at, c.value
             FROM runs r, ", cards!(), "
             WHERE r.schedule_id = ?1 AND +r.employee_id = ?2
               AND json_extract(c.value, '$.proposal.type') IN ('owns', 'responsibility')
               AND json_extract(c.value, '$.answer.how') IN ('tapped', 'typed', 'rejected')",
        ))?;
        let rows = st.query_map(params![schedule_id, employee_id], |r| Ok((Ts::from_timestamp_millis(r.get(0)?).unwrap_or_default(), from_row(r, 1)?)))?;
        readable("runs", rows)
    }

    /// Each employee's finished runs since `since`: how many, the cards they raised, the work they handed to
    /// colleagues since then, how many failed, and what they cost.
    pub fn employee_usage(&self, since: Ts) -> Result<Vec<EmployeeUsage>> {
        let mut st = self.conn.prepare(concat!(
            "SELECT r.employee_id, COUNT(*), SUM(COALESCE(json_array_length(r.data, '$.cards'), 0)), MAX(COALESCE(h.n, 0)),
               SUM(r.state IN ('failed', 'lost')), TOTAL(json_extract(r.data, '$.costUsd'))
             FROM runs r
             LEFT JOIN (SELECT p.employee_id, COUNT(*) AS n FROM runs c JOIN runs p ON p.id = c.parent_run_id
                        WHERE c.created_at >= ?1 GROUP BY p.employee_id) h ON h.employee_id = r.employee_id
             WHERE r.created_at >= ?1 AND r.state NOT IN ", active!(), " AND json_valid(r.data)
             GROUP BY r.employee_id",
        ))?;
        let rows = st.query_map([ms(since)], |r| {
            Ok(EmployeeUsage { employee_id: r.get(0)?, runs: r.get(1)?, decisions: r.get(2)?, handoffs: r.get(3)?, failed: r.get(4)?, cost_usd: r.get(5)? })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Use the webview's seven local midnights instead of subtracting 24-hour
    /// windows. DST days are not all the same length.
    pub fn usage_week(&self, starts: [Ts; 7]) -> Result<UsageWeek> {
        if starts.windows(2).any(|pair| pair[0] <= pair[1]) {
            return Err(AppError::invalid("Usage dates must be newest first."));
        }
        let mut costs = [0.0; 7];
        let mut st = self.conn.prepare(concat!(
            "SELECT CASE WHEN created_at >= ?1 THEN 0 WHEN created_at >= ?2 THEN 1
                    WHEN created_at >= ?3 THEN 2 WHEN created_at >= ?4 THEN 3
                    WHEN created_at >= ?5 THEN 4 WHEN created_at >= ?6 THEN 5 ELSE 6 END AS day,
                    TOTAL(json_extract(data, '$.costUsd'))
             FROM runs WHERE created_at >= ?7 AND state NOT IN ", active!(), " AND json_valid(data)
               AND employee_id IN (SELECT id FROM employees WHERE departed_at IS NULL)
             GROUP BY day"
        ))?;
        let mut rows = st.query(starts.map(ms))?;
        while let Some(row) = rows.next()? {
            costs[row.get::<_, u32>(0)? as usize] = row.get::<_, f64>(1)?.max(0.0);
        }
        let today = self.employee_usage(starts[0])?;
        let week = RunUsage { employees: self.employee_usage(starts[6])?, routines: self.routine_counts(None, starts[6])? };
        Ok(UsageWeek { today, week, costs })
    }

    /// Hand-offs since `since` from one employee's runs to another's, one count per pair, busiest first.
    pub fn handoff_counts(&self, since: Ts) -> Result<Vec<HandoffCount>> {
        let mut st = self.conn.prepare(
            "SELECT p.employee_id, r.employee_id, SUM(k = 'delegated' OR task), SUM(k = 'asked' AND NOT task), SUM(paused)
             FROM (SELECT r.parent_run_id, r.employee_id, json_extract(r.data, '$.kind.type') AS k,
                     COALESCE(json_extract(r.data, '$.kind.task'), 0) AS task, COALESCE(json_extract(r.data, '$.chain') = r.id, 0) AS paused
                   FROM runs r WHERE r.created_at >= ?1 AND r.parent_run_id IS NOT NULL AND json_valid(r.data)) r
             JOIN runs p ON p.id = r.parent_run_id
             WHERE r.k IN ('delegated', 'asked')
             GROUP BY 1, 2 ORDER BY COUNT(*) DESC, 1, 2",
        )?;
        let rows = st.query_map([ms(since)], |r| Ok(HandoffCount { from: r.get(0)?, to: r.get(1)?, tasks: r.get(2)?, questions: r.get(3)?, paused: r.get(4)? }))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// How many finished routine runs since `since` handed a task to each colleague, per schedule: (schedule id,
    /// colleague id, runs). Counted as `routine_counts` counts runs, so the two divide.
    pub fn routine_tasks(&self, since: Ts) -> Result<Vec<(String, String, u32)>> {
        let mut st = self.conn.prepare(concat!(
            "SELECT p.schedule_id, r.employee_id, COUNT(DISTINCT p.id)
             FROM runs r JOIN runs p ON p.id = r.parent_run_id
             WHERE r.created_at >= ?1 AND p.created_at >= ?1 AND p.schedule_id IS NOT NULL AND p.schedule_id NOT LIKE ", check_run!(), "
               AND p.state NOT IN ", active!(), " AND json_valid(r.data)
               AND (json_extract(r.data, '$.kind.type') = 'delegated' OR (json_extract(r.data, '$.kind.type') = 'asked' AND json_extract(r.data, '$.kind.task') = 1))
             GROUP BY 1, 2",
        ))?;
        let rows = st.query_map([ms(since)], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Each employee's finished runs since `since`: how many, the hours from start to end, and the tokens. A run
    /// cancelled before it started never ran, so it is left out.
    pub fn employee_time(&self, since: Ts) -> Result<Vec<EmployeeTime>> {
        let mut st = self.conn.prepare(concat!(
            "SELECT employee_id, COUNT(*), TOTAL((julianday(json_extract(data, '$.endedAt')) - julianday(json_extract(data, '$.startedAt'))) * 24),
               TOTAL((SELECT TOTAL(json_extract(t.value, '$.tokens')) FROM json_each(data, '$.tokens') t))
             FROM runs WHERE created_at >= ?1 AND state NOT IN ", active!(), " AND json_valid(data)
               AND NOT (state = 'cancelled' AND json_extract(data, '$.startedAt') IS NULL)
             GROUP BY employee_id",
        ))?;
        let rows = st.query_map([ms(since)], |r| {
            Ok(EmployeeTime { employee_id: r.get(0)?, runs: r.get(1)?, hours: r.get::<_, f64>(2)?.max(0.0), tokens: r.get::<_, f64>(3)? as u64 })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The Usage page's numbers: everyone hired, every card that asked you something and who asked it, every weekly
    /// number reported, and the tokens finished runs used per employee per local day.
    pub fn team_stats(&self, include_numbers: bool) -> Result<TeamStats> {
        let mut st = self.conn.prepare("SELECT data, departed_at FROM employees")?;
        let staff = readable(
            "employees",
            st.query_map([], |r| {
                let e: Employee = from_row(r, 0)?;
                let departed_at = r.get::<_, Option<i64>>(1)?.and_then(Ts::from_timestamp_millis);
                Ok(StaffSpan { employee_id: e.id, name: e.name, departed_at })
            })?,
        )?;
        let mut st = self.conn.prepare(
            "SELECT r.employee_id, COALESCE(json_extract(r.data, '$.endedAt'), json_extract(r.data, '$.createdAt')) AS at,
               json_extract(c.value, '$.answer.at'), json_extract(c.value, '$.answer.how')
             FROM runs r, json_each(r.data, '$.cards') c
             WHERE json_valid(r.data) AND json_extract(c.value, '$.ask.type') <> 'news'
             ORDER BY at, r.rowid, c.key",
        )?;
        let time = |s: Option<String>| s.and_then(|s| s.parse::<Ts>().ok());
        let asks = st
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, Option<String>>(3)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .filter_map(|(employee_id, at, answered, how)| {
                let yours = matches!(how.as_deref(), Some("tapped" | "typed" | "dismissed" | "rejected"));
                Some(TeamAsk { employee_id, at: time(at)?, answered_at: if yours { time(answered) } else { None }, open: how.is_none() })
            })
            .collect();
        let numbers = if include_numbers { self.team_numbers()? } else { vec![] };
        let mut st = self.conn.prepare(concat!(
            "SELECT date(r.created_at / 1000, 'unixepoch', 'localtime') AS d, r.employee_id, TOTAL(json_extract(t.value, '$.tokens'))
             FROM runs r JOIN json_each(r.data, '$.tokens') t
             WHERE r.state NOT IN ", active!(), " AND json_valid(r.data)
             GROUP BY d, r.employee_id ORDER BY d",
        ))?;
        let tokens = st
            .query_map([], |r| Ok(TeamTokens { day: r.get(0)?, employee_id: r.get(1)?, tokens: r.get::<_, f64>(2)? as u64 }))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(TeamStats { staff, asks, numbers, tokens })
    }

    fn team_numbers(&self) -> Result<Vec<TeamNumber>> {
        let mut st = self.conn.prepare(
            "SELECT employee_id, created_at, json_extract(data, '$.score.metric'), json_extract(data, '$.score.value'),
               json_extract(data, '$.score.change')
             FROM runs WHERE json_valid(data) AND json_type(data, '$.score') = 'object'
             ORDER BY created_at, rowid",
        )?;
        let text = |r: &Row, i: usize| r.get::<_, Option<String>>(i).map(Option::unwrap_or_default);
        let numbers = st
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, text(r, 2)?, text(r, 3)?, text(r, 4)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .filter_map(|(employee_id, at, metric, value, change)| Some(TeamNumber { employee_id, at: Ts::from_timestamp_millis(at)?, metric, value, change }))
            .collect();
        Ok(numbers)
    }

    /// The newest `limit` runs of the employees still here whose instruction, report or a card's question
    /// contains `query`, ignoring case in ASCII letters as SQLite's `lower` does.
    pub fn search_runs(&self, query: &str, limit: u32) -> Result<Vec<Run>> {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return Ok(vec![]);
        }
        self.runs_where(
            "WHERE employee_id IN (SELECT id FROM employees WHERE departed_at IS NULL)
               AND CASE WHEN json_valid(data) THEN
                     instr(lower(COALESCE(json_extract(data, '$.prompt'), '')), ?1) > 0
                     OR instr(lower(COALESCE(json_extract(data, '$.summary'), '')), ?1) > 0
                     OR EXISTS (SELECT 1 FROM json_each(data, '$.cards') c WHERE instr(lower(COALESCE(json_extract(c.value, '$.message'), '')), ?1) > 0)
                   ELSE 0 END
             ORDER BY created_at DESC, rowid DESC LIMIT ?2",
            &[&q, &limit],
        )
    }

    /// Deletes a run that never started: reports held for a manager, once a run of theirs took them in instead.
    pub fn delete_queued_run(&self, id: &str) -> Result<bool> {
        Ok(self.conn.execute("DELETE FROM runs WHERE id = ? AND state = 'queued'", [id])? == 1)
    }

    /// When a session's first run was made, and the context its newest finished run that measured one ended with.
    pub fn session_size(&self, session: &str) -> Result<(Option<Ts>, Option<u64>)> {
        let began: Option<i64> = self.conn.query_row("SELECT MIN(created_at) FROM runs WHERE session = ?", [session], |r| r.get(0))?;
        let context: Option<i64> = self
            .conn
            .query_row(
                concat!("SELECT json_extract(data, '$.contextTokens') FROM runs
                 WHERE session = ? AND state NOT IN ", active!(), " AND json_valid(data) AND json_extract(data, '$.contextTokens') IS NOT NULL
                 ORDER BY created_at DESC, rowid DESC LIMIT 1"),
                [session],
                |r| r.get(0),
            )
            .optional()?;
        Ok((began.and_then(Ts::from_timestamp_millis), context.map(|c| c.max(0) as u64)))
    }

    /// When each successful run of a schedule was created, oldest first.
    pub fn successes_of_schedule(&self, schedule_id: &str) -> Result<Vec<Ts>> {
        let mut st = self.conn.prepare("SELECT created_at FROM runs WHERE schedule_id = ? AND state = 'succeeded' ORDER BY created_at")?;
        let v = st.query_map([schedule_id], |r| Ok(Ts::from_timestamp_millis(r.get::<_, i64>(0)?).unwrap_or_default()))?.collect::<rusqlite::Result<_>>()?;
        Ok(v)
    }

    /// Routines deleted since they last ran, as their newest run names them (`Schedule::former`): a weekly review's
    /// card about one still names it after the employee stopped it as agreed. Weekly reviews, the office review and checks are left out.
    pub fn former_routines(&self) -> Result<Vec<Schedule>> {
        let newest = self.runs_where(
            "WHERE rowid IN (SELECT max(rowid) FROM runs WHERE schedule_id IS NOT NULL AND substr(schedule_id, 1, length(?1)) != ?1
             AND schedule_id NOT IN (SELECT id FROM schedules) GROUP BY schedule_id)",
            &[&CHECK_PREFIX],
        )?;
        Ok(newest
            .into_iter()
            .filter_map(|r| match r.kind {
                RunKind::Scheduled { schedule_id, label, review: false, office: false, .. } => Some(Schedule::former(schedule_id, r.employee_id, label)),
                _ => None,
            })
            .collect())
    }

    /// A schedule's runs that failed or were lost, oldest first.
    pub fn failures_of_schedule(&self, schedule_id: &str) -> Result<Vec<Run>> {
        self.runs_where("WHERE schedule_id = ? AND state IN ('failed', 'lost') ORDER BY created_at, rowid", &[&schedule_id])
    }

    /// The last run of a schedule that finished before `before`.
    pub fn previous_finished(&self, schedule_id: &str, before: Ts) -> Result<Option<Run>> {
        Ok(self
            .runs_where(
                concat!("WHERE schedule_id = ? AND created_at < ? AND state NOT IN ", active!(), " ORDER BY created_at DESC, rowid DESC LIMIT 1"),
                &[&schedule_id, &ms(before)],
            )?
            .pop())
    }

    /// The runs with these ids, in no particular order.
    pub fn runs_by_id(&self, ids: &[String]) -> Result<Vec<Run>> {
        let ids = serde_json::to_string(ids)?;
        self.runs_where("WHERE id IN (SELECT value FROM json_each(?))", &[&ids])
    }

    /// A conversation you are watching is working, for one employee or anyone. Mirrors `ceo_watching`:
    /// a colleague's answer, a card follow-up and a due check in a conversation all run unattended.
    pub fn ceo_watching_running(&self, employee_id: Option<&str>) -> Result<bool> {
        Ok(self
            .conn
            .query_row(
                "SELECT 1 FROM runs WHERE state = 'running' AND json_valid(data) AND json_extract(data, '$.kind.type') IN ('chat', 'task', 'reply')
                   AND COALESCE(json_extract(data, '$.kind.card'), 0) = 0 AND json_extract(data, '$.check') IS NULL
                   AND (?1 IS NULL OR employee_id = ?1) LIMIT 1",
                [employee_id],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }
}

/// How `runs.inited` records the harness a run's session started on; 0 is not started.
fn inited_code(harness: Harness) -> i64 {
    match harness {
        Harness::Claude => 1,
        Harness::Codex => 2,
    }
}
