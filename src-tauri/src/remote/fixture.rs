//! An invented office for the remote tests and the `remote_e2e` harness: Pat's company Acme, Ada the tester, Sam the
//! bookkeeper, one Inbox item of each kind the phone acts on (Ada's weekly review among them, its number recorded
//! and a card on it), and backups that have failed for days, so the Inbox
//! has its alert. Held for an hour, so nothing it queues starts.

use super::api::{self, Kind, Ops, Request};
use crate::fixtures::{acme, employee, employee_named, open_office, person, task, temp_dir, TempFolder};
use crate::model::*;
use crate::office::Office;
use crate::store::Store;
use base64::Engine;
use serde_json::{json, Map, Value};
use std::fs;
use std::path::PathBuf;
use std::time::Instant;

/// A 1 by 1 PNG.
const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

/// The invented office, and the ids of what is in it.
pub struct Fixture {
    pub dir: PathBuf,
    /// The folder backups go to, beside the office folder.
    pub backups: PathBuf,
    pub office: Office,
    pub ada: String,
    /// Ada asks "Order the spare parts?" with a choice card that shows a file and an image.
    pub carded: String,
    /// Ada asks which of three replies to send, `r1` to `r3`, on a list card.
    pub listed: String,
    /// Ada was blocked from publishing the menu.
    pub blocked: String,
    /// Ada's tidy proposes a change.
    pub tidy: String,
    /// Ada's run that failed.
    pub failed: String,
    /// Ada's finished run with nothing open.
    pub done: String,
    /// A conversation you started that Ada answered with an image, `shelves`, and nothing open.
    pub answered: String,
    /// The image in Ada's answer, as she wrote its path.
    pub shelves: String,
    /// Ada's weekly review: her number with what worked, what didn't and next week's change, and a card asking to
    /// pause her Nightly stock count, a routine with no run in the Inbox.
    pub review: String,
    /// Ada's open proposals: Cy's and Dee's hires, Eve's, which offers giving Ada a new responsibility instead, and
    /// Fay's, which offers widening the one Ada has.
    pub proposals: [String; 4],
    /// Removes `dir` and `backups` once the office has closed.
    _folders: [TempFolder; 2],
}

/// A finished run of `e`'s, in `state`.
fn finished(e: &Employee, kind: RunKind, prompt: &str, state: RunState) -> Run {
    let mut r = Run::new(&e.id, kind, prompt.into(), chrono::Utc::now());
    r.state = state;
    r.ended_at = Some(r.created_at);
    r.summary = (state == RunState::Succeeded).then(|| format!("{} did it.", e.name));
    r
}

/// An open proposal of `from`'s to hire `name`.
fn proposal(from: &Employee, name: &str) -> HireProposal {
    HireProposal {
        id: uuid::Uuid::new_v4().to_string(),
        employee_id: from.id.clone(),
        run_id: None,
        reason: "Design work piles up.".into(),
        draft: employee_named(name).draft(),
        missing_skills: vec![],
        state: ProposalState::Open,
        note: None,
        hired_id: None,
        created_at: chrono::Utc::now(),
        resolved_at: None,
        extend: None,
    }
}

/// An open proposal of `from`'s to hire `name`, or instead to give `from` the stock count, widening how they decide.
fn extend_proposal(from: &Employee, name: &str) -> HireProposal {
    let after = Responsibility {
        id: "stock".into(),
        name: "Stock count".into(),
        outcome: "The shelves match the stock sheet every Friday.".into(),
        measure: Some("Fridays the count matched".into()),
        skills: vec![],
        routines: vec![],
        decides: Some("Reordering anything under $50.".into()),
        asks_first: Some("Any new supplier.".into()),
        since: chrono::Utc::now(),
    };
    let extend = HireExtend {
        employee_id: from.id.clone(),
        before: None,
        after,
        why: "Ada already orders the parts.".into(),
        hire_why: "A second person for one hour a week.".into(),
        pick: HireWay::Extend,
        close: false,
        applied: false,
    };
    HireProposal { extend: Some(extend), ..proposal(from, name) }
}

/// The parts orders Ada looks after, the same each time so a proposal's `before` matches what she has.
fn orders() -> Responsibility {
    Responsibility {
        id: "orders".into(),
        name: "Parts orders".into(),
        outcome: "Spare parts arrive before anything runs out.".into(),
        measure: None,
        skills: vec![],
        routines: vec![],
        decides: None,
        asks_first: None,
        since: chrono::DateTime::from_timestamp(1_780_000_000, 0).unwrap(),
    }
}

/// An open proposal of `from`'s to hire `name`, or instead to widen `from`'s parts orders to the cleaning stock, saying
/// what they may now decide.
fn widen_proposal(from: &Employee, name: &str) -> HireProposal {
    let before = orders();
    let after = Responsibility {
        name: "Parts and cleaning orders".into(),
        outcome: "Spare parts and cleaning stock arrive before anything runs out.".into(),
        decides: Some("Café crème for the café, up to $20.".into()),
        ..before.clone()
    };
    let x = extend_proposal(from, name).extend.unwrap();
    let extend = HireExtend { before: Some(before), after, why: "Ada already orders from both suppliers.".into(), ..x };
    HireProposal { extend: Some(extend), ..proposal(from, name) }
}

/// A routine of `e`'s that is on.
pub fn routine(e: &Employee, id: &str, label: &str, cron: &str) -> Schedule {
    Schedule {
        id: id.into(),
        employee_id: e.id.clone(),
        label: label.into(),
        cron: cron.into(),
        instruction: "Count the stock.".into(),
        enabled: true,
        created_at: None,
        misfire: Misfire::CatchUp,
        quiet: true,
        model: None,
        effort: None,
        review: false,
        office: false,
        active_hours: false,
        urgent: false,
        condition: None,
        set_by_manager: false,
        unattended: false,
        work: None,
        condition_log: None,
        next_fire: None,
    }
}

impl Fixture {
    /// Puts Ada to work on a reply in a conversation named Spring stocktake, with two messages written.
    pub fn at_work(&self) -> Run {
        let ada = self.office.org().unwrap().employees.remove(0).employee;
        let mut first = finished(&ada, task("Can you plan the count"), "Can you plan the count?", RunState::Succeeded);
        first.title = Some("Spring stocktake".into());
        assert!(Store::open(&self.dir.join("office.db")).unwrap().insert_run(&first, &first.id).unwrap());
        let kind = RunKind::Reply { to_run_id: first.id, label: "Can you plan the count".into(), task: true, card: false };
        let reply = Run::new(&ada.id, kind, "Which shelves come first?".into(), chrono::Utc::now());
        self.office.working_on(reply, &["Reading last year's count.", "The **cold store** comes first:\n\n- jars\n- crème fraîche"])
    }

    /// The invented office in a new folder named after `tag`.
    pub async fn new(tag: &str) -> Fixture {
        let folders = [temp_dir(tag), temp_dir(&format!("{tag}-backups"))];
        let [dir, backups] = folders.each_ref().map(|f| fs::canonicalize(f).unwrap());
        let png = base64::engine::general_purpose::STANDARD.decode(PNG).unwrap();
        let image = format!("data:image/png;base64,{PNG}");
        fs::write(dir.join("parts.png"), &png).unwrap();
        fs::write(dir.join("order.md"), "Two belts and a pump.").unwrap();
        let shelves = dir.join("new shelves.png");
        fs::write(&shelves, &png).unwrap();
        let shelves = shelves.display().to_string();

        let ada = Employee { image: Some(image.clone()), hue: 200, responsibilities: vec![orders()], starters: vec![Starter { label: "Order a part".into(), text: "We are out of: ".into() }], ..employee() };
        let db = Store::open(&dir.join("office.db")).unwrap();
        db.set_held_until(Some(chrono::Utc::now() + chrono::Duration::hours(1))).unwrap();
        db.set_company(&Company { image: Some(image), ..acme() }).unwrap();
        db.save_employee(&ada).unwrap();
        db.save_person(&person()).unwrap();
        let backup = BackupSettings { frequency: BackupFrequency::Daily, dir: backups.display().to_string(), keep: 3 };
        db.set_settings(&AppSettings { backup, ..AppSettings::default() }).unwrap();
        let last_at = chrono::Utc::now() - chrono::Duration::days(4);
        let error = "The drive Travel isn't connected, so OmegaStar can't reach the backup folder. Connect it and backups carry on by themselves.";
        let failing = BackupStatus { last_at: Some(last_at), last_attempt_at: Some(chrono::Utc::now()), last_error: Some(error.into()), ..BackupStatus::default() };
        db.set_backup_status(&failing).unwrap();

        let mut carded = finished(&ada, RunKind::Manual, "Check the supplier site.", RunState::Succeeded);
        let mut card = Card::new("Order the spare parts?", Some("The pump is wearing out.".into()), None, CardAsk::Choices { choices: vec!["Not now".into(), "Order".into()], recommended: 1, details: vec![] });
        card.file = Some(dir.join("order.md").display().to_string());
        card.images = vec![dir.join("parts.png").display().to_string()];
        card.brief = vec![BriefRow { label: "The part".into(), text: "A new seal kit.".into(), shows: Some(Shows::Images) }];
        carded.needs_you = vec!["Order the spare parts?".into()];
        carded.cards = vec![card];

        // A task with a ready decision still reaches the phone. A plain chat reply (answered below) does not.
        let mut listed = finished(&ada, task("Answer the suppliers"), "Answer the suppliers.", RunState::Succeeded);
        let reply = |id: &str, about: &str, text: &str, recommended: bool| CardItem { id: id.into(), text: text.into(), about: Some(about.into()), when: None, recommended, file: None, edited: false };
        let replies = vec![
            reply("r1", "Asks which day suits a delivery", "Tuesday morning suits us, thank you.", true),
            reply("r2", "Asks how to pack the order", "Please send the seal kit in the same box as the belts.", true),
            reply("r3", "Offers a cleaning contract", "Not this month, thank you.", false),
        ];
        listed.needs_you = vec!["Send these replies?".into()];
        listed.cards = vec![Card::new("Send these replies?", Some("All three wrote this week.".into()), Some("ask:replies".into()), CardAsk::Items { verb: "Send".into(), items: replies })];

        let mut blocked = finished(&ada, RunKind::Manual, "Publish the menu.", RunState::Succeeded);
        blocked.denials = vec![Denial { tool: "Bash".into(), brief: "npm publish".into(), suggested_rule: "Bash(npm publish)".into() }];

        let mut tidy = finished(&ada, RunKind::Tidy { reason: TidyReason::Auto, signature: vec![], plan: None }, "Tidy your skills.", RunState::Succeeded);
        tidy.proposed = Some("Split the long pricing skill in two.".into());
        tidy.needs_you = vec!["Proposes bigger changes that need your OK.".into()];

        let mut failed = finished(&ada, RunKind::Manual, "Count the stock.", RunState::Failed);
        failed.error = Some("The stock sheet was locked.".into());
        let done = finished(&ada, RunKind::Manual, "Water the plants.", RunState::Succeeded);
        let mut answered = finished(&ada, task("Plan the stocktake"), "Plan the stocktake.", RunState::Succeeded);
        answered.summary = Some(format!("Count the new shelves first.\n\n![The new shelves]({shelves})"));

        let reviewed = RunKind::Scheduled { schedule_id: "review-ada".into(), slot: chrono::Utc::now() - chrono::Duration::minutes(30), label: "Weekly review".into(), quiet: false, model: None, effort: None, review: true, office: false };
        let mut review = finished(&ada, reviewed, "Your weekly review.", RunState::Succeeded);
        review.score = Some(Score {
            metric: "Orders sent on time".into(),
            value: "18 of 20".into(),
            change: "-2".into(),
            note: "The supplier site was down on Tuesday.".into(),
            next_change: "Order on Monday, before the supplier's busy days.".into(),
            stop: "Pause the nightly stock count until the scanner is fixed.".into(),
            worked: "Monday's orders all went out by noon.".into(),
            didnt_work: "Tuesday's two orders waited a day for the site.".into(),
            last_change: "Order the belts a week early.".into(),
        });
        review.cards = vec![Card::new("Pause the nightly stock count until the scanner is fixed?", Some("It has failed three nights running.".into()), None, CardAsk::Choices { choices: vec!["Pause it".into(), "Keep it running".into()], recommended: 0, details: vec![] })];
        review.needs_you = vec!["Pause the nightly stock count until the scanner is fixed?".into()];

        let stock_count = routine(&ada, "stock-count-ada", "Nightly stock count", "0 23 * * *");
        db.save_schedule(&stock_count, chrono::Utc::now()).unwrap();

        for r in [&carded, &listed, &blocked, &tidy, &failed, &done, &answered, &review] {
            assert!(db.insert_run(r, &r.id).unwrap());
        }
        let proposals = [proposal(&ada, "Cy"), proposal(&ada, "Dee"), extend_proposal(&ada, "Eve"), widen_proposal(&ada, "Fay")];
        for p in &proposals {
            db.save_proposal(p).unwrap();
        }
        drop(db);

        Fixture {
            office: open_office(&dir).await,
            dir,
            backups,
            ada: ada.id,
            carded: carded.id,
            listed: listed.id,
            blocked: blocked.id,
            tidy: tidy.id,
            failed: failed.id,
            done: done.id,
            answered: answered.id,
            shelves,
            review: review.id,
            proposals: proposals.map(|p| p.id),
            _folders: folders,
        }
    }
}

/// The shape of a JSON value: each scalar replaced by its type's name, and each array by the merged shape of its items.
fn shape(v: &Value) -> Value {
    match v {
        Value::Null => json!("null"),
        Value::Bool(_) => json!("boolean"),
        Value::Number(_) => json!("number"),
        Value::String(_) => json!("string"),
        Value::Array(items) => Value::Array(items.iter().map(shape).reduce(merge).into_iter().collect()),
        Value::Object(m) => Value::Object(m.iter().map(|(k, v)| (k.clone(), shape(v))).collect()),
    }
}

/// Two shapes as one: objects with every key of both, and differing scalars as `a|b`.
fn merge(a: Value, b: Value) -> Value {
    match (a, b) {
        (Value::Object(mut a), Value::Object(b)) => {
            for (k, v) in b {
                let merged = match a.remove(&k) {
                    Some(old) => merge(old, v),
                    None => v,
                };
                a.insert(k, merged);
            }
            Value::Object(a)
        }
        (Value::Array(a), Value::Array(b)) => Value::Array(a.into_iter().chain(b).reduce(merge).into_iter().collect()),
        (a, b) if a == b => a,
        (Value::String(a), Value::String(b)) => {
            let mut names: Vec<&str> = a.split('|').chain(b.split('|')).collect();
            names.sort_unstable();
            names.dedup();
            json!(names.join("|"))
        }
        (Value::String(n), other) | (other, Value::String(n)) if n == "null" => other,
        (a, _) => a,
    }
}

/// The shape of every remote command's result in `f` with Ada at work, the results of a command called twice merged
/// into one shape. `team` is read again last, once the writes have given her more.
pub async fn shapes(f: &Fixture) -> Value {
    let live = f.at_work().id;
    let calls = [
        ("inbox", json!({})),
        ("proposals", json!({})),
        ("team", json!({})),
        ("member_image", json!({ "id": f.ada })),
        ("thread", json!({ "runId": f.carded })),
        ("thread", json!({ "runId": live })),
        ("card_file", json!({ "runId": f.carded, "card": 0 })),
        ("card_image", json!({ "runId": f.carded, "card": 0, "index": 0 })),
        ("reply_image", json!({ "runId": f.answered, "path": f.shelves })),
        ("start_task", json!({ "employeeId": f.ada, "text": "Draft the spring menu." })),
        ("save_card_file", json!({ "runId": f.carded, "card": 0, "base": "Two belts and a pump.", "text": "Two belts, a pump and a seal kit." })),
        ("save_card_item", json!({ "runId": f.listed, "card": 0, "item": "r1", "base": "Tuesday morning suits us, thank you.", "text": "Tuesday after ten suits us, thank you." })),
        ("answer_card", json!({ "runId": f.carded, "card": 0, "answer": { "type": "choice", "index": 1 } })),
        ("reply_to_run", json!({ "runId": f.done, "text": "Thanks.", "archive": false })),
        ("approve_blocked", json!({ "runId": f.blocked, "rules": ["Bash(npm publish)"], "always": false })),
        ("approve_tidy", json!({ "runId": f.tidy })),
        ("approve_proposal", json!({ "proposalId": f.proposals[0], "note": "Welcome aboard." })),
        ("decline_proposal", json!({ "proposalId": f.proposals[1], "note": null })),
        ("extend_proposal", json!({ "proposalId": f.proposals[2], "note": "Thanks." })),
        ("set_archived", json!({ "runId": f.failed, "archived": true })),
        ("unarchive_runs", json!({ "runIds": [f.failed] })),
        ("retry_run", json!({ "runId": f.failed })),
        ("archive_alert", json!({ "kind": "backup" })),
        ("backup_now", json!({})),
        ("team", json!({})),
    ];
    let mut ops = Ops::default();
    let mut out = Map::new();
    for (i, (cmd, args)) in calls.into_iter().enumerate() {
        let kind = api::check(api::Room::Paired, cmd).unwrap();
        let op = (kind == Kind::Write).then(|| format!("00000000-0000-4000-8000-{i:012}"));
        let req = Request { id: i as u64, cmd: cmd.into(), args, op };
        let ret = api::run(&f.office, &mut ops, kind, &req, Instant::now()).await.unwrap_or_else(|e| panic!("{cmd}: {}", e.message));
        let shaped = match out.remove(cmd) {
            Some(before) => merge(before, shape(&ret)),
            None => shape(&ret),
        };
        out.insert(cmd.into(), shaped);
    }
    Value::Object(out)
}
