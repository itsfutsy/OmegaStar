//! An app-server multiplexes subagent turns on the parent's connection. Keep status,
//! usage and file audit records only. In particular, never replay a child's office tools.
use crate::harness::Frame;
use crate::model::{add_tokens, ModelTokens, RunEvent, TaskOutcome};
use serde_json::Value;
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

    pub fn add_to(&self, models: &mut Vec<ModelTokens>, model: &str) {
        if self.last.is_none() {
            return;
        }
        if self.input + self.output > 0 {
            add_tokens(models, &[ModelTokens { model: model.into(), tokens: self.input + self.output }]);
        }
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

    /// Whether `turn` is a sub-agent's turn on `thread` that has started and not ended.
    pub fn live(&self, thread: &str, turn: &str) -> bool {
        self.turns.get(turn).is_some_and(|c| c.thread == thread && !c.ended)
    }

    pub fn handle(&mut self, root: &str, method: &str, p: &Value, thread: &str, turn: &str) -> Vec<Frame> {
        if method == "turn/started" && p["turn"]["rootTurnId"] == root && !self.turns.contains_key(turn) {
            self.turns.insert(turn.into(), Child { thread: thread.into(), ..Child::default() });
            let name = self.names.get(thread).map_or("Subagent", |v| v.0.as_str());
            return vec![Frame::Task {
                event: RunEvent::TaskStarted { task_id: turn.into(), tool_use_id: turn.into(), name: name.into() },
                writes: vec![],
                receipt: None,
            }];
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
                let writes = if matches!(item["type"].as_str(), Some("fileChange" | "commandExecution")) { super::translate::calls_of(item) } else { vec![] };
                let receipt = super::skills::receipt(item, &super::translate::mcp_text(&item["result"]["content"]));
                let event = child.event(turn, &Value::Null);
                self.activity(item);
                return if writes.is_empty() && receipt.is_none() { vec![] } else { vec![Frame::Task { event, writes, receipt }] };
            }
            "turn/completed" => child.ended = true,
            _ => return vec![],
        }
        vec![Frame::Task { event: child.event(turn, &p["turn"]), writes: vec![], receipt: None }]
    }

    pub fn finish(&self, models: &mut Vec<ModelTokens>, default_model: &str) -> Vec<Frame> {
        let mut stopped = vec![];
        for (turn, child) in &self.turns {
            let model = self.names.get(&child.thread).map(|n| n.1.as_str()).filter(|m| !m.is_empty()).unwrap_or(default_model);
            child.usage.add_to(models, model);
            if !child.ended {
                stopped.push(Frame::Task { event: child.event(turn, &serde_json::json!({"status":"interrupted"})), writes: vec![], receipt: None });
            }
        }
        stopped
    }
}

impl Child {
    fn event(&self, id: &str, turn: &Value) -> RunEvent {
        let task_id = id.to_string();
        let tool_uses = self.tools;
        let tokens = self.usage.input + self.usage.output;
        let duration_ms = turn["durationMs"].as_u64().unwrap_or(0);
        if let Some(status) = turn["status"].as_str() {
            let outcome = match status {
                "completed" => TaskOutcome::Done,
                "failed" | "error" => TaskOutcome::Failed,
                _ => TaskOutcome::Stopped,
            };
            RunEvent::TaskEnded { task_id, outcome, tool_uses, tokens, duration_ms }
        } else {
            RunEvent::TaskProgress { task_id, activity: String::new(), last_tool: None, tool_uses, tokens, duration_ms }
        }
    }
}
