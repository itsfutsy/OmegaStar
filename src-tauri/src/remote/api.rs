//! Phone commands use the same Office methods as their desktop counterparts.

use super::wire;
use crate::error::{AppError, ErrorCode};
use crate::model::{CardReply, ProposalState};
use crate::office::Office;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// The largest sealed frame the relay forwards.
pub const MAX_FRAME: usize = 4 * 1024 * 1024;
/// How many write results are kept for a resent `op`.
const OPS_KEPT: usize = 200;
/// How long a write result is kept for a resent `op`.
const OPS_FOR: Duration = Duration::from_secs(600);

const READS: [&str; 8] = ["inbox", "proposals", "team", "member_image", "thread", "card_file", "card_image", "reply_image"];
const WRITES: [&str; 15] = [
    "start_task", "answer_card", "save_card_file", "save_card_item", "reply_to_run", "approve_blocked", "approve_tidy", "approve_proposal", "decline_proposal", "extend_proposal", "set_archived", "unarchive_runs", "retry_run",
    "backup_now", "archive_alert",
];

/// The room a request came in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Room {
    /// The one-use room of the QR code, where only `pair` is answered.
    Pairing,
    /// The long-term room of a paired phone.
    Paired,
}

/// The session commands, which the connection answers itself (`remote::Actor`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Session {
    Pair,
    PushRegister,
    Unpair,
}

/// What kind of command a request is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Read,
    /// Carries an `op`, so a resent one is answered from the saved result.
    Write,
    Session(Session),
}

/// The remote layer's own error codes, beside the Office's.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteCode {
    /// The command is not in the list.
    NotAllowed,
    BadRequest,
    /// The result would not fit in one sealed frame.
    TooLarge,
}

/// An error code as the phone reads it: the Office's (`ErrorCode`) or the remote layer's.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Code {
    Office(ErrorCode),
    Remote(RemoteCode),
}

/// Why a request failed, in the shape of the desktop's `ApiError`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Failure {
    pub code: Code,
    pub message: String,
}

impl Failure {
    /// A failure with one of the remote layer's codes.
    pub fn remote(code: RemoteCode, message: impl Into<String>) -> Failure {
        Failure { code: Code::Remote(code), message: message.into() }
    }
}

impl From<AppError> for Failure {
    fn from(e: AppError) -> Failure {
        Failure { code: Code::Office(e.code), message: e.message }
    }
}

/// What a request is answered with.
pub type Answer = Result<Value, Failure>;

/// A request from the phone.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub id: u64,
    pub cmd: String,
    pub args: Value,
    pub op: Option<String>,
}

/// The request in an opened frame. `None` when it is not one, or has no `id` to answer to, and is then ignored.
pub fn request(plain: &[u8]) -> Option<Request> {
    let v: Value = serde_json::from_slice(plain).ok()?;
    if v["t"] != "req" {
        return None;
    }
    Some(Request {
        id: v["id"].as_u64()?,
        cmd: v["cmd"].as_str().unwrap_or_default().into(),
        args: v["args"].clone(),
        op: v["op"].as_str().map(String::from),
    })
}

/// What kind of command `cmd` is, if a phone may send it in `room`.
pub fn check(room: Room, cmd: &str) -> Result<Kind, Failure> {
    let kind = match cmd {
        "pair" => Some(Kind::Session(Session::Pair)),
        "push_register" => Some(Kind::Session(Session::PushRegister)),
        "unpair" => Some(Kind::Session(Session::Unpair)),
        c if READS.contains(&c) => Some(Kind::Read),
        c if WRITES.contains(&c) => Some(Kind::Write),
        _ => None,
    };
    match (room, kind) {
        (Room::Pairing, Some(k @ Kind::Session(Session::Pair))) => Ok(k),
        (Room::Paired, Some(k)) if k != Kind::Session(Session::Pair) => Ok(k),
        (Room::Pairing, _) => Err(Failure::remote(RemoteCode::NotAllowed, "Only pairing is allowed here.")),
        _ => Err(Failure::remote(RemoteCode::NotAllowed, format!("'{cmd}' is not a remote command."))),
    }
}

/// The arguments of `req` as `T`.
pub fn args<T: DeserializeOwned>(req: &Request) -> Result<T, Failure> {
    let args = if req.args.is_null() { json!({}) } else { req.args.clone() };
    serde_json::from_value(args).map_err(|e| Failure::remote(RemoteCode::BadRequest, format!("Bad arguments for {}: {e}", req.cmd)))
}

/// The results of recent writes, by `op`: the last `OPS_KEPT`, for `OPS_FOR`.
#[derive(Default)]
pub struct Ops {
    saved: VecDeque<(String, Instant, Answer)>,
}

impl Ops {
    /// The saved answer to `op`, if it is still kept at `now`.
    fn get(&mut self, op: &str, now: Instant) -> Option<Answer> {
        self.saved.retain(|(_, at, _)| now.duration_since(*at) < OPS_FOR);
        self.saved.iter().find(|(o, _, _)| o == op).map(|(_, _, a)| a.clone())
    }

    /// Whether `op` has a saved answer at `now`, so a request carrying it is a resend.
    pub fn has(&self, op: &str, now: Instant) -> bool {
        self.saved.iter().any(|(o, at, _)| o == op && now.duration_since(*at) < OPS_FOR)
    }

    /// Keeps `answer` to `op` from `now`.
    fn put(&mut self, op: &str, now: Instant, answer: Answer) {
        if self.saved.len() == OPS_KEPT {
            self.saved.pop_front();
        }
        self.saved.push_back((op.into(), now, answer));
    }
}

/// Answers a read or write in the paired room. A write runs once per `op`, a UUID: a resent one gets the saved
/// answer, which is `too_large` when the write worked and its result would not fit in a frame.
pub async fn run(office: &Office, ops: &mut Ops, kind: Kind, req: &Request, now: Instant) -> Answer {
    if kind != Kind::Write {
        return call(office, req);
    }
    let Some(op) = req.op.as_deref().filter(|o| uuid::Uuid::parse_str(o).is_ok()) else {
        return Err(Failure::remote(RemoteCode::BadRequest, format!("{} needs an op, a UUID.", req.cmd)));
    };
    if let Some(saved) = ops.get(op, now) {
        return saved;
    }
    let mut answer = match req.cmd.as_str() {
        "backup_now" => backup_now(office).await,
        _ => call(office, req),
    };
    if answer.is_ok() && !fits(&res(req.id, &answer)) {
        answer = Err(too_large());
    }
    ops.put(op, now, answer.clone());
    answer
}

/// Whether a write answered `answer`, run for the first time, changed the office: it worked, or it worked and its
/// result was too large to send.
pub fn acted(answer: &Answer) -> bool {
    answer.as_ref().err().is_none_or(|e| e.code == Code::Remote(RemoteCode::TooLarge))
}

/// `runId`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunArgs {
    run_id: String,
}

/// `runId` and `card`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CardArgs {
    run_id: String,
    card: usize,
}

/// `runId`, `card` and `index`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CardImageArgs {
    run_id: String,
    card: usize,
    index: usize,
}

/// `runId` and `path`, an image's as the reply writes it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReplyImageArgs {
    run_id: String,
    path: String,
}

/// A member's `id`.
#[derive(Deserialize)]
struct MemberArgs {
    id: String,
}

/// `start_task`'s arguments.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartArgs {
    employee_id: String,
    text: String,
}

/// `answer_card`'s arguments.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AnswerArgs {
    run_id: String,
    card: usize,
    answer: CardReply,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveFileArgs {
    run_id: String,
    card: usize,
    base: String,
    text: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveItemArgs {
    run_id: String,
    card: usize,
    item: String,
    base: String,
    text: String,
}

/// `reply_to_run`'s arguments: never attachments.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReplyArgs {
    run_id: String,
    text: String,
    archive: bool,
}

/// `approve_blocked`'s arguments.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BlockedArgs {
    run_id: String,
    rules: Vec<String>,
    always: bool,
}

/// A hire proposal decision.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProposalArgs {
    proposal_id: String,
    #[serde(default)]
    note: Option<String>,
}

/// `set_archived`'s arguments.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArchiveArgs {
    run_id: String,
    archived: bool,
}

/// `unarchive_runs`'s arguments.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunIdsArgs {
    run_ids: Vec<String>,
}

/// `archive_alert`'s arguments: the alert's `kind`.
#[derive(Deserialize)]
struct KindArgs {
    kind: String,
}

/// The result of `T` as JSON.
fn ok<T: Serialize>(result: crate::error::Result<T>) -> Answer {
    Ok(serde_json::to_value(result?).map_err(AppError::from)?)
}

/// Runs a read or write on the Office, as the desktop's command of the same name does.
pub fn call(office: &Office, req: &Request) -> Answer {
    match req.cmd.as_str() {
        "inbox" => ok(office.inbox()),
        "proposals" => ok(office.proposals().map(|ps| ps.into_iter().filter(|p| p.state == ProposalState::Open).collect::<Vec<_>>())),
        "team" => ok(office.members()),
        "member_image" => ok(office.member_image(&args::<MemberArgs>(req)?.id)),
        "thread" => ok(office.thread_view(&args::<RunArgs>(req)?.run_id)),
        "card_file" => {
            let a: CardArgs = args(req)?;
            ok(office.card_file(&a.run_id, a.card))
        }
        "card_image" => {
            let a: CardImageArgs = args(req)?;
            ok(office.card_image(&a.run_id, a.card, a.index))
        }
        "reply_image" => {
            let a: ReplyImageArgs = args(req)?;
            ok(office.reply_image(&a.run_id, &a.path))
        }
        "start_task" => {
            let a: StartArgs = args(req)?;
            ok(office.start_task(&a.employee_id, &a.text, vec![]))
        }
        "answer_card" => {
            let a: AnswerArgs = args(req)?;
            ok(office.answer_card(&a.run_id, a.card, a.answer))
        }
        "save_card_file" => {
            let a: SaveFileArgs = args(req)?;
            ok(office.save_card_file(&a.run_id, a.card, &a.base, &a.text))
        }
        "save_card_item" => {
            let a: SaveItemArgs = args(req)?;
            ok(office.save_card_item(&a.run_id, a.card, &a.item, &a.base, &a.text))
        }
        "reply_to_run" => {
            let a: ReplyArgs = args(req)?;
            ok(office.reply_to_run(&a.run_id, &a.text, a.archive, vec![]))
        }
        "approve_blocked" => {
            let a: BlockedArgs = args(req)?;
            ok(office.approve_blocked(&a.run_id, a.rules, a.always))
        }
        "approve_tidy" => ok(office.approve_tidy(&args::<RunArgs>(req)?.run_id)),
        "approve_proposal" => {
            let a: ProposalArgs = args(req)?;
            ok(office.approve_proposal_as_proposed(&a.proposal_id, a.note))
        }
        "extend_proposal" => {
            let a: ProposalArgs = args(req)?;
            ok(office.extend_proposal(&a.proposal_id, a.note))
        }
        "decline_proposal" => {
            let a: ProposalArgs = args(req)?;
            ok(office.decline_proposal(&a.proposal_id, a.note))
        }
        "set_archived" => {
            let a: ArchiveArgs = args(req)?;
            ok(office.set_archived(&a.run_id, a.archived))
        }
        "unarchive_runs" => ok(office.unarchive(&args::<RunIdsArgs>(req)?.run_ids)),
        "retry_run" => ok(office.retry_run(&args::<RunArgs>(req)?.run_id)),
        "archive_alert" => ok(office.archive_alert(&args::<KindArgs>(req)?.kind)),
        cmd => Err(Failure::remote(RemoteCode::NotAllowed, format!("'{cmd}' is not a remote command."))),
    }
}

/// Backs up now as the desktop's `backup_now` does, waiting for it no longer than for a read: a backup still going
/// by then is answered with the status that says so, and its outcome reaches the phone as the Inbox changing.
async fn backup_now(office: &Office) -> Answer {
    let o = office.clone();
    let job = tokio::spawn(async move { o.backup_now().await });
    match tokio::time::timeout(super::READ_WITHIN, job).await {
        Ok(Ok(done)) => ok(done),
        Ok(Err(e)) => Err(AppError::internal(format!("The backup failed: {e}")).into()),
        Err(_) => ok(office.backup_status()),
    }
}

/// The response to request `id`, as the JSON to seal. A result too large for one sealed frame is answered
/// `too_large` instead.
pub fn response(id: u64, answer: &Answer) -> Vec<u8> {
    let bytes = res(id, answer);
    if fits(&bytes) { bytes } else { res(id, &Err(too_large())) }
}

/// The response to request `id`, whatever its size.
fn res(id: u64, answer: &Answer) -> Vec<u8> {
    let json = match answer {
        Ok(ret) => json!({ "t": "res", "id": id, "ok": true, "ret": ret }),
        Err(err) => json!({ "t": "res", "id": id, "ok": false, "err": err }),
    };
    serde_json::to_vec(&json).unwrap_or_default()
}

/// Whether `response` fits in one sealed frame.
fn fits(response: &[u8]) -> bool {
    wire::sealed_len(response.len()) <= MAX_FRAME
}

/// The answer to a result too large for one sealed frame.
fn too_large() -> Failure {
    Failure::remote(RemoteCode::TooLarge, "That is too large to send to the phone. Open it on the computer.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{employee_named, saved_run, task};
    use crate::model::{AppSettings, CardAsk, Check, CheckState, Denial, Employee, Run, RunEvent, RunKind, RunState, Schedule, TidyReason, Wait};
    use crate::remote::fixture::{self, routine, Fixture};
    use crate::store::Store;

    fn req(id: u64, cmd: &str, args: Value, op: Option<&str>) -> Request {
        Request { id, cmd: cmd.into(), args, op: op.map(String::from) }
    }

    fn code(f: Failure) -> Code {
        f.code
    }

    const NOT_ALLOWED: Code = Code::Remote(RemoteCode::NotAllowed);
    const OP: &str = "0b5c6d3e-8f1a-4b2c-9d7e-6a5f4e3d2c1b";

    #[test]
    fn every_command_outside_the_list_is_refused() {
        for cmd in ["", "conversations", "org", "settings", "update_settings", "run_now", "hire", "let_go", "read_image", "open_path", "employee_files", "Inbox", " inbox"] {
            assert_eq!(check(Room::Paired, cmd).map_err(code), Err(NOT_ALLOWED), "{cmd}");
        }
        for cmd in READS {
            assert_eq!(check(Room::Paired, cmd), Ok(Kind::Read));
        }
        for cmd in WRITES {
            assert_eq!(check(Room::Paired, cmd), Ok(Kind::Write));
        }
        assert_eq!(check(Room::Paired, "push_register"), Ok(Kind::Session(Session::PushRegister)));
        assert_eq!(check(Room::Paired, "unpair"), Ok(Kind::Session(Session::Unpair)));
    }

    #[test]
    fn pair_is_only_allowed_in_the_pairing_room_and_nothing_else_is() {
        assert_eq!(check(Room::Paired, "pair").map_err(code), Err(NOT_ALLOWED));
        assert_eq!(check(Room::Pairing, "pair"), Ok(Kind::Session(Session::Pair)));
        for cmd in READS.iter().chain(&WRITES).chain(&["push_register", "unpair", "hire"]) {
            assert_eq!(check(Room::Pairing, cmd).map_err(code), Err(NOT_ALLOWED), "{cmd}");
        }
    }

    #[test]
    fn requests_are_read_tolerantly() {
        let r = request(br#"{"t":"req","id":7,"cmd":"thread","args":{"runId":"r1"},"extra":1}"#).unwrap();
        assert_eq!(r, req(7, "thread", json!({"runId": "r1"}), None));
        assert!(request(br#"{"t":"evt","id":7}"#).is_none());
        assert!(request(br#"{"t":"req","cmd":"inbox"}"#).is_none(), "no id to answer to");
        assert!(request(b"not json").is_none());
    }

    #[tokio::test]
    async fn bad_arguments_and_writes_without_an_op_are_bad_requests() {
        let f = Fixture::new("remote-api-bad").await;
        let mut ops = Ops::default();
        let now = Instant::now();
        let bad = run(&f.office, &mut ops, Kind::Read, &req(1, "thread", json!({"run": "x"}), None), now).await.unwrap_err();
        assert_eq!(bad.code, Code::Remote(RemoteCode::BadRequest));
        for op in [None, Some(""), Some("op-1")] {
            let no_op = run(&f.office, &mut ops, Kind::Write, &req(2, "retry_run", json!({"runId": f.failed}), op), now).await.unwrap_err();
            assert_eq!(no_op.code, Code::Remote(RemoteCode::BadRequest), "{op:?}");
        }
        let missing = run(&f.office, &mut ops, Kind::Read, &req(3, "thread", json!({"runId": "nope"}), None), now).await.unwrap_err();
        assert_eq!(serde_json::to_value(&missing).unwrap()["code"], "notFound", "the Office's own codes keep their names");
    }

    #[tokio::test]
    async fn a_resent_op_gets_the_saved_answer_without_running_again() {
        let f = Fixture::new("remote-api-ops").await;
        let mut ops = Ops::default();
        let now = Instant::now();
        let archive = req(1, "set_archived", json!({"runId": f.done, "archived": true}), Some(OP));
        let first = run(&f.office, &mut ops, Kind::Write, &archive, now).await.unwrap();
        f.office.unarchive(std::slice::from_ref(&f.done)).unwrap();

        let again = run(&f.office, &mut ops, Kind::Write, &archive, now + Duration::from_secs(60)).await.unwrap();
        assert_eq!(again, first);
        assert!(f.office.run(&f.done).unwrap().archived_at.is_none(), "the resent op did not run again");

        let later = run(&f.office, &mut ops, Kind::Write, &archive, now + OPS_FOR + Duration::from_secs(1)).await.unwrap();
        assert_eq!(later, first);
        assert!(f.office.run(&f.done).unwrap().archived_at.is_some(), "after ten minutes the op runs again");
    }

    #[tokio::test]
    async fn a_resent_save_of_a_cards_file_is_answered_from_the_saved_result() {
        let f = Fixture::new("remote-api-save").await;
        let mut ops = Ops::default();
        let now = Instant::now();
        let path = f.dir.join("order.md");
        let save = req(1, "save_card_file", json!({"runId": f.carded, "card": 0, "base": "Two belts and a pump.", "text": "Three belts and a pump."}), Some(OP));
        assert_eq!(run(&f.office, &mut ops, Kind::Write, &save, now).await, Ok(Value::Null));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "Three belts and a pump.");
        assert!(f.office.run(&f.carded).unwrap().cards[0].edited);

        assert_eq!(run(&f.office, &mut ops, Kind::Write, &save, now + Duration::from_secs(60)).await, Ok(Value::Null), "not refused as changed since");
        let again = req(2, "save_card_file", json!({"runId": f.carded, "card": 0, "base": "Two belts and a pump.", "text": "Four belts."}), Some(&uuid::Uuid::new_v4().to_string()));
        let refused = run(&f.office, &mut ops, Kind::Write, &again, now).await.unwrap_err();
        assert_eq!(serde_json::to_value(&refused).unwrap()["code"], "conflict", "a new op from an old base");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "Three belts and a pump.");
    }

    #[tokio::test]
    async fn a_resent_save_of_a_list_item_is_answered_from_the_saved_result() {
        let f = Fixture::new("remote-api-save-item").await;
        let mut ops = Ops::default();
        let now = Instant::now();
        let save = |id: u64, text: &str, op: &str| {
            let args = json!({"runId": f.listed, "card": 0, "item": "r3", "base": "Not this month, thank you.", "text": text});
            assert_eq!(check(Room::Paired, "save_card_item"), Ok(Kind::Write));
            req(id, "save_card_item", args, Some(op))
        };
        let r3 = || match f.office.run(&f.listed).unwrap().cards.remove(0).ask {
            CardAsk::Items { items, .. } => (items[2].text.clone(), items[2].edited),
            ask => panic!("{ask:?}"),
        };
        let first = save(1, "Not before spring, thank you.", OP);
        for later in [0, 60] {
            assert_eq!(run(&f.office, &mut ops, Kind::Write, &first, now + Duration::from_secs(later)).await, Ok(Value::Null));
            assert_eq!(r3(), ("Not before spring, thank you.".to_string(), true));
        }
        let again = save(2, "Never.", &uuid::Uuid::new_v4().to_string());
        let refused = run(&f.office, &mut ops, Kind::Write, &again, now).await.unwrap_err();
        assert_eq!(serde_json::to_value(&refused).unwrap()["code"], "conflict", "a new op from an old base");
        assert_eq!(r3().0, "Not before spring, thank you.");
    }

    #[tokio::test]
    async fn start_task_starts_one_conversation_per_op_that_the_phone_can_open() {
        let f = Fixture::new("remote-api-start").await;
        let mut ops = Ops::default();
        let now = Instant::now();
        let before = f.office.runs(Some(&f.ada), 100).unwrap().len();
        let start = req(1, "start_task", json!({"employeeId": f.ada, "text": "Draft the spring menu."}), Some(OP));
        let started = run(&f.office, &mut ops, Kind::Write, &start, now).await.unwrap();
        assert_eq!(started["employeeId"], f.ada.as_str());
        assert_eq!(started["prompt"], "Draft the spring menu.");
        assert_eq!((started["kind"]["type"].as_str(), started["state"].as_str()), (Some("task"), Some("queued")));

        assert_eq!(run(&f.office, &mut ops, Kind::Write, &start, now).await.unwrap(), started);
        assert_eq!(f.office.runs(Some(&f.ada), 100).unwrap().len(), before + 1, "the resent op started nothing more");

        let thread = run(&f.office, &mut ops, Kind::Read, &req(2, "thread", json!({"runId": started["id"]}), None), now).await.unwrap();
        assert_eq!(thread["root"]["id"], started["id"]);
    }

    #[tokio::test]
    async fn start_task_refuses_an_empty_message_an_unknown_employee_and_a_missing_one() {
        let f = Fixture::new("remote-api-start-bad").await;
        let mut ops = Ops::default();
        let now = Instant::now();
        for (args, code) in [
            (json!({"employeeId": f.ada, "text": "  "}), "invalid"),
            (json!({"employeeId": "nope", "text": "Hi."}), "notFound"),
            (json!({"text": "Hi."}), "bad_request"),
        ] {
            let start = req(1, "start_task", args.clone(), Some(&uuid::Uuid::new_v4().to_string()));
            let refused = run(&f.office, &mut ops, Kind::Write, &start, now).await.unwrap_err();
            assert_eq!(serde_json::to_value(&refused).unwrap()["code"], code, "{args}");
        }
    }

    fn member(f: &Fixture, id: &str) -> Value {
        let team = call(&f.office, &req(0, "team", Value::Null, None)).unwrap();
        team.as_array().unwrap().iter().find(|m| m["id"] == id).unwrap().clone()
    }

    /// Member `id`'s `activity` in the phone's `team` read.
    fn activity_of(f: &Fixture, id: &str) -> Value {
        member(f, id)["activity"].clone()
    }

    fn each(list: &Value, field: &str) -> Value {
        list.as_array().unwrap().iter().map(|item| item[field].clone()).collect()
    }

    fn bo(f: &Fixture) -> (Employee, Store) {
        let bo = employee_named("Bo");
        let db = Store::open(&f.dir.join("office.db")).unwrap();
        db.save_employee(&bo).unwrap();
        (bo, db)
    }

    fn reply_in(first: &Run) -> RunKind {
        RunKind::Reply { to_run_id: first.id.clone(), label: "Count the jars".into(), task: true, card: false }
    }

    #[tokio::test]
    async fn team_lists_every_live_run_working_ones_first_with_what_each_last_said() {
        let f = Fixture::new("remote-api-jobs").await;
        let (bo, db) = bo(&f);
        assert_eq!(member(&f, &bo.id)["jobs"], json!([]));
        let waiting = saved_run(&db, &bo, RunKind::Manual, "Order the lids.", RunState::Queued, 30, None);
        let work = |prompt: &str, ago| Run::new(&bo.id, RunKind::Manual, prompt.into(), chrono::Utc::now() - chrono::Duration::minutes(ago));
        let quiet = f.office.working_on(work("Weigh the jars.", 5), &[]);
        let long = format!("Un café\n\n- {}", "é".repeat(300));
        let talking = f.office.working_on(work("Count the jars.", 20), &["Starting now.", &long]);

        let m = member(&f, &bo.id);
        let job = |r: &Run, what: &str, state: &str, said: Value| json!({ "runId": r.id, "what": what, "state": state, "startedAt": r.started_at, "said": said });
        let said = format!("Un café\n\n- {}…", "é".repeat(228));
        assert_eq!(said.chars().count(), 240);
        assert_eq!(
            m["jobs"],
            json!([job(&talking, "Count the jars", "running", json!(said)), job(&quiet, "Weigh the jars", "running", Value::Null), job(&waiting, "Order the lids", "queued", Value::Null)])
        );
        assert!(m["jobs"][0]["startedAt"].is_string() && m["jobs"][2]["startedAt"].is_null());
        assert_eq!(m["activity"], json!({ "kind": "working", "runId": talking.id, "what": "Count the jars" }), "the first job");

        f.office.keep_said(&talking.id, &[RunEvent::HeldBack]);
        assert_eq!(member(&f, &bo.id)["jobs"][0]["said"], "Starting now.", "a message held back leaves at once");
    }

    #[tokio::test]
    async fn a_reply_goes_by_the_name_its_conversation_was_given_everywhere() {
        let f = Fixture::new("remote-api-names").await;
        let (bo, db) = bo(&f);
        let mut first = saved_run(&db, &bo, task("Count the jars"), "Count the jars.", RunState::Succeeded, 30, None);
        let named = |m: &Value| (m["activity"]["what"].clone(), m["jobs"][0]["what"].clone(), m["recent"][0]["what"].clone());
        let mut reply = f.office.working_on(Run::new(&bo.id, reply_in(&first), "And the lids?".into(), chrono::Utc::now()), &[]);
        assert_eq!(named(&member(&f, &bo.id)), (json!("Count the jars"), json!("Count the jars"), Value::Null), "never named");

        first.title = Some("spring stocktake".into());
        db.save_run(&first).unwrap();
        assert_eq!(named(&member(&f, &bo.id)), (json!("Spring stocktake"), json!("Spring stocktake"), Value::Null));
        (reply.state, reply.ended_at) = (RunState::Succeeded, Some(chrono::Utc::now()));
        db.save_run(&reply).unwrap();
        let m = member(&f, &bo.id);
        assert_eq!(m["recent"], json!([{ "runId": reply.id, "what": "Spring stocktake", "at": reply.ended_at, "state": "succeeded" }]));
    }

    #[tokio::test]
    async fn an_employees_own_page_reads_the_same_work_as_the_phones_team() {
        let f = Fixture::new("remote-api-page").await;
        let (bo, db) = bo(&f);
        let page = |id: &str| f.office.work(id).map(|w| serde_json::to_value(w).unwrap());
        assert_eq!(page(&bo.id).unwrap(), json!({ "jobs": [], "next": [], "recent": [] }), "a new hire");

        db.save_schedule(&routine(&bo, "s1", "Sweep", "0 9 * * *"), chrono::Utc::now()).unwrap();
        saved_run(&db, &bo, task("Order the lids"), "Order the lids.", RunState::Failed, 60, None);
        saved_run(&db, &bo, RunKind::Manual, "Weigh the jars.", RunState::Queued, 5, None);
        f.office.working_on(Run::new(&bo.id, RunKind::Manual, "Count the jars.".into(), chrono::Utc::now()), &["Starting now.", "Half way."]);

        let (on_page, on_phone) = (page(&bo.id).unwrap(), member(&f, &bo.id));
        for part in ["jobs", "next", "recent"] {
            assert_eq!(on_page[part], on_phone[part], "{part}");
        }
        assert_eq!((each(&on_page["jobs"], "what"), &on_page["jobs"][0]["said"]), (json!(["Count the jars", "Weigh the jars"]), &json!("Half way.")));
        assert_eq!((each(&on_page["next"], "what"), each(&on_page["recent"], "what")), (json!(["Sweep"]), json!(["Order the lids"])));

        assert_eq!(page("nope").unwrap_err().code, crate::error::ErrorCode::NotFound);
    }

    #[tokio::test]
    async fn a_run_your_answer_to_a_card_started_goes_by_the_cards_question() {
        let f = Fixture::new("remote-api-card-names").await;
        let (bo, db) = bo(&f);
        let named = |task, card, title: Option<&str>, prompt: &str| {
            let first = saved_run(&db, &bo, RunKind::Manual, "Look into the lids.", RunState::Succeeded, 30, None);
            db.save_run(&Run { title: title.map(String::from), ..first.clone() }).unwrap();
            let kind = RunKind::Reply { to_run_id: first.id.clone(), label: "A colleague's answer".into(), task, card };
            let reply = saved_run(&db, &bo, kind, prompt, RunState::Queued, 1, Some(&first.id));
            let jobs = member(&f, &bo.id)["jobs"].clone();
            let what = jobs.as_array().unwrap().iter().find(|j| j["runId"] == reply.id.as_str()).unwrap()["what"].clone();
            what.as_str().unwrap().to_string()
        };
        let label = "A colleague's answer";
        let one = "Your card: \"Order the lids?\"\nChose: Go.";
        let long = format!("Your card: \"{}\"\nChose: Go.", "é".repeat(300));
        let cases = [
            (one, "Your answer on “Order the lids?”"),
            ("Your card: \"Order the lids?\"\nChose: Go.\n\nYour card: \"Paint the shelf?\"\nChose: Blue.", "Your answer on “Order the lids?”"),
            ("Your report (A colleague's answer):\n\nLids are low.\n\nAda's reply:\n\nYour card: \"Order the lids?\"\nChose: Go.", "Your answer on “Order the lids?”"),
            ("Your card: \"Is \"glass\" or \"tin\" right?\"\nAnswered: \"Tin, not \"glass\".\"\nThat closed it.", "Your answer on “Is \"glass\" or \"tin\" right?”"),
            ("Your card: \"Order these?\n- Lids\"\nChose: Go.", "Your answer on “Order these? - Lids”"),
            (&long, &format!("Your answer on “{}…”", "é".repeat(102))),
            ("Done: signed in to the shop.", label),
            ("He said Your card: \"Order the lids?\"\nChose: Go.", label),
            ("Your card: \"Order the lids?", label),
        ];
        for (prompt, what) in cases {
            assert_eq!(named(false, true, None, prompt), what, "{prompt}");
        }
        assert_eq!(named(false, true, Some("Spring stocktake"), one), "Spring stocktake", "a conversation's own name wins");
        assert_eq!(named(true, true, None, one), label, "a conversation you started keeps its label");
        assert_eq!(named(false, false, None, one), label, "your own words are no answer to a card");
    }

    #[tokio::test]
    async fn team_lists_the_next_three_routines_and_checks_and_none_while_schedules_are_paused() {
        use chrono::{Duration, Timelike};
        let f = Fixture::new("remote-api-next").await;
        let (bo, db) = bo(&f);
        assert_eq!(member(&f, &bo.id)["next"], json!([]));
        let settings = AppSettings { time_zone: Some("UTC".into()), ..f.office.settings().unwrap() };
        db.set_settings(&settings).unwrap();
        let now = chrono::Utc::now().with_second(0).unwrap().with_nanosecond(0).unwrap();
        let after = |hours| now + Duration::hours(hours);
        for (id, hours, on) in [("Late sweep", 8, true), ("Sweep", 2, true), ("Off", 1, false), ("Later sweep", 12, true)] {
            let t = after(hours);
            db.save_schedule(&Schedule { enabled: on, ..routine(&bo, id, id, &format!("{} {} * * *", t.minute(), t.hour())) }, now).unwrap();
        }
        let due = |id: &str, hours, wait: Option<Wait>| Check { id: id.into(), employee_id: bo.id.clone(), what: "The café\norder".into(), how: "Look".into(), due_at: after(hours), state: CheckState::Open, created_at: now, run_id: None, closed_at: None, result: None, pr: None, wait, work: None };
        for c in [due("c1", 5, None), due("c2", -1, Some(Wait::default())), Check { state: CheckState::Done, ..due("c3", 1, None) }] {
            db.save_check(&c).unwrap();
        }
        let m = member(&f, &bo.id);
        assert_eq!(m["next"], json!([{ "what": "Waiting for: The café order", "at": after(-1) }, { "what": "Sweep", "at": after(2) }, { "what": "Check: The café order", "at": after(5) }]));
        assert_eq!(m["activity"], json!({ "kind": "idle", "nextRun": after(2) }), "the next run is a routine's");

        db.set_settings(&AppSettings { paused: true, ..settings }).unwrap();
        assert_eq!(member(&f, &bo.id)["next"], json!([]));
    }

    #[tokio::test]
    async fn team_lists_the_last_three_runs_to_end_one_per_conversation() {
        let f = Fixture::new("remote-api-recent").await;
        let (bo, db) = bo(&f);
        let done = |kind, state, ago| saved_run(&db, &bo, kind, "Count the jars.", state, ago, None);
        let oldest = done(RunKind::Manual, RunState::Succeeded, 90);
        let lost = done(RunKind::Manual, RunState::Lost, 80);
        let first = done(task("Count the jars"), RunState::Succeeded, 70);
        let reply = saved_run(&db, &bo, reply_in(&first), "And the lids?", RunState::Failed, 60, Some(&first.id));
        let slow = done(RunKind::Manual, RunState::Succeeded, 100);
        db.save_run(&Run { ended_at: Some(chrono::Utc::now()), ..slow.clone() }).unwrap();
        done(RunKind::Manual, RunState::Cancelled, 5);
        done(RunKind::ReplyCheck { request_id: "q1".into(), person_id: "p1".into() }, RunState::Succeeded, 4);
        done(RunKind::WaitLook { check_id: "c1".into() }, RunState::Failed, 3);
        let talk = done(task("Order the lids"), RunState::Succeeded, 2);

        let recent = member(&f, &bo.id)["recent"].clone();
        assert_eq!(each(&recent, "runId"), json!([&slow.id, &talk.id, &reply.id]), "by when they ended, a conversation by its last turn");
        assert_eq!(each(&recent, "state"), json!(["succeeded", "succeeded", "failed"]));

        saved_run(&db, &bo, reply_in(&talk), "Glass ones.", RunState::Queued, 1, Some(&talk.id));
        saved_run(&db, &bo, reply_in(&slow), "Thanks.", RunState::Running, 1, Some(&slow.id));
        let recent = member(&f, &bo.id)["recent"].clone();
        assert_eq!(each(&recent, "runId"), json!([&reply.id, &lost.id, &oldest.id]), "a conversation with a live turn is in jobs instead");
    }

    #[tokio::test]
    async fn team_says_what_each_employee_is_doing_as_the_org_chart_does() {
        let f = Fixture::new("remote-api-team").await;
        let mut ops = Ops::default();
        let now = Instant::now();
        let team = call(&f.office, &req(0, "team", Value::Null, None)).unwrap();
        for m in team.as_array().unwrap().iter().filter(|m| m["id"] != f.ada.as_str()) {
            assert_eq!(m["activity"], Value::Null, "you and the people you added never run: {}", m["name"]);
            assert_eq!((&m["jobs"], &m["next"], &m["recent"]), (&json!([]), &json!([]), &json!([])), "so they have no work: {}", m["name"]);
        }
        let next = f.office.org().unwrap().employees.into_iter().find(|v| v.employee.id == f.ada).unwrap().next_fire;
        assert!(next.is_some(), "Ada's weekly review");
        assert_eq!(activity_of(&f, &f.ada), json!({"kind": "idle", "nextRun": next}), "the org chart's next run");

        let mut failed = Run::new(&f.ada, RunKind::Manual, "Count the stock again.".into(), chrono::Utc::now());
        failed.state = RunState::Failed;
        failed.ended_at = Some(failed.created_at);
        let mut running = Run::new(&f.ada, RunKind::Manual, "Price the new menu.".into(), chrono::Utc::now());
        running.state = RunState::Running;
        let db = Store::open(&f.dir.join("office.db")).unwrap();
        assert!(db.insert_run(&failed, &failed.id).unwrap());
        assert_eq!(activity_of(&f, &f.ada), json!({"kind": "attention", "runId": failed.id, "reason": "failed"}));
        let denial = Denial { tool: "Bash".into(), brief: "npm publish".into(), suggested_rule: "Bash(npm publish)".into() };
        for (state, denials, reason) in [(RunState::Lost, vec![], "interrupted"), (RunState::Succeeded, vec![denial], "needsYourOk")] {
            let later = chrono::Utc::now() + chrono::Duration::seconds(1);
            let ended = Run { state, denials, ended_at: Some(later), ..Run::new(&f.ada, RunKind::Manual, "Count it.".into(), later) };
            assert!(db.insert_run(&ended, &ended.id).unwrap());
            assert_eq!(activity_of(&f, &f.ada), json!({"kind": "attention", "runId": ended.id, "reason": reason}));
        }

        let start = req(1, "start_task", json!({"employeeId": f.ada, "text": "Draft the spring menu."}), Some(OP));
        let started = run(&f.office, &mut ops, Kind::Write, &start, now).await.unwrap();
        let queued = json!({"kind": "queued", "runId": started["id"], "what": "Draft the spring menu"});
        assert_eq!(activity_of(&f, &f.ada), queued, "up next, with the run to open");

        assert!(db.insert_run(&running, &running.id).unwrap());
        let working = json!({"kind": "working", "runId": running.id, "what": "Price the new menu"});
        assert_eq!(activity_of(&f, &f.ada), working, "working comes before up next");
    }

    #[tokio::test]
    async fn team_gives_each_employee_their_own_project_else_their_nearest_managers() {
        let f = Fixture::new("remote-api-team-projects").await;
        let bo = Employee { project: Some("Redwood".into()), ..employee_named("Bo") };
        let cy = Employee { manager_id: Some(bo.id.clone()), ..employee_named("Cy") };
        let mut eve = employee_named("Eve");
        let fay = Employee { manager_id: Some(eve.id.clone()), ..employee_named("Fay") };
        eve.manager_id = Some(fay.id.clone());
        let db = Store::open(&f.dir.join("office.db")).unwrap();
        for e in [&bo, &cy, &eve, &fay] {
            db.save_employee(e).unwrap();
        }
        let team = call(&f.office, &req(0, "team", Value::Null, None)).unwrap();
        let project = |id: &str| team.as_array().unwrap().iter().find(|m| m["id"] == id).unwrap()["project"].clone();
        assert_eq!(project(&bo.id), json!("Redwood"));
        assert_eq!(project(&cy.id), json!("Redwood"), "no project of their own: their manager's");
        assert_eq!(project(&f.ada), Value::Null, "nobody up the chain has one");
        assert_eq!((project(&eve.id), project(&fay.id)), (Value::Null, Value::Null), "managers of each other, neither with one");
        let others: Vec<_> = team.as_array().unwrap().iter().filter(|m| m["id"] == "you" || m["name"] == "Sam").map(|m| &m["project"]).collect();
        assert_eq!(others, [&Value::Null, &Value::Null], "you and the people you added have none");
    }

    #[tokio::test]
    async fn team_brings_each_employees_starters_word_for_word() {
        let f = Fixture::new("remote-api-team-starters").await;
        let team = call(&f.office, &req(0, "team", Value::Null, None)).unwrap();
        for m in team.as_array().unwrap() {
            let starters = if m["id"] == f.ada.as_str() { json!([{ "label": "Order a part", "text": "We are out of: " }]) } else { json!([]) };
            assert_eq!(m["starters"], starters, "{}", m["name"]);
        }
    }

    #[tokio::test]
    async fn team_stays_small_after_a_conversation_started_with_a_huge_message() {
        let f = Fixture::new("remote-api-team-huge").await;
        let mut ops = Ops::default();
        let now = Instant::now();
        let before = serde_json::to_string(&run(&f.office, &mut ops, Kind::Read, &req(0, "team", Value::Null, None), now).await.unwrap()).unwrap().len();
        let huge = "Count every jar on every shelf ".repeat(100_000);
        let start = req(1, "start_task", json!({"employeeId": f.ada, "text": huge}), Some(OP));
        assert!(run(&f.office, &mut ops, Kind::Write, &start, now).await.is_ok());
        let team = run(&f.office, &mut ops, Kind::Read, &req(2, "team", Value::Null, None), now).await.unwrap();
        let ada = team.as_array().unwrap().iter().find(|m| m["id"] == f.ada.as_str()).unwrap();
        assert_eq!(ada["activity"]["kind"], "queued");
        assert!(ada["activity"]["what"].as_str().unwrap().chars().count() <= 120, "{}", ada["activity"]["what"]);
        let after = serde_json::to_string(&team).unwrap().len();
        assert!(after < before + 500, "team grew from {before} to {after} bytes");
    }

    #[tokio::test]
    async fn what_names_a_run_in_at_most_120_characters_ending_in_one_ellipsis() {
        let tidy = |reason| RunKind::Tidy { reason, signature: vec![], plan: None };
        let schedule = |label: String| RunKind::Scheduled { schedule_id: "s1".into(), slot: chrono::Utc::now(), label, quiet: true, model: None, effort: None, review: false, office: false };
        let cases = [
            (tidy(TidyReason::Auto), "Tidy".to_string()),
            (tidy(TidyReason::Approved), "Tidy: approved changes".into()),
            (schedule("weekly review of every shelf ".repeat(10)), "Weekly review of every shelf ".to_string() + &"weekly review of every shelf ".repeat(3) + "wee…"),
            (RunKind::Manual, format!("X{}…", "x".repeat(118))),
        ];
        for (kind, what) in cases {
            let f = Fixture::new("remote-api-what").await;
            let mut running = Run::new(&f.ada, kind, "x".repeat(300), chrono::Utc::now());
            running.state = RunState::Running;
            assert!(Store::open(&f.dir.join("office.db")).unwrap().insert_run(&running, &running.id).unwrap());
            assert_eq!(activity_of(&f, &f.ada)["what"], what.as_str());
        }
    }

    #[tokio::test]
    async fn a_write_whose_result_is_too_large_is_kept_as_too_large() {
        let f = Fixture::new("remote-api-big").await;
        let mut ops = Ops::default();
        let now = Instant::now();
        let reply = req(1, "reply_to_run", json!({"runId": f.done, "text": "x".repeat(MAX_FRAME), "archive": false}), Some(OP));
        let first = run(&f.office, &mut ops, Kind::Write, &reply, now).await.unwrap_err();
        assert_eq!(first.code, Code::Remote(RemoteCode::TooLarge));
        assert_eq!(ops.get(OP, now), Some(Err(first)), "the resent op hears too_large, not a result it cannot take");
    }

    #[tokio::test]
    async fn the_inbox_brings_the_backup_alert_and_the_phone_can_archive_it() {
        let f = Fixture::new("remote-api-alert").await;
        let mut ops = Ops::default();
        let now = Instant::now();
        let inbox = || call(&f.office, &req(0, "inbox", Value::Null, None)).unwrap();
        let alert = inbox()["alerts"][0].clone();
        assert_eq!((alert["kind"].as_str(), alert["error"].as_str().map(|e| e.starts_with("The drive Travel isn't connected"))), (Some("backup"), Some(true)), "{alert}");
        assert!(alert["since"].is_string() && alert["lastAt"].is_string(), "{alert}");

        let missing = run(&f.office, &mut ops, Kind::Write, &req(1, "archive_alert", json!({}), Some(OP)), now).await.unwrap_err();
        assert_eq!(missing.code, Code::Remote(RemoteCode::BadRequest));
        let unknown = run(&f.office, &mut ops, Kind::Write, &req(3, "archive_alert", json!({"kind": "nope"}), Some(&uuid::Uuid::new_v4().to_string())), now).await;
        assert_eq!(unknown.unwrap_err().code, Code::Office(crate::error::ErrorCode::Invalid), "not logged as an action");
        let archive = req(2, "archive_alert", json!({"kind": "backup"}), Some(&uuid::Uuid::new_v4().to_string()));
        assert_eq!(run(&f.office, &mut ops, Kind::Write, &archive, now).await, Ok(json!([])), "the alerts still showing");
        assert_eq!(inbox()["alerts"], json!([]));
    }

    #[tokio::test]
    async fn backup_now_answers_with_the_backup_or_why_it_failed() {
        let f = Fixture::new("remote-api-backup").await;
        let mut ops = Ops::default();
        let now = Instant::now();
        let to = |dir: &std::path::Path| {
            let backup = crate::model::BackupSettings { dir: dir.display().to_string(), ..f.office.settings().unwrap().backup };
            f.office.save_settings(crate::model::AppSettings { backup, ..f.office.settings().unwrap() }).unwrap();
        };
        let backup_now = || req(1, "backup_now", json!({}), Some(OP));
        // A file where the folder should be.
        let taken = f.backups.join("taken");
        std::fs::write(&taken, "").unwrap();
        to(&taken);
        let failed = run(&f.office, &mut ops, Kind::Write, &backup_now(), now).await.unwrap_err();
        assert_eq!(serde_json::to_value(&failed).unwrap()["code"], "invalid");
        assert!(failed.message.starts_with("Could not create the backup folder"), "{}", failed.message);
        assert_eq!(call(&f.office, &req(0, "inbox", Value::Null, None)).unwrap()["alerts"][0]["error"], failed.message.as_str());

        to(&f.backups);
        let done = run(&f.office, &mut ops, Kind::Write, &req(2, "backup_now", json!({}), Some(&uuid::Uuid::new_v4().to_string())), now).await.unwrap();
        assert_eq!((&done["running"], &done["lastError"]), (&json!(false), &Value::Null), "{done}");
        assert!(std::path::Path::new(done["lastFile"].as_str().unwrap()).starts_with(&f.backups), "{done}");
        assert_eq!(call(&f.office, &req(0, "inbox", Value::Null, None)).unwrap()["alerts"], json!([]), "a good backup clears the alert");
    }

    #[test]
    fn only_the_last_200_ops_are_kept() {
        let mut ops = Ops::default();
        let now = Instant::now();
        for i in 0..=OPS_KEPT {
            ops.put(&i.to_string(), now, Ok(json!(i)));
        }
        assert!(ops.get("0", now).is_none());
        assert_eq!(ops.get("1", now), Some(Ok(json!(1))));
    }

    #[test]
    fn a_result_too_large_for_one_frame_is_answered_too_large() {
        let small: Value = serde_json::from_slice(&response(3, &Ok(json!("hi")))).unwrap();
        assert_eq!(small, json!({"t": "res", "id": 3, "ok": true, "ret": "hi"}));
        let big: Value = serde_json::from_slice(&response(4, &Ok(json!("x".repeat(MAX_FRAME))))).unwrap();
        assert_eq!(big["ok"], false);
        assert_eq!(big["err"]["code"], "too_large");
        let refused: Value = serde_json::from_slice(&response(5, &Err(Failure::remote(RemoteCode::NotAllowed, "no")))).unwrap();
        assert_eq!(refused["err"], json!({"code": "not_allowed", "message": "no"}));
    }

    fn thread_of(f: &Fixture, run_id: &str) -> Value {
        call(&f.office, &req(0, "thread", json!({ "runId": run_id }), None)).unwrap()
    }

    #[tokio::test]
    async fn thread_brings_what_a_running_turn_has_said_and_nothing_when_none_runs() {
        let f = Fixture::new("remote-api-live").await;
        let asked = f.office.start_task(&f.ada, "Draft the spring menu.", vec![]).unwrap();
        assert_eq!(thread_of(&f, &asked.id)["live"], Value::Null, "still waiting to start");

        let reply = f.at_work();
        let first = reply.reply_to().unwrap();
        for id in [first, &reply.id] {
            let thread = thread_of(&f, id);
            assert_eq!((&thread["root"]["id"], &thread["replies"][0]["id"]), (&json!(first), &json!(reply.id)), "the thread is as it was");
            assert_eq!(thread["live"]["runId"], json!(reply.id));
            let said = thread["live"]["said"].as_array().unwrap();
            let texts: Vec<_> = said.iter().map(|s| s["text"].as_str().unwrap()).collect();
            assert_eq!(texts, ["Reading last year's count.", "The **cold store** comes first:\n\n- jars\n- crème fraîche"], "oldest first, as written");
            assert!(said.iter().all(|s| s["at"].is_string()));
        }
        assert_eq!(thread_of(&f, &f.done)["live"], Value::Null, "nothing runs in this one");
    }

    #[tokio::test]
    async fn thread_keeps_the_newest_30_messages_of_at_most_2000_characters_each() {
        let f = Fixture::new("remote-api-live-caps").await;
        let long = "é".repeat(2_001);
        let mut said: Vec<String> = (1..=30).map(|n| format!("Shelf {n}")).collect();
        said.extend(["é".repeat(2_000), long]);
        let run = Run::new(&f.ada, RunKind::Manual, "Count the shelves.".into(), chrono::Utc::now());
        let run = f.office.working_on(run, &said.iter().map(String::as_str).collect::<Vec<_>>());
        let thread = thread_of(&f, &run.id);
        let texts: Vec<_> = thread["live"]["said"].as_array().unwrap().iter().map(|s| s["text"].as_str().unwrap()).collect();
        assert_eq!((texts.len(), texts[0]), (30, "Shelf 3"), "the oldest two went");
        assert_eq!(texts[28], "é".repeat(2_000));
        assert_eq!(texts[29], "é".repeat(1_999) + "…");
    }

    #[tokio::test]
    async fn the_shape_of_every_remote_commands_result_matches_the_snapshot() {
        let f = Fixture::new("remote-api-shapes").await;
        let shapes = fixture::shapes(&f).await;
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/remote/shapes.json");
        let text = serde_json::to_string_pretty(&shapes).unwrap() + "\n";
        if std::env::var_os("UPDATE_SHAPES").is_some() {
            std::fs::write(&path, &text).unwrap();
        }
        assert_eq!(
            text,
            // Git on Windows may check the file out with its own line endings.
            std::fs::read_to_string(&path).unwrap().replace("\r\n", "\n"),
            "a remote command's result changed shape: if the phone can live with it, rerun with UPDATE_SHAPES=1 and \
             raise `wire::API` when a field it reads was removed or changed"
        );
    }
}
