//! Codex as a harness: its app-server notifications as stream-json, the bridge's requests, and the run it prepares.

use super::translate::*;
use super::*;
use crate::claude::test_snapshot;
use crate::harness::{Frame, read_record as parse_line, Limit, Update as Parsed};
use crate::fixtures;
use std::path::Path;

const HOME: &str = "/office/employees/e1";

fn setup() -> TurnSetup {
    TurnSetup { session: "s1".into(), model: "gpt-test".into(), version: Some("0.177.4".into()), skills: vec!["ada".into()], role: None }
}

/// Every line `notices` become, each as `parse_line` reads it.
fn lines(tr: &mut Translator, notices: &[(&str, Value)]) -> Vec<Frame> {
    notices.iter().flat_map(|(m, p)| {
        if *m == "turn/started" && p["threadId"] == "thr-1" && p["turn"]["id"] == "turn-1" {
            vec![tr.begin("thr-1", "turn-1")]
        } else {
            tr.handle(m, p)
        }
    }).collect()
}

fn parsed(lines: &[Frame]) -> Vec<Parsed> {
    lines.iter().map(|l| Harness::Codex.decode(&serde_json::to_string(l).unwrap(), Path::new(HOME))).collect()
}

fn events(lines: &[Frame]) -> Vec<RunEvent> {
    parsed(lines).into_iter().flat_map(|p| p.events).collect()
}

fn outcome(lines: &[Frame]) -> crate::claude::Outcome {
    parsed(lines).into_iter().find_map(|p| p.outcome).expect("a result line")
}

fn item(v: Value) -> Value {
    json!({ "item": v, "threadId": "thr-1", "turnId": "turn-1" })
}

fn usage(total_in: u64, total_cached: u64, total_out: u64, last_in: u64, last_cached: u64, last_out: u64) -> Value {
    json!({ "threadId": "thr-1", "turnId": "turn-1", "tokenUsage": {
        "total": { "inputTokens": total_in, "cachedInputTokens": total_cached, "outputTokens": total_out },
        "last": { "inputTokens": last_in, "cachedInputTokens": last_cached, "outputTokens": last_out },
    } })
}

fn completed(status: &str, error: Value) -> Value {
    json!({ "threadId": "thr-1", "turn": { "id": "turn-1", "status": status, "error": error, "durationMs": 1200 } })
}

fn started() -> (&'static str, Value) {
    ("turn/started", json!({ "threadId": "thr-1", "turn": { "id": "turn-1", "status": "inProgress" } }))
}

#[test]
fn an_effort_is_clamped_to_what_the_model_offers() {
    let offers = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(clamp_effort("max", &offers(&["low", "medium", "high", "xhigh"])), "xhigh");
    assert_eq!(clamp_effort("medium", &offers(&["low", "medium", "high"])), "medium");
    assert_eq!(clamp_effort("low", &offers(&["medium", "high"])), "medium", "nothing below: the lowest offered");
    assert_eq!(clamp_effort("high", &[]), "high", "an unknown model takes it as asked");
    assert_eq!(clamp_effort("max", &[]), "xhigh", "but never past Codex's own scale");
    assert_eq!(clamp_effort("turbo", &offers(&["low"])), "turbo");
}

#[test]
fn a_models_efforts_and_entry_come_from_its_listing() {
    let list = json!({ "data": [
        { "id": "gpt-a", "model": "gpt-a", "supportedReasoningEfforts": [{ "reasoningEffort": "low" }, { "reasoningEffort": "high" }] },
        { "id": "gpt-b", "model": "gpt-b", "isDefault": true, "supportedReasoningEfforts": [] },
    ] });
    assert_eq!(efforts_of(model_entry(&list, Some("gpt-a")).unwrap()), vec!["low", "high"]);
    assert_eq!(model_entry(&list, None).unwrap()["id"], "gpt-b");
    assert_eq!(model_entry(&list, Some("gpt-z")).unwrap()["id"], "gpt-b", "an unlisted model falls back to the default");
}

#[test]
fn the_shell_wrapper_is_taken_off_a_command() {
    assert_eq!(unwrap_shell("/bin/zsh -lc 'echo probe-ok'"), "echo probe-ok");
    assert_eq!(unwrap_shell("bash -c ls"), "ls");
    assert_eq!(unwrap_shell("/bin/zsh -lc 'echo '\\''hi'\\'''"), "echo 'hi'");
    assert_eq!(unwrap_shell("python3 -c 'print(1)'"), "python3 -c 'print(1)'", "not a shell");
    assert_eq!(unwrap_shell("ls -la"), "ls -la");
}

/// A turn as the app-server sends one: a command, a new file, an answer streamed and then complete, the token count.
#[test]
fn a_turn_reads_as_claude_codes_stream() {
    let mut tr = Translator::new(setup());
    let command = json!({ "type": "commandExecution", "id": "call-1", "command": "/bin/zsh -lc 'echo probe-ok'", "cwd": HOME, "status": "inProgress", "commandActions": [{ "type": "unknown", "command": "echo probe-ok" }] });
    let ran = json!({ "type": "commandExecution", "id": "call-1", "command": "/bin/zsh -lc 'echo probe-ok'", "cwd": HOME, "status": "completed", "exitCode": 0, "aggregatedOutput": "probe-ok\n", "commandActions": [{ "type": "unknown", "command": "echo probe-ok" }] });
    let file = json!({ "type": "fileChange", "id": "call-2", "status": "completed", "changes": [{ "path": format!("{HOME}/workspace/notes.md"), "kind": { "type": "add" }, "diff": "hi" }] });
    let answer = json!({ "type": "agentMessage", "id": "msg-1", "text": "Done: probe-ok." });
    let out = lines(&mut tr, &[
        ("mcpServer/startupStatus/updated", json!({ "name": "omega", "status": "starting" })),
        ("mcpServer/startupStatus/updated", json!({ "name": "omega", "status": "ready" })),
        started(),
        ("item/started", item(command)),
        ("item/completed", item(ran)),
        ("item/started", item(file.clone())),
        ("item/completed", item(file)),
        ("thread/tokenUsage/updated", usage(5000, 4000, 80, 5000, 4000, 80)),
        ("item/started", item(json!({"type":"agentMessage","phase":"final_answer","id":"msg-1"}))),
        ("item/agentMessage/delta", json!({ "threadId":"thr-1","turnId":"turn-1","itemId":"msg-1","delta": "Done: " })),
        ("item/agentMessage/delta", json!({ "threadId":"thr-1","turnId":"turn-1","itemId":"msg-1","delta": "probe-ok." })),
        ("item/completed", item(answer)),
        ("turn/completed", completed("completed", Value::Null)),
    ]);
    let Frame::Started { servers, version, .. } = &out[0] else { panic!() };
    assert_eq!(servers, &[("omega".into(), "connected".into())]);
    assert_eq!(version.as_deref(), Some("0.177.4"));
    let ps = parsed(&out);
    assert!(ps.iter().all(|p| !p.events.is_empty() || p.partial || p.context.is_some()), "every line means something: {out:#?}");
    let evs = events(&out);
    assert_eq!(evs[0], RunEvent::Init { model: "gpt-test".into(), skills: vec!["ada".into()] });
    assert!(evs.contains(&RunEvent::ToolCall { id: "call-1".into(), tool: "Bash".into(), brief: "echo probe-ok".into() }), "{evs:?}");
    assert!(evs.iter().any(|e| matches!(e, RunEvent::ToolResult { id, ok: true, .. } if id == "call-1")), "{evs:?}");
    assert!(evs.contains(&RunEvent::ToolCall { id: "call-2#0".into(), tool: "Write".into(), brief: "workspace/notes.md".into() }), "{evs:?}");
    assert_eq!(evs.iter().filter(|e| matches!(e, RunEvent::ToolCall { .. })).count(), 2, "a call is shown once: {evs:?}");
    assert!(evs.contains(&RunEvent::TextDelta { text: "Done: ".into() }));
    assert!(evs.contains(&RunEvent::Text { text: "Done: probe-ok.".into() }));
    assert_eq!(ps.iter().find_map(|p| p.context), Some(5000));
    let o = outcome(&out);
    assert!(o.ok && o.limit.is_none());
    assert_eq!((o.text.as_str(), o.turns, o.duration_ms), ("Done: probe-ok.", 1, 1200));
    let tokens = ps.iter().find_map(|p| p.outcome.as_ref().map(|_| p.tokens.clone())).unwrap();
    assert_eq!(tokens, vec![ModelTokens { model: "gpt-test".into(), tokens: 1080 }], "uncached input and output");
}

#[test]
fn a_computer_use_directive_stays_out_of_the_transcript() {
    let mut tr = Translator::new(setup());
    let say = |id: &str, text: &str| ("item/completed", item(json!({ "type": "agentMessage", "id": id, "text": text })));
    let out = lines(&mut tr, &[
        started(),
        say("msg-1", "::browser-complete{title=\"Listed open applications\"}"),
        say("msg-2", "Apps: Mail, Notes.\n::browser-complete{title=\"Done\"}\nUse ::name{x} inline as you like."),
        ("turn/completed", completed("completed", Value::Null)),
    ]);
    let texts: Vec<_> = events(&out).into_iter().filter_map(|e| if let RunEvent::Text { text } = e { Some(text) } else { None }).collect();
    assert_eq!(texts, vec!["Apps: Mail, Notes.\nUse ::name{x} inline as you like.".to_string()]);
    assert_eq!(outcome(&out).text, "Apps: Mail, Notes.\nUse ::name{x} inline as you like.");
}

#[test]
fn mcp_calls_report_their_text_or_their_error() {
    let mut tr = Translator::new(setup());
    let call = |status: &str, extra: Value| {
        let mut v = json!({ "type": "mcpToolCall", "id": "call-3", "server": "omega", "tool": "notify", "status": status, "arguments": { "message": "Merge it?" } });
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        v
    };
    let ok = lines(&mut tr, &[started(), ("item/started", item(call("inProgress", json!({})))), ("item/completed", item(call("completed", json!({ "result": { "content": [{ "type": "text", "text": "Card raised." }] } }))))]);
    let evs = events(&ok);
    assert!(evs.contains(&RunEvent::ToolCall { id: "call-3".into(), tool: "mcp__omega__notify".into(), brief: "{\"message\":\"Merge it?\"}".into() }), "{evs:?}");
    assert!(evs.iter().any(|e| matches!(e, RunEvent::ToolResult { ok: true, brief, .. } if brief.contains("Card raised."))), "{evs:?}");
    let failed = lines(&mut tr, &[started(), ("item/completed", item(call("failed", json!({ "error": { "message": "tool timed out" } }))))]);
    let evs = events(&failed);
    assert!(evs.iter().any(|e| matches!(e, RunEvent::ToolCall { tool, .. } if tool == "mcp__omega__notify")), "a call first seen finished is still shown");
    assert!(evs.iter().any(|e| matches!(e, RunEvent::ToolResult { ok: false, brief, .. } if brief.contains("tool timed out"))), "{evs:?}");
}

#[test]
fn a_search_and_an_image_show_once_they_finish() {
    let mut tr = Translator::new(setup());
    let search = json!({ "type": "webSearch", "id": "ws-1", "query": "" });
    let image = json!({ "type": "imageView", "id": "iv-1", "path": format!("{HOME}/shot.png") });
    let early = lines(&mut tr, &[started(), ("item/started", item(search)), ("item/started", item(image.clone()))]);
    assert_eq!(early.len(), 1, "only the init line: {early:?}");
    let done = lines(&mut tr, &[("item/completed", item(json!({ "type": "webSearch", "id": "ws-1", "query": "tide times" }))), ("item/completed", item(image))]);
    let evs = events(&done);
    assert!(evs.contains(&RunEvent::ToolCall { id: "ws-1".into(), tool: "WebSearch".into(), brief: "tide times".into() }), "{evs:?}");
    assert!(evs.contains(&RunEvent::ToolCall { id: "iv-1".into(), tool: "Read".into(), brief: "shot.png".into() }), "{evs:?}");
}

#[test]
fn a_command_that_exits_non_zero_fails() {
    let mut tr = Translator::new(setup());
    let ran = json!({ "type": "commandExecution", "id": "call-4", "command": "false", "status": "completed", "exitCode": 1, "aggregatedOutput": "" });
    let evs = events(&lines(&mut tr, &[started(), ("item/completed", item(ran))]));
    assert!(evs.iter().any(|e| matches!(e, RunEvent::ToolResult { ok: false, brief, .. } if brief.contains("Exit code 1"))), "{evs:?}");
}

#[test]
fn an_edit_and_a_deletion_are_edits() {
    let mut tr = Translator::new(setup());
    let change = json!({ "type": "fileChange", "id": "call-5", "status": "completed", "changes": [
        { "path": format!("{HOME}/a.md"), "kind": { "type": "update" } },
        { "path": format!("{HOME}/b.md"), "kind": { "type": "delete" } },
    ] });
    let out = lines(&mut tr, &[started(), ("item/completed", item(change))]);
    let evs = events(&out);
    assert!(evs.contains(&RunEvent::ToolCall { id: "call-5#0".into(), tool: "Edit".into(), brief: "a.md".into() }), "{evs:?}");
    assert!(evs.contains(&RunEvent::ToolCall { id: "call-5#1".into(), tool: "Edit".into(), brief: "b.md".into() }), "{evs:?}");
    assert!(matches!(out.last(), Some(Frame::Returns { blocks, .. }) if blocks[1]["content"].as_str().unwrap().starts_with("Deleted")));
}

#[test]
fn a_used_up_window_is_a_usage_limit_with_its_reset() {
    let mut tr = Translator::new(setup());
    let snapshot = json!({ "rateLimits": {
        "primary": { "usedPercent": 100, "windowDurationMins": 300, "resetsAt": 1_800_000_000 },
        "secondary": { "usedPercent": 40, "windowDurationMins": 10080, "resetsAt": 1_800_500_000 },
    } });
    let error = json!({ "message": "You've hit your usage limit.", "codexErrorInfo": "usageLimitExceeded" });
    let out = lines(&mut tr, &[started(), ("account/rateLimits/updated", snapshot), ("turn/completed", completed("failed", error))]);
    let ps = parsed(&out);
    let usage = ps.iter().find_map(|p| p.usage.clone()).expect("a usage sample");
    assert_eq!(usage.five_hour.unwrap().percent, 100.0);
    assert_eq!(usage.seven_day.unwrap().percent, 40.0);
    let limited: Vec<_> = ps.iter().filter_map(|p| p.limited).collect();
    assert_eq!(limited.len(), 2, "the refusal is said again just before the result");
    assert_eq!(limited[0].timestamp(), 1_800_000_000);
    let o = outcome(&out);
    assert!(!o.ok);
    assert_eq!((o.limit, o.text.as_str()), (Some(Limit::Usage), "You've hit your usage limit."));
}

#[test]
fn a_window_in_use_is_a_sample_not_a_refusal() {
    let line = rate_limit_line(&json!({ "primary": { "usedPercent": 25, "windowDurationMins": 300, "resetsAt": 1_800_000_000 } })).unwrap();
    let p = line.update(Path::new(HOME));
    assert!(p.limited.is_none() && !p.throttled);
    assert_eq!(p.usage.unwrap().five_hour.unwrap().percent, 25.0);
    assert!(rate_limit_line(&json!({ "primary": null, "secondary": null })).is_none());
}

#[test]
fn rate_limits_and_overloads_are_transient() {
    for info in [json!("rateLimitExceeded"), json!("serverOverloaded"), json!({ "responseStreamDisconnected": { "httpStatusCode": 429 } })] {
        let mut tr = Translator::new(setup());
        let error = json!({ "message": "Too many requests.", "codexErrorInfo": info });
        let o = outcome(&lines(&mut tr, &[started(), ("turn/completed", completed("failed", error))]));
        assert_eq!(o.limit, Some(Limit::Transient), "{info}");
    }
}

#[test]
fn an_error_codex_gave_up_on_ends_the_turn_with_its_message() {
    let mut tr = Translator::new(setup());
    let out = lines(&mut tr, &[
        started(),
        ("error", json!({ "threadId":"thr-1","turnId":"turn-1","error": { "message": "Reconnecting", "codexErrorInfo": null }, "willRetry": true })),
        ("error", json!({ "threadId":"thr-1","turnId":"turn-1","error": { "message": "Model not found", "codexErrorInfo": null }, "willRetry": false })),
        ("turn/completed", completed("failed", Value::Null)),
    ]);
    let o = outcome(&out);
    assert!(!o.ok && o.limit.is_none());
    assert_eq!(o.text, "Model not found");
}

#[test]
fn an_interrupted_turn_stopped() {
    let mut tr = Translator::new(setup());
    let o = outcome(&lines(&mut tr, &[started(), ("turn/completed", completed("interrupted", Value::Null))]));
    assert!(!o.ok);
    assert_eq!(o.text, "Stopped.");
}

/// Codex's notice that it will retry a request, as it sends one for a refusal with HTTP `status`.
fn retrying(thread: &str, turn: &str, status: u64) -> (&'static str, Value) {
    let error = json!({ "message": "Reconnecting... 1/5", "codexErrorInfo": { "responseStreamDisconnected": { "httpStatusCode": status } }, "additionalDetails": "exceeded retry limit, last status: 429 Too Many Requests" });
    ("error", json!({ "threadId": thread, "turnId": turn, "error": error, "willRetry": true }))
}

#[test]
fn a_wait_on_a_limit_the_bridge_gave_up_on_ends_the_turn_as_that_limit() {
    let mut tr = Translator::new(setup());
    assert!(lines(&mut tr, &[started(), retrying("thr-1", "turn-1", 429)]).len() == 1, "the notice itself writes nothing");
    assert!(tr.waiting());
    assert!(tr.give_up() && !tr.waiting());
    let o = outcome(&lines(&mut tr, &[("turn/completed", completed("interrupted", Value::Null))]));
    assert!(!o.ok);
    assert_eq!((o.limit, o.text.as_str()), (Some(Limit::Transient), "exceeded retry limit, last status: 429 Too Many Requests"));
    assert!(tr.abandoned().is_none(), "Codex ended the turn itself");

    // Codex never ends the turn: the bridge ends it with the same limit.
    let mut tr = Translator::new(setup());
    let usage = json!({ "threadId": "thr-1", "turnId": "turn-1", "error": { "message": "Reconnecting... 1/5", "codexErrorInfo": "usageLimitExceeded" }, "willRetry": true });
    lines(&mut tr, &[started(), ("error", usage)]);
    assert!(tr.give_up());
    let o = outcome(&[tr.abandoned().unwrap()]);
    assert_eq!((o.ok, o.limit, o.text.as_str()), (false, Some(Limit::Usage), "Reconnecting... 1/5"));
}

#[test]
fn a_turn_that_moves_again_is_no_longer_waiting() {
    let mut tr = Translator::new(setup());
    let command = json!({ "type": "commandExecution", "id": "call-1", "command": "ls", "status": "inProgress" });
    let output = json!({ "threadId": "thr-1", "turnId": "turn-1", "itemId": "call-0", "delta": "still building" });
    let helper = json!({ "type": "subAgentActivity", "id": "a1", "kind": "started", "agentThreadId": "thr-2", "agentPath": "/root/helper" });
    let built = json!({ "type": "commandExecution", "id": "call-0", "command": "make", "status": "completed", "exitCode": 0 });
    let quiet = [("item/commandExecution/outputDelta", output), ("item/completed", item(built)), ("item/started", item(helper))];
    lines(&mut tr, &[started(), retrying("thr-1", "turn-1", 529)]);
    lines(&mut tr, &quiet);
    assert!(tr.waiting(), "a running command's output and end, and a sub-agent's news, are not the model answering");
    lines(&mut tr, &[("item/started", item(command))]);
    assert!(!tr.waiting(), "the retry went through");
    assert!(!tr.give_up());
    let o = outcome(&lines(&mut tr, &[("turn/completed", completed("interrupted", Value::Null))]));
    assert_eq!((o.limit, o.text.as_str()), (None, "Stopped."), "you stopped it, no limit did");

    // A dropped connection is Codex's to retry, and another turn's notice is not this turn's.
    let mut tr = Translator::new(setup());
    lines(&mut tr, &[started(), retrying("thr-1", "turn-1", 502), retrying("thr-1", "turn-0", 429), retrying("thr-9", "turn-9", 429)]);
    assert!(!tr.waiting());
}

#[test]
fn a_sub_agent_waiting_on_a_limit_is_the_turns_wait_until_it_moves() {
    let mut tr = Translator::new(setup());
    let child = |method: &'static str, turn: Value| (method, json!({ "threadId": "thr-2", "turn": turn }));
    lines(&mut tr, &[started(), child("turn/started", json!({ "id": "turn-2", "rootTurnId": "turn-1" })), retrying("thr-2", "turn-2", 429)]);
    assert!(tr.waiting());
    lines(&mut tr, &[retrying("thr-1", "turn-1", 502), ("item/completed", item(json!({ "type": "agentMessage", "id": "m1", "text": "Still here." })))]);
    assert!(tr.waiting(), "the turn's own work says nothing about the sub-agent's wait");
    lines(&mut tr, &[child("turn/completed", json!({ "id": "turn-2", "status": "completed" }))]);
    assert!(!tr.waiting());
}

#[test]
fn a_resumed_thread_counts_only_its_new_tokens() {
    let mut tr = Translator::new(setup());
    // The thread used 10,000 uncached input and 500 output in earlier runs; this call adds 300 and 20.
    let out = lines(&mut tr, &[started(), ("thread/tokenUsage/updated", usage(30_300, 20_000, 520, 2300, 2000, 20)), ("turn/completed", completed("completed", Value::Null))]);
    let tokens = parsed(&out).into_iter().find(|p| p.outcome.is_some()).unwrap().tokens;
    assert_eq!(tokens, vec![ModelTokens { model: "gpt-test".into(), tokens: 320 }]);
    // The next turn counts from where this one ended.
    let next = lines(&mut tr, &[started(), ("thread/tokenUsage/updated", usage(32_400, 22_000, 540, 2100, 2000, 20)), ("turn/completed", completed("completed", Value::Null))]);
    let tokens = parsed(&next).into_iter().find(|p| p.outcome.is_some()).unwrap().tokens;
    assert_eq!(tokens, vec![ModelTokens { model: "gpt-test".into(), tokens: 120 }]);
}

#[test]
fn a_resumed_threads_restored_totals_are_not_counted_again() {
    let mut tr = Translator::new(setup());
    // On resume Codex repeats the thread's last count before the turn starts.
    let restored = lines(&mut tr, &[("thread/tokenUsage/updated", usage(30_300, 20_000, 520, 2300, 2000, 20))]);
    assert!(restored.is_empty(), "{restored:?}");
    let out = lines(&mut tr, &[started(), ("thread/tokenUsage/updated", usage(32_400, 22_000, 540, 2100, 2000, 20)), ("turn/completed", completed("completed", Value::Null))]);
    let tokens = parsed(&out).into_iter().find(|p| p.outcome.is_some()).unwrap().tokens;
    assert_eq!(tokens, vec![ModelTokens { model: "gpt-test".into(), tokens: 120 }]);
}

#[test]
fn a_failure_line_ends_a_run_codex_could_not_finish() {
    let tr = Translator::new(setup());
    let o = outcome(&[tr.failure("Codex stopped\nbefore the turn ended")]);
    assert!(!o.ok);
    assert_eq!(o.text, "Codex stopped before the turn ended");
}

#[test]
fn a_taken_message_is_echoed_as_a_replay() {
    let p = Frame::Acknowledged { id: "u-1".into() }.update(Path::new(HOME));
    assert_eq!(p.replayed.as_deref(), Some("u-1"));
    assert!(p.events.is_empty(), "the echo is not kept");
}

#[test]
fn the_run_loops_lines_are_read_as_messages_and_stops() {
    assert_eq!(incoming(&claude::user_line("Go.")), Incoming::User { text: "Go.".into(), uuid: None });
    match incoming(&claude::steer_line("And this.", "u-2")) {
        Incoming::User { text, uuid } => assert_eq!((text.as_str(), uuid.as_deref()), ("And this.", Some("u-2"))),
        other => panic!("{other:?}"),
    }
    let blocks = json!({ "type": "user", "message": { "role": "user", "content": [{ "type": "text", "text": "a" }, { "type": "text", "text": "b" }] } });
    assert_eq!(incoming(&blocks.to_string()), Incoming::User { text: "a\nb".into(), uuid: None });
    assert_eq!(incoming(r#"{"type":"control_request","request_id":"r1","request":{"subtype":"interrupt"}}"#), Incoming::Interrupt);
    assert_eq!(incoming("not json"), Incoming::Other);
}

#[test]
fn a_threads_settings_carry_the_office_and_computer_use() {
    let roots = vec![PathBuf::from("/office/projects/site")];
    let cua = json!({ "command": "/opt/node_repl", "args": ["--require-browser-access"] });
    let s = ThreadSettings { cwd: HOME, model: None, sandbox: "workspace-write", writable_roots: &roots, instructions: "Be Ada.", mcp_url: "http://office.invalid/mcp/t", computer_use: Some(&cua) };
    let p = thread_params(&s, None);
    assert_eq!(p["approvalPolicy"], "never");
    assert_eq!(p["developerInstructions"], "Be Ada.");
    assert!(p.get("model").is_none() && p.get("threadId").is_none());
    assert_eq!(p["config"]["mcp_servers"]["omega"]["url"], "http://office.invalid/mcp/t");
    assert_eq!(p["config"]["mcp_servers"]["cua_repl"], cua);
    for name in ["read_skill", "notify", "name_thread", "delegate"] {
        assert_eq!(p["config"]["mcp_servers"]["omega"]["tools"][name]["approval_mode"], "approve");
    }
    assert_eq!(p["config"]["sandbox_workspace_write"], json!({ "writable_roots": ["/office/projects/site"], "network_access": true }));
    let full = ThreadSettings { sandbox: "danger-full-access", model: Some("gpt-test"), computer_use: None, ..s };
    let p = thread_params(&full, Some("thr-1"));
    assert_eq!((p["model"].as_str(), p["threadId"].as_str()), (Some("gpt-test"), Some("thr-1")));
    assert!(p["config"].get("sandbox_workspace_write").is_none());
    assert!(p["config"]["mcp_servers"].get("cua_repl").is_none());
    assert_eq!(turn_params("thr-1", "Go.", Some("low")), json!({ "threadId": "thr-1", "input": [{ "type": "text", "text": "Go.", "text_elements": [] }], "effort": "low" }));
    assert_eq!(steer_params("thr-1", "turn-1", "More.")["expectedTurnId"], "turn-1");
}

#[test]
fn a_sessions_thread_is_kept_and_read_back() {
    let dir = fixtures::temp_dir("codex-threads");
    let threads = dir.join(THREADS_DIR);
    assert_eq!(thread_of(&threads, "s1"), None);
    keep_thread(&threads, "s1", "thr-1").unwrap();
    keep_thread(&threads, "s1", "thr-1").unwrap();
    assert_eq!(thread_of(&threads, "s1").as_deref(), Some("thr-1"));
    keep_thread(&threads, "s1", "thr-2").unwrap();
    assert_eq!(thread_of(&threads, "s1").as_deref(), Some("thr-2"));
    assert_eq!(thread_file(&threads, "../s/1"), threads.join("s1"), "only safe characters name the file");
    assert_eq!(thread_file(&threads, "/"), threads.join("session"));
    std::fs::remove_dir_all(dir).unwrap();
}

fn codex_snapshot(e: Employee) -> Snapshot {
    let mut s = test_snapshot(fixtures::acme(), Employee { id: "e1".into(), ..e }, None, false);
    s.harness = Harness::Codex;
    s.program = PathBuf::from("/opt/bin/codex");
    s.computer_use = Some(json!({ "command": "/opt/node_repl" }));
    s
}

fn config_of(inv: &Invocation) -> BridgeConfig {
    let (_, text) = inv.files.iter().find(|(p, _)| p.ends_with(BRIDGE_CONFIG)).expect("the config is written");
    serde_json::from_str(text).unwrap()
}

#[test]
fn a_codex_run_is_omegastar_as_the_bridge() {
    let e = Employee { model: Some("opus".into()), effort: Some(Effort::High), ..fixtures::employee() };
    let s = codex_snapshot(e);
    let run = Run::new("e1", fixtures::task("Tidy up"), "Go.".into(), chrono::Utc::now());
    let inv = prepare(&s, &run);
    let config_path = s.run_dir.join("codex-bridge.json");
    assert_eq!(inv.args, vec![BRIDGE_FLAG.to_string(), config_path.display().to_string()]);
    assert!(inv.env.iter().all(|(k, _)| k == "CODEX_HOME"), "no Claude proxy settings reach Codex");
    assert!(inv.files.iter().any(|(p, _)| p.ends_with("CLAUDE.md")), "the handbook is written");
    assert!(inv.stdin.contains("Go."));
    let c = config_of(&inv);
    assert_eq!(c.codex, PathBuf::from("/opt/bin/codex"));
    assert_eq!(c.model, None, "a Claude model is not asked of Codex");
    assert_eq!(c.effort.as_deref(), Some("high"));
    assert_eq!((c.sandbox.as_str(), c.writable_roots.clone()), ("workspace-write", workspace_dirs(&s.employee.workspaces, &s.employee_dir)));
    assert_eq!(c.threads, PathBuf::from("/office/codex-threads"));
    assert_eq!(c.instruction_files, vec![s.run_dir.join("CLAUDE.md"), PathBuf::from("/office/employees/CLAUDE.md")]);
    assert_eq!(c.computer_use, None, "browser control is off");
    assert_eq!(c.session, "s1");
}

#[test]
fn an_autonomous_browser_user_gets_full_access_and_computer_use() {
    let e = Employee { clearance: Clearance::Autonomous, browser: true, model: Some("gpt-test".into()), ..fixtures::employee() };
    let s = codex_snapshot(e);
    let c = config_of(&prepare(&s, &Run::new("e1", fixtures::task("Look"), "Go.".into(), chrono::Utc::now())));
    assert_eq!((c.sandbox.as_str(), c.writable_roots.len()), ("danger-full-access", 0));
    assert_eq!(c.model.as_deref(), Some("gpt-test"));
    assert_eq!(c.computer_use, Some(json!({ "command": "/opt/node_repl" })));
}

#[test]
fn a_schedule_names_its_own_codex_model() {
    let e = Employee { model: Some("gpt-test".into()), ..fixtures::employee() };
    let mut kind = fixtures::scheduled("w1", true);
    if let RunKind::Scheduled { model, .. } = &mut kind {
        *model = Some("gpt-mini".into());
    }
    let c = config_of(&prepare(&codex_snapshot(e.clone()), &Run::new("e1", kind, "Go.".into(), chrono::Utc::now())));
    assert_eq!(c.model.as_deref(), Some("gpt-mini"));
    let mut kind = fixtures::scheduled("w1", true);
    if let RunKind::Scheduled { model, .. } = &mut kind {
        *model = Some("haiku".into());
    }
    let c = config_of(&prepare(&codex_snapshot(e), &Run::new("e1", kind, "Go.".into(), chrono::Utc::now())));
    assert_eq!(c.model.as_deref(), Some("gpt-test"), "a Claude model on the schedule falls back to the employee's");
}

#[test]
fn claude_models_are_told_apart() {
    for m in ["opus", "sonnet[1m]", "claude-opus-4-5", "default", "Haiku", "anthropic.claude-v2"] {
        assert!(is_claude_model(m), "{m}");
    }
    for m in ["gpt-5.4", "o4-mini", "local-model"] {
        assert!(!is_claude_model(m), "{m}");
    }
    for m in ["gpt-5.4", "GPT-5.6-luna", "o3", "o4-mini", "codex-mini-latest"] {
        assert!(is_codex_model(m), "{m}");
    }
    for m in ["opus", "claude-opus-4-5", "us.anthropic.claude-sonnet-4-5-v1:0", "my-gateway-model", "opusplan"] {
        assert!(!is_codex_model(m), "{m}");
    }
}

#[test]
fn codexs_model_list_hides_hidden_models_and_puts_the_default_first() {
    let list = json!({ "data": [
        { "id": "gpt-a", "displayName": "GPT A" },
        { "id": "gpt-old", "displayName": "Old", "hidden": true },
        { "id": "gpt-b", "displayName": "GPT B", "isDefault": true },
        { "model": "gpt-c" },
    ] });
    let ids: Vec<_> = parse_models(&list).unwrap().into_iter().map(|m| (m.id, m.name)).collect();
    assert_eq!(ids, vec![("gpt-b".into(), "GPT B".into()), ("gpt-a".into(), "GPT A".into()), ("gpt-c".into(), "gpt-c".into())]);
    assert_eq!(parse_models(&json!({ "data": [] })), None);
}

#[test]
fn a_custom_providers_model_list_offers_only_the_models_it_serves() {
    let list = json!({ "data": [{ "id": "gpt-new", "isDefault": true }, { "id": "gpt-mid" }, { "id": "gpt-old" }] });
    let ids = |served: Option<&[String]>| served_only(parse_models(&list).unwrap(), served).into_iter().map(|m| m.id).collect::<Vec<_>>();
    let serves = |ids: &[&str]| ids.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(ids(Some(&serves(&["gpt-mid", "gpt-new", "image-model"]))), vec!["gpt-new", "gpt-mid"]);
    assert_eq!(ids(None), vec!["gpt-new", "gpt-mid", "gpt-old"], "no list from the provider keeps Codex's");
    assert_eq!(ids(Some(&serves(&["their-own-name"]))), vec!["gpt-new", "gpt-mid", "gpt-old"], "a list naming none of them keeps Codex's");
}

#[test]
fn the_account_is_a_sign_in_or_a_custom_provider() {
    let chatgpt = json!({ "account": { "type": "chatgpt", "email": "ada@example.com", "planType": "plus" } });
    let a = parse_account(Some(&chatgpt), Some(&json!({ "config": {} }))).unwrap();
    assert!(a.signed_in);
    assert_eq!((a.email.as_deref(), a.plan.as_deref(), a.provider), (Some("ada@example.com"), Some("plus"), None));
    let custom = json!({ "config": { "model_provider": "localrouter", "model_providers": { "localrouter": { "name": "Local Router" } } } });
    let a = parse_account(Some(&json!({ "account": null })), Some(&custom)).unwrap();
    assert!(a.signed_in, "a custom provider needs no sign-in");
    assert_eq!(a.provider.as_deref(), Some("Local Router"));
    let out = parse_account(Some(&json!({ "account": null })), Some(&json!({ "config": { "model_provider": "openai" } }))).unwrap();
    assert!(!out.signed_in);
    assert_eq!(parse_account(None, None), None);
}

#[test]
fn only_the_configured_proxy_can_supply_codex_usage() {
    let proxy = "https://example.org/pool";
    let config = |id: &str, url: &str| json!({"config": {
        "model_provider": id, "model_providers": { (id): { "name": "CLIProxy", "base_url": url } }
    }});
    assert!(uses_proxy(&config("router", proxy), proxy));
    assert!(uses_proxy(&config("router", "https://example.org/pool/v1/"), proxy));
    assert!(!uses_proxy(&config("openai", proxy), proxy));
    assert!(!uses_proxy(&config("router", "https://example.org/pool-two/v1"), proxy));
    assert!(!uses_proxy(&config("router", "https://other.example.org/pool/v1"), proxy));
    assert!(!uses_proxy(&config("router", "/v1"), ""));
    assert!(!uses_proxy(&json!({}), proxy));
}

#[test]
fn limits_come_from_the_windows_or_say_why_there_are_none() {
    let read = json!({ "rateLimits": {
        "primary": { "usedPercent": 12.5, "windowDurationMins": 300, "resetsAt": 1_800_000_000 },
        "secondary": { "usedPercent": 3, "windowDurationMins": 10080, "resetsAt": null },
    } });
    let l = parse_limits(Some(Ok(read)), None);
    assert_eq!(l.five_hour.as_ref().map(|w| w.percent), Some(12.5));
    assert_eq!(l.five_hour.unwrap().resets_at.map(|t| t.timestamp()), Some(1_800_000_000));
    assert_eq!(l.seven_day.map(|w| w.percent), Some(3.0));
    assert_eq!(l.note, None);
    let custom = parse_limits(Some(Err("codex account authentication required to read rate limits".into())), Some("Local Router"));
    assert_eq!(custom.note.as_deref(), Some(NO_LIMITS_PROVIDER));
    let failed = parse_limits(Some(Err("boom".into())), None);
    assert_eq!(failed.note.as_deref(), Some("Codex could not read its limits: boom"));
    assert_eq!(parse_limits(None, None).note.as_deref(), Some("Codex did not answer"));
}

#[test]
fn the_newest_plugin_version_is_picked_by_its_numbers() {
    let names: Vec<String> = ["26.987.1", "26.1120.41243", "notes", "26.1120.9"].iter().map(|s| s.to_string()).collect();
    assert_eq!(newest_version(&names).map(String::as_str), Some("26.1120.41243"));
    let mcp = json!({ "mcpServers": { "cua_repl": { "command": "/opt/node_repl", "args": ["--require-browser-access"], "enabled": true } } });
    assert_eq!(cua_server(&mcp).unwrap()["args"][0], "--require-browser-access");
    assert_eq!(cua_server(&json!({ "mcpServers": {} })), None);
}

#[test]
fn codexs_version_is_read_from_its_banner() {
    assert_eq!(parse_version("codex-cli 0.177.4\n").as_deref(), Some("0.177.4"));
    assert_eq!(parse_version("").as_deref(), None);
}

#[test]
fn a_response_is_matched_to_its_request() {
    assert_eq!(response_to(&json!({ "id": 2, "result": { "ok": true } }), 2), Some(Ok(json!({ "ok": true }))));
    assert!(matches!(response_to(&json!({ "id": 2, "error": { "message": "no" } }), 2), Some(Err(e)) if e.contains("no")));
    assert_eq!(response_to(&json!({ "id": 3, "result": {} }), 2), None);
    assert_eq!(response_to(&json!({ "method": "turn/started" }), 2), None);
    let line = request_line(7, "model/list", json!({}));
    assert!(line.ends_with('\n'));
    assert_eq!(serde_json::from_str::<Value>(&line).unwrap()["id"], 7);
}

#[test]
fn old_settings_and_employees_run_on_claude() {
    let s: AppSettings = serde_json::from_str("{}").unwrap();
    assert_eq!((s.harness, s.codex_path.as_deref()), (Harness::Claude, None));
    let mut e = serde_json::to_value(fixtures::employee()).unwrap();
    e.as_object_mut().unwrap().remove("harness");
    let e: Employee = serde_json::from_value(e).unwrap();
    assert_eq!(e.harness, None);
    assert_eq!(harness_for(&e, &s), Harness::Claude);
    let office = AppSettings { harness: Harness::Codex, ..s };
    assert_eq!(harness_for(&e, &office), Harness::Codex, "the office default");
    let own = Employee { harness: Some(Harness::Claude), ..e };
    assert_eq!(harness_for(&own, &office), Harness::Claude, "the employee's own choice wins");
    assert_eq!(serde_json::to_value(Harness::Codex).unwrap(), "codex");
}

#[test]
fn a_codex_handbook_checks_for_tab_access_and_lists_its_skills() {
    let mut s = codex_snapshot(Employee { browser: true, ..fixtures::employee() });
    let h = claude::handbook(&s);
    assert!(h.contains("`cua_repl`") && h.contains("await cua.getState()"), "{h}");
    assert!(h.contains("cua.getTab") && h.contains("background tab"), "{h}");
    assert!(h.contains("browser access host is unavailable") && !h.contains("drives Chrome as an app"), "{h}");
    assert!(h.contains("desktop controls for browser work only when"), "{h}");
    assert!(h.contains("Codex lists them as your skills"), "{h}");
    assert!(!h.contains("list_connected_browsers") && !h.contains("Claude Code loads them"), "{h}");
    assert!(!h.contains("Tell each sub-agent to wait for any helpers it starts"), "Codex's sub-agents leave no helpers working: {h}");
    assert!(
        h.contains("is this turn's to see through: wait for it here") && h.contains("Never end a turn saying work is under way. Only work that will still be running tomorrow is a `check_later`."),
        "nothing wakes a Codex turn once it ends, so it waits for its own work: {h}"
    );
    assert!(!h.contains("unless a helper of yours is still doing it"), "{h}");
    assert!(!h.contains("Claude Code can read"), "Codex has its own rules for commands: {h}");
    s.computer_use = None;
    let missing = claude::handbook(&s);
    assert!(missing.contains("ChatGPT") && missing.contains("browser tools are missing") && !missing.contains("cua.getTab"));
    s.employee.browser = false;
    let off = claude::handbook(&s);
    assert!(off.contains("Browser control is off") && !off.contains("browser tools are missing"));
    let run = Run::new("e1", fixtures::task("Look"), "Go.".into(), chrono::Utc::now());
    assert!(claude::system_prompt(&s, &run).contains("Codex lists them as your skills."));
}

/// A live bridge run's stdout, recorded by hand to the file `CODEX_BRIDGE_LINES` names: every line is one the run loop
/// reads. Run with `cargo test codex::tests::a_recorded_bridge_run -- --ignored`.
#[test]
#[ignore = "reads a recorded live run"]
fn a_recorded_bridge_run_reads_as_stream_json() {
    let path = std::env::var("CODEX_BRIDGE_LINES").expect("CODEX_BRIDGE_LINES names the recording");
    let text = std::fs::read_to_string(path).unwrap();
    let mut results = 0;
    for (i, line) in text.lines().enumerate() {
        let v: Value = serde_json::from_str(line).unwrap_or_else(|e| panic!("line {}: {e}: {line}", i + 1));
        if v["type"] == "codex_ready" || v["omega_frame"] == "ready" { continue; }
        let p = parse_line(line, Path::new(v["cwd"].as_str().unwrap_or("/")));
        let read = !p.events.is_empty() || p.partial || p.outcome.is_some() || p.context.is_some() || p.usage.is_some() || p.replayed.is_some() || p.limited.is_some() || p.throttled;
        assert!(read, "line {} means nothing to the run loop: {line}", i + 1);
        results += usize::from(p.outcome.is_some());
        println!("{:>3} {:<16} {:?}{}{}", i + 1, v["type"].as_str().unwrap_or(""), p.events, p.replayed.map(|r| format!(" replayed={r}")).unwrap_or_default(), p.outcome.map(|o| format!(" result ok={} text={:?}", o.ok, o.text)).unwrap_or_default());
    }
    assert!(results >= 1, "the run ended with a result");
}

#[test]
fn regression_only_the_requested_parent_turn_can_finish() {
    let mut tr = Translator::new(setup());
    let mut notices = vec![started()];
    for (child, turn) in [("one", "a"), ("two", "b"), ("three", "c"), ("nested", "d"), ("thr-1", "old")] {
        notices.push(("turn/started", json!({"threadId":child,"turn":{"id":turn,"rootTurnId":"turn-1"}})));
        notices.push(("item/completed", json!({"threadId":child,"turnId":turn,"item":{"type":"agentMessage","text":"wrong"}})));
        notices.push(("item/completed", json!({"threadId":child,"turnId":turn,"item":{"type":"commandExecution","id":"wrong"}})));
        notices.push(("error", json!({"threadId":child,"turnId":turn,"error":{"message":"wrong"}})));
        notices.push(("turn/completed", json!({"threadId":child,"turn":{"id":turn,"status":"failed"}})));
    }
    notices.push(("item/completed", item(json!({"type":"agentMessage","text":"parent","phase":"final_answer"}))));
    notices.push(("turn/completed", completed("completed", Value::Null)));
    notices.push(("turn/completed", completed("completed", Value::Null)));
    let out = lines(&mut tr, &notices);
    assert_eq!(out.iter().filter(|l| matches!(l, Frame::Finished { .. })).count(), 1);
    assert_eq!(out.iter().filter(|l| matches!(l, Frame::Started { .. })).count(), 1);
    assert!(!events(&out).iter().any(|e| matches!(e, RunEvent::Text { .. } | RunEvent::ToolCall { .. }) && format!("{e:?}").contains("wrong")));
    assert!(outcome(&out).ok && outcome(&out).text == "parent");
}

#[test]
fn regression_commentary_cannot_be_a_successful_answer() {
    let mut tr = Translator::new(setup());
    let comment = |text| ("item/completed", item(json!({"type":"agentMessage","text":text,"phase":"commentary"})));
    let out = lines(
        &mut tr,
        &[started(), comment("I’m using the ada skill."), comment("Warning: a file is missing."), ("turn/completed", completed("completed", Value::Null))],
    );
    assert!(!outcome(&out).ok);
    assert!(!events(&out).iter().any(|e| matches!(e, RunEvent::Text {text} if text.contains("ada skill"))));
    assert!(events(&out).iter().any(|e| matches!(e, RunEvent::Text {text} if text.contains("Warning"))));
}

#[test]
fn regression_retry_has_a_complete_fresh_message_before_resume_is_confirmed() {
    let mut s = codex_snapshot(fixtures::employee());
    s.resume = true;
    let mut run = Run::new("e1", fixtures::task("Review"), "Review draft only.".into(), chrono::Utc::now());
    s.earlier.push(run.clone());
    run.prompt = "Do not publish.".into();
    for restart in [false, true] {
        run.restarted = restart;
        run.limit_retries = u32::from(!restart);
        s.resume = true;
        assert!(prepare(&s, &run).stdin.is_empty());
        let fresh = opening_message(&mut s, &run, false);
        assert!(fresh.contains("Review draft only.") && fresh.contains("Do not publish."));
        assert!(!fresh.contains("carry on with the message above"));
        let resumed = opening_message(&mut s, &run, true);
        assert!(resumed.contains("carry on with the message above") && !resumed.contains("Review draft only."));
    }
}

#[test]
fn child_progress_and_usage_are_separate_from_parent_context() {
    let mut tr = Translator::new(setup());
    let child = |method, mut p: Value| {
        p["threadId"] = json!("child");
        p["turnId"] = json!("ct");
        (method, p)
    };
    let mut end = completed("completed", Value::Null);
    end["turn"]["items"] = json!([{"type":"agentMessage","phase":"final_answer","id":"final","text":"Own answer"}]);
    let out = lines(
        &mut tr,
        &[
            ("mcpServer/startupStatus/updated", json!({"name":"omega","threadId":"thr-1","status":"ready"})),
            ("mcpServer/startupStatus/updated", json!({"name":"child","threadId":"child","status":"failed"})),
            started(),
            ("item/completed", item(json!({"type":"subAgentActivity","kind":"started","agentThreadId":"child","model":"other","agentPath":"/root/demo"}))),
            child("turn/started", json!({"turn":{"id":"ct","rootTurnId":"turn-1"}})),
            child("thread/tokenUsage/updated", usage(500, 200, 80, 100, 40, 5)),
            child("thread/tokenUsage/updated", usage(500, 200, 80, 100, 40, 5)),
            child("item/completed", item(json!({"type":"commandExecution","id":"child-tool","command":"echo x > what-you-own.md"}))),
            child("turn/completed", json!({"turn":{"id":"ct","status":"failed"}})),
            ("thread/tokenUsage/updated", usage(700, 400, 80, 300, 200, 10)),
            ("thread/tokenUsage/updated", usage(700, 400, 80, 300, 200, 10)),
            ("thread/tokenUsage/updated", usage(600, 350, 60, 150, 100, 5)),
            ("turn/completed", end),
        ],
    );
    assert!(matches!(&out[0], Frame::Started { servers, .. } if servers == &[("omega".into(), "connected".into())]));
    assert!(events(&out).iter().any(|e| matches!(e, RunEvent::TaskEnded { outcome: TaskOutcome::Failed, .. })));
    assert!(out.iter().any(|v| matches!(v, Frame::Task { writes, .. } if writes.first().is_some_and(|w| w["name"] == "Bash"))));
    assert_eq!(parsed(&out).iter().filter_map(|p| p.context).collect::<Vec<_>>(), [300]);
    assert_eq!(outcome(&out).text, "Own answer");
    let models = parsed(&out).pop().unwrap().tokens;
    assert!(models.contains(&ModelTokens { model: "other".into(), tokens: 65 }));
    assert!(models.contains(&ModelTokens { model: "gpt-test".into(), tokens: 110 }));
    assert_eq!(outcome(&out).turns, 1);
}

#[test]
fn only_the_mechanical_part_of_commentary_is_internal() {
    let mut tr = Translator::new(setup());
    let out = lines(
        &mut tr,
        &[
            started(),
            ("item/started", item(json!({"type":"agentMessage","id":"p","phase":"commentary"}))),
            ("item/agentMessage/delta", json!({"threadId":"thr-1","turnId":"turn-1","itemId":"p","delta":"Using the ada skill."})),
            ("item/completed", item(json!({"type":"agentMessage","id":"p","phase":"commentary","text":"Using the ada skill. Approval is still needed."}))),
            ("item/completed", item(json!({"type":"agentMessage","id":"f","phase":"final_answer","text":"Using the ada skill."}))),
            ("turn/completed", completed("completed", Value::Null)),
        ],
    );
    assert!(events(&out).contains(&RunEvent::Text { text: "Approval is still needed.".into() }));
    assert!(!events(&out).iter().any(|e| matches!(e, RunEvent::TextDelta { .. })));
    assert_eq!(outcome(&out).text, "Using the ada skill.");
}

#[test]
fn a_gui_launch_uses_the_saved_home_and_an_explicit_switch_wins() {
    let dir = fixtures::temp_dir("codex-home");
    let marker = dir.join("home");
    for profile in ["one", "two"] {
        let path = dir.join(profile);
        std::fs::create_dir(&path).unwrap();
        assert_eq!(resolve_home(&marker, Some(path.clone())), Some(path.clone()));
        assert_eq!(resolve_home(&marker, None), Some(path));
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn role_delivery_is_bound_to_the_employee_file_and_has_a_full_text_fallback() {
    let dir = fixtures::temp_dir("role");
    let mut s = codex_snapshot(fixtures::employee());
    s.employee_dir = dir.clone();
    let r = Run::new("e1", fixtures::task("Review"), "Review.".into(), chrono::Utc::now());
    let c = config_of(&prepare(&s, &r));
    let folder = dir.join("skills/ada");
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("SKILL.md");
    assert!(skills::role_input(&c, &Value::Null).is_err());
    std::fs::write(&path, "All instructions including the last word").unwrap();
    let list = |p: &Path| json!({"data":[{"skills":[{"name":"ada","path":p,"enabled":true}]}]});
    let (_, input) = skills::role_input(&c, &list(Path::new("/elsewhere/ada/SKILL.md"))).unwrap();
    assert!(input["text"].as_str().unwrap().ends_with("last word"));
    let (_, input) = skills::role_input(&c, &list(&path.canonicalize().unwrap())).unwrap();
    assert_eq!(input["type"], "skill");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn recovery_separates_heard_instructions_from_unheard_and_assistant_progress() {
    let mut s = codex_snapshot(fixtures::employee());
    s.run_dir = fixtures::temp_dir("recovery");
    let mut r = Run::new("e1", fixtures::task("Review"), "Review once.".into(), chrono::Utc::now());
    r.restarted = true;
    let log = [
        serde_json::to_string(&Translator::new(setup()).begin("thread", "turn")).unwrap(),
        crate::harness::omega_line(&RunEvent::User { text: "Do not publish.".into(), id: Some("a".into()) }),
        crate::harness::omega_line(&RunEvent::Heard { id: "a".into() }),
        crate::harness::omega_line(&RunEvent::User { text: "Use blue.".into(), id: Some("b".into()) }),
        json!({"type":"assistant","message":{"content":[{"type":"text","text":"<omega-star>Drafted.</omega-star>"}]}}).to_string(),
    ]
    .join("\n");
    std::fs::write(s.run_dir.join("transcript.jsonl"), log).unwrap();
    let msg = opening_message(&mut s, &r, false);
    let (note, user) = msg.split_once("</omega-star>").unwrap();
    assert!(note.contains("Drafted.") && !user.contains("Drafted.") && !msg.contains("Use blue."));
    assert!(user.contains("Review once.") && user.ends_with("Do not publish."));

    // A manager may switch just this employee to Claude while the task is
    // waiting to retry. An acknowledged correction will not be sent again.
    s.harness = Harness::Claude;
    for restart in [true, false] {
        r.restarted = restart;
        r.limit_retries = u32::from(!restart);
        let msg = claude::prepare(&s, &r).stdin;
        assert_eq!(msg.matches("Do not publish.").count(), 1);
        assert!(msg.contains("Review once.") && msg.contains("Drafted.") && !msg.contains("Use blue."));
    }
    std::fs::remove_dir_all(s.run_dir).unwrap();
}
