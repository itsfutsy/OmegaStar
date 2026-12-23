//! Inputs shared by provider adapters.
use crate::model::*;
use serde_json::Value;
use std::collections::HashSet;
use std::path::PathBuf;

/// A configured path is authoritative, even when missing. Otherwise try the
/// login shell's PATH, then the provider's usual installer locations.
pub(crate) fn locate_cli(name: &str, override_path: Option<&str>) -> Option<PathBuf> {
    if let Some(path) = override_path.map(str::trim).filter(|p| !p.is_empty()) {
        let path = PathBuf::from(path);
        return path.is_file().then_some(path);
    }
    let found = match crate::claude::child_path() {
        Some(path) => which::which_in(
            name,
            Some(path),
            std::env::current_dir().unwrap_or_default(),
        )
        .ok(),
        None => which::which(name).ok(),
    };
    found.or_else(|| {
        let home = dirs::home_dir().unwrap_or_default();
        let executable = if cfg!(windows) {
            format!("{name}.exe")
        } else {
            name.to_string()
        };
        let mut paths = vec![home.join(".local/bin").join(&executable)];
        if cfg!(windows) {
            if let Some(appdata) = std::env::var_os("APPDATA") {
                paths.push(
                    PathBuf::from(appdata)
                        .join("npm")
                        .join(format!("{name}.cmd")),
                );
            }
        } else {
            paths.push(PathBuf::from("/opt/homebrew/bin").join(name));
            paths.push(PathBuf::from("/usr/local/bin").join(name));
        }
        if name == "claude" {
            paths.push(home.join(".claude/local").join(executable));
        }
        paths.into_iter().find(|p| p.is_file())
    })
}

pub struct Report {
    pub name: String,
    pub slug: String,
    pub title: String,
    pub description: String,
}

/// Another agent in the company, outside your own reports, as the handbook introduces them.
pub struct Colleague {
    pub name: String,
    pub slug: String,
    pub title: String,
    pub description: String,
}

/// Everything a launch depends on, gathered by the Office. `prepare` is a pure function of it.
pub struct Snapshot {
    /// The located CLI of the run's harness: `claude`, or `codex`.
    pub program: PathBuf,
    /// The harness the run uses (`harness_for`).
    pub harness: Harness,
    /// The office's data folder, where a Codex run keeps which thread is its session's.
    pub data_dir: PathBuf,
    /// The computer use server for a Codex run with browser control on, when the ChatGPT app has installed it.
    pub computer_use: Option<Value>,
    pub company: Company,
    pub employee: Employee,
    /// The catalog skills granted to the employee right now.
    pub granted: Vec<SkillInfo>,
    /// Name and title of the employee's manager; `None` = reports to you (the user) directly.
    pub manager: Option<(String, String)>,
    /// Name and title of the person you (the user) report to, if anyone.
    pub boss: Option<(String, String)>,
    pub reports: Vec<Report>,
    /// Every other agent except the employee's direct reports.
    pub colleagues: Vec<Colleague>,
    pub people: Vec<Person>,
    /// Name and title of the colleague on the other end: who asked (Asked runs) or who answered (Answered runs).
    pub counterpart: Option<(String, String)>,
    /// The employee's own recurring schedules.
    pub schedules: Vec<Schedule>,
    /// What the opening note at the top of the first message is made from. `None` for reply checks,
    /// nudges and Organize runs, which get no note.
    pub opening: Option<Opening>,
    /// What the employee owns: their `what-you-own.md`, trimmed; empty when there is none.
    pub owns: String,
    /// For Delegated, Asked and Answered runs: where the hand-off began, in one passage.
    pub source: Option<String>,
    /// The employee's manager is an agent, not a person.
    pub manager_is_agent: bool,
    /// For Tidy runs: what to work from.
    pub tidy: Option<TidyBrief>,
    /// For a reply in a tidy's thread: the changes that tidy proposed, while they wait for approval.
    pub waiting_plan: Option<String>,
    /// The session's earlier turns, oldest first, when this run cannot resume them: they ran on the other harness, or
    /// the harness no longer holds them. Empty otherwise.
    pub earlier: Vec<Run>,
    /// For follow-up runs, reply checks, nudges and give-ups: the person the request went to.
    pub replier: Option<String>,
    /// For reply checks, nudges and give-ups: the request they are about.
    pub watched: Option<Watched>,
    pub settings: Value,
    pub employee_dir: PathBuf,
    pub run_dir: PathBuf,
    pub mcp_url: String,
    /// The CLI proxy's variables; empty when there is no proxy.
    pub proxy_env: Vec<(String, String)>,
    /// `true` when the session already exists and must be resumed.
    pub resume: bool,
    /// `true` when this harness already holds a conversation under `session`, resumed or not: Claude Code refuses to
    /// start a second one with the same id.
    pub held: bool,
    pub session: String,
    /// The office's time zone: every time a run is told reads in it.
    pub zone: chrono_tz::Tz,
}

/// What changed around the employee that a run should know before it starts: what waits, what they
/// did lately, what their team finished, what else is running and which notes changed. With `since`,
/// only what is new since then.
#[derive(Default)]
pub struct Opening {
    pub now: Ts,
    /// The end of the last turn in this conversation (or of the routine's last run); `None` = a fresh start.
    pub since: Option<Ts>,
    /// Open checks, soonest first.
    pub checks: Vec<Check>,
    /// Cards still waiting on an answer, with when they were raised, oldest first.
    pub cards: Vec<(Ts, Card)>,
    /// Open requests to people, with the person's name.
    pub waiting_on: Vec<(HumanRequest, String)>,
    /// Hire proposals waiting on a decision.
    pub proposals: Vec<HireProposal>,
    /// The employee's finished runs in the window, other conversations only, newest first.
    pub work: Vec<Run>,
    /// What the employee's direct reports finished, with their names, newest first.
    pub team: Vec<(String, Run)>,
    /// The employee's other runs in progress.
    pub running: Vec<Run>,
    /// Notes in `workspace/` changed in the window: (path inside it, when), newest first.
    pub notes: Vec<(String, Ts)>,
    /// Runs that asked or delegated something: a quiet run among them reached someone.
    pub parents: HashSet<String>,
    /// News colleagues sent since the employee's last run: (when, who, what), oldest first.
    pub news: Vec<(Ts, String, String)>,
    /// For a check, news colleagues sent since it was set; for a routine, since it last ran or was set. Only news an
    /// earlier run already read, as `news` holds the rest: (when, who, what), oldest first.
    pub news_seen: Vec<(Ts, String, String)>,
    /// Reports from the employee's team held for this run: (who, the task, the report, the title of the piece of work
    /// it belongs to), oldest first.
    pub held: Vec<(String, String, String, Option<String>)>,
    /// The employee's cards a newer card replaced since their last run, with when, oldest first.
    pub replaced: Vec<(Ts, Card)>,
    /// The employee's cards you answered in the last 7 days, outside this session, with your answers, newest first.
    pub answers: Vec<Card>,
    /// Colleagues' open waits nobody has handed over yet, with the colleague's name, soonest due first: never the
    /// employee's own, nor those of someone who has left.
    pub waits: Vec<(String, Check)>,
    /// The open pieces of work the employee owns or holds a hand-off in, besides `attached`, last touched first.
    pub in_hand: Vec<WorkView>,
    /// The piece of work this run belongs to, in full.
    pub attached: Option<WorkView>,
}

/// The request a reply check, nudge or give-up is about.
pub struct Watched {
    pub request: HumanRequest,
    /// The channel it went out on, as the handbook names it ("Teams jordan@example.com").
    pub channel: Option<String>,
    /// How many business days the watch waited before giving up.
    pub days: u32,
}

/// What a Tidy run works from: what the health check found, and what the person taught the employee
/// that no tidy has checked yet.
#[derive(Default)]
pub struct TidyBrief {
    pub findings: Vec<HealthFinding>,
    /// What they said in conversations and in Inbox replies, the oldest unchecked first.
    pub taught: Vec<Told>,
    /// How many things they said wait to be checked, these included: the rest come in the next tidy.
    pub told: usize,
    /// Their skills may still read as dated logs, from before OmegaStar kept skills as how things are now: this tidy
    /// rewrites the whole family into that form.
    pub restructure: bool,
    /// The employee is due version 2 of the office upgrade (`crate::upgrade`): this tidy checks their skills against
    /// shared knowledge, sizes, routines and hand-offs once. Holds the routines that could run on a condition.
    pub upgrade: Option<Vec<Schedule>>,
    /// What the health check found on the company page, when this tidy also proposes a tidied page.
    pub page: Option<Vec<HealthFinding>>,
    /// How the company page changed since the last tidy that kept a copy of it; `None` when none did, so this tidy
    /// checks the whole page.
    pub page_changes: Option<PageChanges>,
    /// The shared references their skills point to that changed since the last tidy that kept a copy of them, those
    /// it kept no copy of, and those renamed or deleted since. Empty when none did change.
    pub references: Vec<ReferenceChanges>,
    /// The rules the employee's runs wrote with nobody watching since their last tidy, one line each as the weekly
    /// review lists them. Empty for an approved tidy.
    pub unattended: Vec<String>,
    /// How a page they rewrite goes in.
    pub rewrites: Rewrites,
}

/// Where an employee stands with rewriting their pages as the principles behind them (`rewrite_skill`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Rewrites {
    /// You have not said yes to one of theirs: the next goes to you on a card.
    #[default]
    First,
    /// Their first waits on a card, so this tidy rewrites none.
    Waiting,
    /// You said yes to one, so each goes in once it passes its test.
    Trusted,
}

/// How one shared reference an employee's skills point to changed since their last tidy.
#[derive(Debug, PartialEq)]
pub struct ReferenceChanges {
    /// Its file name in the references folder, such as `public-copy.md`.
    pub name: String,
    /// What changed in it, in the order it stands; `None` when no tidy kept a copy, so this tidy checks the whole of it.
    pub changes: Option<Vec<ReferenceHunk>>,
    /// Whether it was renamed or deleted since the last tidy kept a copy, so the skills point to a file no longer there.
    pub deleted: bool,
}

/// One thing the person said, as a tidy is handed it: when, their words, and for words longer than the brief shows
/// (`tidy::TAUGHT_CHARS`), the file that holds them whole.
#[derive(Debug, Clone, PartialEq)]
pub struct Told {
    pub at: Ts,
    pub text: String,
    pub whole: Option<PathBuf>,
}

/// The company page lines no longer on the page and the lines new on it, trimmed, without blank lines and headings.
#[derive(Debug, Default, PartialEq)]
pub struct PageChanges {
    pub gone: Vec<String>,
    pub new: Vec<String>,
}

/// One run of changed lines in a shared reference: the heading lines above it in the reference as it is now, as
/// written, outermost first, then the lines taken out and the lines put in there, trimmed.
#[derive(Clone, Debug, PartialEq)]
pub struct ReferenceHunk {
    pub headings: Vec<String>,
    pub gone: Vec<String>,
    pub new: Vec<String>,
}

pub struct Invocation {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    /// The first message: the prompt and any attached files.
    pub stdin: String,
    /// Files to write before spawning.
    pub files: Vec<(PathBuf, String)>,
}
