//! Test helpers the office's tool and hand-off tests share.

use super::*;
use crate::fixtures::{acme, employee_named, open_office, temp_path, TempFolder};

pub(super) struct Office0 {
    pub(super) db: Store,
    pub(super) dir: TempFolder,
}

/// A temp store whose CEO is called Pat.
pub(super) fn office() -> Office0 {
    let dir = temp_path("tools");
    fs::create_dir_all(dir.join("runs")).unwrap();
    let db = Store::open(&dir.join("office.db")).unwrap();
    db.set_company(&acme()).unwrap();
    Office0 { dir, db }
}

/// An employee reporting to `manager_id`, or to you.
pub(super) fn employee(db: &Store, name: &str, manager_id: Option<&str>) -> Employee {
    let e = Employee { manager_id: manager_id.map(String::from), ..employee_named(name) };
    db.save_employee(&e).unwrap();
    e
}

pub(super) fn standup(id: &str) -> RunKind {
    RunKind::Scheduled { schedule_id: id.into(), slot: now(), label: "Stand-up".into(), quiet: false, model: None, effort: None, review: false, office: false }
}

/// The Office on `o`'s store, held for an hour so nothing it queues starts.
pub(super) async fn held_office(o: &Office0) -> Office {
    o.db.set_held_until(Some(now() + chrono::Duration::hours(1))).unwrap();
    open_office(&o.dir).await
}

/// The store in `dir` with `employees`, held for an hour so nothing an office opened on it queues starts.
pub(super) fn held_store(dir: &Path, employees: &[&Employee]) -> Store {
    fs::create_dir_all(dir).unwrap();
    let db = Store::open(&dir.join("office.db")).unwrap();
    for e in employees {
        db.save_employee(e).unwrap();
    }
    db.set_held_until(Some(now() + chrono::Duration::hours(1))).unwrap();
    db
}

/// An office on `held_store` with `e` and `runs`, for a test that works its queue by hand.
pub(super) async fn held(dir: &Path, e: &Employee, runs: &[&Run]) -> Office {
    {
        let db = held_store(dir, &[e]);
        for r in runs {
            assert!(db.insert_run(r, &r.id).unwrap());
        }
    }
    open_office(dir).await
}

/// How the waits `wait` makes are looked for.
pub(super) const HOW: &str = "Search the support inbox for Northwind; if nothing came, email them again";

/// An open wait of `employee_id`'s for `what`, set at `set` and due `days` later, as `wait_for` saves it.
pub(super) fn wait(employee_id: &str, what: &str, set: Ts, days: i64) -> Check {
    Check {
        id: uuid::Uuid::new_v4().to_string(),
        employee_id: employee_id.into(),
        what: what.into(),
        how: HOW.into(),
        due_at: set + chrono::Duration::days(days),
        state: CheckState::Open,
        created_at: set,
        run_id: None,
        closed_at: None,
        result: None,
        pr: None,
        wait: Some(Wait::default()),
        work: None,
    }
}

pub(super) fn saved(db: &Store, id: &str) -> Run {
    db.run(id).unwrap().unwrap().run
}
