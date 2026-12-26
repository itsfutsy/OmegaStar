//! Test fixtures shared across the crate's test modules. Tests change what they need with struct update syntax.

use crate::model::{Build, Clearance, Company, Employee, HumanRequest, Person, PersonManager, Run, RunEvent, RunKind, RunState, Schedule, SkillGrant};
use crate::office::{EventSink, Office};
use crate::store::Store;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A sink for an Office in tests, which drops every event.
pub struct NoSink;

impl EventSink for NoSink {
    fn org_changed(&self) {}
    fn run_updated(&self, _run: &Run) {}
    fn run_events(&self, _run_id: &str, _events: &[RunEvent]) {}
    fn request_updated(&self, _request: &HumanRequest) {}
}

/// A sink for an Office in tests, which keeps the desktop notifications, by body.
#[derive(Default)]
pub struct Told(pub std::sync::Mutex<Vec<String>>);

impl EventSink for Told {
    fn org_changed(&self) {}
    fn run_updated(&self, _run: &Run) {}
    fn run_events(&self, _run_id: &str, _events: &[RunEvent]) {}
    fn request_updated(&self, _request: &HumanRequest) {}
    fn notify(&self, _title: &str, body: &str) {
        self.0.lock().unwrap().push(body.to_string());
    }
}

/// Writes `script`, a stand-in program to start, at `path`. A shell writes it, not this process: Linux refuses to start a
/// file that is open for writing ("Text file busy"), and a program another test starts at that moment holds a copy of it.
#[cfg(unix)]
pub fn program(path: &Path, script: impl AsRef<str>) {
    use std::process::{Command, Stdio};
    let mut writer = Command::new("/bin/sh").args(["-c", r#"cat > "$1" && chmod 700 "$1""#, "sh"]).arg(path).stdin(Stdio::piped()).spawn().unwrap();
    std::io::Write::write_all(&mut writer.stdin.take().unwrap(), script.as_ref().as_bytes()).unwrap();
    assert!(writer.wait().unwrap().success());
}

/// Ada, a tester who reports to you, with a fresh id and nothing granted.
pub fn employee() -> Employee {
    Employee {
        id: uuid::Uuid::new_v4().to_string(),
        slug: "ada".into(),
        name: "Ada".into(),
        title: "Tester".into(),
        description: String::new(),
        objective: String::new(),
        manager_id: None,
        skills: SkillGrant::default(),
        clearance: Clearance::Supervised,
        allow_rules: vec![],
        model: None,
        effort: None,
        harness: None,
        browser: false,
        auto_tidy: false,
        workspaces: vec![],
        hue: 0,
        image: None,
        project: None,
        chat_session: "chat-ada".into(),
        hired_at: chrono::Utc::now(),
        responsibilities: vec![],
        starters: vec![],
    }
}

/// A tester like Ada, called `name`.
pub fn employee_named(name: &str) -> Employee {
    Employee { slug: name.to_lowercase(), name: name.into(), chat_session: format!("chat-{name}"), ..employee() }
}

/// Sam, a bookkeeper who reports to you, with a fresh id.
pub fn person() -> Person {
    Person {
        id: uuid::Uuid::new_v4().to_string(),
        name: "Sam".into(),
        title: "Bookkeeper".into(),
        description: String::new(),
        strengths: String::new(),
        responsibilities: String::new(),
        channels: vec![],
        notes: String::new(),
        manager: PersonManager::You,
        hue: 0,
        image: None,
        added_at: chrono::Utc::now(),
    }
}

/// A slot of the "Inbox sweep" schedule `id`, due now.
pub fn scheduled(id: &str, quiet: bool) -> RunKind {
    RunKind::Scheduled { schedule_id: id.into(), slot: chrono::Utc::now(), label: "Inbox sweep".into(), quiet, model: None, effort: None, review: false, office: false }
}

/// The schedule `id` of `e` called `label`, every morning at nine.
pub fn schedule(e: &Employee, id: &str, label: &str) -> Schedule {
    Schedule { cron: "0 9 * * *".into(), instruction: "Go.".into(), enabled: true, ..Schedule::former(id.into(), e.id.clone(), label.into()) }
}

/// Pat's company, Acme.
pub fn acme() -> Company {
    Company { name: "Acme".into(), ceo_name: "Pat".into(), ..Company::unset() }
}

/// A task's kind.
pub fn task(label: &str) -> RunKind {
    RunKind::Task { label: label.into(), from: None, context: String::new() }
}

/// One test's own folder, removed when it drops. Name it before the office kept in it, which then closes first: Windows
/// can't remove an open file.
pub struct TempFolder(PathBuf);

impl std::ops::Deref for TempFolder {
    type Target = PathBuf;

    fn deref(&self) -> &PathBuf {
        &self.0
    }
}

impl AsRef<Path> for TempFolder {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A path of its own for one test's folder, named after `tag`, not made yet.
pub fn temp_path(tag: &str) -> TempFolder {
    TempFolder(std::env::temp_dir().join(format!("omegastar-{tag}-{}", uuid::Uuid::new_v4())))
}

/// A new, empty folder for one test, named after `tag`.
pub fn temp_dir(tag: &str) -> TempFolder {
    let dir = temp_path(tag);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The office kept in `dir`, telling no one what changes.
pub async fn open_office(dir: &Path) -> Office {
    Office::open(dir.to_path_buf(), Arc::new(NoSink), Build::new("0.0.0".into())).await.unwrap()
}

/// Saves a run of `e` in `state`, created `ago` minutes back, in `session` (its own id when None). A finished run
/// ended then, and a successful one reports "<name> did it."
pub fn saved_run(db: &Store, e: &Employee, kind: RunKind, prompt: &str, state: RunState, ago: i64, session: Option<&str>) -> Run {
    let at = chrono::Utc::now() - chrono::Duration::minutes(ago);
    let mut r = Run::new(&e.id, kind, prompt.into(), at);
    r.state = state;
    if state.is_finished() {
        r.ended_at = Some(at);
        r.summary = (state == RunState::Succeeded).then(|| format!("{} did it.", e.name));
    }
    let session = session.map(String::from).unwrap_or_else(|| r.id.clone());
    assert!(db.insert_run(&r, &session).unwrap());
    r
}
