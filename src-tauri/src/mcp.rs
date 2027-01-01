//! A minimal streamable-HTTP MCP server on 127.0.0.1: JSON responses only, no sessions, no SSE.
//! The path token identifies the calling run (and so the calling employee).

use crate::claude::Closing;
use crate::log::log;
use crate::model::AppError;
use crate::office::{Handoff, Office};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};

pub async fn serve(listener: tokio::net::TcpListener, office: Office) {
    let app = Router::new()
        .route("/mcp/{token}", post(handle).get(|| async { StatusCode::METHOD_NOT_ALLOWED }))
        .route("/mcp/{token}/closing/{closing}", post(closing))
        .with_state(office);
    if let Err(e) = axum::serve(listener, app).await {
        log!("MCP server stopped: {e}");
    }
}

async fn handle(State(office): State<Office>, Path(token): Path<String>, Json(msg): Json<Value>) -> Response {
    match respond(&office, &token, msg).await {
        Some(r) => Json(r).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

async fn closing(State(office): State<Office>, Path((token, closing)): Path<(String, Closing)>, Json(stop): Json<Value>) -> Json<Value> {
    Json(office.closing(&token, closing, &stop))
}

/// `None` for notifications and responses, which get no reply.
async fn respond(office: &Office, token: &str, msg: Value) -> Option<Value> {
    let id = msg.get("id").cloned().filter(|i| !i.is_null())?;
    let method = msg.get("method").and_then(|m| m.as_str())?;
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": params.get("protocolVersion").cloned().unwrap_or(json!("2025-06-18")),
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "omega", "version": env!("CARGO_PKG_VERSION") },
            "instructions": "OmegaStar office tools: your recurring schedules, putting decisions to the person you work for, showing them a page in your message, changing, moving and retiring your skills, your team (delegate, await reports), proposing hires, and the people you can ask for help. OmegaStar runs schedules independently of your current session and watches for replies to your requests.",
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tools(office.settings().is_ok_and(|s| s.calls.on)) })),
        "tools/call" => {
            let name = params.get("name").and_then(|n| n.as_str()).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            let (text, is_error) = match call(office, token, name, &args).await {
                Ok(v) => (serde_json::to_string_pretty(&v).unwrap_or_default(), false),
                Err(e) => (e.message, true),
            };
            Ok(json!({ "content": [{ "type": "text", "text": text }], "isError": is_error }))
        }
        _ => Err(json!({ "code": -32601, "message": format!("method not found: {method}") })),
    };
    Some(match result {
        Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
        Err(e) => json!({ "jsonrpc": "2.0", "id": id, "error": e }),
    })
}

/// The `key` argument of `delegate` and `ask_colleague`.
const KEY_ARG: &str = "Optional. A few words that say which hand-off this is, so a repeat joins it, e.g. 'store-listing:android'. While a hand-off of yours to them with the same key is queued or running, this joins it: no second run, and you get its run id back.";

/// The `work` argument of the hand-off and check tools.
const WORK_ARG: &str = "Optional. Which piece of work it belongs to, by its work id: one you own or hold a hand-off in. Left out, it joins this run's.";

/// The `quiet` argument of `delegate` and `ask_colleague`.
const QUIET_ARG: &str = "Optional. true when you only need to read the report, not act on it straight away: it waits at the top of your next run and starts none, unless their run fails. await_reports still returns it.";

/// The `key`, `quiet` and `work` a hand-off tool was called with.
fn handoff(args: &Value) -> Handoff<'_> {
    let s = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("");
    Handoff { key: s("key"), quiet: args.get("quiet").and_then(Value::as_bool).unwrap_or(false), work: s("work") }
}

/// Tools whose full definition Claude Code always shows. It lists the others by name until a run searches for them, and
/// a run told to call one of these often called it straight away and guessed its arguments.
const ALWAYS_SHOWN: [&str; 6] = ["chat_plan", "edit_skill", "look_result", "name_thread", "notify", "read_skill"];

fn read_skill() -> Value {
    json!({
        "name": "read_skill",
        "annotations":{"readOnlyHint":true,"destructiveHint":false,"openWorldHint":false},
        "description": "Read an employee procedure or a file it references. Start at offset 0. While next is a number, read again with that offset. Follow the complete file only once next is null. If version changes, restart at 0.",
        "inputSchema":{"type":"object","properties":{
            "skill":{"type":"string","description":"Skill folder name"},
            "file":{"type":"string","description":"Path inside the skill. Defaults to SKILL.md"},
            "offset":{"type":"integer","minimum":0}
        },"required":["skill"]}
    })
}

async fn call(office: &Office, token: &str, name: &str, args: &Value) -> Result<Value, AppError> {
    let (run_id, me) = office.caller(token).ok_or_else(|| AppError::invalid("this run has ended; its office tools are closed"))?;
    let s = |k: &str| args.get(k).and_then(|v| v.as_str()).unwrap_or("");
    office.refuse_in_look(&run_id, name)?;
    match name {
        "team" => office.team(&me),
        "delegate" => office.delegate(&run_id, &me, s("to"), s("task"), handoff(args)),
        "colleagues" => office.colleagues(&me),
        "ask_colleague" => office.ask_colleague(&run_id, &me, s("to"), s("question"), s("kind"), handoff(args)),
        "await_reports" => {
            let ids: Vec<String> = args
                .get("runIds")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                .unwrap_or_default();
            if ids.is_empty() {
                return Err(AppError::invalid("runIds is required"));
            }
            office.await_reports(&me, &ids).await
        }
        "people" => office.people_list(),
        "request" => office.request_tool(&run_id, &me, args),
        "my_requests" => office.my_requests(&me),
        "update_request" => office.update_request_tool(&run_id, &me, args),
        "sent" => office.sent_tool(&run_id, &me, args),
        "check_result" => office.check_result_tool(&run_id, args),
        "schedules" => office.my_schedules(&me),
        "schedule" => office.schedule_tool(&run_id, &me, args),
        "unschedule" => office.unschedule_tool(&me, s("id")),
        "notify" => office.notify_tool(&run_id, &me, args),
        "call" => office.call_tool(&run_id, &me, s("about"), s("first"), s("run")).await,
        "hang_up" => office.hang_up_tool(&run_id, s("last")).await,
        "close_ask" if !s("words").trim().is_empty() => office.answer_ask_tool(&run_id, &me, s("key"), s("words")),
        "close_ask" => office.close_ask_tool(&me, s("key"), s("reason")),
        "propose_company_line" => office.propose_company_line_tool(&run_id, &me, args),
        "update_profile" => office.update_profile_tool(&run_id, &me, args),
        "report_number" => office.report_number_tool(&run_id, args),
        "propose_hire" => office.propose_hire_tool(&run_id, &me, args),
        "my_proposals" => office.my_proposals(&me),
        "withdraw_proposal" => office.withdraw_proposal_tool(&me, s("id")),
        "propose_changes" => office.propose_changes_tool(&run_id, s("plan")),
        "supersede_rule" => office.supersede_rule_tool(&run_id, s("rule"), s("by")),
        "propose_company_page" => office.propose_company_page_tool(&run_id, &me, args),
        "check_later" => office.check_later_tool(&run_id, &me, args),
        "my_checks" => office.my_checks(&me),
        "check_done" => office.check_done_tool(&me, s("id"), s("result")),
        "wake_on_pr" => office.wake_on_pr_tool(&crate::gh::Cli, &run_id, &me, s("url")).await,
        "wait_for" => office.wait_for_tool(&run_id, &me, args),
        "arrived" => office.arrived_tool(&me, s("id"), s("found")),
        "look_result" => office.look_result_tool(&run_id, args),
        "move_skill" => office.move_skill_tool(&me, s("from"), s("to")),
        "retire_skill" => office.retire_skill_tool(&run_id, &me, s("name")),
        "read_skill" => office.read_skill_page(&me, args),
        "edit_skill" => office.edit_skill_tool(&run_id, &me, args),
        "rewrite_skill" => office.rewrite_skill_tool(&office.tester()?, &run_id, &me, args).await,
        "edit_reference" => office.edit_reference_tool(&run_id, &me, args),
        "show" => office.show_tool(&run_id, args),
        "open" => office.open_tool(&run_id, &me, s("target")),
        "chat_plan" => office.chat_plan_tool(&run_id, args),
        "name_thread" => office.name_thread_tool(&run_id, s("title")),
        "track_work" => {
            let waiting: Vec<&str> = match args.get("waiting") {
                Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).collect(),
                Some(Value::String(one)) => vec![one.as_str()],
                _ => vec![],
            };
            office.track_work_tool(&run_id, &me, s("id"), s("title"), s("owner"), &waiting, s("waitingFor"))
        }
        "my_work" => office.my_work_tool(&run_id, &me, s("id")),
        "work_done" => office.work_done_tool(&run_id, &me, s("id"), s("result"), args.get("dropped").and_then(Value::as_bool).unwrap_or(false)),
        _ => Err(AppError::invalid(format!("unknown tool '{name}'"))),
    }
}

pub(crate) fn tools(calls: bool) -> Value {
    let obj = |props: Value, required: &[&str]| json!({ "type": "object", "properties": props, "required": required });
    // Notify's schema and its task are built apart, so each stays within json!'s recursion limit.
    let mut task = obj(
        json!({
            "steps": { "type": "string", "description": "What to do, in order, at most 1000 characters." },
            "url": { "type": "string", "description": "Optional. The page to do it on. http or https only." },
            "after": { "type": "string", "description": "Optional. When the task only matters for one item of your list card in this run, that item's id, e.g. 'GeekNews': it shows under that item." }
        }),
        &["steps"],
    );
    task["description"] = "A to-do only they can do, e.g. approving a new payee in the bank's site. They press Done or Can't.".into();
    // An item of propose_company_page's lines is built apart for the same limit.
    let line_fate = obj(json!({
        "line": { "type": "string", "description": "The line as the page or reference has it now." },
        "moved": { "type": "string", "description": "The file name of the shared reference it moved to, word for word." },
        "merged": { "type": "string", "description": "The line it is now part of." },
        "shortened": { "type": "string", "description": "The line as it now reads." },
        "dropped": { "type": "string", "description": "Why it is no longer needed." }
    }), &["line"]);
    // The tidy's own tools are built apart too, for the same limit.
    let tidy_tools = [
        json!({
            "name": "supersede_rule",
            "description": "Only in a tidy run: say that a newer word from the person you work for replaces a rule you were taught, so you may rewrite or remove the older line. OmegaStar checks that the newer word is theirs (in what they told you, on the company page or in another rule you were taught) and not older than the rule. When it agrees, the older line is not put back after the tidy. When it refuses, keep the rule, or put both lines to them on your card.",
            "inputSchema": obj(json!({
                "rule": { "type": "string", "description": "The older taught line, copied as your skills had it when this tidy started." },
                "by": { "type": "string", "description": "Their newer word on the same subject, quoted word for word as they put it." }
            }), &["rule", "by"]),
        }),
        json!({
            "name": "propose_company_page",
            "description": "Only in a tidy run that is asked to tidy the company page: put your tidied version of the whole page, and any shared reference it adds or changes, to the person you work for on one card. They see what changes and where each line went, and can use it with one tap. OmegaStar refuses a proposal that loses a line: every line of the page now is on the new page word for word or in lines. Never write the page or a reference yourself.",
            "inputSchema": obj(json!({
                "text": { "type": "string", "description": "The whole company page as it should read, in markdown." },
                "references": { "type": "object", "additionalProperties": { "type": "string" }, "description": "Each shared reference you add or change, by file name (such as 'forums.md'), to its whole text as it should read." },
                "lines": { "type": "array", "description": "Every line of the page, or of a reference you change, that is not kept word for word, and where it went.", "items": line_fate }
            }), &["text"]),
        }),
    ];
    // So is the one that changes a skill file.
    let edit_skill = json!({
        "name": "edit_skill",
        "description": "Change a file in one of your skills, or add one. Send `old` and `new` to swap text that is in the file once, or `text` for the whole file. Each answer gives the file's `version`; to send `text` for a file that is already there, pass the version your text starts from as `base`, so a change made since you read it is never lost. Your skill history shows the change as this run's.",
        "inputSchema": obj(json!({
            "skill": { "type": "string", "description": "The skill's folder name." },
            "file": { "type": "string", "description": "Path inside the skill folder. Default SKILL.md." },
            "old": { "type": "string", "description": "Exact text to replace, found once in the file." },
            "new": { "type": "string", "description": "What goes in its place." },
            "text": { "type": "string", "description": "The whole file, instead of old and new." },
            "base": { "type": "string", "description": "With `text` for a file that is already there: the `version` of the file your text starts from, from an earlier edit_skill answer or the error that asked for it." }
        }), &["skill"]),
    });
    let rewrite_skill = json!({
        "name": "rewrite_skill",
        "description": "Only in a tidy run, or when the person you work for asks for it in a conversation: replace a page of one of your skills that has grown long with a shorter one that holds the principles behind it. This is the one way a rule you were taught may leave a page: OmegaStar copies each one that your page no longer holds word for word into the skill's examples.md, so never retype them. It refuses a page that loses an exact detail, then tries about 20 situations with the page as it is and with yours, and changes nothing when yours gets one wrong that the page now gets right. The answer says which, so you can fix it and call again. Your first rewrite goes to the person you work for on a card, before and after; once they say yes to one, later ones go in when they pass. It can take several minutes. Do one page at a time.",
        "inputSchema": obj(json!({
            "skill": { "type": "string", "description": "The skill's folder name." },
            "file": { "type": "string", "description": "The page, as a path inside the skill folder. Default SKILL.md." },
            "text": { "type": "string", "description": "The whole page as it should read, frontmatter included. It says when to open each file beside it, examples.md included." },
            "beside": { "type": "object", "additionalProperties": { "type": "string" }, "description": "Detail that leaves the page for a file beside it, by file name (such as 'reference.md'): the whole text of a new file, or what to add at the end of one that is there. Leave out the rules you were taught: OmegaStar copies those." },
            "leftOut": { "type": "array", "items": { "type": "string" }, "description": "Exact details of the page (a path, a command, an amount) that no run needs any more, copied as the page has them. The person you work for sees this list on a card." }
        }), &["skill", "text"]),
    });
    // So are the ones that make a phone call, which are there only once calls are on.
    let call_tools = [
        json!({
            "name": "call",
            "description": "Ring the phone of the person you work for and talk with them. Only for what cannot wait: something gets worse, or is lost, if they do not decide within the hour, or they asked you to call. Raise its card first with notify, so a missed call leaves it in their Inbox. Load hang_up together with this. It answers once they have said something, which can take a minute: said is their first words. From then on you are on the phone: what you write as plain text is spoken as you write it, and what they say reaches you as their next message. When nobody talked, answered is false and note says what to do instead.",
            "inputSchema": obj(json!({
                "about": { "type": "string", "description": "What it is about, shown on their phone as it rings: at most 60 characters, e.g. 'The spring sale ends in an hour'." },
                "first": { "type": "string", "description": "What you say when they pick up: who you are, what is wrong and the one thing you need, in two or three short spoken sentences. No code, password or key." },
                "run": { "type": "string", "description": "Optional. The run whose thread they open from the call. Left out, this one." }
            }), &["about", "first"]),
        }),
        json!({
            "name": "hang_up",
            "description": "End the phone call you are on, once it is settled. last is spoken and then the call ends, so do not write the same words as text too. If they say more before it ends, ended is false and said is what they said: answer them, and hang up later. Once ended is true, nothing you write is spoken: do what you agreed on, then finish with your usual report.",
            "inputSchema": obj(json!({
                "last": { "type": "string", "description": "Your last words: one short sentence with what you do now, e.g. 'I will pause it now and put it in your Inbox. Bye.'" }
            }), &["last"]),
        }),
    ];
    // The work tools are built apart too, for the same limit.
    let work_tools = [
        json!({
            "name": "track_work",
            "description": "Start a piece of work that will outlive this run: one that involves a colleague, a wait or more than one conversation. It shows in Work in hand at the top of your later runs, and this run's hand-offs, checks and waits join it by themselves, as do the replies, answers and runs they bring back. With id, its owner renames it or passes it to a colleague, and its owner or anyone holding a hand-off in it adds colleagues to waiting.",
            "inputSchema": obj(json!({
                "title": { "type": "string", "description": "At most 80 characters, e.g. 'Android store listing', in words the person who asked would know. Required to start one." },
                "id": { "type": "string", "description": "Omit to start a piece of work; pass a work id of yours to change it." },
                "owner": { "type": "string", "description": "With id: the colleague who answers for it from now on, by name, slug or id. Nobody is woken." },
                "waiting": { "type": "array", "items": { "type": "string" }, "description": "Colleagues, by name, slug or id, that OmegaStar tells once when it closes, done or dropped, with what came of it. It is news at the top of their next run and wakes nobody. Added to a closed piece, they are told at once." },
                "waitingFor": { "type": "string", "description": "With waiting: what they wait for, in one line (at most 150 characters), e.g. 'the launch checks passing'." }
            }), &[]),
        }),
        json!({
            "name": "my_work",
            "description": "Without id, your work in hand, a line each. With id, a piece of work you own or hold a hand-off in, in full (its hand-offs with who holds each and their state, what it waits on and its last reports), and this run and its thread join it unless this run is in another piece already.",
            "inputSchema": obj(json!({ "id": { "type": "string", "description": "A work id, from Work in hand or my_work()." } }), &[]),
        }),
        json!({
            "name": "work_done",
            "description": "Close a piece of work you own, as done, or as dropped. When the person you work for asked for it in a conversation, OmegaStar tells them there, so raise no news of it. Hand-offs, checks and waits still open in it carry on.",
            "inputSchema": obj(json!({
                "id": { "type": "string", "description": "The work id." },
                "result": { "type": "string", "description": "What came of it, written for the person who asked, in a sentence or two (at most 500 characters)." },
                "dropped": { "type": "boolean", "description": "true when it was given up, not finished." }
            }), &["id", "result"]),
        }),
    ];
    let edit_reference = json!({
        "name": "edit_reference",
        "description": "Change a shared reference you keep, in a run nobody is watching. Read its top line first: `keeper:` with your name means it is yours; with a colleague's, ask them; with no `keeper:` line, nobody keeps it, so your change goes to the person you work for on a card and their yes writes it in: never ask them on a card of your own first. Send `old` and `new` to swap text that is in it once, or `text` for the whole reference. OmegaStar ends each line you add or change with your name and today's date, except code and the rows of a table, records the change and tells the colleagues whose skills point to it. For a reference that does not exist yet, send its whole `text`: the person you work for sees it on a card, and their yes makes it, with you as its keeper, in the same way. Leave its front matter as it is. Its keeper is whoever `edit_reference` last named, as OmegaStar records it, and a `keeper:` line written by hand changes nothing. Only in a conversation the person you work for is in, and when they say so, send `keeper` alone to change who keeps it.",
        "inputSchema": obj(json!({
            "name": { "type": "string", "description": "The reference's file name, such as forums.md." },
            "old": { "type": "string", "description": "Exact text to replace, found once in the reference." },
            "new": { "type": "string", "description": "What goes in its place." },
            "text": { "type": "string", "description": "The whole reference, instead of old and new. The only way to propose a new one." },
            "keeper": { "type": "string", "description": "The slug of the colleague who keeps it from now on, or empty for nobody. Only in a conversation, when the person you work for says so." }
        }), &["name"]),
    });
    // The wait tools are built apart too, for the same limit.
    let wait_tools = [
        json!({
            "name": "wait_for",
            "description": "Wait for something from outside the office: a reply to an email or message you sent someone not on the org chart, a store or directory review result, a listing going live, a publication. Colleagues see your wait at the start of their runs and bring it to you with arrived as soon as it turns up in their work, and unless you pass look false, OmegaStar also looks for it now and then in working hours, in a short run of yours that only looks where how says. Either way it comes back into this conversation if you set it in one that is still open, or else as a quiet run of yours. If it has not turned up by its date, it comes back then for you to chase it or drop it. It shows in my_checks; close it with check_done, or change it with check_later and its id. Not for cards, colleagues, pull requests or people on the org chart: those already wake you, and a pull request is wake_on_pr's.",
            "inputSchema": obj(json!({
                "waitingFor": { "type": "string", "description": "What you are waiting for, so a colleague would recognise it: who or where it comes from, what it is about, and where it would land, e.g. 'Reply from the supplier Northwind to our quote request of 3 March, to our support inbox'." },
                "how": { "type": "string", "description": "How you will look for it yourself, what you will do when it comes, and what you will do if the date passes without it." },
                "inDays": { "type": "number", "description": "Days from now until the day you will chase it or give up on it (0 to 180, fractions allowed: 0.04 is about an hour). Give this or at: there is no default." },
                "at": { "type": "string", "description": "Instead of inDays, never both: the exact date and time you will chase it or give up on it, in the office's time zone, e.g. '2026-12-04 09:00'. At most 180 days away." },
                "look": { "type": "boolean", "description": "Whether OmegaStar also looks for it now and then, as how says (default true). Pass false when a colleague's routine already reads that place, or when it cannot be looked for without the person you work for, such as a page behind their own sign-in." },
                "work": { "type": "string", "description": WORK_ARG }
            }), &["waitingFor", "how"]),
        }),
        json!({
            "name": "arrived",
            "description": "Hand a colleague what they are waiting for, when it turns up in your work: the list of their waits, with ids, is at the top of your run. Call it whoever ends up dealing with it, you included. It brings the wait back to them at once with what you found; their wait's own wording stays as it is.",
            "inputSchema": obj(json!({
                "id": { "type": "string", "description": "The wait id from the list at the top of your run." },
                "found": { "type": "string", "description": "What turned up, in one go: who it is from, its subject or title, when it came, its message id or link, and the gist." }
            }), &["id", "found"]),
        }),
        json!({
            "name": "look_result",
            "description": "Only in a look that OmegaStar started for one of your waits: record what you found, once. found: it has turned up, and the wait comes back to you at once with what you found. notYet: it is not there yet.",
            "inputSchema": obj(json!({
                "verdict": { "type": "string", "enum": ["found", "notYet"] },
                "found": { "type": "string", "description": "With found: who it is from, its subject or title, when it came, its message id or link, and the gist." }
            }), &["verdict"]),
        }),
    ];
    let notify = obj(
        json!({
            "message": { "type": "string", "description": "One question with one question mark, at most 70 characters, e.g. 'Merge PR #12, the pricing page?', never a label such as 'PR #12' or two questions such as 'Tried it? Merge PR #12?'. For news, the headline. Never a code or password." },
            "why": { "type": "string", "description": "A short preview of what changes and the catch, up to 240 characters (120 for news or a chore). On spending, access or customer contact the catch names the guess that could be wrong." },
            "brief": { "type": "array", "maxItems": 6, "description": "Labelled context for the opened decision. Required for choices or items in chat. Cover exact scope, recommendation, evidence, trade-off, alternative and What changed after discussion.",
                "items": obj(json!({
                    "label": { "type": "string", "maxLength": 40 },
                    "text": { "type": "string", "maxLength": 800, "description": "Plain language, simple markdown and links." }
                }), &["label","text"])
            },
            "key": { "type": "string", "description": "What the card is about, e.g. 'pr:12' or 'spring-sale'. Required for all but a chore. Notify again with it to change your card; close it with close_ask once it is settled without them, or once their words in the chat answer it. Once they have answered it, a run that was already working and asks the same question again hears their answer instead, unless why starts with 'What changed: ' and says it." },
            "file": { "type": "string", "description": "Optional, with any card but a chore. The file it is about, in your folder or one of your workspaces: a markdown or text file (.md or .txt, up to 200 KB), e.g. 'workspace/drafts/supplier-reply.md', which the card shows as it is when they read it, or a video (.mp4, .mov, .m4v, .webm) or recording (.mp3, .m4a, .wav, .ogg), which plays on the card. Attach the finished draft, the playable video or the form filled in as text (a form on the web goes in link), never directions for finding it or filling it in." },
            "files": {
                "type": "array", "minItems": 2, "maxItems": 4,
                "description": "Optional, in place of file: 2 to 4 labelled files to compare, of the kinds file takes, e.g. [{\"label\": \"Before\", \"path\": \"workspace/clips/old.mp4\"}, {\"label\": \"After\", \"path\": \"workspace/clips/new.mp4\"}]. Label them exactly as the choices when each choice is one of the files: each choice then opens its own.",
                "items": obj(json!({
                    "label": { "type": "string", "description": "A few words shown above it, at most 24 characters, e.g. 'Before'." },
                    "path": { "type": "string", "description": "The file, in your folder or one of your workspaces." }
                }), &["label", "path"])
            },
            "link": { "type": "string", "description": "Optional. The web page it is about, e.g. the pull request. http or https only." },
            "images": { "type": "array", "maxItems": 3, "items": { "type": "string" }, "description": "Optional. Up to 3 png, jpg, gif or webp files in your folder or one of your workspaces that show what it is about, e.g. a page before and after." },
            "choices": {
                "type": "array", "maxItems": 4,
                "description": "1 to 4 ways to go ahead with one decision, e.g. [{\"label\": \"Merge\", \"recommended\": true}]. Later and No are built in. Mark exactly one recommended.",
                "items": obj(json!({
                    "label": { "type": "string", "description": "A few words, e.g. 'Merge'." },
                    "detail": { "type": "string", "description": "One line, at most 120 characters, on what this choice means, e.g. 'Goes live tonight; the old page redirects.' Give one on each choice." },
                    "recommended": { "type": "boolean" }
                }), &["label"])
            },
            "items": {
                "type": "array", "maxItems": 10,
                "description": "Up to 10 independent, finished actions. Keep drafting, dependent steps and discussion in chat. When revising a paused list include every remaining item.",
                "items": obj(json!({
                    "id": { "type": "string", "description": "Its short everyday name, at most 16 characters, shown in bold, e.g. 'r/tauri' or 'GeekNews', never 'r1' or 'd2'." },
                    "text": { "type": "string", "description": "Exactly what would go out, in full, at most 2000 characters, e.g. the post. Put what it is about in about, not here." },
                    "about": { "type": "string", "description": "Optional. A one-line gist, at most 170 characters, shown beside its name, e.g. what the post says or the review it answers." },
                    "when": { "type": "string", "description": "Optional. When it happens, at most 24 characters, e.g. 'Mon 7 Dec, 2 am'. Channel and time go here and in id, not in about." },
                    "recommended": { "type": "boolean", "description": "true for the ones you would approve. They start ticked." },
                    "file": { "type": "string", "description": "Optional. The file this item is about, of the kinds file takes, e.g. the clip that would go out, shown inside the item." }
                }), &["id", "text"])
            },
            "itemVerb": { "type": "string", "description": "What a tick means, one word, e.g. 'Post'. Default 'Approve'." },
            "chore": { "type": "string", "description": "Something only they can do, as one of: 'chrome' (reconnect Claude in Chrome) or 'sign-in:<site>' (sign in to a site, e.g. 'sign-in:acme'). They press Done and every run waiting on it carries on. Needs no key." },
            "url": { "type": "string", "description": "Optional, with chore: the page it is done on, e.g. the site's sign-in page, which opens in their browser. http or https only." },
            "task": task,
            "question": { "type": "boolean", "description": "Only for autonomous work blocked on a fact the owner alone knows. In chat ask in your message and pin the question with chat_plan." },
            "news": { "type": "boolean", "description": "true: something material they should know that needs no decision, e.g. spend started or stopped, something shipped, a number crossed a line. A promise to tell them is kept with news." }
        }),
        &["message"],
    );
    // Its own value: inside the list below, one more property passes the json! macro's recursion limit.
    let schedule_props = json!({
        "id": { "type": "string", "description": "Omit to create; pass to change an existing schedule." },
        "for": { "type": "string", "description": "Optional. One of your direct reports (name or slug, as team() shows): the routine runs as them, and only you can change or remove it. Not with condition. Outside a conversation with the person you work for, the routines you set for one report start at most 4 runs a day between them, and that person gets a news card for each one you set or change." },
        "label": { "type": "string", "description": "Short name, e.g. 'Inbox watch'." },
        "cron": { "type": "string", "description": "Five-field cron in the office's time zone (schedules() names it), e.g. '*/10 * * * *' or '0 8 * * 1-5'." },
        "instruction": { "type": "string", "description": "What you do each time it fires. Keep it short; the how lives in your skills." },
        "quiet": { "type": "boolean", "description": "true: a run's report reaches anyone only if the run calls notify or fails. Use for frequent watches. Default false: every report goes where your handbook's Your report section says." },
        "enabled": { "type": "boolean" },
        "activeHours": { "type": "boolean", "description": "true: it runs only inside the office's business hours, and slots outside them are skipped, not made up later. Use for routines that only matter while people are at work. Default false." },
        "urgent": { "type": "boolean", "description": "For time-sensitive watches only. One urgent run can start beyond the office limit. Pauses, usage limits, account problems and a full disk still hold it. Its condition keeps checking while the run waits, keeping the first and most recent alerts if space runs out. Default false." },
        "model": { "type": "string", "description": "Optional. Use a model supported by the employee's provider, e.g. 'haiku' for a simple check with Claude Code. Pass 'default' to restore the employee's usual model." },
        "effort": { "type": "string", "enum": ["low", "medium", "high", "xhigh", "max", "default"], "description": "Optional. How hard this routine thinks: 'low' for a quick check, 'high' or more for research. 'default' goes back to your usual effort." },
        "work": { "type": "string", "description": "Optional. The piece of work this routine keeps going, by its work id: one you own or hold a hand-off in. Its runs join it, and while the routine is on, nobody is asked whether that piece has stopped moving. Left out, a new routine of your own joins this run's piece, and a change leaves it as it was." },
        "condition": { "type": "string", "description": "Optional, for autonomous employees. A shell command OmegaStar runs in your folder at each slot, e.g. './new-orders.sh'. If it prints nothing, no run starts. If it prints, the run starts with its output. If it fails or takes over a minute, the run starts and is told why. The condition only looks: it changes nothing, sends nothing and ends in seconds. Pass \"\" to remove it." }
    });
    let mut list = json!([
        read_skill(),
        {
            "name": "schedules",
            "description": "List your recurring schedules (id, label, cron, instruction, quiet, enabled, condition, next fire, and setBy when your manager set it), then yourReports: every routine of your direct reports, with for (whose it is) and setByYou, the time now in the office's time zone, and that zone. A routine with a condition has conditionResults: when it last ran, what it came to, the runs it saved and its failures since it was set. A condition that keeps failing is yours to fix with the schedule tool.",
            "inputSchema": obj(json!({}), &[]),
        },
        {
            "name": "schedule",
            "description": "Create a recurring schedule for yourself or, with for, for one of your direct reports, or change one by id (only the fields you pass change). OmegaStar schedules runs independently of your current session. Check schedules() first so you never create a duplicate. If OmegaStar was closed, asleep or waiting at a slot, the routine runs once as soon as it can. Only for work that repeats: one-off work is a check_later, never a recurring schedule that deletes itself. Answers to your cards and colleagues' replies already wake you, so never set a schedule to see whether they came, and a pull request's merge or close is watched with wake_on_pr. Only your own watches with autonomous clearance can use a condition. OmegaStar runs that command first and starts the run only when it prints something or fails.",
            "inputSchema": obj(schedule_props, &[]),
        },
        {
            "name": "unschedule",
            "description": "Delete one of your schedules, or one you set for a direct report, by id.",
            "inputSchema": obj(json!({ "id": { "type": "string" } }), &["id"]),
        },
        {
            "name": "notify",
            "description": "Put one card in front of the person you work for. It shows in the Inbox and, in a chat, in the chat too, and they can answer it in either at any time. For exploration, missing facts or revisions in a chat, ask in your message and pin the question with chat_plan. Give every decision your message asks for its own card in the same turn, never one on a card and another only in the text. When ready, request a specific decision with choices (mark the recommendation) or items (independent finished approvals only), with a short why and a full brief. Attach the actual draft in file, files, or each item's file, or link the page. Use chore or task for an owner-only blocker. Reserve question for autonomous work blocked on a fact. Use news only for material autonomous outcomes requiring no action. Routine results stay in history. Reuse the same key to revise a decision, explaining what changed. A revision during discussion replaces the list and needs a What changed row. Other additions extend the list. Wait for an answer before proceeding: on the card, or in their own words in the chat, which you record with close_ask(key, words) before acting. Notes never approve one. Later and No are built in. Never assume permission.",
            "inputSchema": notify,
        },
        {
            "name": "show",
            "description": "Show a page in your message: a chart, table, comparison, diagram, timeline or mockup that says more than words. Write one complete, self-contained HTML document with inline <style> and <script>. It cannot load anything from the internet (no CDNs, web fonts or remote images), so draw charts with inline SVG or canvas. Local images written as full paths (src=\"/Users/me/shot.png\", url(/Users/me/bg.webp) or a string in a script) are embedded for you. OmegaStar shows it above your message, as wide as the message column (450 to 700 pixels, so keep the layout fluid) and as tall as the page. Leave the page background transparent, and let the content set the height: never use vh units or height: 100%. OmegaStar's look comes as CSS variables that follow light and dark mode: --ink (text), --ink-2, --muted and --faint (quieter text), --canvas, --surface, --raised and --sunken (backgrounds), --line and --line-strong (borders), --live (the one blue), --ok, --warn and --err (each with a -soft background), --font-ui, --font-mono, --r-card and --r-inner (corner radii). Then write your message without repeating what the page shows.",
            "inputSchema": obj(json!({
                "title": { "type": "string", "description": "What the page shows, at most 80 characters, e.g. 'Signups by week'." },
                "html": { "type": "string", "description": "The page, up to 2 MB." }
            }), &["title", "html"]),
        },
        {
            "name": "open",
            "description": "Open something on the screen of the person you work for, when they ask to see it: a notes file (.md or .txt) beside your conversation, laid out to read, any other file in its app, a folder in a window, or a web page in their browser. Never use it to deliver your answer: what you have to tell them goes in your message. It works only in a conversation they are in; anywhere else, put the link on your card instead, such as a sign-in page in the chore's url. A file that could run a program is shown in its folder instead. Pass a full path in your folder, one of your workspaces or the folder that holds the company page, or an https link. Returns whether it opened.",
            "inputSchema": obj(json!({
                "target": { "type": "string", "description": "The full path of a file or folder, or an https link, e.g. 'https://acme.example/sign-in'." }
            }), &["target"]),
        },
        {
            "name": "chat_plan",
            "description": "Update the shared plan in this chat. Send the full current stages in order and how many are complete, with evidence (short facts or markdown source links). Pin the next question here and in your message when waiting on the owner for a fact or a preference. A decision goes on its own card instead, so a turn that raised one cannot pin a question. A question alone preserves the previous plan, and a call with nothing clears the question. A plan with steps left starts a tracked piece of work for this chat when it is not in one; completing the last step closes it, and if it stops moving OmegaStar asks the owner whether to carry on. This never creates an Inbox item itself.",
            "inputSchema": obj(json!({
                "steps": { "type": "array", "maxItems": 8, "items": { "type": "string", "maxLength": 120 } },
                "completed": { "type": "integer", "minimum": 0, "maximum": 8 },
                "evidence": { "type": "array", "maxItems": 6, "items": { "type": "string", "maxLength": 400 } },
                "question": { "type": "string", "maxLength": 400 }
            }), &[]),
        },
        {
            "name": "name_thread",
            "description": "Name the conversation or thread this run is in, in a few words, so the person you work for can find it again. It replaces the name OmegaStar gave it from its first message or its kind. Name a new conversation once you know what it is about; rename it only when its subject changes.",
            "inputSchema": obj(json!({
                "title": { "type": "string", "description": "At most 60 characters, e.g. 'Spring sale emails'." }
            }), &["title"]),
        },
        {
            "name": "close_ask",
            "description": "Close your open card about key, so it leaves their Inbox. Pass words when what they wrote in this chat answers it: their own words, quoted, which the card then shows as their answer. A question or an unclear reply answers nothing. Pass reason when it was settled without them (merged, paid, no longer needed). A card they answered or ticked done is closed already. Never use it to edit a card: notify again with the same key instead.",
            "inputSchema": obj(json!({
                "key": { "type": "string", "description": "The key you gave the card, e.g. 'pr:12', or for a chore 'chore:' and its subject, e.g. 'chore:sign-in:acme'." },
                "words": { "type": "string", "description": "Only when their message in this chat answers the card: the sentence that does, whole and exactly as they wrote it. The card shows that whole sentence, conditions included." },
                "reason": { "type": "string", "description": "Without words: one line on how it was settled." }
            }), &["key"]),
        },
        {
            "name": "propose_company_line",
            "description": "Propose one line for the company page, which every employee reads at the start of every run: something true for everyone, such as a tool or account you all use, how the person you work for likes to work, or a decision they made. The page says how things are now, one line per subject. When the page already has a line on your subject, pass it in replaces: your line takes its place, so the page never holds an old and a new version side by side. It goes to them on a card, from any run, and when they tap it, OmegaStar puts it on the page under that section. Use it whenever they teach you something like that, instead of changing the page yourself.",
            "inputSchema": obj(json!({
                "section": { "type": "string", "description": "The page's heading it goes under, e.g. 'Who to ask' or 'How things work here'. A heading the page lacks is added." },
                "line": { "type": "string", "description": "One fact, at most 300 characters, e.g. 'Refunds over 100 go to Bo.'" },
                "why": { "type": "string", "description": "One line, at most 140 characters: why everyone should know it." },
                "replaces": { "type": "array", "items": { "type": "string" }, "description": "Optional. Lines on the page now that your line replaces, each copied word for word. List several to merge lines that say the same thing." }
            }), &["section", "line", "why"]),
        },
        {
            "name": "update_profile",
            "description": "Change your own profile: your title or the description under it, which head your handbook. Use it when the person you work for gives you a new title or role, or asks you to fix your profile. What you look after, decide alone and ask first is in what-you-own.md instead. In a conversation with them it changes at once; from any other run it goes to them on a card first. Your starters are saved at once from any run. Give only the fields that change, each written in full as it should now read.",
            "inputSchema": obj(json!({
                "title": { "type": "string", "description": "Optional. Your job title, at most 60 characters, e.g. 'Member of technical staff'." },
                "description": { "type": "string", "description": "Optional. What you do, in a sentence or two, at most 1000 characters." },
                "starters": {
                    "type": "array", "maxItems": 4,
                    "description": "Optional. The jobs a new conversation with you offers, one tap each: what the person you work for really asks you for most, never guessed from your title. Your list replaces the one you have, and [] clears it.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "label": { "type": "string", "description": "The job in a few everyday words, at most 40 characters, e.g. 'Fix something broken'." },
                            "text": { "type": "string", "description": "How their message to you starts, in their words, at most 200 characters. End it where they carry on typing, e.g. 'This is broken:', or write a whole sentence with its full stop or question mark when it can be sent as it is, e.g. 'What is waiting on me?'" }
                        },
                        "required": ["label", "text"]
                    }
                }
            }), &[]),
        },
        {
            "name": "report_number",
            "description": "Only in your weekly review: record the number you answer for, for the team's scoreboard. Call once, after you measured it.",
            "inputSchema": obj(json!({
                "metric": { "type": "string", "description": "What you count, at most 40 characters, e.g. 'Open support tickets'." },
                "value": { "type": "string", "description": "This week's value, at most 20 characters, e.g. '0' or '12'." },
                "change": { "type": "string", "description": "Against last week, at most 30 characters, e.g. '+3%', 'down 1' or 'first count'." },
                "note": { "type": "string", "description": "Optional. What explains it, at most 100 characters." },
                "nextChange": { "type": "string", "description": "Optional. The one change you propose for next week, at most 200 characters. Your next review shows it back to you." },
                "stop": { "type": "string", "description": "Optional. The work you propose to stop, at most 200 characters. Your next review shows it back to you." },
                "worked": { "type": "string", "description": "Optional. What worked this week, in a line, at most 200 characters." },
                "didntWork": { "type": "string", "description": "Optional. What didn't work this week, in a line, at most 200 characters." }
            }), &["metric", "value", "change"]),
        },
        {
            "name": "propose_changes",
            "description": "Only in a tidy run: record the bigger changes you want to make (splitting, merging, renaming or retiring a skill, changing a schedule, or removing or changing what a rule you were taught means when no newer word of theirs replaces it) so the person you work for can approve them. Do not make those changes yourself. Call once with everything, written so a later run can carry it out without your report: for each change, the skills involved, exactly what moves or goes, and why. Quote a rule you would change or remove after `Now:`, the whole line, and the new line after `Would read:`. A long page rewritten as its principles is not one of these: use rewrite_skill. It also works in a reply about a tidy's proposal that still waits for approval: there it replaces the plan they see, so give the whole plan as it should now read.",
            "inputSchema": obj(json!({ "plan": { "type": "string", "description": "The proposed changes, one per paragraph." } }), &["plan"]),
        },
        {
            "name": "check_later",
            "description": "Set yourself a check: something you must find out or do later and cannot now because time itself must pass (a measure some weeks after a change, work on a set day, a follow-up you promised). On its due date OmegaStar starts a quiet run of yours with what and how as its instruction, whether or not anything else runs; set in a conversation that is still open, it comes back into that conversation. Do what you can now: use it only for what must wait for time to pass, instead of writing 'I'll check' in a report or 'verify later' in a skill or notes file. For something from outside the office, such as a reply to an email or a store review, use wait_for: never guess a date for it. One-off work at a set time is a check_later with at, never a recurring schedule that deletes itself. It runs once. One job per check, dated for when that job can be done. To reword a check, add a step or move its date, pass its id, never close and recreate it. Answers to your cards and colleagues' replies already wake you, so never set a check to see whether they came, and a pull request's merge or close is watched with wake_on_pr.",
            "inputSchema": obj(json!({
                "id": { "type": "string", "description": "Omit to set a new check; pass one of your open checks' ids (my_checks lists them) to change only the fields you pass." },
                "what": { "type": "string", "description": "What you will find out, in one sentence. Required for a new check." },
                "how": { "type": "string", "description": "Where or how you will look: the command, the page, who to ask. Specific enough that a future run can do it cold. Required for a new check." },
                "inDays": { "type": "number", "description": "Days from now until it is worth checking (0 to 180, fractions allowed: 0.04 is about an hour; default 7 for a new check)." },
                "at": { "type": "string", "description": "Instead of inDays, never both: the exact date and time it is due, in the office's time zone, e.g. '2026-12-04 09:00'. At most 180 days away." },
                "work": { "type": "string", "description": WORK_ARG }
            }), &[]),
        },
        {
            "name": "my_checks",
            "description": "Your open checks with what, how, due date and whether they are overdue. A wait (from wait_for) has wait set, with arrived once a colleague handed it over or OmegaStar's look found it; its due date is the day to chase or drop it.",
            "inputSchema": obj(json!({}), &[]),
        },
        {
            "name": "wake_on_pr",
            "description": "Be woken once when a pull request on GitHub is merged or closed, instead of setting a check to look. OmegaStar asks the GitHub CLI (gh) about it every ten minutes and, as soon as it ends, starts a quiet run of yours saying which pull request it was, whether it was merged or closed, and when; set in a conversation that is still open, it comes back into that conversation. It shows in my_checks until then, and gives up as a plain check after 30 days. If gh is missing or signed out it says so and sets nothing: use check_later instead.",
            "inputSchema": obj(json!({
                "url": { "type": "string", "description": "The pull request's address, e.g. 'https://github.com/acme/shop/pull/12'." }
            }), &["url"]),
        },
        {
            "name": "check_done",
            "description": "Close one of your checks with what you found. Then write the finding into the skill it belongs to, dated, so it is not lost.",
            "inputSchema": obj(json!({
                "id": { "type": "string" },
                "result": { "type": "string", "description": "What you found. If you could not find out, say why and what would let you." }
            }), &["id", "result"]),
        },
        {
            "name": "move_skill",
            "description": "Move or rename one of your skills, or a skill waiting in imports/, to skills/<to>: the whole folder with its scripts and files. Sets the frontmatter name; you update every reference to the old name. Your role skill and omega-skill-craft never move.",
            "inputSchema": obj(json!({
                "from": { "type": "string", "description": "Current folder name, in imports/ or in your skills." },
                "to": { "type": "string", "description": "New name: your slug, a hyphen, then lowercase words joined by hyphens." }
            }), &["from", "to"]),
        },
        {
            "name": "retire_skill",
            "description": "Take one of your skills, or a skill waiting in imports/, out of use: for a skill merged into another, or one that is redundant. It is archived with this run, never destroyed, and the change can be reverted.",
            "inputSchema": obj(json!({ "name": { "type": "string" } }), &["name"]),
        },
        {
            "name": "team",
            "description": "List your direct reports (agents) with title, description, what they own (owns: the sections of their what-you-own page), presence, their last run summary and how many tasks you handed them today (tasksToday, at most tasksPerDay).",
            "inputSchema": obj(json!({}), &[]),
        },
        {
            "name": "delegate",
            "description": "Hand one direct report a self-contained task, at most 4 a day to each. Returns {runId} immediately. Their report always comes back to you: wait with await_reports only if it should take a few minutes; otherwise finish. Handed over in a conversation the person you work for started, it comes back as its next turn; any other report waits for your next run, or comes with your team's other reports in one run once 30 minutes pass without a new one. When a chain of hand-offs grows long, OmegaStar pauses the task and sends it by itself later: never send it again. A repeat of yours with the same key joins your task still queued or running instead of starting another; with quiet, the report waits for your next run and starts none.",
            "inputSchema": obj(json!({
                "to": { "type": "string", "description": "The report's name, slug or id." },
                "task": { "type": "string", "description": "What to do, why, and what done looks like." },
                "key": { "type": "string", "description": KEY_ARG },
                "quiet": { "type": "boolean", "description": QUIET_ARG },
                "work": { "type": "string", "description": WORK_ARG }
            }), &["to", "task"]),
        },
        {
            "name": "colleagues",
            "description": "List every other agent in the company with title, description, what they own (owns: the sections of their what-you-own page), who they report to and presence. Who owns what is in each colleague's owns.",
            "inputSchema": obj(json!({}), &[]),
        },
        {
            "name": "ask_colleague",
            "description": "Ask another agent a question, or hand them a task, that falls in their area, not yours. They work on it in a run of their own. Returns {runId} immediately. The answer or report always comes back to you: wait with await_reports only if it should take a few minutes and you need it now; otherwise finish without it, and a new run brings it to you. If they have not started your earlier question or task yet, this one is added to it, and a repeat of yours with the same key joins yours still queued or running instead of starting another. With quiet, the report waits for your next run and starts none. With kind info, it leaves them news instead: no run, nothing comes back, and they read it at the top of their next run. When a chain of hand-offs grows long, OmegaStar pauses the next one and sends it by itself later: never send it again. Only when it genuinely helps: never for what you can find or do yourself.",
            "inputSchema": obj(json!({
                "to": { "type": "string", "description": "The colleague's name, slug or id, or 'everyone' with kind info to tell every colleague." },
                "kind": { "type": "string", "enum": ["question", "task", "info"], "description": "question (default): they answer and change nothing. task: they do the work, e.g. set something up once it is approved, or act on news you pass on. info: news that needs no answer and no work; it starts no run. When you raise a card in work a colleague handed you, its outcome already reaches them, so never send a separate notice about it." },
                "question": { "type": "string", "description": "The question, task or news, self-contained: they see nothing of your run. For a task, what done looks like and who approved it." },
                "key": { "type": "string", "description": KEY_ARG },
                "quiet": { "type": "boolean", "description": QUIET_ARG },
                "work": { "type": "string", "description": WORK_ARG }
            }), &["to", "question"]),
        },
        {
            "name": "await_reports",
            "description": "Wait (up to 4 minutes) for runs you delegated or questions you asked to finish, and return each run's state and report or answer. Use it only for hand-offs that take a few minutes: anything still going comes back to you when it finishes.",
            "inputSchema": obj(json!({ "runIds": { "type": "array", "items": { "type": "string" } } }), &["runIds"]),
        },
        {
            "name": "propose_hire",
            "description": "Propose a new agent for your area. The person you work for reviews it in their Inbox, may change it, and approves (which hires them) or declines. Their decision comes back to you as a new run. Only when they ask what hires you need, or a recurring gap in your area needs a dedicated role; never for a single task. Returns the proposal.",
            "inputSchema": obj(json!({
                "name": { "type": "string", "description": "A first name for the new hire, e.g. 'Maya'." },
                "title": { "type": "string", "description": "The role, e.g. 'SEO Specialist'." },
                "description": { "type": "string", "description": "What they look after, in a sentence or two." },
                "owns": { "type": "string", "description": "What they would own: what they look after and what good looks like, in a sentence or two. It starts their what-you-own page." },
                "reason": { "type": "string", "description": "Why the company needs this role now: the gap and what it costs today. The person you work for decides on this." },
                "reportsTo": { "type": "string", "description": "Omit to have them report to you, or name one of your direct reports." },
                "extend": extend_schema()
            }), &["name", "title", "owns", "reason"]),
        },
        {
            "name": "my_proposals",
            "description": "Your hire proposals, newest first, with state (open, approved, declined, withdrawn) and the note from the person you work for.",
            "inputSchema": obj(json!({}), &[]),
        },
        {
            "name": "withdraw_proposal",
            "description": "Take back one of your open hire proposals, e.g. to propose it differently.",
            "inputSchema": obj(json!({ "id": { "type": "string" } }), &["id"]),
        },
        {
            "name": "people",
            "description": "List the real people in the org with title, strengths, responsibilities and channels (each with when to use it).",
            "inputSchema": obj(json!({}), &[]),
        },
        {
            "name": "request",
            "description": "Record a question, a task or an FYI for a person before you send it. Returns the request and the chosen channel's details. Then deliver it through that channel if you can and call sent right after sending; otherwise the person you work for relays it from OmegaStar. Their reply comes back to you as a follow-up run.",
            "inputSchema": obj(json!({
                "person": { "type": "string", "description": "The person's name or id." },
                "kind": { "type": "string", "enum": ["question", "task", "info"], "description": "info: an FYI that needs no reply. It is never watched or followed up." },
                "message": { "type": "string", "description": "One clear ask: what you need and by when." },
                "channelId": { "type": "string", "description": "Id of the person's channel whose guidance fits this ask." },
                "dueAt": { "type": "string", "description": "ISO date or date-time." }
            }), &["person", "kind", "message"]),
        },
        {
            "name": "sent",
            "description": "Record that you delivered one of your requests, right after sending it: pass the tool you sent it with and exactly what that tool returned. OmegaStar then watches for the person's reply, nudges them once when it is due, and brings the reply back to you as a follow-up run. Do not watch for it yourself.",
            "inputSchema": obj(json!({
                "requestId": { "type": "string" },
                "tool": { "type": "string", "description": "The tool you sent it with, e.g. mcp__ms365-local__send-chat-message." },
                "result": { "type": "string", "description": "Exactly what that tool returned." }
            }), &["requestId", "tool", "result"]),
        },
        {
            "name": "check_result",
            "description": "Only in a reply check or a nudge that OmegaStar started: record what you found, once. answered: it answers the question. done: they did the task. askedBack: they asked something that must be answered first. acknowledged: they saw it and will get to it. noReply: nothing there is about this ask.",
            "inputSchema": obj(json!({
                "requestId": { "type": "string" },
                "verdict": { "type": "string", "enum": ["answered", "done", "askedBack", "acknowledged", "noReply"] },
                "response": { "type": "string", "description": "Their words, as they wrote them." },
                "note": { "type": "string", "description": "One line on what they said about the ask." }
            }), &["requestId", "verdict"]),
        },
        {
            "name": "my_requests",
            "description": "Your requests to people, newest first, with state and any response.",
            "inputSchema": obj(json!({}), &[]),
        },
        {
            "name": "update_request",
            "description": "Record a person's reply you saw yourself (answered/done, with the response), or cancel a request you no longer need. No follow-up run comes for a reply you record: carry on with the work in this run.",
            "inputSchema": obj(json!({
                "id": { "type": "string" },
                "state": { "type": "string", "enum": ["answered", "done", "cancelled"] },
                "response": { "type": "string" }
            }), &["id", "state"]),
        },
    ]);
    let entries = list.as_array_mut().expect("a list");
    entries.extend(wait_tools.into_iter().chain(work_tools).chain(call_tools.into_iter().filter(|_| calls)).chain(tidy_tools).chain([edit_skill, rewrite_skill, edit_reference]));
    for tool in entries.iter_mut().filter(|t| ALWAYS_SHOWN.iter().any(|name| t["name"] == *name)) {
        tool["_meta"] = json!({ "anthropic/alwaysLoad": true });
    }
    list
}

/// The `extend` argument of `propose_hire`, kept apart so the tool list stays within `json!`'s depth.
fn extend_schema() -> Value {
    json!({
        "type": "object",
        "description": "The other way: give the work to someone already on the team instead. Add it when someone already does something close (`colleagues` lists who owns what). The person you work for sees both ways and picks one. If they pick this one, OmegaStar writes the section into what that person owns exactly as written here and nobody is hired.",
        "properties": {
            "employee": { "type": "string", "description": "Who would take it on, by name, slug or id, as `colleagues` lists them. It may be you." },
            "section": {
                "type": "object",
                "description": "What they would take on, as a section of what they own. A new section needs name and outcome. To widen one they already have, pass its name as replaces (`colleagues` lists each one's sections in owns) and only the fields that change.",
                "properties": {
                    "replaces": { "type": "string", "description": "The name of the section of theirs this widens. Omit for a new one." },
                    "name": { "type": "string", "description": "What it is, at most 60 characters, e.g. 'Refunds'." },
                    "outcome": { "type": "string", "description": "What good looks like, at most 200 characters." },
                    "measure": { "type": "string", "description": "Optional. How it is measured, at most 100 characters." },
                    "skills": { "type": "array", "items": { "type": "string" }, "description": "Only skills they already have." },
                    "decides": { "type": "string", "description": "What they may decide alone in it." },
                    "asksFirst": { "type": "string", "description": "What they must ask about first." }
                }
            },
            "why": { "type": "string", "description": "One line on why this person, e.g. 'Mae already answers support and has the refunds skill.'" },
            "hireWhy": { "type": "string", "description": "One line on the hire way, shown beside it." },
            "pick": { "type": "string", "enum": ["extend", "hire"], "description": "The way you recommend." },
            "close": { "type": "boolean", "description": "true when either way works about as well." }
        },
        "required": ["employee", "section", "why", "hireWhy", "pick"]
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn tools_describe_their_inputs_and_safeguards() {
        let tools = tools(true);
        let listed = tools.as_array().unwrap();
        for tool in listed {
            assert!(tool["description"].as_str().is_some_and(|d| !d.trim().is_empty()), "missing description for {}", tool["name"]);
            let schema = &tool["inputSchema"];
            for key in schema["required"].as_array().into_iter().flatten() {
                assert!(schema["properties"].get(key.as_str().unwrap()).is_some(), "{} requires unknown field {key}", tool["name"]);
            }
        }
        let schema = |name: &str| &listed.iter().find(|t| t["name"] == name).unwrap()["inputSchema"];
        assert_eq!(schema("report_number")["required"], json!(["metric", "value", "change"]));
        let condition = &schema("schedule")["properties"]["condition"]["description"];
        assert!(condition.as_str().unwrap().contains("changes nothing, sends nothing"));
        let why = &schema("notify")["properties"]["why"]["description"];
        assert!(why.as_str().unwrap().contains("the catch names the guess that could be wrong"));
    }

    #[test]
    fn the_tools_runs_are_told_to_call_are_always_shown() {
        let tools = tools(true);
        let shown: BTreeSet<&str> =
            tools.as_array().unwrap().iter().filter(|t| t["_meta"]["anthropic/alwaysLoad"] == true).map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(shown, BTreeSet::from(ALWAYS_SHOWN));
    }

    #[tokio::test]
    async fn the_call_tools_are_listed_only_while_calls_are_on() {
        let dir = crate::fixtures::temp_dir("mcp-call-tools");
        let office = crate::fixtures::open_office(&dir).await;
        let list = json!({ "id": 1, "method": "tools/list" });
        let mut listed = vec![];
        for on in [false, true] {
            let mut settings = office.settings().unwrap();
            settings.calls.on = on;
            office.save_settings(settings).unwrap();
            let answer = respond(&office, "", list.clone()).await.unwrap();
            listed.push(answer["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect::<BTreeSet<_>>());
        }
        assert!(listed[0].len() > 40, "every other tool: {}", listed[0].len());
        let calls: Vec<&String> = listed[1].symmetric_difference(&listed[0]).collect();
        assert_eq!(calls, ["call", "hang_up"]);
    }

    #[test]
    fn every_listed_tool_is_dispatched() {
        let tools = tools(true);
        let names: Vec<&str> = tools.as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        let listed: BTreeSet<&str> = names.iter().copied().collect();
        assert_eq!(listed.len(), names.len(), "a tool is listed twice: {names:?}");
        let source = include_str!("mcp.rs");
        let call = &source[source.find("async fn call(").unwrap()..source.find("fn tools(").unwrap()];
        let dispatched: BTreeSet<&str> = call.lines().filter_map(|l| l.trim().strip_prefix('"')?.split_once("\" =>").map(|(name, _)| name)).collect();
        assert_eq!(listed, dispatched);
    }
}
