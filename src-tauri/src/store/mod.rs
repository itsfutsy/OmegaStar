//! SQLite persistence. Each domain object is stored as its JSON form in `data`, with the columns
//! the Office queries on derived from it in exactly one place (each domain's save functions).

use crate::log::log;
use crate::model::*;
use crate::upgrade::Upgrades;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, Row};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;
use std::sync::Mutex;

pub use requests::{RequestFilter, RequestRun};

pub struct Store {
    conn: Connection,
}

/// The whole schema. Every statement is idempotent, so opening an existing office changes nothing.
const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS employees(id TEXT PRIMARY KEY, slug TEXT NOT NULL UNIQUE, departed_at INTEGER, data TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS people(id TEXT PRIMARY KEY, removed_at INTEGER, data TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS schedules(id TEXT PRIMARY KEY, employee_id TEXT NOT NULL, last_slot INTEGER NOT NULL, data TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS schedules_by_employee ON schedules(employee_id);
CREATE TABLE IF NOT EXISTS runs(
  id TEXT PRIMARY KEY,
  employee_id TEXT NOT NULL,
  lane TEXT NOT NULL,
  state TEXT NOT NULL,
  schedule_id TEXT,
  slot INTEGER,
  parent_run_id TEXT,
  request_id TEXT,
  session TEXT NOT NULL,
  inited INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL,
  data TEXT NOT NULL,
  UNIQUE(schedule_id, slot)
);
CREATE TABLE IF NOT EXISTS run_execution(
  run_id TEXT PRIMARY KEY REFERENCES runs(id) ON DELETE CASCADE, config TEXT NOT NULL, attempts INTEGER NOT NULL
);
DROP INDEX IF EXISTS runs_one_running_per_lane;
CREATE UNIQUE INDEX IF NOT EXISTS runs_one_running_per_session ON runs(session) WHERE state = 'running';
CREATE UNIQUE INDEX IF NOT EXISTS runs_one_follow_up ON runs(request_id) WHERE request_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS runs_by_employee ON runs(employee_id, created_at);
CREATE INDEX IF NOT EXISTS runs_by_state ON runs(state, created_at);
CREATE INDEX IF NOT EXISTS runs_by_parent ON runs(parent_run_id);
CREATE INDEX IF NOT EXISTS runs_by_work ON runs(json_extract(data, '$.work')) WHERE json_valid(data);
CREATE INDEX IF NOT EXISTS runs_by_turn_of ON runs(coalesce(json_extract(data, '$.kind.toRunId'), json_extract(data, '$.kind.thread'))) WHERE json_valid(data);
CREATE TABLE IF NOT EXISTS requests(
  id TEXT PRIMARY KEY, person_id TEXT NOT NULL, employee_id TEXT NOT NULL, state TEXT NOT NULL,
  created_at INTEGER NOT NULL, data TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS skill_revisions(
  id TEXT PRIMARY KEY, employee_id TEXT NOT NULL, run_id TEXT, at INTEGER NOT NULL, data TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS revisions_by_employee ON skill_revisions(employee_id, at);
CREATE TABLE IF NOT EXISTS proposals(
  id TEXT PRIMARY KEY, employee_id TEXT NOT NULL, state TEXT NOT NULL, created_at INTEGER NOT NULL, data TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS proposals_by_state ON proposals(state, created_at);
CREATE TABLE IF NOT EXISTS checks(
  id TEXT PRIMARY KEY, employee_id TEXT NOT NULL, state TEXT NOT NULL, due_at INTEGER NOT NULL, created_at INTEGER NOT NULL, data TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS checks_by_employee ON checks(employee_id, state, due_at);
CREATE INDEX IF NOT EXISTS checks_by_work ON checks(json_extract(data, '$.work')) WHERE json_valid(data);
CREATE TABLE IF NOT EXISTS news(
  id TEXT PRIMARY KEY, employee_id TEXT NOT NULL, created_at INTEGER NOT NULL, read_at INTEGER, data TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS news_by_employee ON news(employee_id, read_at, created_at);
CREATE TABLE IF NOT EXISTS work(
  id TEXT PRIMARY KEY, owner TEXT NOT NULL, state TEXT NOT NULL, created_at INTEGER NOT NULL, data TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS work_by_owner ON work(owner, state);
CREATE INDEX IF NOT EXISTS work_by_run ON work(json_extract(data, '$.runId')) WHERE json_valid(data);
CREATE TABLE IF NOT EXISTS waiters(
  work_id TEXT NOT NULL, employee_id TEXT NOT NULL, data TEXT NOT NULL, PRIMARY KEY(work_id, employee_id)
);
CREATE TABLE IF NOT EXISTS skill_use(employee_id TEXT NOT NULL, skill TEXT NOT NULL, used_at INTEGER NOT NULL, PRIMARY KEY(employee_id, skill));
CREATE TABLE IF NOT EXISTS condition_results(
  schedule_id TEXT PRIMARY KEY, condition TEXT NOT NULL, last_at INTEGER NOT NULL, last_outcome TEXT NOT NULL, last_failure TEXT,
  saved INTEGER NOT NULL DEFAULT 0, failures INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS reference_keepers(name TEXT PRIMARY KEY, slug TEXT NOT NULL, at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS size_decisions(
  employee_id TEXT NOT NULL, skill TEXT NOT NULL, file TEXT NOT NULL, size INTEGER NOT NULL, outcome TEXT NOT NULL, reason TEXT NOT NULL,
  run_id TEXT NOT NULL, at INTEGER NOT NULL, PRIMARY KEY(employee_id, skill, file)
);
"#;

/// The file the office database lives in, inside the data folder.
pub const DB_FILE: &str = "office.db";

/// The meta key an older build kept the restructure under: (when it was set, the employees still due a tidy that rewrites
/// their skills as how things are now). It is version 1 of the office upgrade (`UPGRADE`), read once and left as it was.
const RESTRUCTURE_DUE: &str = "restructure_due";

/// The meta key of the office upgrade (`upgrade::Upgrades`).
const UPGRADE: &str = "office_upgrade";
/// The meta key of the ids of the employees whose first rewritten page you said yes to (`approve_rewrites`).
const REWRITES: &str = "skill_rewrites_approved";

/// The meta key of the last backup's outcome, which the backup's own hash leaves out.
pub const BACKUP_STATUS: &str = "backup_status";

/// How many messages of your own you send before the sidebar's one-time asks (`SidebarAsk`) come due.
const ASK_AFTER: i64 = 30;

/// Where a `SidebarAsk` stands, kept under its meta key (absent: `Counting`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum AskState {
    /// Fewer than `ASK_AFTER` of your own messages so far.
    #[default]
    Counting,
    /// The sidebar asks until you answer.
    Due,
    /// You took it up or said no thanks, so it never asks again.
    Answered,
}

/// The kinds of finished run the Inbox and Archive list as reports (`Store::reports`), as SQL terms. `json_valid`
/// goes first: a JSON function on a row that is not JSON fails the whole query.
macro_rules! report_kind {
    () => {
        "json_valid(data) AND lane = 'work'
                 AND json_extract(data, '$.kind.type') IS NOT 'reply'
                 AND json_extract(data, '$.kind.type') IS NOT 'replyCheck'
                 AND json_extract(data, '$.kind.type') IS NOT 'waitLook'
                 AND json_extract(data, '$.kind.type') IS NOT 'task'"
    };
}

/// A run you have not archived that might need you (`threads::could_need_you`), as SQL terms.
macro_rules! could_need_you {
    () => {
        "json_extract(data, '$.archivedAt') IS NULL
                 AND CASE WHEN json_valid(data) THEN
                       COALESCE(json_array_length(data, '$.needsYou'), 0) > 0
                       OR (COALESCE(json_array_length(data, '$.denials'), 0) > 0 AND json_extract(data, '$.kind.type') IS NOT 'tidy')
                       OR state IN ('failed', 'lost')
                       OR json_extract(data, '$.repliedAt') IS NOT NULL
                       OR json_extract(data, '$.steered') = 1
                     ELSE 0 END"
    };
}

/// A conversation you started and have not archived, as SQL terms.
macro_rules! open_task {
    () => {
        "json_valid(data) AND json_extract(data, '$.kind.type') = 'task' AND json_extract(data, '$.archivedAt') IS NULL"
    };
}

/// A run with a card you put off with Later (`Card::put_off`), as SQL terms.
macro_rules! put_off {
    () => {
        "json_valid(data) AND (instr(json_extract(data, '$.cards'), '\"parked\":true') > 0
                 OR instr(json_extract(data, '$.cards'), '\"backAt\":\"') > 0)"
    };
}

/// The indexes the Inbox reads through, so it opens only the runs it shows however long the office's history is. An
/// office keeps an index it already has, so one whose terms change needs a new name, and a `DROP` of the old one.
const INBOX_INDEXES: &str = concat!(
    "CREATE INDEX IF NOT EXISTS runs_that_could_need_you ON runs(created_at) WHERE ",
    report_kind!(),
    " AND ",
    could_need_you!(),
    ";
CREATE INDEX IF NOT EXISTS runs_open_tasks ON runs(created_at) WHERE ",
    open_task!(),
    ";
CREATE INDEX IF NOT EXISTS runs_put_off ON runs(created_at) WHERE ",
    put_off!(),
    ";
CREATE INDEX IF NOT EXISTS runs_by_answer_to ON runs(json_extract(data, '$.kind.askedRunId')) WHERE json_valid(data);"
);

/// The states of a run not finished yet (`RunState::is_finished`), as an SQL list.
macro_rules! active {
    () => {
        "('queued', 'running')"
    };
}

/// Each card of a run's row, as `c`.
macro_rules! cards {
    () => {
        "json_each(CASE WHEN json_valid(data) THEN data ELSE '{}' END, '$.cards') c"
    };
}

/// A card `c` still waiting on you (`Card::waiting`): no answer yet, or put off with Later.
macro_rules! card_waiting {
    () => {
        "(json_extract(c.value, '$.answer') IS NULL
                             OR json_extract(c.value, '$.backAt') IS NOT NULL OR json_extract(c.value, '$.parked') = 1)"
    };
}

/// Whether routine run `r` reached someone: it notified you or handed work to a colleague (`RoutineUsage::reached`).
macro_rules! routine_reached {
    () => {
        "(COALESCE(json_array_length(r.data, '$.needsYou'), 0) > 0 OR EXISTS (SELECT 1 FROM runs c WHERE c.parent_run_id = r.id))"
    };
}

/// The schedule ids of due checks (`CHECK_PREFIX`), as a LIKE pattern.
macro_rules! check_run {
    () => {
        "'check:%'"
    };
}

mod cards;
mod inbox;
mod org;
mod requests;
mod runs;
mod skills;
mod work;
#[cfg(test)]
mod tests;

fn ms(t: Ts) -> i64 {
    t.timestamp_millis()
}

fn to_json<T: Serialize>(v: &T) -> Result<String> {
    Ok(serde_json::to_string(v)?)
}

/// The error names the row by the start of its JSON, which begins with the row's id.
fn from_row<T: DeserializeOwned>(row: &Row, idx: usize) -> rusqlite::Result<T> {
    let s: String = row.get(idx)?;
    serde_json::from_str(&s).map_err(|e| {
        let head: String = s.chars().take(60).collect();
        rusqlite::Error::FromSqlConversionFailure(idx, rusqlite::types::Type::Text, Box::new(AppError::internal(format!("{e} in {head}"))))
    })
}

fn record(r: &Row) -> rusqlite::Result<RunRecord> {
    Ok(RunRecord { run: from_row(r, 0)?, session: r.get(1)? })
}

/// The rows this build can read. A row it cannot (written by a newer build, or damaged) is left out
/// and logged once per process, so one bad row never hides every other one.
fn readable<T>(table: &str, rows: impl Iterator<Item = rusqlite::Result<T>>) -> Result<Vec<T>> {
    let mut v = vec![];
    each_readable(table, rows, |r| v.push(r))?;
    Ok(v)
}

/// Hands `each` the rows this build can read, one at a time, leaving out and logging the rest as `readable` does.
fn each_readable<T>(table: &str, rows: impl Iterator<Item = rusqlite::Result<T>>, mut each: impl FnMut(T)) -> Result<()> {
    static LOGGED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    for row in rows {
        match row {
            Ok(r) => each(r),
            Err(err @ rusqlite::Error::FromSqlConversionFailure(..)) => {
                if LOGGED.lock().unwrap_or_else(|e| e.into_inner()).insert(err.to_string()) {
                    log!("left out a {table} row this build cannot read: {err}");
                }
            }
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

pub struct RunRecord {
    pub run: Run,
    pub session: String,
}

impl Store {
    /// A read-only connection of its own to the office database at `path`, for a long read that must not hold the
    /// office's lock on its store: WAL lets it read while that store writes. It migrates and changes nothing.
    pub fn reader(path: &Path) -> Result<Store> {
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        Ok(Store { conn })
    }

    pub fn open(path: &Path) -> Result<Store> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(&format!("BEGIN; {SCHEMA} {INBOX_INDEXES} COMMIT;"))?;
        let store = Store { conn };
        store.migrate_cards()?;
        store.drop_unrecorded_revisions()?;
        store.surface_hidden_cards()?;
        store.mark_upgrades_due()?;
        if store.meta::<Ts>("skill_use_counted_since")?.is_none() {
            store.set_meta("skill_use_counted_since", &chrono::Utc::now())?;
        }
        if store.meta::<Ts>("typed_answers_since")?.is_none() {
            store.set_meta("typed_answers_since", &chrono::Utc::now())?;
        }
        store.count_asks()?;
        Ok(store)
    }

    /// Once: deletes the revisions older builds recorded of files that skill snapshots now leave out, as
    /// `own_skills` does: anything in a dependency or cache folder, and data files. Nobody wrote them, and they
    /// were most of the table.
    fn drop_unrecorded_revisions(&self) -> Result<()> {
        const DIRS: [&str; 5] = ["node_modules", "__pycache__", ".cache", ".venv", ".git"];
        const EXTS: [&str; 3] = ["json", "jsonl", "csv"];
        if self.meta::<bool>("unrecorded_revisions_dropped")?.unwrap_or(false) {
            return Ok(());
        }
        let left_out: Vec<String> = DIRS.iter().map(|d| format!("instr(f, '/{d}/') > 0")).chain(EXTS.iter().map(|x| format!("f LIKE '%.{x}'"))).collect();
        self.tx(|| {
            let n = self.conn.execute(
                &format!(
                    "DELETE FROM skill_revisions WHERE id IN (
                       SELECT id FROM (SELECT id, '/' || json_extract(data, '$.file') AS f FROM skill_revisions
                                       WHERE json_valid(data) AND json_extract(data, '$.skill') NOT LIKE '@%')
                       WHERE {})",
                    left_out.join(" OR ")
                ),
                [],
            )?;
            if n > 0 {
                log!("deleted {n} skill revisions of dependency and data files, which skills no longer record");
            }
            self.set_meta("unrecorded_revisions_dropped", &true)
        })
    }

    /// Once: an approved tidy filed with a card you never answered comes back to the Inbox. Older builds filed a tidy
    /// the moment you approved it, whatever else it asked, so the card left your Inbox while its employee was still
    /// told it waited on you. Your approval answered the tidy's own flags, so only its cards keep it there.
    fn surface_hidden_cards(&self) -> Result<()> {
        if self.meta::<bool>("hidden_cards_surfaced")?.unwrap_or(false) {
            return Ok(());
        }
        self.tx(|| {
            let filed = self.runs_where(
                concat!("WHERE json_valid(data) AND json_extract(data, '$.approvedAt') IS NOT NULL AND json_extract(data, '$.archivedAt') IS NOT NULL
                   AND EXISTS (SELECT 1 FROM ", cards!(), " WHERE json_extract(c.value, '$.answer') IS NULL)"),
                &[],
            )?;
            let mut n = 0;
            for mut r in filed.into_iter().filter(Run::has_open_card) {
                r.needs_you.retain(|m| r.cards.iter().any(|c| c.message == *m));
                r.archived_at = None;
                self.save_run(&r)?;
                n += 1;
            }
            if n > 0 {
                log!("brought back {n} approved tidies that were filed with a card you never answered");
            }
            self.set_meta("hidden_cards_surfaced", &true)
        })
    }

    /// Once per upgrade version: everyone already hired is due the office upgrade's new versions (`upgrade::Upgrades`),
    /// done by their next tidy. Version 1 rewrote skills that older builds let pile up as dated logs, and an office that
    /// kept it under `RESTRUCTURE_DUE` reads as version 1 with whoever is still due it. Anyone hired later starts
    /// current, so is never added. Written once per version: opening it again changes nothing.
    fn mark_upgrades_due(&self) -> Result<()> {
        self.tx(|| {
            let (mut u, stored) = match self.meta::<Upgrades>(UPGRADE)? {
                Some(u) => (u, true),
                None => (Upgrades::from_restructure(self.meta(RESTRUCTURE_DUE)?), false),
            };
            let hired: Vec<String> = self.employees()?.into_iter().map(|e| e.id).collect();
            if u.version < crate::upgrade::REWRITE {
                // What tidies decided about long files under the old limit: a reason to keep one then is none now.
                self.conn.execute("DELETE FROM size_decisions", [])?;
            }
            if u.bring_up(&hired, chrono::Utc::now()) || !stored {
                self.set_meta(UPGRADE, &u)?;
            }
            Ok(())
        })
    }

    /// Where the office stands with its upgrade: who is still due which version.
    pub fn upgrades(&self) -> Result<Upgrades> {
        Ok(self.meta(UPGRADE)?.unwrap_or_default())
    }

    /// `employee_id` did the upgrade versions that were due when their tidy started at `through`, but `unfinished`. Once
    /// none is left, their later tidies are ordinary ones.
    pub fn upgraded(&self, employee_id: &str, through: Ts, unfinished: Option<u32>) -> Result<()> {
        self.tx(|| {
            let mut u = self.upgrades()?;
            if u.done(employee_id, through, unfinished) {
                self.set_meta(UPGRADE, &u)?;
            }
            Ok(())
        })
    }

    /// Whether you said yes to a rewritten page of `employee_id`'s, so their later ones go in without a card.
    pub fn rewrites_approved(&self, employee_id: &str) -> Result<bool> {
        Ok(self.meta::<Vec<String>>(REWRITES)?.is_some_and(|ids| ids.iter().any(|id| id == employee_id)))
    }

    /// Records your first yes to a rewritten page of `employee_id`'s, at `at`. The rest of their pages then need not wait
    /// for their next weekly tidy (`Upgrades::again`). Call it outside a transaction.
    pub fn approve_rewrites(&self, employee_id: &str, at: Ts) -> Result<()> {
        self.tx(|| {
            let mut ids: Vec<String> = self.meta(REWRITES)?.unwrap_or_default();
            if ids.iter().any(|id| id == employee_id) {
                return Ok(());
            }
            ids.push(employee_id.to_string());
            self.set_meta(REWRITES, &ids)?;
            let mut u = self.upgrades()?;
            if u.again(employee_id, crate::upgrade::REWRITE, at) {
                self.set_meta(UPGRADE, &u)?;
            }
            Ok(())
        })
    }

    /// Once: a run's one `card` becomes its list of `cards`, and a chore card gets the key every card now
    /// has, so every card query reads one shape.
    fn migrate_cards(&self) -> Result<()> {
        if self.meta::<bool>("cards_listed")?.unwrap_or(false) {
            return Ok(());
        }
        self.tx(|| {
            self.conn.execute(
                "UPDATE runs SET data = json_set(json_remove(data, '$.card'), '$.cards',
                   CASE
                     WHEN json_type(data, '$.card') != 'object' THEN json_array()
                     WHEN json_extract(data, '$.card.ask.type') = 'chore'
                       THEN json_array(json_set(json(json_extract(data, '$.card')), '$.key', 'chore:' || json_extract(data, '$.card.ask.subject')))
                     ELSE json_array(json(json_extract(data, '$.card')))
                   END)
                 WHERE json_valid(data) AND json_type(data, '$.card') IS NOT NULL",
                [],
            )?;
            self.set_meta("cards_listed", &true)
        })
    }

    /// Runs `f` as one unit: every write it makes lands, or none does. A savepoint, so units nest.
    pub fn tx<T>(&self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        self.conn.execute_batch("SAVEPOINT tx")?;
        // Releasing the outermost savepoint commits. A failed commit can leave
        // the transaction open just like a failed write inside the closure.
        let result = f().and_then(|v| {
            self.conn.execute_batch("RELEASE tx")?;
            Ok(v)
        });
        if result.is_err() && !self.conn.is_autocommit() {
            if let Err(undo) = self.conn.execute_batch("ROLLBACK TO tx; RELEASE tx") {
                log!("rolling back a failed write failed: {undo}");
            }
        }
        result
    }

    // ---- meta ----

    fn meta<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        Ok(self
            .conn
            .query_row("SELECT value FROM meta WHERE key = ?", [key], |r| from_row(r, 0))
            .optional()?)
    }

    fn set_meta<T: Serialize>(&self, key: &str, v: &T) -> Result<()> {
        self.conn.execute(
            "INSERT INTO meta(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2",
            params![key, to_json(v)?],
        )?;
        Ok(())
    }

    pub fn company(&self) -> Result<Option<Company>> {
        self.meta("company")
    }
    pub fn set_company(&self, c: &Company) -> Result<()> {
        self.set_meta("company", c)
    }
    pub fn settings(&self) -> Result<Option<AppSettings>> {
        self.meta("settings")
    }
    pub fn set_settings(&self, s: &AppSettings) -> Result<()> {
        self.set_meta("settings", s)
    }
    pub fn backup_status(&self) -> Result<Option<BackupStatus>> {
        self.meta(BACKUP_STATUS)
    }
    pub fn set_backup_status(&self, s: &BackupStatus) -> Result<()> {
        self.set_meta(BACKUP_STATUS, s)
    }
    /// The alerts you archived, by kind, each with the time it came up (`Alert::episode`).
    pub fn archived_alerts(&self) -> Result<BTreeMap<String, Option<Ts>>> {
        Ok(self.meta("archived_alerts")?.unwrap_or_default())
    }
    pub fn set_archived_alerts(&self, archived: &BTreeMap<String, Option<Ts>>) -> Result<()> {
        self.set_meta("archived_alerts", archived)
    }
    /// When the usage limit that holds the office resets; `None` when nothing holds it.
    pub fn held_until(&self) -> Result<Option<Ts>> {
        Ok(self.meta::<Option<Ts>>("held_until")?.flatten())
    }
    pub fn set_held_until(&self, t: Option<Ts>) -> Result<()> {
        self.set_meta("held_until", &t)
    }
    /// Rate limits in a row since a run last succeeded, and whether the hold on work is for one, so a restart keeps
    /// the backoff and a usage check cannot end the hold.
    pub fn rate_limits(&self) -> Result<(u32, bool)> {
        Ok(self.meta::<(u32, bool)>("rate_limits")?.unwrap_or_default())
    }
    pub fn set_rate_limits(&self, in_a_row: u32, holding: bool) -> Result<()> {
        self.set_meta("rate_limits", &(in_a_row, holding))
    }
    /// Codex's hold on its employees' runs (`office::CodexHold`).
    pub fn codex_hold(&self) -> Result<Option<crate::office::CodexHold>> {
        self.meta("codex_hold")
    }
    pub fn set_codex_hold(&self, h: &crate::office::CodexHold) -> Result<()> {
        self.set_meta("codex_hold", h)
    }
    /// Whether every employee hired before weekly reviews existed has been given one.
    pub fn reviews_seeded(&self) -> Result<bool> {
        Ok(self.meta::<bool>("reviewsSeeded")?.unwrap_or(false))
    }
    pub fn set_reviews_seeded(&self) -> Result<()> {
        self.set_meta("reviewsSeeded", &true)
    }
    /// Whether the monthly office review was seeded: once it was, a review someone deletes never returns.
    pub fn office_review_seeded(&self) -> Result<bool> {
        Ok(self.meta::<bool>("officeReviewSeeded")?.unwrap_or(false))
    }
    /// Marks the office review seeded, or with `false` due again, as an office nobody is left in is.
    pub fn set_office_review_seeded(&self, seeded: bool) -> Result<()> {
        self.set_meta("officeReviewSeeded", &seeded)
    }
    /// Whether the transcripts runs saved before images were left out of them have had theirs taken out.
    pub fn transcripts_compacted(&self) -> Result<bool> {
        Ok(self.meta::<bool>("transcriptsCompacted")?.unwrap_or(false))
    }
    pub fn set_transcripts_compacted(&self) -> Result<()> {
        self.set_meta("transcriptsCompacted", &true)
    }

    /// The sidebar's one-time asks that are due now, in the order it shows them.
    pub fn due_asks(&self) -> Result<Vec<SidebarAsk>> {
        self.asks_in(AskState::Due)
    }

    /// You took `ask` up or said no thanks, so it never comes back. Safe at any time and more than once.
    pub fn answer_ask(&self, ask: SidebarAsk) -> Result<()> {
        self.set_meta(ask.key(), &AskState::Answered)
    }

    fn asks_in(&self, state: AskState) -> Result<Vec<SidebarAsk>> {
        let mut asks = vec![];
        for ask in SidebarAsk::ALL {
            if self.meta::<AskState>(ask.key())?.unwrap_or_default() == state {
                asks.push(ask);
            }
        }
        Ok(asks)
    }

    /// Makes every ask still counting due once you have sent `ASK_AFTER` messages of your own: conversation runs
    /// OmegaStar did not write. Answers that come back into a conversation are always OmegaStar's, so only a chat turn,
    /// a task or a reply can be yours. The count stops at the threshold, and nothing is counted once none is counting.
    /// Runs when a message of yours is queued, and when the office opens, so messages from older builds count too, and
    /// an ask added in an update comes due straight away for an office already past the threshold.
    fn count_asks(&self) -> Result<()> {
        let counting = self.asks_in(AskState::Counting)?;
        if counting.is_empty() {
            return Ok(());
        }
        let own: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM (SELECT 1 FROM runs WHERE json_valid(data) AND json_extract(data, '$.kind.type') IN ('chat', 'task', 'reply')
               AND COALESCE(json_extract(data, '$.omegaWrote'), 0) = 0 LIMIT ?1)",
            [ASK_AFTER],
            |r| r.get(0),
        )?;
        if own >= ASK_AFTER {
            for ask in counting {
                self.set_meta(ask.key(), &AskState::Due)?;
            }
        }
        Ok(())
    }

    /// Writes a consistent copy of the whole database to `path`, which must not exist.
    pub fn snapshot_to(&self, path: &Path) -> Result<()> {
        self.conn.execute("VACUUM INTO ?1", [path.to_string_lossy()])?;
        Ok(())
    }

    fn runs_where(&self, clause: &str, p: &[&dyn rusqlite::ToSql]) -> Result<Vec<Run>> {
        let mut st = self.conn.prepare(&format!("SELECT data FROM runs {clause}"))?;
        let v = readable("runs", st.query_map(p, |r| from_row(r, 0))?)?;
        Ok(v)
    }

    /// `runs_where` with each run's session.
    fn records_where(&self, clause: &str, p: &[&dyn rusqlite::ToSql]) -> Result<Vec<RunRecord>> {
        let mut st = self.conn.prepare(&format!("SELECT data, session FROM runs {clause}"))?;
        let v = readable("runs", st.query_map(p, record)?)?;
        Ok(v)
    }
}
