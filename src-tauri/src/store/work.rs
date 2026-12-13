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

/// The query that reads the piece of work of the newest run in a conversation, among `n` open pieces, which
/// `runs_by_work` serves.
pub(super) fn conversation_work_sql(n: usize) -> String {
    format!(
        "SELECT json_extract(data, '$.work') FROM runs WHERE json_valid(data) AND json_extract(data, '$.work') IN ({})
           AND (id = ? OR json_extract(data, '$.kind.toRunId') = ? OR json_extract(data, '$.kind.thread') = ?)
         ORDER BY created_at DESC, rowid DESC LIMIT 1",
        marks(n)
    )
}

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

    /// The piece of work with this id.
    pub fn work(&self, id: &str) -> Result<Option<Work>> {
        Ok(self.conn.query_row("SELECT data FROM work WHERE id = ?", [id], |r| from_row(r, 0)).optional()?)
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

    /// The open piece of work of the newest turn that has one in the conversation that starts with run `root`, the
    /// first run included. Reads the runs of the open pieces through `runs_by_work`, never every run.
    pub(super) fn open_work_in_conversation(&self, root: &str) -> Result<Option<String>> {
        let mut st = self.conn.prepare("SELECT id FROM work WHERE state = 'open'")?;
        let open: Vec<String> = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        if open.is_empty() {
            return Ok(None);
        }
        Ok(self.conn.query_row(&conversation_work_sql(open.len()), params_from_iter(open.iter().map(String::as_str).chain([root; 3])), |r| r.get(0)).optional()?)
    }

    /// The open piece of work a new run takes from where it came, when nothing set one: the check it brings back, the
    /// newest turn in an open piece of the conversation it is a turn of, for an answer the run that asked, then the run
    /// it was handed from. A closed piece is skipped. None for a run that brings held reports, which may each belong to
    /// different work.
    pub(super) fn inherited_work(&self, run: &Run) -> Result<Option<String>> {
        if !run.reports.is_empty() {
            return Ok(None);
        }
        let open = |w: Option<String>| -> Result<Option<String>> {
            Ok(match w {
                Some(id) if self.work(&id)?.is_some_and(|w| w.state == WorkState::Open) => Some(id),
                _ => None,
            })
        };
        let of_run = |id: &str| -> Result<Option<String>> { open(self.run(id)?.and_then(|r| r.run.work)) };
        if let Some(w) = open(run.check_id().map(|id| self.check(id)).transpose()?.flatten().and_then(|c| c.work))? {
            return Ok(Some(w));
        }
        if let Some(w) = run.reply_to().map(|root| self.open_work_in_conversation(root)).transpose()?.flatten() {
            return Ok(Some(w));
        }
        if let RunKind::Answered { asked_run_id, .. } = &run.kind {
            let asker = self.run(asked_run_id)?.and_then(|r| r.run.parent_run_id().map(String::from));
            if let Some(w) = asker.as_deref().map(of_run).transpose()?.flatten() {
                return Ok(Some(w));
            }
        }
        Ok(run.upstream().map(of_run).transpose()?.flatten())
    }
}
