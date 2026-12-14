//! Schedules and the checks employees set for themselves.

use super::*;
use serde::{Deserialize, Serialize, Serializer};

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Misfire {
    #[default]
    CatchUp,
    Skip,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleDraft {
    #[serde(default)]
    pub id: Option<String>,
    pub employee_id: String,
    pub label: String,
    pub cron: String,
    pub instruction: String,
    pub enabled: bool,
    /// Quiet routines reach the Inbox only when the run calls `notify` or does not succeed.
    #[serde(default)]
    pub quiet: bool,
    /// The model and effort the routine runs on; `None` = the employee's own.
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<Effort>,
    /// Only during business hours: a slot outside them is skipped.
    #[serde(default)]
    pub active_hours: bool,
    /// A command OmegaStar runs before each run (`Schedule::condition`); empty or `None` removes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Schedule {
    pub id: String,
    pub employee_id: String,
    pub label: String,
    pub cron: String,
    pub instruction: String,
    pub enabled: bool,
    /// When it was first saved, kept through edits; `None` for one an older build saved.
    #[serde(default)]
    pub created_at: Option<Ts>,
    /// Kept only so older builds, which require it, can read schedules this build saves. Always CatchUp; nothing reads it.
    #[serde(default)]
    pub misfire: Misfire,
    #[serde(default)]
    pub quiet: bool,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<Effort>,
    /// The weekly review OmegaStar seeds for every employee.
    #[serde(default)]
    pub review: bool,
    /// Runs only during business hours (`WatchSettings::hours`): a slot outside them is skipped, not caught up.
    #[serde(default)]
    pub active_hours: bool,
    /// A command OmegaStar runs itself at each due slot of an autonomous employee's routine: the run starts only when it
    /// prints something or fails.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    /// The employee's manager set it with `schedule(for)`. Whose it is reads from the employee's manager at the time,
    /// and only when that manager is an agent; it is never in a draft, so a save keeps it as it was.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub set_by_manager: bool,
    /// The manager set or last changed it with nobody watching: on a day the report's manager-set routines have
    /// started `TASKS_PER_DAY` runs, its slots are skipped. Never in a draft, like `set_by_manager`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unattended: bool,
    /// The monthly office review OmegaStar seeds on the steward: it looks across the whole office and is not a routine.
    /// Never in a draft, like `review`, so a save keeps it as it was.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub office: bool,
    /// Computed on read, never stored.
    #[serde(default)]
    pub next_fire: Option<Ts>,
    /// What the condition came to since it was last set, read from its own table (`Office::schedules`) and never
    /// stored in the schedule's row, so older builds read schedules as before. `None` without a condition, or before
    /// it first ran.
    #[serde(default, skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub condition_log: Option<ConditionLog>,
}

/// What a routine's condition came to at one slot.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ConditionOutcome {
    /// It printed nothing, so no run started: one run saved.
    Nothing,
    /// It printed something, so the run started with it.
    Started,
    /// It failed, ran out of time or could not start, so the run started and was told why.
    Failed,
}

impl ConditionOutcome {
    /// Its name as stored and sent: "nothing", "started" or "failed".
    pub fn as_str(self) -> &'static str {
        match self {
            ConditionOutcome::Nothing => "nothing",
            ConditionOutcome::Started => "started",
            ConditionOutcome::Failed => "failed",
        }
    }

    /// The outcome named `s` (`as_str`), or `None` for a name this build does not know.
    pub fn parse(s: &str) -> Option<Self> {
        [ConditionOutcome::Nothing, ConditionOutcome::Started, ConditionOutcome::Failed].into_iter().find(|o| o.as_str() == s)
    }
}

/// What a routine's condition came to since it was last set or changed. Never holds what the condition printed.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ConditionLog {
    /// When it last finished.
    pub last_at: Ts,
    pub last_outcome: ConditionOutcome,
    /// Why it failed the last time it failed, e.g. "it stopped with exit code 3"; `None` if it never failed.
    #[serde(default)]
    pub last_failure: Option<String>,
    /// Slots it printed nothing at, so no run started.
    #[serde(default)]
    pub saved: u32,
    /// Slots it failed at.
    #[serde(default)]
    pub failures: u32,
}

impl Schedule {
    /// A routine deleted since, kept only as a name a card can say: its id, who ran it and what it was called. It never
    /// fires and is never saved.
    pub fn former(id: String, employee_id: String, label: String) -> Schedule {
        Schedule {
            id,
            employee_id,
            label,
            cron: String::new(),
            instruction: String::new(),
            enabled: false,
            created_at: None,
            misfire: Misfire::CatchUp,
            quiet: false,
            model: None,
            effort: None,
            review: false,
            office: false,
            active_hours: false,
            condition: None,
            set_by_manager: false,
            unattended: false,
            condition_log: None,
            next_fire: None,
        }
    }

    pub fn draft(&self) -> ScheduleDraft {
        ScheduleDraft {
            id: Some(self.id.clone()),
            employee_id: self.employee_id.clone(),
            label: self.label.clone(),
            cron: self.cron.clone(),
            instruction: self.instruction.clone(),
            enabled: self.enabled,
            quiet: self.quiet,
            model: self.model.clone(),
            effort: self.effort,
            active_hours: self.active_hours,
            condition: self.condition.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum CronPreview {
    Ok { description: String, next: Vec<Ts> },
    Err { error: String },
}

impl Serialize for CronPreview {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        let v = match self {
            CronPreview::Ok { description, next } => {
                serde_json::json!({ "ok": true, "description": description, "next": next })
            }
            CronPreview::Err { error } => serde_json::json!({ "ok": false, "error": error }),
        };
        v.serialize(s)
    }
}

/// The schedule_id prefix of a due check's run (see `RunKind::check_id`).
pub const CHECK_PREFIX: &str = "check:";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum CheckState {
    Open,
    Done,
    /// The person you work for, or a tidy, decided it no longer matters.
    Dropped,
}

impl CheckState {
    pub fn as_str(self) -> &'static str {
        match self {
            CheckState::Open => "open",
            CheckState::Done => "done",
            CheckState::Dropped => "dropped",
        }
    }
}

/// Something an employee said they would look at again, tracked so it is not left as a sentence in a
/// file. An open check past its date starts a run of its own, see `Office::tick`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Check {
    pub id: String,
    pub employee_id: String,
    /// What to find out.
    pub what: String,
    /// Where or how to find out: a command, a page, who to ask.
    pub how: String,
    pub due_at: Ts,
    pub state: CheckState,
    pub created_at: Ts,
    /// The run that set it.
    pub run_id: Option<String>,
    pub closed_at: Option<Ts>,
    /// What was found, once done.
    pub result: Option<String>,
    /// The pull request OmegaStar watches for it (`wake_on_pr`): the check comes due as soon as it is merged or closed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<PrWatch>,
    /// What it waits for from outside the office (`wait_for`): its `what` names it, and a colleague who sees it turn
    /// up hands it over with `arrived`, which brings the check due at once. Its due date is the day to chase or drop it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait: Option<Wait>,
    /// The piece of work it belongs to (`Work::id`): the run it brings back joins it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<String>,
}

impl Check {
    /// An open wait that nothing has turned up for yet.
    pub fn waiting(&self) -> bool {
        self.state == CheckState::Open && self.wait.as_ref().is_some_and(|w| w.arrived.is_none())
    }

    /// Ends a wait with what turned up, in one write: it comes due at once, so the next scheduler pass brings it to its
    /// owner as any due check. Its what and how stay as the owner wrote them.
    pub fn arrive(&mut self, arrival: Arrival) {
        self.due_at = arrival.at;
        self.wait.get_or_insert_with(Wait::default).arrived = Some(arrival);
    }
}

/// A check that waits on something outside the office, such as a reply to an email or a store review.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Wait {
    /// Once a colleague handed it over, or OmegaStar's own look found it: the wait is over.
    #[serde(default)]
    pub arrived: Option<Arrival>,
    /// OmegaStar also starts a short look for it now and then, as its owner's how says. On for waits saved before looks.
    #[serde(default = "look_on")]
    pub look: bool,
    /// When OmegaStar last started a look for it: the next one is spaced from it like a reply check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub looked_at: Option<Ts>,
    /// Looks in a row that ended without saying what they found: each one spaces the next further out.
    #[serde(default)]
    pub failures: u32,
}

impl Default for Wait {
    /// A wait nothing has turned up for, that OmegaStar looks for.
    fn default() -> Wait {
        Wait { arrived: None, look: true, looked_at: None, failures: 0 }
    }
}

/// OmegaStar looks for a wait unless its owner said not to, including for waits saved before it could.
fn look_on() -> bool {
    true
}

/// What turned up for a wait, and when it was handed over: by a colleague who saw it, or by OmegaStar's own look.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Arrival {
    /// When it was handed over.
    pub at: Ts,
    /// The name of the colleague who handed it over, or OmegaStar when its own look found it.
    pub by: String,
    /// What they found, in their words: who it is from, its subject or title, when, and where to open it.
    pub found: String,
}

/// A pull request an employee asked to be woken for, watched with the GitHub CLI.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PrWatch {
    /// Its address, as `https://github.com/<owner>/<repo>/pull/<number>`.
    pub url: String,
    /// How it ended, once OmegaStar saw it: the watch is over.
    #[serde(default)]
    pub ended: Option<PrEnd>,
}

/// How a watched pull request ended, and when GitHub says it did.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PrEnd {
    /// Merged, or closed without merging.
    pub state: PrState,
    /// When GitHub says it ended.
    pub at: Ts,
}

/// The two ways a pull request ends on GitHub. An open one has no `PrEnd`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum PrState {
    /// Its changes went in.
    Merged,
    /// Closed without merging.
    Closed,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schedule_json(misfire: Option<&str>) -> String {
        let misfire = misfire.map(|m| format!(r#","misfire":"{m}""#)).unwrap_or_default();
        format!(r#"{{"id":"s1","employeeId":"e1","label":"Sweep","cron":"0 9 * * *","instruction":"Look","enabled":true{misfire}}}"#)
    }

    #[test]
    fn schedules_read_old_misfire_values_and_save_catch_up() {
        let skip: Schedule = serde_json::from_str(&schedule_json(Some("skip"))).unwrap();
        assert_eq!(skip.misfire, Misfire::Skip);
        let none: Schedule = serde_json::from_str(&schedule_json(None)).unwrap();
        assert_eq!(none.misfire, Misfire::CatchUp);
        assert_eq!((none.model, none.effort, none.review), (None, None, false));
        assert!(!none.set_by_manager, "a schedule saved before routines set by a manager is its employee's own");
        let saved = serde_json::to_string(&Schedule { misfire: Misfire::CatchUp, ..skip.clone() }).unwrap();
        assert!(saved.contains(r#""misfire":"catchUp""#), "{saved}");
        assert!(!saved.contains("setByManager"), "an employee's own schedule saves as it did: {saved}");
        assert!(!none.unattended && !saved.contains("unattended"), "{saved}");
        let set = serde_json::to_string(&Schedule { set_by_manager: true, unattended: true, ..skip }).unwrap();
        let read = serde_json::from_str::<Schedule>(&set).unwrap();
        assert!(read.set_by_manager && read.unattended, "{set}");
    }

    #[test]
    fn a_check_saved_before_pull_request_watches_and_waits_still_loads() {
        let old = r#"{"id":"c1","employeeId":"e1","what":"Did it ship","how":"Look","dueAt":"2026-11-29T00:00:00Z","state":"open","createdAt":"2026-11-28T00:00:00Z","runId":null,"closedAt":null,"result":null}"#;
        let c: Check = serde_json::from_str(old).unwrap();
        assert_eq!((&c.pr, &c.wait), (&None, &None));
        let saved = serde_json::to_string(&c).unwrap();
        assert!(!saved.contains("\"pr\"") && !saved.contains("\"wait\""), "a plain check saves as it did: {saved}");
    }

    #[test]
    fn a_wait_saved_before_looks_is_looked_for() {
        let old = r#"{"id":"c1","employeeId":"e1","what":"Reply from Northwind","how":"Look in the shared inbox","dueAt":"2026-11-29T00:00:00Z","state":"open","createdAt":"2026-11-28T00:00:00Z","runId":null,"closedAt":null,"result":null,"wait":{"arrived":null}}"#;
        let c: Check = serde_json::from_str(old).unwrap();
        assert_eq!(c.wait, Some(Wait::default()));
        assert!(c.wait.unwrap().look);
    }
}
