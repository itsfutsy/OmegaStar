//! Discovery lists available procedures. Delivery of a role or all pages of a
//! procedure is separate evidence that its instructions reached the model.
use super::*;

pub(super) fn role_input(c: &BridgeConfig, list: &Value) -> std::result::Result<(Vec<String>, Value), String> {
    let (path, body) = crate::harness::skills::role(&c.cwd, &c.role).map_err(|e| e.message)?;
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
    let args = super::translate::args_of(&item["arguments"]);
    crate::harness::skills::receipt(&args, serde_json::from_str(output).ok()?)
}
