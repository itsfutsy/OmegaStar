//! Runs read back as reports, reviews, asks, hand-offs, tasks, tidies and conversations, and news.

use super::*;

/// The meta key, before `:<employee id>`, of the runs whose words the one-time recovery still has to hand a tidy.
const RECOVERY: &str = "taught_recovery:v1";

/// The clause after `SELECT data FROM runs` for `Store::open_replies`. It starts from the threads that have later turns,
/// which `runs_by_turn_of` lists, so it never opens the turns of an archived one.
pub(super) const OPEN_REPLIES_CLAUSE: &str = "WHERE json_valid(data)
   AND coalesce(json_extract(data, '$.kind.toRunId'), json_extract(data, '$.kind.thread')) IN (
     SELECT turn.root FROM (SELECT DISTINCT coalesce(json_extract(data, '$.kind.toRunId'), json_extract(data, '$.kind.thread')) AS root FROM runs WHERE json_valid(data)) turn
       JOIN runs root ON root.id = turn.root
       JOIN employees e ON e.id = root.employee_id
      WHERE e.departed_at IS NULL AND json_valid(root.data) AND json_extract(root.data, '$.archivedAt') IS NULL)
 ORDER BY created_at, rowid";

/// The clause after `SELECT data FROM runs` for `Store::open_tasks`. The `+` keeps SQLite on `runs_open_tasks` instead of
/// every run of each employee.
pub(super) const OPEN_TASKS_CLAUSE: &str = concat!(
    "WHERE ",
    open_task!(),
    " AND +employee_id IN (SELECT id FROM employees WHERE departed_at IS NULL)
 ORDER BY created_at, rowid"
);

/// Run `$t` continues a conversation in an Inbox row (`Store::conversation_runs`), as SQL terms.
macro_rules! in_conversation {
    ($t:literal) => {
        concat!(
            "json_valid(", $t, ".data) AND json_extract(", $t, ".data, '$.kind.type') IN ('reply', 'answered', 'asked', 'delegated')
       AND NOT (json_extract(", $t, ".data, '$.kind.type') = 'answered'
                AND (COALESCE(json_extract(", $t, ".data, '$.kind.chat'), 0) = 1 OR json_extract(", $t, ".data, '$.kind.thread') IS NOT NULL))"
        )
    };
}

/// An ask or delegation made in run `p` shares its row, as `continues_from` in `threads` decides, as SQL terms.
macro_rules! keeps_its_asks {
    () => {
        concat!(in_conversation!("p"), " AND NOT (json_extract(p.data, '$.kind.type') = 'reply' AND COALESCE(json_extract(p.data, '$.kind.task'), 0) = 1)")
    };
}

/// The clause after `SELECT data FROM runs` for `Store::conversation_runs`, given its starts' ids as JSON. `near` walks
/// from them along the links `continues_from` in `threads` follows, both ways: what a run answers and the run it was asked
/// in, then the replies to it, the answers to it and the asks made in it.
pub(super) const CONVERSATION_RUNS_CLAUSE: &str = concat!(
    "WHERE id IN (
   WITH RECURSIVE near(id) AS (
     SELECT value FROM json_each(?)
     UNION
     SELECT coalesce(json_extract(r.data, '$.kind.toRunId'), json_extract(r.data, '$.kind.askedRunId')) FROM near JOIN runs r ON r.id = near.id WHERE json_valid(r.data)
     UNION
     SELECT p.id FROM near JOIN runs r ON r.id = near.id JOIN runs p ON p.id = r.parent_run_id WHERE ",
    keeps_its_asks!(),
    "
     UNION
     SELECT r.id FROM near JOIN runs r ON coalesce(json_extract(r.data, '$.kind.toRunId'), json_extract(r.data, '$.kind.thread')) = near.id WHERE json_valid(r.data)
     UNION
     SELECT r.id FROM near JOIN runs r ON json_extract(r.data, '$.kind.askedRunId') = near.id WHERE json_valid(r.data)
     UNION
     SELECT r.id FROM near JOIN runs p ON p.id = near.id JOIN runs r ON r.parent_run_id = p.id WHERE ",
    keeps_its_asks!(),
    ")
   SELECT id FROM near)
   AND ",
    in_conversation!("runs"),
    "
 ORDER BY created_at, rowid"
);

/// The clause after `SELECT data FROM runs` for `Store::reports`, given `roots`, `flagged` and the limit. The `+` keeps
/// SQLite from reading each half of the OR through an index of its own, which opens every run twice;
/// `runs_that_could_need_you` then serves `Store::finished_root_runs`.
pub(super) fn reports_clause(archived: &str, order: &str) -> String {
    format!(
        "WHERE {kind}
         AND NOT (json_extract(data, '$.kind.type') = 'answered' AND json_extract(data, '$.kind.thread') IS NOT NULL)
         AND ((+employee_id IN (SELECT value FROM json_each(?)) AND parent_run_id IS NULL)
              OR (+employee_id IN (SELECT value FROM json_each(?))
                  AND (COALESCE(json_array_length(data, '$.needsYou'), 0) > 0
                       OR (COALESCE(json_array_length(data, '$.denials'), 0) > 0 AND json_extract(data, '$.kind.type') IS NOT 'tidy')
                       OR (parent_run_id IS NOT NULL AND state IN ('failed', 'lost'))
                       OR json_extract(data, '$.kind.review') = 1
                       OR json_extract(data, '$.steered') = 1)))
         AND state NOT IN {active}
         AND NOT (json_extract(data, '$.kind.type') = 'nudge' AND state = 'cancelled')
         AND NOT ((COALESCE(json_extract(data, '$.kind.quiet'), 0) = 1 OR json_extract(data, '$.kind.type') IN ('tidy', 'nudge'))
                  AND NOT (schedule_id LIKE {check} AND COALESCE(json_extract(data, '$.durationMs'), 0) > {long})
                  AND state = 'succeeded'
                  AND COALESCE(json_array_length(data, '$.needsYou'), 0) = 0
                  AND (COALESCE(json_array_length(data, '$.denials'), 0) = 0 OR json_extract(data, '$.kind.type') = 'tidy')
                  AND COALESCE(json_extract(data, '$.steered'), 0) = 0)
         AND {archived}
         ORDER BY {order} LIMIT ?",
        kind = report_kind!(),
        active = active!(),
        check = check_run!(),
        long = crate::threads::CHECK_QUIET_MS
    )
}

impl Store {
    /// The runs that may need you in the Inbox, not archived, newest first: those that reach you and might
    /// need you (`threads::could_need_you`). `roots` are the employees who report to you, `flagged` everyone.
    /// Reply runs never appear, nor answers that came back into a conversation: they belong to their thread (`reply_runs`).
    pub fn finished_root_runs(&self, roots: &[String], flagged: &[String]) -> Result<Vec<Run>> {
        self.reports(
            roots,
            flagged,
            None,
            could_need_you!(),
            "created_at DESC, rowid DESC",
        )
    }

    /// Finished weekly reviews created since `since`, oldest first: the runs one team week's row gathers.
    pub fn review_runs(&self, since: Ts) -> Result<Vec<Run>> {
        self.runs_where(
            concat!("WHERE schedule_id IS NOT NULL AND json_valid(data) AND json_extract(data, '$.kind.review') = 1
               AND created_at >= ? AND state NOT IN ", active!(), "
             ORDER BY created_at, rowid"),
            &[&ms(since)],
        )
    }

    /// The number an employee's latest weekly review recorded, and the review's slot, from the reviews among their
    /// schedules. A number this build cannot read counts as none.
    pub fn latest_score(&self, employee_id: &str) -> Result<Option<(Ts, Score)>> {
        self.score_before(employee_id, Ts::MAX_UTC)
    }

    /// The number an employee's latest weekly review before the slot `before` recorded, and that review's slot, as
    /// `latest_score` reads them.
    pub fn score_before(&self, employee_id: &str, before: Ts) -> Result<Option<(Ts, Score)>> {
        let score: Option<(i64, String)> = self
            .conn
            .query_row(
                "SELECT slot, json_extract(data, '$.score') FROM runs
                 WHERE schedule_id IN (SELECT id FROM schedules WHERE employee_id = ?1 AND json_valid(data) AND json_extract(data, '$.review') = 1)
                   AND json_valid(data) AND json_type(data, '$.score') = 'object' AND slot < ?2
                 ORDER BY slot DESC LIMIT 1",
                rusqlite::params![employee_id, before.timestamp_millis()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        Ok(score.and_then(|(slot, s)| Some((Ts::from_timestamp_millis(slot)?, serde_json::from_str(&s).ok()?))))
    }

    /// An employee's newest report since `since`: a work run that succeeded with something to say, other than a
    /// turn of a conversation, a reply check, a look for a wait, a nudge, a tidy or a quiet run that raised nothing.
    pub fn last_report(&self, employee_id: &str, since: Ts) -> Result<Option<Run>> {
        Ok(self
            .runs_where(
                "WHERE employee_id = ? AND created_at >= ? AND lane = 'work' AND state = 'succeeded' AND json_valid(data)
                   AND json_extract(data, '$.kind.type') NOT IN ('task', 'reply', 'replyCheck', 'waitLook', 'nudge', 'tidy')
                   AND json_extract(data, '$.kind.thread') IS NULL
                   AND NOT (COALESCE(json_extract(data, '$.kind.quiet'), 0) = 1 AND COALESCE(json_array_length(data, '$.needsYou'), 0) = 0)
                   AND trim(COALESCE(json_extract(data, '$.summary'), '')) != ''
                 ORDER BY created_at DESC, rowid DESC LIMIT 1",
                &[&employee_id, &ms(since)],
            )?
            .pop())
    }

    /// The newest `limit` runs that reach you, as `finished_root_runs` picks them, archived or not: what the
    /// Archive reads for everything that reached you and needs nothing now.
    pub fn reached_root_runs(&self, roots: &[String], flagged: &[String], limit: u32) -> Result<Vec<Run>> {
        self.reports(roots, flagged, Some(limit), "1", "created_at DESC, rowid DESC")
    }

    /// The same runs once archived: the most recently archived `limit`, newest first.
    pub fn archived_root_runs(&self, employee_ids: &[String], limit: u32) -> Result<Vec<Run>> {
        self.reports(employee_ids, employee_ids, Some(limit), "json_extract(data, '$.archivedAt') IS NOT NULL", "json_extract(data, '$.archivedAt') DESC, rowid DESC")
    }

    /// A fast pre-filter for `threads::reaches_you` with `quiet_chain` false and `top` meaning one of
    /// `roots`, so the Inbox does not load every quiet run ever made. The Office still applies
    /// `reaches_you` to what comes back, and `the_inbox_query_matches_reaches_you` keeps the two equal.
    fn reports(&self, roots: &[String], flagged: &[String], limit: Option<u32>, archived: &str, order: &str) -> Result<Vec<Run>> {
        let (roots, flagged) = (serde_json::to_string(roots)?, serde_json::to_string(flagged)?);
        self.runs_where(&reports_clause(archived, order), &[&roots, &flagged, &limit.map_or(-1, i64::from)])
    }

    /// Every run bringing back the answer or report of the hand-off `asked_run_id`, oldest first.
    pub fn answers_to(&self, asked_run_id: &str) -> Result<Vec<Run>> {
        self.runs_where(
            "WHERE json_valid(data) AND json_extract(data, '$.kind.type') = 'answered' AND json_extract(data, '$.kind.askedRunId') = ?
             ORDER BY created_at, rowid",
            &[&asked_run_id],
        )
    }

    /// Every hand-off (delegated or asked run) in the chain `chain` (`Run::chain`): who handed it over, to whom, when,
    /// and whether it was delegated work.
    pub fn chain_handoffs(&self, chain: &str) -> Result<Vec<(String, String, Ts, bool)>> {
        let mut st = self.conn.prepare(
            "SELECT p.employee_id, r.employee_id, r.created_at, json_extract(r.data, '$.kind.type') = 'delegated' FROM runs r JOIN runs p ON p.id = r.parent_run_id
             WHERE r.parent_run_id IS NOT NULL AND json_valid(r.data) AND json_extract(r.data, '$.chain') = ?",
        )?;
        let rows = st.query_map([chain], |r| Ok((r.get(0)?, r.get(1)?, Ts::from_timestamp_millis(r.get::<_, i64>(2)?).unwrap_or_default(), r.get(3)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// How many asks between `a` and `b`, either way, the loop guard paused since `since`: each paused one starts a
    /// chain of its own (`Run::chain`).
    pub fn paused_asks(&self, a: &str, b: &str, since: Ts) -> Result<u32> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM runs r JOIN runs p ON p.id = r.parent_run_id
             WHERE r.created_at >= ?3 AND ((p.employee_id = ?1 AND r.employee_id = ?2) OR (p.employee_id = ?2 AND r.employee_id = ?1))
               AND json_valid(r.data) AND json_extract(r.data, '$.kind.type') = 'asked' AND json_extract(r.data, '$.chain') = r.id",
            params![a, b, ms(since)],
            |r| r.get(0),
        )?)
    }

    /// How many tasks `manager_id`'s runs handed `report_id` since `since`, leaving out the ones you stopped.
    pub fn delegated_since(&self, manager_id: &str, report_id: &str, since: Ts) -> Result<u32> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM runs r JOIN runs p ON p.id = r.parent_run_id
             WHERE r.employee_id = ?1 AND p.employee_id = ?2 AND r.created_at >= ?3 AND r.state != 'cancelled'
               AND json_valid(r.data) AND json_extract(r.data, '$.kind.type') = 'delegated'",
            params![report_id, manager_id, ms(since)],
            |r| r.get(0),
        )?)
    }

    /// The held reports whose opening note was `run_id`'s (`Run::noted_in`), oldest first.
    pub fn noted_in(&self, run_id: &str) -> Result<Vec<Run>> {
        self.runs_where(
            "WHERE parent_run_id IS NOT NULL AND json_valid(data) AND json_extract(data, '$.notedIn') = ? ORDER BY created_at, rowid",
            &[&run_id],
        )
    }

    // ---- tidy ----

    /// An employee's Tidy runs, newest first.
    pub fn tidy_runs(&self, employee_id: &str) -> Result<Vec<Run>> {
        self.runs_where("WHERE employee_id = ? AND json_valid(data) AND json_extract(data, '$.kind.type') = 'tidy' ORDER BY created_at DESC, rowid DESC", &[&employee_id])
    }

    /// What you told this employee since `since`, in conversations, Inbox replies and an older build's chat:
    /// (when, your words), oldest first, at most `limit` of the newest, or all of it with no limit.
    pub fn taught_since(&self, employee_id: &str, since: Option<Ts>, limit: Option<usize>) -> Result<Vec<(Ts, String)>> {
        let mut st = self.conn.prepare(
            "SELECT created_at, json_extract(data, '$.prompt') FROM runs
             WHERE employee_id = ?1 AND created_at > ?2 AND json_valid(data) AND json_extract(data, '$.kind.type') IN ('chat', 'reply', 'task')
               AND COALESCE(json_extract(data, '$.omegaWrote'), 0) = 0
             ORDER BY created_at DESC, rowid DESC LIMIT ?3",
        )?;
        let rows = st.query_map(params![employee_id, since.map(ms).unwrap_or(0), limit.map_or(-1, |n| n as i64)], |r| {
            Ok((Ts::from_timestamp_millis(r.get::<_, i64>(0)?).unwrap_or_default(), r.get::<_, Option<String>>(1)?.unwrap_or_default()))
        })?;
        let mut v: Vec<(Ts, String)> = rows.collect::<rusqlite::Result<_>>()?;
        v.retain(|(_, t)| !t.trim().is_empty() && !t.contains("approved what was blocked"));
        v.reverse();
        Ok(v)
    }

    /// What you told this employee, in the order you said it (time, then run id): everything after `after`, or all
    /// of it with none. The same messages as `taught_since`, with the run each came in.
    pub fn said_to(&self, employee_id: &str, after: Option<&TaughtCursor>) -> Result<Vec<Teaching>> {
        let (at, id) = after.map_or((i64::MIN, None), |c| (ms(c.at), c.id.as_deref()));
        self.said("AND (created_at > ?2 OR (created_at = ?2 AND ?3 IS NOT NULL AND id > ?3))", params![employee_id, at, id])
    }

    /// The messages to this employee that came in runs `ids`, in the order you said them. A run since deleted is left out.
    fn said_in(&self, employee_id: &str, ids: &[String]) -> Result<Vec<Teaching>> {
        self.said("AND id IN (SELECT value FROM json_each(?2))", params![employee_id, to_json(&ids)?])
    }

    /// What you told employee `?1` in conversations, Inbox replies and an older build's chat, narrowed by `and`, in the
    /// order you said it. Blank messages and the note an approval leaves are not teaching, so they are left out.
    fn said(&self, and: &str, p: impl rusqlite::Params) -> Result<Vec<Teaching>> {
        let mut v = self.said_rows(and, p)?;
        v.retain(Teaching::counts);
        Ok(v)
    }

    /// Every message `said` reads, blank ones and approval notes included, as older builds counted them.
    fn said_rows(&self, and: &str, p: impl rusqlite::Params) -> Result<Vec<Teaching>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT id, created_at, json_extract(data, '$.prompt') FROM runs
             WHERE employee_id = ?1 {and} AND json_valid(data) AND json_extract(data, '$.kind.type') IN ('chat', 'reply', 'task')
               AND COALESCE(json_extract(data, '$.omegaWrote'), 0) = 0
             ORDER BY created_at, id"
        ))?;
        let rows = st.query_map(p, |r| {
            Ok(Teaching {
                id: r.get(0)?,
                at: Ts::from_timestamp_millis(r.get::<_, i64>(1)?).unwrap_or_default(),
                text: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The teaching progress saved for this employee, if any: a cursor, or the time an older build saved, read as
    /// everything said up to it.
    fn saved_cursor(&self, employee_id: &str) -> Result<Option<TaughtCursor>> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Marker {
            Cursor(TaughtCursor),
            Time(Ts),
        }
        Ok(self.meta(&format!("taught_through:{employee_id}"))?.map(|m| match m {
            Marker::Cursor(c) => c,
            Marker::Time(at) => TaughtCursor { at, id: None },
        }))
    }

    /// Saves where this employee's teaching progress stands now, when none was saved yet, so it no longer hangs on
    /// which tidy finished last: a tidy settled after a restart without its brief must not move it past words it may
    /// never have been handed. Called as a tidy is handed its batch.
    pub fn pin_teaching_cursor(&self, employee_id: &str) -> Result<()> {
        if self.saved_cursor(employee_id)?.is_none() {
            // With no tidy yet, from the start: everything said after 1970.
            let from = self.teaching_cursor(employee_id)?.unwrap_or(TaughtCursor { at: Ts::UNIX_EPOCH, id: None });
            self.set_meta(&format!("taught_through:{employee_id}"), &from)?;
        }
        Ok(())
    }

    /// How far this employee's finished tidies got through what you said. An office saved by an older build keeps
    /// only a time there, read as everything said up to it. Before any tidy recorded one: the start of their last
    /// finished tidy you did not approve, since an approved tidy makes only the changes you approved and is handed
    /// none of your words.
    pub fn teaching_cursor(&self, employee_id: &str) -> Result<Option<TaughtCursor>> {
        if let Some(saved) = self.saved_cursor(employee_id)? {
            return Ok(Some(saved));
        }
        let last: Option<i64> = self
            .conn
            .query_row(
                "SELECT created_at FROM runs WHERE employee_id = ?1 AND json_valid(data) AND json_extract(data, '$.kind.type') = 'tidy'
                   AND state = 'succeeded' AND COALESCE(json_extract(data, '$.kind.reason'), '') != 'approved'
                 ORDER BY created_at DESC, rowid DESC LIMIT 1",
                [employee_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(last.and_then(Ts::from_timestamp_millis).map(|at| TaughtCursor { at, id: None }))
    }

    /// What you told this employee that no finished tidy was handed yet, in the order you said it.
    pub fn unreviewed(&self, employee_id: &str) -> Result<Vec<Teaching>> {
        let after = self.teaching_cursor(employee_id)?;
        self.said_to(employee_id, after.as_ref())
    }

    /// Older words of yours to this employee that tidies under an older build may have skipped, which ride later tidies
    /// once each (`tidy::skipped`). Worked out the first time it is asked, from how far tidies had got then, so
    /// nothing said after that is ever in it; `now` bounds how far back it looks.
    pub fn recovering(&self, employee_id: &str, now: Ts) -> Result<Vec<Teaching>> {
        let key = format!("{RECOVERY}:{employee_id}");
        let ids: Vec<String> = match self.meta(&key)? {
            Some(ids) => ids,
            None => {
                let ids = match self.teaching_cursor(employee_id)? {
                    Some(upto) => {
                        let mut tidies = self.tidy_runs(employee_id)?;
                        tidies.retain(|r| r.state == RunState::Succeeded);
                        tidies.reverse();
                        crate::tidy::skipped(&self.said_rows("", params![employee_id])?, &tidies, &upto, now)
                    }
                    None => vec![],
                };
                self.set_meta(&key, &ids)?;
                ids
            }
        };
        if ids.is_empty() {
            return Ok(vec![]);
        }
        let found = self.said_in(employee_id, &ids)?;
        if found.len() < ids.len() {
            self.set_meta(&key, &found.iter().map(|s| s.id.clone()).collect::<Vec<_>>())?;
        }
        Ok(found)
    }

    /// A tidy of this employee finished with `handed` in front of it: the next starts after the newest of your words
    /// it was handed, unless progress is already further on, and the older words it was handed again leave the
    /// recovery. Both land, or neither.
    pub fn reviewed(&self, employee_id: &str, handed: &Handed) -> Result<()> {
        self.tx(|| {
            // Two tidies at once may finish in either order: progress only moves forward.
            if let Some(through) = &handed.through {
                if self.saved_cursor(employee_id)?.is_none_or(|saved| through.is_past(&saved)) {
                    self.set_meta(&format!("taught_through:{employee_id}"), through)?;
                }
            }
            if !handed.recovered.is_empty() {
                let key = format!("{RECOVERY}:{employee_id}");
                let mut left: Vec<String> = self.meta(&key)?.unwrap_or_default();
                left.retain(|id| !handed.recovered.contains(id));
                self.set_meta(&key, &left)?;
            }
            Ok(())
        })
    }

    // ---- threads ----

    /// Later turns across the office, oldest first, for grouping into threads.
    pub fn reply_runs(&self) -> Result<Vec<Run>> {
        self.runs_where(
            "WHERE json_valid(data)
               AND (json_extract(data, '$.kind.type') = 'reply'
                    OR (json_extract(data, '$.kind.type') = 'answered' AND json_extract(data, '$.kind.thread') IS NOT NULL))
             ORDER BY created_at, rowid",
            &[],
        )
    }

    /// The later turns of every thread not archived whose employee still works here, oldest first.
    pub fn open_replies(&self) -> Result<Vec<Run>> {
        self.runs_where(OPEN_REPLIES_CLAUSE, &[])
    }

    /// Conversations you started with current employees and have not archived, oldest first.
    pub fn open_tasks(&self) -> Result<Vec<Run>> {
        self.runs_where(OPEN_TASKS_CLAUSE, &[])
    }

    /// Conversations you started and marked done, the most recently done `limit`, newest first.
    pub fn archived_tasks(&self, limit: u32) -> Result<Vec<Run>> {
        self.runs_where(
            "WHERE json_valid(data) AND json_extract(data, '$.kind.type') = 'task' AND json_extract(data, '$.archivedAt') IS NOT NULL
             ORDER BY json_extract(data, '$.archivedAt') DESC, rowid DESC LIMIT ?",
            &[&limit],
        )
    }

    /// The runs that continue the conversations `starts` belong to (replies, colleagues' asks and answers, delegated
    /// work), oldest first: what `threads::file` follows to put a hand-off in one Inbox row. An answer that came back
    /// into a conversation belongs to that conversation's thread, never to a row, and so does one that came back as a
    /// turn of an older build's chat.
    pub fn conversation_runs(&self, starts: &[Run]) -> Result<Vec<Run>> {
        let starts = to_json(&starts.iter().map(|r| &r.id).collect::<Vec<_>>())?;
        self.runs_where(CONVERSATION_RUNS_CLAUSE, &[&starts])
    }

    // ---- news ----

    pub fn save_news(&self, n: &News) -> Result<()> {
        self.conn.execute(
            "INSERT INTO news(id, employee_id, created_at, read_at, data) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET read_at = ?4, data = ?5",
            params![n.id, n.employee_id, ms(n.created_at), n.read_at.map(ms), to_json(n)?],
        )?;
        Ok(())
    }

    /// News for an employee that they have not read yet, oldest first.
    pub fn unread_news(&self, employee_id: &str) -> Result<Vec<News>> {
        let mut st = self.conn.prepare("SELECT data FROM news WHERE employee_id = ? AND read_at IS NULL ORDER BY created_at, rowid")?;
        let v = readable("news", st.query_map([employee_id], |r| from_row(r, 0))?)?;
        Ok(v)
    }

    /// News for an employee sent after `since`, read or not, oldest first.
    pub fn news_since(&self, employee_id: &str, since: Ts) -> Result<Vec<News>> {
        let mut st = self.conn.prepare("SELECT data FROM news WHERE employee_id = ? AND created_at > ? ORDER BY created_at, rowid")?;
        let v = readable("news", st.query_map(params![employee_id, ms(since)], |r| from_row(r, 0))?)?;
        Ok(v)
    }

    /// Makes the news `run_id`'s opening note showed unread again, for a run that never started. Returns how many.
    pub fn unread_news_of(&self, run_id: &str) -> Result<usize> {
        Ok(self.conn.execute(
            "UPDATE news SET read_at = NULL, data = json_remove(data, '$.readAt', '$.readIn') WHERE json_valid(data) AND json_extract(data, '$.readIn') = ?",
            [run_id],
        )?)
    }

    /// Makes the quiet reports `run_id`'s opening note showed unread again, for a run that did not finish.
    pub fn unread_reports_of(&self, run_id: &str) -> Result<usize> {
        Ok(self.conn.execute(
            "UPDATE news SET read_at = NULL, data = json_remove(data, '$.readAt', '$.readIn')
             WHERE json_valid(data) AND json_extract(data, '$.readIn') = ? AND json_extract(data, '$.task') IS NOT NULL",
            [run_id],
        )?)
    }

    /// The news `run_id` sent an employee, read or not, oldest first.
    pub fn news_sent_in(&self, employee_id: &str, run_id: &str) -> Result<Vec<News>> {
        let mut st = self.conn.prepare(
            "SELECT data FROM news WHERE employee_id = ?1 AND json_valid(data) AND json_extract(data, '$.sentIn') = ?2 ORDER BY created_at, rowid",
        )?;
        let v = readable("news", st.query_map(params![employee_id, run_id], |r| from_row(r, 0))?)?;
        Ok(v)
    }
}
