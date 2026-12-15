//! Discovery lists available procedures. Delivery of a role or all pages of a
//! procedure is separate evidence that its instructions reached the model.
use super::*;
use std::collections::{HashMap, HashSet};

pub(super) fn role_input(c: &BridgeConfig, list: &Value) -> std::result::Result<(Vec<String>, Value), String> {
    let path = crate::own_skills::instruction_path(&c.cwd, &c.role, "SKILL.md").map_err(|e| e.message)?;
    let body = std::fs::read_to_string(&path).map_err(|e| format!("Could not load role {}: {e}", c.role))?;
    if body.trim().is_empty() {
        return Err(format!("Role {} is empty", c.role));
    }
    let root = path.parent().and_then(Path::parent).ok_or("Invalid role path")?;
    let mut names = vec![];
    let mut role = None;
    for s in list["data"].as_array().into_iter().flatten().flat_map(|d| d["skills"].as_array().into_iter().flatten()) {
        let (Some(p), Some(name)) = (s["path"].as_str(), s["name"].as_str()) else { continue };
        if !Path::new(p).starts_with(root) || s["enabled"] == false {
            continue;
        }
        names.push(name.to_string());
        if Path::new(p) == path {
            role = Some(json!({"type":"skill","name":name,"path":p}));
        }
    }
    // Older servers and skills without valid discovery metadata still get the
    // mandatory role in full. Never use a same-named personal skill.
    let role = role.unwrap_or_else(|| {
        names.push(c.role.clone());
        json!({"type":"text","text":format!("Employee role from {}:\n{body}", path.display()),"text_elements":[]})
    });
    names.sort();
    names.dedup();
    Ok((names, role))
}

/// Keep a small receipt in the transcript instead of copying private skill text
/// into the activity feed. The full tool response goes directly to Codex.
pub(super) fn receipt(item: &Value, output: &str) -> Option<Value> {
    if item["server"] != "omega" || item["tool"] != "read_skill" || item["status"] != "completed" || item["result"]["isError"] == true {
        return None;
    }
    let mut page = serde_json::from_str::<Value>(output).ok()?;
    page.as_object_mut()?.remove("text")?;
    Some(page)
}

pub fn loaded(transcript: &str, own: &HashSet<String>) -> HashSet<String> {
    let mut loaded = HashSet::new();
    let mut offsets = HashMap::new();
    for v in transcript.lines().filter(|l| l.contains("\"codex_skill\"")).filter_map(|l| serde_json::from_str::<Value>(l).ok()) {
        let p = &v["codex_skill"];
        let Some(skill) = p["skill"].as_str().filter(|n| own.contains(*n)) else { continue };
        if v["subtype"] != "init" && p["file"] != "SKILL.md" {
            continue;
        }
        // Two different agents each seeing half a file is not a complete read.
        let key = (skill.to_string(), v["task_id"].clone(), p["version"].clone());
        let expected = offsets.entry(key).or_insert(0);
        if p["offset"].as_u64() != Some(*expected) {
            continue;
        }
        if let Some(next) = p["next"].as_u64() {
            *expected = next;
        } else if p.get("next").is_some_and(Value::is_null) {
            loaded.insert(skill.into());
        }
    }
    loaded
}
