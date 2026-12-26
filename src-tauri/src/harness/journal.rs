//! Durable office records and compatibility with pre-frame journals.
use super::Spend;
use crate::model::*;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

/// Wraps a synthetic Office event as a transcript line, so replay needs only the transcript.
pub fn omega_line(ev: &RunEvent) -> String {
    json!({ "type": "omega", "event": ev }).to_string()
}

/// Show only the person's words on the conversation surface. The full
/// decision and instructions stay available to the provider on replay.
pub fn display_event(event: RunEvent, card: Option<&Card>) -> RunEvent {
    match (event, card) {
        (RunEvent::User { id, .. }, Some(Card { message, answer: Some(answer), .. })) => RunEvent::User { id, text: format!("{message}\n{}", answer.text) },
        (RunEvent::Stderr { .. }, _) => RunEvent::Stderr { text: String::new() },
        (event, _) => event,
    }
}

/// For the journal's own calls and cards (`audit`) and delivery receipts (`watch::capture`).
/// Never expose a child's actions as the parent's calls.
pub fn audit_record(v: Value) -> Value {
    let role = match v["omega_frame"].as_str() {
        Some("calls") => "assistant",
        Some("returns") => "user",
        _ => return v,
    };
    serde_json::json!({"type":role, "message":{"content":v["blocks"]}})
}

/// The transcript's lines that parse as JSON: a crash or power loss can leave a half-written last line.
pub(crate) fn json_lines(transcript: &str) -> impl DoubleEndedIterator<Item = Value> + '_ {
    transcript.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok())
}

pub(crate) fn is_nested(v: &Value) -> bool {
    v.get("parent_tool_use_id").is_some_and(|x| !x.is_null())
}

/// The input of every top-level call of `tool` that did not come back as an error, in order.
pub fn office_calls(transcript: &str, tool: &str) -> Vec<Value> {
    own_calls(transcript).into_iter().filter(|(name, _)| name == tool).map(|(_, input)| input).collect()
}

/// The tool and input of every top-level call that did not come back as an error, in order.
pub fn own_calls(transcript: &str) -> Vec<(String, Value)> {
    audit(transcript)
        .filter_map(|entry| match entry {
            Entry::Call(name, args) => Some((name, args)),
            Entry::Answer(_) => None,
        })
        .collect()
}

enum Entry {
    Call(String, Value),
    Answer(Box<Card>),
}

/// Replay answers in sequence. A new question on the same topic after a
/// decision must remain open, even if the question text is identical.
pub fn recovered_cards(transcript: &str) -> Vec<Card> {
    let mut cards = vec![];
    for entry in audit(transcript) {
        match entry {
            Entry::Call(name, args) if name == "mcp__omega__notify" => {
                let Ok(card) = crate::cards::card(&args) else { continue };
                cards.retain(|c: &Card| c.topic().is_none() || c.topic() != card.topic());
                cards.push(card);
            }
            Entry::Answer(answered) => {
                if let Some(card) = cards.iter_mut().find(|c| c.topic() == answered.topic() && c.message == answered.message) {
                    *card = *answered;
                }
            }
            _ => {}
        }
    }
    cards
}

fn audit(transcript: &str) -> impl Iterator<Item = Entry> {
    let mut calls = vec![];
    let mut failed = HashSet::new();
    let mut attempt = 0;
    for v in json_lines(transcript).filter(|v| !is_nested(v)).map(crate::harness::audit_record) {
        if v["type"] == "omega" {
            if v["event"]["type"] == "attempt" {
                attempt += 1;
            } else if let Some(card) = v.get("answered_card").and_then(|v| serde_json::from_value(v.clone()).ok()) {
                calls.push((None, Entry::Answer(card)));
            }
            continue;
        }
        let blocks = v["message"]["content"].as_array().cloned().unwrap_or_default();
        match v["type"].as_str() {
            Some("assistant") => {
                for b in blocks.into_iter().filter(|b| b["type"] == "tool_use") {
                    calls.push((
                        Some((attempt, b["id"].as_str().unwrap_or("").to_string())),
                        Entry::Call(b["name"].as_str().unwrap_or("").to_string(), b["input"].clone()),
                    ));
                }
            }
            Some("user") => {
                for b in blocks.iter().filter(|b| b["type"] == "tool_result" && b["is_error"].as_bool().unwrap_or(false)) {
                    failed.insert((attempt, b["tool_use_id"].as_str().unwrap_or("").to_string()));
                }
            }
            _ => {}
        }
    }
    calls.into_iter().filter(move |(id, _)| id.as_ref().is_none_or(|id| !failed.contains(id))).map(|(_, call)| call)
}

/// Your messages steered into the run while it worked, in order.
pub fn steered(transcript: &str) -> Vec<String> {
    omega_events(transcript)
        .filter_map(|ev| match ev {
            RunEvent::User { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

/// Prior steering in the order the employee took it, including legacy untagged messages.
pub fn heard(transcript: &str) -> Vec<String> {
    let mut sent = HashMap::new();
    let mut heard = vec![];
    for ev in omega_events(transcript) {
        match ev {
            RunEvent::User { text, id: Some(id) } => {
                sent.insert(id, text);
            }
            RunEvent::User { text, id: None } => heard.push(text),
            RunEvent::Heard { id } => heard.extend(sent.remove(&id)),
            _ => {}
        }
    }
    heard
}

/// Your messages the employee never took, each with its id: the run stopped before its next step. Pure.
pub fn unheard(transcript: &str) -> Vec<(String, String)> {
    let mut sent = vec![];
    let mut heard = HashSet::new();
    for ev in omega_events(transcript) {
        match ev {
            RunEvent::User { text, id: Some(id) } => sent.push((id, text)),
            RunEvent::Heard { id } => {
                heard.insert(id);
            }
            _ => {}
        }
    }
    sent.into_iter().filter(|(id, _)| !heard.contains(id)).collect()
}

/// Marks the line of your answers on cards a run did not ask with, which no card of its own keeps for you.
pub const CARD_ANSWER: &str = "card_answer";

/// Your answers on earlier cards the employee never took, as `unheard` reads them. Pure.
pub fn unheard_answers(transcript: &str) -> Vec<String> {
    let answers: HashSet<String> = json_lines_with(transcript, CARD_ANSWER).filter(|v| v["type"] == "omega" && v[CARD_ANSWER] == true).filter_map(|v| Some(v["event"]["id"].as_str()?.to_string())).collect();
    unheard(transcript).into_iter().filter(|(id, _)| answers.contains(id)).map(|(_, text)| text).collect()
}

fn omega_events(transcript: &str) -> impl Iterator<Item = RunEvent> + '_ {
    json_lines_with(transcript, "\"omega\"").filter(|v| v["type"] == "omega").filter_map(|v| serde_json::from_value::<RunEvent>(v["event"].clone()).ok())
}

/// The session's running total that the transcript's last top-level result reported.
pub fn last_total(transcript: &str) -> Option<f64> {
    json_lines_with(transcript, "\"total_cost_usd\"").filter(|v| v["type"] == "result" && !is_nested(v)).filter_map(|v| v["total_cost_usd"].as_f64()).last()
}

/// The lines holding `needle` that parse as JSON, so a long transcript is not parsed whole.
fn json_lines_with<'a>(transcript: &'a str, needle: &'a str) -> impl Iterator<Item = Value> + 'a {
    transcript.lines().filter(move |l| l.contains(needle)).filter_map(|l| serde_json::from_str::<Value>(l).ok())
}

/// What a run's result segments cost in US dollars: each one's own cost when it reports it, else how far it took
/// the session's running total past the total before it, which for the first is `before` (0 for a new session,
/// `None` when unknown). That total runs on across segments and resumed runs, so it is never added up itself.
/// `None` when no segment's cost is known. Pure.
pub fn run_cost(segments: &[Spend], before: Option<f64>) -> Option<f64> {
    let mut last = before;
    let mut sum: Option<f64> = None;
    for s in segments {
        let rise = || -> Option<f64> { Some((s.total? - last?).max(0.0)) };
        if let Some(cost) = s.own.or_else(rise) {
            sum = Some(sum.unwrap_or(0.0) + cost);
        }
        last = s.total.or(last);
    }
    sum
}
