//! Same assertions against Claude stream-json and actual app-server notification translation.
use super::*;
use crate::codex::translate::{Translator, TurnSetup};
use serde_json::{json, Value};

fn transcript(provider: Harness) -> String {
    let card = json!({"message":"Confirm the totals?", "key":"audit"});
    match provider {
        Harness::Claude => [
            json!({"type":"system","subtype":"init","model":"test","skills":["audit"]}),
            json!({"type":"system","subtype":"task_started","task_type":"local_agent","task_id":"helper"}),
            json!({"type":"result","parent_tool_use_id":"helper","result":"wrong","subtype":"success"}),
            json!({"type":"system","subtype":"task_notification","task_id":"helper","status":"failed"}),
            json!({"type":"assistant","message":{"content":[{"type":"text","text":"I checked the totals."}]}}),
            json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"call","name":"mcp__omega__notify","input":card}]}}),
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"call","content":"Saved"}]}}),
            json!({"type":"assistant","message":{"content":[{"type":"text","text":"Parent report"}]}}),
            json!({"type":"result","subtype":"success","result":"Parent report","num_turns":1,
                "model_usage_since_last_result":{"test":{"inputTokens":11,"outputTokens":3,"costUSD":0.25}}}),
        ]
        .into_iter()
        .map(|v| v.to_string())
        .collect::<Vec<_>>()
        .join("\n"),
        Harness::Codex => {
            let mut tr = Translator::new(TurnSetup { model: "test".into(), skills: vec!["audit".into()], ..Default::default() });
            let mut frames = vec![tr.begin("p", "root")];
            frames.extend(tr.handle("turn/started", &json!({"threadId":"c", "turn":{"id":"helper","rootTurnId":"root"}})));
            frames.extend(tr.handle("item/completed", &json!({"threadId":"c","turnId":"helper","item":{"type":"agentMessage","text":"wrong"}})));
            frames.extend(tr.handle("turn/completed", &json!({"threadId":"c", "turn":{"id":"helper","status":"failed"}})));
            for item in [
                json!({"type":"agentMessage","id":"a","phase":"commentary","text":"Using the audit skill. I checked the totals."}),
                json!({"type":"mcpToolCall","id":"call","server":"omega","tool":"notify","arguments":card,"status":"completed","result":{"content":[{"type":"text","text":"Saved"}]}}),
                json!({"type":"agentMessage","id":"b","phase":"final_answer","text":"Parent report"}),
            ] {
                frames.extend(tr.handle("item/completed", &json!({"threadId":"p","turnId":"root","item":item})));
            }
            let usage = json!({"inputTokens":16,"cachedInputTokens":5,"outputTokens":3});
            frames.extend(tr.handle("thread/tokenUsage/updated", &json!({"threadId":"p","turnId":"root","tokenUsage":{"last":usage,"total":usage}})));
            for _ in 0..2 {
                frames.extend(tr.handle("turn/completed", &json!({"threadId":"p","turn":{"id":"root","status":"completed"}})));
            }
            assert!(tr.failure("late disconnect").update(Path::new(".")).tokens.is_empty());
            frames.into_iter().map(|f| serde_json::to_string(&f).unwrap()).collect::<Vec<_>>().join("\n")
        }
    }
}

#[test]
fn same_parent_result_activity_card_and_accounting_live_and_after_replay() {
    for provider in [Harness::Claude, Harness::Codex] {
        let home = Path::new(".");
        let log = transcript(provider);
        let mut live = Attempt::default();
        let mut events = vec![];
        for line in log.lines() {
            assert!(!live.between_turns());
            let mut update = provider.decode(line, home);
            live.observe(&mut update);
            events.extend(update.events);
        }
        assert_eq!(live.tokens, [ModelTokens { model: "test".into(), tokens: 14 }]);
        assert_eq!(replay(&log, home), events);
        let words: Vec<_> = events.iter().filter_map(|e| if let RunEvent::Text { text } = e { Some(text.as_str()) } else { None }).collect();
        assert_eq!(words, ["I checked the totals.", "Parent report"]);
        assert!(events.iter().any(|e| matches!(e, RunEvent::TaskEnded { outcome: TaskOutcome::Failed, .. })));
        assert_eq!(crate::harness::office_calls(&log, "mcp__omega__notify"), [json!({"message":"Confirm the totals?","key":"audit"})]);
        for result in [live.finish(Some(0), false), transcript_outcome(&log, home)] {
            let result = result.unwrap();
            assert!(result.ok);
            assert_eq!(result.text, "Parent report");
        }
    }
}

#[test]
fn a_result_does_not_cover_later_steering_or_an_unclean_exit() {
    for provider in [Harness::Claude, Harness::Codex] {
        let home = Path::new(".");
        let log = transcript(provider);
        let heard = crate::harness::omega_line(&RunEvent::Heard { id: "u".into() });
        assert!(transcript_outcome(&format!("{log}\n{heard}"), home).is_none());
        for (exit, pending, ack) in [(Some(1), false, false), (None, false, false), (Some(0), true, false), (Some(0), false, true)] {
            let mut attempt = Attempt::default();
            for line in log.lines() {
                attempt.observe(&mut provider.decode(line, home));
            }
            if ack {
                attempt.observe(&mut read_record(&heard, home));
            }
            assert!(!attempt.finish(exit, pending).unwrap().ok);
        }
    }
}

#[test]
fn only_an_unbroken_read_by_one_agent_counts_and_the_body_is_private() {
    let mut tracker = skills::Delivery::default();
    let page = |offset, next: Option<u64>| json!({"skill":"audit","file":"SKILL.md","version":"v1","offset":offset,"next":next,"text":"private"});
    let args = |offset| json!({"skill":"audit","offset":offset});
    assert!(skills::receipt(&args(0), page(0, Some(6000))).is_none());
    assert!(skills::receipt(&args(1), page(0, None)).is_none());
    let first = skills::receipt(&args(0), page(0, Some(7))).unwrap();
    let last = skills::receipt(&args(7), page(7, None)).unwrap();
    assert!(first.get("text").is_none());
    assert!(tracker.received("other", &first).is_none());
    assert!(tracker.received("", &last).is_none());
    for offset in [0, 7] {
        let call = json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"c","name":"mcp__omega__read_skill","input":args(offset)}]}});
        tracker.claude_line(&call.to_string());
        let result = json!({"type":"user","tool_use_result":"private","message":{"content":[{"type":"tool_result","tool_use_id":"c","content":page(offset,(offset==0).then_some(7)).to_string()}]}});
        let (clean, events) = tracker.claude_line(&result.to_string());
        assert!(!clean.unwrap().contains("private"));
        assert_eq!(events.len(), usize::from(offset == 7));
    }
    assert!(tracker.received("", &last).is_none());
}

#[test]
fn discovery_shell_reads_and_failed_invocations_never_prove_delivery() {
    let mut tracker = skills::Delivery::default();
    let own = std::collections::HashSet::from(["audit".into()]);
    let init = Harness::Claude.decode(r#"{"type":"system","subtype":"init","skills":["audit"]}"#, Path::new("."));
    assert!(tracker.observe(&init, "ada").is_some());
    assert!(tracker.observe(&init, "ada").is_none());
    for (tool, error) in [("Bash", false), ("Skill", true), ("Skill", false)] {
        let call = json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"c","name":tool,"input":{"skill":"audit","command":"head skills/audit/SKILL.md >/dev/null"}}]}});
        tracker.claude_line(&call.to_string());
        assert!(tracker.procedures(&own).is_empty());
        let reply = json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"c","is_error":error,"content":"ok"}]}});
        tracker.claude_line(&reply.to_string());
    }
    assert_eq!(tracker.procedures(&own), own);
}

#[test]
fn task_progress_and_failed_calls_are_scoped_to_their_own_attempt() {
    let mut log = vec![];
    for number in 1..=2 {
        log.push(crate::harness::omega_line(&RunEvent::Attempt { number, harness: Harness::Claude, session: "s".into() }));
        log.push(json!({"type":"system","subtype":"task_started","task_type":"local_agent","task_id":"same"}).to_string());
        log.push(json!({"type":"system","subtype":"task_progress","task_id":"same"}).to_string());
        log.push(json!({"type":"assistant","message":{"content":[{"type":"tool_use","name":"notify","id":"same","input":{"n":number}}]}}).to_string());
        log.push(json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"same","is_error": number == 2}]}}).to_string());
    }
    let log = log.join("\n");
    assert_eq!(crate::harness::office_calls(&log, "notify"), [json!({"n":1})]);
    assert_eq!(replay(&log, Path::new(".")).iter().filter(|e| matches!(e, RunEvent::TaskProgress { .. })).count(), 2);
}

#[test]
fn a_transcript_read_as_it_grows_reads_as_the_whole() {
    let attempt = |number| crate::harness::omega_line(&RunEvent::Attempt { number, harness: Harness::Claude, session: "s".into() });
    let said = |text: &str| json!({"type":"assistant","message":{"content":[{"type":"text","text":text}]}}).to_string();
    let progress = |doing: &str| json!({"type":"system","subtype":"task_progress","task_id":"a","description":doing}).to_string();
    let log = [
        attempt(1),
        json!({"type":"system","subtype":"task_started","task_type":"local_agent","task_id":"a"}).to_string(),
        progress("Reading the café menu"),
        said("Reading it now."),
        json!({"type":"user","hook_feedback":{"event":"Stop"}}).to_string(),
        progress("Counting"),
        json!({"type":"result","subtype":"success","is_error":false,"result":"","num_turns":1}).to_string(),
        attempt(2),
        progress("Never started in this attempt"),
        said("Done."),
    ]
    .join("\n");
    let home = Path::new(".");
    let whole = replay(&log, home);
    let (mut grown, mut read) = (vec![], Replay::default());
    for byte in log.bytes() {
        grown.push(byte);
        read.read_on(std::io::Cursor::new(&grown), home).unwrap();
    }
    assert_eq!(read.read_on(std::io::Cursor::new(&grown), home).unwrap(), whole);
    grown.push(b'\n');
    assert_eq!(read.read_on(std::io::Cursor::new(&grown), home).unwrap(), whole, "the end of its last line adds nothing");
    let rewritten = said("Shorter.");
    assert_eq!(read.read_on(std::io::Cursor::new(&rewritten), home).unwrap(), replay(&rewritten, home), "a shorter file is another one");
}

#[test]
fn a_long_transcript_read_in_pieces_on_every_core_keeps_its_order() {
    // One message is longer than a piece, so a piece also ends inside a letter.
    let point = |n: usize| if n == 5_000 { "€".repeat(1 << 20) } else { format!("Point {n}") };
    let said = |n: usize| json!({"type":"assistant","message":{"content":[{"type":"text","text":point(n)}]}}).to_string();
    let log = (0..20_000).map(said).collect::<Vec<_>>().join("\n");
    let points = (0..20_000).map(|n| RunEvent::Text { text: point(n) }).collect::<Vec<_>>();
    assert!(replay(&log, Path::new(".")) == points);
}

#[test]
fn only_a_matching_parent_send_can_fulfil_a_pending_request() {
    let request = json!({"type":"omega","event":{"type":"requested","requestId":"question"}});
    let call = json!({"type":"tool_use","name":"mcp__teams__send-chat-message","id":"send"});
    let sent = json!({"id":"example","chatId":"room","createdDateTime":"2026-01-01T00:00:00Z"});
    let reply = json!({"type":"tool_result","tool_use_id":"send","content":sent.to_string()});
    let capture = |lines: Vec<Value>| {
        let log = lines.iter().map(Value::to_string).collect::<Vec<_>>().join("\n");
        crate::watch::capture(&log, &["question".into()], &[])
    };
    let begin = json!({"omega_frame":"calls","blocks":[call]});
    let end = json!({"omega_frame":"returns","blocks":[reply]});
    assert!(capture(vec![request.clone(), begin.clone(), json!({"type":"omega","event":{"type":"attempt"}}), end.clone()]).is_empty());
    assert!(capture(vec![request.clone(), begin.clone(), json!({"type":"user","parent_tool_use_id":"child","message":{"content":[reply]}})]).is_empty());
    assert_eq!(capture(vec![request, begin, end]).len(), 1);
}

/// What an attempt finds unfinished once it has seen `lines` of Claude stream-json.
fn unfinished_after(lines: &[Value]) -> Vec<String> {
    let mut attempt = Attempt::default();
    for line in lines {
        attempt.observe(&mut Harness::Claude.decode(&line.to_string(), Path::new(".")));
    }
    attempt.take_unfinished()
}

#[test]
fn a_sub_agent_that_finishes_before_the_helpers_it_started_is_unfinished() {
    let listed = |tasks: Value| json!({"type":"system","subtype":"background_tasks_changed","tasks":tasks});
    let panel = json!({"task_id":"a1","task_type":"local_agent","description":"Score the panel"});
    let judge = json!({"task_id":"j1","task_type":"local_agent","description":"Judge one","parent_task_id":"a1"});
    let started = json!({"type":"system","subtype":"task_started","task_id":"a1","tool_use_id":"t1","task_type":"local_agent","description":"Score the panel"});
    let ended = |id: &str| json!({"type":"system","subtype":"task_notification","task_id":id,"status":"completed"});

    // Its end reported, or seen as it leaves the list, while its judge works on.
    assert_eq!(unfinished_after(&[started.clone(), listed(json!([panel, judge])), ended("a1")]), ["Score the panel"]);
    assert_eq!(unfinished_after(&[listed(json!([panel, judge])), listed(json!([judge]))]), ["Score the panel"]);
    // Said once, however many of its helpers outlast it.
    let other = json!({"task_id":"j2","task_type":"local_agent","description":"Judge two","parent_task_id":"a1"});
    assert_eq!(unfinished_after(&[listed(json!([panel, judge, other])), ended("a1"), listed(json!([judge, other])), listed(json!([other]))]), ["Score the panel"]);

    // It waited for what it started, or started nothing: nothing is unfinished.
    assert!(unfinished_after(&[listed(json!([panel, judge])), ended("j1"), listed(json!([panel])), ended("a1"), listed(json!([]))]).is_empty());
    assert!(unfinished_after(&[started, listed(json!([panel])), ended("a1"), listed(json!([]))]).is_empty());
    // A parent never seen working, such as one that is not a background task, is not taken to have ended.
    assert!(unfinished_after(&[listed(json!([judge.clone()])), ended("j1")]).is_empty());

    // Each is taken once, so the run sends the employee back for it once.
    let mut attempt = Attempt::default();
    for line in [listed(json!([panel, judge])), listed(json!([judge])), listed(json!([]))] {
        attempt.observe(&mut Harness::Claude.decode(&line.to_string(), Path::new(".")));
    }
    assert_eq!(attempt.take_unfinished(), ["Score the panel"]);
    assert!(attempt.take_unfinished().is_empty());
}

#[test]
fn both_providers_honor_explicit_cli_paths_without_falling_back() {
    let exe = std::env::current_exe().unwrap();
    let path = format!("  {}  ", exe.display());
    let missing = exe.with_file_name("missing-test-cli");
    for locate in [claude::locate, codex::locate] {
        assert_eq!(locate(Some(&path)).as_ref(), Some(&exe));
        assert_eq!(locate(missing.to_str()), None);
    }
}
