//! A single update from either adapter. Only the public events go to the UI.
use crate::claude::{clip, one_line};
use crate::model::*;
use serde_json::Value;
use std::path::Path;

#[derive(Debug, Clone)]
pub struct Outcome {
    pub ok: bool,
    pub text: String,
    pub subtype: String,
    pub turns: u32,
    pub duration_ms: u64,
    pub denials: Vec<Denied>,
    /// A limit stopped the run.
    pub limit: Option<Limit>,
    /// The segment answered a background task's notice that came after the run's turn, not a message.
    pub notice: bool,
    /// When `text` ends with the answer to a notice: the text before that answer, which the answer to a later notice
    /// is added to in its place (`merge_outcome`).
    pub before_notice: Option<String>,
}

/// A limit that stops a run, which OmegaStar waits out instead of failing the run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Limit {
    /// The subscription's usage limit, which resets at a set time.
    Usage,
    /// The provider, or a proxy in front of it, turning requests away for now (HTTP 429 or 529). Its result may state how
    /// long for (`eases_in`).
    Transient,
}

impl Limit {
    pub fn as_str(self) -> &'static str {
        match self {
            Limit::Usage => "the usage limit",
            Limit::Transient => "a rate limit",
        }
    }
}

/// What a result line says the run spent: its own cost since the previous result (each model's `costUSD` in
/// `model_usage_since_last_result`), and the session's running total (`total_cost_usd`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Spend {
    pub own: Option<f64>,
    pub total: Option<f64>,
}

/// A denial from the result, with the call it stopped.
#[derive(Debug, Clone)]
pub struct Denied {
    pub tool_use_id: String,
    pub denial: Denial,
}

/// Why Claude Code denied a call (`system/permission_denied`), e.g. kind `safetyCheck` or `classifier`.
#[derive(Debug, Clone)]
pub struct DeniedReason {
    pub tool_use_id: String,
    pub kind: String,
    pub reason: String,
}

#[derive(Default)]
pub struct Update {
    /// The provider accepted a new parent turn or resumed parent activity.
    pub active: bool,
    pub ready: Option<bool>,
    pub page: Option<(String, Value)>,
    pub events: Vec<RunEvent>,
    /// A `stream_event` partial: forwarded live, never stored.
    pub partial: bool,
    pub outcome: Option<Outcome>,
    /// Subscription usage reported by the run (`rate_limit_event`).
    pub usage: Option<UsageSample>,
    /// The Claude Code version, from the init line.
    pub claude_version: Option<String>,
    /// The usage limit was hit; it resets at this time.
    pub limited: Option<Ts>,
    /// Requests were turned away for now: a rejected rate limit with no reset time, or Claude Code's error
    /// message for a rate limit or an overload.
    pub throttled: bool,
    pub denied: Option<DeniedReason>,
    /// The context size in tokens after this top-level assistant message.
    pub context: Option<u64>,
    /// From an init line: Claude in Chrome's tools are among the run's tools.
    pub chrome: Option<bool>,
    /// From a top-level result line.
    pub spend: Option<Spend>,
    /// From a top-level result line: the tokens used since the previous result, model by model.
    pub tokens: Vec<ModelTokens>,
    /// Claude Code took this message from stdin: the id it was sent with (`steer_line`). Its echo is not kept.
    pub replayed: Option<String>,
    /// The helpers still working, all of them, each time the list changes (`background_tasks_changed`).
    pub helpers: Option<Vec<Helper>>,
}

/// A background job of the run Claude Code keeps working after the turn that started it: a sub-agent, a monitor
/// or a shell command.
#[derive(Debug, Clone, PartialEq)]
pub struct Helper {
    pub task_id: String,
    pub name: String,
    /// The task id of the helper that started it, when another helper did.
    pub parent: Option<String>,
}

impl Helper {
    /// Another helper started it.
    pub fn nested(&self) -> bool {
        self.parent.is_some()
    }
}

/// One observation of the subscription usage windows. Both `None` means the account has none.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct UsageSample {
    pub five_hour: Option<UsageWindow>,
    pub seven_day: Option<UsageWindow>,
    /// A CLI proxy's accounts, one by one; empty for a single account.
    pub accounts: Vec<AccountUsage>,
}

const BRIEF_KEYS: &[&str] =
    &["command", "file_path", "notebook_path", "path", "pattern", "url", "query", "skill", "description", "prompt", "task", "person", "title"];
const PATH_KEYS: &[&str] = &["file_path", "notebook_path", "path"];

/// A file path as the UI shows it: relative to the employee's home when inside it, forward slashes,
/// no `\\?\` verbatim prefix.
fn display_path(path: &str, home: &Path) -> String {
    let norm = |s: &str| s.strip_prefix(r"\\?\").unwrap_or(s).replace('\\', "/");
    let path = norm(path);
    let home = norm(&home.to_string_lossy());
    let home = home.trim_end_matches('/');
    if !home.is_empty() && path.len() > home.len() + 1 && path.is_char_boundary(home.len()) {
        let (head, rest) = path.split_at(home.len());
        let same = if cfg!(windows) { head.eq_ignore_ascii_case(home) } else { head == home };
        if same && rest.starts_with('/') {
            return rest[1..].to_string();
        }
    }
    path
}

pub(crate) fn tool_brief(input: &Value, home: &Path) -> String {
    let s = match BRIEF_KEYS.iter().find_map(|k| input.get(k).and_then(|v| v.as_str()).map(|v| (*k, v))) {
        Some((k, v)) if PATH_KEYS.contains(&k) => display_path(v, home),
        Some((_, v)) => v.to_string(),
        None if input.as_object().map(|o| o.is_empty()).unwrap_or(true) => String::new(),
        None => input.to_string(),
    };
    clip(&one_line(&s), 160)
}
