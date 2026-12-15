//! The Codex bridge: OmegaStar started with `--codex-bridge <config>` runs this instead of the app. It reads
//! Claude Code's stream-json input on stdin, drives `codex app-server` over JSON-RPC, and writes Claude Code's
//! stream-json on stdout (`translate`), so a Codex run looks to the run loop like any other.

use super::translate::*;
use super::*;
use std::collections::VecDeque;
use std::io::Write;
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::mpsc;

/// Runs the bridge with the settings at `config_path` and returns its exit code.
pub fn main(config_path: &str) -> i32 {
    let rt = match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("codex bridge: no runtime: {e}");
            return 1;
        }
    };
    let config = std::fs::read_to_string(config_path).map_err(|e| e.to_string()).and_then(|t| serde_json::from_str::<BridgeConfig>(&t).map_err(|e| e.to_string()));
    match config {
        Ok(c) => rt.block_on(run(c)),
        Err(e) => {
            eprintln!("codex bridge: could not read {config_path}: {e}");
            emit(&Translator::default().failure(&format!("The Codex run could not read its settings: {e}")));
            1
        }
    }
}

/// Writes one stream-json line to stdout.
fn emit(v: &Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

/// The app-server, as the bridge talks to it.
struct Server {
    stdin: ChildStdin,
    lines: tokio::io::Lines<BufReader<ChildStdout>>,
    next_id: u64,
}

impl Server {
    /// Sends a request and returns its id.
    async fn send(&mut self, method: &str, params: Value) -> std::io::Result<u64> {
        self.next_id += 1;
        self.stdin.write_all(request_line(self.next_id, method, params).as_bytes()).await?;
        Ok(self.next_id)
    }

    /// Turns down a request from Codex: with approvals off, the bridge has nobody to ask.
    async fn decline(&mut self, id: &Value) {
        let line = json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "OmegaStar runs without approvals or questions" } });
        let _ = self.stdin.write_all(format!("{line}\n").as_bytes()).await;
    }

    /// Sends a request and waits for its answer. Notifications on the way go through `tr`; requests are declined.
    async fn call(&mut self, method: &str, params: Value, tr: &mut Translator) -> std::result::Result<Value, String> {
        let id = self.send(method, params).await.map_err(|e| e.to_string())?;
        let wait = async {
            loop {
                let Ok(Some(line)) = self.lines.next_line().await else { return Err("Codex stopped".to_string()) };
                let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                if let Some(answer) = response_to(&v, id) {
                    return answer;
                }
                match (v.get("id"), v["method"].as_str()) {
                    (Some(rid), Some(_)) => self.decline(&rid.clone()).await,
                    (None, Some(m)) => tr.handle(m, &v["params"]).iter().for_each(emit),
                    _ => {}
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(120), wait).await.unwrap_or_else(|_| Err(format!("Codex did not answer {method}")))
    }
}

/// Reads stdin on its own thread, one line at a time, until it closes.
fn read_stdin() -> mpsc::UnboundedReceiver<String> {
    let (tx, rx) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut line = String::new();
        loop {
            line.clear();
            match std::io::BufRead::read_line(&mut stdin.lock(), &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if tx.send(line.trim_end().to_string()).is_err() {
                        break;
                    }
                }
            }
        }
    });
    rx
}

/// The run's developer instructions: OmegaStar's system prompt, then the handbook and the company page as Claude Code
/// would read them.
fn instructions(c: &BridgeConfig) -> String {
    let mut text = c.system_prompt.trim().to_string();
    for f in &c.instruction_files {
        if let Ok(body) = std::fs::read_to_string(f) {
            text.push_str(&format!("\n\nContents of {} (instructions):\n\n{}", f.display(), body.trim()));
        }
    }
    text
}

/// A message waiting for its turn.
struct Input {
    text: String,
    uuid: Option<String>,
}

/// Only one input RPC at a time. A refused steer stays ahead of later messages,
/// including when completion crossed its reply on the wire.
enum Pending {
    Start { input: Input, early: Vec<Value> },
    Steer { input: Input, turn: String },
}

struct Bridge {
    server: Server,
    tr: Translator,
    thread: String,
    effort: Option<String>,
    pending: Option<(u64, Pending)>,
    queue: VecDeque<Input>,
    session: String,
    role: Option<Value>,
    wait_for_end: bool,
    interrupt: bool,
    deferred: Option<Value>,
    threads: PathBuf,
}

impl Bridge {
    async fn pump(&mut self) -> std::result::Result<(), String> {
        if self.interrupt {
            if let Some(t) = self.tr.active() {
                self.server.send("turn/interrupt", json!({"threadId":self.thread,"turnId":t})).await.map_err(|e| e.to_string())?;
                self.wait_for_end = true;
                // Never retry a refused steer once cancellation has been requested.
                if matches!(self.pending, Some((_, Pending::Steer { .. }))) {
                    self.pending = None;
                }
                self.interrupt = false;
            } else if self.pending.is_none() {
                self.interrupt = false;
            }
            return Ok(());
        }
        if self.pending.is_some() || self.wait_for_end {
            return Ok(());
        }
        let Some(input) = self.queue.pop_front() else { return Ok(()) };
        self.pending = Some(if let Some(t) = self.tr.active() {
            let id = self.server.send("turn/steer", steer_params(&self.thread, t, &input.text)).await.map_err(|e| e.to_string())?;
            (id, Pending::Steer { input, turn: t.into() })
        } else {
            let mut params = turn_params(&self.thread, &input.text, self.effort.as_deref());
            if let Some(role) = self.role.take() {
                params["input"].as_array_mut().unwrap().push(role);
            }
            let id = self.server.send("turn/start", params).await.map_err(|e| e.to_string())?;
            (id, Pending::Start { input, early: vec![] })
        });
        Ok(())
    }

    fn echo(&self, input: &Input) {
        if let Some(uuid) = &input.uuid {
            emit(&replay_line(uuid, &input.text, &self.session));
        }
    }

    fn notify(&mut self, v: &Value) -> bool {
        for out in self.tr.handle(v["method"].as_str().unwrap_or(""), &v["params"]) {
            if out["type"] == "result" && out["is_error"] == false && matches!(self.pending, Some((_, Pending::Steer { .. }))) {
                // Record the acknowledgment before the result. A refused steer
                // remains unheard and starts another turn.
                self.deferred = Some(out);
                continue;
            }
            emit(&out);
            if out["type"] == "result" {
                self.wait_for_end = false;
                // A failed or interrupted turn must not launch queued work on its own.
                if out["is_error"] == true {
                    return false;
                }
            }
        }
        true
    }

    async fn server_line(&mut self, line: &str) -> std::result::Result<bool, String> {
        let Ok(v) = serde_json::from_str::<Value>(line) else { return Ok(true) };
        match (v.get("id"), v["method"].as_str()) {
            (Some(id), Some(_)) => self.server.decline(id).await,
            (Some(id), None) => {
                if !self.pending.as_ref().is_some_and(|(n, _)| id.as_u64() == Some(*n)) {
                    if let Some(error) = v["error"]["message"].as_str() {
                        return Err(format!("Codex could not interrupt the turn: {error}"));
                    }
                    return Ok(true);
                }
                let (id, pending) = self.pending.take().unwrap();
                let answer = response_to(&v, id).unwrap();
                match pending {
                    Pending::Start { input, early } => {
                        let r = answer.map_err(|e| format!("Codex could not start the turn: {e}"))?;
                        let t = r["turn"]["id"].as_str().filter(|s| !s.is_empty()).ok_or("Codex returned no turn id")?;
                        if let Err(e) = keep_thread(&self.threads, &self.session, &self.thread) {
                            eprintln!("codex bridge: could not keep the thread id: {e}");
                        }
                        emit(&self.tr.begin(&self.thread, t));
                        self.echo(&input);
                        for event in early {
                            if !self.notify(&event) {
                                return Ok(false);
                            }
                        }
                    }
                    Pending::Steer { input, turn } => match answer {
                        Ok(r) if r["turnId"] == turn => self.echo(&input),
                        Ok(_) => return Err("Codex acknowledged a message on the wrong turn".into()),
                        Err(e) => {
                            eprintln!("codex bridge: steer refused ({e}); it waits for the next turn");
                            self.wait_for_end = self.tr.active().is_some();
                            self.queue.push_front(input);
                        }
                    },
                }
                if let Some(result) = self.deferred.take() {
                    emit(&result);
                }
            }
            (None, Some(_)) => {
                if let Some((_, Pending::Start { early, .. })) = &mut self.pending {
                    early.push(v);
                } else {
                    return Ok(self.notify(&v));
                }
            }
            _ => {}
        }
        Ok(true)
    }
}

/// A mapping may outlive the rollout, point at an empty thread (a crash between
/// thread/start and turn/start), or refer to an earlier turn of the same session.
fn resumable(r: &Value, id: &str, cwd: &Path, expected: &str) -> bool {
    let t = &r["thread"];
    let Some(dir) = t["cwd"].as_str() else { return false };
    if t["id"] != id || std::fs::canonicalize(dir).ok().is_none_or(|p| Some(p) != std::fs::canonicalize(cwd).ok()) {
        return false;
    }
    let marker = format!("OmegaStar run {expected}");
    t["turns"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|t| t["items"].as_array().into_iter().flatten())
        .filter(|i| i["type"] == "userMessage")
        .flat_map(|i| i["content"].as_array().into_iter().flatten())
        .filter_map(|part| part["text"].as_str())
        .any(|text| text.starts_with("<omega-star>") && text.lines().take_while(|l| *l != "</omega-star>").any(|l| l == marker))
}

async fn open_thread(
    server: &mut Server,
    c: &BridgeConfig,
    settings: &ThreadSettings<'_>,
    tr: &mut Translator,
) -> std::result::Result<(String, Option<String>, bool), String> {
    let model = |r: &Value| r["model"].as_str().map(String::from);
    if let (Some(expected), Some(thread)) = (&c.expected_run, thread_of(&c.threads, &c.session)) {
        match server.call("thread/resume", thread_params(settings, Some(&thread)), tr).await {
            Ok(r) if resumable(&r, &thread, &c.cwd, expected) => return Ok((thread, model(&r), true)),
            Ok(_) => eprintln!("codex bridge: incomplete or mismatched history, rebuilding from office records"),
            Err(e) => eprintln!("codex bridge: could not resume ({e}), rebuilding from office records"),
        }
    }
    let r = server.call("thread/start", thread_params(settings, None), tr).await?;
    let id = r["thread"]["id"].as_str().filter(|id| !id.is_empty()).ok_or("Codex started no thread")?;
    Ok((id.into(), model(&r), false))
}

struct ServerTree(Option<u32>);

impl Drop for ServerTree {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            claude::kill_tree(pid);
        }
    }
}

async fn run(c: BridgeConfig) -> i32 {
    let fail = |tr: &Translator, why: String| {
        eprintln!("codex bridge: {why}");
        emit(&tr.failure(&why));
        1
    };
    let mut tr = Translator::new(TurnSetup { session: c.session.clone(), cwd: c.cwd.to_string_lossy().into_owned(), ..TurnSetup::default() });
    let mut cmd = command(&c.codex);
    cmd.arg("app-server").current_dir(&c.cwd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit()).kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) => return fail(&tr, format!("Codex could not start: {e}")),
    };
    // Include processes that tools launched in their own process groups.
    let _cleanup = ServerTree(child.id());
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else { return fail(&tr, "could not talk to Codex".into()) };
    let mut server = Server { stdin, lines: BufReader::new(stdout).lines(), next_id: 0 };
    let started = async {
        let hello = server.call("initialize", initialize_params(), &mut tr).await?;
        server.stdin.write_all(INITIALIZED.as_bytes()).await.map_err(|e| e.to_string())?;
        let models = server.call("model/list", json!({}), &mut tr).await.unwrap_or(Value::Null);
        let entry = model_entry(&models, c.model.as_deref());
        let efforts = entry.map(efforts_of).unwrap_or_default();
        let effort = c.effort.as_deref().map(|e| clamp_effort(e, &efforts));
        let list = match server.call("skills/extraRoots/set", json!({ "extraRoots": [c.skills_root] }), &mut tr).await {
            Ok(_) => server.call("skills/list", json!({ "cwds": [c.cwd] }), &mut tr).await.unwrap_or(Value::Null),
            Err(_) => Value::Null,
        };
        let (skills, role) = skills::role_input(&c, &list)?;
        let text = instructions(&c);
        let cwd = c.cwd.to_string_lossy();
        let settings = ThreadSettings {
            cwd: &cwd,
            model: c.model.as_deref(),
            sandbox: &c.sandbox,
            writable_roots: &c.writable_roots,
            instructions: &text,
            mcp_url: &c.mcp_url,
            computer_use: c.computer_use.as_ref(),
        };
        let (thread, model, resumed) = open_thread(&mut server, &c, &settings, &mut tr).await?;
        let version = hello["userAgent"].as_str().and_then(|a| a.split('/').nth(1)).and_then(|v| v.split_whitespace().next()).map(String::from);
        let model = model.or(c.model.clone()).or_else(|| entry.and_then(|e| e["id"].as_str().map(String::from))).unwrap_or_default();
        Ok::<_, String>((
            thread,
            effort,
            resumed,
            role,
            TurnSetup { session: c.session.clone(), cwd: cwd.into_owned(), model, version, skills, role: Some(c.role.clone()) },
        ))
    };
    let (thread, effort, resumed, role, setup) = match started.await {
        Ok(s) => s,
        Err(e) => return fail(&tr, format!("Codex could not start the run: {e}")),
    };
    tr.set_setup(setup);
    let mut b = Bridge {
        server,
        tr,
        thread,
        effort,
        pending: None,
        queue: VecDeque::new(),
        session: c.session,
        role: Some(role),
        wait_for_end: false,
        interrupt: false,
        deferred: None,
        threads: c.threads,
    };
    emit(&json!({"type":"codex_ready","resumed":resumed}));
    let mut input = read_stdin();
    let mut stdin_open = true;
    loop {
        if let Err(e) = b.pump().await {
            return fail(&b.tr, format!("Could not send the message to Codex: {e}"));
        }
        if !stdin_open && b.tr.active().is_none() && b.queue.is_empty() && b.pending.is_none() {
            return 0;
        }
        tokio::select! {
            line = b.server.lines.next_line() => match line {
                Ok(Some(line)) => match b.server_line(&line).await {
                    Ok(true) => {}
                    Ok(false) => return 1,
                    Err(e) => return fail(&b.tr, e),
                },
                _ => return fail(&b.tr, "Codex stopped before the turn ended".into()),
            },
            line = input.recv(), if stdin_open => match line {
                // EOF without CLOSE means the office died. Stop the entire server
                // tree before recovery can repeat the work.
                None => return 1,
                Some(line) if line == CLOSE.trim_end() => stdin_open = false,
                Some(line) => match incoming(&line) {
                    Incoming::User { text, uuid } => b.queue.push_back(Input { text, uuid }),
                    Incoming::Interrupt => {
                        b.queue.clear();
                        b.interrupt = b.tr.active().is_some() || matches!(b.pending, Some((_, Pending::Start { .. })));
                    }
                    Incoming::Other => {}
                },
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thread_id_alone_does_not_establish_history() {
        let cwd = std::env::temp_dir();
        let mut r = json!({"thread":{"id":"p","cwd":cwd,"turns":[]}});
        assert!(!resumable(&r, "p", &cwd, "one"));
        r["thread"]["turns"] =
            json!([{"items":[{"type":"userMessage","content":[{"type":"text","text":"<omega-star>\nSystem note\n\nOmegaStar run one\n</omega-star>\nGo"}]}]}]);
        assert!(!resumable(&r, "q", &cwd, "one"));
        assert!(!resumable(&r, "p", &cwd, "two"));
        assert!(resumable(&r, "p", &cwd, "one"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn early_notifications_cannot_redirect_steering_or_cancel_another_turn() {
        let mut child = tokio::process::Command::new("cat").stdin(Stdio::piped()).stdout(Stdio::piped()).kill_on_drop(true).spawn().unwrap();
        let server = Server { stdin: child.stdin.take().unwrap(), lines: BufReader::new(child.stdout.take().unwrap()).lines(), next_id: 0 };
        let threads = crate::fixtures::temp_dir("bridge");
        let input = |text: &str| Input { text: text.into(), uuid: None };
        let mut b = Bridge {
            server,
            tr: Translator::default(),
            thread: "p".into(),
            effort: None,
            pending: None,
            queue: VecDeque::from([input("go"), input("extra")]),
            session: "s".into(),
            role: None,
            wait_for_end: false,
            interrupt: false,
            deferred: None,
            threads,
        };
        b.pump().await.unwrap();
        b.server.lines.next_line().await.unwrap();
        for id in ["previous", "child"] {
            for m in ["turn/started", "turn/completed"] {
                b.server_line(&json!({"method":m,"params":{"threadId":id,"turn":{"id":id}}}).to_string()).await.unwrap();
            }
        }
        b.server_line(r#"{"id":1,"result":{"turn":{"id":"current"}}}"#).await.unwrap();
        b.pump().await.unwrap();
        let request: Value = serde_json::from_str(&b.server.lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(request["params"]["expectedTurnId"], "current");
        b.server_line(r#"{"method":"turn/completed","params":{"threadId":"p","turn":{"id":"current","status":"completed","items":[{"type":"agentMessage","text":"first"}]}}}"#).await.unwrap();
        assert!(b.deferred.is_some());
        b.server_line(r#"{"id":2,"error":{"message":"turn ended"}}"#).await.unwrap();
        assert!(b.deferred.is_none());
        b.pump().await.unwrap();
        let request: Value = serde_json::from_str(&b.server.lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(request["method"], "turn/start");
        assert_eq!(request["params"]["input"][0]["text"], "extra");
        b.interrupt = true;
        b.server_line(r#"{"id":3,"result":{"turn":{"id":"next"}}}"#).await.unwrap();
        b.pump().await.unwrap();
        let request: Value = serde_json::from_str(&b.server.lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(request["method"], "turn/interrupt");
        assert_eq!(request["params"], json!({"threadId":"p","turnId":"next"}));
        std::fs::remove_dir_all(b.threads).unwrap();
    }
}
