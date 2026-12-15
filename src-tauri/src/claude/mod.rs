//! Everything that knows the Claude Code CLI: locating it, account status, turning a run into an
//! invocation (argv, files), spawning and killing it, and probing usage. The handbook lives
//! in `handbook`, framing in `frame`, the opening note in `note`, the per-run settings in
//! `settings`, stream-json parsing in `stream`, and the reply judge in `judge`.

#[cfg(test)]
mod fixtures;
mod frame;
mod handbook;
mod judge;
mod note;
mod settings;
mod stream;

pub use frame::*;
pub use handbook::*;
pub use judge::*;
pub use note::*;
pub use settings::*;
pub use stream::*;

use crate::model::*;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

// ---------------------------------------------------------------------------------------------
// Locating the binary

/// PATH for child processes. A macOS/Linux GUI app does not inherit the login shell's PATH, where
/// npm/homebrew installs of `claude` (and the tools it runs) usually live.
pub fn child_path() -> Option<OsString> {
    static PATH: OnceLock<Option<OsString>> = OnceLock::new();
    PATH.get_or_init(|| {
        #[cfg(unix)]
        {
            let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
            let mut c = std::process::Command::new(shell);
            leave_appimage(&mut c);
            let out = c.args(["-lc", "printf %s \"$PATH\""]).output().ok()?;
            let p = String::from_utf8(out.stdout).ok()?;
            (!p.trim().is_empty()).then(|| OsString::from(p.trim()))
        }
        #[cfg(not(unix))]
        {
            None
        }
    })
    .clone()
}

fn fallback_locations() -> Vec<PathBuf> {
    let home = dirs::home_dir().unwrap_or_default();
    let mut v = vec![];
    if cfg!(windows) {
        v.push(home.join(".local/bin/claude.exe"));
        if let Some(appdata) = std::env::var_os("APPDATA") {
            v.push(PathBuf::from(appdata).join("npm").join("claude.cmd"));
        }
    } else {
        v.push(home.join(".local/bin/claude"));
        v.push(PathBuf::from("/opt/homebrew/bin/claude"));
        v.push(PathBuf::from("/usr/local/bin/claude"));
    }
    v.push(home.join(".claude/local").join(if cfg!(windows) { "claude.exe" } else { "claude" }));
    v
}

pub fn locate(override_path: Option<&str>) -> Option<PathBuf> {
    if let Some(p) = override_path.map(str::trim).filter(|p| !p.is_empty()) {
        let p = PathBuf::from(p);
        return p.is_file().then_some(p);
    }
    let found = match child_path() {
        Some(path) => which::which_in("claude", Some(path), std::env::current_dir().unwrap_or_default()).ok(),
        None => which::which("claude").ok(),
    };
    found.or_else(|| fallback_locations().into_iter().find(|p| p.is_file()))
}

/// A child process with no console window, the login shell's PATH and none of the inherited
/// Anthropic credentials or provider settings, so a run uses the signed-in account unless the CLI
/// proxy's variables are added back. It sees none of the AppImage OmegaStar may be running from.
pub(crate) fn command(program: &Path) -> tokio::process::Command {
    let mut c = tokio::process::Command::new(program);
    leave_appimage(c.as_std_mut());
    if let Some(p) = child_path() {
        c.env("PATH", p);
    }
    let names: Vec<OsString> = std::env::vars_os().map(|(k, _)| k).collect();
    for n in scrubbed_vars(names.iter().map(OsString::as_os_str)) {
        c.env_remove(n);
    }
    #[cfg(windows)]
    c.creation_flags(CREATE_NO_WINDOW);
    c
}

/// The inherited variables a child must not see: Anthropic keys, base URLs and tokens, and the
/// switches to another provider. Network proxy variables and CLAUDE_CONFIG_DIR stay.
fn scrubbed_vars<'a>(names: impl Iterator<Item = &'a OsStr>) -> Vec<OsString> {
    const EXACT: [&str; 3] = ["CLAUDE_CODE_OAUTH_TOKEN", "CLAUDE_CODE_API_KEY_FILE_DESCRIPTOR", "AWS_BEARER_TOKEN_BEDROCK"];
    names
        .filter(|n| n.to_str().is_some_and(|n| n.starts_with("ANTHROPIC_") || n.starts_with("CLAUDE_CODE_USE_") || EXACT.contains(&n)))
        .map(OsStr::to_os_string)
        .collect()
}

/// The variables the AppImage runtime sets for the app it starts. zsh runs every command under
/// the name in an exported ARGV0, so a Python started there takes the AppImage for itself.
const APPIMAGE_VARS: [&str; 4] = ["APPDIR", "APPIMAGE", "ARGV0", "OWD"];

/// Gives a child the environment OmegaStar was started from, when OmegaStar runs from an AppImage.
/// The launcher writes the image's folder both as APPDIR has it and with its symlinks resolved.
fn leave_appimage(c: &mut std::process::Command) {
    let Some(appdir) = std::env::var_os("APPDIR").filter(|_| cfg!(target_os = "linux")).map(PathBuf::from) else { return };
    let Ok(resolved) = appdir.canonicalize() else { return };
    if !std::env::current_exe().is_ok_and(|exe| exe.starts_with(&resolved)) {
        return;
    }
    for (name, value) in appimage_overrides(std::env::vars_os(), &[appdir, resolved]) {
        match value {
            Some(v) => c.env(name, v),
            None => c.env_remove(name),
        };
    }
}

/// What a child must not inherit as it is from an AppImage, given each spelling of the folder it
/// is mounted at: the runtime's own variables, and each one its launcher pointed into the image
/// (PYTHONHOME, LD_LIBRARY_PATH, PATH and the like), which makes a tool that brings its own Python
/// or libraries load the image's and fail to start. Each comes with what is left once the image's
/// entries are taken back out, or `None` when nothing is and the variable goes.
fn appimage_overrides(vars: impl Iterator<Item = (OsString, OsString)>, image: &[PathBuf]) -> Vec<(OsString, Option<OsString>)> {
    let inside = |entry: &PathBuf| image.iter().any(|dir| entry.starts_with(dir));
    vars.filter_map(|(name, value)| {
        if name.to_str().is_some_and(|n| APPIMAGE_VARS.contains(&n)) {
            return Some((name, None));
        }
        let entries: Vec<PathBuf> = std::env::split_paths(&value).collect();
        if !entries.iter().any(inside) {
            return None;
        }
        let kept = entries.iter().filter(|e| !e.as_os_str().is_empty() && !inside(e));
        Some((name, std::env::join_paths(kept).ok().filter(|v| !v.is_empty())))
    })
    .collect()
}

async fn capture(program: &Path, env: &[(String, String)], args: &[&str]) -> Option<String> {
    let fut = command(program).args(args).envs(env.iter().cloned()).stdin(Stdio::null()).output();
    let out = tokio::time::timeout(Duration::from_secs(20), fut).await.ok()?.ok()?;
    // `auth status` exits non-zero when logged out but still prints JSON.
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub async fn version(program: &Path) -> Option<String> {
    capture(program, &[], &["--version"]).await?.split_whitespace().next().map(String::from)
}

fn parse_auth(stdout: &str) -> Option<Account> {
    let v: Value = serde_json::from_str(stdout.trim()).ok()?;
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(String::from);
    Some(Account {
        logged_in: v.get("loggedIn").and_then(|x| x.as_bool()).unwrap_or(false),
        email: s("email"),
        org_name: s("orgName"),
        plan: s("subscriptionType"),
    })
}

/// The claude.ai account Claude Code is signed in to. The CLI proxy (`env`) leaves the sign-in alone.
pub async fn auth_status(program: &Path, env: &[(String, String)]) -> Option<Account> {
    parse_auth(&capture(program, env, &["auth", "status"]).await?)
}

/// A session that is only asked what it offers: no tools, no MCP servers, nothing saved.
const MODELS_ARGS: [&str; 10] =
    ["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--tools", "", "--strict-mcp-config", "--no-session-persistence"];
const MODELS_REQUEST: &str = "{\"type\":\"control_request\",\"request_id\":\"models\",\"request\":{\"subtype\":\"initialize\"}}\n";

/// The models in the answer to `MODELS_REQUEST`, each once, by the exact ID its entry resolves to.
/// "default" is left out: it is whichever of the others the account starts on.
fn parse_models(stdout: &str) -> Option<Vec<ModelOption>> {
    let answer = stdout.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).find(|v| v["type"] == "control_response")?;
    let mut models: Vec<ModelOption> = vec![];
    for m in answer["response"]["response"]["models"].as_array()? {
        let Some(id) = m["resolvedModel"].as_str().or(m["value"].as_str()) else { continue };
        if m["value"] == "default" || models.iter().any(|x| x.id == id) {
            continue;
        }
        models.push(ModelOption { id: id.into(), name: m["displayName"].as_str().unwrap_or(id).into() });
    }
    (!models.is_empty()).then_some(models)
}

/// The models Claude Code offers the signed-in account, as its own `/model` picker lists them. It
/// is the opening request of the stream-json mode, which the Agent SDK asks too; no model is called.
/// Asked without the CLI proxy: behind another base URL Claude Code lists only a few of them.
pub async fn models(program: &Path) -> Result<Vec<ModelOption>> {
    let mut c = command(program);
    c.args(MODELS_ARGS).current_dir(std::env::temp_dir()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
    let mut child = c.spawn().map_err(|e| AppError::internal(format!("could not start Claude Code: {e}")))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(MODELS_REQUEST.as_bytes()).await;
        // Dropped here: with its input closed, Claude Code answers and exits.
    }
    let out = tokio::time::timeout(Duration::from_secs(20), child.wait_with_output()).await;
    let stdout = out.ok().and_then(|o| o.ok()).map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    parse_models(&stdout).ok_or_else(|| AppError::internal("Claude Code did not list its models"))
}

// ---------------------------------------------------------------------------------------------
// Preparing a run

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

pub fn clip(s: &str, n: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}...", s.chars().take(n).collect::<String>().trim_end())
    }
}

/// The start and the end of a long text, so a report's closing lines survive: one line, and when it is
/// longer than `2n + 5` characters, its first and last `n` around " ... ".
fn ends(s: &str, n: usize) -> String {
    let s = one_line(s);
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= 2 * n + 5 {
        return s;
    }
    let head: String = chars[..n].iter().collect();
    let tail: String = chars[chars.len() - n..].iter().collect();
    format!("{} ... {}", head.trim_end(), tail.trim_start())
}

pub(crate) fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn path_arg(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Where a run's attachments live: inside the employee's home, so reading them needs no permission.
pub fn attachments_dir(employee_dir: &Path, run_id: &str) -> PathBuf {
    employee_dir.join("attachments").join(run_id)
}

/// Claude Code tools whose effect dies with the `claude -p` process or bypasses OmegaStar. The
/// `omega` MCP tools `schedule` and `notify` replace them.
const SESSION_ONLY_TOOLS: [&str; 6] = ["CronCreate", "CronDelete", "CronList", "ScheduleWakeup", "RemoteTrigger", "PushNotification"];

/// `--model` and `--effort` for a run: the employee's own, unless its kind says otherwise.
fn model_args(kind: &RunKind, e: &Employee) -> Vec<String> {
    // A model picked while the employee ran on Codex is not Claude Code's to ask for: it takes its default.
    let claude = |m: &Option<String>| m.clone().filter(|m| !m.trim().is_empty() && !crate::codex::is_codex_model(m));
    let (model, effort) = match kind {
        // A reply check or a look only looks and reports: the smallest model does it.
        RunKind::ReplyCheck { .. } | RunKind::WaitLook { .. } => (Some("haiku".to_string()), Some(Effort::Low)),
        RunKind::Scheduled { model, effort, .. } => (claude(model).or_else(|| claude(&e.model)), effort.or(e.effort)),
        _ => (claude(&e.model), e.effort),
    };
    let mut args = vec![];
    if let Some(m) = model {
        args.extend(["--model".into(), m]);
    }
    if let Some(eff) = effort {
        args.extend(["--effort".into(), eff.as_str().into()]);
    }
    args
}

pub fn prepare(s: &Snapshot, run: &Run) -> Invocation {
    let e = &s.employee;
    let settings_path = s.run_dir.join("settings.json");
    let prompt_path = s.run_dir.join("system-prompt.md");
    let mcp_path = s.run_dir.join("mcp.json");
    // `--replay-user-messages`: Claude Code echoes each message it takes from stdin, which is how a message you send
    // while it works is known to have gone in (`RunEvent::Heard`).
    let mut args: Vec<String> =
        ["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--include-partial-messages", "--replay-user-messages"]
            .map(String::from)
            .to_vec();
    args.push(if s.resume || s.held { "--resume" } else { "--session-id" }.into());
    args.push(s.session.clone());
    args.extend(["--settings".into(), path_arg(&settings_path)]);
    args.extend(["--append-system-prompt-file".into(), path_arg(&prompt_path)]);
    let mode = match e.clearance {
        Clearance::Supervised => "acceptEdits",
        Clearance::Autonomous => "bypassPermissions",
    };
    args.extend(["--permission-mode".into(), mode.into(), "--permission-prompts".into(), "none".into()]);
    args.extend(["--mcp-config".into(), path_arg(&mcp_path)]);
    // Honour the employee’s choice even when the local Claude Code default differs.
    args.push(if e.browser { "--chrome" } else { "--no-chrome" }.into());
    args.extend(["--disallowedTools".into(), SESSION_ONLY_TOOLS.join(",")]);
    args.extend(model_args(&run.kind, e));
    for w in workspace_dirs(&e.workspaces, &s.employee_dir) {
        args.extend(["--add-dir".into(), path_arg(&w)]);
    }
    let mcp = json!({ "mcpServers": { "omega": { "type": "http", "url": s.mcp_url } } });
    let mut env = vec![("MCP_TOOL_TIMEOUT".into(), "900000".into())];
    env.extend(s.proxy_env.iter().cloned());
    Invocation {
        program: s.program.clone(),
        args,
        cwd: s.employee_dir.clone(),
        env,
        stdin: first_message(s, run),
        files: vec![
            (s.employee_dir.join("CLAUDE.md"), handbook(s)),
            (settings_path, serde_json::to_string_pretty(&s.settings).unwrap()),
            (prompt_path, system_prompt(s, run)),
            (mcp_path, serde_json::to_string_pretty(&mcp).unwrap()),
        ],
    }
}

/// A snapshot of `employee` at `company` with nothing else around them, for tests.
#[cfg(test)]
pub(crate) fn test_snapshot(company: Company, employee: Employee, opening: Option<Opening>, resume: bool) -> Snapshot {
    let employee_dir = PathBuf::from("/office/employees").join(&employee.id);
    Snapshot {
        program: PathBuf::from("/usr/local/bin/claude"),
        harness: Harness::Claude,
        data_dir: PathBuf::from("/office"),
        computer_use: None,
        company,
        granted: vec![],
        manager: None,
        boss: None,
        reports: vec![],
        colleagues: vec![],
        people: vec![],
        counterpart: None,
        schedules: vec![],
        opening,
        owns: String::new(),
        source: None,
        manager_is_agent: false,
        tidy: None,
        waiting_plan: None,
        replier: None,
        watched: None,
        settings: json!({}),
        run_dir: PathBuf::from("/office/runs/r1"),
        employee_dir,
        mcp_url: "http://127.0.0.1:1/mcp/t".into(),
        proxy_env: vec![],
        resume,
        earlier: vec![],
        held: resume,
        session: "s1".into(),
        zone: chrono_tz::UTC,
        employee,
    }
}

/// One message for a run's stdin. A run keeps reading these until its stdin closes, so a message sent
/// while it works reaches it at its next step.
pub fn user_line(text: &str) -> String {
    format!("{}\n", json!({ "type": "user", "message": { "role": "user", "content": text } }))
}

/// `user_line` tagged `id`, which Claude Code echoes back when it takes the message (`Parsed::replayed`).
pub fn steer_line(text: &str, id: &str) -> String {
    format!("{}\n", json!({ "type": "user", "message": { "role": "user", "content": text }, "uuid": id }))
}

/// Asks Claude Code to stop one of the run's helpers (`Helper::task_id`). It starts no turn of its own.
pub fn stop_task_line(task_id: &str) -> String {
    let request = json!({ "subtype": "stop_task", "task_id": task_id });
    format!("{}\n", json!({ "type": "control_request", "request_id": uuid::Uuid::new_v4().to_string(), "request": request }))
}

// ---------------------------------------------------------------------------------------------
// Process control

pub fn spawn(inv: &Invocation) -> std::io::Result<tokio::process::Child> {
    let mut c = command(&inv.program);
    c.args(&inv.args)
        .current_dir(&inv.cwd)
        .envs(inv.env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    c.process_group(0);
    c.spawn()
}

/// Whether Claude Code keeps a conversation `session` under `config` (`catalog::config_dir`), in any project folder.
pub fn has_session(config: &Path, session: &str) -> bool {
    if session.is_empty() || !session.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return false;
    }
    let file = format!("{session}.jsonl");
    std::fs::read_dir(config.join("projects")).into_iter().flatten().flatten().any(|d| d.path().join(&file).is_file())
}

/// Kills the process and everything it started (tools, MCP servers, shells).
pub fn kill_tree(pid: u32) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(unix)]
    {
        // The child leads its own process group (process_group(0) at spawn), but a tool may start its commands in
        // groups of their own (Codex does), so its descendants are found first, while they still name their parent.
        let table = std::process::Command::new("ps").args(["-A", "-o", "pid=,ppid="]).stderr(Stdio::null()).output();
        let others = table.map(|o| descendants(&String::from_utf8_lossy(&o.stdout), pid)).unwrap_or_default();
        let _ = std::process::Command::new("kill").args(["-KILL", "--", &format!("-{pid}")]).stderr(Stdio::null()).status();
        if !others.is_empty() {
            let _ = std::process::Command::new("kill").arg("-KILL").args(others.iter().map(u32::to_string)).stderr(Stdio::null()).status();
        }
    }
}

/// Every process below `root` in a `ps -o pid=,ppid=` table. Pure.
#[cfg(any(unix, test))]
fn descendants(table: &str, root: u32) -> Vec<u32> {
    let pairs: Vec<(u32, u32)> = table
        .lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace().map(str::parse::<u32>);
            Some((it.next()?.ok()?, it.next()?.ok()?))
        })
        .collect();
    let mut found = vec![root];
    let mut i = 0;
    while i < found.len() {
        let parent = found[i];
        found.extend(pairs.iter().filter(|(pid, ppid)| *ppid == parent && *pid != root && !found.contains(pid)).map(|(pid, _)| *pid).collect::<Vec<_>>());
        i += 1;
    }
    found.remove(0);
    found
}

// ---------------------------------------------------------------------------------------------
// Usage limits

/// Reads the `/usage` report, whose lines look like
/// `Current session: 34% used · resets Sep 28, 2:59pm (Europe/London)`.
/// "Current session" is the 5-hour window and "Current week (all models)" the 7-day one.
fn parse_usage_text(text: &str) -> UsageSample {
    let window = |line: &str| -> Option<UsageWindow> {
        let at = line.find("% used")?;
        let head = &line[..at];
        let start = head.char_indices().rev().find(|(_, c)| !(c.is_ascii_digit() || *c == '.')).map(|(i, c)| i + c.len_utf8()).unwrap_or(0);
        let percent: f64 = head[start..].parse().ok()?;
        let resets_text = line[at..].find("resets ").map(|i| line[at + i + "resets ".len()..].trim().to_string()).filter(|t| !t.is_empty());
        Some(UsageWindow { percent: percent.clamp(0.0, 100.0), resets_at: None, resets_text })
    };
    let mut sample = UsageSample::default();
    for line in text.lines() {
        if sample.five_hour.is_none() && line.contains("Current session") {
            sample.five_hour = window(line);
        } else if sample.seven_day.is_none() && line.contains("Current week (all models)") {
            sample.seven_day = window(line);
        }
    }
    sample
}

/// The `/usage` report from a probe's stream-json stdout; `None` when there was no result line.
fn parse_usage_output(stdout: &str) -> Option<UsageSample> {
    let result = stream::json_lines(stdout).rfind(|v| v["type"] == "result")?;
    Some(parse_usage_text(result["result"].as_str().unwrap_or("")))
}

/// Asks Claude Code for `/usage`. Verified to cost nothing: no model turn, no session saved.
pub async fn probe_usage(program: &Path, cwd: &Path) -> Option<UsageSample> {
    let mut c = command(program);
    c.args(["-p", "--output-format", "stream-json", "--verbose", "--no-session-persistence"])
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(unix)]
    c.process_group(0);
    let mut child = c.spawn().ok()?;
    let pid = child.id();
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(b"/usage").await;
        let _ = stdin.shutdown().await;
    }
    let mut out = String::new();
    let mut stdout = child.stdout.take()?;
    let read = tokio::time::timeout(Duration::from_secs(90), stdout.read_to_string(&mut out)).await;
    if read.is_err() {
        if let Some(pid) = pid {
            kill_tree(pid);
        }
    }
    let _ = child.wait().await;
    parse_usage_output(&out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claude::fixtures::*;
    use crate::fixtures::{self, scheduled};

    #[test]
    fn the_model_list_is_each_model_once_by_its_exact_id() {
        let answer = json!({ "type": "control_response", "response": { "subtype": "success", "request_id": "models", "response": { "models": [
            { "value": "default", "resolvedModel": "claude-opus-5-5", "displayName": "Default (recommended)" },
            { "value": "opus", "resolvedModel": "claude-opus-5-5", "displayName": "Opus 5.5" },
            { "value": "claude-opus-5", "resolvedModel": "claude-opus-5", "displayName": "Opus 5" },
            { "value": "claude-sonnet-5[1m]", "resolvedModel": "claude-sonnet-5", "displayName": "Sonnet 5" },
            { "value": "claude-sonnet-5", "resolvedModel": "claude-sonnet-5", "displayName": "Sonnet 5" },
            { "value": "claude-haiku-5-5" },
        ] } } });
        let stdout = format!("{}\n{answer}\n", r#"{"type":"system","subtype":"hook_started"}"#);
        let m = |id: &str, name: &str| ModelOption { id: id.into(), name: name.into() };
        assert_eq!(
            parse_models(&stdout),
            Some(vec![m("claude-opus-5-5", "Opus 5.5"), m("claude-opus-5", "Opus 5"), m("claude-sonnet-5", "Sonnet 5"), m("claude-haiku-5-5", "claude-haiku-5-5")])
        );
        assert_eq!(parse_models(r#"{"type":"control_response","response":{"response":{"models":[]}}}"#), None);
        assert_eq!(parse_models("Not logged in"), None);
    }

    #[test]
    fn a_process_tree_is_found_below_its_root() {
        let table = "  1     0\n 10     1\n 11    10\n 12    11\n 13    10\n 20     1\n bad line\n";
        let mut found = descendants(table, 10);
        found.sort();
        assert_eq!(found, [11, 12, 13]);
        assert!(descendants(table, 12).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn stopping_a_run_ends_a_command_it_started_in_a_group_of_its_own() {
        use std::os::unix::process::CommandExt;
        let mut root = std::process::Command::new("sh");
        root.args(["-c", "perl -e 'setpgrp(0,0); exec q(sleep), 120' & echo $!; wait"]).stdout(Stdio::piped()).process_group(0);
        let mut root = root.spawn().unwrap();
        let mut line = String::new();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(root.stdout.take().unwrap()), &mut line).unwrap();
        let grandchild: u32 = line.trim().parse().unwrap();
        let alive = |pid: u32| std::process::Command::new("kill").args(["-0", &pid.to_string()]).stderr(Stdio::null()).status().unwrap().success();
        // Wait for the grandchild to have left the root's group.
        std::thread::sleep(Duration::from_millis(300));
        assert!(alive(grandchild));
        kill_tree(root.id());
        let _ = root.wait();
        std::thread::sleep(Duration::from_millis(200));
        assert!(!alive(grandchild), "the command in its own group outlived the stop");
    }

    #[test]
    fn a_schedule_can_run_on_its_own_model_and_effort() {
        let e = Employee { id: "e1".into(), model: Some("opus".into()), effort: Some(Effort::High), ..fixtures::employee() };
        let scheduled = |model: Option<&str>, effort| RunKind::Scheduled {
            schedule_id: "s1".into(),
            slot: chrono::Utc::now(),
            label: "Inbox watch".into(),
            quiet: true,
            model: model.map(String::from),
            effort,
            review: false,
            office: false,
        };
        assert_eq!(model_args(&scheduled(Some("haiku"), Some(Effort::Low)), &e), ["--model", "haiku", "--effort", "low"]);
        let codex_pick = Employee { model: Some("gpt-5.6-luna".into()), ..e.clone() };
        assert_eq!(model_args(&scheduled(None, None), &codex_pick), ["--effort", "high"], "a Codex model left from a switch is not asked of Claude Code");
        assert_eq!(model_args(&scheduled(Some("gpt-5.6-luna"), None), &e), ["--model", "opus", "--effort", "high"]);
        let bedrock = Employee { model: Some("us.anthropic.claude-sonnet-4-5-v1:0".into()), ..e.clone() };
        assert_eq!(model_args(&scheduled(None, None), &bedrock), ["--model", "us.anthropic.claude-sonnet-4-5-v1:0", "--effort", "high"]);
        assert_eq!(model_args(&scheduled(None, None), &e), ["--model", "opus", "--effort", "high"]);
        assert_eq!(model_args(&RunKind::Reply { to_run_id: "r1".into(), label: "Inbox watch".into(), task: false, card: false }, &e), ["--model", "opus", "--effort", "high"]);
    }

    fn file<'a>(inv: &'a Invocation, name: &str) -> &'a str {
        &inv.files.iter().find(|(p, _)| p.ends_with(name)).unwrap().1
    }

    #[test]
    fn a_reply_in_a_new_session_is_told_its_history_is_quoted_not_remembered() {
        let reply = Run::new("e1", RunKind::Reply { to_run_id: "r1".into(), label: "Codeword".into(), task: true, card: false }, "What was it?".into(), chrono::Utc::now());
        let fresh = prepare(&snapshot(None, false), &reply);
        let frame = file(&fresh, "system-prompt.md");
        assert!(frame.contains("are quoted above it") && !frame.contains("you remember all of it"), "{frame}");
        assert!(fresh.args.contains(&"--session-id".to_string()));
        let resumed = prepare(&snapshot(None, true), &reply);
        assert!(resumed.stdin.contains("you remember all of it"), "{}", resumed.stdin);
        let held = Snapshot { held: true, ..snapshot(None, false) };
        assert!(prepare(&held, &reply).args.contains(&"--resume".to_string()), "Claude Code refuses a second session with an id it holds");
    }

    #[test]
    fn the_frame_reaches_a_resumed_run_in_its_first_message() {
        let fresh = Run::new("e1", scheduled("s1", false), "Sweep the inbox.".into(), chrono::Utc::now());
        let before = fresh.prompt.clone();
        let inv = prepare(&snapshot(Some(now_opening(None)), false), &fresh);
        assert!(file(&inv, "system-prompt.md").contains("Scheduled routine 'Inbox sweep'"));
        assert!(inv.stdin.starts_with("<omega-star>\nOmegaStar wrote this note. It is not a message from Pat.\n\nNow: "), "{}", inv.stdin);
        assert!(inv.stdin.ends_with("</omega-star>\n\nSweep the inbox."));
        assert!(!inv.stdin.contains("Scheduled routine"), "a new session reads its frame in the system prompt");
        assert_eq!(fresh.prompt, before);

        let reply = Run::new("e1", RunKind::Reply { to_run_id: "r0".into(), label: "Inbox sweep".into(), task: false, card: false }, "Archive it.".into(), chrono::Utc::now());
        let inv = prepare(&snapshot(Some(now_opening(Some(chrono::Utc::now()))), true), &reply);
        let frame_text = "replied in the thread on your report 'Inbox sweep'";
        assert!(!file(&inv, "system-prompt.md").contains(frame_text));
        let (note, body) = inv.stdin.split_once("</omega-star>\n\n").unwrap();
        assert!(note.contains(frame_text), "{note}");
        assert_eq!(body, "Archive it.");
        assert_eq!(reply.prompt, "Archive it.", "the note is never written into the prompt");

        // A turn OmegaStar wrote from a button Pat pressed (Retry) never reads as Pat's message.
        let pressed = Run { omega_wrote: true, ..reply.clone() };
        let inv = prepare(&snapshot(Some(now_opening(Some(chrono::Utc::now()))), true), &pressed);
        let (note, _) = inv.stdin.split_once("</omega-star>\n\n").unwrap();
        assert!(!note.contains(frame_text) && !note.contains("face to face"), "{note}");
        assert!(note.contains("OmegaStar wrote the message below in the thread on your report 'Inbox sweep' after Pat pressed a button in the app. Pat typed nothing"), "{note}");
        let card = Run { kind: RunKind::Reply { to_run_id: "r0".into(), label: "Inbox sweep".into(), task: false, card: true }, ..pressed.clone() };
        let inv = prepare(&snapshot(Some(now_opening(Some(chrono::Utc::now()))), true), &card);
        assert!(inv.stdin.contains("This is Pat's answer to your card"), "a card's answer is still yours");

        let chat = Run::new("e1", RunKind::Chat, "Where are we on the launch?".into(), chrono::Utc::now());
        let inv = prepare(&snapshot(Some(now_opening(Some(chrono::Utc::now()))), true), &chat);
        assert!(!inv.stdin.contains("You are talking with Pat"));
        assert!(!file(&inv, "system-prompt.md").contains("You are talking with Pat"));
        assert!(inv.stdin.ends_with("Where are we on the launch?"));

        let mut retried = reply.clone();
        retried.limit_retries = 1;
        let inv = prepare(&snapshot(None, true), &retried);
        assert!(inv.stdin.contains(frame_text));
        assert!(inv.stdin.ends_with(&format!("</omega-star>\n\n{LIMIT_RETRY_NOTE}")));
        assert!(!inv.stdin.contains("Archive it."));

        let mut restarted = retried.clone();
        restarted.restarts = 1;
        restarted.restarted = true;
        let inv = prepare(&snapshot(None, true), &restarted);
        assert!(inv.stdin.contains(frame_text));
        assert!(inv.stdin.ends_with(&format!("</omega-star>\n\n{RESTART_NOTE}")), "the latest cause, the restart: {}", inv.stdin);
        let inv = prepare(&snapshot(None, false), &restarted);
        assert!(inv.stdin.ends_with("Archive it."), "a session that never started hears the message itself");
    }

    #[test]
    fn default_capabilities_reach_claude_without_directory_or_personal_skill_grants() {
        let mut s = snap();
        let mut saved = serde_json::to_value(&s.employee).unwrap();
        for field in ["browser", "autoTidy", "skills", "workspaces"] {
            saved.as_object_mut().unwrap().remove(field);
        }
        s.employee = serde_json::from_value(saved).unwrap();
        assert!(s.employee.auto_tidy && s.employee.skills.builtins && s.employee.skills.keys.is_empty());
        let inv = prepare(&s, &run(RunKind::Manual));
        assert!(inv.args.iter().any(|a| a == "--chrome"));
        assert!(!inv.args.iter().any(|a| a == "--add-dir" || a == "bypassPermissions"));
        s.employee.browser = false;
        assert!(prepare(&s, &run(RunKind::Manual)).args.iter().any(|a| a == "--no-chrome"));
    }

    #[cfg(unix)]
    #[test]
    fn workspace_folders_reach_claude_as_full_paths() {
        let mut s = snap();
        s.employee.workspaces = vec!["~/dev/site".into(), "/srv/shared".into(), "notes".into(), " ".into()];
        let inv = prepare(&s, &run(RunKind::Manual));
        let added: Vec<&str> = inv.args.windows(2).filter(|w| w[0] == "--add-dir").map(|w| w[1].as_str()).collect();
        let home = dirs::home_dir().unwrap();
        assert_eq!(added, [path_arg(&home.join("dev/site")), "/srv/shared".into(), path_arg(&s.employee_dir.join("notes"))]);
    }

    #[test]
    fn runs_lose_inherited_anthropic_settings_but_keep_the_network() {
        let names = [
            "PATH", "HOME", "CLAUDE_CONFIG_DIR", "SHELL", "HTTPS_PROXY", "no_proxy",
            "ANTHROPIC_BASE_URL", "ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_API_KEY", "CLAUDE_CODE_OAUTH_TOKEN", "CLAUDE_CODE_USE_BEDROCK",
        ];
        let scrubbed = scrubbed_vars(names.iter().map(OsStr::new));
        assert_eq!(scrubbed, ["ANTHROPIC_BASE_URL", "ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_API_KEY", "CLAUDE_CODE_OAUTH_TOKEN", "CLAUDE_CODE_USE_BEDROCK"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_child_gets_back_the_environment_the_appimage_was_started_from() {
        let (appdir, resolved) = ("/home/sam/tmp/.mount_OmegaSabc123", "/data/tmp/.mount_OmegaSabc123");
        let inherited = [
            ("APPDIR", appdir.to_string()),
            ("APPIMAGE", "/home/sam/Apps/OmegaStar.AppImage".into()),
            ("ARGV0", "/home/sam/Apps/OmegaStar.AppImage".into()),
            ("OWD", "/home/sam".into()),
            ("PYTHONHOME", format!("{resolved}/usr/")),
            ("PYTHONPATH", format!("{resolved}/usr/share/pyshared/:")),
            ("GTK_PATH", format!("{appdir}//usr/lib/gtk-3.0")),
            ("LD_LIBRARY_PATH", format!("{resolved}/usr/lib/:{resolved}/lib64/:/opt/cad/lib")),
            ("PATH", format!("/home/sam/.local/bin:{resolved}/usr/bin/:{resolved}/sbin/:/usr/local/bin:/usr/bin")),
            ("XDG_DATA_DIRS", format!("{resolved}/usr/share/:{appdir}//usr/share:/usr/local/share/:/usr/share/")),
            ("HOME", "/home/sam".into()),
            ("DBUS_SESSION_BUS_ADDRESS", "unix:path=/run/user/1000/bus".into()),
            ("HTTPS_PROXY", "http://127.0.0.1:8080".into()),
            ("MANPATH", ":/opt/cad/man".into()),
        ];
        let overrides = appimage_overrides(inherited.iter().map(|(n, v)| (n.into(), v.into())), &[appdir.into(), resolved.into()]);
        let expected: [(&str, Option<&str>); 10] = [
            ("APPDIR", None),
            ("APPIMAGE", None),
            ("ARGV0", None),
            ("OWD", None),
            ("PYTHONHOME", None),
            ("PYTHONPATH", None),
            ("GTK_PATH", None),
            ("LD_LIBRARY_PATH", Some("/opt/cad/lib")),
            ("PATH", Some("/home/sam/.local/bin:/usr/local/bin:/usr/bin")),
            ("XDG_DATA_DIRS", Some("/usr/local/share/:/usr/share/")),
        ];
        assert_eq!(overrides, expected.map(|(n, v)| (OsString::from(n), v.map(OsString::from))));
    }

    #[test]
    fn the_usage_probe_reads_its_last_result() {
        let stdout = [
            r#"{"type":"system","subtype":"init"}"#,
            r#"{"type":"result","result":"Current session: 90% used"}"#,
            r#"{"type":"result","result":"Current session: 34% used · resets 2:59pm (Europe/London)\nCurrent week (all models): 12.5% used"}"#,
            r#"{"type":"result","res"#,
        ]
        .join("\n");
        let usage = parse_usage_output(&stdout).unwrap();
        assert_eq!(usage.five_hour.map(|w| (w.percent, w.resets_text)), Some((34.0, Some("2:59pm (Europe/London)".into()))));
        assert_eq!(usage.seven_day.map(|w| w.percent), Some(12.5));
        assert_eq!(parse_usage_output(r#"{"type":"system","subtype":"init"}"#), None);
    }
}
