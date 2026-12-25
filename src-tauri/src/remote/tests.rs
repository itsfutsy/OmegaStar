//! The phone link end to end: the real `Remote` against a fake relay on this computer and a test phone, and
//! `remote_e2e`, which pairs a real phone through a real relay.

use super::fixture::Fixture;
use super::*;
use crate::fixtures::{employee_named, saved_run, task};
use crate::model::{AnswerHow, Card, CardAsk, CardReply, Run, RunKind, RunState, Score};
use crate::store::Store;
use futures_util::stream::{SplitSink, SplitStream};
use std::collections::HashMap;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::handshake::server::{Callback, ErrorResponse, Request as Upgrade, Response as Upgraded};
use tokio_tungstenite::tungstenite::protocol::CloseFrame;

/// Each room's sockets, by role.
type Rooms = Arc<Mutex<HashMap<String, HashMap<String, mpsc::UnboundedSender<Message>>>>>;

/// A relay with the real one's room rules: one socket per role, the one replaced closed with 4001, binary frames
/// forwarded to the other role, and `peer` text frames when the other role joins or leaves. Returns its host:port.
async fn fake_relay() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let rooms: Rooms = Arc::default();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            tokio::spawn(relay_socket(tcp, rooms.clone()));
        }
    });
    addr
}

/// A relay control frame.
fn peer(state: &str) -> Message {
    Message::Text(json!({ "t": "peer", "state": state }).to_string().into())
}

/// Reads the role and the room off a socket's upgrade request.
struct Joining<'a>(&'a mut Option<(String, String)>);

impl Callback for Joining<'_> {
    fn on_request(self, req: &Upgrade, res: Upgraded) -> std::result::Result<Upgraded, ErrorResponse> {
        let role = req.uri().query().and_then(|q| q.strip_prefix("role=")).map(String::from);
        let room = req.headers().get(AUTHORIZATION).and_then(|v| v.to_str().ok()?.strip_prefix("Bearer ").map(String::from));
        *self.0 = role.zip(room);
        Ok(res)
    }
}

/// Serves one socket of the fake relay.
async fn relay_socket(tcp: TcpStream, rooms: Rooms) {
    let mut joined = None;
    let Ok(ws) = tokio_tungstenite::accept_hdr_async(tcp, Joining(&mut joined)).await else { return };
    let Some((role, room)) = joined else { return };
    let other = if role == "laptop" { "phone" } else { "laptop" };
    let (mut sink, mut stream) = ws.split();
    let (tx, mut outbox) = mpsc::unbounded_channel();
    {
        let mut rooms = rooms.lock().unwrap();
        let sockets = rooms.entry(room.clone()).or_default();
        if let Some(old) = sockets.insert(role.clone(), tx.clone()) {
            let _ = old.send(Message::Close(Some(CloseFrame { code: REPLACED_CODE.into(), reason: "replaced".into() })));
        }
        if let Some(them) = sockets.get(other) {
            let _ = them.send(peer("joined"));
            let _ = tx.send(peer("joined"));
        }
    }
    let writer = tokio::spawn(async move {
        while let Some(msg) = outbox.recv().await {
            if sink.send(msg).await.is_err() {
                break;
            }
        }
    });
    while let Some(Ok(msg)) = stream.next().await {
        if let Message::Binary(bytes) = msg {
            if let Some(them) = rooms.lock().unwrap().get(&room).and_then(|s| s.get(other)) {
                let _ = them.send(Message::Binary(bytes));
            }
        }
    }
    let mut rooms = rooms.lock().unwrap();
    if let Some(sockets) = rooms.get_mut(&room) {
        if sockets.get(&role).is_some_and(|s| s.same_channel(&tx)) {
            sockets.remove(&role);
            if let Some(them) = sockets.get(other) {
                let _ = them.send(peer("left"));
            }
        }
    }
    writer.abort();
}

type PhoneStream = SplitStream<Ws>;

/// Joins `room` at `relay` as `role`.
async fn socket(relay: &str, room: &str, role: &str) -> Ws {
    let mut req = format!("ws://{relay}/v1/room?role={role}").into_client_request().unwrap();
    req.headers_mut().insert(AUTHORIZATION, format!("Bearer {room}").parse().unwrap());
    tokio_tungstenite::connect_async(req).await.unwrap().0
}

/// Waits until the relay closes `ws` as replaced.
async fn replaced(ws: &mut Ws) {
    while let Some(Ok(msg)) = ws.next().await {
        if let Message::Close(Some(c)) = msg {
            assert_eq!(u16::from(c.code), REPLACED_CODE);
            return;
        }
    }
    panic!("the socket closed without a close frame");
}

/// The next message from the relay, within 10 seconds.
async fn next(rx: &mut PhoneStream) -> Message {
    tokio::time::timeout(Duration::from_secs(10), rx.next()).await.expect("the relay sends something").unwrap().unwrap()
}

/// A test phone in a room, with a session open.
struct Phone {
    tx: SplitSink<Ws, Message>,
    rx: PhoneStream,
    keys: wire::Keys,
    next_id: u64,
}

impl Phone {
    /// Joins `room` at `relay` as the phone, waits for the computer, and runs the handshake with `key`.
    async fn join(relay: &str, room: &str, key: &[u8; 32]) -> Phone {
        let (mut tx, mut rx) = socket(relay, room, "phone").await.split();
        while next(&mut rx).await != peer("joined") {}
        let exchange = wire::Exchange::generate();
        let hello = json!({ "v": 1, "nonce": wire::encode(&wire::random_bytes()), "pub": wire::encode(exchange.public()), "api": { "min": 1, "max": 1 }, "app": { "platform": "ios", "version": "1.0.0" } }).to_string();
        let mut frame = vec![wire::HELLO];
        frame.extend_from_slice(hello.as_bytes());
        tx.send(Message::Binary(frame.into())).await.unwrap();
        let Message::Binary(reply) = next(&mut rx).await else { panic!("the computer's hello is binary") };
        assert_eq!(reply[0], wire::HELLO);
        let theirs: Value = serde_json::from_slice(&reply[1..]).unwrap();
        let shared = exchange.shared(&wire::decode32(theirs["pub"].as_str().unwrap()).unwrap()).unwrap();
        let (k_phone, k_laptop) = wire::derive(key, &shared, hello.as_bytes(), &reply[1..]);
        Phone { tx, rx, keys: wire::Keys::new(&k_phone, &k_laptop, room), next_id: 0 }
    }

    /// The next sealed message from the computer.
    async fn recv(&mut self) -> Value {
        loop {
            if let Message::Binary(frame) = next(&mut self.rx).await {
                return serde_json::from_slice(&self.keys.open(&frame).expect("the frame opens")).unwrap();
            }
        }
    }

    /// The next event from the computer.
    async fn event(&mut self) -> Value {
        loop {
            let msg = self.recv().await;
            if msg["t"] == "evt" {
                return msg;
            }
        }
    }

    /// Sends request `cmd` and returns its response.
    async fn call(&mut self, cmd: &str, args: Value, op: Option<&str>) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        let req = json!({ "t": "req", "id": id, "cmd": cmd, "args": args, "op": op });
        let frame = self.keys.seal(req.to_string().as_bytes());
        self.tx.send(Message::Binary(frame.into())).await.unwrap();
        loop {
            let msg = self.recv().await;
            if msg["t"] == "res" && msg["id"] == id {
                return msg;
            }
        }
    }
}

/// Waits until the link's status passes `ok`.
async fn wait_for(remote: &Remote, ok: impl Fn(&Status) -> bool) -> Status {
    let mut rx = remote.subscribe();
    let status = tokio::time::timeout(Duration::from_secs(10), rx.wait_for(|s| ok(s))).await;
    let status = status.unwrap_or_else(|_| panic!("the status stayed {:?}", remote.status())).unwrap().clone();
    status
}

/// The pairing room and key in a pairing link.
fn room_and_key(link: &str) -> (String, [u8; 32]) {
    let query: HashMap<&str, &str> = link.split_once('?').unwrap().1.split('&').filter_map(|kv| kv.split_once('=')).collect();
    (query["room"].into(), wire::decode32(query["key"]).unwrap())
}

/// Pairs a test phone through `relay` and returns it connected to the long-term room.
async fn paired_phone(remote: &Remote, relay: &str) -> Phone {
    let code = remote.pair_start().await.unwrap();
    assert_eq!((remote.status().state, remote.status().code.as_ref()), (State::Pairing, Some(&code)), "Settings can show the code again");
    assert!(code.link.contains(&format!("relay={relay}&")));
    let (room, key) = room_and_key(&code.link);
    let mut phone = Phone::join(relay, &room, &key).await;
    let refused = phone.call("inbox", json!({}), None).await;
    assert_eq!(refused["err"]["code"], "not_allowed", "only pair is answered in the pairing room");
    let paired = phone.call("pair", json!({ "deviceName": "Test Phone", "platform": "ios" }), None).await;
    assert_eq!(paired["ret"]["companyName"], "Acme");
    let room = paired["ret"]["roomId"].as_str().unwrap().to_string();
    let key = wire::decode32(paired["ret"]["key"].as_str().unwrap()).unwrap();
    wait_for(remote, |s| s.device_name.as_deref() == Some("Test Phone") && s.state == State::Online).await;
    let mut phone = Phone::join(relay, &room, &key).await;
    assert_eq!(phone.call("inbox", json!({}), None).await["ok"], true);
    wait_for(remote, |s| s.state == State::Session && s.last_seen_at.is_some()).await;
    phone
}

#[tokio::test]
async fn a_phone_pairs_reads_acts_hears_changes_and_is_unpaired() {
    let f = Fixture::new("remote-link").await;
    let relay = fake_relay().await;
    let remote = Remote::new(relay.clone());
    remote.start(f.office.clone());
    assert_eq!(remote.status().state, State::Off);

    let mut phone = paired_phone(&remote, &relay).await;
    let saved = store::load(&f.dir).unwrap();
    assert_eq!((saved.device_name.as_str(), saved.relay.as_str()), ("Test Phone", relay.as_str()));

    let inbox = phone.call("inbox", json!({}), None).await;
    assert_eq!(inbox["ok"], true);
    assert!(inbox["ret"]["threads"].as_array().unwrap().iter().any(|t| t["root"]["id"] == f.carded.as_str()));
    let save = json!({ "runId": f.carded, "card": 0, "base": "Two belts and a pump.", "text": "Two belts, a pump and a seal kit." });
    let saved_file = phone.call("save_card_file", save, Some("5e7a1c2b-3d4f-4a6b-8c9d-0e1f2a3b4c5d")).await;
    assert_eq!((&saved_file["ok"], &saved_file["ret"]), (&json!(true), &Value::Null));
    assert_eq!(std::fs::read_to_string(f.dir.join("order.md")).unwrap(), "Two belts, a pump and a seal kit.");
    assert!(f.office.run(&f.carded).unwrap().cards[0].edited);
    let reworded = "Tuesday after ten suits us, thank you.";
    let save = json!({ "runId": f.listed, "card": 0, "item": "r1", "base": "Tuesday morning suits us, thank you.", "text": reworded });
    let saved_item = phone.call("save_card_item", save, Some("6f8b2d3c-4e5a-4b7c-8d9e-1f2a3b4c5d6e")).await;
    assert_eq!((&saved_item["ok"], &saved_item["ret"]), (&json!(true), &Value::Null));
    let list = phone.call("thread", json!({ "runId": f.listed }), None).await["ret"]["root"]["cards"][0]["ask"]["items"].clone();
    assert_eq!((&list[0]["text"], &list[0]["edited"], &list[1]["edited"]), (&json!(reworded), &json!(true), &json!(false)));
    let answer = json!({ "runId": f.carded, "card": 0, "answer": { "type": "choice", "index": 1 } });
    assert_eq!(phone.call("answer_card", answer, Some("0b5c6d3e-8f1a-4b2c-9d7e-6a5f4e3d2c1b")).await["ok"], true);
    assert!(f.office.run(&f.carded).unwrap().cards[0].answer.is_some());

    let registered = phone.call("push_register", json!({ "platform": "ios", "token": "t1", "sandbox": true }), None).await;
    assert_eq!(registered["ret"], Value::Null);
    assert_eq!(store::load(&f.dir).unwrap().push.unwrap().token, "t1");

    remote.changed(What::Inbox);
    remote.changed(What::Team);
    let mut heard = vec![];
    while heard.len() < 2 {
        let evt = phone.event().await;
        assert_eq!(evt["name"], "changed");
        heard.extend(evt["what"].as_array().unwrap().iter().map(|w| w.as_str().unwrap().to_string()));
    }
    assert_eq!(heard, ["inbox", "team"]);

    let status = remote.set_push(false).await.unwrap();
    assert!(!status.push_on);
    assert!(!store::load(&f.dir).unwrap().push_on);

    remote.unpair().await.unwrap();
    assert_eq!(phone.event().await, json!({ "t": "evt", "name": "unpaired" }));
    assert_eq!(remote.status(), Status::default());
    assert!(!f.dir.join(store::FILE).exists());
}

#[tokio::test]
async fn a_phone_hears_of_work_when_a_live_run_writes_a_whole_message_and_nothing_else() {
    let f = Fixture::new("remote-work").await;
    let relay = fake_relay().await;
    let remote = Remote::new(relay.clone());
    remote.start(f.office.clone());
    let mut phone = paired_phone(&remote, &relay).await;

    remote.wrote(&[
        RunEvent::Init { model: "m".into(), skills: vec![] },
        RunEvent::TextDelta { text: "Cou".into() },
        RunEvent::ToolCall { id: "t1".into(), tool: "Read".into(), brief: "stock.md".into() },
        RunEvent::ToolResult { id: "t1".into(), ok: true, brief: String::new() },
        RunEvent::User { text: "And the lids?".into(), id: None },
    ]);
    remote.changed(What::Inbox);
    assert_eq!(phone.event().await["what"], json!(["inbox"]));

    remote.wrote(&[RunEvent::TextDelta { text: "Counting.".into() }, RunEvent::Text { text: "Counting.".into() }]);
    assert_eq!(phone.event().await, json!({ "t": "evt", "name": "changed", "what": ["work"] }));
}

#[tokio::test]
async fn a_conversation_is_in_the_phones_inbox_from_its_answer_until_you_reply_or_mark_it_done() {
    let f = Fixture::new("remote-answered").await;
    let listed = |id: &str| f.office.inbox().unwrap().threads.iter().any(|t| t.root.id == id);
    assert!(listed(&f.answered), "Ada's answer waits for you, as it does in the Inbox on the computer");

    let asked = f.office.start_task(&f.ada, "Draft the spring menu.", vec![]).unwrap();
    assert!(!listed(&asked.id), "nothing to read until Ada answers");

    f.office.set_archived(&f.answered, true).unwrap();
    assert!(!listed(&f.answered), "you marked it done");
    f.office.set_archived(&f.answered, false).unwrap();
    assert!(listed(&f.answered));

    f.office.reply_to_run(&f.answered, "And the cold room?", false, vec![]).unwrap();
    assert!(!listed(&f.answered), "your reply is with Ada");
}

#[tokio::test]
async fn the_phone_is_sent_a_replys_image_only_when_the_reply_shows_it() {
    let f = Fixture::new("remote-reply-image").await;
    let image = |path: &str| f.office.reply_image(&f.answered, path).map_err(|e| e.message);
    assert!(image(&f.shelves).unwrap().starts_with("data:image/png;base64,iVBOR"));
    let other = f.dir.join("parts.png").display().to_string();
    assert_eq!(image(&other).unwrap_err(), "That reply has no such image.", "an image elsewhere in the office");
    assert_eq!(f.office.reply_image(&f.done, &f.shelves).unwrap_err().message, "That reply has no such image.", "another run's image");

    let db = Store::open(&f.dir.join("office.db")).unwrap();
    let ada = db.employee(&f.ada).unwrap().unwrap();
    let says = |text: String| {
        let mut run = Run::new(&ada.id, RunKind::Manual, "Show me.".into(), chrono::Utc::now());
        run.state = RunState::Succeeded;
        run.summary = Some(text);
        assert!(db.insert_run(&run, &run.id).unwrap());
        run.id
    };
    let encoded = f.shelves.replace(' ', "%20");
    let run = says(format!("![The new shelves]({encoded})"));
    assert!(f.office.reply_image(&run, &encoded).is_ok(), "a path written with %20 for its space");
    let order = f.dir.join("order.md").display().to_string();
    let run = says(format!("The order is in {order}."));
    assert_eq!(f.office.reply_image(&run, &order).unwrap_err().message, format!("{order} is not a local image"));
    let large = f.dir.join("large.png");
    std::fs::write(&large, vec![0; 2_500_001]).unwrap();
    let large = large.display().to_string();
    let run = says(format!("![Large]({large})"));
    assert_eq!(f.office.reply_image(&run, &large).unwrap_err().message, "That image is too large to send to the phone. Open it on the computer.");

    std::fs::remove_file(&f.shelves).unwrap();
    assert_eq!(image(&f.shelves).unwrap_err(), format!("Nothing is at {} any more.", f.shelves));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(f.dir.join("order.md"), &f.shelves).unwrap();
        assert_eq!(image(&f.shelves).unwrap_err(), format!("Nothing is at {} any more.", f.shelves), "a link put in its place");
    }
}

#[tokio::test]
async fn a_card_in_a_conversation_stays_in_the_phones_inbox_while_its_employee_works_on_a_later_turn() {
    let f = Fixture::new("remote-card-busy").await;
    let listed = |id: &str| f.office.inbox().unwrap().threads.iter().any(|t| t.root.id == id);
    let db = Store::open(&f.dir.join("office.db")).unwrap();
    let ada = db.employee(&f.ada).unwrap().unwrap();
    let card = || Card::new("Book the big van?", None, None, CardAsk::Choices { choices: vec!["No".into(), "Yes".into()], recommended: 1, details: vec![] });
    let mut busy = Run::new(&ada.id, task("Find a van"), "Find a van.".into(), chrono::Utc::now());
    busy.state = RunState::Running;
    busy.cards = vec![card()];
    assert!(db.insert_run(&busy, &busy.id).unwrap());
    assert!(!listed(&busy.id), "a card waits for its run to end");

    let mut asks = Run::new(&ada.id, task("Book the van"), "Book the van.".into(), chrono::Utc::now() - chrono::Duration::minutes(5));
    asks.state = RunState::Succeeded;
    asks.ended_at = Some(asks.created_at);
    asks.cards = vec![card()];
    assert!(db.insert_run(&asks, &asks.id).unwrap());
    assert!(listed(&asks.id), "Ada's card waits for you");

    let check = RunKind::Reply { to_run_id: asks.id.clone(), label: "Book the van".into(), task: true, card: false };
    saved_run(&db, &ada, check, "Your check is due.", RunState::Running, 0, Some(&asks.id));
    assert!(listed(&asks.id), "the card still waits for you while Ada works on a later turn");
}

#[tokio::test]
async fn a_week_of_reviews_is_one_row_on_the_phone_and_the_computer_until_its_card_is_answered() {
    let f = Fixture::new("remote-team-week").await;
    let db = Store::open(&f.dir.join("office.db")).unwrap();
    let bo = employee_named("Bo");
    db.save_employee(&bo).unwrap();
    let ada_review = f.office.run(&f.review).unwrap();
    let RunKind::Scheduled { slot, .. } = ada_review.kind else { panic!("Ada's review is scheduled") };
    let bo_kind = RunKind::Scheduled { schedule_id: "review-bo".into(), slot, label: "Weekly review".into(), quiet: false, model: None, effort: None, review: true, office: false };
    let mut bo_review = Run::new(&bo.id, bo_kind, "Your weekly review.".into(), ada_review.created_at - chrono::Duration::minutes(1));
    bo_review.state = RunState::Succeeded;
    bo_review.ended_at = Some(bo_review.created_at);
    bo_review.score = Some(Score { metric: "Pots watered".into(), value: "12".into(), change: "+1".into(), worked: "Watered the café's ferns first.".into(), ..Default::default() });
    assert!(db.insert_run(&bo_review, &bo_review.id).unwrap());
    let both = [f.review.clone(), bo_review.id.clone()];
    let ids = |t: &crate::model::Thread| -> Vec<String> {
        let mut ids: Vec<String> = std::iter::once(t).chain(&t.related).map(|t| t.root.id.clone()).collect();
        ids.sort();
        ids
    };
    let mut week = both.to_vec();
    week.sort();
    let phone_rows = || f.office.inbox().unwrap().threads.into_iter().filter(|t| ids(t).iter().any(|id| both.contains(id))).collect::<Vec<_>>();
    let computer = || {
        let c = f.office.conversations().unwrap();
        c.threads.into_iter().filter(|t| c.inbox.contains(&t.root.id) && ids(t).iter().any(|id| both.contains(id))).collect::<Vec<_>>()
    };

    let on_phone = phone_rows();
    assert_eq!(on_phone.len(), 1, "the week is one row on the phone");
    assert_eq!(ids(&on_phone[0]), week, "with both reviews in it");
    let on_computer = computer();
    assert_eq!(on_computer.len(), 1, "and one row in the Inbox on the computer");
    assert_eq!(on_computer[0].root.id, on_phone[0].root.id, "the same row, led by the same review");

    let sent = serde_json::to_value(f.office.inbox().unwrap()).unwrap();
    let row = sent["threads"].as_array().unwrap().iter().find(|t| t["root"]["id"] == on_phone[0].root.id.as_str()).unwrap();
    let reviews: Vec<&Value> = std::iter::once(row).chain(row["related"].as_array().unwrap()).collect();
    let ada = reviews.iter().find(|t| t["root"]["id"] == f.review.as_str()).unwrap();
    assert_eq!(ada["root"]["kind"]["review"], true, "the phone can tell a review from other scheduled work");
    let score = &ada["root"]["score"];
    assert_eq!((&score["worked"], &score["didntWork"], &score["lastChange"]), (&json!("Monday's orders all went out by noon."), &json!("Tuesday's two orders waited a day for the site."), &json!("Order the belts a week early.")));
    let bo_sent = reviews.iter().find(|t| t["root"]["id"] == bo_review.id.as_str()).unwrap();
    assert_eq!(bo_sent["root"]["score"]["worked"], "Watered the café's ferns first.");
    assert!(bo_sent["root"]["score"].get("didntWork").is_none(), "a line nobody wrote is left out");

    f.office.answer_card(&f.review, 0, CardReply::Choice { index: 0 }).unwrap();
    let answer = f.office.run(&f.review).unwrap().cards[0].answer.clone().unwrap();
    assert_eq!((answer.how, answer.text.as_str()), (AnswerHow::Tapped, "Chose: Pause it."), "the card is answered as any card is");
    assert!(phone_rows().is_empty(), "with nothing left to answer the week leaves the phone's Inbox");
    assert!(computer().is_empty(), "and the computer's");
    let filed = f.office.archive().unwrap().threads.into_iter().find(|t| ids(t).contains(&f.review)).expect("the week is in the Archive");
    assert_eq!(ids(&filed), week, "still one row with both reviews");
}

#[tokio::test]
async fn the_stop_line_names_the_routine_when_none_of_its_runs_is_in_the_phones_inbox() {
    let f = Fixture::new("remote-stop-line").await;
    let db = Store::open(&f.dir.join("office.db")).unwrap();
    let ada = db.employee(&f.ada).unwrap().unwrap();
    let last_night = RunKind::Scheduled { schedule_id: "stock-count-ada".into(), slot: chrono::Utc::now() - chrono::Duration::hours(8), label: "Nightly stock count".into(), quiet: true, model: None, effort: None, review: false, office: false };
    saved_run(&db, &ada, last_night, "Count the stock.", RunState::Succeeded, 480, None);
    let inbox = f.office.inbox().unwrap();
    let runs = || inbox.threads.iter().flat_map(|t| std::iter::once(t).chain(&t.related)).flat_map(|t| std::iter::once(&t.root).chain(&t.replies));
    assert!(runs().any(|r| r.id == f.review), "Ada's review is in the phone's Inbox");
    assert!(!runs().any(|r| matches!(&r.kind, RunKind::Scheduled { schedule_id, .. } if schedule_id == "stock-count-ada")), "and no run of the routine it asks to pause");

    let sent = serde_json::to_value(&inbox).unwrap();
    assert_eq!(sent["routines"], json!([{ "runId": f.review, "card": 0, "label": "Nightly stock count", "ownerId": f.ada }]), "the phone gets the routine's name and who runs it");

    f.office.answer_card(&f.review, 0, CardReply::Choice { index: 0 }).unwrap();
    let sent = serde_json::to_value(f.office.inbox().unwrap()).unwrap();
    assert!(sent.get("routines").is_none(), "once the card is answered there is nothing to name");
    let archive = serde_json::to_value(f.office.archive().unwrap()).unwrap();
    assert!(archive["threads"].as_array().unwrap().iter().any(|t| t["root"]["id"] == f.review.as_str() || t["related"].as_array().unwrap().iter().any(|r| r["root"]["id"] == f.review.as_str())), "the week is filed");
    let named = json!([{ "runId": f.review, "card": 0, "label": "Nightly stock count", "ownerId": f.ada }]);
    assert_eq!(archive["routines"], named, "the filed week names the routine you said yes to stopping");

    f.office.unschedule_tool(&ada, "stock-count-ada").unwrap();
    assert!(db.schedule("stock-count-ada").unwrap().is_none(), "Ada stopped it as you agreed");
    let archive = serde_json::to_value(f.office.archive().unwrap()).unwrap();
    assert_eq!(archive["routines"], named, "the filed week still names it, by its name and owner as its last run had them");
}

#[tokio::test]
async fn a_card_on_a_reply_to_a_review_names_its_routine_on_the_phone_and_the_computer() {
    let f = Fixture::new("remote-stop-reply").await;
    f.office.answer_card(&f.review, 0, CardReply::Text { text: "Not yet, tell me more about the scanner.".into() }).unwrap();
    let db = Store::open(&f.dir.join("office.db")).unwrap();
    let to_review = |r: &Run| matches!(&r.kind, RunKind::Reply { to_run_id, .. } if *to_run_id == f.review);
    let mut reply = db.reply_runs().unwrap().into_iter().find(to_review).expect("your words start a reply turn");
    reply.state = RunState::Succeeded;
    reply.ended_at = Some(chrono::Utc::now());
    reply.cards = vec![Card::new("Pause the Nightly stock count until Thursday?", None, None, CardAsk::Choices { choices: vec!["Pause it".into(), "Keep it running".into()], recommended: 0, details: vec![] })];
    reply.needs_you = vec![reply.cards[0].message.clone()];
    db.save_run(&reply).unwrap();
    // A finished reply that asks you something brings its archived thread back to the Inbox.
    let mut review = f.office.run(&f.review).unwrap();
    review.archived_at = None;
    db.save_run(&review).unwrap();

    let want = json!([{ "runId": reply.id, "card": 0, "label": "Nightly stock count", "ownerId": f.ada }]);
    assert_eq!(serde_json::to_value(f.office.inbox().unwrap()).unwrap()["routines"], want, "the phone names the routine the reply asks about");
    assert_eq!(serde_json::to_value(f.office.conversations().unwrap()).unwrap()["routines"], want, "and the computer reads the same pick");
}

/// What the phone did, newest first, as Settings shows it.
fn activity(remote: &Remote) -> Vec<String> {
    remote.status().activity.into_iter().map(|a| a.what).collect()
}

#[tokio::test]
async fn what_the_phone_does_shows_in_settings_once_per_change() {
    let f = Fixture::new("remote-activity").await;
    let relay = fake_relay().await;
    let remote = Remote::new(relay.clone());
    remote.start(f.office.clone());
    let mut phone = paired_phone(&remote, &relay).await;
    assert_eq!(activity(&remote), ["connected"]);

    let op = "0b5c6d3e-8f1a-4b2c-9d7e-6a5f4e3d2c1b";
    let archive = json!({ "runId": f.done, "archived": true });
    assert_eq!(phone.call("set_archived", archive.clone(), Some(op)).await["ok"], true);
    assert_eq!(phone.call("set_archived", archive, Some(op)).await["ok"], true);
    assert_eq!(activity(&remote), ["set_archived", "connected"], "a resent write is one change");

    assert_eq!(phone.call("inbox", json!({}), None).await["ok"], true);
    assert_eq!(phone.call("retry_run", json!({ "runId": "nope" }), Some("1b5c6d3e-8f1a-4b2c-9d7e-6a5f4e3d2c1b")).await["ok"], false);
    assert_eq!(activity(&remote), ["set_archived", "connected"], "reads and writes that failed changed nothing");

    let back = json!({ "runId": f.done, "archived": false });
    assert_eq!(phone.call("set_archived", back, Some("2b5c6d3e-8f1a-4b2c-9d7e-6a5f4e3d2c1b")).await["ok"], true);
    assert_eq!(activity(&remote), ["unarchive_runs", "set_archived", "connected"]);
    let saved: Vec<String> = store::load(&f.dir).unwrap().activity.into_iter().map(|a| a.what).collect();
    assert_eq!(saved, ["connected", "set_archived", "unarchive_runs"], "kept across a restart, oldest first");

    let token = json!({ "platform": "ios", "token": "t1", "sandbox": true });
    assert_eq!(phone.call("push_register", token.clone(), None).await["ok"], true);
    assert_eq!(phone.call("push_register", token, None).await["ok"], true);
    assert_eq!(activity(&remote)[..2], ["push_register", "unarchive_runs"], "a new push token shows once");
}

#[tokio::test]
async fn a_write_that_worked_shows_in_settings_though_its_answer_was_too_large() {
    let f = Fixture::new("remote-activity-big").await;
    let relay = fake_relay().await;
    let remote = Remote::new(relay.clone());
    remote.start(f.office.clone());
    let mut phone = paired_phone(&remote, &relay).await;
    let start = json!({ "employeeId": f.ada, "text": "x".repeat(api::MAX_FRAME - 300) });
    let answer = phone.call("start_task", start, Some("3b5c6d3e-8f1a-4b2c-9d7e-6a5f4e3d2c1b")).await;
    assert_eq!(answer["err"]["code"], "too_large");
    assert_eq!(activity(&remote), ["start_task", "connected"], "the run started, so the computer shows it");
}

#[tokio::test]
async fn a_refused_write_is_not_shown_in_settings_though_its_refusal_was_too_large() {
    let f = Fixture::new("remote-activity-refused").await;
    let relay = fake_relay().await;
    let remote = Remote::new(relay.clone());
    remote.start(f.office.clone());
    let mut phone = paired_phone(&remote, &relay).await;
    let archive = json!({ "runId": "r1", "archived": "\"".repeat(api::MAX_FRAME / 3) });
    let answer = phone.call("set_archived", archive, Some("7d2e9a41-5c3b-4f6a-8e1d-2b4c6a8e0f13")).await;
    assert_eq!(answer["err"]["code"], "too_large");
    assert_eq!(activity(&remote), ["connected"], "nothing changed, so the computer shows nothing");
}

#[tokio::test]
async fn only_the_phones_latest_activity_is_kept() {
    let f = Fixture::new("remote-activity-kept").await;
    let remote = Remote::new(RELAY.into());
    let rx = remote.0.rx.lock().unwrap().take().unwrap();
    let mut actor = Actor::new(remote.0.clone(), f.office.clone(), rx);
    actor.did("connected");
    assert!(actor.status().activity.is_empty(), "nothing is kept without a paired phone");

    actor.pairing = Some(pairing(RELAY));
    actor.did("retry_run");
    for _ in 0..ACTIVITY_KEPT {
        actor.did("connected");
    }
    let kept = actor.status().activity;
    assert_eq!(kept.len(), ACTIVITY_KEPT);
    assert!(kept.iter().all(|a| a.what == "connected"), "the oldest goes first");
}

#[tokio::test]
async fn the_phone_can_unpair_and_a_cancelled_code_stops_pairing() {
    let f = Fixture::new("remote-unpair").await;
    let relay = fake_relay().await;
    let remote = Remote::new(relay.clone());
    remote.start(f.office.clone());

    let mut phone = paired_phone(&remote, &relay).await;
    assert_eq!(phone.call("unpair", json!({}), None).await["ret"], Value::Null);
    wait_for(&remote, |s| s.state == State::Off).await;
    assert!(store::load(&f.dir).is_none());

    remote.pair_start().await.unwrap();
    remote.pair_cancel().await.unwrap();
    assert_eq!(remote.status(), Status::default());
}

#[cfg(unix)]
#[tokio::test]
async fn the_phone_hears_unpaired_only_once_the_computer_has_forgotten_it() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new("remote-unforgotten").await;
    let relay = fake_relay().await;
    let remote = Remote::new(relay.clone());
    remote.start(f.office.clone());
    let mut phone = paired_phone(&remote, &relay).await;

    let mode = |p: &std::path::Path, m| std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
    let was = std::fs::metadata(&f.dir).unwrap().permissions().mode();
    mode(&f.dir.join(store::FILE), 0o400);
    mode(&f.dir, 0o500);
    let refused = remote.unpair().await;
    mode(&f.dir, was);
    mode(&f.dir.join(store::FILE), 0o600);
    assert!(refused.is_err());
    assert!(tokio::time::timeout(Duration::from_millis(500), phone.event()).await.is_err(), "the phone is not told");
    assert_eq!(remote.status().state, State::Session);

    remote.unpair().await.unwrap();
    assert_eq!(phone.event().await, json!({ "t": "evt", "name": "unpaired" }));
}

#[tokio::test]
async fn a_hello_alone_is_not_a_session() {
    let f = Fixture::new("remote-hello").await;
    let relay = fake_relay().await;
    let remote = Remote::new(relay.clone());
    remote.start(f.office.clone());
    drop(paired_phone(&remote, &relay).await);
    let seen = wait_for(&remote, |s| s.state == State::Online).await.last_seen_at;

    let room = store::load(&f.dir).unwrap().room_id;
    let _stranger = Phone::join(&relay, &room, &[0; 32]).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let status = remote.status();
    assert_eq!((status.state, status.last_seen_at), (State::Online, seen));
    assert_eq!(store::load(&f.dir).unwrap().last_seen_at, seen);
}

#[tokio::test]
async fn a_phone_that_reconnects_is_not_connected_until_its_first_frame() {
    let f = Fixture::new("remote-rejoin").await;
    let relay = fake_relay().await;
    let remote = Remote::new(relay.clone());
    remote.start(f.office.clone());
    let _phone = paired_phone(&remote, &relay).await;

    let room = store::load(&f.dir).unwrap().room_id;
    let _replacement = socket(&relay, &room, "phone").await;
    wait_for(&remote, |s| s.state == State::Online).await;
}

#[tokio::test]
async fn a_frame_that_does_not_open_starts_the_connection_again() {
    let f = Fixture::new("remote-garbled").await;
    let relay = fake_relay().await;
    let remote = Remote::new(relay.clone());
    remote.start(f.office.clone());
    let mut phone = paired_phone(&remote, &relay).await;

    let mut garbled = phone.keys.seal(b"{}");
    *garbled.last_mut().unwrap() ^= 1;
    phone.tx.send(Message::Binary(garbled.into())).await.unwrap();
    while next(&mut phone.rx).await != peer("left") {}
    while next(&mut phone.rx).await != peer("joined") {}
}

#[tokio::test]
async fn a_computer_replaced_in_the_room_stays_out_and_says_so() {
    let f = Fixture::new("remote-replaced").await;
    let relay = fake_relay().await;
    let remote = Remote::new(relay.clone());
    remote.start(f.office.clone());
    let _phone = paired_phone(&remote, &relay).await;

    let room = store::load(&f.dir).unwrap().room_id;
    let mut other = socket(&relay, &room, "laptop").await;
    wait_for(&remote, |s| s.state == State::Online && s.error.as_deref() == Some(REPLACED)).await;
    assert!(tokio::time::timeout(Duration::from_secs(2), replaced(&mut other)).await.is_err(), "it does not fight back");

    let relaunched = Remote::new(relay.clone());
    relaunched.start(f.office.clone());
    tokio::time::timeout(Duration::from_secs(10), replaced(&mut other)).await.expect("a fresh start joins again");

    remote.unpair().await.unwrap();
    assert_eq!(remote.status(), Status::default());
    remote.pair_start().await.unwrap();
    assert_eq!(remote.status().state, State::Pairing);
}

/// A pairing through `relay`, with a push token and pushes on.
fn pairing(relay: &str) -> Pairing {
    let push = PushTarget { platform: "ios".into(), token: "t1".into(), sandbox: true };
    Pairing { relay: relay.into(), room_id: wire::random_id(), key: wire::random_id(), device_name: "Test Phone".into(), paired_at: chrono::Utc::now(), push: Some(push), push_on: true, last_seen_at: None, activity: vec![] }
}

#[tokio::test]
async fn a_phone_setting_that_cannot_be_saved_says_so_and_off_still_holds() {
    let f = Fixture::new("remote-unsaved").await;
    let remote = Remote::new(RELAY.into());
    let rx = remote.0.rx.lock().unwrap().take().unwrap();
    let mut actor = Actor::new(remote.0.clone(), f.office.clone(), rx);
    actor.pairing = Some(pairing(RELAY));
    std::fs::create_dir(f.dir.join(store::TEMP)).unwrap();

    for on in [false, true] {
        let (reply, answer) = oneshot::channel();
        actor.handle(Cmd::SetPush(on, reply));
        assert!(answer.await.unwrap().is_err(), "Settings hears the save failed");
        assert!(!actor.pairing.as_ref().unwrap().push_on, "off holds at once; on waits for a save");
    }

    let target = actor.target().unwrap();
    let req = api::request(json!({ "t": "req", "id": 1, "cmd": "push_register", "args": { "platform": "ios", "token": "t2", "sandbox": true } }).to_string().as_bytes()).unwrap();
    assert!(actor.answer(&target, &req).await.is_err(), "the phone hears its token was not kept");
    assert_eq!(actor.pairing.as_ref().unwrap().push.as_ref().unwrap().token, "t1");
}

#[tokio::test]
async fn a_computer_replaced_in_the_room_sends_no_pushes() {
    let f = Fixture::new("remote-replaced-push").await;
    let push_route = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let remote = Remote::new(RELAY.into());
    let rx = remote.0.rx.lock().unwrap().take().unwrap();
    let mut actor = Actor::new(remote.0.clone(), f.office.clone(), rx);
    actor.pairing = Some(pairing(&push_route.local_addr().unwrap().to_string()));

    actor.replaced = true;
    actor.push("Juno needs you".into());
    assert!(tokio::time::timeout(Duration::from_millis(300), push_route.accept()).await.is_err(), "no push while replaced");
    actor.replaced = false;
    actor.push("Juno needs you".into());
    tokio::time::timeout(Duration::from_secs(5), push_route.accept()).await.expect("a push once the link is back").unwrap();
}

#[tokio::test]
async fn a_code_past_its_time_pairs_nothing() {
    let f = Fixture::new("remote-expired").await;
    let remote = Remote::new(RELAY.into());
    let rx = remote.0.rx.lock().unwrap().take().unwrap();
    let mut actor = Actor::new(remote.0.clone(), f.office.clone(), rx);
    actor.pair_start().unwrap();
    let target = actor.target().unwrap();
    actor.pair.as_mut().unwrap().code.expires_at = chrono::Utc::now();

    let refused = actor.paired(&target, PairArgs { device_name: "Test Phone".into() }).unwrap_err();
    assert_eq!(refused.code, api::Code::Remote(api::RemoteCode::NotAllowed));
    assert!(actor.pair.is_none() && actor.pairing.is_none());
    assert!(store::load(&f.dir).is_none());
}

#[tokio::test]
async fn a_sandbox_never_links_a_phone() {
    let dir = crate::fixtures::temp_dir("remote-sandbox");
    std::fs::write(dir.join(crate::sandbox::MARKER), "").unwrap();
    let remote = Remote::new(fake_relay().await);
    remote.start(crate::fixtures::open_office(&dir).await);
    assert_eq!(remote.pair_start().await.unwrap_err().message, NO_LINK);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Pairs a real phone through the relay at `OMEGASTAR_RELAY` and serves it the fixture office for `REMOTE_E2E_SECS`
/// seconds (300 unless set), then prints the answer the phone gave Ada's card.
#[tokio::test]
#[ignore = "needs a relay and a phone: OMEGASTAR_RELAY=<host[:port]> cargo test --locked remote_e2e -- --ignored --nocapture"]
async fn remote_e2e() {
    assert!(std::env::var_os("OMEGASTAR_RELAY").is_some(), "set OMEGASTAR_RELAY to the relay's host[:port]");
    let secs = std::env::var("REMOTE_E2E_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(300);
    let f = Fixture::new("remote-e2e").await;
    let remote = Remote::new(relay());
    remote.start(f.office.clone());
    let code = remote.pair_start().await.unwrap();
    let svg = base64::engine::general_purpose::STANDARD.decode(code.qr.strip_prefix("data:image/svg+xml;base64,").unwrap()).unwrap();
    let qr = std::env::temp_dir().join("omegastar-remote-e2e-pair.svg");
    std::fs::write(&qr, svg).unwrap();
    println!("PAIR_LINK {}", code.link);
    println!("PAIR_QR {}", qr.display());

    let mut status = remote.subscribe();
    let end = tokio::time::sleep(Duration::from_secs(secs));
    tokio::pin!(end);
    loop {
        tokio::select! {
            _ = &mut end => break,
            Ok(()) = status.changed() => println!("STATUS {}", serde_json::to_string(&*status.borrow_and_update()).unwrap()),
        }
    }
    let answer = &f.office.run(&f.carded).unwrap().cards[0].answer;
    println!("CARD_ANSWER {}", serde_json::to_string(answer).unwrap());
}
