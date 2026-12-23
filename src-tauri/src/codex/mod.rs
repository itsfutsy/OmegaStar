//! OpenAI's Codex as a second harness: finding it, its account, models and limits, preparing a run, and the
//! one-shot reply judge. A Codex run is OmegaStar itself started with `--codex-bridge` (`bridge`), which drives
//! `codex app-server` and delivers native OmegaStar frames (`translate`).

mod bridge;
mod children;
mod skills;
pub(crate) mod translate;

pub use bridge::main as bridge_main;

use crate::claude;
use crate::harness::launch::{Invocation, Snapshot};
use crate::model::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

/// The flag that makes OmegaStar run as a Codex bridge instead of the app: `--codex-bridge <config>`.
pub const BRIDGE_FLAG: &str = "--codex-bridge";
/// Distinguish an intentional end of input from a broken pipe if the app crashes.
pub const CLOSE: &str = "{\"type\":\"omega_close\"}\n";
/// The bridge's settings, written in the run's folder.
pub const BRIDGE_CONFIG: &str = "codex-bridge.json";
/// The folder under the data dir that maps each OmegaStar session to its Codex thread, one small file each.
pub const THREADS_DIR: &str = "codex-threads";
/// How long a one-shot question to `codex app-server` may take.
const ASK_LIMIT: Duration = Duration::from_secs(20);

// ---------------------------------------------------------------------------------------------
// Locating Codex

pub fn locate(override_path: Option<&str>) -> Option<PathBuf> {
    crate::harness::launch::locate_cli("codex", override_path)
}

/// Resolve once in the office process, then pass the absolute directory through
/// to the bridge. Finder and auto-start often have no shell environment at all.
static HOME: OnceLock<Option<OsString>> = OnceLock::new();

pub fn codex_home() -> Option<OsString> {
    HOME.get_or_init(|| login_var("CODEX_HOME")).clone()
}

pub fn init_home(data: &Path) {
    HOME.get_or_init(|| {
        let configured = login_var("CODEX_HOME").map(PathBuf::from);
        resolve_home(&data.join("codex-home"), configured).map(PathBuf::into_os_string)
    });
}

/// A deliberate override wins. Otherwise remember the last configured home for
/// this office, without guessing from other profiles or copying any credentials.
fn resolve_home(marker: &Path, configured: Option<PathBuf>) -> Option<PathBuf> {
    if let Some(path) = configured {
        let path = std::path::absolute(&path).unwrap_or(path);
        if path.is_dir() {
            if let Some(text) = path.to_str() {
                let tmp = marker.with_extension("tmp");
                if let Err(e) = std::fs::write(&tmp, text).and_then(|_| std::fs::rename(tmp, marker)) {
                    crate::log::log!("could not remember the Codex home: {e}");
                }
            }
        }
        return Some(path);
    }
    std::fs::read_to_string(marker).ok().map(PathBuf::from).filter(|p| p.is_absolute() && p.is_dir())
        .or_else(|| dirs::home_dir().map(|h| h.join(".codex")))
}

/// An environment variable as the app has it, else as the login shell sets it. `None` when neither sets it, or
/// when `name` is not a variable's name.
fn login_var(name: &str) -> Option<OsString> {
    if name.is_empty() || name.starts_with(|c: char| c.is_ascii_digit()) || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    if let Some(v) = std::env::var_os(name).filter(|v| !v.is_empty()) {
        return Some(v);
    }
    #[cfg(unix)]
    {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
        let out = std::process::Command::new(shell).args(["-lc", &format!("printf %s \"${name}\"")]).stdin(Stdio::null()).output().ok()?;
        let v = String::from_utf8(out.stdout).ok()?;
        (!v.trim().is_empty()).then(|| OsString::from(v.trim()))
    }
    #[cfg(not(unix))]
    {
        None
    }
}

/// A child process as `claude::command` makes one (no console window, the login shell's PATH, no Anthropic
/// credentials or Claude proxy settings), with the login shell's `CODEX_HOME`.
pub(crate) fn command(program: &Path) -> tokio::process::Command {
    let mut c = claude::command(program);
    if let Some(h) = codex_home() {
        c.env("CODEX_HOME", h);
    }
    c
}

/// The version in `codex --version`'s output, e.g. `codex-cli 0.177.4`. Pure.
fn parse_version(out: &str) -> Option<String> {
    out.lines().next()?.split_whitespace().last().filter(|v| v.starts_with(|c: char| c.is_ascii_digit())).map(String::from)
}

pub async fn version(program: &Path) -> Option<String> {
    let fut = command(program).arg("--version").stdin(Stdio::null()).stderr(Stdio::null()).output();
    let out = tokio::time::timeout(ASK_LIMIT, fut).await.ok()?.ok()?;
    parse_version(&String::from_utf8_lossy(&out.stdout))
}

// ---------------------------------------------------------------------------------------------
// One-shot questions to `codex app-server`

/// One JSON-RPC request line.
pub(crate) fn request_line(id: u64, method: &str, params: Value) -> String {
    format!("{}\n", json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
}

/// The handshake every app-server session opens with: `initialize`, then the `initialized` notice.
pub(crate) fn initialize_params() -> Value {
    json!({ "clientInfo": { "name": "omegastar", "version": env!("CARGO_PKG_VERSION") } })
}

pub(crate) const INITIALIZED: &str = "{\"jsonrpc\":\"2.0\",\"method\":\"initialized\"}\n";

/// The answer to request `id` in an app-server line: its result, or its error's message. `None` for any other line.
pub(crate) fn response_to(v: &Value, id: u64) -> Option<std::result::Result<Value, String>> {
    if v.get("method").is_some() || v["id"].as_u64() != Some(id) {
        return None;
    }
    Some(match v.get("error") {
        Some(e) => Err(e["message"].as_str().unwrap_or("Codex refused the request").to_string()),
        None => Ok(v["result"].clone()),
    })
}

/// Starts `codex app-server`, opens the session and asks each of `calls` in turn: each answer, or why it failed.
/// The server is stopped when the answers are in. Asked from an empty folder, so no project config loads.
async fn ask(program: &Path, calls: &[(&str, Value)]) -> Result<Vec<std::result::Result<Value, String>>> {
    let mut c = command(program);
    c.args(["app-server"]).current_dir(std::env::temp_dir()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
    let mut child = c.spawn().map_err(|e| AppError::internal(format!("could not start Codex: {e}")))?;
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        return Err(AppError::internal("could not talk to Codex"));
    };
    let mut lines = BufReader::new(stdout).lines();
    let talk = async {
        let mut answers = vec![];
        let all = std::iter::once(("initialize", initialize_params())).chain(calls.iter().map(|(m, p)| (*m, p.clone())));
        for (id, (method, params)) in all.enumerate() {
            let id = id as u64 + 1;
            stdin.write_all(request_line(id, method, params).as_bytes()).await.ok()?;
            let answer = loop {
                let line = lines.next_line().await.ok()??;
                if let Some(a) = serde_json::from_str::<Value>(&line).ok().and_then(|v| response_to(&v, id)) {
                    break a;
                }
            };
            if id == 1 {
                answer.ok()?;
                stdin.write_all(INITIALIZED.as_bytes()).await.ok()?;
            } else {
                answers.push(answer);
            }
        }
        Some(answers)
    };
    let answers = tokio::time::timeout(ASK_LIMIT, talk).await.ok().flatten();
    let _ = child.kill().await;
    answers.ok_or_else(|| AppError::internal("Codex did not answer"))
}

/// The models Codex offers, as its own picker lists them: hidden ones left out, its default first. Pure.
fn parse_models(list: &Value) -> Option<Vec<ModelOption>> {
    let mut models: Vec<(bool, ModelOption)> = vec![];
    for m in list["data"].as_array()? {
        let Some(id) = m["id"].as_str().or(m["model"].as_str()) else { continue };
        if m["hidden"].as_bool().unwrap_or(false) || models.iter().any(|(_, x)| x.id == id) {
            continue;
        }
        models.push((m["isDefault"].as_bool().unwrap_or(false), ModelOption { id: id.into(), name: m["displayName"].as_str().unwrap_or(id).into() }));
    }
    // Stable: the default first, the rest in Codex's order.
    models.sort_by_key(|(default, _)| !default);
    (!models.is_empty()).then(|| models.into_iter().map(|(_, m)| m).collect())
}

/// The models Codex offers the account or provider it runs on (`model/list`), less any a custom provider says it does
/// not serve: Codex lists its whole catalogue for one, and a run on a model the provider lacks fails at its start.
/// No model is called.
pub async fn models(program: &Path) -> Result<Vec<ModelOption>> {
    let mut answers = ask(program, &[("model/list", json!({})), ("config/read", json!({}))]).await?.into_iter();
    let list = answers.next().unwrap_or(Err(String::new())).map_err(|e| AppError::internal(format!("Codex did not list its models: {e}")))?;
    let models = parse_models(&list).ok_or_else(|| AppError::internal("Codex did not list its models"))?;
    let served = match answers.next() {
        Some(Ok(config)) => served_models(&config).await,
        _ => None,
    };
    Ok(served_only(models, served.as_deref()))
}

/// The model ids a custom provider serves, from its OpenAI-style `GET <base_url>/models` with the key its config gives.
/// `None` for OpenAI's own provider, or when the provider lists none.
async fn served_models(config: &Value) -> Option<Vec<String>> {
    let (_, provider) = custom_provider(config)?;
    let base = provider["base_url"].as_str()?.trim_end_matches('/');
    let key = match (provider["experimental_bearer_token"].as_str(), provider["env_key"].as_str()) {
        (Some(token), _) => Some(token.to_string()),
        (None, Some(var)) => {
            let var = var.to_string();
            tokio::task::spawn_blocking(move || login_var(&var)).await.ok().flatten().and_then(|v| v.into_string().ok())
        }
        (None, None) => None,
    };
    let mut request = crate::proxy::client().get(format!("{base}/models")).timeout(Duration::from_secs(5));
    if let Some(key) = key {
        request = request.bearer_auth(key);
    }
    let list: Value = request.send().await.ok()?.error_for_status().ok()?.json().await.ok()?;
    Some(list["data"].as_array()?.iter().filter_map(|m| m["id"].as_str().map(String::from)).collect())
}

/// Codex's models, left to those the provider serves. All of them when it gave no list, or one naming none of them
/// (a provider that names its models differently). Pure.
fn served_only(mut models: Vec<ModelOption>, served: Option<&[String]>) -> Vec<ModelOption> {
    if let Some(served) = served.filter(|s| models.iter().any(|m| s.contains(&m.id))) {
        models.retain(|m| served.contains(&m.id));
    }
    models
}

fn custom_provider(config: &Value) -> Option<(&str, &Value)> {
    let config = &config["config"];
    let id = config["model_provider"].as_str().filter(|p| !p.is_empty() && *p != "openai")?;
    Some((id, &config["model_providers"][id]))
}

/// The custom provider's display name, falling back to its config key.
fn provider_of(config: &Value) -> Option<String> {
    let (id, provider) = custom_provider(config)?;
    let name = provider["name"].as_str().filter(|n| !n.trim().is_empty());
    Some(name.unwrap_or(id).to_string())
}

/// Who Codex runs as, from `account/read` and `config/read`: a ChatGPT sign-in, an API key, or a custom provider,
/// which needs no sign-in. `None` when neither answered. Pure.
fn parse_account(account: Option<&Value>, config: Option<&Value>) -> Option<CodexAccount> {
    if account.is_none() && config.is_none() {
        return None;
    }
    let provider = config.and_then(provider_of);
    let a = account.map(|a| &a["account"]).filter(|a| a.is_object());
    let text = |k: &str| a.and_then(|a| a[k].as_str()).filter(|s| !s.is_empty()).map(String::from);
    Some(CodexAccount { signed_in: provider.is_some() || a.is_some(), email: text("email"), plan: text("planType"), provider })
}

/// Whether Codex is installed, its version and who it runs as.
pub async fn status(program: Option<&Path>) -> CodexStatus {
    let Some(program) = program else { return CodexStatus::default() };
    let calls = [("account/read", json!({ "refreshToken": false })), ("config/read", json!({}))];
    let (version, answers) = tokio::join!(version(program), ask(program, &calls));
    let answers = answers.unwrap_or_default();
    let ok = |i: usize| answers.get(i).and_then(|a| a.as_ref().ok());
    CodexStatus { found: true, path: Some(program.to_string_lossy().into_owned()), version, account: parse_account(ok(0), ok(1)) }
}

/// A Codex usage window (`RateLimitWindow`) as the office shows one, and whether it is the 5-hour one (else the
/// 7-day one), by its length. `None` for a missing window. Pure.
pub(crate) fn usage_window(w: &Value) -> Option<(bool, UsageWindow)> {
    let used = w["usedPercent"].as_f64()?;
    let short = w["windowDurationMins"].as_i64().is_none_or(|m| m <= 24 * 60);
    let resets_at = w["resetsAt"].as_i64().and_then(|s| chrono::DateTime::from_timestamp(s, 0));
    Some((short, UsageWindow { percent: used.clamp(0.0, 100.0), resets_at, resets_text: None }))
}

/// The 5-hour and 7-day windows in a `RateLimitSnapshot`. Pure.
pub(crate) fn windows_of(snapshot: &Value) -> (Option<UsageWindow>, Option<UsageWindow>) {
    let (mut five, mut seven) = (None, None);
    for w in ["primary", "secondary"].iter().filter_map(|k| usage_window(&snapshot[*k])) {
        match w {
            (true, w) => five = five.or(Some(w)),
            (false, w) => seven = seven.or(Some(w)),
        }
    }
    (five, seven)
}

const NO_LIMITS_PROVIDER: &str = "a custom model provider reports no limits";

/// Codex's limits from `account/rateLimits/read`, or why there are none. Pure.
fn parse_limits(read: Option<std::result::Result<Value, String>>, provider: Option<&str>) -> CodexLimits {
    let note = |n: &str| CodexLimits { note: Some(n.to_string()), ..CodexLimits::default() };
    match read {
        Some(Ok(v)) => {
            let (five_hour, seven_day) = windows_of(&v["rateLimits"]);
            if five_hour.is_none() && seven_day.is_none() {
                return note(if provider.is_some() { NO_LIMITS_PROVIDER } else { "Codex reports no limits for this account" });
            }
            CodexLimits { five_hour, seven_day, ..CodexLimits::default() }
        }
        _ if provider.is_some() => note(NO_LIMITS_PROVIDER),
        Some(Err(e)) => note(&format!("Codex could not read its limits: {}", claude::clip(&e, 160))),
        None => note("Codex did not answer"),
    }
}

pub enum Limits {
    Direct(CodexLimits),
    OfficeProxy,
}

/// Only the configured proxy may supply the pool. A custom provider's display name is arbitrary.
fn uses_proxy(config: &Value, proxy: &str) -> bool {
    let Some((_, provider)) = custom_provider(config) else { return false };
    let Some(base) = provider["base_url"].as_str() else { return false };
    let base = base.trim_end_matches('/');
    !proxy.is_empty() && (base == proxy || base.strip_suffix("/v1") == Some(proxy))
}

/// Codex's own reading, or a request to include Codex in the office proxy probe.
pub async fn limits(program: &Path, proxy: &str) -> Limits {
    let answers = ask(program, &[("account/rateLimits/read", Value::Null), ("config/read", json!({}))]).await.unwrap_or_default();
    let mut answers = answers.into_iter();
    let (read, config) = (answers.next(), answers.next());
    let config = config.and_then(|c| c.ok());
    if config.as_ref().is_some_and(|c| uses_proxy(c, proxy)) {
        return Limits::OfficeProxy;
    }
    let provider = config.as_ref().and_then(provider_of);
    Limits::Direct(parse_limits(read, provider.as_deref()))
}

// ---------------------------------------------------------------------------------------------
// Preparing a run

/// What the bridge needs to run one OmegaStar run on Codex, written to the run's folder as `BRIDGE_CONFIG`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BridgeConfig {
    /// The `codex` program.
    pub codex: PathBuf,
    /// The most recent run the resumed history must contain.
    pub expected_run: Option<String>,
    pub role: String,
    /// The OmegaStar session, which names the Codex thread in `threads`.
    pub session: String,
    /// `THREADS_DIR` under the data dir.
    pub threads: PathBuf,
    /// The employee's folder, where Codex works.
    pub cwd: PathBuf,
    /// `None`: Codex's default.
    pub model: Option<String>,
    /// The effort asked for, by Codex's name, before it is clamped to what the model offers.
    pub effort: Option<String>,
    /// Codex's sandbox mode: `danger-full-access` or `workspace-write`.
    pub sandbox: String,
    /// Writable beside `cwd` under `workspace-write`.
    pub writable_roots: Vec<PathBuf>,
    /// OmegaStar's system prompt for the run; the bridge adds `instruction_files` after it.
    pub system_prompt: String,
    /// The handbook and the company page, read when the bridge starts.
    pub instruction_files: Vec<PathBuf>,
    pub mcp_url: String,
    /// The employee's skills folder, which Codex lists as skills.
    pub skills_root: PathBuf,
    /// The computer use server (`cua_repl`) as the ChatGPT app ships it, when browser control is on and it is installed.
    pub computer_use: Option<Value>,
}

/// Model aliases and names that belong to Claude. Codex is never asked for one.
const CLAUDE_ALIASES: [&str; 7] = ["default", "best", "opus", "sonnet", "haiku", "fable", "opusplan"];

/// A Claude model or alias, which a Codex employee ignores (a schedule set while they ran on Claude, say). Pure.
pub fn is_claude_model(model: &str) -> bool {
    let m = model.trim().to_ascii_lowercase();
    m.starts_with("claude") || CLAUDE_ALIASES.iter().any(|a| m == *a || m.starts_with(&format!("{a}["))) || m.starts_with("anthropic")
}

/// An OpenAI model, which a Claude Code employee ignores (one picked while they ran on Codex, say). Anything else,
/// a Bedrock or gateway name included, is Claude Code's to resolve. Pure.
pub fn is_codex_model(model: &str) -> bool {
    let m = model.trim().to_ascii_lowercase();
    m.starts_with("gpt") || m.starts_with("codex") || (m.starts_with('o') && m[1..].starts_with(|c: char| c.is_ascii_digit()))
}

/// The model and effort a run of `kind` asks Codex for. A reply check or a look takes Codex's default model at low
/// effort. Pure.
fn model_effort(kind: &RunKind, e: &Employee) -> (Option<String>, Option<Effort>) {
    crate::harness::selection(Harness::Codex, kind, e)
}

/// Render exactly one opening after the app-server has verified the history.
pub fn opening_message(s: &mut Snapshot, run: &Run, resumed: bool) -> String {
    s.resume = resumed;
    claude::first_message(s, run)
}

/// The bridge receives the opening on stdin. Until the server confirms a
/// resume, do not render the message or read old transcripts into it.
pub fn prepare(s: &Snapshot, run: &Run) -> Invocation {
    let e = &s.employee;
    let config_path = s.run_dir.join(BRIDGE_CONFIG);
    // Claude discovers the employee handbook from its workspace. A concurrent
    // Codex assignment must never overwrite that file with its own instructions.
    let handbook_path = s.run_dir.join("CLAUDE.md");
    let mut instruction_files = vec![handbook_path.clone()];
    // The company page beside the employees' folders, which Claude Code finds by itself.
    instruction_files.extend(s.employee_dir.parent().map(|p| p.join("CLAUDE.md")));
    let (model, effort) = model_effort(&run.kind, e);
    let autonomous = e.clearance == Clearance::Autonomous;
    let config = BridgeConfig {
        codex: s.program.clone(),
        role: e.slug.clone(),
        expected_run: if !s.resume {
            None
        } else if run.restarted || run.limit_retries > 0 {
            Some(run.id.clone())
        } else {
            s.earlier.last().map(|r| r.id.clone())
        },
        session: s.session.clone(),
        threads: s.data_dir.join(THREADS_DIR),
        cwd: s.employee_dir.clone(),
        model,
        effort: effort.map(|e| e.as_str().to_string()),
        sandbox: if autonomous { "danger-full-access" } else { "workspace-write" }.into(),
        writable_roots: if autonomous { vec![] } else { workspace_dirs(&e.workspaces, &s.employee_dir) },
        system_prompt: claude::system_prompt(s, run),
        instruction_files,
        mcp_url: s.mcp_url.clone(),
        skills_root: s.employee_dir.join("skills"),
        computer_use: s.computer_use.clone().filter(|_| e.browser),
    };
    let program = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("omega-star"));
    // The test runner cannot enter the desktop executable's bridge mode.
    #[cfg(test)]
    let program = std::env::var_os("OMEGASTAR_TEST_BRIDGE").map(PathBuf::from).unwrap_or(program);
    Invocation {
        program,
        args: vec![BRIDGE_FLAG.into(), config_path.to_string_lossy().into_owned()],
        cwd: s.employee_dir.clone(),
        env: codex_home().and_then(|h| h.into_string().ok()).map(|h| ("CODEX_HOME".into(), h)).into_iter().collect(),
        stdin: if s.resume { String::new() } else { claude::first_message(s, run) },
        files: vec![(handbook_path, claude::handbook(s)), (config_path, serde_json::to_string_pretty(&config).unwrap_or_default())],
    }
}

// ---------------------------------------------------------------------------------------------
// Computer use

/// Where the ChatGPT app's computer use plugin keeps its versions: under `CODEX_HOME`, then under `~/.codex`.
fn computer_use_roots() -> Vec<PathBuf> {
    let tail = ["plugins", "cache", "openai-bundled", "unified-computer-use"];
    let mut roots: Vec<PathBuf> = codex_home().map(PathBuf::from).into_iter().collect();
    roots.extend(dirs::home_dir().map(|h| h.join(".codex")));
    roots.dedup();
    roots.into_iter().map(|r| tail.iter().fold(r, |p, t| p.join(t))).collect()
}

/// The newest of a plugin's version folders by their numbers, e.g. `26.1120.41243` over `26.987.1`. Pure.
fn newest_version(names: &[String]) -> Option<&String> {
    let key = |n: &String| n.split('.').map(|p| p.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    names.iter().filter(|n| n.starts_with(|c: char| c.is_ascii_digit())).max_by_key(|n| key(n))
}

/// The `cua_repl` server in a plugin's `.mcp.json`, as it is shipped. Pure.
fn cua_server(mcp: &Value) -> Option<Value> {
    let s = mcp["mcpServers"]["cua_repl"].clone();
    (s.is_object() && s["command"].is_string()).then_some(s)
}

/// The computer use server, when the ChatGPT app has installed it for Codex.
pub fn computer_use() -> Option<Value> {
    computer_use_roots().into_iter().find_map(|root| {
        let names: Vec<String> = std::fs::read_dir(&root).ok()?.flatten().filter_map(|d| d.file_name().to_str().map(String::from)).collect();
        let text = std::fs::read_to_string(root.join(newest_version(&names)?).join(".mcp.json")).ok()?;
        cua_server(&serde_json::from_str(&text).ok()?)
    })
}

// ---------------------------------------------------------------------------------------------
// The session's thread

/// The file that names `session`'s Codex thread. Session ids are OmegaStar's own, but only safe characters are kept.
pub fn thread_file(threads: &Path, session: &str) -> PathBuf {
    let name: String = session.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    threads.join(if name.is_empty() { "session".into() } else { name })
}

/// The Codex thread an OmegaStar session already has, if any.
pub fn thread_of(threads: &Path, session: &str) -> Option<String> {
    let id = std::fs::read_to_string(thread_file(threads, session)).ok()?;
    Some(id.trim().to_string()).filter(|t| !t.is_empty())
}

/// Records `thread` as `session`'s. Idempotent: an unchanged record is left alone.
pub fn keep_thread(threads: &Path, session: &str, thread: &str) -> std::io::Result<()> {
    if thread_of(threads, session).as_deref() == Some(thread) {
        return Ok(());
    }
    std::fs::create_dir_all(threads)?;
    let path = thread_file(threads, session);
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, thread)?;
    std::fs::rename(tmp, path)
}

// ---------------------------------------------------------------------------------------------
// The reply judge

/// Asks Codex whether the messages in `prompt` answer the ask, as `claude::judge` asks Claude: one bare turn at low
/// effort, read-only, nothing saved, its answer bound to the judge's schema. `cwd` is an empty folder.
pub async fn judge(program: &Path, cwd: &Path, prompt: &str) -> Result<(Verdict, String)> {
    claude::verdict_of(&bare(Turn { who: "the judge", effort: "low", limit: claude::JUDGE_LIMIT, files: cwd }, program, cwd, prompt, claude::JUDGE_SCHEMA).await?)
}

/// Asks Codex `prompt` in the folder `cwd`, whose files it can read, as `claude::ask` asks Claude. The turn's own files go
/// beside that folder, so a turn that reads it never finds them.
pub async fn ask_model(program: &Path, cwd: &Path, prompt: &str, schema: &str) -> Result<Value> {
    bare(Turn { who: "the test", effort: "medium", limit: claude::ASK_LIMIT, files: cwd.parent().unwrap_or(cwd) }, program, cwd, prompt, schema).await
}

/// How a `bare` turn runs.
struct Turn<'a> {
    /// What an error calls it.
    who: &'a str,
    effort: &'a str,
    limit: Duration,
    /// Where its schema and answer are written while it runs.
    files: &'a Path,
}

/// One bare, read-only turn of Codex, given `prompt` on stdin: the object it answers, bound to `schema`. Stopped after
/// its limit, or when the caller stops waiting.
async fn bare(turn: Turn<'_>, program: &Path, cwd: &Path, prompt: &str, schema: &str) -> Result<Value> {
    let Turn { who, effort, limit, files } = turn;
    let tag = uuid::Uuid::new_v4().simple().to_string();
    let (schema_file, answer) = (files.join(format!("schema-{tag}.json")), files.join(format!("answer-{tag}.json")));
    std::fs::write(&schema_file, schema)?;
    let mut c = command(program);
    c.arg("exec")
        .args(["--skip-git-repo-check", "--ephemeral", "-s", "read-only", "-c"])
        .arg(format!("model_reasoning_effort=\"{effort}\""))
        .arg("--output-schema")
        .arg(&schema_file)
        .arg("-o")
        .arg(&answer)
        .arg("-C")
        .arg(cwd)
        .arg("-")
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    c.process_group(0);
    let spawned = c.spawn();
    let result = async {
        let mut child = spawned.map_err(|e| AppError::internal(format!("could not start Codex: {e}")))?;
        let pid = child.id();
        let (stdin, mut stderr) = (child.stdin.take(), child.stderr.take());
        let talk = async move {
            if let Some(mut stdin) = stdin {
                let _ = stdin.write_all(prompt.as_bytes()).await;
                let _ = stdin.shutdown().await;
            }
            let mut errors = String::new();
            if let Some(e) = stderr.as_mut() {
                let _ = e.read_to_string(&mut errors).await;
            }
            errors
        };
        let answered = tokio::time::timeout(limit, talk).await;
        if answered.is_err() {
            if let Some(pid) = pid {
                claude::kill_tree(pid);
            }
        }
        let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
        let Ok(errors) = answered else {
            return Err(AppError::internal(format!("{who} did not answer within {} minutes", limit.as_secs() / 60)));
        };
        let out = std::fs::read_to_string(&answer).unwrap_or_default();
        serde_json::from_str::<Value>(out.trim()).map_err(|_| AppError::internal(format!("{who} gave no result: {}", claude::clip(&claude::one_line(&errors), 300))))
    }
    .await;
    let _ = std::fs::remove_file(&schema_file);
    let _ = std::fs::remove_file(&answer);
    result
}

#[cfg(test)]
mod tests;
