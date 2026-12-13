//! When each skill was last used, and every revision of a skill file.

use super::*;

impl Store {
    // ---- skill use ----

    /// Records that a run used `skills` at `at`, keeping each skill's latest use.
    pub fn record_skill_use(&self, employee_id: &str, skills: &HashSet<String>, at: Ts) -> Result<()> {
        for skill in skills {
            self.conn.execute(
                "INSERT INTO skill_use(employee_id, skill, used_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT(employee_id, skill) DO UPDATE SET used_at = MAX(used_at, ?3)",
                params![employee_id, skill, ms(at)],
            )?;
        }
        Ok(())
    }

    /// When each of an employee's skills was last used, and since when uses have been recorded at all.
    pub fn skill_use(&self, employee_id: &str) -> Result<(Vec<(String, Ts)>, Ts)> {
        let mut st = self.conn.prepare("SELECT skill, used_at FROM skill_use WHERE employee_id = ?")?;
        let rows = st.query_map([employee_id], |r| Ok((r.get(0)?, Ts::from_timestamp_millis(r.get(1)?).unwrap_or_default())))?;
        let used = rows.collect::<rusqlite::Result<_>>()?;
        Ok((used, self.meta("skill_use_counted_since")?.unwrap_or_else(chrono::Utc::now)))
    }

    // ---- reference keepers ----

    /// The slug of the colleague who keeps the shared reference `name` (its file name), in lower case: the only place
    /// a keeper is read from. `None` when nobody does.
    pub fn reference_keeper(&self, name: &str) -> Result<Option<String>> {
        Ok(self.conn.query_row("SELECT slug FROM reference_keepers WHERE name = ?", [name], |r| r.get(0)).optional()?)
    }

    /// Makes `slug` (lower-cased) the keeper of the shared reference `name`, or nobody with `None`.
    pub fn set_reference_keeper(&self, name: &str, slug: Option<&str>) -> Result<()> {
        match slug {
            Some(slug) => self.conn.execute(
                "INSERT INTO reference_keepers(name, slug, at) VALUES (?1, ?2, ?3) ON CONFLICT(name) DO UPDATE SET slug = ?2, at = ?3",
                params![name, slug.to_lowercase(), ms(chrono::Utc::now())],
            )?,
            None => self.conn.execute("DELETE FROM reference_keepers WHERE name = ?", [name])?,
        };
        Ok(())
    }

    /// Once: records `keepers` (file name to slug), each reference's keeper as its top line named it when this build
    /// first opened the office, beside any already recorded. Whether it recorded them, so a second call changes nothing.
    pub fn seed_reference_keepers(&self, keepers: &BTreeMap<String, String>) -> Result<bool> {
        if self.meta::<bool>("reference_keepers_seeded")?.unwrap_or(false) {
            return Ok(false);
        }
        self.tx(|| {
            for (name, slug) in keepers {
                self.conn.execute(
                    "INSERT OR IGNORE INTO reference_keepers(name, slug, at) VALUES (?1, ?2, ?3)",
                    params![name, slug.to_lowercase(), ms(chrono::Utc::now())],
                )?;
            }
            self.set_meta("reference_keepers_seeded", &true)
        })?;
        Ok(true)
    }

    // ---- long skills a tidy decided about ----

    /// What tidies decided about `employee_id`'s skill files they left getting long, one record per file.
    pub fn size_decisions(&self, employee_id: &str) -> Result<Vec<SizeDecision>> {
        let mut st = self.conn.prepare("SELECT skill, file, size, outcome, reason, run_id, at FROM size_decisions WHERE employee_id = ? ORDER BY skill, file")?;
        let rows = st.query_map([employee_id], |r| {
            Ok(SizeDecision {
                skill: r.get(0)?,
                file: r.get(1)?,
                size: usize::try_from(r.get::<_, i64>(2)?).unwrap_or(0),
                outcome: SizeOutcome::parse(&r.get::<_, String>(3)?),
                reason: r.get(4)?,
                run_id: r.get(5)?,
                at: Ts::from_timestamp_millis(r.get(6)?).unwrap_or_default(),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Replaces every record of `employee_id`'s long skill files with `decisions`, at once.
    pub fn set_size_decisions(&self, employee_id: &str, decisions: &[SizeDecision]) -> Result<()> {
        self.tx(|| {
            self.conn.execute("DELETE FROM size_decisions WHERE employee_id = ?", [employee_id])?;
            for d in decisions {
                self.conn.execute(
                    "INSERT INTO size_decisions(employee_id, skill, file, size, outcome, reason, run_id, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![employee_id, d.skill, d.file, i64::try_from(d.size).unwrap_or(i64::MAX), d.outcome.as_str(), d.reason, d.run_id, ms(d.at)],
                )?;
            }
            Ok(())
        })
    }

    // ---- skill revisions ----

    pub fn insert_revision(&self, employee_id: &str, r: &SkillRevision) -> Result<()> {
        self.conn.execute(
            "INSERT INTO skill_revisions(id, employee_id, run_id, at, data) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![r.id, employee_id, r.run_id, ms(r.at), to_json(r)?],
        )?;
        Ok(())
    }

    /// The revisions of one file since `since`, oldest first.
    pub fn file_revisions(&self, employee_id: &str, skill: &str, file: &str, since: Ts) -> Result<Vec<SkillRevision>> {
        let mut st = self.conn.prepare(
            "SELECT data FROM skill_revisions WHERE employee_id = ?1 AND at >= ?2 AND json_valid(data)
               AND json_extract(data, '$.skill') = ?3 AND json_extract(data, '$.file') = ?4
             ORDER BY at, rowid",
        )?;
        let v = readable("skill_revisions", st.query_map(params![employee_id, ms(since), skill, file], |r| from_row(r, 0))?)?;
        Ok(v)
    }

    /// Every employee's revisions of one shared file (the company page or a reference) since `since`, oldest first.
    pub fn shared_file_revisions(&self, skill: &str, file: &str, since: Ts) -> Result<Vec<SkillRevision>> {
        let mut st = self.conn.prepare(
            "SELECT data FROM skill_revisions WHERE at >= ?1 AND json_valid(data)
               AND json_extract(data, '$.skill') = ?2 AND json_extract(data, '$.file') = ?3
             ORDER BY at, rowid",
        )?;
        let v = readable("skill_revisions", st.query_map(params![ms(since), skill, file], |r| from_row(r, 0))?)?;
        Ok(v)
    }

    /// (skill, file) of every file a run's revisions since `since` changed.
    pub fn run_files(&self, employee_id: &str, run_id: &str, since: Ts) -> Result<Vec<(String, String)>> {
        let mut st = self.conn.prepare(
            "SELECT DISTINCT json_extract(data, '$.skill'), json_extract(data, '$.file') FROM skill_revisions
             WHERE employee_id = ?1 AND at >= ?2 AND run_id = ?3 AND json_valid(data)",
        )?;
        let rows = st.query_map(params![employee_id, ms(since), run_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Credits a revision recorded with no run to the run that made it.
    pub fn credit_revision(&self, id: &str, run_id: &str) -> Result<()> {
        self.conn.execute("UPDATE skill_revisions SET run_id = ?2, data = json_set(data, '$.runId', ?2) WHERE id = ?1 AND json_valid(data)", params![id, run_id])?;
        Ok(())
    }

    pub fn revisions(&self, employee_id: &str) -> Result<Vec<SkillRevision>> {
        let mut st = self
            .conn
            .prepare("SELECT data FROM skill_revisions WHERE employee_id = ? ORDER BY at DESC, rowid DESC")?;
        let v = readable("skill_revisions", st.query_map([employee_id], |r| from_row(r, 0))?)?;
        Ok(v)
    }

    /// Hands `each` every revision OmegaStar keeps of the employee's own skills, oldest first, by any run or by hand,
    /// one at a time, so the whole history is never in memory at once.
    pub fn each_revision(&self, employee_id: &str, each: impl FnMut(SkillRevision)) -> Result<()> {
        let mut st = self.conn.prepare(
            "SELECT data FROM skill_revisions WHERE employee_id = ?1 AND json_valid(data)
               AND json_extract(data, '$.skill') NOT LIKE '@%' ORDER BY at, rowid",
        )?;
        each_readable("skill_revisions", st.query_map(params![employee_id], |r| from_row(r, 0))?, each)?;
        Ok(())
    }

    /// (skill, file, when) of every edit since `since`, without the file texts.
    pub fn edits_since(&self, employee_id: &str, since: Ts) -> Result<Vec<(String, String, Ts)>> {
        let mut st = self.conn.prepare(
            "SELECT json_extract(data, '$.skill'), json_extract(data, '$.file'), at FROM skill_revisions WHERE employee_id = ? AND at >= ?",
        )?;
        let rows = st.query_map(params![employee_id, ms(since)], |r| {
            let at: i64 = r.get(2)?;
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, Ts::from_timestamp_millis(at).unwrap_or_default()))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// A revision with the employee it belongs to.
    pub fn revision(&self, id: &str) -> Result<Option<(String, SkillRevision)>> {
        Ok(self
            .conn
            .query_row("SELECT employee_id, data FROM skill_revisions WHERE id = ?", [id], |r| {
                Ok((r.get(0)?, from_row(r, 1)?))
            })
            .optional()?)
    }

    /// Skill revisions since `since` that an employee's runs made with nobody watching (not in a conversation
    /// with you, a tidy or an organize), each with its run, newest first. Pseudo-skills like the company page
    /// are left out: OmegaStar guards those.
    pub fn unattended_revisions(&self, employee_id: &str, since: Ts) -> Result<Vec<(SkillRevision, Run)>> {
        let mut st = self.conn.prepare(
            "SELECT r.data, runs.data FROM skill_revisions r JOIN runs ON runs.id = r.run_id
             WHERE r.employee_id = ?1 AND r.at >= ?2 AND json_valid(r.data) AND json_valid(runs.data)
               AND json_extract(runs.data, '$.kind.type') NOT IN ('chat', 'task', 'reply', 'tidy', 'organize')
               AND json_extract(r.data, '$.skill') NOT LIKE '@%'
             ORDER BY r.at DESC",
        )?;
        let v = readable("skill_revisions", st.query_map(params![employee_id, ms(since)], |r| Ok((from_row(r, 0)?, from_row(r, 1)?)))?)?;
        Ok(v)
    }

    /// The file was recorded as changed since `since`, by one employee or by anyone.
    pub fn revised_since(&self, skill: &str, file: &str, employee_id: Option<&str>, since: Ts) -> Result<bool> {
        Ok(self
            .conn
            .query_row(
                "SELECT 1 FROM skill_revisions WHERE json_extract(data, '$.skill') = ?1 AND json_extract(data, '$.file') = ?2
                   AND (?3 IS NULL OR employee_id = ?3) AND at >= ?4 LIMIT 1",
                params![skill, file, employee_id, ms(since)],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }
}
