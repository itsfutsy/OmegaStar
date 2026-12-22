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
    /// The run that closed it (`work_done`), whose end tells the conversation it began in. None while open, when its
    /// owner was let go, and on pieces closed before this was kept.
    #[serde(default)]
    pub closed_in: Option<String>,
    /// When the conversation it began in was last told it had stopped or stood still. Not told again until it moves.
    #[serde(default)]
    pub still_told: Option<Ts>,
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
