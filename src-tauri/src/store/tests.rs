use super::*;
use crate::{fixtures, threads};
use chrono::Utc;
use std::path::PathBuf;

fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("omegastar-store-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// An employee reporting to `manager_id`, or to you.
fn employee(name: &str, manager_id: Option<&str>) -> Employee {
    let id = uuid::Uuid::new_v4().to_string();
    Employee {
        id: id.clone(),
        slug: name.to_lowercase(),
        name: name.into(),
        manager_id: manager_id.map(String::from),
        workspaces: vec![format!("/office/employees/{id}")],
        chat_session: format!("chat-{name}"),
        ..fixtures::employee()
    }
}

/// A run in `state`, ended now if it is finished.
fn run(e: &Employee, kind: RunKind, state: RunState) -> Run {
    let mut r = Run::new(&e.id, kind, "go".into(), Utc::now());
    r.state = state;
    if state.is_finished() {
        r.ended_at = Some(r.created_at);
    }
    r
}

/// Inserts a work-lane row of `e` as it is, readable or not.
fn raw(db: &Store, e: &Employee, id: &str, state: &str, session: &str, data: &str) {
    db.conn
        .execute(
            "INSERT INTO runs(id, employee_id, lane, state, session, created_at, data) VALUES (?1, ?2, 'work', ?3, ?4, ?5, ?6)",
            params![id, e.id, state, session, ms(Utc::now()), data],
        )
        .unwrap();
}

/// A run's JSON with a kind this build does not know.
fn future_kind(e: &Employee, state: RunState) -> (String, String) {
    let mut v = serde_json::to_value(run(e, RunKind::Manual, state)).unwrap();
    v["kind"] = serde_json::json!({ "type": "someFutureKind", "detail": "from a newer build" });
    (v["id"].as_str().unwrap().to_string(), v.to_string())
}

fn ids(runs: &[Run]) -> BTreeSet<String> {
    runs.iter().map(|r| r.id.clone()).collect()
}

#[test]
fn a_failed_commit_rolls_back_and_leaves_the_connection_usable() {
    let db = Store::open(Path::new(":memory:")).unwrap();
    db.conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA defer_foreign_keys = ON;").unwrap();
    let result = db.tx(|| {
        db.conn.execute("INSERT INTO run_execution VALUES ('missing','{}',1)", [])?;
        Ok(())
    });
    assert!(result.is_err());
    assert!(db.conn.is_autocommit());
    assert_eq!(db.conn.query_row("SELECT count(*) FROM run_execution", [], |row| row.get::<_, i64>(0)).unwrap(), 0);
    db.tx(|| db.set_company(&fixtures::acme())).unwrap();
    assert!(db.conn.is_autocommit());
}

#[test]
fn the_opening_note_queries() {
    let dir = temp_dir();
    let db = Store::open(&dir.join("office.db")).unwrap();
    let ada = employee("Ada", None);
    db.save_employee(&ada).unwrap();
    let at = |mins: i64| Utc::now() - chrono::Duration::minutes(mins);
    let insert = |mut r: Run, mins: i64, session: &str| {
        r.created_at = at(mins);
        if r.state.is_finished() {
            r.ended_at = Some(at(mins - 1));
        }
        assert!(db.insert_run(&r, session).unwrap());
        r
    };
    let old = insert(run(&ada, RunKind::Chat, RunState::Succeeded), 120, "chat-1");
    let newer = insert(run(&ada, RunKind::Chat, RunState::Failed), 60, "chat-1");
    let now_turn = insert(run(&ada, RunKind::Chat, RunState::Running), 5, "chat-1");
    let report = insert(run(&ada, RunKind::Manual, RunState::Succeeded), 30, "m1");
    insert(run(&ada, RunKind::Manual, RunState::Queued), 2, "m2");

    let found: Vec<(String, String)> = db.finished_since(&ada.id, at(90)).unwrap().into_iter().map(|r| (r.run.id, r.session)).collect();
    assert_eq!(found, vec![(report.id.clone(), "m1".to_string()), (newer.id.clone(), "chat-1".to_string())]);
    assert_eq!(db.finished_since(&ada.id, at(200)).unwrap().len(), 3);

    assert_eq!(db.last_turn_ended("chat-1", &now_turn.id).unwrap(), newer.ended_at);
    assert_eq!(db.last_turn_ended("chat-1", &newer.id).unwrap(), old.ended_at);
    assert_eq!(db.last_turn_ended("m2", "x").unwrap(), None);

    let choices = || CardAsk::Choices { choices: vec!["Not now".into(), "Go".into()], recommended: 0, details: vec![] };
    let open = insert(with_card(run(&ada, RunKind::Manual, RunState::Succeeded), choices(), false), 50, "c1");
    let chore = insert(with_card(run(&ada, RunKind::Manual, RunState::Failed), CardAsk::Chore { subject: "chrome".into(), url: None }, false), 40, "c2");
    insert(with_card(run(&ada, RunKind::Manual, RunState::Succeeded), choices(), true), 45, "c3");
    insert(with_card(run(&ada, RunKind::Manual, RunState::Running), choices(), false), 3, "c4");
    assert_eq!(db.open_cards(&ada.id).unwrap().iter().map(|r| r.id.clone()).collect::<Vec<_>>(), vec![open.id, chore.id]);

    let asker = insert(run(&ada, RunKind::Manual, RunState::Succeeded), 100, "a1");
    insert(run(&ada, RunKind::Asked { parent_run_id: asker.id.clone(), asked_by: ada.id.clone(), task: false }, RunState::Succeeded), 20, "a2");
    insert(run(&ada, RunKind::Delegated { parent_run_id: "long-ago".into() }, RunState::Succeeded), 300, "a3");
    assert_eq!(db.parents_since(at(60)).unwrap(), HashSet::from([asker.id.clone()]));
    assert_eq!(db.parents_since(at(400)).unwrap(), HashSet::from([asker.id, "long-ago".to_string()]));

    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_unreadable_row_is_left_out() {
    let dir = temp_dir();
    let db = Store::open(&dir.join("office.db")).unwrap();
    let ada = employee("Ada", None);
    db.save_employee(&ada).unwrap();
    let queued = run(&ada, RunKind::Manual, RunState::Queued);
    let mut done = run(&ada, RunKind::Manual, RunState::Succeeded);
    done.needs_you = vec!["Look at this.".into()];
    assert!(db.insert_run(&queued, &queued.id).unwrap());
    assert!(db.insert_run(&done, &done.id).unwrap());
    for state in [RunState::Queued, RunState::Succeeded] {
        let (id, data) = future_kind(&ada, state);
        raw(&db, &ada, &id, state.as_str(), &id, &data);
        let id = uuid::Uuid::new_v4().to_string();
        raw(&db, &ada, &id, state.as_str(), &id, "not json");
    }

    let queued_id = queued.id.clone();
    let both = ids(&[queued.clone(), done.clone()]);
    assert_eq!(ids(&db.recent_runs(None, 100).unwrap()), both);
    let records: Vec<Run> = db.records_in_state(RunState::Queued).unwrap().into_iter().map(|r| r.run).collect();
    assert_eq!(ids(&records), ids(std::slice::from_ref(&queued)));
    assert_eq!(ids(&db.runs_in_state(RunState::Queued).unwrap()), ids(&[queued]));
    assert_eq!(ids(&db.runs_in_state(RunState::Succeeded).unwrap()), ids(&[done.clone()]));
    let ada_only = std::slice::from_ref(&ada.id);
    assert_eq!(ids(&db.finished_root_runs(ada_only, ada_only).unwrap()), ids(&[done.clone()]));
    assert_eq!(ids(&db.reached_root_runs(ada_only, ada_only, 10).unwrap()), ids(&[done.clone()]));
    assert_eq!(ids(&db.open_cards(&ada.id).unwrap()), ids(&[]));
    assert!(db.open_topic_runs("chore:chrome").unwrap().is_empty());
    // The Inbox's other queries read the JSON in SQL too.
    assert!(db.reply_runs().unwrap().is_empty());
    assert!(db.open_tasks().unwrap().is_empty());
    assert!(db.archived_tasks(10).unwrap().is_empty());
    assert!(db.conversation_runs(std::slice::from_ref(&done)).unwrap().is_empty());
    // So do the reply watch and Tidy.
    assert!(!db.has_run_for("req-1", RequestRun::Nudge).unwrap());
    assert!(db.active_run_for("req-1", RequestRun::Nudge).unwrap().is_none());
    assert!(db.tidy_runs(&ada.id).unwrap().is_empty());
    assert!(db.taught_since(&ada.id, None, Some(10)).unwrap().is_empty());
    // And the hand-off queries.
    assert!(db.replaced_cards(&ada.id, Utc::now() - chrono::Duration::days(1)).unwrap().is_empty());
    raw(&db, &ada, "bad-handoff", "succeeded", "s-bad", "not json");
    db.conn.execute("UPDATE runs SET parent_run_id = ?1 WHERE id = 'bad-handoff'", [&queued_id]).unwrap();
    assert!(db.chain_handoffs("c1").unwrap().is_empty());
    assert!(db.noted_in("r1").unwrap().is_empty());
    assert_eq!(db.delegated_since(&ada.id, &ada.id, Utc::now() - chrono::Duration::days(1)).unwrap(), 0);
    assert_eq!(db.session_size("s-bad").unwrap().1, None);
    let now = ms(Utc::now());
    db.conn
        .execute(
            "INSERT INTO requests(id, person_id, employee_id, state, created_at, data) VALUES ('req-1', 'p1', ?1, 'open', ?2, 'not json')",
            params![ada.id, now],
        )
        .unwrap();
    assert!(db.watched_requests().unwrap().is_empty());
    assert!(db.requests_of_run(&queued_id).unwrap().is_empty());

    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn unreadable_running_rows_are_lost() {
    let dir = temp_dir();
    let db = Store::open(&dir.join("office.db")).unwrap();
    let ada = employee("Ada", None);
    db.save_employee(&ada).unwrap();
    let (future, data) = future_kind(&ada, RunState::Running);
    raw(&db, &ada, &future, "running", "s1", &data);
    raw(&db, &ada, "corrupt", "running", "s2", "not json");

    let at = Utc::now();
    assert_eq!(db.lose_unreadable_running(at, "Stopped.").unwrap(), 2);
    let state = |id: &str| -> String { db.conn.query_row("SELECT state FROM runs WHERE id = ?", [id], |r| r.get(0)).unwrap() };
    assert_eq!(state(&future), "lost");
    assert_eq!(state("corrupt"), "lost");
    let (json_state, ended, error): (String, String, String) = db
        .conn
        .query_row(
            "SELECT json_extract(data, '$.state'), json_extract(data, '$.endedAt'), json_extract(data, '$.error') FROM runs WHERE id = ?",
            [&future],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(json_state, "lost");
    assert_eq!(ended.parse::<Ts>().unwrap(), at);
    assert_eq!(error, "Stopped.");
    let corrupt: String = db.conn.query_row("SELECT data FROM runs WHERE id = 'corrupt'", [], |r| r.get(0)).unwrap();
    assert_eq!(corrupt, "not json");

    for session in ["s1", "s2"] {
        let next = run(&ada, RunKind::Manual, RunState::Running);
        assert!(db.insert_run(&next, session).unwrap(), "a new run takes {session}");
    }

    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The plan SQLite picks for `sql` with `n` values bound, one line per step.
fn plan(db: &Store, sql: &str, n: usize) -> String {
    let mut st = db.conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
    let values = vec!["w"; n];
    let rows = st.query_map(rusqlite::params_from_iter(values), |r| r.get::<_, String>(3)).unwrap();
    rows.collect::<rusqlite::Result<Vec<_>>>().unwrap().join("\n")
}

#[test]
fn the_work_lookups_use_their_indexes_and_a_bad_row_never_stops_the_store_opening() {
    let dir = temp_dir();
    let path = dir.join("office.db");
    let db = Store::open(&path).unwrap();
    let ada = employee("Ada", None);
    db.save_employee(&ada).unwrap();
    let mut joined = run(&ada, RunKind::Manual, RunState::Succeeded);
    joined.work = Some("w1".into());
    let other = run(&ada, RunKind::Manual, RunState::Succeeded);
    assert!(db.insert_run(&joined, &joined.id).unwrap());
    assert!(db.insert_run(&other, &other.id).unwrap());
    let check = Check {
        id: "c1".into(),
        employee_id: ada.id.clone(),
        what: "Is the café menu printed?".into(),
        how: "Ask the printer.".into(),
        due_at: Utc::now(),
        state: CheckState::Open,
        created_at: Utc::now(),
        run_id: None,
        closed_at: None,
        result: None,
        pr: None,
        wait: None,
        work: Some("w1".into()),
    };
    db.save_check(&check).unwrap();
    let bad = uuid::Uuid::new_v4().to_string();
    raw(&db, &ada, &bad, "succeeded", &bad, "not json");
    db.conn
        .execute("INSERT INTO checks(id, employee_id, state, due_at, created_at, data) VALUES ('c2', ?1, 'open', 0, 0, 'not json')", [&ada.id])
        .unwrap();
    db.conn.execute("INSERT INTO work(id, owner, state, created_at, data) VALUES ('w9', ?1, 'open', 0, 'not json')", [&ada.id]).unwrap();
    db.conn.execute_batch("DROP INDEX runs_by_work; DROP INDEX checks_by_work; DROP INDEX runs_by_turn_of; DROP INDEX work_by_run;").unwrap();
    db.conn.execute_batch("DROP INDEX runs_that_could_need_you; DROP INDEX runs_open_tasks; DROP INDEX runs_by_answer_to; DROP INDEX runs_put_off;").unwrap();
    drop(db);

    let db = Store::open(&path).unwrap();
    let runs_sql = format!("SELECT data FROM runs {}", work::runs_in_work_clause(2));
    assert!(plan(&db, &runs_sql, 2).contains("USING INDEX runs_by_work"), "{}", plan(&db, &runs_sql, 2));
    let checks_sql = work::open_checks_in_work_sql(2);
    assert!(plan(&db, &checks_sql, 2).contains("USING INDEX checks_by_work"), "{}", plan(&db, &checks_sql, 2));
    let turns_sql = format!("SELECT data FROM runs {}", work::TURNS_OF_CLAUSE);
    assert!(plan(&db, &turns_sql, 1).contains("SEARCH runs USING INDEX runs_by_turn_of"), "{}", plan(&db, &turns_sql, 1));
    let started_sql = work::open_work_started_sql(2);
    assert!(plan(&db, &started_sql, 2).contains("SEARCH work USING INDEX work_by_run"), "{}", plan(&db, &started_sql, 2));
    let inbox_plan = |clause: &str, n: usize| plan(&db, &format!("SELECT data FROM runs {clause}"), n);
    let needs_you = inbox_plan(&inbox::reports_clause(could_need_you!(), "created_at DESC, rowid DESC"), 3);
    assert!(needs_you.contains("USING INDEX runs_that_could_need_you"), "{needs_you}");
    let tasks = inbox_plan(inbox::OPEN_TASKS_CLAUSE, 0);
    assert!(tasks.contains("USING INDEX runs_open_tasks"), "{tasks}");
    for clause in [cards::PARKED_CLAUSE, cards::DUE_BACK_CLAUSE] {
        let put_off = inbox_plan(clause, clause.matches('?').count());
        assert!(put_off.contains("USING INDEX runs_put_off") && !put_off.contains("TEMP B-TREE"), "{put_off}");
    }
    let replies = inbox_plan(inbox::OPEN_REPLIES_CLAUSE, 0);
    assert!(replies.contains("SEARCH runs USING INDEX runs_by_turn_of"), "{replies}");
    let linked = inbox_plan(inbox::CONVERSATION_RUNS_CLAUSE, 1);
    assert!(linked.contains("USING INDEX runs_by_turn_of") && linked.contains("USING INDEX runs_by_answer_to"), "{linked}");
    for whole in [&needs_you, &tasks, &replies, &linked] {
        assert!(!whole.lines().any(|step| step.trim() == "SCAN runs" || step.trim() == "SCAN r"), "{whole}");
    }
    let quiet = plan(&db, work::QUIET_WORK, 3);
    assert_eq!(quiet.matches("USING INDEX runs_by_work").count(), 2, "{quiet}");
    let w = vec!["w1".to_string(), "w2".to_string()];
    assert_eq!(ids(&db.runs_in_work(&w).unwrap()), ids(&[joined]));
    assert_eq!(db.open_checks_in_work(&w).unwrap(), vec![check]);
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_conversation_comes_whole_from_any_of_its_runs_and_brings_no_other() {
    let dir = temp_dir();
    let db = Store::open(&dir.join("office.db")).unwrap();
    let ada = employee("Ada", None);
    let bo = employee("Bo", Some(&ada.id));
    for e in [&ada, &bo] {
        db.save_employee(e).unwrap();
    }
    let insert = |e: &Employee, kind: RunKind| {
        let r = run(e, kind, RunState::Succeeded);
        assert!(db.insert_run(&r, &r.id).unwrap());
        r
    };
    let reply_to = |to: &Run, task: bool| RunKind::Reply { to_run_id: to.id.clone(), label: "Manual run".into(), task, card: false };
    let asked_in = |parent: &Run| RunKind::Asked { parent_run_id: parent.id.clone(), asked_by: ada.id.clone(), task: false };

    let report = insert(&ada, RunKind::Manual);
    let reply = insert(&ada, reply_to(&report, false));
    let ask = insert(&bo, asked_in(&reply));
    let deeper = insert(&bo, RunKind::Delegated { parent_run_id: ask.id.clone() });
    let answer = insert(&ada, RunKind::Answered { asked_run_id: ask.id.clone(), from: bo.id.clone(), task: false, chat: false, thread: None });
    let whole = ids(&[reply.clone(), ask.clone(), deeper.clone(), answer.clone()]);
    for start in [&report, &reply, &ask, &deeper, &answer] {
        assert_eq!(ids(&db.conversation_runs(std::slice::from_ref(start)).unwrap()), whole, "from {:?}", start.kind);
    }

    // An ask made in a report, or in a conversation you started, is a row of its own.
    let own = insert(&bo, asked_in(&report));
    let task = insert(&ada, RunKind::Manual);
    let turn = insert(&ada, reply_to(&task, true));
    let from_turn = insert(&bo, asked_in(&turn));
    assert_eq!(ids(&db.conversation_runs(std::slice::from_ref(&report)).unwrap()), whole);
    assert_eq!(ids(&db.conversation_runs(std::slice::from_ref(&own)).unwrap()), ids(std::slice::from_ref(&own)));
    assert_eq!(ids(&db.conversation_runs(std::slice::from_ref(&from_turn)).unwrap()), ids(std::slice::from_ref(&from_turn)));
    assert_eq!(ids(&db.conversation_runs(&[report, from_turn.clone()]).unwrap()), ids(&[reply, ask, deeper, answer, from_turn]));
    assert!(db.conversation_runs(&[]).unwrap().is_empty());

    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_old_office_still_opens() {
    let dir = temp_dir();
    let path = dir.join("office.db");
    let old = Connection::open(&path).unwrap();
    old.execute_batch(
        r#"
CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE employees(id TEXT PRIMARY KEY, slug TEXT NOT NULL UNIQUE, departed_at INTEGER, data TEXT NOT NULL);
CREATE TABLE people(id TEXT PRIMARY KEY, removed_at INTEGER, data TEXT NOT NULL);
CREATE TABLE schedules(id TEXT PRIMARY KEY, employee_id TEXT NOT NULL, last_slot INTEGER NOT NULL, data TEXT NOT NULL);
CREATE TABLE runs(
  id TEXT PRIMARY KEY,
  employee_id TEXT NOT NULL,
  lane TEXT NOT NULL,
  state TEXT NOT NULL,
  schedule_id TEXT,
  slot INTEGER,
  parent_run_id TEXT,
  request_id TEXT,
  session TEXT NOT NULL,
  inited INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL,
  data TEXT NOT NULL,
  UNIQUE(schedule_id, slot)
);
CREATE UNIQUE INDEX runs_one_running_per_lane ON runs(employee_id, lane) WHERE state = 'running';
INSERT INTO meta(key, value) VALUES ('settings', '{"maxConcurrentRuns":2,"claudePath":null,"dataDir":"/office","paused":false}');
INSERT INTO employees(id, slug, data) VALUES ('e1', 'ada', '{"id":"e1","slug":"ada","name":"Ada","title":"Analyst","description":"","objective":"Keep the numbers right.","managerId":null,"skills":{"builtins":true,"keys":[]},"clearance":"supervised","allowRules":[],"model":null,"effort":null,"workspaces":["/office/employees/e1/workspace"],"hue":200,"chatSession":"chat-e1","hiredAt":"2026-09-20T09:00:00Z"}');
INSERT INTO schedules(id, employee_id, last_slot, data) VALUES ('s1', 'e1', 1759050000000, '{"id":"s1","employeeId":"e1","label":"Inbox sweep","cron":"*/10 * * * *","instruction":"Sweep the inbox.","enabled":true,"misfire":"catchUp","condition":"./new-orders.sh"}');
INSERT INTO runs(id, employee_id, lane, state, session, inited, created_at, data) VALUES ('r1', 'e1', 'work', 'succeeded', 'r1', 1, 1759050000000, '{"id":"r1","employeeId":"e1","kind":{"type":"manual"},"prompt":"Check the numbers.","state":"succeeded","createdAt":"2026-09-28T09:00:00Z","startedAt":"2026-09-28T09:00:01Z","endedAt":"2026-09-28T09:05:00Z","turns":4,"durationMs":299000,"costUsd":0.12,"summary":"All good.","error":null,"needsYou":[]}');
"#,
    )
    .unwrap();
    drop(old);

    let db = Store::open(&path).unwrap();
    let mut st = db.conn.prepare("SELECT name FROM sqlite_master WHERE type = 'table'").unwrap();
    let tables: BTreeSet<String> = st.query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
    drop(st);
    for t in ["checks", "proposals", "skill_revisions", "requests", "news", "skill_use", "size_decisions", "condition_results"] {
        assert!(tables.contains(t), "{t} created");
    }
    let lane_index: Option<String> =
        db.conn.query_row("SELECT name FROM sqlite_master WHERE name = 'runs_one_running_per_lane'", [], |r| r.get(0)).optional().unwrap();
    assert_eq!(lane_index, None);

    assert!(db.size_decisions("e1").unwrap().is_empty(), "an office from before keeps no record of long skills");
    let (s, _) = db.schedule("s1").unwrap().unwrap();
    assert_eq!((s.condition.as_deref(), s.condition_log), (Some("./new-orders.sh"), None), "a routine's condition with no record yet");
    assert_eq!(db.condition_log("s1", "./new-orders.sh").unwrap(), None);
    assert!(db.record_condition("s1", "./new-orders.sh", Utc::now(), ConditionOutcome::Nothing, None).unwrap());
    assert_eq!(db.condition_log("s1", "./new-orders.sh").unwrap().map(|l| l.saved), Some(1), "and it counts from its first slot");

    let r = db.run("r1").unwrap().unwrap().run;
    assert!(r.allow_once.is_empty() && r.denials.is_empty() && r.skill_changes.is_empty() && r.attachments.is_empty());
    assert_eq!(r.proposed, None);
    let e = db.employee("e1").unwrap().unwrap();
    assert!(e.browser);
    assert!(e.auto_tidy);
    let s = db.settings().unwrap().unwrap();
    assert_eq!(s.max_concurrent_runs, 2);
    assert_eq!(s.backup, BackupSettings::default());
    assert_eq!(s.watch, WatchSettings::default());
    assert_eq!((s.notifications.mode, s.notifications.quiet), (NotifyMode::Batched, None));

    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn news_is_unread_until_marked() {
    let dir = temp_dir();
    let db = Store::open(&dir.join("office.db")).unwrap();
    let (ada, bo) = (employee("Ada", None), employee("Bo", None));
    let news = |text: &str, mins: i64| News {
        id: uuid::Uuid::new_v4().to_string(),
        employee_id: bo.id.clone(),
        from: ada.id.clone(),
        text: text.into(),
        created_at: Utc::now() - chrono::Duration::minutes(mins),
        read_at: None,
        read_in: None,
        sent_in: None,
        task: None,
    };
    let (later, earlier) = (news("The till is counted.", 5), news("The shelf is counted.", 10));
    db.save_news(&later).unwrap();
    db.save_news(&earlier).unwrap();
    let unread: Vec<String> = db.unread_news(&bo.id).unwrap().into_iter().map(|n| n.text).collect();
    assert_eq!(unread, vec!["The shelf is counted.", "The till is counted."], "oldest first");
    assert!(db.unread_news(&ada.id).unwrap().is_empty());
    db.save_news(&News { read_at: Some(Utc::now()), read_in: Some("r1".into()), ..earlier.clone() }).unwrap();
    assert_eq!(db.unread_news(&bo.id).unwrap(), vec![later.clone()]);

    // The run that showed it never started, so the next one shows it again.
    assert_eq!(db.unread_news_of("r2").unwrap(), 0);
    assert_eq!(db.unread_news_of("r1").unwrap(), 1);
    assert_eq!(db.unread_news(&bo.id).unwrap(), vec![earlier, later]);

    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn news_since_an_instant_counts_read_and_unread() {
    let dir = temp_dir();
    let db = Store::open(&dir.join("office.db")).unwrap();
    let (ada, bo) = (employee("Ada", None), employee("Bo", None));
    let news = |text: &str, mins: i64| News {
        id: uuid::Uuid::new_v4().to_string(),
        employee_id: bo.id.clone(),
        from: ada.id.clone(),
        text: text.into(),
        created_at: Utc::now() - chrono::Duration::minutes(mins),
        read_at: None,
        read_in: None,
        sent_in: None,
        task: None,
    };
    let (old, read, unread) = (news("The shelf is counted.", 30), news("The till is counted.", 10), news("The door is locked.", 5));
    db.save_news(&old).unwrap();
    db.save_news(&unread).unwrap();
    db.save_news(&News { read_at: Some(Utc::now()), read_in: Some("r1".into()), ..read.clone() }).unwrap();

    let since: Vec<String> = db.news_since(&bo.id, Utc::now() - chrono::Duration::minutes(20)).unwrap().into_iter().map(|n| n.text).collect();
    assert_eq!(since, vec!["The till is counted.", "The door is locked."], "read or not, oldest first, none from before");
    assert!(db.news_since(&ada.id, Utc::now() - chrono::Duration::minutes(20)).unwrap().is_empty());

    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn answered_cards_are_your_decisions_this_session_has_not_heard() {
    let dir = temp_dir();
    let db = Store::open(&dir.join("office.db")).unwrap();
    let ada = employee("Ada", None);
    let card = |question: &str, ask: CardAsk, how: AnswerHow, mins: i64, held: bool| {
        let mut c = Card::new(question, None, Some(format!("ask:{question}")), ask);
        c.answer = Some(CardAnswer { at: Utc::now() - chrono::Duration::minutes(mins), how, text: "Chose: Book.".into(), held });
        c
    };
    let choices = || CardAsk::Choices { choices: vec!["Book".into()], recommended: 0, details: vec![] };
    // This build first opened the office 25 minutes ago.
    db.set_meta("typed_answers_since", &(Utc::now() - chrono::Duration::minutes(25))).unwrap();
    let mut r = run(&ada, RunKind::Manual, RunState::Succeeded);
    // Raised before any of its cards was answered.
    r.created_at = Utc::now() - chrono::Duration::days(9);
    r.cards = vec![
        card("Book the room?", choices(), AnswerHow::Tapped, 30, false),
        card("Order lunch?", choices(), AnswerHow::Rejected, 10, false),
        card("Which caterer?", choices(), AnswerHow::Typed, 20, false),
        card("Which florist?", choices(), AnswerHow::Typed, 40, false),
        card("Print menus?", choices(), AnswerHow::Dismissed, 5, false),
        card("Move chairs?", choices(), AnswerHow::Replaced, 5, false),
        card("Hang the sign?", choices(), AnswerHow::Withdrawn, 5, false),
        card("Count the till?", choices(), AnswerHow::Tapped, 2, true),
        card("Sign in?", CardAsk::Chore { subject: "sign-in:example.com".into(), url: None }, AnswerHow::Tapped, 2, false),
        card("Sign in to the bank?", CardAsk::Chore { subject: "sign-in:bank".into(), url: None }, AnswerHow::Dismissed, 3, false),
        card("Paint the wall?", choices(), AnswerHow::Tapped, 60 * 24 * 8, false),
    ];
    assert!(db.insert_run(&r, "s1").unwrap());
    // Another run waiting on the same chore got the same Not now.
    let mut other = run(&ada, RunKind::Manual, RunState::Succeeded);
    other.created_at = Utc::now() - chrono::Duration::hours(1);
    other.cards = vec![card("Sign in to the bank?", CardAsk::Chore { subject: "sign-in:bank".into(), url: None }, AnswerHow::Dismissed, 3, false)];
    assert!(db.insert_run(&other, "s3").unwrap());
    let week = Utc::now() - chrono::Duration::days(7);
    let found: Vec<String> = db.answered_cards(&ada.id, week, "s2").unwrap().into_iter().map(|c| c.message).collect();
    assert_eq!(
        found,
        ["Sign in to the bank?", "Order lunch?", "Which caterer?", "Book the room?"],
        "your taps, words and noes this week, newest first, and each chore you said Not now to, once"
    );
    assert!(!found.contains(&"Which florist?".to_string()), "words typed before this build may be an older build's reply put on every card");
    let found: Vec<String> = db.answered_cards(&ada.id, week, "s1").unwrap().into_iter().map(|c| c.message).collect();
    assert_eq!(found, ["Sign in to the bank?"], "the session they came back to heard the rest, but a Not now on a chore sends it nothing");
    // Raising the same chore again settles the old Not now, however the new one went, even in a run made before it.
    let mut again = card("Sign in to the bank, please?", CardAsk::Chore { subject: "sign-in:bank".into(), url: None }, AnswerHow::Tapped, 1, false);
    other.cards.push(again.clone());
    db.save_run(&other).unwrap();
    let found: Vec<String> = db.answered_cards(&ada.id, week, "s2").unwrap().into_iter().map(|c| c.message).collect();
    assert_eq!(found, ["Order lunch?", "Which caterer?", "Book the room?"], "done since: {found:?}");
    again.answer = None;
    other.cards[1] = again;
    db.save_run(&other).unwrap();
    let found: Vec<String> = db.answered_cards(&ada.id, week, "s2").unwrap().into_iter().map(|c| c.message).collect();
    assert_eq!(found, ["Order lunch?", "Which caterer?", "Book the room?"], "still waiting: {found:?}");
    assert!(db.answered_cards(&employee("Bo", None).id, week, "s2").unwrap().is_empty());

    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_skill_keeps_its_latest_use() {
    let dir = temp_dir();
    let db = Store::open(&dir.join("office.db")).unwrap();
    let (used, since) = db.skill_use("e1").unwrap();
    assert!(used.is_empty() && since <= Utc::now());
    let at = |days: i64| Utc::now() - chrono::Duration::days(days);
    let (three, one, five) = (at(3), at(1), at(5));
    let skills = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<HashSet<_>>();
    db.record_skill_use("e1", &skills(&["ada-invoices", "ada-payroll"]), three).unwrap();
    db.record_skill_use("e1", &skills(&["ada-invoices"]), one).unwrap();
    db.record_skill_use("e1", &skills(&["ada-payroll"]), five).unwrap();
    let mut used: Vec<(String, i64)> = db.skill_use("e1").unwrap().0.into_iter().map(|(s, t)| (s, t.timestamp_millis())).collect();
    used.sort();
    assert_eq!(used, [("ada-invoices".to_string(), one.timestamp_millis()), ("ada-payroll".to_string(), three.timestamp_millis())], "an older use never hides a newer one");
    assert!(db.skill_use("e2").unwrap().0.is_empty());
    drop(db);
    let db = Store::open(&dir.join("office.db")).unwrap();
    assert_eq!(db.skill_use("e1").unwrap().1, since, "counting began once");
    db.conn.execute("DELETE FROM meta WHERE key = 'skill_use_counted_since'", []).unwrap();
    db.set_meta("skill_use_since", &at(90)).unwrap();
    drop(db);
    let db = Store::open(&dir.join("office.db")).unwrap();
    assert!(db.skill_use("e1").unwrap().1 > since, "an office that counted only the Skill tool starts counting again");

    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn taught_since_keeps_only_your_own_words() {
    let dir = temp_dir();
    let db = Store::open(&dir.join("office.db")).unwrap();
    let ada = employee("Ada", None);
    db.save_employee(&ada).unwrap();
    let report = run(&ada, RunKind::Manual, RunState::Succeeded);
    db.insert_run(&report, &report.id).unwrap();
    let reply = |prompt: &str, omega_wrote: bool| {
        let mut r = Run::new(&ada.id, RunKind::Reply { to_run_id: report.id.clone(), label: "Manual run".into(), task: false, card: false }, prompt.into(), Utc::now());
        r.omega_wrote = omega_wrote;
        db.insert_run(&r, &r.id).unwrap();
    };
    // An approval from the app, and a reply of yours wrapped because the report's session never started.
    reply("Pat allowed the build for this retry.", true);
    reply("Your report (Manual run):\n\nIt failed.\n\nPat's reply:\n\nTry the other folder.", false);
    let came = RunKind::Answered { asked_run_id: "r1".into(), from: "e0".into(), task: false, chat: false, thread: Some(report.id.clone()) };
    let mut answer = Run::new(&ada.id, came, "Bo answered your question.".into(), Utc::now());
    answer.omega_wrote = true;
    db.insert_run(&answer, &report.id).unwrap();

    let taught: Vec<String> = db.taught_since(&ada.id, None, Some(10)).unwrap().into_iter().map(|(_, t)| t).collect();
    assert_eq!(taught.len(), 1, "{taught:?}");
    assert!(taught[0].ends_with("Try the other folder."));

    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

fn tables(db: &Store) -> BTreeSet<String> {
    let mut st = db.conn.prepare("SELECT name FROM sqlite_master WHERE type IN ('table', 'index')").unwrap();
    let v = st.query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
    v
}

#[test]
fn a_briefs_table_is_left_alone() {
    let dir = temp_dir();
    let path = dir.join("office.db");
    let db = Store::open(&path).unwrap();
    let ada = employee("Ada", None);
    db.save_employee(&ada).unwrap();
    let done = run(&ada, RunKind::Manual, RunState::Succeeded);
    assert!(db.insert_run(&done, &done.id).unwrap());
    // As an older build left it.
    let brief = r#"{"id":"b1","employeeId":"e1","rootRunId":"r1","label":"Manual run","replies":1,"excerpt":"Done.","text":"Settled."}"#;
    db.conn
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS briefs(
  id TEXT PRIMARY KEY, employee_id TEXT NOT NULL, session TEXT NOT NULL, created_at INTEGER NOT NULL, consumed_at INTEGER, data TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS briefs_by_session ON briefs(employee_id, session, created_at);",
        )
        .unwrap();
    db.conn.execute("INSERT INTO briefs(id, employee_id, session, created_at, data) VALUES ('b1', 'e1', 's1', 1, ?)", [brief]).unwrap();
    drop(db);

    let db = Store::open(&path).unwrap();
    assert_eq!(db.run(&done.id).unwrap().unwrap().run, done);
    assert_eq!(ids(&db.recent_runs(None, 10).unwrap()), ids(&[done]));
    let t = tables(&db);
    assert!(t.contains("briefs") && t.contains("briefs_by_session"), "the briefs table stays");
    let rows: Vec<(String, String)> = {
        let mut st = db.conn.prepare("SELECT id, data FROM briefs").unwrap();
        let v = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().collect::<rusqlite::Result<_>>().unwrap();
        v
    };
    assert_eq!(rows, vec![("b1".to_string(), brief.to_string())]);

    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_fresh_office_has_no_briefs_table() {
    let dir = temp_dir();
    let db = Store::open(&dir.join("office.db")).unwrap();
    let t = tables(&db);
    assert!(t.contains("runs"));
    assert!(!t.contains("briefs") && !t.contains("briefs_by_session"));

    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

fn with_card(mut r: Run, ask: CardAsk, answered: bool) -> Run {
    let mut card = Card::new("Needs you.", None, Some("ask:boost".into()), ask);
    card.answer = answered.then(|| CardAnswer { at: Utc::now(), how: AnswerHow::Tapped, text: "Chose: Not now.".into(), held: false });
    r.cards = vec![card];
    r
}

#[test]
fn a_runs_one_card_becomes_its_list_once() {
    let dir = temp_dir();
    let db = Store::open(&dir.join("office.db")).unwrap();
    let ada = employee("Ada", None);
    db.save_employee(&ada).unwrap();
    let old = |id: &str, card: serde_json::Value| {
        let mut v = serde_json::to_value(run(&ada, RunKind::Manual, RunState::Succeeded)).unwrap();
        v["id"] = id.into();
        v.as_object_mut().unwrap().remove("cards");
        v["card"] = card;
        raw(&db, &ada, id, "succeeded", id, &v.to_string());
    };
    old("chore", serde_json::json!({ "message": "Open Chrome.", "ask": { "type": "chore", "subject": "chrome" }, "answer": null }));
    old("choice", serde_json::json!({ "message": "Boost?", "ask": { "type": "choices", "choices": ["No", "Yes"], "recommended": 0 }, "answer": null }));
    old("none", serde_json::Value::Null);
    db.conn.execute("DELETE FROM meta WHERE key = 'cards_listed'", []).unwrap();
    db.migrate_cards().unwrap();
    let get = |id: &str| db.run(id).unwrap().unwrap().run;
    assert_eq!(get("chore").cards[0].key.as_deref(), Some("chore:chrome"), "a chore gets its key");
    assert_eq!(get("choice").cards.len(), 1);
    assert!(get("none").cards.is_empty());
    let raw_json: String = db.conn.query_row("SELECT data FROM runs WHERE id = 'choice'", [], |r| r.get(0)).unwrap();
    assert!(!raw_json.contains("\"card\""), "{raw_json}");
    assert_eq!(ids(&db.open_topic_runs("chore:chrome").unwrap()), ids(&[get("chore")]));
    assert_eq!(ids(&db.open_cards(&ada.id).unwrap()), ids(&[get("chore"), get("choice")]));
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn revisions_of_dependency_and_data_files_are_dropped_once() {
    let dir = temp_dir();
    let db = Store::open(&dir.join("office.db")).unwrap();
    let ada = employee("Ada", None);
    db.save_employee(&ada).unwrap();
    let revise = |skill: &str, file: &str| {
        let change = SkillChange { skill: skill.into(), file: file.into(), change: ChangeKind::Added };
        db.insert_revision(&ada.id, &SkillRevision { change, id: uuid::Uuid::new_v4().to_string(), run_id: None, at: Utc::now(), before: None, after: Some("x".into()) }).unwrap();
    };
    let left_out = ["node_modules/left-pad/index.js", "scripts/__pycache__/a.pyc", ".venv/lib/x.py", ".git/HEAD", "data/pull.json", "log.JSONL", "rates.csv"];
    let kept = ["SKILL.md", "scripts/fetch.py", "examples.md", ".github/notes.md", "jsonfeed.md"];
    for f in left_out.iter().chain(&kept) {
        revise("ada-reports", f);
    }
    revise(crate::own_skills::NOTES, "rates.csv.md");
    db.conn.execute("DELETE FROM meta WHERE key = 'unrecorded_revisions_dropped'", []).unwrap();
    db.drop_unrecorded_revisions().unwrap();
    let files = || db.revisions(&ada.id).unwrap().into_iter().map(|r| r.change.file).collect::<BTreeSet<_>>();
    let mut want: BTreeSet<String> = kept.iter().map(|f| f.to_string()).collect();
    want.insert("rates.csv.md".into());
    assert_eq!(files(), want);
    revise("ada-reports", "late.json");
    db.drop_unrecorded_revisions().unwrap();
    assert!(files().contains("late.json"), "it runs once");
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_approved_tidy_filed_with_an_open_card_comes_back_once() {
    let dir = temp_dir();
    let db = Store::open(&dir.join("office.db")).unwrap();
    let ada = employee("Ada", None);
    db.save_employee(&ada).unwrap();
    let filed = |answer: Option<CardAnswer>| {
        let mut r = run(&ada, RunKind::Tidy { reason: TidyReason::Auto, signature: vec![], plan: None }, RunState::Succeeded);
        let card = Card { answer, ..Card::new("Add to the company page?", None, Some("company:tools".into()), CardAsk::Question) };
        r.needs_you = vec![card.message.clone(), "Proposes bigger changes that need your OK.".into()];
        r.cards = vec![card];
        r.proposed = Some("Split the pricing skill.".into());
        r.approved_at = Some(Utc::now());
        r.archived_at = r.approved_at;
        assert!(db.insert_run(&r, &r.id).unwrap());
        r.id
    };
    let (hidden, answered) = (filed(None), filed(Some(CardAnswer { at: Utc::now(), how: AnswerHow::Tapped, text: "Chose: Add it.".into(), held: false })));
    db.conn.execute("DELETE FROM meta WHERE key = 'hidden_cards_surfaced'", []).unwrap();
    db.surface_hidden_cards().unwrap();
    let get = |id: &str| db.run(id).unwrap().unwrap().run;
    assert!(get(&hidden).archived_at.is_none(), "the card you never saw is back in the Inbox");
    assert_eq!(get(&hidden).needs_you, vec!["Add to the company page?".to_string()], "and only it asks you: the plan is approved");
    assert!(get(&answered).archived_at.is_some(), "one you answered stays filed");
    let late = filed(None);
    db.surface_hidden_cards().unwrap();
    assert!(get(&late).archived_at.is_some(), "it runs once");
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn open_cards_are_found_by_chore_and_by_schedule() {
    let dir = temp_dir();
    let db = Store::open(&dir.join("office.db")).unwrap();
    let ada = employee("Ada", None);
    db.save_employee(&ada).unwrap();
    let chrome = || CardAsk::Chore { subject: "chrome".into(), url: None };
    let choices = || CardAsk::Choices { choices: vec!["Not now".into(), "Go".into()], recommended: 0, details: vec![] };
    let insert = |r: Run| {
        assert!(db.insert_run(&r, &r.id).unwrap());
        r
    };
    let waiting = insert(with_card(run(&ada, RunKind::Manual, RunState::Failed), chrome(), false));
    insert(with_card(run(&ada, RunKind::Manual, RunState::Succeeded), chrome(), true));
    let held = insert(with_card(run(&ada, RunKind::Manual, RunState::Queued), chrome(), false));
    insert(with_card(run(&ada, RunKind::Manual, RunState::Running), chrome(), false));
    insert(with_card(run(&ada, RunKind::Chat, RunState::Succeeded), chrome(), false));
    insert(with_card(run(&ada, RunKind::Manual, RunState::Succeeded), CardAsk::Chore { subject: "sign-in:acme".into(), url: None }, false));
    insert(with_card(run(&ada, RunKind::Manual, RunState::Succeeded), choices(), false));
    assert_eq!(ids(&db.open_topic_runs("chore:chrome").unwrap()), ids(&[waiting, held]), "a run held for the usage limit still waits; a chat turn never does");

    let line = |answered: bool| {
        let mut r = with_card(run(&ada, RunKind::Manual, RunState::Succeeded), choices(), answered);
        r.cards[0].proposal = Some(Proposal::CompanyLine { section: "Who to ask".into(), line: "Bo signs off refunds.".into(), replaces: vec![] });
        insert(r)
    };
    let proposed = line(false);
    line(true);
    assert_eq!(ids(&db.open_company_line_runs().unwrap()), ids(&[proposed]), "only the line still waiting, not other cards");

    let at = |mins: i64| Utc::now() - chrono::Duration::minutes(mins);
    let scheduled = |id: &str, mins: i64, ask: CardAsk, answered: bool| {
        let kind = RunKind::Scheduled { schedule_id: id.into(), slot: at(mins), label: "Sweep".into(), quiet: true, model: None, effort: None, review: false, office: false };
        let mut r = run(&ada, kind, RunState::Succeeded);
        r.created_at = at(mins);
        insert(with_card(r, ask, answered))
    };
    let older = scheduled("s1", 30, choices(), false);
    let items = CardAsk::Items { verb: "Post".into(), items: vec![CardItem { id: "d1".into(), text: "Draft".into(), about: None, recommended: true, file: None, when: None, edited: false }] };
    let older_items = scheduled("s1", 20, items, false);
    scheduled("s1", 15, choices(), true);
    // Put off with Later, it still waits on you.
    let mut put_off = scheduled("s1", 14, choices(), true);
    put_off.cards[0].back_at = Some(at(-60));
    db.save_run(&put_off).unwrap();
    scheduled("s1", 12, chrome(), false);
    scheduled("s2", 10, choices(), false);
    let newer = scheduled("s1", 5, choices(), false);
    let found = db.open_cards_of_schedule("s1", newer.created_at).unwrap();
    assert_eq!(found.iter().map(|r| r.id.clone()).collect::<Vec<_>>(), vec![older.id, older_items.id, put_off.id]);

    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cards_said_later_to_parked_and_withdrawn_are_found() {
    let dir = temp_dir();
    let db = Store::open(&dir.join("office.db")).unwrap();
    let (ada, bo) = (employee("Ada", None), employee("Bo", None));
    db.save_employee(&ada).unwrap();
    db.save_employee(&bo).unwrap();
    let now = Utc::now();
    let insert = |e: &Employee, state: RunState, mins: i64, f: &dyn Fn(&mut Card)| {
        let mut r = with_card(run(e, RunKind::Manual, state), CardAsk::Choices { choices: vec!["Go".into()], recommended: 0, details: vec![] }, true);
        r.created_at = now - chrono::Duration::minutes(mins);
        f(&mut r.cards[0]);
        assert!(db.insert_run(&r, &r.id).unwrap());
        r
    };
    // Due a moment ago, a fraction of a second from now, and tomorrow; one is due but still working.
    let due = insert(&ada, RunState::Succeeded, 30, &|c| c.back_at = Some(now - chrono::Duration::milliseconds(1500)));
    let just = insert(&ada, RunState::Succeeded, 20, &|c| c.back_at = Some(now + chrono::Duration::milliseconds(300)));
    let tomorrow = insert(&ada, RunState::Succeeded, 10, &|c| c.back_at = Some(now + chrono::Duration::days(1)));
    insert(&ada, RunState::Running, 5, &|c| c.back_at = Some(now - chrono::Duration::hours(1)));
    assert_eq!(ids(&db.cards_due_back(now).unwrap()), ids(std::slice::from_ref(&due)));
    assert_eq!(ids(&db.cards_due_back(now + chrono::Duration::seconds(1)).unwrap()), ids(&[due.clone(), just.clone()]));

    let older = insert(&ada, RunState::Succeeded, 40, &|c| c.parked = true);
    let newer = insert(&bo, RunState::Succeeded, 1, &|c| c.parked = true);
    // Put off or parked, a card still waits on you: a newer one about the same thing replaces it, and an answer reaches it.
    assert_eq!(ids(&db.open_topic_runs("ask:boost").unwrap()), ids(&[due, just, tomorrow, older.clone(), newer.clone()]));
    assert_eq!(db.parked_runs().unwrap().iter().map(|r| r.id.clone()).collect::<Vec<_>>(), vec![newer.id.clone(), older.id.clone()], "newest first");
    db.depart_employee(&bo.id, now).unwrap();
    assert_eq!(ids(&db.parked_runs().unwrap()), ids(&[older]), "only people still here");

    let withdrawn = |mins: i64| move |c: &mut Card| c.answer = Some(CardAnswer { at: now - chrono::Duration::minutes(mins), how: AnswerHow::Withdrawn, text: "Settled.".into(), held: false });
    insert(&ada, RunState::Succeeded, 50, &withdrawn(30));
    assert!(!db.withdrew_since(&ada.id, "ask:boost", now - chrono::Duration::minutes(15)).unwrap(), "half an hour ago");
    insert(&ada, RunState::Succeeded, 50, &withdrawn(5));
    assert!(db.withdrew_since(&ada.id, "ask:boost", now - chrono::Duration::minutes(15)).unwrap());
    assert!(!db.withdrew_since(&bo.id, "ask:boost", now - chrono::Duration::minutes(15)).unwrap(), "someone else's");
    assert!(!db.withdrew_since(&ada.id, "ask:other", now - chrono::Duration::minutes(15)).unwrap());
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_due_check_is_run_once() {
    let dir = temp_dir();
    let db = Store::open(&dir.join("office.db")).unwrap();
    let ada = employee("Ada", None);
    db.save_employee(&ada).unwrap();
    let now = Utc::now();
    let check = |state: CheckState, due_at: Ts| {
        let c = Check {
            id: uuid::Uuid::new_v4().to_string(),
            employee_id: ada.id.clone(),
            what: "Did the fix hold".into(),
            how: "Rerun the weekly report".into(),
            due_at,
            state,
            created_at: now - chrono::Duration::days(3),
            run_id: None,
            closed_at: None,
            result: None,
            pr: None,
            wait: None,
            work: None,
        };
        db.save_check(&c).unwrap();
        c
    };
    let hour = chrono::Duration::hours(1);
    let due = check(CheckState::Open, now - hour);
    let later = check(CheckState::Open, now + hour);
    check(CheckState::Done, now - hour);
    check(CheckState::Dropped, now - hour);
    let to_run = |db: &Store| db.checks_to_run(now).unwrap().into_iter().map(|c| c.id).collect::<Vec<_>>();
    let ahead = |db: &Store| db.checks_ahead(&ada.id).unwrap().into_iter().map(|c| c.id).collect::<Vec<_>>();
    assert_eq!((to_run(&db), ahead(&db)), (vec![due.id.clone()], vec![due.id.clone(), later.id.clone()]));

    let kind = RunKind::Scheduled { schedule_id: format!("{CHECK_PREFIX}{}", due.id), slot: due.due_at, label: "Check: Did the fix hold".into(), quiet: true, model: None, effort: None, review: false, office: false };
    let first = Run::new(&ada.id, kind.clone(), "go".into(), now);
    assert!(db.insert_run(&first, &first.id).unwrap());
    assert_eq!((to_run(&db), ahead(&db)), (vec![], vec![later.id.clone()]));
    let again = Run::new(&ada.id, kind, "go".into(), now);
    assert!(!db.insert_run(&again, &again.id).unwrap());

    // One set in a conversation comes back into it as a turn, which is its run for that date and no later one.
    let asked = check(CheckState::Open, now - hour);
    let reply = RunKind::Reply { to_run_id: first.id.clone(), label: "Check".into(), task: false, card: false };
    let turn = |at: Ts| Run { check: Some(asked.id.clone()), ..Run::new(&ada.id, reply.clone(), "go".into(), at) };
    let earlier = turn(now - hour * 2);
    assert!(db.insert_run(&earlier, &earlier.id).unwrap());
    assert_eq!(to_run(&db), vec![asked.id.clone()], "a turn before its date was for an earlier one");
    let back = turn(now);
    assert!(db.insert_run(&back, &back.id).unwrap());
    assert_eq!((to_run(&db), ahead(&db)), (vec![], vec![later.id.clone()]));
    db.save_check(&Check { due_at: now + hour * 2, ..asked.clone() }).unwrap();
    assert_eq!(ahead(&db), vec![later.id, asked.id.clone()], "set again for a later day, it runs again");

    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

/// One of each kind of run. `i` makes its ids unique, since `insert_run` skips a second run of the
/// same schedule slot or follow-up.
fn every_kind(i: usize) -> Vec<RunKind> {
    let slot = Utc::now();
    let person = || "p1".to_string();
    vec![
        RunKind::Manual,
        RunKind::Chat,
        RunKind::Scheduled { schedule_id: format!("loud-{i}"), slot, label: "Sweep".into(), quiet: false, model: None, effort: None, review: false, office: false },
        RunKind::Scheduled { schedule_id: format!("quiet-{i}"), slot, label: "Sweep".into(), quiet: true, model: None, effort: None, review: false, office: false },
        RunKind::Scheduled { schedule_id: format!("review-{i}"), slot, label: "Weekly review".into(), quiet: false, model: None, effort: None, review: true, office: false },
        RunKind::Scheduled { schedule_id: format!("{CHECK_PREFIX}short-{i}"), slot, label: "Check: Did it ship".into(), quiet: true, model: None, effort: None, review: false, office: false },
        RunKind::Scheduled { schedule_id: format!("{CHECK_PREFIX}long-{i}"), slot, label: "Check: Did it ship".into(), quiet: true, model: None, effort: None, review: false, office: false },
        RunKind::Delegated { parent_run_id: format!("parent-{i}") },
        RunKind::Asked { parent_run_id: format!("parent-{i}"), asked_by: "e0".into(), task: false },
        RunKind::Answered { asked_run_id: format!("asked-{i}"), from: "e0".into(), task: false, chat: false, thread: None },
        RunKind::Answered { asked_run_id: format!("asked-chat-{i}"), from: "e0".into(), task: true, chat: true, thread: None },
        RunKind::Answered { asked_run_id: format!("asked-thread-{i}"), from: "e0".into(), task: false, chat: false, thread: Some(format!("task-{i}")) },
        RunKind::FollowUp { request_id: format!("request-{i}"), person_id: person() },
        RunKind::Organize { imported: vec![], settled: false },
        RunKind::Reply { to_run_id: format!("root-{i}"), label: "Manual run".into(), task: false, card: false },
        RunKind::Reply { to_run_id: format!("card-{i}"), label: "Sweep".into(), task: false, card: true },
        RunKind::Task { label: "Draft it".into(), from: None, context: String::new() },
        RunKind::HireDecided { proposal_id: format!("proposal-{i}"), approved: true },
        RunKind::Tidy { reason: TidyReason::Auto, signature: vec![], plan: None },
        RunKind::ReplyCheck { request_id: format!("request-{i}"), person_id: person() },
        RunKind::WaitLook { check_id: format!("wait-{i}") },
        RunKind::Nudge { request_id: format!("request-{i}"), person_id: person() },
        RunKind::Unanswered { request_id: format!("request-{i}"), person_id: person() },
    ]
}

#[test]
fn the_inbox_query_matches_reaches_you() {
    let dir = temp_dir();
    let db = Store::open(&dir.join("office.db")).unwrap();
    let ada = employee("Ada", None);
    let bo = employee("Bo", Some(&ada.id));
    db.save_employee(&ada).unwrap();
    db.save_employee(&bo).unwrap();
    let states = [RunState::Queued, RunState::Running, RunState::Succeeded, RunState::Failed, RunState::Cancelled, RunState::Lost];
    let denial = Denial { tool: "Bash".into(), brief: "rm -rf build".into(), suggested_rule: "Bash(rm:*)".into() };

    let mut all = vec![];
    let mut i = 0;
    for e in [&ada, &bo] {
        for state in states {
            for flag in [false, true] {
                for blocked in [false, true] {
                    i += 1;
                    for (j, kind) in every_kind(i).into_iter().enumerate() {
                        let mut r = run(e, kind, state);
                        // A due check's run that worked for long reports like other work.
                        if r.kind.check_id().is_some_and(|c| c.starts_with("long")) {
                            r.duration_ms = Some(threads::CHECK_QUIET_MS + 1);
                        }
                        if flag {
                            r.needs_you = vec!["Look at this.".into()];
                        }
                        if j % 2 == 0 {
                            r.replied_at = Some(Utc::now());
                        }
                        r.steered = (i + j) % 3 == 0;
                        if blocked {
                            r.denials = vec![denial.clone()];
                        }
                        assert!(db.insert_run(&r, &r.id).unwrap(), "inserted {:?}", r.kind);
                        all.push(r);
                    }
                }
            }
        }
    }

    let got = ids(&db.finished_root_runs(std::slice::from_ref(&ada.id), &[ada.id.clone(), bo.id.clone()]).unwrap());
    let want: BTreeSet<String> =
        all.iter().filter(|r| threads::reaches_you(r, false, r.employee_id == ada.id) && threads::could_need_you(r)).map(|r| r.id.clone()).collect();
    let differ: Vec<String> = all
        .iter()
        .filter(|r| got.contains(&r.id) != want.contains(&r.id))
        .map(|r| format!("{:?} {:?} needs_you {} denials {} top {}", r.kind, r.state, r.needs_you.len(), r.denials.len(), r.employee_id == ada.id))
        .collect();
    assert!(differ.is_empty(), "the query and reaches_you differ on {differ:#?}");
    assert!(!want.is_empty());

    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_routine_line_counts_what_its_runs_did_since_it_began() {
    let dir = temp_dir();
    let db = Store::open(&dir.join("office.db")).unwrap();
    // Ada reports to you, Bo to Ada, and Cy to a person in the team who is no agent.
    // Ada is autonomous, so her routine's condition runs.
    let mut ada = employee("Ada", None);
    ada.clearance = Clearance::Autonomous;
    let bo = employee("Bo", Some(&ada.id));
    let cy = employee("Cy", Some("person-lena"));
    for e in [&ada, &bo, &cy] {
        db.save_employee(e).unwrap();
    }
    let t = Utc::now();
    let schedule = |id: &str, e: &Employee, label: &str, quiet: bool, review: bool, set_by_manager: bool| Schedule {
        id: id.into(),
        employee_id: e.id.clone(),
        label: label.into(),
        cron: "0 9 * * *".into(),
        instruction: "Go.".into(),
        enabled: id != "off",
        created_at: Some(t),
        misfire: Misfire::CatchUp,
        quiet,
        model: None,
        effort: None,
        review,
        active_hours: false,
        condition: (id == "post").then(|| "test -s new.txt".into()),
        condition_log: None,
        set_by_manager,
        unattended: false,
        next_fire: None,
        office: id == "monthly",
    };
    let schedules = [
        schedule("sweep", &ada, "Sweep", true, false, false),
        schedule("post", &ada, "Post", false, false, false),
        schedule("review", &ada, "Weekly review", false, true, false),
        schedule("off", &ada, "Fresh", false, false, false),
        schedule("triage", &bo, "Zoë's triage", false, false, true),
        schedule("cy", &cy, "Digest", false, false, true),
        schedule("monthly", &ada, "Office review", false, false, false),
    ];
    for s in &schedules {
        db.save_schedule(s, t).unwrap();
    }
    let mut finished: Vec<Run> = vec![];
    let mut insert = |e: &Employee, s: &Schedule, state: RunState, hours: i64, edit: &dyn Fn(&mut Run)| {
        let at = t - chrono::Duration::hours(hours);
        let kind = RunKind::Scheduled { schedule_id: s.id.clone(), slot: at, label: s.label.clone(), quiet: s.quiet, model: None, effort: None, review: s.review, office: s.office };
        let mut r = run(e, kind, state);
        r.created_at = at;
        r.cost_usd = Some(0.25);
        edit(&mut r);
        assert!(db.insert_run(&r, &r.id).unwrap());
        if state.is_finished() {
            finished.push(r.clone());
        }
        r
    };
    let decide = |r: &mut Run| {
        r.cards = vec![Card::new("Send it?", None, Some("ask:send".into()), CardAsk::Choices { choices: vec!["Send".into()], recommended: 0, details: vec![] })];
        r.needs_you = vec!["Send it?".into()];
    };
    let news = |r: &mut Run| r.cards = vec![Card::new("Sent.", None, None, CardAsk::News)];
    let [sweep, post, review, _, triage, digest, monthly] = &schedules;

    // Ada's quiet sweep: once flagged, once blocked on a tool, once written into, three quiet passes, an older
    // failure, a stopped run and its newest run lost. One more is still running and not counted.
    insert(&ada, sweep, RunState::Succeeded, 9, &|r| r.needs_you = vec!["Look at this.".into()]);
    insert(&ada, sweep, RunState::Succeeded, 8, &|r| r.denials = vec![Denial { tool: "Bash".into(), brief: "rm".into(), suggested_rule: "Bash(rm:*)".into() }]);
    insert(&ada, sweep, RunState::Succeeded, 7, &|r| r.steered = true);
    let delegator = insert(&ada, sweep, RunState::Succeeded, 6, &news);
    let asker = insert(&ada, sweep, RunState::Succeeded, 5, &|_| {});
    let tasker = insert(&ada, sweep, RunState::Succeeded, 4, &|_| {});
    insert(&ada, sweep, RunState::Failed, 3, &|_| {});
    insert(&ada, sweep, RunState::Cancelled, 2, &|_| {});
    insert(&ada, sweep, RunState::Lost, 1, &|_| {});
    // The usage limit stopped one: it ran, but it is no failure.
    insert(&ada, sweep, RunState::Failed, 10, &|r| r.limited = true);
    insert(&ada, sweep, RunState::Running, 0, &|_| {});
    // Its hand-offs: work delegated and a task handed over count, a question to a colleague does not.
    insert(&bo, triage, RunState::Succeeded, 30, &|_| {});
    for (parent, kind) in [
        (&delegator, RunKind::Delegated { parent_run_id: delegator.id.clone() }),
        (&asker, RunKind::Asked { parent_run_id: asker.id.clone(), asked_by: ada.id.clone(), task: false }),
        (&tasker, RunKind::Asked { parent_run_id: tasker.id.clone(), asked_by: ada.id.clone(), task: true }),
        (&tasker, RunKind::Asked { parent_run_id: tasker.id.clone(), asked_by: ada.id.clone(), task: true }),
    ] {
        let mut h = run(&bo, kind, RunState::Succeeded);
        h.created_at = parent.created_at;
        assert!(db.insert_run(&h, &h.id).unwrap());
    }
    // Ada's post reports to you every run; it asked you to decide twice (a question is no decision) and failed
    // once, not last: the usage limit stopped its newest run.
    insert(&ada, post, RunState::Succeeded, 4, &|r| r.cards = vec![Card::new("Which studio?", None, None, CardAsk::Question)]);
    insert(&ada, post, RunState::Succeeded, 3, &decide);
    insert(&ada, post, RunState::Failed, 2, &|_| {});
    insert(&ada, post, RunState::Succeeded, 1, &decide);
    insert(&ada, post, RunState::Failed, 0, &|r| r.limited = true);
    insert(&ada, review, RunState::Succeeded, 1, &|_| {});
    // A due check is no routine's run.
    let mut check = run(&ada, RunKind::Scheduled { schedule_id: "check:c1".into(), slot: t, label: "Check".into(), quiet: true, model: None, effort: None, review: false, office: false }, RunState::Succeeded);
    check.created_at = t;
    assert!(db.insert_run(&check, &check.id).unwrap());
    // Nor is the office review, which looks across the whole office.
    insert(&ada, monthly, RunState::Succeeded, 1, &|_| {});
    // Bo's routine, set by Ada, reaches you only when it flags something.
    insert(&bo, triage, RunState::Succeeded, 3, &decide);
    insert(&bo, triage, RunState::Succeeded, 2, &|r| r.needs_you = vec!["Zoë asked for a refund.".into()]);
    insert(&bo, triage, RunState::Succeeded, 1, &|_| {});
    // Cy's routine reports to the person Cy reports to, so it reaches you only when it flags something.
    insert(&cy, digest, RunState::Succeeded, 2, &|r| r.needs_you = vec!["The digest is late.".into()]);
    insert(&cy, digest, RunState::Succeeded, 1, &|_| {});

    let lines = db.routine_lines(None).unwrap();
    // Runs, reached you, handed on, failed, asked; whether the last failed; who set it.
    let seen: Vec<(&str, [u32; 5], bool, Option<&str>)> =
        lines.iter().map(|l| (l.schedule_id.as_str(), [l.runs, l.reached_you, l.handed_on, l.failed, l.asked], l.last_failed, l.set_by.as_deref())).collect();
    assert_eq!(
        seen,
        vec![
            ("sweep", [10, 7, 2, 2, 0], true, None),
            ("post", [5, 5, 0, 1, 2], false, None),
            ("review", [1, 1, 0, 0, 0], false, None),
            ("off", [0, 0, 0, 0, 0], false, None),
            ("triage", [4, 2, 0, 0, 1], false, Some("Ada")),
            ("cy", [2, 1, 0, 0, 0], false, None),
        ],
        "every routine in the order it was set up, the one with no runs too, and never the office review; a person who is no agent sets nothing"
    );
    let triage_line = lines.iter().find(|l| l.schedule_id == "triage").unwrap();
    assert_eq!((triage_line.label.as_str(), triage_line.employee_id.as_str()), ("Zoë's triage", bo.id.as_str()), "a name with an accent reads back whole");
    let sweep_line = lines.iter().find(|l| l.schedule_id == "sweep").unwrap();
    assert!((sweep_line.cost_usd - 10.0 * 0.25).abs() < 1e-9, "{}", sweep_line.cost_usd);
    let off = lines.iter().find(|l| l.schedule_id == "off").unwrap();
    assert!(!off.enabled && off.created_at.is_some() && off.cost_usd == 0.0);
    let post_line = lines.iter().find(|l| l.schedule_id == "post").unwrap();
    assert!(post_line.checks_first);
    assert_eq!(post_line.condition_log, None, "a condition that has not run yet has nothing to say");
    assert!(lines.iter().filter(|l| l.schedule_id != "post").all(|l| !l.checks_first && l.condition_log.is_none()));
    assert_eq!(db.routine_lines(Some(&bo.id)).unwrap().len(), 1);
    // Once it runs, the line carries what the routine's current condition came to, as the routine itself shows it.
    assert!(db.record_condition("post", "test -s new.txt", t, ConditionOutcome::Nothing, None).unwrap());
    assert!(db.record_condition("post", "test -s new.txt", t, ConditionOutcome::Failed, Some("it stopped with exit code 2")).unwrap());
    let logged = db.routine_lines(Some(&ada.id)).unwrap().into_iter().find(|l| l.schedule_id == "post").unwrap().condition_log;
    assert_eq!(logged, db.condition_log("post", "test -s new.txt").unwrap());
    let logged = logged.unwrap();
    assert_eq!((logged.saved, logged.failures, logged.last_outcome, logged.last_failure.as_deref()), (1, 1, ConditionOutcome::Failed, Some("it stopped with exit code 2")));
    // Supervised, her routine runs every slot without its check, so the line says nothing of one.
    db.save_employee(&Employee { clearance: Clearance::Supervised, ..ada.clone() }).unwrap();
    let post_line = db.routine_lines(Some(&ada.id)).unwrap().into_iter().find(|l| l.schedule_id == "post").unwrap();
    assert!(!post_line.checks_first && post_line.condition_log.is_none(), "a supervised employee's routine never checks first");

    // Reached you agrees with the Inbox's own rule, run by run, and with its own idea of who reports to you.
    let top_ids = crate::office::Office::top_ids(&[ada.clone(), bo.clone(), cy.clone()]);
    assert_eq!(top_ids.len(), 1);
    for l in &lines {
        let top = top_ids.contains(&l.employee_id);
        let inbox = finished
            .iter()
            .filter(|r| matches!(&r.kind, RunKind::Scheduled { schedule_id, .. } if *schedule_id == l.schedule_id) && threads::reaches_you(r, false, top)).count();
        assert_eq!(l.reached_you as usize, inbox, "{}", l.label);
    }
    let newest: Vec<RunState> = db.newest_schedule_runs("sweep", 2).unwrap().into_iter().map(|r| r.state).collect();
    assert_eq!(newest, vec![RunState::Lost, RunState::Cancelled], "finished runs only, newest first");
}

#[test]
fn the_weekly_review_counts() {
    let dir = temp_dir();
    let db = Store::open(&dir.join("office.db")).unwrap();
    let (ada, bo) = (employee("Ada", None), employee("Bo", Some("x")));
    db.save_employee(&ada).unwrap();
    db.save_employee(&bo).unwrap();
    let at = |hours: i64| Utc::now() - chrono::Duration::hours(hours);
    let since = at(24 * 7);
    let insert = |e: &Employee, kind: RunKind, state: RunState, hours: i64| {
        let mut r = run(e, kind, state);
        r.created_at = at(hours);
        assert!(db.insert_run(&r, &r.id).unwrap());
        r
    };
    let scheduled = |id: &str, label: &str, quiet: bool, review: bool, hours: i64| RunKind::Scheduled {
        schedule_id: id.into(),
        slot: at(hours),
        label: label.into(),
        quiet,
        model: None,
        effort: None,
        review,
        office: false,
    };
    insert(&ada, scheduled("s1", "Sweep", true, false, 1), RunState::Succeeded, 1);
    let mut notified = run(&ada, scheduled("s1", "Sweep", true, false, 2), RunState::Succeeded);
    notified.created_at = at(2);
    notified.needs_you = vec!["Look at this.".into()];
    assert!(db.insert_run(&notified, &notified.id).unwrap());
    let asker = insert(&ada, scheduled("s1", "Sweep", true, false, 3), RunState::Succeeded, 3);
    insert(&bo, RunKind::Asked { parent_run_id: asker.id.clone(), asked_by: ada.id.clone(), task: false }, RunState::Succeeded, 3);
    insert(&ada, scheduled("s1", "Sweep", true, false, 4), RunState::Failed, 4);
    insert(&ada, scheduled("s1", "Sweep", true, false, 300), RunState::Succeeded, 300);
    insert(&ada, scheduled("s1", "Sweep", true, false, 0), RunState::Queued, 0);
    insert(&ada, scheduled("s2", "Post", false, false, 5), RunState::Succeeded, 5);
    insert(&ada, scheduled("r1", "Weekly review", false, true, 6), RunState::Succeeded, 6);
    insert(&ada, scheduled("check:c1", "Check: Did it hold", true, false, 7), RunState::Succeeded, 7);
    insert(&bo, scheduled("s3", "Bo's sweep", true, false, 8), RunState::Succeeded, 8);

    let counts: Vec<(String, bool, u32, u32, u32)> =
        db.routine_counts(Some(&ada.id), since).unwrap().into_iter().map(|c| (c.label, c.quiet, c.runs, c.reached, c.failed)).collect();
    assert_eq!(counts, vec![("Sweep".to_string(), true, 4, 2, 1), ("Post".to_string(), false, 1, 0, 0)]);

    let delegated = insert(&ada, RunKind::Delegated { parent_run_id: "p1".into() }, RunState::Succeeded, 10);
    let chat = insert(&ada, RunKind::Chat, RunState::Succeeded, 10);
    let tidy = insert(&ada, RunKind::Tidy { reason: TidyReason::Auto, signature: vec![], plan: None }, RunState::Succeeded, 10);
    let revise = |r: &Run, skill: &str, hours: i64| {
        let change = SkillChange { skill: skill.into(), file: "SKILL.md".into(), change: ChangeKind::Modified };
        let rev = SkillRevision { change, id: uuid::Uuid::new_v4().to_string(), run_id: Some(r.id.clone()), at: at(hours), before: None, after: Some("x".into()) };
        db.insert_revision(&ada.id, &rev).unwrap();
        rev.id
    };
    let older = revise(&delegated, "ops", 9);
    revise(&chat, "ops", 8);
    revise(&tidy, "ops", 7);
    revise(&delegated, "@company", 6);
    let newer = revise(&asker, "ops", 2);
    revise(&delegated, "ops", 400);
    let found: Vec<(String, String)> = db.unattended_revisions(&ada.id, since).unwrap().into_iter().map(|(rev, r)| (rev.id, r.id)).collect();
    assert_eq!(found, vec![(newer, asker.id.clone()), (older, delegated.id.clone())]);
    assert!(db.unattended_revisions(&bo.id, since).unwrap().is_empty());

    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A working conversation counts as you watching; the turn a card tap starts and a due check's turn do not.
#[test]
fn a_card_tap_or_a_due_check_turn_is_not_you_watching() {
    let dir = temp_dir();
    let db = Store::open(&dir.join("office.db")).unwrap();
    let ada = employee("Ada", None);
    db.save_employee(&ada).unwrap();
    let insert = |r: Run| assert!(db.insert_run(&r, &r.id).unwrap());
    let reply = |card: bool| RunKind::Reply { to_run_id: "r0".into(), label: "Manual run".into(), task: false, card };
    insert(run(&ada, reply(true), RunState::Running));
    let mut due = run(&ada, reply(false), RunState::Running);
    due.check = Some("c1".into());
    insert(due);
    assert!(!db.ceo_watching_running(Some(&ada.id)).unwrap(), "nobody is watching either turn");
    insert(run(&ada, reply(false), RunState::Running));
    assert!(db.ceo_watching_running(Some(&ada.id)).unwrap());
    assert!(db.ceo_watching_running(None).unwrap());
}

/// The keepers are seeded once, kept across a reopen, and change only through `set_reference_keeper`.
#[test]
fn reference_keepers_are_seeded_once_and_change_only_when_set() {
    let dir = temp_dir();
    let db = Store::open(&dir.join("office.db")).unwrap();
    let seed = |pairs: &[(&str, &str)]| db.seed_reference_keepers(&pairs.iter().map(|(n, s)| (n.to_string(), s.to_string())).collect()).unwrap();
    assert!(seed(&[("forums.md", "Ada")]));
    assert_eq!(db.reference_keeper("forums.md").unwrap().as_deref(), Some("ada"), "slugs are lower case");
    assert!(!seed(&[("forums.md", "bo"), ("cafe.md", "bo")]), "a second seed changes nothing");
    assert_eq!((db.reference_keeper("forums.md").unwrap().as_deref(), db.reference_keeper("cafe.md").unwrap()), (Some("ada"), None));
    db.set_reference_keeper("forums.md", Some("bo")).unwrap();
    assert_eq!(db.reference_keeper("forums.md").unwrap().as_deref(), Some("bo"));
    db.set_reference_keeper("forums.md", None).unwrap();
    assert_eq!(db.reference_keeper("forums.md").unwrap(), None);
    drop(db);
    let db = Store::open(&dir.join("office.db")).unwrap();
    assert!(!db.seed_reference_keepers(&BTreeMap::from([("forums.md".to_string(), "ada".to_string())])).unwrap(), "nor after the office opens again");
    assert_eq!(db.reference_keeper("forums.md").unwrap(), None);
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_conversation_with_you_is_found_while_it_runs() {
    let dir = temp_dir();
    let db = Store::open(&dir.join("office.db")).unwrap();
    let (ada, bo) = (employee("Ada", None), employee("Bo", None));
    db.save_employee(&ada).unwrap();
    db.save_employee(&bo).unwrap();
    let insert = |r: Run| assert!(db.insert_run(&r, &r.id).unwrap());
    let came = |chat: bool, thread: Option<String>| RunKind::Answered { asked_run_id: "r1".into(), from: bo.id.clone(), task: false, chat, thread };
    insert(run(&ada, came(true, None), RunState::Running));
    insert(run(&ada, came(false, Some("t1".into())), RunState::Running));
    insert(run(&ada, RunKind::Chat, RunState::Succeeded));
    insert(run(&ada, RunKind::Manual, RunState::Running));
    assert!(!db.ceo_watching_running(None).unwrap(), "an answer coming back into a conversation is not you");
    insert(run(&bo, RunKind::Task { label: "Draft it".into(), from: None, context: String::new() }, RunState::Running));
    assert!(db.ceo_watching_running(None).unwrap());
    assert!(db.ceo_watching_running(Some(&bo.id)).unwrap());
    assert!(!db.ceo_watching_running(Some(&ada.id)).unwrap());

    let start = Utc::now();
    let revise = |e: &Employee, skill: &str, file: &str, at| {
        let change = SkillChange { skill: skill.into(), file: file.into(), change: ChangeKind::Modified };
        let rev = SkillRevision { change, id: uuid::Uuid::new_v4().to_string(), run_id: None, at, before: None, after: Some("x".into()) };
        db.insert_revision(&e.id, &rev).unwrap();
    };
    revise(&ada, "@company", "CLAUDE.md", start - chrono::Duration::minutes(5));
    revise(&ada, "@own", "what-you-own.md", start + chrono::Duration::minutes(1));
    assert!(!db.revised_since("@company", "CLAUDE.md", None, start).unwrap(), "changed before the run started");
    assert!(db.revised_since("@own", "what-you-own.md", Some(&ada.id), start).unwrap());
    assert!(!db.revised_since("@own", "what-you-own.md", Some(&bo.id), start).unwrap());
    revise(&bo, "@company", "CLAUDE.md", start + chrono::Duration::minutes(2));
    assert!(db.revised_since("@company", "CLAUDE.md", None, start).unwrap());

    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}


fn sweep(id: &str, label: &str, quiet: bool, review: bool, slot: Ts) -> RunKind {
    RunKind::Scheduled { schedule_id: id.into(), slot, label: label.into(), quiet, model: None, effort: None, review, office: false }
}

#[test]
fn usage_week_respects_local_days_and_latest_routine_metadata() {
    let dir = temp_dir();
    let db = Store::open(&dir.join("office.db")).unwrap();
    let ada = employee("Ada", None);
    db.save_employee(&ada).unwrap();
    let at = Utc::now();
    let mut starts = std::array::from_fn(|i| at - chrono::Duration::hours(24 * i as i64));
    starts[1] += chrono::Duration::hours(1);
    for (day, label, quiet, cost) in [(6, "Zebra", true, 1.0), (1, "Beta", true, 2.0), (0, "Alpha", false, 3.0)] {
        let mut r = run(&ada, sweep("s1", label, quiet, false, starts[day]), RunState::Succeeded);
        r.created_at = starts[day];
        r.cost_usd = Some(cost);
        assert!(db.insert_run(&r, &r.id).unwrap());
    }
    let usage = db.usage_week(starts).unwrap();
    assert_eq!(usage.costs, [3., 2., 0., 0., 0., 0., 1.]);
    assert_eq!(usage.today, db.employee_usage(starts[0]).unwrap());
    assert_eq!(usage.week.employees, db.employee_usage(starts[6]).unwrap());
    assert_eq!(usage.week.routines[0].label, "Alpha");
    assert!(!usage.week.routines[0].quiet);
    assert_eq!(usage.week.routines[0].runs, 3);
    db.depart_employee(&ada.id, at).unwrap();
    assert_eq!(db.usage_week(starts).unwrap().costs, [0.; 7]);
    assert!(db.usage_week([at; 7]).is_err());
    drop(db);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn usage_counts_what_runs_did_and_cost() {
    let dir = temp_dir();
    let db = Store::open(&dir.join("office.db")).unwrap();
    let (ada, bo) = (employee("Ada", None), employee("Bo", None));
    db.save_employee(&ada).unwrap();
    db.save_employee(&bo).unwrap();
    let at = |hours: i64| Utc::now() - chrono::Duration::hours(hours);
    let since = at(24);
    let insert = |e: &Employee, kind: RunKind, state: RunState, hours: i64, cost: Option<f64>, edit: &dyn Fn(&mut Run)| {
        let mut r = run(e, kind, state);
        r.created_at = at(hours);
        r.cost_usd = cost;
        edit(&mut r);
        assert!(db.insert_run(&r, &r.id).unwrap());
        r
    };
    insert(&ada, sweep("s1", "Sweep", true, false, at(1)), RunState::Succeeded, 1, Some(0.1), &|_| {});
    insert(&ada, sweep("s1", "Sweep", true, false, at(2)), RunState::Succeeded, 2, Some(0.2), &|r| {
        r.skill_changes = vec![SkillChange { skill: "ops".into(), file: "SKILL.md".into(), change: ChangeKind::Modified }];
    });
    insert(&ada, sweep("s1", "Sweep", true, false, at(3)), RunState::Failed, 3, None, &|_| {});
    let asker = insert(&ada, sweep("s1", "Sweep", true, false, at(4)), RunState::Succeeded, 4, Some(0.3), &|_| {});
    insert(&ada, sweep("s1", "Sweep", true, false, at(30)), RunState::Succeeded, 30, Some(5.0), &|_| {});
    insert(&ada, sweep("s1", "Sweep", true, false, at(0)), RunState::Queued, 0, None, &|_| {});
    insert(&ada, RunKind::Manual, RunState::Succeeded, 5, Some(1.0), &|r| {
        let ask = || CardAsk::Choices { choices: vec!["Go".into()], recommended: 0, details: vec![] };
        r.cards = vec![Card::new("Post it?", None, Some("ask:post".into()), ask()), Card::new("Boost it?", None, Some("ask:boost".into()), ask())];
    });
    insert(&ada, sweep("r1", "Weekly review", false, true, at(6)), RunState::Succeeded, 6, Some(0.4), &|_| {});
    insert(&bo, RunKind::Asked { parent_run_id: asker.id.clone(), asked_by: ada.id.clone(), task: false }, RunState::Succeeded, 4, Some(0.05), &|_| {});
    insert(&bo, sweep("s2", "Digest", false, false, at(7)), RunState::Succeeded, 7, None, &|_| {});

    let round = |c: f64| (c * 100.0).round() / 100.0;
    // Runs, reached someone, changed a skill, failed and useful, in that order.
    let routines: Vec<(String, String, [u32; 5], f64)> = db
        .routine_counts(None, since)
        .unwrap()
        .into_iter()
        .map(|c| (c.schedule_id, c.employee_id, [c.runs, c.reached, c.skill_changed, c.failed, c.useful], round(c.cost_usd)))
        .collect();
    assert_eq!(
        routines,
        vec![("s1".to_string(), ada.id.clone(), [4, 1, 1, 1, 3], 0.6), ("s2".to_string(), bo.id.clone(), [1, 0, 0, 0, 0], 0.0)],
        "the review is not a routine; each count under its own name: the hand-off reached someone, one run changed a skill, one failed"
    );
    assert_eq!(db.routine_counts(Some(&bo.id), since).unwrap().len(), 1);

    let usage: Vec<(String, u32, u32, u32, u32, f64)> =
        db.employee_usage(since).unwrap().into_iter().map(|u| (u.employee_id, u.runs, u.decisions, u.handoffs, u.failed, round(u.cost_usd))).collect();
    let of = |e: &Employee| usage.iter().find(|u| u.0 == e.id).cloned();
    assert_eq!(of(&ada), Some((ada.id.clone(), 6, 2, 1, 1, 2.0)), "finished runs since then, everything they did and cost");
    assert_eq!(of(&bo), Some((bo.id.clone(), 2, 0, 0, 0, 0.05)));
    assert_eq!(usage.len(), 2);

    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn search_finds_runs_by_their_words_newest_first() {
    let dir = temp_dir();
    let db = Store::open(&dir.join("office.db")).unwrap();
    let (ada, bo, cy) = (employee("Ada", None), employee("Bo", None), employee("Cy", None));
    for e in [&ada, &bo, &cy] {
        db.save_employee(e).unwrap();
    }
    let insert = |e: &Employee, days: i64, edit: &dyn Fn(&mut Run)| {
        let mut r = run(e, RunKind::Manual, RunState::Succeeded);
        r.created_at = Utc::now() - chrono::Duration::days(days);
        edit(&mut r);
        assert!(db.insert_run(&r, &r.id).unwrap());
        r.id
    };
    let asked = insert(&ada, 90, &|r| r.prompt = "Send the Quarterly Invoice to Acme.".into());
    let reported = insert(&bo, 30, &|r| r.summary = Some("Done.\n\nThe INVOICE is paid.".into()));
    let carded = insert(&ada, 2, &|r| {
        r.cards = vec![Card::new("Chase the invoice with Acme?", None, Some("ask:chase".into()), CardAsk::Choices { choices: vec!["Chase".into()], recommended: 0, details: vec![] })];
    });
    insert(&ada, 1, &|r| r.summary = Some("Nothing new in the inbox.".into()));
    insert(&cy, 1, &|r| r.prompt = "Find the invoice.".into());
    db.depart_employee(&cy.id, Utc::now()).unwrap();
    raw(&db, &ada, "broken", "succeeded", "broken", "not json, an invoice");

    let found = |q: &str, limit: u32| db.search_runs(q, limit).unwrap().into_iter().map(|r| r.id).collect::<Vec<_>>();
    assert_eq!(found("invoice", 10), vec![carded.clone(), reported.clone(), asked], "newest first; a departed employee's are left out");
    assert_eq!(found("  Invoice ", 2), vec![carded, reported]);
    assert!(found("refund", 10).is_empty());
    assert!(found("  ", 10).is_empty());

    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_latest_number_and_report_are_found() {
    let dir = temp_dir();
    let db = Store::open(&dir.join("office.db")).unwrap();
    let ada = employee("Ada", None);
    db.save_employee(&ada).unwrap();
    let t = Utc::now();
    let hours = |h: i64| t - chrono::Duration::hours(h);
    let schedule = |id: &str, review: bool| Schedule {
        id: id.into(),
        employee_id: ada.id.clone(),
        label: if review { "Weekly review".into() } else { "Sweep".into() },
        cron: "0 7 * * 1".into(),
        instruction: "Go.".into(),
        enabled: true,
        created_at: None,
        misfire: Misfire::CatchUp,
        quiet: !review,
        model: None,
        effort: None,
        review,
        active_hours: false,
        condition: None,
        set_by_manager: false,
        unattended: false,
        office: false,
        next_fire: None,
        condition_log: None,
    };
    db.save_schedule(&schedule("r1", true), t).unwrap();
    db.save_schedule(&schedule("s1", false), t).unwrap();
    let insert = |kind: RunKind, h: i64, edit: &dyn Fn(&mut Run)| {
        let mut r = run(&ada, kind, RunState::Succeeded);
        r.created_at = hours(h);
        r.ended_at = Some(hours(h));
        edit(&mut r);
        assert!(db.insert_run(&r, &r.id).unwrap());
        r.id
    };
    assert_eq!(db.latest_score(&ada.id).unwrap(), None);
    let score = |value: &str| Score { metric: "Signups".into(), value: value.into(), ..Default::default() };
    insert(sweep("r1", "Weekly review", false, true, hours(24 * 14)), 24 * 14, &|r| r.score = Some(score("30")));
    let proposed = Score { next_change: "Send Zoë's digest at 9 am".into(), stop: "The Friday scan".into(), ..score("42") };
    insert(sweep("r1", "Weekly review", false, true, hours(24 * 7)), 24 * 7, &|r| r.score = Some(proposed.clone()));
    insert(sweep("r1", "Weekly review", false, true, hours(2)), 2, &|_| {});
    assert_eq!(
        db.latest_score(&ada.id).unwrap(),
        Some((Ts::from_timestamp_millis(hours(24 * 7).timestamp_millis()).unwrap(), proposed.clone())),
        "the newest review that recorded one, when, and what it proposed"
    );
    let older: Score = serde_json::from_value(serde_json::json!({ "metric": "Signups", "value": "30", "change": "" })).unwrap();
    assert_eq!(older, score("30"), "a number an older build stored proposed nothing");

    let since = hours(24 * 30);
    let report = insert(RunKind::Manual, 10, &|r| r.summary = Some("Paused both campaigns.".into()));
    insert(sweep("s1", "Sweep", true, false, hours(5)), 5, &|r| r.summary = Some("Nothing new.".into()));
    insert(RunKind::Task { label: "Plan".into(), from: None, context: String::new() }, 4, &|r| r.summary = Some("Sure.".into()));
    insert(RunKind::ReplyCheck { request_id: "q1".into(), person_id: "p1".into() }, 3, &|r| r.summary = Some("No reply yet.".into()));
    insert(RunKind::Manual, 1, &|r| r.summary = Some("  ".into()));
    assert_eq!(db.last_report(&ada.id, since).unwrap().map(|r| r.id), Some(report), "the newest that says something to you");
    let raised = insert(sweep("s1", "Sweep", true, false, hours(0)), 0, &|r| {
        r.summary = Some("Found a refund request.".into());
        r.needs_you = vec!["Refund it?".into()];
    });
    assert_eq!(db.last_report(&ada.id, since).unwrap().map(|r| r.id), Some(raised), "a quiet run that raised something");
    assert_eq!(db.last_report(&ada.id, t + chrono::Duration::hours(1)).unwrap(), None);

    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn runs_about_a_request_are_found_by_kind() {
    let dir = temp_dir();
    let db = Store::open(&dir.join("office.db")).unwrap();
    let ada = employee("Ada", None);
    db.save_employee(&ada).unwrap();
    let nudge = run(&ada, RunKind::Nudge { request_id: "q1".into(), person_id: "p1".into() }, RunState::Queued);
    let check = run(&ada, RunKind::ReplyCheck { request_id: "q1".into(), person_id: "p1".into() }, RunState::Succeeded);
    let unanswered = run(&ada, RunKind::Unanswered { request_id: "q2".into(), person_id: "p1".into() }, RunState::Running);
    for r in [&nudge, &check, &unanswered] {
        assert!(db.insert_run(r, &r.id).unwrap());
    }

    assert_eq!(db.active_run_for("q1", RequestRun::Nudge).unwrap().map(|r| r.id), Some(nudge.id));
    assert!(db.has_run_for("q1", RequestRun::Nudge).unwrap());
    assert!(db.active_run_for("q1", RequestRun::ReplyCheck).unwrap().is_none(), "a finished check is not active");
    assert!(db.has_run_for("q1", RequestRun::ReplyCheck).unwrap(), "but it was made");
    assert!(!db.has_run_for("q1", RequestRun::Unanswered).unwrap());
    assert_eq!(db.active_run_for("q2", RequestRun::Unanswered).unwrap().map(|r| r.id), Some(unanswered.id));
    assert!(!db.has_run_for("q2", RequestRun::Nudge).unwrap(), "another request's kind");

    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn each_request_run_tag_is_its_run_kinds_type() {
    for (run, kind) in [
        (RequestRun::ReplyCheck, RunKind::ReplyCheck { request_id: "q1".into(), person_id: "p1".into() }),
        (RequestRun::Nudge, RunKind::Nudge { request_id: "q1".into(), person_id: "p1".into() }),
        (RequestRun::Unanswered, RunKind::Unanswered { request_id: "q1".into(), person_id: "p1".into() }),
    ] {
        assert_eq!(serde_json::to_value(kind).unwrap()["type"], run.tag());
    }
}

#[test]
fn sql_fragments_match_the_rules_they_mirror() {
    for state in [RunState::Queued, RunState::Running, RunState::Succeeded, RunState::Failed, RunState::Cancelled, RunState::Lost] {
        assert_eq!(active!().contains(&format!("'{}'", state.as_str())), !state.is_finished(), "{state:?}");
    }
    assert_eq!(check_run!(), format!("'{CHECK_PREFIX}%'"));
}

#[test]
fn team_stats_lists_each_card_that_asked_you_who_asked_it_and_whether_you_answered() {
    let dir = temp_dir();
    let db = Store::open(&dir.join("office.db")).unwrap();
    let (ada, bo) = (employee("Ada", None), employee("Bo", None));
    for e in [&ada, &bo] {
        db.save_employee(e).unwrap();
    }
    let ended = Utc::now() - chrono::Duration::hours(30);
    let answered = ended + chrono::Duration::minutes(8);
    let answer = |how| Some(CardAnswer { at: answered, how, text: String::new(), held: false });
    let ask = |how| Card { answer: answer(how), ..Card::new("Go?", None, None, CardAsk::Question) };
    let mut r = run(&ada, RunKind::Manual, RunState::Succeeded);
    r.ended_at = Some(ended);
    r.cards = vec![
        ask(AnswerHow::Tapped),
        ask(AnswerHow::Dismissed),
        ask(AnswerHow::Replaced),
        ask(AnswerHow::Withdrawn),
        Card::new("Go?", None, None, CardAsk::Question),
        Card::new("It shipped.", None, None, CardAsk::News),
    ];
    assert!(db.insert_run(&r, &r.id).unwrap());
    let mut working = run(&bo, RunKind::Manual, RunState::Running);
    working.cards = vec![Card::new("Which one?", None, None, CardAsk::Choices { choices: vec!["A".into()], recommended: 0, details: vec![] })];
    assert!(db.insert_run(&working, &working.id).unwrap());

    let s = db.team_stats(true).unwrap();
    let seen: Vec<_> = s.asks.iter().map(|a| (a.employee_id.as_str(), a.at, a.answered_at, a.open)).collect();
    assert_eq!(
        seen,
        vec![
            (ada.id.as_str(), ended, Some(answered), false),
            (ada.id.as_str(), ended, Some(answered), false),
            (ada.id.as_str(), ended, None, false),
            (ada.id.as_str(), ended, None, false),
            (ada.id.as_str(), ended, None, true),
            (bo.id.as_str(), working.created_at, None, true),
        ],
        "each ask names who asked; your answers, Later included, carry a time; replaced and withdrawn ones never reached an answer; news is no ask; a run still working counts from when it began"
    );

    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn team_stats_keeps_every_weekly_number_oldest_first_with_its_time() {
    let dir = temp_dir();
    let db = Store::open(&dir.join("office.db")).unwrap();
    let (ada, bo) = (employee("Ada", None), employee("Bo", None));
    for e in [&ada, &bo] {
        db.save_employee(e).unwrap();
    }
    let score = |metric: &str, value: &str, change: &str| Some(Score { metric: metric.into(), value: value.into(), change: change.into(), ..Default::default() });
    let mut made = vec![];
    for (who, days, s) in [
        (&ada, 7, score("Signups", "42", "+12")),
        (&ada, 14, score("Signups", "30", "first count")),
        (&bo, 10, score("Replies sent", "5", "first count")),
        (&ada, 1, None),
        (&ada, 0, score("Paid signups", "3", "first count")),
    ] {
        let mut r = run(who, RunKind::Manual, RunState::Succeeded);
        r.created_at = Utc::now() - chrono::Duration::days(days);
        r.score = s;
        assert!(db.insert_run(&r, &r.id).unwrap());
        made.push(r.created_at);
    }

    let s = db.team_stats(true).unwrap();
    let ms = |t: Ts| Ts::from_timestamp_millis(t.timestamp_millis()).unwrap();
    let seen: Vec<_> = s.numbers.iter().map(|n| (n.employee_id.as_str(), n.at, n.metric.as_str(), n.value.as_str(), n.change.as_str())).collect();
    assert_eq!(
        seen,
        vec![
            (ada.id.as_str(), ms(made[1]), "Signups", "30", "first count"),
            (bo.id.as_str(), ms(made[2]), "Replies sent", "5", "first count"),
            (ada.id.as_str(), ms(made[0]), "Signups", "42", "+12"),
            (ada.id.as_str(), ms(made[4]), "Paid signups", "3", "first count"),
        ],
        "every report kept, oldest first, each with its review's time; a run with no number adds nothing"
    );

    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A message you wrote yourself to `e`, or one OmegaStar wrote for you from a tap when `omega_wrote`, queued now.
fn message(db: &Store, e: &Employee, kind: RunKind, omega_wrote: bool) {
    let mut r = run(e, kind, RunState::Queued);
    r.omega_wrote = omega_wrote;
    assert!(db.insert_run(&r, &r.id).unwrap());
}

/// A reply of yours to the run `to`.
fn reply_to(to: &str) -> RunKind {
    RunKind::Reply { to_run_id: to.into(), label: "Book the venue".into(), task: true, card: false }
}

#[test]
fn the_sidebar_asks_come_due_at_your_thirtieth_own_message_and_never_return_once_answered() {
    use SidebarAsk::{Phone, Star};
    let dir = temp_dir();
    let path = dir.join("office.db");
    let db = Store::open(&path).unwrap();
    let ada = employee("Ada", None);
    db.save_employee(&ada).unwrap();
    for i in 0..29 {
        let kind = match i % 3 {
            0 => fixtures::task("Book the venue"),
            1 => reply_to("r0"),
            _ => RunKind::Chat,
        };
        message(&db, &ada, kind, false);
    }
    for i in 0..10 {
        message(&db, &ada, RunKind::Reply { to_run_id: "r0".into(), label: "Book the venue".into(), task: true, card: true }, true);
        message(&db, &ada, RunKind::Answered { asked_run_id: format!("a{i}"), from: "e0".into(), task: false, chat: false, thread: Some("r0".into()) }, true);
        message(&db, &ada, RunKind::Manual, false);
        message(&db, &ada, fixtures::scheduled(&format!("s{i}"), false), false);
        message(&db, &ada, RunKind::Delegated { parent_run_id: "r0".into() }, false);
    }
    assert_eq!(db.due_asks().unwrap(), vec![], "29 of your own messages, and runs OmegaStar wrote or that are not conversations, do not count");

    message(&db, &ada, reply_to("r0"), false);
    assert_eq!(db.due_asks().unwrap(), vec![Phone, Star], "the 30th message of your own, the phone app first");

    db.answer_ask(Phone).unwrap();
    assert_eq!(db.due_asks().unwrap(), vec![Star], "the star waits for the phone app's answer");
    db.answer_ask(Star).unwrap();
    db.answer_ask(Star).unwrap();
    for _ in 0..40 {
        message(&db, &ada, reply_to("r0"), false);
    }
    assert_eq!(db.due_asks().unwrap(), vec![], "answering twice and 40 more messages leave both answered");

    drop(db);
    let db = Store::open(&path).unwrap();
    assert_eq!(db.due_asks().unwrap(), vec![], "still answered after the office reopens");
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Writes 30 messages of yours as an older build did, which counts nothing when it writes a run.
fn old_messages(db: &Store, ada: &Employee) {
    for i in 0..30 {
        let mut v = serde_json::to_value(run(ada, fixtures::task("Book the venue"), RunState::Succeeded)).unwrap();
        v.as_object_mut().unwrap().remove("omegaWrote");
        raw(db, ada, &format!("old-{i}"), "succeeded", &format!("old-{i}"), &v.to_string());
    }
}

#[test]
fn messages_sent_before_the_asks_existed_count_when_the_office_opens() {
    let dir = temp_dir();
    let path = dir.join("office.db");
    let db = Store::open(&path).unwrap();
    let ada = employee("Ada", None);
    db.save_employee(&ada).unwrap();
    old_messages(&db, &ada);
    assert_eq!(db.due_asks().unwrap(), vec![], "rows an older build wrote are only counted when the office opens");

    drop(db);
    let db = Store::open(&path).unwrap();
    assert_eq!(db.due_asks().unwrap(), vec![SidebarAsk::Phone, SidebarAsk::Star], "30 messages from an older build make both due straight after updating");
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_office_that_answered_the_star_gets_the_phone_app_ask_straight_after_updating() {
    let dir = temp_dir();
    let path = dir.join("office.db");
    let db = Store::open(&path).unwrap();
    let ada = employee("Ada", None);
    db.save_employee(&ada).unwrap();
    old_messages(&db, &ada);
    db.answer_ask(SidebarAsk::Star).unwrap();

    drop(db);
    let db = Store::open(&path).unwrap();
    assert_eq!(db.due_asks().unwrap(), vec![SidebarAsk::Phone]);
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn answering_an_ask_before_it_is_due_keeps_it_away() {
    let dir = temp_dir();
    let db = Store::open(&dir.join("office.db")).unwrap();
    let ada = employee("Ada", None);
    db.save_employee(&ada).unwrap();
    db.answer_ask(SidebarAsk::Star).unwrap();
    for _ in 0..30 {
        message(&db, &ada, fixtures::task("Book the venue"), false);
    }
    assert_eq!(db.due_asks().unwrap(), vec![SidebarAsk::Phone]);
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn team_stats_sums_tokens_per_employee_per_day_to_whoever_did_the_work() {
    let dir = temp_dir();
    let db = Store::open(&dir.join("office.db")).unwrap();
    let (ada, bo) = (employee("Ada", None), employee("Bo", None));
    for e in [&ada, &bo] {
        db.save_employee(e).unwrap();
    }
    db.depart_employee(&bo.id, Utc::now()).unwrap();
    let used = |model: &str, tokens: u64| ModelTokens { model: model.into(), tokens };
    let mut own = run(&ada, RunKind::Manual, RunState::Succeeded);
    own.tokens = vec![used("claude-opus-4-5", 1_000), used("claude-haiku-4-5", 50)];
    assert!(db.insert_run(&own, &own.id).unwrap());
    let mut earlier = run(&ada, RunKind::Manual, RunState::Failed);
    earlier.created_at = Utc::now() - chrono::Duration::days(3);
    earlier.tokens = vec![used("claude-opus-4-5", 70)];
    assert!(db.insert_run(&earlier, &earlier.id).unwrap());
    let mut asked = run(&bo, RunKind::Asked { parent_run_id: own.id.clone(), asked_by: ada.id.clone(), task: true }, RunState::Succeeded);
    asked.tokens = vec![used("claude-opus-4-5", 300)];
    assert!(db.insert_run(&asked, &asked.id).unwrap());
    let mut working = run(&bo, RunKind::Manual, RunState::Running);
    working.tokens = vec![used("claude-opus-4-5", 9)];
    assert!(db.insert_run(&working, &working.id).unwrap());
    assert!(db.insert_run(&run(&bo, RunKind::Manual, RunState::Succeeded), "old").unwrap());

    let s = db.team_stats(true).unwrap();
    let day = |t: Ts| t.with_timezone(&chrono::Local).format("%Y-%m-%d").to_string();
    let mut seen: Vec<_> = s.tokens.iter().map(|t| (t.day.clone(), t.employee_id.as_str(), t.tokens)).collect();
    seen.sort();
    let mut want = vec![(day(earlier.created_at), ada.id.as_str(), 70), (day(own.created_at), ada.id.as_str(), 1_050), (day(asked.created_at), bo.id.as_str(), 300)];
    want.sort();
    assert_eq!(seen, want, "every model summed, per day; asked-for work counts to whoever did it; finished runs only, failures counted; a run from before tokens were kept adds nothing");
    assert!(s.staff.iter().find(|x| x.employee_id == bo.id).unwrap().departed_at.is_some(), "staff keeps who left");

    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn everyone_already_hired_is_due_each_upgrade_once() {
    let dir = temp_dir();
    let path = dir.join("office.db");
    let db = Store::open(&path).unwrap();
    assert!(db.upgrades().unwrap().due.is_empty(), "a new office starts current");
    let (ada, kofi) = (employee("Ada", None), employee("Kofi", None));
    db.save_employee(&ada).unwrap();
    db.save_employee(&kofi).unwrap();
    // As an office from a build before the restructure: employees, and no mark yet.
    db.conn.execute("DELETE FROM meta WHERE key IN ('restructure_due', 'office_upgrade')", []).unwrap();
    drop(db);
    let db = Store::open(&path).unwrap();
    let u = db.upgrades().unwrap();
    for e in [&ada, &kofi] {
        assert_eq!(u.of(&e.id).iter().map(|(v, _)| *v).collect::<Vec<_>>(), vec![1, 2, 3], "{}", e.name);
    }
    let maren = employee("Maren", None);
    db.save_employee(&maren).unwrap();
    db.upgraded(&ada.id, chrono::Utc::now(), None).unwrap();
    drop(db);
    let db = Store::open(&path).unwrap();
    let u = db.upgrades().unwrap();
    assert!(u.of(&ada.id).is_empty() && u.of(&maren.id).is_empty(), "a new hire is never added, and it is set only once");
    assert_eq!(u.of(&kofi.id).len(), 3);
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_office_saved_with_the_restructure_still_due_reads_as_version_one() {
    let dir = temp_dir();
    let path = dir.join("office.db");
    let db = Store::open(&path).unwrap();
    let (ada, kofi) = (employee("Ada", None), employee("Kofi", None));
    db.save_employee(&ada).unwrap();
    db.save_employee(&kofi).unwrap();
    // As the current release leaves it: the restructure marked two days ago, Ada still due it, and no upgrade key.
    db.conn.execute("DELETE FROM meta WHERE key = 'office_upgrade'", []).unwrap();
    let since = chrono::Utc::now() - chrono::Duration::days(2);
    let old = serde_json::json!([since, [ada.id]]).to_string();
    db.conn.execute("INSERT INTO meta(key, value) VALUES ('restructure_due', ?1) ON CONFLICT(key) DO UPDATE SET value = ?1", [&old]).unwrap();
    drop(db);
    let db = Store::open(&path).unwrap();
    let u = db.upgrades().unwrap();
    let versions = |id: &str| u.of(id).iter().map(|(v, _)| *v).collect::<Vec<_>>();
    assert_eq!(versions(&ada.id), vec![1, 2, 3], "Ada still has the restructure to do, and the new versions");
    assert_eq!(versions(&kofi.id), vec![2, 3], "Kofi did the restructure");
    assert_eq!(u.of(&ada.id)[0].1, since, "the restructure keeps when it came due");
    let maren = employee("Maren", None);
    db.save_employee(&maren).unwrap();
    drop(db);
    let db = Store::open(&path).unwrap();
    assert_eq!(db.upgrades().unwrap(), u, "reopening marks nobody twice, and a new hire is never due");
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn condition_results_racing_on_separate_connections_all_count() {
    let dir = temp_dir();
    let path = dir.join("office.db");
    let db = Store::open(&path).unwrap();
    let ada = employee("Ada", None);
    let s = Schedule {
        id: "s1".into(),
        employee_id: ada.id.clone(),
        label: "Café watch".into(),
        cron: "*/10 * * * *".into(),
        instruction: "Answer each new order.".into(),
        enabled: true,
        created_at: None,
        misfire: Misfire::CatchUp,
        quiet: true,
        model: None,
        effort: None,
        review: false,
        active_hours: false,
        condition: Some("./new-orders.sh".into()),
        set_by_manager: false,
        unattended: false,
        office: false,
        next_fire: None,
        condition_log: None,
    };
    db.save_schedule(&s, Utc::now()).unwrap();
    let n = 8;
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(n));
    let racers: Vec<_> = (0..n)
        .map(|i| {
            let (conn, barrier) = (Store::open(&path).unwrap(), barrier.clone());
            std::thread::spawn(move || {
                barrier.wait();
                let (outcome, why) = if i % 2 == 0 { (ConditionOutcome::Nothing, None) } else { (ConditionOutcome::Failed, Some("it stopped with exit code 1")) };
                conn.record_condition("s1", "./new-orders.sh", Utc::now(), outcome, why).unwrap()
            })
        })
        .collect();
    for r in racers {
        assert!(r.join().unwrap(), "each settle is recorded");
    }
    let log = db.condition_log("s1", "./new-orders.sh").unwrap().unwrap();
    assert_eq!((log.saved, log.failures), (4, 4), "no settle lost another's count");
    assert_eq!(db.condition_log("s1", "./other.sh").unwrap(), None, "a count belongs to the condition it was made for");
    assert!(!db.record_condition("s1", "./other.sh", Utc::now(), ConditionOutcome::Nothing, None).unwrap(), "not the routine's condition now");
    db.delete_schedule("s1").unwrap();
    assert!(!db.record_condition("s1", "./new-orders.sh", Utc::now(), ConditionOutcome::Nothing, None).unwrap(), "a deleted routine records nothing");
    db.save_schedule(&s, Utc::now()).unwrap();
    assert_eq!(db.condition_log("s1", "./new-orders.sh").unwrap(), None, "its record went with it");

    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_deleted_routine_is_named_as_its_newest_run_had_it() {
    let dir = temp_dir();
    let db = Store::open(&dir.join("office.db")).unwrap();
    let ada = employee("Ada", None);
    db.save_employee(&ada).unwrap();
    let t = Utc::now();
    let insert = |kind: RunKind, h: i64| {
        let mut r = run(&ada, kind, RunState::Succeeded);
        r.created_at = t - chrono::Duration::hours(h);
        assert!(db.insert_run(&r, &r.id).unwrap());
    };
    db.save_schedule(&Schedule::former("live".into(), ada.id.clone(), "Sweep".into()), t).unwrap();
    let slot = |h: i64| t - chrono::Duration::hours(h);
    insert(sweep("live", "Sweep", true, false, slot(1)), 1);
    insert(sweep("gone", "Cafe orders", true, false, slot(3)), 3);
    insert(sweep("gone", "Café orders", true, false, slot(2)), 2);
    insert(sweep("old-review", "Weekly review", false, true, slot(2)), 2);
    insert(sweep(&format!("{CHECK_PREFIX}c1"), "Check", true, false, slot(2)), 2);
    insert(RunKind::Scheduled { schedule_id: "old-office".into(), slot: slot(2), label: "Office review".into(), quiet: false, model: None, effort: None, review: false, office: true }, 2);
    let named: Vec<(String, String, String)> = db.former_routines().unwrap().into_iter().map(|s| (s.id, s.employee_id, s.label)).collect();
    assert_eq!(named, [("gone".to_string(), ada.id.clone(), "Café orders".to_string())], "only the deleted routine, by its newest name; a live one, either review and a check are not");
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}
