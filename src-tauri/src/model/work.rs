//! Pieces of work that outlive the runs that do them.

use super::*;
use serde::{Deserialize, Serialize};

/// A piece of work an employee tracks across runs (`track_work`). Runs and checks attach to it (`Run::work`,
/// `Check::work`); who holds what and what it waits on are read from them, never stored here.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Work {
    pub id: String,
    /// At most `WORK_TITLE_CHARS` characters.
    pub title: String,
    /// The employee who answers for it: only they rename, pass on or close it.
    pub owner: String,
    pub state: WorkState,
    pub created_at: Ts,
    /// The run that started it.
    pub run_id: String,
    #[serde(default)]
    pub closed_at: Option<Ts>,
    /// What came of it, in a sentence or two, once closed.
    #[serde(default)]
    pub result: Option<String>,
}

/// Most characters in a piece of work's title.
pub const WORK_TITLE_CHARS: usize = 80;

/// A colleague told once, as news, when a piece of work closes (`track_work` with `waiting`). One per employee per
/// piece, kept in its own table beside the piece.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Waiter {
    pub work_id: String,
    /// The employee who waits.
    pub employee_id: String,
    /// The employee who said they wait.
    pub added_by: String,
    pub added_at: Ts,
    /// What they wait for, in one line, at most `WAITING_FOR_CHARS` characters.
    #[serde(default)]
    pub note: Option<String>,
    /// When it closed for them, set in the write that closes it, so a restart neither loses nor repeats it.
    #[serde(default)]
    pub delivered_at: Option<Ts>,
    /// Whether news reached them then; false when they had come to own it or had left the office.
    #[serde(default)]
    pub told: bool,
}

/// Most characters in what a colleague waits for on a piece of work.
pub const WAITING_FOR_CHARS: usize = 150;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum WorkState {
    Open,
    Done,
    Dropped,
}

impl WorkState {
    /// As stored and as agents read it.
    pub fn as_str(self) -> &'static str {
        match self {
            WorkState::Open => "open",
            WorkState::Done => "done",
            WorkState::Dropped => "dropped",
        }
    }
}

/// A piece of work as it stands now, read from what is attached to it, for one employee to read.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkView {
    pub work: Work,
    /// The owner's name.
    pub owner: String,
    /// The reader owns it.
    pub mine: bool,
    /// Its hand-offs, newest first.
    pub steps: Vec<Step>,
    /// Its open checks and waits, with the name of who set each, soonest due first.
    pub checks: Vec<(String, Check)>,
    /// Open cards raised in its runs, one per key, newest first.
    pub cards: Vec<Card>,
    /// The latest reports of its finished runs: (who, when, report), newest first.
    pub reports: Vec<(String, Ts, String)>,
    /// The colleagues told when it closes, by name, oldest first, each with what they wait for.
    pub waiters: Vec<(String, Waiter)>,
    /// When anything attached to it last moved.
    pub touched: Ts,
}

/// One hand-off in a piece of work.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    /// The name of who holds it.
    pub who: String,
    /// The first line of what was asked.
    pub asked: String,
    pub state: StepState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepState {
    Queued,
    Working,
    Reported,
    Failed,
}

impl StepState {
    /// How a hand-off's run stands.
    pub fn of(state: RunState) -> StepState {
        match state {
            RunState::Queued => StepState::Queued,
            RunState::Running => StepState::Working,
            RunState::Succeeded => StepState::Reported,
            _ => StepState::Failed,
        }
    }

    /// As agents read it.
    pub fn as_str(self) -> &'static str {
        match self {
            StepState::Queued => "queued",
            StepState::Working => "working",
            StepState::Reported => "reported",
            StepState::Failed => "failed",
        }
    }

    /// Still with whoever holds it.
    pub fn open(self) -> bool {
        matches!(self, StepState::Queued | StepState::Working)
    }
}

/// A piece of work as the Activity page lists it: open, or closed lately, with where it stands and who has a part in it.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WorkPiece {
    #[serde(flatten)]
    pub work: Work,
    pub stands: Stands,
    /// Since when it has stood so. Blocked and Failed: when the newest run that holds it up ended. Asks: when the newest
    /// turn that asks you ended. Waits: when the wait was set. Checks: when the check is due. Done and Dropped: when it
    /// was closed. None while Working or Idle.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<Ts>,
    /// What its open wait is for, as the employee who set it wrote it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waits_on: Option<String>,
    /// Everyone but its owner with a run in it, by their newest run there, in the order they first joined.
    pub parts: Vec<WorkPart>,
    /// How many runs it has had.
    pub runs: usize,
}

/// Where a piece of work stands, the first that holds of these, top down. Each thread its runs are turns of is judged
/// as the Inbox judges it, on its turns in this piece only, until you mark that thread done. Blocked and Asks hold for
/// a closed piece too.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Stands {
    /// A thread's newest finished run was stopped by a permission, waits for your approval, and no retry is on its way.
    Blocked,
    /// A thread asks you something: a card or news you have not seen, or a flag on its newest finished run.
    Asks,
    /// A thread's newest finished run broke for a reason you can act on, and no later turn of it is on its way.
    Failed,
    /// A run in it is queued or running.
    Working,
    /// It waits for something from outside the office (`wait_for`).
    Waits,
    /// Its next step is a check on a later date.
    Checks,
    /// Open with nothing moving or due.
    Idle,
    Done,
    Dropped,
}

/// One colleague's part in a piece of work: their newest run in it.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WorkPart {
    pub employee_id: String,
    pub run_id: String,
    pub state: PartState,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum PartState {
    /// Queued, or stopped by the usage limit, which OmegaStar waits out and retries itself.
    Queued,
    Working,
    Reported,
    Blocked,
    Failed,
    /// Stopped before it finished.
    Cancelled,
}
