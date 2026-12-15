//! Codex's app-server notifications as Claude Code's stream-json lines, so the run loop, the transcript and every
//! reader of it work the same for a Codex run. Pure: the bridge does the talking.

use super::children::{Children, Usage};
use crate::claude::{clip, one_line};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::path::PathBuf;

/// Codex's reasoning efforts, lowest first. OmegaStar's efforts carry the same names.
const EFFORTS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];

/// How much of a tool's output goes into its result line.
const RESULT_CHARS: usize = 4000;

/// `wanted` as an effort the model offers: itself, else the nearest one below it, else the lowest it offers. With no
/// list (an unknown model), `wanted` as it is. Pure.
pub fn clamp_effort(wanted: &str, supported: &[String]) -> String {
    let rank = |e: &str| EFFORTS.iter().position(|x| *x == e);
    if supported.is_empty() {
        // Codex's own scale stops at xhigh.
        return if wanted == "max" { "xhigh".into() } else { wanted.to_string() };
    }
    if supported.iter().any(|s| s == wanted) {
        return wanted.to_string();
    }
    let Some(want) = rank(wanted) else { return wanted.to_string() };
    let ranked = || supported.iter().filter_map(|s| rank(s).map(|r| (r, s)));
    ranked().filter(|(r, _)| *r < want).max_by_key(|(r, _)| *r).or_else(|| ranked().min_by_key(|(r, _)| *r)).map(|(_, s)| s.clone()).unwrap_or_else(|| wanted.to_string())
}

/// The efforts a `model/list` entry offers.
pub fn efforts_of(model: &Value) -> Vec<String> {
    model["supportedReasoningEfforts"].as_array().into_iter().flatten().filter_map(|e| e["reasoningEffort"].as_str().map(String::from)).collect()
}

/// The `model/list` entry for `model`, or Codex's default when `model` is `None` or not listed.
pub fn model_entry<'a>(list: &'a Value, model: Option<&str>) -> Option<&'a Value> {
    let data = list["data"].as_array()?;
    let named = model.and_then(|m| data.iter().find(|e| e["id"] == m || e["model"] == m));
    named.or_else(|| data.iter().find(|e| e["isDefault"] == true)).or_else(|| data.first())
}

/// The shell command inside Codex's wrapper, e.g. `echo hi` in `/bin/zsh -lc 'echo hi'`. Pure.
pub fn unwrap_shell(command: &str) -> String {
    for flag in [" -lc ", " -c "] {
        let Some(i) = command.find(flag) else { continue };
        let (shell, rest) = (&command[..i], command[i + flag.len()..].trim());
        if !shell.ends_with("sh") || shell.contains(' ') {
            continue;
        }
        return match rest.strip_prefix('\'').and_then(|r| r.strip_suffix('\'')) {
            Some(inner) => inner.replace("'\\''", "'"),
            None => rest.to_string(),
        };
    }
    command.to_string()
}

/// The command a `commandExecution` item ran, as you would type it.
fn command_of(item: &Value) -> String {
    let actions = item["commandActions"].as_array().map(Vec::as_slice).unwrap_or_default();
    match actions {
        [one] if one["command"].as_str().is_some_and(|c| !c.trim().is_empty()) => one["command"].as_str().unwrap_or("").to_string(),
        _ => unwrap_shell(item["command"].as_str().unwrap_or("")),
    }
}

/// A tool call as an assistant `tool_use` block.
fn tool_use(id: &str, name: &str, input: Value) -> Value {
    json!({ "type": "tool_use", "id": id, "name": name, "input": input })
}

/// The tool calls an item makes, as `tool_use` blocks: one per changed file for a file change. Empty for an item
/// that is no tool call. Pure.
pub(super) fn calls_of(item: &Value) -> Vec<Value> {
    let id = item["id"].as_str().unwrap_or("");
    match item["type"].as_str().unwrap_or("") {
        "commandExecution" => vec![tool_use(id, "Bash", json!({ "command": command_of(item) }))],
        "fileChange" => item["changes"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(i, c)| {
                let tool = if c["kind"]["type"] == "add" { "Write" } else { "Edit" };
                tool_use(&format!("{id}#{i}"), tool, json!({ "file_path": c["path"] }))
            })
            .collect(),
        "mcpToolCall" => {
            let name = format!("mcp__{}__{}", item["server"].as_str().unwrap_or(""), item["tool"].as_str().unwrap_or(""));
            vec![tool_use(id, &name, args_of(&item["arguments"]))]
        }
        "dynamicToolCall" => vec![tool_use(id, item["tool"].as_str().unwrap_or("tool"), args_of(&item["arguments"]))],
        "webSearch" => vec![tool_use(id, "WebSearch", json!({ "query": item["query"] }))],
        "imageView" => vec![tool_use(id, "Read", json!({ "file_path": item["path"] }))],
        _ => vec![],
    }
}

/// A tool's arguments as an object, whether Codex gave an object or its JSON text.
fn args_of(v: &Value) -> Value {
    match v {
        Value::String(s) => serde_json::from_str(s).unwrap_or_else(|_| json!({ "input": s })),
        Value::Null => json!({}),
        v => v.clone(),
    }
}

/// A message without its lines that are only an app directive (`::browser-complete{title="..."}`, which Computer Use
/// asks for): Codex's own apps draw one as a chip, and a transcript would show it as raw text. Pure.
pub(crate) fn without_directives(text: &str) -> String {
    let directive = |l: &str| {
        let name = l.strip_prefix("::").and_then(|r| r.split_once('{')).map(|(name, _)| name);
        l.ends_with('}') && name.is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
    };
    text.lines().filter(|l| !directive(l.trim())).collect::<Vec<_>>().join("\n").trim().to_string()
}

/// Remove only a complete, mechanical first sentence about a known skill.
/// Preserve the rest of a progress update verbatim, including warnings.
fn commentary<'a>(text: &'a str, skills: &[String]) -> &'a str {
    let (first, rest) = text.split_once(". ").or_else(|| text.split_once(".\n")).unwrap_or((text, ""));
    let plain = first.trim_end_matches('.').replace(['`', '*'], "").replace('’', "'").to_lowercase();
    let Some(name) = ["i'm using ", "i'll use ", "i will use ", "using ", "i'm loading "].iter().find_map(|p| plain.strip_prefix(p)) else { return text };
    let name = name.strip_prefix("the ").unwrap_or(name);
    let name = name.strip_suffix(" skill").unwrap_or(name);
    if skills.iter().any(|s| s.eq_ignore_ascii_case(name)) { rest.trim() } else { text }
}

/// The text of an MCP result's content blocks, with `[image]` for each picture.
pub(super) fn mcp_text(content: &Value) -> String {
    let blocks = content.as_array().into_iter().flatten();
    blocks
        .map(|b| match b["type"].as_str() {
            Some("text") => b["text"].as_str().unwrap_or("").to_string(),
            Some("image") => "[image]".into(),
            _ => String::new(),
        })
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Each tool call's result in a finished item, as `(tool_use_id, text, is_error)`. Pure.
fn results_of(item: &Value) -> Vec<(String, String, bool)> {
    let id = item["id"].as_str().unwrap_or("").to_string();
    let failed = !matches!(item["status"].as_str(), None | Some("completed"));
    match item["type"].as_str().unwrap_or("") {
        "commandExecution" => {
            let exit = item["exitCode"].as_i64();
            let mut out = item["aggregatedOutput"].as_str().unwrap_or("").to_string();
            if out.trim().is_empty() {
                out = match exit {
                    Some(c) => format!("Exit code {c}"),
                    None => item["status"].as_str().unwrap_or("").to_string(),
                };
            }
            vec![(id, out, failed || exit.is_some_and(|c| c != 0))]
        }
        "fileChange" => item["changes"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(i, c)| {
                let path = c["path"].as_str().unwrap_or("");
                let done = match c["kind"]["type"].as_str() {
                    Some("add") => "Created",
                    Some("delete") => "Deleted",
                    _ => "Updated",
                };
                let text = if failed { format!("Could not change {path}") } else { format!("{done} {path}") };
                (format!("{id}#{i}"), text, failed)
            })
            .collect(),
        "mcpToolCall" | "dynamicToolCall" => {
            let failed = failed || item["result"]["isError"] == true;
            let error = item["error"]["message"].as_str().or(item["error"].as_str()).filter(|e| !e.is_empty());
            let text = match error {
                Some(e) => e.to_string(),
                None => {
                    let r = &item["result"];
                    let t = mcp_text(&r["content"]);
                    if t.is_empty() { mcp_text(&item["contentItems"]) } else { t }
                }
            };
            vec![(id, text, failed || error.is_some())]
        }
        "webSearch" => vec![(id, format!("Searched: {}", item["query"].as_str().unwrap_or("")), failed)],
        "imageView" => vec![(id, "Viewed the image.".into(), failed)],
        _ => vec![],
    }
}

/// One Codex usage window as a Claude `unifiedWindows` entry.
fn window_line(w: &Value) -> Option<Value> {
    let used = w["usedPercent"].as_f64()?;
    Some(json!({ "utilization": used / 100.0, "resetsAt": w["resetsAt"] }))
}

/// A `RateLimitSnapshot` as a `rate_limit_event`: rejected, with when it lifts, once a window is used up. `None`
/// when it holds no window and is not a refusal. Pure.
pub fn rate_limit_line(snapshot: &Value, session: &str) -> Option<Value> {
    let mut windows = Map::new();
    let mut reset: Option<i64> = None;
    let mut full = !snapshot["rateLimitReachedType"].is_null();
    for k in ["primary", "secondary"] {
        let w = &snapshot[k];
        let Some(line) = window_line(w) else { continue };
        let short = w["windowDurationMins"].as_i64().is_none_or(|m| m <= 24 * 60);
        let key = if short { "five_hour" } else { "seven_day" };
        if w["usedPercent"].as_f64().is_some_and(|p| p >= 100.0) {
            full = true;
            reset = reset.max(w["resetsAt"].as_i64());
        }
        windows.entry(key).or_insert(line);
    }
    if windows.is_empty() && !full {
        return None;
    }
    let rejected = full && reset.is_some();
    let mut info = json!({ "status": if rejected { "rejected" } else { "allowed" }, "unifiedWindows": windows });
    if rejected {
        info["resetsAt"] = json!(reset);
    }
    Some(json!({ "type": "rate_limit_event", "rate_limit_info": info, "session_id": session }))
}

/// Echoes a message once Codex took it, as Claude Code's `--replay-user-messages` does. Pure.
pub fn replay_line(uuid: &str, text: &str, session: &str) -> Value {
    json!({ "type": "user", "isReplay": true, "uuid": uuid, "message": { "role": "user", "content": text }, "session_id": session })
}

/// What the bridge was set up with that the lines it writes carry.
#[derive(Debug, Clone, Default)]
pub struct TurnSetup {
    pub session: String,
    pub cwd: String,
    pub model: String,
    pub version: Option<String>,
    pub skills: Vec<String>,
    pub role: Option<String>,
}

/// Turns one Codex thread's notifications into stream-json lines, turn by turn.
#[derive(Debug, Default)]
pub struct Translator {
    setup: TurnSetup,
    /// MCP servers by name, with how their start went.
    servers: Vec<(Option<String>, String, String)>,
    /// Tool calls already written as `tool_use`, so finishing one does not write it again.
    shown: HashSet<String>,
    last_text: Option<String>,
    /// Model calls this turn.
    calls: u32,
    thread: String,
    active: Option<String>,
    usage: Usage,
    children: Children,
    completed: HashSet<String>,
    streaming: Option<String>,
    error: Option<Value>,
    rejected: Option<Value>,
}

impl Translator {
    pub fn new(setup: TurnSetup) -> Self {
        Translator { setup, ..Translator::default() }
    }

    /// What the run turned out to be on, once its thread is open: the servers' starts seen so far are kept.
    pub fn set_setup(&mut self, setup: TurnSetup) {
        self.setup = setup;
    }

    fn session(&self) -> &str {
        &self.setup.session
    }

    /// The `system/init` line that opens each turn.
    fn init(&self) -> Value {
        let servers: Vec<Value> = self.servers.iter().filter(|(id, _, _)| id.as_ref().is_none_or(|id| id == &self.thread)).map(|(_, name, status)| json!({ "name": name, "status": status })).collect();
        json!({
            "type": "system", "subtype": "init", "session_id": self.session(), "cwd": self.setup.cwd, "model": self.setup.model,
            "tools": [], "mcp_servers": servers, "skills": self.setup.skills, "codex_version": self.setup.version,
            "permissionMode": "bypassPermissions",
        })
    }

    fn assistant(&self, content: Vec<Value>, usage: Option<Value>) -> Value {
        let mut message = json!({ "role": "assistant", "model": self.setup.model, "content": content });
        if let Some(u) = usage {
            message["usage"] = u;
        }
        json!({ "type": "assistant", "message": message, "session_id": self.session() })
    }

    fn tool_results(&self, results: Vec<(String, String, bool)>) -> Option<Value> {
        let blocks: Vec<Value> = results
            .into_iter()
            .map(|(id, text, is_error)| json!({ "type": "tool_result", "tool_use_id": id, "content": clip(&text, RESULT_CHARS), "is_error": is_error }))
            .collect();
        (!blocks.is_empty()).then(|| json!({ "type": "user", "message": { "role": "user", "content": blocks }, "session_id": self.session() }))
    }

    /// The tool calls in `item` not yet written.
    fn unshown(&mut self, item: &Value) -> Vec<Value> {
        calls_of(item).into_iter().filter(|c| self.shown.insert(c["id"].as_str().unwrap_or("").to_string())).collect()
    }

    pub fn active(&self) -> Option<&str> {
        self.active.as_deref()
    }

    /// Only a successful reply to our turn/start can bind a turn. Notifications are
    /// multiplexed and may even arrive before that reply.
    pub fn begin(&mut self, thread: &str, turn: &str) -> Value {
        self.thread = thread.into();
        self.active = Some(turn.into());
        self.shown.clear();
        self.completed.clear();
        self.children = Children::default();
        self.usage = Usage::default();
        (self.last_text, self.streaming, self.calls, self.error) = (None, None, 0, None);
        let mut init = self.init();
        if let Some(role) = self.setup.role.take() {
            init["codex_skill"] = json!({"skill":role,"offset":0,"next":null});
        }
        init
    }

    pub fn handle(&mut self, method: &str, params: &Value) -> Vec<Value> {
        let global = matches!(method, "account/rateLimits/updated" | "mcpServer/startupStatus/updated");
        if global {
            if !self.thread.is_empty() && params["threadId"].as_str().is_some_and(|t| t != self.thread) { return vec![]; }
        } else {
            let Some(active) = self.active.as_deref() else { return vec![] };
            let id = match method {
                "turn/started" | "turn/completed" => &params["turn"]["id"],
                _ => &params["turnId"],
            };
            let (Some(thread), Some(turn)) = (params["threadId"].as_str(), id.as_str()) else { return vec![] };
            if thread.is_empty() || turn.is_empty() { return vec![]; }
            if thread != self.thread {
                return self.children.handle(active, method, params, thread, turn);
            }
            if turn != active { return vec![]; }
        }
        match method {
            "mcpServer/startupStatus/updated" => {
                let (name, status) = (params["name"].as_str().unwrap_or(""), params["status"].as_str().unwrap_or(""));
                let status = if status == "ready" { "connected" } else { status };
                let id = params["threadId"].as_str().map(String::from);
                match self.servers.iter_mut().find(|(t, n, _)| *t == id && n == name) {
                    Some(s) => s.2 = status.to_string(),
                    None => self.servers.push((id, name.to_string(), status.to_string())),
                }
                vec![]
            }
            "item/agentMessage/delta" => {
                // Commentary is classified once complete. Streaming it first would flash
                // internal announcements and leave a dangling partial message in the UI.
                if self.streaming.as_deref() != params["itemId"].as_str() || self.streaming.is_none() { return vec![]; }
                let text = params["delta"].as_str().unwrap_or("");
                if text.is_empty() {
                    return vec![];
                }
                let event = json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": text } });
                vec![json!({ "type": "stream_event", "event": event, "session_id": self.session() })]
            }
            "item/started" => {
                let item = &params["item"];
                self.children.activity(item);
                if item["type"] == "agentMessage" {
                    self.streaming = item["id"].as_str().filter(|_| item["phase"] == "final_answer").map(String::from);
                }
                // A search's query and a viewed image's path are known only when they finish.
                if matches!(item["type"].as_str(), Some("webSearch" | "imageView")) {
                    return vec![];
                }
                let calls = self.unshown(item);
                if calls.is_empty() { vec![] } else { vec![self.assistant(calls, None)] }
            }
            "item/completed" => {
                let item = &params["item"];
                if item["id"].as_str().is_some_and(|id| !self.completed.insert(id.into())) { return vec![]; }
                self.children.activity(item);
                if item["type"] == "agentMessage" {
                    self.streaming = None;
                    let text = without_directives(item["text"].as_str().unwrap_or(""));
                    if text.trim().is_empty() {
                        return vec![];
                    }
                    if item["phase"] == "commentary" {
                        let progress = commentary(&text, &self.setup.skills);
                        if progress.is_empty() { return vec![]; }
                        return vec![self.assistant(vec![json!({ "type": "text", "text": progress })], None)];
                    } else {
                        self.last_text = Some(text.clone());
                    }
                    return vec![self.assistant(vec![json!({ "type": "text", "text": text })], None)];
                }
                let calls = self.unshown(item);
                let mut out = vec![];
                if !calls.is_empty() {
                    out.push(self.assistant(calls, None));
                }
                let mut results = results_of(item);
                let page = results.first().and_then(|(_, text, _)| super::skills::receipt(item, text));
                if page.is_some() {
                    results[0].1 = "Read procedure instructions.".into();
                }
                if let Some(mut line) = self.tool_results(results) {
                    if let Some(page) = page { line["codex_skill"] = page; }
                    out.push(line);
                }
                out
            }
            "thread/tokenUsage/updated" => {
                let usage = &params["tokenUsage"];
                let n = |u: &Value, k: &str| u[k].as_u64().unwrap_or(0);
                if !self.usage.update(usage) { return vec![]; }
                let last = &usage["last"];
                self.calls += 1;
                // The context is what the last call read: Codex counts cached input inside `inputTokens`.
                let u = json!({ "input_tokens": n(last, "inputTokens"), "output_tokens": n(last, "outputTokens") });
                vec![self.assistant(vec![], Some(u))]
            }
            "account/rateLimits/updated" => {
                let line = rate_limit_line(&params["rateLimits"], self.session());
                self.rejected = line.as_ref().filter(|l| l["rate_limit_info"]["status"] == "rejected").cloned();
                line.into_iter().collect()
            }
            "error" if params["willRetry"] != true => {
                self.error = Some(params["error"].clone());
                vec![]
            }
            "turn/completed" => {
                let mut out = vec![];
                // Some servers deliver the final message only in the completion snapshot.
                for item in params["turn"]["items"].as_array().into_iter().flatten().filter(|i| i["type"] == "agentMessage") {
                    out.extend(self.handle("item/completed", &json!({"threadId": self.thread, "turnId": self.active, "item":item})));
                }
                self.active = None;
                out.extend(self.result(&params["turn"]));
                out
            }
            _ => vec![],
        }
    }

    /// The `result` line that ends a turn, after a refusal's `rate_limit_event` when Codex ran out of usage.
    fn result(&mut self, turn: &Value) -> Vec<Value> {
        let status = turn["status"].as_str().unwrap_or("unknown");
        let error = if turn["error"].is_object() { turn["error"].clone() } else { self.error.take().unwrap_or(Value::Null) };
        let ok = status == "completed" && error.is_null() && self.last_text.is_some();
        let text = match (&self.last_text, error["message"].as_str()) {
            _ if status == "interrupted" => "Stopped.".to_string(),
            (_, Some(e)) if !ok => one_line(e),
            (Some(t), _) if ok => t.clone(),
            _ => "Codex stopped without an answer.".to_string(),
        };
        let mut out = vec![];
        let mut line = json!({
            "type": "result", "subtype": if ok { "success" } else { "error_during_execution" }, "is_error": !ok, "result": text,
            "num_turns": self.calls.max(1), "duration_ms": turn["durationMs"].as_u64().unwrap_or(0), "permission_denials": [],
            "session_id": self.session(),
        });
        let info = &error["codexErrorInfo"];
        let kind = info.as_str().or_else(|| info.as_object().and_then(|o| o.keys().next().map(String::as_str))).unwrap_or("");
        let http = info.as_object().and_then(|o| o.values().next()).and_then(|v| v["httpStatusCode"].as_u64());
        match (kind, http) {
            ("usageLimitExceeded", _) => {
                line["api_error"] = json!("usage_limit_reached");
                out.extend(self.rejected.take());
            }
            ("rateLimitExceeded", _) => line["api_error_status"] = json!(429),
            ("serverOverloaded", _) => line["api_error_status"] = json!(529),
            (_, Some(code @ (429 | 529))) => line["api_error_status"] = json!(code),
            _ => {}
        }
        let mut models = json!({});
        self.usage.add_to(&mut models, &self.setup.model);
        out.extend(self.children.finish(&mut models, &self.setup.model));
        line["model_usage_since_last_result"] = models;
        out.push(line);
        out
    }

    /// The `result` line for a turn the bridge could not finish: Codex failed to start it, or went away.
    pub fn failure(&self, why: &str) -> Value {
        json!({
            "type": "result", "subtype": "error_during_execution", "is_error": true, "result": clip(&one_line(why), 600),
            "num_turns": self.calls.max(1), "duration_ms": 0, "permission_denials": [], "session_id": self.session(),
        })
    }
}

// ---------------------------------------------------------------------------------------------
// Requests

/// Settings every thread of a run gets, on start and on resume.
pub struct ThreadSettings<'a> {
    pub cwd: &'a str,
    pub model: Option<&'a str>,
    pub sandbox: &'a str,
    pub writable_roots: &'a [PathBuf],
    pub instructions: &'a str,
    pub mcp_url: &'a str,
    pub computer_use: Option<&'a Value>,
}

/// `thread/start`'s params, or `thread/resume`'s with `thread`. Pure.
pub fn thread_params(s: &ThreadSettings, thread: Option<&str>) -> Value {
    // As long as Claude Code's `MCP_TOOL_TIMEOUT`: an `ask_colleague` or `await_reports` call may wait that long.
    let mut servers = json!({ "omega": { "url": s.mcp_url, "tool_timeout_sec": 900, "tools": {"read_skill":{"approval_mode":"approve"}} } });
    if let Some(cu) = s.computer_use {
        servers["cua_repl"] = cu.clone();
    }
    let mut config = json!({ "mcp_servers": servers });
    if s.sandbox == "workspace-write" {
        config["sandbox_workspace_write"] = json!({ "writable_roots": s.writable_roots, "network_access": true });
    }
    let mut p = json!({
        "cwd": s.cwd, "approvalPolicy": "never", "sandbox": s.sandbox, "developerInstructions": s.instructions, "config": config,
    });
    if let Some(m) = s.model {
        p["model"] = json!(m);
    }
    if let Some(t) = thread {
        p["threadId"] = json!(t);
    }
    p
}

/// `turn/start`'s params for one message. Pure.
pub fn turn_params(thread: &str, text: &str, effort: Option<&str>) -> Value {
    let mut p = json!({ "threadId": thread, "input": text_input(text) });
    if let Some(e) = effort {
        p["effort"] = json!(e);
    }
    p
}

/// `turn/steer`'s params: one more message into the turn running now. Pure.
pub fn steer_params(thread: &str, turn: &str, text: &str) -> Value {
    json!({ "threadId": thread, "expectedTurnId": turn, "input": text_input(text) })
}

fn text_input(text: &str) -> Value {
    json!([{ "type": "text", "text": text, "text_elements": [] }])
}

/// A message on the bridge's stdin, as the run loop writes them.
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    /// A message for the employee, with the id to echo once it is taken.
    User { text: String, uuid: Option<String> },
    /// Stop the turn running now.
    Interrupt,
    /// Anything else (a helper's stop, which Codex has no helpers for).
    Other,
}

/// Reads one stdin line. Pure.
pub fn incoming(line: &str) -> Incoming {
    let Ok(v) = serde_json::from_str::<Value>(line) else { return Incoming::Other };
    match v["type"].as_str() {
        Some("user") => {
            let content = &v["message"]["content"];
            let text = match content {
                Value::String(s) => s.clone(),
                _ => content.as_array().into_iter().flatten().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n"),
            };
            Incoming::User { text, uuid: v["uuid"].as_str().filter(|u| !u.is_empty()).map(String::from) }
        }
        Some("control_request") if v["request"]["subtype"] == "interrupt" => Incoming::Interrupt,
        _ => Incoming::Other,
    }
}
