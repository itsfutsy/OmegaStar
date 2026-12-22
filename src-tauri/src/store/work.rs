//! Pieces of work, and what is attached to them.

use super::*;
use rusqlite::params_from_iter;

/// `?, ?, ?` for `n` values in an `IN (...)`.
fn marks(n: usize) -> String {
    vec!["?"; n].join(", ")
}

/// The clause after `SELECT data FROM runs` that reads the runs in `n` pieces of work, which `runs_by_work` serves.
pub(super) fn runs_in_work_clause(n: usize) -> String {
    format!("WHERE json_valid(data) AND json_extract(data, '$.work') IN ({}) ORDER BY created_at, rowid", marks(n))
}

/// The query that reads the open checks in `n` pieces of work, which `checks_by_work` serves.
pub(super) fn open_checks_in_work_sql(n: usize) -> String {
    format!("SELECT data FROM checks WHERE state = 'open' AND json_valid(data) AND json_extract(data, '$.work') IN ({}) ORDER BY due_at", marks(n))
}

/// The clause after `SELECT data FROM runs` that reads the later turns of a conversation, newest first, by its first
/// run's id, which `runs_by_turn_of` serves.
pub(super) const TURNS_OF_CLAUSE: &str = "WHERE json_valid(data)
   AND coalesce(json_extract(data, '$.kind.toRunId'), json_extract(data, '$.kind.thread')) = ?
 ORDER BY created_at DESC, rowid DESC";

/// The query that reads the open pieces of work `n` runs started, newest first, which `work_by_run` serves.
pub(super) fn open_work_started_sql(n: usize) -> String {
    format!(
        "SELECT data FROM work WHERE state = 'open' AND json_valid(data) AND json_extract(data, '$.runId') IN ({}) ORDER BY created_at DESC, rowid DESC",
        marks(n)
    )
}

/// The query that reads the open pieces of work with no run queued, working or made since `?1` (in ms), and something
/// in them from `?2` on: made then (in ms), or a run that ended then (`?3`, the same time as runs store it).
/// `+w.id` drops the column's type, without which `runs_by_work` cannot serve it.
pub(super) const QUIET_WORK: &str = "SELECT data FROM work w WHERE state = 'open' AND created_at < ?1
   AND NOT EXISTS (SELECT 1 FROM runs r WHERE json_valid(r.data) AND json_extract(r.data, '$.work') = +w.id
                   AND (r.state IN ('queued', 'running') OR r.created_at > ?1))
   AND (created_at >= ?2 OR EXISTS (SELECT 1 FROM runs r WHERE json_valid(r.data) AND json_extract(r.data, '$.work') = +w.id
                                    AND json_extract(r.data, '$.endedAt') >= ?3))
 ORDER BY created_at";

impl Store {
    /// Saves a piece of work, new or changed.
    pub fn save_work(&self, w: &Work) -> Result<()> {
        self.conn.execute(
            "INSERT INTO work(id, owner, state, created_at, data) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET owner = ?2, state = ?3, data = ?5",
            params![w.id, w.owner, w.state.as_str(), ms(w.created_at), to_json(w)?],
        )?;
        Ok(())
    }

    /// Adds `w` as waiting on its piece of work, unless that employee waits on it already. True when added.
    pub fn add_waiter(&self, w: &Waiter) -> Result<bool> {
        Ok(self.conn.execute(
            "INSERT INTO waiters(work_id, employee_id, data) VALUES (?1, ?2, ?3) ON CONFLICT(work_id, employee_id) DO NOTHING",
            params![w.work_id, w.employee_id, to_json(w)?],
        )? == 1)
    }

    /// Records that waiter `w` was told its piece of work closed, at `w.delivered_at`.
    pub fn save_waiter(&self, w: &Waiter) -> Result<()> {
        self.conn.execute(
            "UPDATE waiters SET data = ?3 WHERE work_id = ?1 AND employee_id = ?2",
            params![w.work_id, w.employee_id, to_json(w)?],
        )?;
        Ok(())
    }

    /// The colleagues waiting on any of these pieces of work, told or not, oldest first.
    pub fn waiters(&self, ids: &[String]) -> Result<Vec<Waiter>> {
        if ids.is_empty() {
            return Ok(vec![]);
        }
        let sql = format!("SELECT data FROM waiters WHERE work_id IN ({}) ORDER BY rowid", marks(ids.len()));
        let mut st = self.conn.prepare(&sql)?;
        let v = readable("waiters", st.query_map(params_from_iter(ids), |r| from_row(r, 0))?)?;
        Ok(v)
    }

    /// The piece of work with this id.
    pub fn work(&self, id: &str) -> Result<Option<Work>> {
        Ok(self.conn.query_row("SELECT data FROM work WHERE id = ?", [id], |r| from_row(r, 0)).optional()?)
    }

    /// The open pieces of work that may have last moved between `since` and `before` (`QUIET_WORK`): the few whose runs
    /// are worth reading to tell.
    pub fn quiet_work(&self, since: Ts, before: Ts) -> Result<Vec<Work>> {
        // The stored times compare as text: a second's leeway keeps every later one.
        let ended = serde_json::to_value(since - chrono::Duration::seconds(1))?;
        let mut st = self.conn.prepare(QUIET_WORK)?;
        let v = readable("work", st.query_map(params![ms(before), ms(since), ended.as_str()], |r| from_row(r, 0))?)?;
        Ok(v)
    }

    /// The pieces of work run `run_id` closed, oldest first.
    pub fn work_closed_in(&self, run_id: &str) -> Result<Vec<Work>> {
        let mut st = self.conn.prepare("SELECT data FROM work WHERE state != 'open' AND json_valid(data) AND json_extract(data, '$.closedIn') = ? ORDER BY created_at")?;
        let v = readable("work", st.query_map([run_id], |r| from_row(r, 0))?)?;
        Ok(v)
    }

    /// The open pieces of work `owner` answers for, oldest first.
    pub fn open_work_of(&self, owner: &str) -> Result<Vec<Work>> {
        let mut st = self.conn.prepare("SELECT data FROM work WHERE owner = ? AND state = 'open' ORDER BY created_at")?;
        let v = readable("work", st.query_map([owner], |r| from_row(r, 0))?)?;
        Ok(v)
    }

    /// The pieces of work with these ids, oldest first.
    pub fn works(&self, ids: &[String]) -> Result<Vec<Work>> {
        if ids.is_empty() {
            return Ok(vec![]);
        }
        let mut st = self.conn.prepare(&format!("SELECT data FROM work WHERE id IN ({}) ORDER BY created_at", marks(ids.len())))?;
        let v = readable("work", st.query_map(params_from_iter(ids), |r| from_row(r, 0))?)?;
        Ok(v)
    }

    /// Every run attached to any of these pieces of work, oldest first, in one read.
    pub fn runs_in_work(&self, ids: &[String]) -> Result<Vec<Run>> {
        if ids.is_empty() {
            return Ok(vec![]);
        }
        let p: Vec<&dyn rusqlite::ToSql> = ids.iter().map(|id| id as &dyn rusqlite::ToSql).collect();
        self.runs_where(&runs_in_work_clause(ids.len()), &p)
    }

    /// The open checks and waits attached to any of these pieces of work, soonest due first.
    pub fn open_checks_in_work(&self, ids: &[String]) -> Result<Vec<Check>> {
        if ids.is_empty() {
            return Ok(vec![]);
        }
        let mut st = self.conn.prepare(&open_checks_in_work_sql(ids.len()))?;
        let v = readable("checks", st.query_map(params_from_iter(ids), |r| from_row(r, 0))?)?;
        Ok(v)
    }

    /// The piece of work what runs `turns`, newest first, make or bring back joins when nothing names one: the first
    /// one's own piece while it is open, else the newest open piece it started, then the same for the next. A closed
    /// piece is never the answer, so nothing new joins one by itself.
    fn default_work_of(&self, turns: &[Run]) -> Result<Option<String>> {
        if turns.is_empty() {
            return Ok(None);
        }
        let held: Vec<String> = turns.iter().filter_map(|r| r.work.clone()).collect();
        let open: HashSet<String> = self.works(&held)?.into_iter().filter(|w| w.state == WorkState::Open).map(|w| w.id).collect();
        let ids: Vec<&str> = turns.iter().map(|r| r.id.as_str()).collect();
        let mut st = self.conn.prepare(&open_work_started_sql(ids.len()))?;
        let started: Vec<Work> = readable("work", st.query_map(params_from_iter(&ids), |r| from_row(r, 0))?)?;
        for turn in turns {
            if let Some(w) = turn.work.as_ref().filter(|w| open.contains(*w)) {
                return Ok(Some(w.clone()));
            }
            if let Some(w) = started.iter().find(|w| w.run_id == turn.id) {
                return Ok(Some(w.id.clone()));
            }
        }
        Ok(None)
    }

    /// The piece of work what run `run_id` makes joins when nothing names one (`default_work_of`).
    pub fn default_work(&self, run_id: &str) -> Result<Option<String>> {
        match self.run(run_id)? {
            Some(r) => self.default_work_of(&[r.run]),
            None => Ok(None),
        }
    }

    /// Later turns of one thread, newest first, using the index on its root id.
    pub fn turns_of(&self, root: &str) -> Result<Vec<Run>> {
        self.runs_where(TURNS_OF_CLAUSE, &[&root])
    }

    /// The piece of work the next turn of the conversation that starts with run `root` joins: `default_work_of` its
    /// turns, newest first, the first run last. Reads only this conversation's turns.
    fn conversation_work(&self, root: &str) -> Result<Option<String>> {
        let mut turns = self.turns_of(root)?;
        turns.extend(self.run(root)?.map(|r| r.run));
        self.default_work_of(&turns)
    }

    /// The open piece of work a new run takes from where it came, when nothing set one: the check it brings back while
    /// its piece is open, then the default piece (`default_work_of`) of the conversation it is a turn of, of the run that
    /// asked for an answer, or of the run it was handed from. None for a run that brings held reports, which may each
    /// belong to different work.
    pub(super) fn inherited_work(&self, run: &Run) -> Result<Option<String>> {
        if !run.reports.is_empty() {
            return Ok(None);
        }
        let checked = run.check_id().map(|id| self.check(id)).transpose()?.flatten().and_then(|c| c.work);
        if let Some(w) = checked.map(|id| self.work(&id)).transpose()?.flatten().filter(|w| w.state == WorkState::Open) {
            return Ok(Some(w.id));
        }
        if let Some(w) = run.reply_to().map(|root| self.conversation_work(root)).transpose()?.flatten() {
            return Ok(Some(w));
        }
        if let RunKind::Answered { asked_run_id, .. } = &run.kind {
            let asker = self.run(asked_run_id)?.and_then(|r| r.run.parent_run_id().map(String::from));
            if let Some(w) = asker.as_deref().map(|id| self.default_work(id)).transpose()?.flatten() {
                return Ok(Some(w));
            }
        }
        Ok(run.upstream().map(|id| self.default_work(id)).transpose()?.flatten())
    }
}
