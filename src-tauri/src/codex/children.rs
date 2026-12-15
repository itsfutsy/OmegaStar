//! An app-server multiplexes subagent turns on the parent's connection. Keep status,
//! usage and file audit records only. In particular, never replay a child's office tools.
use serde_json::{json, Value};
use std::collections::HashMap;

#[derive(Debug, Default)]
pub(super) struct Usage {
    last: Option<(u64, u64)>,
    input: u64,
    output: u64,
}

impl Usage {
    // Ignore repeated snapshots. Count only the first new call on resume, then differences
    // within this turn. A thread total can include many earlier turns (including on a fork).
    pub fn update(&mut self, usage: &Value) -> bool {
        let counts = |v: &Value| {
            let n = |k: &str| v[k].as_u64().unwrap_or(0);
            (n("inputTokens").saturating_sub(n("cachedInputTokens")), n("outputTokens"))
        };
        let now = counts(&usage["total"]);
        let delta = match self.last {
            Some(prev) if now == prev || now.0 < prev.0 || now.1 < prev.1 => return false,
            Some(prev) => (now.0 - prev.0, now.1 - prev.1),
            None => counts(&usage["last"]),
        };
        self.last = Some(now);
        self.input += delta.0;
        self.output += delta.1;
        true
    }

    pub fn add_to(&self, models: &mut Value, model: &str) {
        if self.last.is_none() {
            return;
        }
        let m = &mut models[model];
        *m = json!({
            "inputTokens": m["inputTokens"].as_u64().unwrap_or(0) + self.input,
            "cacheCreationInputTokens": 0,
            "outputTokens": m["outputTokens"].as_u64().unwrap_or(0) + self.output,
        });
    }
}

#[derive(Debug, Default)]
pub(super) struct Children {
    // The parent's subAgentActivity can precede or follow the child's turn/started.
    names: HashMap<String, (String, String)>,
    turns: HashMap<String, Child>,
}

#[derive(Debug, Default)]
struct Child {
    thread: String,
    tools: u32,
    usage: Usage,
    ended: bool,
}

impl Children {
    pub fn activity(&mut self, item: &Value) {
        if item["type"] == "subAgentActivity" && item["kind"] == "started" {
            if let Some(thread) = item["agentThreadId"].as_str() {
                let name = item["agentPath"].as_str().unwrap_or("Subagent").trim_start_matches("/root/");
                self.names.insert(thread.into(), (name.into(), item["model"].as_str().unwrap_or("").into()));
            }
        }
    }

    pub fn handle(&mut self, root: &str, method: &str, p: &Value, thread: &str, turn: &str) -> Vec<Value> {
        if method == "turn/started" && p["turn"]["rootTurnId"] == root && !self.turns.contains_key(turn) {
            self.turns.insert(turn.into(), Child { thread: thread.into(), ..Child::default() });
            let name = self.names.get(thread).map_or("Subagent", |v| v.0.as_str());
            return vec![json!({"type":"system","subtype":"task_started","task_type":"local_agent","task_id":turn,"tool_use_id":turn,"description":name})];
        }
        let Some(child) = self.turns.get_mut(turn).filter(|c| c.thread == thread && !c.ended) else { return vec![] };
        match method {
            "thread/tokenUsage/updated" => {
                child.usage.update(&p["tokenUsage"]);
            }
            "item/started" | "item/completed" => {
                let item = &p["item"];
                if method == "item/completed" {
                    child.tools +=
                        u32::from(matches!(item["type"].as_str(), Some("commandExecution" | "fileChange" | "mcpToolCall" | "dynamicToolCall" | "webSearch")));
                }
                let mut event = child.event(turn, &Value::Null);
                self.activity(item);
                // The protected-file guard must see even writes interrupted before
                // item/completed. These are deliberately not assistant tool calls.
                if matches!(item["type"].as_str(), Some("fileChange" | "commandExecution")) {
                    event["codex_writes"] = json!(super::translate::calls_of(item));
                } else if let Some(page) = super::skills::receipt(item, &super::translate::mcp_text(&item["result"]["content"])) {
                    event["codex_skill"] = page;
                } else {
                    return vec![];
                }
                return vec![event];
            }
            "turn/completed" => child.ended = true,
            _ => return vec![],
        }
        vec![child.event(turn, &p["turn"])]
    }

    pub fn finish(&self, models: &mut Value, default_model: &str) -> Vec<Value> {
        let mut stopped = vec![];
        for (turn, child) in &self.turns {
            let model = self.names.get(&child.thread).map(|n| n.1.as_str()).filter(|m| !m.is_empty()).unwrap_or(default_model);
            child.usage.add_to(models, model);
            if !child.ended {
                stopped.push(child.event(turn, &json!({"status":"interrupted"})));
            }
        }
        stopped
    }
}

impl Child {
    fn event(&self, id: &str, turn: &Value) -> Value {
        let subtype = if turn["status"].is_string() { "task_notification" } else { "task_progress" };
        json!({"type":"system","subtype":subtype,"task_id":id,"status":turn["status"],
            "usage":{"tool_uses":self.tools,"total_tokens":self.usage.input + self.usage.output,"duration_ms":turn["durationMs"]}})
    }
}
