//! Parsing Claude Code's stream-json output into run events.

use super::*;
use crate::harness::{tool_brief, Update as Parsed};
#[cfg(test)]
use crate::harness::{merge_outcome, recover_attempt, replay, transcript_outcome, omega_line, last_total, office_calls, run_cost, steered, unheard};
use std::borrow::Cow;
use std::collections::HashMap;

fn percent_of(utilization: f64) -> f64 {
    ((utilization * 1000.0).round() / 10.0).clamp(0.0, 100.0)
}

fn suggested_rule(tool: &str, input: &Value) -> String {
    match (tool, input.get("command").and_then(|c| c.as_str()).and_then(|c| c.split_whitespace().next())) {
        ("Bash", Some(word)) => format!("Bash({word}:*)"),
        _ => tool.to_string(),
    }
}

/// The commands a Bash line runs, split where Claude Code checks each one on its own: at `&&`, `||`, `;`, `|` and line
/// breaks outside quotes. A lone `&`, as in `2>&1`, does not split. `None` when a line break, `;` or `|` may not end a
/// command: a heredoc (`<<`), a subshell (`(`), command substitution (`$(`, a backtick), a comment, `$'...'` (which
/// escapes quotes) or `>|`.
fn command_parts(command: &str) -> Option<Vec<&str>> {
    let mut chars = command.char_indices().peekable();
    let (mut parts, mut start, mut quote, mut word_start) = (vec![], 0, None, true);
    while let Some((i, c)) = chars.next() {
        let next = chars.peek().map(|&(_, next)| next);
        let splits = match (quote, c) {
            (Some(q), _) if c == q => {
                quote = None;
                false
            }
            (Some('\''), _) => false,
            (_, '\\') => {
                if chars.next().is_some_and(|(_, escaped)| escaped == '\n') {
                    continue;
                }
                false
            }
            (_, '`') => return None,
            (_, '$') if next == Some('(') => return None,
            (Some(_), _) => false,
            (None, '(' | ')') => return None,
            (None, '$') if next == Some('\'') => return None,
            (None, '<') if next == Some('<') => return None,
            (None, '>') if next == Some('|') => return None,
            (None, '#') if word_start => return None,
            (None, '\'' | '"') => {
                quote = Some(c);
                false
            }
            (None, '&' | '|') if next == Some(c) => {
                chars.next();
                true
            }
            (None, ';' | '\n' | '|') => true,
            _ => false,
        };
        word_start = c.is_whitespace() || matches!(c, ';' | '&' | '|');
        if splits {
            parts.push(&command[start..i]);
            start = chars.peek().map_or(command.len(), |&(next, _)| next);
        }
    }
    parts.push(&command[start..]);
    Some(parts.into_iter().map(str::trim).filter(|p| !p.is_empty()).collect())
}

/// Words that start a shell construct, not a program, so a part starting with one is not a command of its own.
const SHELL_KEYWORDS: &[&str] = &["if", "then", "else", "elif", "fi", "case", "esac", "for", "select", "while", "until", "do", "done", "function", "time", "coproc"];

/// Each distinct program a Bash line runs, with the first command that runs it. `None` unless every command starts
/// with a plain program name: not a variable (`FOO=1 npm test`), a shell keyword (`for`) or a bracket (`{`).
fn programs_of(command: &str) -> Option<Vec<(&str, &str)>> {
    let mut programs: Vec<(&str, &str)> = vec![];
    for part in command_parts(command)? {
        let program = part.split_whitespace().next()?;
        if SHELL_KEYWORDS.contains(&program) || !program.chars().all(|c| c.is_ascii_alphanumeric() || "._/~+-".contains(c)) {
            return None;
        }
        if !programs.iter().any(|&(p, _)| p == program) {
            programs.push((program, part));
        }
    }
    Some(programs)
}

/// What a denied call asks to allow. Claude Code checks each command of a Bash line on its own, so a line that runs
/// several programs (`cd app && npm test`) is one denial per program, each with its own rule. Anything else is one.
fn denials_of(tool: String, input: &Value, home: &Path) -> Vec<Denial> {
    let programs = match input["command"].as_str() {
        Some(command) if tool == "Bash" => programs_of(command).unwrap_or_default(),
        _ => vec![],
    };
    if programs.len() < 2 {
        return vec![Denial { brief: tool_brief(input, home), suggested_rule: suggested_rule(&tool, input), tool }];
    }
    programs.into_iter().map(|(program, part)| Denial { tool: tool.clone(), brief: clip(&one_line(part), 160), suggested_rule: format!("Bash({program}:*)") }).collect()
}

/// The rule that allows every tool of an MCP server: `mcp__claude-in-chrome__*` for
/// `mcp__claude-in-chrome__javascript_tool`. `None` for a tool that is not an MCP tool.
pub fn mcp_server_rule(tool: &str) -> Option<String> {
    let rest = tool.strip_prefix("mcp__")?;
    let (server, name) = rest.split_once("__")?;
    (!server.is_empty() && !name.is_empty()).then(|| format!("mcp__{server}__*"))
}

/// Every tool of the Claude in Chrome extension, which `--chrome` connects.
pub const CHROME_RULE: &str = "mcp__claude-in-chrome__*";
const CHROME_TOOLS: &str = "mcp__claude-in-chrome__";

/// What a failed result says when Claude or a proxy is turning requests away for now, in older builds that send no
/// status with it.
const TURNED_AWAY: [&str; 2] = ["temporarily limiting requests", "cooling down"];

/// How a proxy introduces the wait it states: older builds say `reset after`, newer ones `retry after`.
const WAIT_STATED: [&str; 2] = ["reset after ", "retry after "];

/// The wait a turned-away result states, as a proxy prints it in hours, minutes and seconds: `(reset after 12m30s)`,
/// `(retry after 1m27.5s)`. `None` when it states none, one in another unit (`500ms`), or one that rounds to no time.
/// Pure.
pub fn eases_in(text: &str) -> Option<chrono::Duration> {
    let from = WAIT_STATED.iter().filter_map(|w| text.rfind(w).map(|i| i + w.len())).max()?;
    let after = &text[from..];
    let mut rest = after.split(|c: char| !(c.is_ascii_alphanumeric() || c == '.')).next()?.trim_end_matches('.');
    let mut secs = 0.0;
    while !rest.is_empty() {
        let (n, tail) = rest.split_at(rest.find(|c: char| c.is_ascii_alphabetic())?);
        let (unit, tail) = tail.split_at(tail.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(tail.len()));
        let scale = match unit {
            "h" => 3600.0,
            "m" => 60.0,
            "s" => 1.0,
            _ => return None,
        };
        secs += n.parse::<f64>().ok()? * scale;
        rest = tail;
    }
    let ms = (secs * 1000.0).round() as i64;
    (ms > 0).then(|| chrono::Duration::milliseconds(ms))
}

/// The line carries the HTTP status of a request turned away for now: 429 rate limited or 529 overloaded.
fn turned_away_status(v: &Value) -> bool {
    matches!(v["api_error_status"].as_u64(), Some(429 | 529))
}

/// The limit a result line says stopped the run. Pure.
fn limit_of(v: &Value, ok: bool) -> Option<Limit> {
    if v["api_error"] == "usage_limit_reached" {
        return Some(Limit::Usage);
    }
    let text = v["result"].as_str().unwrap_or("");
    let turned_away = turned_away_status(v) || TURNED_AWAY.iter().any(|t| text.contains(t));
    (!ok && turned_away).then_some(Limit::Transient)
}

/// What a result line says the run spent. An empty `model_usage_since_last_result` means nothing since the last one.
fn spend_of(v: &Value) -> Spend {
    let own = v["model_usage_since_last_result"].as_object().and_then(|m| m.values().map(|u| u["costUSD"].as_f64()).sum::<Option<f64>>());
    Spend { own, total: v["total_cost_usd"].as_f64() }
}

/// The tokens a result line says each model used since the previous result (`model_usage_since_last_result`), less
/// cache re-reads (`ModelTokens`). A model that used none is left out.
fn tokens_of(v: &Value) -> Vec<ModelTokens> {
    let count = |u: &Value| ["inputTokens", "cacheCreationInputTokens", "outputTokens"].iter().filter_map(|k| u[k].as_u64()).sum::<u64>();
    v["model_usage_since_last_result"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(model, u)| ModelTokens { model: model.clone(), tokens: count(u) })
        .filter(|m| m.tokens > 0)
        .collect()
}

/// The text of a tool result, whether its content is a string or a list of text blocks.
pub fn result_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().filter_map(|b| b.get("text").and_then(|t| t.as_str())).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

/// Parses one stream-json line. `home` is the employee directory, used to shorten file paths.
pub fn parse_line(line: &str, home: &Path) -> Parsed {
    let mut p = Parsed::default();
    let Ok(v) = serde_json::from_str::<Value>(line) else { return p };
    let str_at = |v: &Value, k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    // Subagent traffic (parent_tool_use_id set) stays in the raw transcript only.
    let nested = crate::harness::is_nested(&v);
    if nested && v["type"] != "stream_event" {
        return p;
    }
    p.active = !nested && (matches!(v["type"].as_str(), Some("assistant" | "user"))
        || (v["type"] == "system" && v["subtype"] == "init"));
    match v.get("type").and_then(|t| t.as_str()).unwrap_or("") {
        "stream_event" => {
            p.partial = true;
            let ev = &v["event"];
            if !nested && ev["type"] == "content_block_delta" && ev["delta"]["type"] == "text_delta" {
                p.events.push(RunEvent::TextDelta { text: str_at(&ev["delta"], "text") });
            }
        }
        "system" if v["subtype"] == "init" => {
            let skills = v["skills"].as_array().map(|a| a.iter().filter_map(|s| s.as_str().map(String::from)).collect()).unwrap_or_default();
            p.events.push(RunEvent::Init { model: str_at(&v, "model"), skills });
            p.claude_version = v["claude_code_version"].as_str().map(String::from);
            p.chrome = Some(v["tools"].as_array().into_iter().flatten().any(|t| t.as_str().is_some_and(|t| t.starts_with(CHROME_TOOLS))));
        }
        "system" if v["subtype"] == "permission_denied" => {
            p.denied = Some(DeniedReason {
                tool_use_id: str_at(&v, "tool_use_id"),
                kind: str_at(&v, "decision_reason_type"),
                reason: str_at(&v, "decision_reason"),
            });
        }
        // Claude Code reports every background job as a task: sub-agents and shell commands alike, and
        // the ones a sub-agent starts too. Only the sub-agents the employee started are shown.
        "system" if v["subtype"] == "task_started" => {
            if v["task_type"] == "local_agent" && !v["owned_by_subagent"].as_bool().unwrap_or(false) {
                p.events.push(RunEvent::TaskStarted {
                    task_id: str_at(&v, "task_id"),
                    tool_use_id: str_at(&v, "tool_use_id"),
                    name: clip(&one_line(&str_at(&v, "description")), 120),
                });
            }
        }
        "system" if v["subtype"] == "background_tasks_changed" => {
            let tasks = v["tasks"].as_array().into_iter().flatten();
            p.helpers = Some(
                tasks
                    .map(|t| Helper {
                        task_id: str_at(t, "task_id"),
                        name: clip(&one_line(&str_at(t, "description")), 80),
                        parent: t["parent_task_id"].as_str().filter(|id| !id.is_empty()).map(String::from),
                    })
                    .collect(),
            );
        }
        "system" if v["subtype"] == "task_progress" => {
            let u = &v["usage"];
            p.events.push(RunEvent::TaskProgress {
                task_id: str_at(&v, "task_id"),
                activity: clip(&one_line(&str_at(&v, "description")), 160),
                last_tool: v["last_tool_name"].as_str().filter(|t| !t.is_empty()).map(String::from),
                tool_uses: u["tool_uses"].as_u64().unwrap_or(0) as u32,
                tokens: u["total_tokens"].as_u64().unwrap_or(0),
                duration_ms: u["duration_ms"].as_u64().unwrap_or(0),
            });
        }
        "system" if v["subtype"] == "task_notification" => {
            let u = &v["usage"];
            p.events.push(RunEvent::TaskEnded {
                task_id: str_at(&v, "task_id"),
                outcome: match v["status"].as_str() {
                    Some("completed") => TaskOutcome::Done,
                    Some("failed" | "error") => TaskOutcome::Failed,
                    _ => TaskOutcome::Stopped,
                },
                tool_uses: u["tool_uses"].as_u64().unwrap_or(0) as u32,
                tokens: u["total_tokens"].as_u64().unwrap_or(0),
                duration_ms: u["duration_ms"].as_u64().unwrap_or(0),
            });
        }
        "assistant" if !nested => {
            // After a usage limit Claude Code writes a `<synthetic>` message with zero usage: it is not
            // the context's size.
            let m = &v["message"];
            let tokens = |k: &str| m["usage"][k].as_u64().unwrap_or(0);
            let size = tokens("input_tokens") + tokens("cache_read_input_tokens") + tokens("cache_creation_input_tokens");
            if m["model"] != "<synthetic>" && size > 0 {
                p.context = Some(size);
            }
            p.throttled = v["error"] == "rate_limit" || turned_away_status(&v);
            // What Claude Code writes when a limit turns the request away is not the employee's words: a failed
            // result carries them.
            let turned_away = m["model"] == "<synthetic>" && p.throttled;
            for b in v["message"]["content"].as_array().into_iter().flatten() {
                match b["type"].as_str() {
                    Some("text") if !turned_away && !str_at(b, "text").trim().is_empty() => p.events.push(RunEvent::Text { text: str_at(b, "text") }),
                    Some("tool_use") => p.events.push(RunEvent::ToolCall {
                        id: str_at(b, "id"),
                        tool: str_at(b, "name"),
                        brief: tool_brief(&b["input"], home),
                    }),
                    _ => {}
                }
            }
        }
        "user" if v["isReplay"] == true => p.replayed = Some(str_at(&v, "uuid")),
        "user" if !nested && v["hook_feedback"]["event"] == "Stop" => p.events.push(RunEvent::HeldBack),
        "user" if !nested => {
            for b in v["message"]["content"].as_array().into_iter().flatten().filter(|b| b["type"] == "tool_result") {
                p.events.push(RunEvent::ToolResult {
                    id: str_at(b, "tool_use_id"),
                    ok: !b["is_error"].as_bool().unwrap_or(false),
                    brief: clip(&one_line(&result_text(&b["content"])), 200),
                });
            }
        }
        "result" => {
            let ok = !v["is_error"].as_bool().unwrap_or(false) && v["subtype"] == "success";
            let o = Outcome {
                ok,
                text: str_at(&v, "result"),
                subtype: str_at(&v, "subtype"),
                turns: v["num_turns"].as_u64().unwrap_or(0) as u32,
                duration_ms: v["duration_ms"].as_u64().unwrap_or(0),
                denials: v["permission_denials"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .flat_map(|d| {
                        let tool_use_id = str_at(d, "tool_use_id");
                        denials_of(str_at(d, "tool_name"), &d["tool_input"], home).into_iter().map(move |denial| Denied { tool_use_id: tool_use_id.clone(), denial })
                    })
                    .collect(),
                limit: limit_of(&v, ok),
                notice: v["origin"]["kind"] == "task-notification",
                before_notice: None,
            };
            p.events.push(RunEvent::Result {
                ok: o.ok,
                text: o.text.clone(),
                turns: o.turns,
                duration_ms: o.duration_ms,
                notice: o.notice,
            });
            p.outcome = Some(o);
            if !nested {
                p.spend = Some(spend_of(&v));
                p.tokens = tokens_of(&v);
            }
        }
        "rate_limit_event" => {
            let info = &v["rate_limit_info"];
            if info["status"] == "rejected" {
                p.limited = info["resetsAt"].as_i64().or(v["resetsAt"].as_i64()).and_then(|s| chrono::DateTime::from_timestamp(s, 0));
                p.throttled = p.limited.is_none();
            }
            let windows = &info["unifiedWindows"];
            let window = |k: &str| {
                let w = &windows[k];
                Some(UsageWindow {
                    percent: percent_of(w["utilization"].as_f64()?),
                    resets_at: w["resetsAt"].as_i64().and_then(|s| chrono::DateTime::from_timestamp(s, 0)),
                    resets_text: None,
                })
            };
            let sample = UsageSample { five_hour: window("five_hour"), seven_day: window("seven_day"), accounts: vec![] };
            if sample.five_hour.is_some() || sample.seven_day.is_some() {
                p.usage = Some(sample);
            }
        }
        "omega" => {
            if let Ok(ev) = serde_json::from_value::<RunEvent>(v["event"].clone()) {
                let card = v.get("answered_card").and_then(|c| serde_json::from_value(c.clone()).ok());
                p.events.push(crate::harness::display_event(ev, card.as_ref()));
            }
        }
        _ => {}
    }
    p
}

/// A transcript line without the image data Claude Code keeps in tool results, which the app never shows: each
/// image's base64 becomes a short note of its media type and size, and the line stays valid JSON. Any other line
/// comes back as it was, and so does one already stripped.
pub fn without_images(line: &str) -> Cow<'_, str> {
    if !line.contains("base64") {
        return Cow::Borrowed(line);
    }
    let Ok(mut v) = serde_json::from_str::<Value>(line) else { return Cow::Borrowed(line) };
    if strip_images(&mut v) {
        Cow::Owned(v.to_string())
    } else {
        Cow::Borrowed(line)
    }
}

/// Replaces the data of every image in `v`: an image block's `source.data`, and the Read tool's own result's
/// `file.base64`. True when it replaced any.
fn strip_images(v: &mut Value) -> bool {
    match v {
        Value::Object(o) => {
            let mut changed = false;
            if o.get("type").and_then(Value::as_str) == Some("image") {
                for (inner, kind, data) in [("source", "media_type", "data"), ("file", "type", "base64")] {
                    if let Some(x) = o.get_mut(inner).and_then(Value::as_object_mut) {
                        changed |= note_image(x, kind, data);
                    }
                }
            }
            o.values_mut().fold(changed, |c, x| strip_images(x) | c)
        }
        Value::Array(a) => a.iter_mut().fold(false, |c, x| strip_images(x) | c),
        _ => false,
    }
}

/// Puts a note such as `[image/png, 12 KB, left out]` in place of base64 image data. A note is never base64,
/// which has no `[`, so a second pass leaves it alone.
fn note_image(o: &mut serde_json::Map<String, Value>, kind: &str, data: &str) -> bool {
    let Some(len) = o.get(data).and_then(Value::as_str).filter(|d| !d.starts_with('[')).map(str::len) else { return false };
    let media = o.get(kind).and_then(Value::as_str).unwrap_or("image").to_string();
    o.insert(data.into(), Value::String(format!("[{media}, {} KB, left out]", (len * 3 / 4).div_ceil(1024))));
    true
}

/// The helpers of a run (sub-agents, monitors, shells) Claude Code stopped because they were still working when its
/// turn ended, by the names stderr gives them, each on one line and clipped. Empty when it stopped some but named
/// none, as older versions did; `None` when it stopped none.
pub fn stopped_helper_names(stderr: &str) -> Option<Vec<String>> {
    let lines: Vec<&str> = stderr.lines().filter(|l| l.contains("Background tasks still running")).collect();
    if lines.is_empty() {
        return None;
    }
    // "... after the last turn (subagent \"Check the totals\", shell \"npm test\"); stopping them."
    Some(
        lines
            .iter()
            .filter_map(|l| l.split_once('(').and_then(|(_, rest)| rest.rsplit_once(')')).map(|(inside, _)| inside))
            .flat_map(|inside| inside.split('"').skip(1).step_by(2))
            .map(|n| clip(&one_line(n), 80))
            .collect(),
    )
}

/// What OmegaStar tells an employee who stopped after sub-agents of theirs, named by `names` (never empty), answered
/// before the helpers they started had finished: those helpers' results came to the employee, and nothing used them.
pub fn carry_on(names: &[String]) -> String {
    let names: Vec<String> = names.iter().map(|n| format!("\"{n}\"")).collect();
    let (who, what) = match names.len() {
        1 => (format!("{} answered before the helpers it started had finished", names[0]), "what it was for"),
        _ => (format!("These sub-agents answered before the helpers they started had finished: {}", names.join(", ")), "what they were for"),
    };
    format!("OmegaStar: {who}, so their results came to you and nothing has used them yet. Finish {what} now, then give your report. If that is already done, say so in one line.")
}

/// The line a run's report gets when helpers of the run (sub-agents, monitors, shells) were stopped because they
/// were still working when its turn ended, naming each one by `names`.
pub fn stopped_helpers(names: &[String]) -> String {
    let names: Vec<String> = names.iter().map(|n| format!("\"{n}\"")).collect();
    match names.len() {
        0 => "Claude Code stopped helpers that had not finished when the run ended.".to_string(),
        1 => format!("Claude Code stopped a helper that had not finished when the run ended: {}.", names[0]),
        n => format!("Claude Code stopped {n} helpers that had not finished when the run ended: {}.", names.join(", ")),
    }
}

/// What a Chrome tool returns when the browser extension is not connected (not marked as an error).
const CHROME_DOWN: &str = "Browser extension is not connected";

/// Chrome counts as down once its calls keep finding the extension not connected: this many in a row, or for this
/// many seconds, with none working since. The first call of a run often loses a race and the next one works.
const CHROME_FAILURES: u32 = 3;
const CHROME_GRACE_SECS: i64 = 45;

/// What a run's stream says beyond its events, gathered as it goes: which call each result answers,
/// why calls were denied, whether Chrome dropped, and whether requests were turned away.
#[derive(Default)]
pub struct RunSignals {
    /// tool_use_id -> (seq, tool)
    calls: HashMap<String, (usize, String)>,
    denied: HashMap<String, DeniedReason>,
    /// tool -> seq of its latest ok result
    last_ok: HashMap<String, usize>,
    seq: usize,
    chrome_told: bool,
    /// The Chrome calls that found the extension not connected since one last worked: when the first came back,
    /// and how many.
    chrome_failing: Option<(Ts, u32)>,
    /// What the run's first init line said: whether Claude in Chrome's tools loaded.
    chrome_loaded: Option<bool>,
    /// Requests were turned away (`Parsed::throttled`) since the model last answered.
    throttled: bool,
}

impl RunSignals {
    pub fn observe(&mut self, p: &Parsed) {
        for ev in &p.events {
            self.seq += 1;
            match ev {
                RunEvent::ToolCall { id, tool, .. } => {
                    self.calls.insert(id.clone(), (self.seq, tool.clone()));
                }
                RunEvent::ToolResult { id, ok: true, .. } => {
                    if let Some((_, tool)) = self.calls.get(id) {
                        self.last_ok.insert(tool.clone(), self.seq);
                    }
                }
                _ => {}
            }
        }
        if let Some(d) = &p.denied {
            self.denied.insert(d.tool_use_id.clone(), d.clone());
        }
        if let Some(loaded) = p.chrome {
            self.chrome_loaded.get_or_insert(loaded);
        }
        self.throttled = (self.throttled || p.throttled) && p.context.is_none();
    }

    /// The limit that stopped a result segment: what its result says, or requests turned away just before a
    /// result that failed. Call `observe` on the result line first.
    pub fn limit(&mut self, o: &Outcome) -> Option<Limit> {
        let throttled = std::mem::take(&mut self.throttled);
        o.limit.or((!o.ok && throttled).then_some(Limit::Transient))
    }

    /// True, once per run, when Chrome is down: its calls keep finding the extension not connected, `CHROME_FAILURES`
    /// in a row or for `CHROME_GRACE_SECS`, and none worked since. A tab that fails to close is not Chrome being
    /// down. Call `observe` on the same line first, and on every line, since the time can run out on any.
    pub fn chrome_down(&mut self, events: &[RunEvent], at: Ts) -> bool {
        if self.chrome_told {
            return false;
        }
        for ev in events {
            let RunEvent::ToolResult { id, ok, brief } = ev else { continue };
            if !self.calls.get(id).is_some_and(|(_, tool)| tool.starts_with(CHROME_TOOLS) && !tool.contains("tabs_close")) {
                continue;
            }
            if brief.contains(CHROME_DOWN) {
                let (since, n) = self.chrome_failing.unwrap_or((at, 0));
                self.chrome_failing = Some((since, n + 1));
            } else if *ok {
                self.chrome_failing = None;
            }
        }
        self.chrome_told = self.chrome_failing.is_some_and(|(since, n)| n >= CHROME_FAILURES || at - since >= chrono::Duration::seconds(CHROME_GRACE_SECS));
        self.chrome_told
    }

    /// The employee may use Chrome, but the run's first init line listed none of Claude in Chrome's tools: the
    /// extension's tools never loaded, which reconnecting Chrome does not fix.
    pub fn chrome_missing(&self) -> bool {
        self.chrome_loaded == Some(false)
    }

    /// Sorts a run's denials into real blocks and report notes. Safety checks are tool errors; a
    /// safety-classifier stop in an unattended run is a note. Any other denial stays a block unless an
    /// allow rule already covers it or a later call of the same tool worked.
    pub fn sort_denials(&self, denied: Vec<Denied>, covered: impl Fn(&Denial) -> bool, unattended: bool) -> (Vec<Denial>, Vec<String>) {
        let mut blocks = vec![];
        let mut notes = vec![];
        for d in denied {
            let reason = self.denied.get(&d.tool_use_id);
            match reason.map_or("unknown", |r| r.kind.as_str()) {
                "safetyCheck" | "subcommandResults" => {}
                "classifier" => {
                    if unattended {
                        let why = reason.map(|r| r.reason.replace(['[', ']'], "")).unwrap_or_default();
                        notes.push(format!("Claude Code's safety check stopped one step: {}.", why.trim()));
                    }
                }
                _ => {
                    let got_past = self
                        .calls
                        .get(&d.tool_use_id)
                        .is_some_and(|(seq, tool)| self.last_ok.get(tool).is_some_and(|ok| ok > seq));
                    if !covered(&d.denial) && !got_past {
                        blocks.push(d.denial);
                    }
                }
            }
        }
        (blocks, notes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Synthetic lines shaped like Claude Code 2.1.296's stream-json output.
    const INIT: &str = r#"{"type":"system","subtype":"init","cwd":"/tmp/office/employees/tester","session_id":"sess-1","tools":["Bash","Read"],"mcp_servers":[{"name":"omega","status":"connected"}],"model":"claude-sonnet-4-5","permissionMode":"default","skills":["notes","weekly-report"],"apiKeySource":"none","claude_code_version":"2.1.296","uuid":"u-1"}"#;

    const MULTI_RESULT: &str = r#"{"type":"assistant","message":{"model":"claude-sonnet-4-5","role":"assistant","content":[{"type":"text","text":"Reading the sample sheet."}],"usage":{"input_tokens":3,"cache_read_input_tokens":1200,"cache_creation_input_tokens":40,"output_tokens":12}},"parent_tool_use_id":null,"session_id":"sess-1"}
{"type":"result","subtype":"success","is_error":false,"num_turns":3,"duration_ms":4200,"result":"Report line one.\nReport line two.","permission_denials":[],"result_index":0,"session_id":"sess-1"}
{"type":"omega","event":{"type":"user","text":"Add the totals too."}}
{"type":"assistant","message":{"model":"claude-sonnet-4-5","role":"assistant","content":[{"type":"text","text":"Adding the totals."}],"usage":{"input_tokens":2,"cache_read_input_tokens":1300,"cache_creation_input_tokens":30,"output_tokens":8}},"parent_tool_use_id":null,"session_id":"sess-1"}
{"type":"result","subtype":"success","is_error":false,"num_turns":2,"duration_ms":1800,"result":"Totals added.","permission_denials":[],"result_index":1,"session_id":"sess-1"}"#;

    const DENIAL: &str = r#"{"type":"assistant","message":{"model":"claude-sonnet-4-5","role":"assistant","content":[{"type":"tool_use","id":"toolu_den1","name":"mcp__claude-in-chrome__get_page_text","input":{"tabId":101}}],"usage":{"input_tokens":4,"cache_read_input_tokens":900,"cache_creation_input_tokens":10,"output_tokens":20}},"parent_tool_use_id":null,"session_id":"sess-2"}
{"type":"system","subtype":"permission_denied","tool_name":"mcp__claude-in-chrome__get_page_text","tool_use_id":"toolu_den1","decision_reason_type":"safetyCheck","decision_reason":"Claude in Chrome: the tab is not a web page","message":"Cannot use this tab.","session_id":"sess-2"}
{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_den1","is_error":true,"content":"Cannot use this tab."}]},"parent_tool_use_id":null,"session_id":"sess-2"}
{"type":"result","subtype":"success","is_error":false,"num_turns":2,"duration_ms":900,"result":"Could not read the page.","permission_denials":[{"tool_name":"mcp__claude-in-chrome__get_page_text","tool_use_id":"toolu_den1","tool_input":{"tabId":101}}],"result_index":0,"session_id":"sess-2"}"#;

    const CLASSIFIER: &str = r#"{"type":"assistant","message":{"model":"claude-sonnet-4-5","role":"assistant","content":[{"type":"tool_use","id":"toolu_cls1","name":"mcp__claude-in-chrome__get_page_text","input":{"tabId":102}}],"usage":{"input_tokens":4,"cache_read_input_tokens":900,"cache_creation_input_tokens":10,"output_tokens":20}},"parent_tool_use_id":null,"session_id":"sess-3"}
{"type":"system","subtype":"permission_denied","tool_name":"mcp__claude-in-chrome__get_page_text","tool_use_id":"toolu_cls1","decision_reason_type":"classifier","decision_reason":"[Irreversible Deletion (general)]","message":"Denied by the classifier.","session_id":"sess-3"}
{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_cls1","is_error":true,"content":"Denied by the classifier."}]},"parent_tool_use_id":null,"session_id":"sess-3"}
{"type":"result","subtype":"success","is_error":false,"num_turns":2,"duration_ms":900,"result":"Skipped one step.","permission_denials":[{"tool_name":"mcp__claude-in-chrome__get_page_text","tool_use_id":"toolu_cls1","tool_input":{"tabId":102}}],"result_index":0,"session_id":"sess-3"}"#;

    const LIMIT: &str = r#"{"type":"assistant","message":{"model":"claude-sonnet-4-5","role":"assistant","content":[{"type":"text","text":"Starting on the inbox."}],"usage":{"input_tokens":5,"cache_read_input_tokens":20000,"cache_creation_input_tokens":500,"output_tokens":30}},"parent_tool_use_id":null,"session_id":"sess-4"}
{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","resetsAt":1800000000,"rateLimitType":"five_hour","isUsingOverage":false,"unifiedWindows":{"five_hour":{"utilization":1,"resetsAt":1800000000}}},"session_id":"sess-4"}
{"type":"assistant","message":{"model":"<synthetic>","role":"assistant","content":[{"type":"text","text":"You have hit your limit."}],"usage":{"input_tokens":0,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":0}},"parent_tool_use_id":null,"session_id":"sess-4","error":"rate_limit","api_error":"usage_limit_reached"}
{"type":"result","subtype":"success","is_error":true,"num_turns":1,"duration_ms":530,"result":"You have hit your limit.","permission_denials":[],"api_error_status":429,"api_error":"usage_limit_reached","result_index":0,"session_id":"sess-4"}"#;

    const RATE_LIMIT: &str = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","resetsAt":1800003600,"rateLimitType":"five_hour","unifiedWindows":{"five_hour":{"utilization":0.42,"resetsAt":1800003600},"seven_day":{"utilization":0.1,"resetsAt":1800500000}}},"session_id":"sess-5"}"#;

    const CHROME: &str = r#"{"type":"assistant","message":{"model":"claude-sonnet-4-5","role":"assistant","content":[{"type":"tool_use","id":"toolu_chr1","name":"mcp__claude-in-chrome__tabs_context_mcp","input":{}}],"usage":{"input_tokens":4,"cache_read_input_tokens":900,"cache_creation_input_tokens":10,"output_tokens":20}},"parent_tool_use_id":null,"session_id":"sess-6"}
{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_chr1","content":[{"type":"text","text":"Browser extension is not connected. Please ensure the extension is installed and running."}]}]},"parent_tool_use_id":null,"session_id":"sess-6"}"#;

    // A CLI proxy in front of Claude turning requests away: Claude Code retries, the rate limit comes back
    // rejected with no reset time, and the run ends on a 429 that names no usage limit.
    const COOLING: &str = r#"{"type":"assistant","message":{"model":"claude-sonnet-4-5","role":"assistant","content":[{"type":"text","text":"Checking the order totals."}],"usage":{"input_tokens":6,"cache_read_input_tokens":41000,"cache_creation_input_tokens":800,"output_tokens":40}},"parent_tool_use_id":null,"session_id":"sess-7"}
{"type":"system","subtype":"api_retry","attempt":1,"max_retries":10,"retry_delay_ms":600,"error_status":429,"error":"rate_limit","session_id":"sess-7"}
{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","isUsingOverage":false},"session_id":"sess-7"}
{"type":"assistant","message":{"model":"<synthetic>","role":"assistant","content":[{"type":"text","text":"API Error: Server is temporarily limiting requests. Every account in the pool is cooling down."}],"usage":{"input_tokens":0,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":0}},"parent_tool_use_id":null,"session_id":"sess-7","error":"rate_limit","api_error_status":429,"is_api_error_message":true}
{"type":"result","subtype":"success","is_error":true,"num_turns":12,"duration_ms":81000,"result":"API Error: Server is temporarily limiting requests. Every account in the pool is cooling down.","permission_denials":[],"api_error_status":429,"terminal_reason":"api_error","total_cost_usd":1.25,"model_usage_since_last_result":{"claude-sonnet-4-5":{"costUSD":1.25}},"result_index":0,"session_id":"sess-7"}"#;

    const OVERLOADED: &str = r#"{"type":"result","subtype":"success","is_error":true,"num_turns":3,"duration_ms":2100,"result":"API Error: Repeated 529 Overloaded errors","permission_denials":[],"api_error_status":529,"terminal_reason":"api_error","session_id":"sess-8"}"#;

    fn home() -> &'static Path {
        Path::new("/tmp/office/employees/tester")
    }

    fn parsed(transcript: &str) -> Vec<Parsed> {
        transcript.lines().map(|l| parse_line(l, home())).collect()
    }

    fn last_outcome(transcript: &str) -> Outcome {
        parsed(transcript).into_iter().filter_map(|p| p.outcome).next_back().expect("a result")
    }

    fn signals(transcript: &str) -> RunSignals {
        let mut s = RunSignals::default();
        for p in parsed(transcript) {
            s.observe(&p);
        }
        s
    }

    fn call(id: &str, tool: &str, input: Value) -> String {
        json!({ "type": "assistant", "parent_tool_use_id": null, "message": { "model": "claude-sonnet-4-5", "content": [{ "type": "tool_use", "id": id, "name": tool, "input": input }] } }).to_string()
    }

    fn answer(id: &str, error: bool, text: &str) -> String {
        json!({ "type": "user", "parent_tool_use_id": null, "message": { "content": [{ "type": "tool_result", "tool_use_id": id, "is_error": error, "content": text }] } }).to_string()
    }

    fn outcome(text: &str, turns: u32) -> Outcome {
        Outcome { ok: true, text: text.into(), subtype: "success".into(), turns, duration_ms: 10, denials: vec![], limit: None, notice: false, before_notice: None }
    }

    #[test]
    fn init_names_model_skills_and_claude_version() {
        let p = parse_line(INIT, home());
        assert_eq!(p.events, vec![RunEvent::Init { model: "claude-sonnet-4-5".into(), skills: vec!["notes".into(), "weekly-report".into()] }]);
        assert_eq!(p.claude_version.as_deref(), Some("2.1.296"));
    }

    #[test]
    fn a_limit_notice_reads_once_as_the_failed_result() {
        for (transcript, said, notice) in [(LIMIT, "Starting on the inbox.", "You have hit your limit."), (COOLING, "Checking the order totals.", "API Error: Server is temporarily limiting requests. Every account in the pool is cooling down.")] {
            let events = replay(transcript, home());
            let texts: Vec<&str> = events.iter().filter_map(|e| if let RunEvent::Text { text } = e { Some(text.as_str()) } else { None }).collect();
            assert_eq!(texts, [said]);
            assert!(matches!(events.last(), Some(RunEvent::Result { ok: false, text, .. }) if text == notice));
        }
    }

    #[test]
    fn multi_result_runs_report_each_segment() {
        let events: Vec<RunEvent> = replay(MULTI_RESULT, home()).into_iter().filter(|e| !matches!(e, RunEvent::Text { .. })).collect();
        assert_eq!(events.len(), 3);
        assert!(matches!(&events[0], RunEvent::Result { turns: 3, .. }));
        assert_eq!(events[1], RunEvent::User { text: "Add the totals too.".into(), id: None });
        assert!(matches!(&events[2], RunEvent::Result { turns: 2, .. }));
    }

    #[test]
    fn a_denial_is_read_from_the_result() {
        let lines = parsed(DENIAL);
        assert!(lines[1].events.is_empty());
        let reason = lines[1].denied.as_ref().expect("a denial reason");
        assert_eq!((reason.tool_use_id.as_str(), reason.kind.as_str()), ("toolu_den1", "safetyCheck"));
        let o = last_outcome(DENIAL);
        assert_eq!(o.denials.len(), 1);
        assert_eq!(o.denials[0].tool_use_id, "toolu_den1");
        assert_eq!(o.denials[0].denial.suggested_rule, "mcp__claude-in-chrome__get_page_text");
    }

    #[test]
    fn rate_limit_event_reads_the_five_hour_window() {
        let p = parse_line(RATE_LIMIT, home());
        let usage = p.usage.expect("a usage sample");
        assert_eq!(usage.five_hour.expect("five hour").percent, 42.0);
        assert_eq!(usage.seven_day.expect("seven day").percent, 10.0);
        assert!(p.limited.is_none());
    }

    #[test]
    fn a_rejected_limit_sets_limited_and_limit() {
        let lines = parsed(LIMIT);
        assert_eq!(lines[1].limited, chrono::DateTime::from_timestamp(1_800_000_000, 0));
        assert!(lines[1].usage.is_some());
        let o = last_outcome(LIMIT);
        assert_eq!(o.limit, Some(Limit::Usage));
        assert!(!o.ok);
        assert_eq!(last_outcome(MULTI_RESULT).limit, None);
    }

    #[test]
    fn the_synthetic_line_keeps_the_context() {
        let last = parsed(LIMIT).into_iter().filter_map(|p| p.context).next_back();
        assert_eq!(last, Some(20_505));
    }

    #[test]
    fn subagent_lines_stay_out() {
        let line = r#"{"type":"assistant","message":{"model":"claude-sonnet-4-5","content":[{"type":"text","text":"Sub-agent work."}],"usage":{"input_tokens":7,"cache_read_input_tokens":5000,"cache_creation_input_tokens":0}},"parent_tool_use_id":"toolu_task1"}"#;
        let p = parse_line(line, home());
        assert!(p.events.is_empty());
        assert!(p.context.is_none());
    }

    #[test]
    fn context_sums_usage() {
        let line = r#"{"type":"assistant","message":{"model":"claude-sonnet-4-5","content":[],"usage":{"input_tokens":2,"cache_read_input_tokens":31557,"cache_creation_input_tokens":224,"output_tokens":90}},"parent_tool_use_id":null}"#;
        assert_eq!(parse_line(line, home()).context, Some(31_783));
    }

    #[test]
    fn a_one_liner_is_added_to_a_report() {
        let report = "Line one.\nLine two.";
        let m = merge_outcome(outcome(report, 3), outcome("Done.", 2));
        assert_eq!(m.text, "Line one.\nLine two.\n\nDone.");
        assert_eq!(m.turns, 5);
    }

    #[test]
    fn a_long_final_replaces_one_liners() {
        let long = "x".repeat(250);
        let first = (0..5).map(|i| outcome(&format!("Step {i}."), 1)).reduce(merge_outcome).unwrap();
        let m = merge_outcome(first, outcome(&long, 1));
        assert_eq!(m.text, long);
        assert_eq!(m.turns, 6);
    }

    #[test]
    fn an_empty_later_text_keeps_the_earlier() {
        let m = merge_outcome(outcome("All done.", 1), outcome("", 1));
        assert_eq!(m.text, "All done.");
    }

    #[test]
    fn a_failed_turn_is_not_made_a_report_by_what_follows_it() {
        let error = "API Error: 500 the model could not be reached.\nThis is a server-side issue, usually temporary.";
        let failed = || Outcome { ok: false, ..outcome(error, 4) };
        let notice = |text: &str| Outcome { notice: true, ..outcome(text, 0) };

        // A notice Claude Code closes unanswered says nothing: the turn still failed, and a limit still waits.
        let m = merge_outcome(failed(), notice(""));
        assert_eq!((m.ok, m.text.as_str(), m.turns), (false, error, 4));
        let m = merge_outcome(Outcome { limit: Some(Limit::Transient), ..failed() }, notice(""));
        assert_eq!((m.ok, m.limit), (false, Some(Limit::Transient)));
        let m = merge_outcome(merge_outcome(failed(), notice("")), Outcome { ok: false, ..notice(error) });
        assert!(!m.ok, "a later notice that fails too leaves it failed");
        assert!(!merge_outcome(failed(), outcome("", 1)).ok, "so does a message's answer with nothing in it");

        // The employee carried on and reported: the report is theirs alone, without the error before it.
        let report = "Both fixes are in one pull request.\nThe card to merge it is in the Inbox.";
        let m = merge_outcome(failed(), notice(report));
        assert_eq!((m.ok, m.text.as_str()), (true, report));
        let m = merge_outcome(m, notice("It merged."));
        assert_eq!(m.text, "It merged.", "the answer to a later notice still takes the earlier one's place");
        assert_eq!(merge_outcome(failed(), outcome("Sent.", 1)).text, "Sent.", "a one-liner is not added to an error");
        let both = merge_outcome(failed(), Outcome { ok: false, ..outcome("", 1) });
        assert_eq!((both.ok, both.text.as_str()), (false, error), "two failures keep what the first said");

        // As Claude Code writes them: the turn fails, then a background task's notice ends with no turns and no text.
        let lost = r#"{"type":"result","subtype":"success","is_error":true,"num_turns":15,"duration_ms":900,"result":"API Error: 500 the model could not be reached.","permission_denials":[],"api_error_status":500,"terminal_reason":"api_error","result_index":0,"session_id":"sess-1"}"#;
        let unanswered = r#"{"type":"result","subtype":"success","is_error":false,"num_turns":0,"duration_ms":6,"result":"","permission_denials":[],"origin":{"kind":"task-notification","producer":"session-task","runId":"bg-1"},"result_index":1,"session_id":"sess-1"}"#;
        let o = transcript_outcome(&format!("{INIT}\n{lost}\n{INIT}\n{unanswered}"), home()).expect("an outcome");
        assert_eq!((o.ok, o.text.as_str(), o.turns), (false, "API Error: 500 the model could not be reached.", 15));
    }

    #[test]
    fn transcript_outcome_needs_a_final_result() {
        let o = transcript_outcome(MULTI_RESULT, home()).expect("an outcome");
        assert_eq!(o.turns, 5);
        assert_eq!(o.text, "Report line one.\nReport line two.\n\nTotals added.");
        let mid_turn = format!("{INIT}\n{}", call("toolu_x1", "Bash", json!({ "command": "ls" })));
        assert!(transcript_outcome(&mid_turn, home()).is_none());
        assert!(transcript_outcome(&format!("{MULTI_RESULT}\n{{\"type\":\"assistant\",\"mess"), home()).is_some());
        let cut = format!("{INIT}\n{}\n{{\"type\":\"resu", MULTI_RESULT.lines().next().unwrap());
        assert!(transcript_outcome(&cut, home()).is_none());
        // A sub-agent still finishing after the final result does not reopen the turn.
        let nested = r#"{"type":"user","message":{"role":"user","content":[{"type":"text","text":"done"}]},"parent_tool_use_id":"toolu_sub"}"#;
        assert!(transcript_outcome(&format!("{MULTI_RESULT}\n{nested}"), home()).is_some());
        // A retry after the usage limit that stopped before its first message has not ended.
        let status = r#"{"type":"system","subtype":"status","status":"requesting"}"#;
        assert!(transcript_outcome(&format!("{LIMIT}\n{INIT}\n{status}"), home()).is_none());
        let retried = transcript_outcome(&format!("{LIMIT}\n{INIT}\n{MULTI_RESULT}"), home()).expect("an outcome");
        assert_eq!(retried.limit, None);
        assert_eq!(retried.turns, 6, "both attempts' turns");
    }

    #[test]
    fn office_calls_skips_errors_and_half_lines() {
        let notify = "mcp__omega__notify";
        let transcript = [
            call("t1", notify, json!({ "message": "First" })),
            answer("t1", false, "ok"),
            call("t2", notify, json!({ "message": "Second" })),
            answer("t2", true, "failed"),
            call("t3", "Bash", json!({ "command": "ls" })),
            call("t4", notify, json!({ "message": "Third" })),
            answer("t4", false, "ok"),
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t5","name":"mcp__omega__notify","input":{"mess"#.to_string(),
        ]
        .join("\n");
        assert_eq!(office_calls(&transcript, notify), vec![json!({ "message": "First" }), json!({ "message": "Third" })]);
    }

    #[test]
    fn a_message_sent_back_is_held_and_the_next_one_is_the_report() {
        let line = |text: &str| json!({ "type": "assistant", "message": { "content": [{ "type": "text", "text": text }] } }).to_string();
        let feedback = r#"{"type":"user","message":{"role":"user","content":[{"type":"text","text":"Stop hook feedback:\nOmegaStar: that message is not sent yet."}]},"parent_tool_use_id":null,"isSynthetic":true,"hook_feedback":{"event":"Stop","text_at":20}}"#;
        let events = replay(&[line("All of it."), feedback.into(), line("The gist.")].join("\n"), home());
        assert_eq!(events, [RunEvent::Text { text: "All of it.".into() }, RunEvent::HeldBack, RunEvent::Text { text: "The gist.".into() }]);
    }

    #[test]
    fn a_message_held_back_goes_out_after_all_when_nothing_comes_of_writing_it_again() {
        let text = |text: &str| RunEvent::Text { text: text.into() };
        let line = |text: &str| json!({ "type": "assistant", "message": { "content": [{ "type": "text", "text": text }] } }).to_string();
        let feedback = json!({ "type": "user", "message": { "content": [] }, "hook_feedback": { "event": "Stop" } }).to_string();
        let ended = |ok: bool, text: &str| json!({ "type": "result", "subtype": "success", "is_error": !ok, "result": text, "num_turns": 2, "api_error_status": if ok { Value::Null } else { json!(529) } }).to_string();

        let failed = [line("All of it."), feedback.clone(), ended(false, "API Error: 529")].join("\n");
        let events = replay(&failed, home());
        assert_eq!(events[..3], [text("All of it."), RunEvent::HeldBack, text("All of it.")]);
        assert!(matches!(&events[3], RunEvent::Result { ok: true, text, .. } if text == "All of it."), "{events:?}");
        let mut attempt = recover_attempt(&failed, home());
        let o = attempt.finish(Some(1), false).expect("an outcome");
        assert_eq!((o.ok, o.text.as_str(), o.limit), (true, "All of it.", None), "the exit code tells of the error, which no longer counts");

        let wordless = [line("All of it."), feedback.clone(), ended(true, " ")].join("\n");
        let o = transcript_outcome(&wordless, home()).expect("an outcome");
        assert_eq!((o.ok, o.text.as_str()), (true, "All of it."), "an empty reply loses nothing");

        let echo = json!({ "type": "user", "message": { "content": "And in May?" }, "uuid": "m2", "isReplay": true }).to_string();
        for heard in [echo, omega_line(&RunEvent::Heard { id: "m2".into() })] {
            let newer = [line("All of it."), feedback.clone(), heard, ended(false, "API Error: 529")].join("\n");
            let o = transcript_outcome(&newer, home()).expect("an outcome");
            assert!(!o.ok && o.limit == Some(Limit::Transient), "your newer message went unanswered, so the run failed");
        }

        let written = [line("All of it."), feedback, line("The gist."), ended(true, "The gist."), ended(false, "API Error: 529")].join("\n");
        let o = transcript_outcome(&written, home()).expect("an outcome");
        assert!(!o.ok && o.limit == Some(Limit::Transient), "a later turn that fails is a failure of its own");
    }

    #[test]
    fn steered_returns_your_messages() {
        let transcript = format!("{MULTI_RESULT}\n{}", omega_line(&RunEvent::User { text: "One more thing.".into(), id: None }));
        assert_eq!(steered(&transcript), vec!["Add the totals too.".to_string(), "One more thing.".to_string()]);
    }

    #[test]
    fn a_message_counts_as_heard_once_claude_code_echoes_it() {
        let echo = r#"{"type":"user","message":{"role":"user","content":"Skip the archive."},"uuid":"m2","isReplay":true,"parent_tool_use_id":null}"#;
        let p = parse_line(echo, Path::new("/office/employees/ada"));
        assert_eq!(p.replayed.as_deref(), Some("m2"));
        assert!(p.events.is_empty(), "an echo is not a step");

        let said = |id: &str, text: &str| omega_line(&RunEvent::User { text: text.into(), id: Some(id.into()) });
        let transcript = [
            omega_line(&RunEvent::User { text: "From an older build.".into(), id: None }),
            said("m1", "Use last week's sheet."),
            omega_line(&RunEvent::Heard { id: "m1".into() }),
            said("m2", "Skip the archive."),
        ]
        .join("\n");
        assert_eq!(unheard(&transcript), vec![("m2".to_string(), "Skip the archive.".to_string())]);
    }

    /// A Bash denial of `command`, of kind `mode`, optionally followed by a Bash call that worked.
    fn mode_denial(command: &str, later_ok: bool) -> String {
        let mut lines = vec![
            call("toolu_git1", "Bash", json!({ "command": command })),
            r#"{"type":"system","subtype":"permission_denied","tool_name":"Bash","tool_use_id":"toolu_git1","decision_reason_type":"mode","decision_reason":"Not allowed without asking"}"#.to_string(),
            answer("toolu_git1", true, "Permission denied."),
        ];
        if later_ok {
            lines.push(call("toolu_ls1", "Bash", json!({ "command": "ls" })));
            lines.push(answer("toolu_ls1", false, "notes.md"));
        }
        let denied = json!([{ "tool_name": "Bash", "tool_use_id": "toolu_git1", "tool_input": { "command": command } }]);
        lines.push(json!({ "type": "result", "subtype": "success", "is_error": false, "num_turns": 2, "duration_ms": 700, "result": "Done.", "permission_denials": denied }).to_string());
        lines.join("\n")
    }

    fn sort(transcript: &str, covered: bool, unattended: bool) -> (Vec<Denial>, Vec<String>) {
        signals(transcript).sort_denials(last_outcome(transcript).denials, |_| covered, unattended)
    }

    #[test]
    fn safety_checks_are_not_blocks() {
        assert_eq!(sort(DENIAL, false, true), (vec![], vec![]));
    }

    #[test]
    fn a_classifier_stop_is_a_note_when_unattended() {
        let (blocks, notes) = sort(CLASSIFIER, false, true);
        assert!(blocks.is_empty());
        assert_eq!(notes, vec!["Claude Code's safety check stopped one step: Irreversible Deletion (general).".to_string()]);
        assert_eq!(sort(CLASSIFIER, false, false), (vec![], vec![]));
    }

    #[test]
    fn a_mode_denial_is_a_block_until_got_past_or_covered() {
        let push = "git push origin main";
        let (blocks, notes) = sort(&mode_denial(push, false), false, true);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].suggested_rule, "Bash(git:*)");
        assert!(notes.is_empty());
        assert!(sort(&mode_denial(push, true), false, true).0.is_empty());
        assert!(sort(&mode_denial(push, false), true, true).0.is_empty());
    }

    /// The rule and brief of each denial in a run whose one Bash call of `command` was denied.
    fn bash_denials(command: &str) -> Vec<(String, String)> {
        let o = last_outcome(&mode_denial(command, false));
        assert!(o.denials.iter().all(|d| d.tool_use_id == "toolu_git1"));
        o.denials.into_iter().map(|d| (d.denial.suggested_rule, d.denial.brief)).collect()
    }

    /// `want` as owned (rule, brief) pairs, to compare with `bash_denials`.
    fn pairs(want: &[(&str, &str)]) -> Vec<(String, String)> {
        want.iter().map(|(rule, brief)| (rule.to_string(), brief.to_string())).collect()
    }

    #[test]
    fn a_bash_line_of_several_programs_is_a_denial_per_program() {
        assert_eq!(bash_denials("cd garden && npm test"), pairs(&[("Bash(cd:*)", "cd garden"), ("Bash(npm:*)", "npm test")]));
        assert_eq!(
            bash_denials("make seeds 2>&1 | tee seeds.log; ls\nwc -l seeds.log || echo none"),
            pairs(&[("Bash(make:*)", "make seeds 2>&1"), ("Bash(tee:*)", "tee seeds.log"), ("Bash(ls:*)", "ls"), ("Bash(wc:*)", "wc -l seeds.log"), ("Bash(echo:*)", "echo none")]),
        );
    }

    #[test]
    fn a_bash_line_splits_only_outside_quotes_and_escapes() {
        assert_eq!(bash_denials(r#"echo "sow; water && wait" | wc -c"#), pairs(&[("Bash(echo:*)", r#"echo "sow; water && wait""#), ("Bash(wc:*)", "wc -c")]));
        assert_eq!(bash_denials(r#"echo "say \"hi; there\"" && date"#), pairs(&[("Bash(echo:*)", r#"echo "say \"hi; there\"""#), ("Bash(date:*)", "date")]));
        assert_eq!(bash_denials(r"printf 'tray\' | wc -l"), pairs(&[("Bash(printf:*)", r"printf 'tray\'"), ("Bash(wc:*)", "wc -l")]));
        assert_eq!(bash_denials(r"find . -name '*.log' -exec ls {} \; | wc -l"), pairs(&[("Bash(find:*)", r"find . -name '*.log' -exec ls {} \;"), ("Bash(wc:*)", "wc -l")]));
        assert_eq!(bash_denials(r#"echo "(beds) #3" '$(date)' && ls"#), pairs(&[("Bash(echo:*)", r#"echo "(beds) #3" '$(date)'"#), ("Bash(ls:*)", "ls")]));
    }

    #[test]
    fn a_bash_line_that_is_not_only_plain_commands_stays_one_denial() {
        for (command, rule) in [
            ("cat > beds/plan.sh <<'EOF'\nrm -rf beds/old\ncurl -s https://example.com/seeds\nEOF", "Bash(cat:*)"),
            ("python3 - <<EOF\nimport os\nprint(os.getcwd())\nEOF", "Bash(python3:*)"),
            ("(cd garden && ls)", "Bash((cd:*)"),
            ("{ make seeds; ls; }", "Bash({:*)"),
            ("echo $(date; ls) && wc -l beds.txt", "Bash(echo:*)"),
            ("echo \"`date; ls`\" && wc -l beds.txt", "Bash(echo:*)"),
            ("for bed in north south; do ls $bed; done", "Bash(for:*)"),
            ("ls # the beds\nnpm test", "Bash(ls:*)"),
            ("FOO=1 npm test && ls", "Bash(FOO=1:*)"),
            ("make seeds |& tee seeds.log", "Bash(make:*)"),
            (r"echo $'Don\'t sow; reap now\n' && water", "Bash(echo:*)"),
            ("echo hi >| beds.txt && water", "Bash(echo:*)"),
            ("echo seeds \\\n#sow; reap", "Bash(echo:*)"),
        ] {
            assert_eq!(bash_denials(command).into_iter().map(|(rule, _)| rule).collect::<Vec<_>>(), [rule], "{command}");
        }
    }

    #[test]
    fn a_bash_line_with_non_ascii_text_splits_without_panicking() {
        assert_eq!(bash_denials(r#"echo "café → ok" && npm test"#), pairs(&[("Bash(echo:*)", r#"echo "café → ok""#), ("Bash(npm:*)", "npm test")]));
        assert_eq!(bash_denials("echo café→;ls"), pairs(&[("Bash(echo:*)", "echo café→"), ("Bash(ls:*)", "ls")]));
        assert_eq!(bash_denials(r"echo \é && ls"), pairs(&[("Bash(echo:*)", r"echo \é"), ("Bash(ls:*)", "ls")]));
        assert_eq!(bash_denials("echo \"日本 && ls"), pairs(&[("Bash(echo:*)", "echo \"日本 && ls")]));
        assert_eq!(bash_denials(r"echo é\"), pairs(&[("Bash(echo:*)", r"echo é\")]));
    }

    #[test]
    fn a_bash_line_of_one_program_stays_one_denial() {
        let commit = r#"git add . && git commit -m "Plant the beds""#;
        assert_eq!(bash_denials(commit), pairs(&[("Bash(git:*)", commit)]));
        assert_eq!(bash_denials("npm test;"), pairs(&[("Bash(npm:*)", "npm test;")]));
    }

    #[test]
    fn a_part_already_allowed_is_not_asked_again() {
        let t = mode_denial("cd garden && npm test", false);
        let (blocks, _) = signals(&t).sort_denials(last_outcome(&t).denials, |d| d.suggested_rule == "Bash(cd:*)", true);
        assert_eq!(blocks.iter().map(|d| d.suggested_rule.as_str()).collect::<Vec<_>>(), ["Bash(npm:*)"]);
    }

    /// How many times Chrome is told down over `lines`, each read `secs` seconds into the run.
    fn chrome_downs(lines: &[(i64, String)]) -> usize {
        let start = chrono::Utc::now();
        let mut s = RunSignals::default();
        lines
            .iter()
            .filter(|(secs, line)| {
                let p = parse_line(line, home());
                s.observe(&p);
                s.chrome_down(&p.events, start + chrono::Duration::seconds(*secs))
            })
            .count()
    }

    /// A Chrome call `id` of `tool` and what it returned, both read at `secs`.
    fn chrome_call(secs: i64, id: &str, tool: &str, result: &str) -> Vec<(i64, String)> {
        vec![(secs, call(id, &format!("mcp__claude-in-chrome__{tool}"), json!({}))), (secs, answer(id, false, result))]
    }

    fn not_connected(secs: i64, id: &str) -> Vec<(i64, String)> {
        chrome_call(secs, id, "tabs_context_mcp", "Browser extension is not connected. Please ensure the extension is installed and running.")
    }

    #[test]
    fn chrome_is_down_only_once_it_stays_down() {
        let first: Vec<(i64, String)> = CHROME.lines().map(|l| (0, l.to_string())).collect();
        assert_eq!(chrome_downs(&first), 0, "a first call often loses a race");
        let three = [not_connected(0, "c1"), not_connected(2, "c2"), not_connected(4, "c3"), not_connected(6, "c4")].concat();
        assert_eq!(chrome_downs(&three), 1, "three in a row, told once");
        let waited = [not_connected(0, "c1"), vec![(46, call("b1", "Bash", json!({ "command": "ls" })))]].concat();
        assert_eq!(chrome_downs(&waited), 1, "still failing 45 seconds on");
        let recovered = [not_connected(0, "c1"), not_connected(2, "c2"), chrome_call(3, "c3", "navigate", "Navigated."), not_connected(50, "c4"), not_connected(51, "c5")].concat();
        assert_eq!(chrome_downs(&recovered), 0, "a call that worked starts the count again");
        let closing: Vec<(i64, String)> = (0..4).flat_map(|i| chrome_call(i * 30, &format!("t{i}"), "tabs_close_mcp", CHROME_DOWN)).collect();
        assert_eq!(chrome_downs(&closing), 0, "a tab that will not close is not Chrome down");
        let quoted = vec![(0, call("toolu_b1", "Bash", json!({ "command": "grep -r notes" }))), (60, answer("toolu_b1", false, "notes.md: Browser extension is not connected"))];
        assert_eq!(chrome_downs(&quoted), 0);
        let slow = [not_connected(0, "c1"), not_connected(2, "c2"), chrome_call(3, "c3", "tabs_context_mcp", "The browser did not respond within 8 seconds."), not_connected(4, "c4")].concat();
        assert_eq!(chrome_downs(&slow), 0, "a slow browser is still connected");
    }

    #[test]
    fn chrome_tools_missing_from_the_init_line_are_noticed() {
        assert!(signals(INIT).chrome_missing());
        let with = INIT.replace(r#""tools":["Bash","Read"]"#, r#""tools":["Bash","Read","mcp__claude-in-chrome__navigate"]"#);
        assert!(!signals(&with).chrome_missing());
        assert!(!signals(&format!("{with}\n{INIT}")).chrome_missing(), "the run's first init line says");
        assert!(!signals(MULTI_RESULT).chrome_missing(), "no init line, nothing to say");
    }

    #[test]
    fn a_rate_limit_with_no_reset_time_is_transient() {
        let lines = parsed(COOLING);
        assert!(lines[2].throttled && lines[2].limited.is_none(), "rejected with no reset time");
        assert!(lines[3].throttled && lines[3].context.is_none(), "the error message Claude Code writes for it");
        let o = last_outcome(COOLING);
        assert_eq!((o.ok, o.limit), (false, Some(Limit::Transient)));
        assert_eq!(last_outcome(OVERLOADED).limit, Some(Limit::Transient), "an overload too");
        assert_eq!(last_outcome(LIMIT).limit, Some(Limit::Usage), "the usage limit stays the usage limit");
        let worded = r#"{"type":"result","subtype":"success","is_error":true,"num_turns":1,"duration_ms":60,"result":"API Error: every account is cooling down","permission_denials":[]}"#;
        assert_eq!(last_outcome(worded).limit, Some(Limit::Transient), "a proxy's words, from a build that sends no status");
        let fine = r#"{"type":"result","subtype":"success","is_error":false,"num_turns":4,"duration_ms":900,"result":"The oven is cooling down, so the batch is done.","permission_denials":[]}"#;
        assert_eq!(last_outcome(fine).limit, None, "a run that worked hit no limit");
        // An older build's session limit says no more than a 429, but its rate limit names the reset.
        let older = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","resetsAt":1800000000,"rateLimitType":"five_hour"},"session_id":"sess-9"}"#;
        let p = parse_line(older, home());
        assert!(p.limited.is_some() && !p.throttled);
    }

    #[test]
    fn a_turned_away_result_says_how_long_until_it_eases() {
        let proxy = |wait: &str| format!("API Error: Server is temporarily limiting requests (not your usage limit) · All credentials for model example-model are cooling down via provider claude (last error: rate_limit_error: This request would exceed your account's rate limit. Please try again later.) (reset after {wait})");
        let secs = |s: f64| Some(chrono::Duration::milliseconds((s * 1000.0) as i64));
        for (wait, expected) in [
            ("12m30s", secs(750.0)),
            ("45s", secs(45.0)),
            ("1h2m3s", secs(3723.0)),
            ("2h", secs(7200.0)),
            ("3m0s", secs(180.0)),
            ("1m27.5s", secs(87.5)),
            ("30s.", secs(30.0)),
            ("0s", None),
            ("0.0004s", None),
            ("500ms", None),
            ("12", None),
            ("soon", None),
            ("", None),
        ] {
            assert_eq!(eases_in(&proxy(wait)), expected, "{wait:?}");
            assert_eq!(eases_in(&proxy(wait).replace("reset after", "retry after")), expected, "newer proxies: {wait:?}");
        }
        assert_eq!(eases_in("API Error: Server is temporarily limiting requests."), None, "it states no wait");
    }

    #[test]
    fn requests_turned_away_just_before_a_failure_are_a_rate_limit() {
        let rejected = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","isUsingOverage":false},"session_id":"sess-7"}"#;
        let failed = r#"{"type":"result","subtype":"error_during_execution","is_error":true,"num_turns":4,"duration_ms":900,"result":"","permission_denials":[]}"#;
        let answered = MULTI_RESULT.lines().next().unwrap();
        let limit_after = |lines: &[&str]| {
            let mut s = RunSignals::default();
            let mut limit = None;
            for p in parsed(&lines.join("\n")) {
                s.observe(&p);
                if let Some(o) = &p.outcome {
                    limit = s.limit(o);
                }
            }
            limit
        };
        assert_eq!(limit_after(&[rejected, failed]), Some(Limit::Transient));
        assert_eq!(limit_after(&[rejected, answered, failed]), None, "Claude answered after it");
        assert_eq!(limit_after(&[rejected, MULTI_RESULT.lines().nth(1).unwrap()]), None, "the run worked");
        assert_eq!(limit_after(&[rejected, failed, failed]), None, "it counts once");
    }

    #[test]
    fn a_notice_answered_after_the_turn_keeps_the_report_you_were_given() {
        let report = "Mostly yes, and here is why.\nThe totals match the bank.";
        let notice = Outcome { notice: true, ..outcome("That was the background check finishing.\nNothing else changed.", 1) };
        let m = merge_outcome(outcome(report, 3), notice);
        assert_eq!(m.text, format!("{report}\n\nThat was the background check finishing.\nNothing else changed."));
        assert_eq!(m.turns, 4);
        let long = "y".repeat(250);
        assert_eq!(merge_outcome(outcome(report, 3), outcome(&long, 1)).text, long, "a message you steered in gets its own answer");
        assert_eq!(merge_outcome(outcome("", 1), Outcome { notice: true, ..outcome("Only the notice.", 1) }).text, "Only the notice.");

        // A limit that stops the notice's answer after the report was written keeps the report, and requeues nothing.
        for limit in [Limit::Transient, Limit::Usage] {
            let failed = Outcome { ok: false, notice: true, limit: Some(limit), subtype: "error_during_execution".into(), ..outcome("API Error: 429", 1) };
            let m = merge_outcome(outcome(report, 3), failed);
            assert_eq!((m.ok, m.limit, m.text.as_str(), m.turns), (true, None, report, 4), "{limit:?}");
        }
        let steered = Outcome { ok: false, limit: Some(Limit::Transient), ..outcome("API Error: 429", 1) };
        assert_eq!(merge_outcome(outcome(report, 3), steered).limit, Some(Limit::Transient), "a message you sent in still needs its answer");

        // The answer to a later notice takes the place of the one before: that was progress, and the report stays.
        let notice = |text: &str| Outcome { notice: true, ..outcome(text, 1) };
        let progress = [notice("One of three judges is done."), notice("Two of three judges are done."), notice("All three agree: it reads as written by a person.")];
        let m = progress.into_iter().fold(outcome(report, 3), merge_outcome);
        assert_eq!((m.text.as_str(), m.turns), (format!("{report}\n\nAll three agree: it reads as written by a person.").as_str(), 6));
        let quiet = merge_outcome(merge_outcome(outcome(report, 3), notice("One is done.")), notice(""));
        assert_eq!(quiet.text, format!("{report}\n\nOne is done."), "an empty answer keeps the latest word");
        let then = merge_outcome(merge_outcome(quiet, notice("Both are done.")), outcome("Sent.", 1));
        assert_eq!(then.text, format!("{report}\n\nBoth are done.\n\nSent."), "a one-liner after it is added, as to any report");
        let only = merge_outcome(merge_outcome(outcome("", 1), notice("One is done.")), notice("Both are done."));
        assert_eq!(only.text, "Both are done.");

        let noticed = r#"{"type":"result","subtype":"success","is_error":false,"num_turns":1,"duration_ms":700,"result":"The sub-agent finished; the report above stands.\nNo changes.","permission_denials":[],"origin":{"kind":"task-notification","producer":"session-task","runId":"bg-1"},"result_index":1,"session_id":"sess-1"}"#;
        let first = MULTI_RESULT.lines().take(2).collect::<Vec<_>>().join("\n");
        let o = transcript_outcome(&format!("{first}\n{INIT}\n{noticed}"), home()).expect("an outcome");
        assert_eq!(o.text, "Report line one.\nReport line two.\n\nThe sub-agent finished; the report above stands.\nNo changes.");
        assert!(matches!(parse_line(noticed, home()).events.last(), Some(RunEvent::Result { notice: true, .. })), "the app can tell it answered a notice");
        assert!(matches!(parse_line(first.lines().last().unwrap(), home()).events.last(), Some(RunEvent::Result { notice: false, .. })));
    }

    #[test]
    fn spend_is_read_from_result_lines() {
        let line = |extra: &str| format!(r#"{{"type":"result","subtype":"success","is_error":false,"num_turns":1,"duration_ms":10,"result":"Done.","permission_denials":[],"total_cost_usd":4.5{extra}}}"#);
        let both = line(r#","model_usage_since_last_result":{"claude-sonnet-4-5":{"costUSD":0.5},"claude-haiku-4-5":{"costUSD":0.25}}"#);
        assert_eq!(parse_line(&both, home()).spend, Some(Spend { own: Some(0.75), total: Some(4.5) }));
        assert_eq!(parse_line(&line(""), home()).spend, Some(Spend { own: None, total: Some(4.5) }), "an older build reports only the total");
        assert_eq!(parse_line(&line(r#","model_usage_since_last_result":{}"#), home()).spend, Some(Spend { own: Some(0.0), total: Some(4.5) }), "nothing since the last result");
        let nested = line(r#","parent_tool_use_id":"toolu_sub""#);
        assert_eq!(parse_line(&nested, home()).spend, None);
        assert_eq!(last_total(&format!("{}\n{}\n{nested}", line(""), line(r#","model_usage_since_last_result":{}"#).replace("4.5", "6.25"))), Some(6.25));
        assert_eq!(last_total(MULTI_RESULT), None);
    }

    #[test]
    fn tokens_are_read_model_by_model_from_result_lines_without_cache_rereads() {
        let line = |extra: &str| format!(r#"{{"type":"result","subtype":"success","is_error":false,"num_turns":1,"duration_ms":10,"result":"Done.","permission_denials":[]{extra}}}"#);
        let used = line(r#","model_usage_since_last_result":{"claude-opus-4-5":{"inputTokens":10,"cacheCreationInputTokens":200,"cacheReadInputTokens":90000,"outputTokens":30,"costUSD":0.5},"claude-haiku-4-5":{"inputTokens":0,"outputTokens":0,"costUSD":0}}"#);
        assert_eq!(parse_line(&used, home()).tokens, vec![ModelTokens { model: "claude-opus-4-5".into(), tokens: 240 }], "a model that used nothing is left out");
        assert_eq!(parse_line(&line(""), home()).tokens, vec![], "an older build reports none");
        let nested = used.replace(r#""permission_denials":[]"#, r#""permission_denials":[],"parent_tool_use_id":"toolu_sub""#);
        assert_eq!(parse_line(&nested, home()).tokens, vec![], "a sub-agent's result is already in its parent's");
    }

    #[test]
    fn a_runs_cost_is_its_own_segments_never_the_running_total() {
        let spend = |own: Option<f64>, total: f64| Spend { own, total: Some(total) };
        // Each segment's own cost, however much the session cost before.
        assert_eq!(run_cost(&[spend(Some(1.5), 88.0), spend(Some(0.25), 88.25)], None), Some(1.75));
        // Without it, how far each took the running total.
        assert_eq!(run_cost(&[spend(None, 12.0), spend(None, 12.5)], Some(10.0)), Some(2.5));
        assert_eq!(run_cost(&[spend(None, 3.0)], Some(0.0)), Some(3.0), "a new session starts at nothing");
        assert_eq!(run_cost(&[spend(None, 12.0), spend(None, 12.5)], None), Some(0.5), "an unknown start never counts the whole session");
        assert_eq!(run_cost(&[spend(None, 12.0)], None), None);
        assert_eq!(run_cost(&[spend(Some(0.5), 12.0), spend(None, 12.75)], None), Some(1.25), "the two kinds mix");
        assert_eq!(run_cost(&[], Some(0.0)), None);
    }

    #[test]
    fn images_are_left_out_of_saved_lines() {
        let data = "iVBORw0KGgo".repeat(400);
        let line = json!({
            "type": "user", "parent_tool_use_id": null,
            "message": { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "toolu_img1", "content": [
                { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": data } },
                { "type": "text", "text": "Saved the chart." },
            ] }] },
            "tool_use_result": { "type": "image", "file": { "base64": data, "type": "image/png", "originalSize": 2048 } },
        })
        .to_string();
        let out = without_images(&line);
        assert!(out.len() < 500, "{out}");
        let v: Value = serde_json::from_str(&out).expect("still JSON");
        assert_eq!(v["message"]["content"][0]["content"][0]["source"]["data"], "[image/png, 4 KB, left out]");
        assert_eq!(v["tool_use_result"]["file"]["base64"], "[image/png, 4 KB, left out]");
        assert_eq!(replay(&out, home()), replay(&line, home()), "the app reads the same");
        assert!(matches!(without_images(&out), Cow::Borrowed(_)), "a stripped line stays as it is");
        assert!(matches!(without_images(INIT), Cow::Borrowed(_)));
        let mentions = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"The logo is inlined as base64 in the CSS."}]},"parent_tool_use_id":null}"#;
        assert!(matches!(without_images(mentions), Cow::Borrowed(_)));
    }

    #[test]
    fn helpers_stopped_at_the_end_are_named() {
        let tail = "; stopping them. Set CLAUDE_CODE_PRINT_BG_WAIT_CEILING_MS=0 to wait indefinitely.";
        let one = format!("Background tasks still running 10m after the last turn (subagent \"Check the totals\"){tail}");
        let two = format!("warning: a slow disk\nBackground tasks still running 10m after the last turn (subagent \"Draft the memo (short)\", shell \"npm test\"){tail}\n");
        let older = "Background tasks still running after 600s; terminating. Set CLAUDE_CODE_PRINT_BG_WAIT_CEILING_MS=0 to wait indefinitely.";
        assert_eq!(stopped_helper_names(&one), Some(vec!["Check the totals".to_string()]));
        assert_eq!(stopped_helper_names(&two), Some(vec!["Draft the memo (short)".to_string(), "npm test".to_string()]));
        assert_eq!(stopped_helper_names(older), Some(vec![]), "stopped, though the older warning names none");
        assert_eq!(stopped_helper_names("warning: a slow disk"), None);
        let said = |stderr: &str| stopped_helpers(&stopped_helper_names(stderr).unwrap());
        assert_eq!(said(&one), "Claude Code stopped a helper that had not finished when the run ended: \"Check the totals\".");
        assert_eq!(said(&two), "Claude Code stopped 2 helpers that had not finished when the run ended: \"Draft the memo (short)\", \"npm test\".");
        assert_eq!(said(older), "Claude Code stopped helpers that had not finished when the run ended.");
        assert_eq!(
            carry_on(&["Score the panel".into()]),
            "OmegaStar: \"Score the panel\" answered before the helpers it started had finished, so their results came to you and \
nothing has used them yet. Finish what it was for now, then give your report. If that is already done, say so in one line."
        );
        assert!(carry_on(&["Score the panel".into(), "Run the checks".into()]).starts_with(
            "OmegaStar: These sub-agents answered before the helpers they started had finished: \"Score the panel\", \"Run the checks\", so"
        ));
    }

    #[test]
    fn the_helpers_still_working_are_listed_each_time_the_list_changes() {
        let line = json!({ "type": "system", "subtype": "background_tasks_changed", "tasks": [
            { "task_id": "b1", "task_type": "local_bash", "description": "npm test" },
            { "task_id": "a1", "task_type": "local_agent", "description": "Check the\ntotals" },
            { "task_id": "b2", "task_type": "local_bash", "description": "tail -f server.log", "parent_task_id": "a1" },
        ]});
        let helper = |task_id: &str, name: &str, parent: Option<&str>| Helper { task_id: task_id.into(), name: name.into(), parent: parent.map(String::from) };
        assert_eq!(
            parse_line(&line.to_string(), home()).helpers,
            Some(vec![helper("b1", "npm test", None), helper("a1", "Check the totals", None), helper("b2", "tail -f server.log", Some("a1"))])
        );
        let done = json!({ "type": "system", "subtype": "background_tasks_changed", "tasks": [] });
        assert_eq!(parse_line(&done.to_string(), home()).helpers, Some(vec![]), "none left");
        assert_eq!(parse_line(INIT, home()).helpers, None, "another line says nothing about them");
    }
}
