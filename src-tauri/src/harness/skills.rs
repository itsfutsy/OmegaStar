//! A catalog entry is discoverable. Only a supplied role, a successful native
//! invocation or a complete sequence of tool responses establishes delivery.
use crate::{claude, model::*, own_skills};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

pub fn role(home: &Path, name: &str) -> Result<(PathBuf, String)> {
    let path = own_skills::instruction_path(home, name, "SKILL.md")?;
    let text = std::fs::read_to_string(&path)?;
    if text.trim().is_empty() {
        return Err(AppError::invalid(format!("Role {name} is empty")));
    }
    Ok((path, text))
}

#[derive(Default)]
pub struct Delivery {
    // A page read by a different agent or from an edited procedure cannot
    // complete this agent's read. Only metadata survives the tool response.
    offsets: HashMap<(String, String, String, String), u64>,
    loaded: HashSet<(String, String, String)>,
    pending: HashMap<(String, String), (String, Value)>,
    role_sent: bool,
}

impl Delivery {
    pub fn received(&mut self, agent: &str, page: &Value) -> Option<RunEvent> {
        let skill = page["skill"].as_str()?;
        let file = page["file"].as_str()?;
        let version = page["version"].as_str()?;
        let key = (agent.into(), skill.into(), file.into(), version.into());
        let offset = self.offsets.entry(key).or_default();
        if page["offset"].as_u64()? != *offset {
            return None;
        }
        if let Some(next) = page["next"].as_u64().filter(|n| *n > *offset) {
            *offset = next;
            return None;
        }
        if page.get("next")?.is_null() {
            self.record(agent, skill, file)
        } else {
            None
        }
    }

    fn record(&mut self, agent: &str, skill: &str, file: &str) -> Option<RunEvent> {
        self.loaded.insert((agent.into(), skill.into(), file.into())).then(|| RunEvent::SkillLoaded { skill: skill.into(), file: file.into() })
    }

    pub fn observe(&mut self, update: &super::Update, role: &str) -> Option<RunEvent> {
        if !self.role_sent && update.events.iter().any(|ev| matches!(ev, RunEvent::Init { .. })) {
            self.role_sent = true;
            return self.record("", role, "SKILL.md");
        }
        let (agent, page) = update.page.as_ref()?;
        self.received(agent, page)
    }

    /// Claude reports tool requests and responses separately. Pair them by
    /// agent and call id, and keep procedure contents out of activity and logs.
    pub fn claude_line(&mut self, line: &str) -> (Option<String>, Vec<RunEvent>) {
        let mut events = vec![];
        if !line.contains("\"tool_use\"") && (self.pending.is_empty() || !line.contains("\"tool_result\"")) {
            return (None, events);
        }
        let Ok(mut v) = serde_json::from_str::<Value>(line) else { return (None, events) };
        let agent = v["parent_tool_use_id"].as_str().unwrap_or("").to_string();
        let mut redact = false;
        let assistant = v["type"] == "assistant";
        let user = v["type"] == "user";
        for block in v["message"]["content"].as_array_mut().into_iter().flatten() {
            if assistant && block["type"] == "tool_use" {
                if let (Some(name @ ("Skill" | "mcp__omega__read_skill")), Some(id)) = (block["name"].as_str(), block["id"].as_str()) {
                    self.pending.insert((agent.clone(), id.to_string()), (name.into(), block["input"].clone()));
                }
            } else if user && block["type"] == "tool_result" {
                let Some(id) = block["tool_use_id"].as_str() else { continue };
                let Some((name, args)) = self.pending.remove(&(agent.clone(), id.to_string())) else { continue };
                if block["is_error"] == true {
                    continue;
                }
                if name == "Skill" {
                    if let Some(skill) = args["skill"].as_str() {
                        events.extend(self.record(&agent, skill, "SKILL.md"));
                    }
                } else if let Ok(page) = serde_json::from_str::<Value>(&claude::result_text(&block["content"])) {
                    if let Some(page) = receipt(&args, page) {
                        events.extend(self.received(&agent, &page));
                    }
                }
                block["content"] = Value::String("Read procedure instructions.".into());
                redact = true;
            }
        }
        if redact {
            if let Some(obj) = v.as_object_mut() {
                obj.remove("tool_use_result");
                obj.remove("toolUseResult");
            }
            (Some(v.to_string()), events)
        } else {
            (None, events)
        }
    }

    pub fn procedures(&self, own: &HashSet<String>) -> HashSet<String> {
        self.loaded.iter().filter(|(_, skill, file)| file == "SKILL.md" && own.contains(skill)).map(|(_, skill, _)| skill.clone()).collect()
    }
}

/// Verify that the returned page corresponds to this request before dropping
/// the private body. Partial or truncated responses cannot advance delivery.
pub fn receipt(args: &Value, mut page: Value) -> Option<Value> {
    let text = page["text"].as_str()?;
    let offset = args["offset"].as_u64().unwrap_or(0);
    if text.is_empty()
        || page["skill"] != args["skill"]
        || page["file"] != args["file"].as_str().unwrap_or("SKILL.md")
        || page["offset"] != offset
        || (!page["next"].is_null() && page["next"] != offset.checked_add(text.len() as u64)?)
    {
        return None;
    }
    page.as_object_mut()?.remove("text");
    Some(page)
}
