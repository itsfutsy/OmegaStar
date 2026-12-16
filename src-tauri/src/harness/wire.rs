//! Private, newline-delimited protocol between the office and a provider
//! bridge. Durable frames double as journal records. No provider envelopes.
use super::{tool_brief, Limit, Outcome, Update, UsageSample};
use crate::{
    claude::{clip, one_line},
    model::*,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "omega_frame", rename_all = "snake_case")]
pub enum Frame {
    Ready {
        resumed: bool,
    },
    Started {
        session: String,
        thread: String,
        turn: String,
        model: String,
        skills: Vec<String>,
        version: Option<String>,
        servers: Vec<(String, String)>,
        role: Option<String>,
    },
    Acknowledged {
        id: String,
    },
    Text {
        text: String,
    },
    Delta {
        text: String,
    },
    Calls {
        blocks: Vec<Value>,
    },
    Returns {
        blocks: Vec<Value>,
        receipt: Option<Value>,
    },
    Task {
        event: RunEvent,
        writes: Vec<Value>,
        receipt: Option<Value>,
    },
    Context {
        tokens: u64,
    },
    Quota {
        five_hour: Option<UsageWindow>,
        seven_day: Option<UsageWindow>,
        reset: Option<Ts>,
    },
    Finished {
        ok: bool,
        text: String,
        turns: u32,
        duration_ms: u64,
        limit: Option<Limit>,
        tokens: Vec<ModelTokens>,
    },
}

impl Frame {
    pub fn update(self, home: &Path) -> Update {
        let active =
            matches!(self, Self::Started { .. } | Self::Text { .. } | Self::Delta { .. } | Self::Calls { .. } | Self::Returns { .. } | Self::Context { .. });
        let mut p = Update { active, ..Default::default() };
        match self {
            Self::Ready { resumed } => p.ready = Some(resumed),
            Self::Started { model, skills, .. } => p.events.push(RunEvent::Init { model, skills }),
            Self::Acknowledged { id } => p.replayed = Some(id),
            Self::Text { text } => p.events.push(RunEvent::Text { text }),
            Self::Delta { text } => {
                p.partial = true;
                p.events.push(RunEvent::TextDelta { text });
            }
            Self::Calls { blocks } => {
                for call in blocks {
                    p.events.push(RunEvent::ToolCall {
                        id: call["id"].as_str().unwrap_or_default().into(),
                        tool: call["name"].as_str().unwrap_or_default().into(),
                        brief: tool_brief(&call["input"], home),
                    });
                }
            }
            Self::Returns { blocks, receipt } => {
                p.page = receipt.map(|page| (String::new(), page));
                for reply in blocks {
                    p.events.push(RunEvent::ToolResult {
                        id: reply["tool_use_id"].as_str().unwrap_or_default().into(),
                        ok: reply["is_error"] != true,
                        brief: clip(&one_line(reply["content"].as_str().unwrap_or_default()), 200),
                    });
                }
            }
            Self::Task { event, receipt, .. } => {
                if let RunEvent::TaskProgress { task_id, .. } = &event {
                    p.page = receipt.map(|page| (task_id.clone(), page));
                }
                if matches!(event, RunEvent::TaskStarted { .. } | RunEvent::TaskProgress { .. } | RunEvent::TaskEnded { .. }) {
                    p.events.push(event);
                }
            }
            Self::Context { tokens } => p.context = Some(tokens),
            Self::Quota { five_hour, seven_day, reset } => {
                p.limited = reset;
                if five_hour.is_some() || seven_day.is_some() {
                    p.usage = Some(UsageSample { five_hour, seven_day, accounts: vec![] });
                }
            }
            Self::Finished { ok, text, turns, duration_ms, limit, tokens } => {
                p.tokens = tokens;
                p.events.push(RunEvent::Result { ok, text: text.clone(), turns, duration_ms, notice: false });
                p.outcome = Some(Outcome {
                    ok,
                    text,
                    turns,
                    duration_ms,
                    limit,
                    denials: vec![],
                    notice: false,
                    before_notice: None,
                    subtype: if ok { "success" } else { "error_during_execution" }.into(),
                });
            }
        }
        p
    }
}
