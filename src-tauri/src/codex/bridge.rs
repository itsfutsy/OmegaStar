//! The Codex bridge: OmegaStar started with `--codex-bridge <config>` runs this instead of the app. It reads
//! Claude Code's stream-json input on stdin, drives `codex app-server` over JSON-RPC, and writes Claude Code's
//! stream-json on stdout (`translate`), so a Codex run looks to the run loop like any other.

use super::translate::*;
use super::*;
use std::collections::{HashMap, VecDeque};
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

/// The names of the skills Codex found in the employee's skills folder.
fn own_skills(list: &Value, root: &Path) -> Vec<String> {
    let root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut names: Vec<String> = list["data"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|d| d["skills"].as_array().into_iter().flatten())
        .filter(|s| s["path"].as_str().is_some_and(|p| Path::new(p).starts_with(&root)))
        .filter_map(|s| s["name"].as_str().map(String::from))
        .collect();
    names.dedup();
    names
}

/// A message waiting for its turn.
struct Input {
    text: String,
    uuid: Option<String>,
}

/// What a request in flight was for.
enum Pending {
    Start(Input),
    Steer(Input),
    Other,
}

#[derive(PartialEq)]
enum Turn {
    Idle,
    Starting,
    Running(String),
}

/// Everything the bridge does between Codex starting and the run ending.
struct Bridge {
    server: Server,
    tr: Translator,
    thread: String,
    effort: Option<String>,
    turn: Turn,
    pending: HashMap<u64, Pending>,
    queue: VecDeque<Input>,
    session: String,
}

impl Bridge {
    async fn start_turn(&mut self, input: Input) {
        let params = turn_params(&self.thread, &input.text, self.effort.as_deref());
        match self.server.send("turn/start", params).await {
            Ok(id) => {
                self.pending.insert(id, Pending::Start(input));
                self.turn = Turn::Starting;
            }
            Err(e) => emit(&self.tr.failure(&format!("Codex could not take the message: {e}"))),
        }
    }

    async fn steer(&mut self, turn: String, input: Input) {
        match self.server.send("turn/steer", steer_params(&self.thread, &turn, &input.text)).await {
            Ok(id) => {
                self.pending.insert(id, Pending::Steer(input));
            }
            Err(_) => self.queue.push_back(input),
        }
    }

    /// A message from the run loop: a new turn when none runs, into the running one otherwise.
    async fn take(&mut self, input: Input) {
        match &self.turn {
            Turn::Idle => self.start_turn(input).await,
            Turn::Starting => self.queue.push_back(input),
            Turn::Running(t) => self.steer(t.clone(), input).await,
        }
    }

    /// Once a turn runs, what waited for it goes into it.
    async fn flush_into(&mut self, turn: String) {
        while let Some(input) = self.queue.pop_front() {
            self.steer(turn.clone(), input).await;
        }
    }

    fn echo(&self, input: &Input) {
        if let Some(uuid) = &input.uuid {
            emit(&replay_line(uuid, &input.text, &self.session));
        }
    }

    /// Between turns: the next waiting message starts one.
    async fn next(&mut self) {
        if self.turn == Turn::Idle {
            if let Some(input) = self.queue.pop_front() {
                self.start_turn(input).await;
            }
        }
    }

    /// One line from the app-server.
    async fn server_line(&mut self, line: &str) {
        let Ok(v) = serde_json::from_str::<Value>(line) else { return };
        match (v.get("id").cloned(), v["method"].as_str()) {
            (Some(id), Some(_)) => self.server.decline(&id).await,
            (Some(id), None) => {
                let answer = v.get("error").map(|e| e["message"].as_str().unwrap_or("refused").to_string());
                match (id.as_u64().and_then(|id| self.pending.remove(&id)), answer) {
                    (Some(Pending::Start(input)), None) => {
                        let t = v["result"]["turn"]["id"].as_str().unwrap_or("").to_string();
                        if self.turn == Turn::Starting {
                            self.turn = Turn::Running(t.clone());
                        }
                        self.echo(&input);
                        if let Turn::Running(t) = &self.turn {
                            self.flush_into(t.clone()).await;
                        }
                    }
                    (Some(Pending::Start(_)), Some(e)) => {
                        emit(&self.tr.failure(&format!("Codex could not start the turn: {e}")));
                        self.turn = Turn::Idle;
                        self.next().await;
                    }
                    (Some(Pending::Steer(input)), None) => self.echo(&input),
                    (Some(Pending::Steer(input)), Some(e)) => {
                        // The turn ended first: the message starts the next one.
                        eprintln!("codex bridge: steer refused ({e}); it waits for the next turn");
                        self.queue.push_back(input);
                        self.next().await;
                    }
                    (Some(Pending::Other), Some(e)) => eprintln!("codex bridge: {e}"),
                    _ => {}
                }
            }
            (None, Some(method)) => {
                let params = &v["params"];
                for out in self.tr.handle(method, params) {
                    emit(&out);
                }
                match method {
                    "turn/started" if self.turn == Turn::Starting => {
                        let t = params["turn"]["id"].as_str().unwrap_or("").to_string();
                        self.turn = Turn::Running(t.clone());
                        self.flush_into(t).await;
                    }
                    "turn/completed" => {
                        self.turn = Turn::Idle;
                        self.next().await;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

/// Opens the thread: the session's own when it has one, else a new one. Returns its id and model.
async fn open_thread(server: &mut Server, c: &BridgeConfig, settings: &ThreadSettings<'_>, tr: &mut Translator) -> std::result::Result<(String, Option<String>), String> {
    let id_of = |r: &Value| (r["thread"]["id"].as_str().unwrap_or("").to_string(), r["model"].as_str().map(String::from));
    if let Some(thread) = thread_of(&c.threads, &c.session) {
        match server.call("thread/resume", thread_params(settings, Some(&thread)), tr).await {
            Ok(r) if !id_of(&r).0.is_empty() => return Ok(id_of(&r)),
            Ok(_) => eprintln!("codex bridge: resume gave no thread; starting a new one"),
            Err(e) => eprintln!("codex bridge: could not resume the thread ({e}); starting a new one"),
        }
    }
    let r = server.call("thread/start", thread_params(settings, None), tr).await?;
    let (id, model) = id_of(&r);
    if id.is_empty() {
        return Err("Codex started no thread".into());
    }
    Ok((id, model))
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
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) => return fail(&tr, format!("Codex could not start: {e}")),
    };
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else { return fail(&tr, "could not talk to Codex".into()) };
    let mut server = Server { stdin, lines: BufReader::new(stdout).lines(), next_id: 0 };
    let started = async {
        let hello = server.call("initialize", initialize_params(), &mut tr).await?;
        server.stdin.write_all(INITIALIZED.as_bytes()).await.map_err(|e| e.to_string())?;
        let models = server.call("model/list", json!({}), &mut tr).await.unwrap_or(Value::Null);
        let entry = model_entry(&models, c.model.as_deref());
        let efforts = entry.map(efforts_of).unwrap_or_default();
        let effort = c.effort.as_deref().map(|e| clamp_effort(e, &efforts));
        let mut skills = vec![];
        if server.call("skills/extraRoots/set", json!({ "extraRoots": [c.skills_root] }), &mut tr).await.is_ok() {
            let list = server.call("skills/list", json!({ "cwds": [c.cwd] }), &mut tr).await.unwrap_or(Value::Null);
            skills = own_skills(&list, &c.skills_root);
        }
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
        let (thread, model) = open_thread(&mut server, &c, &settings, &mut tr).await?;
        if let Err(e) = keep_thread(&c.threads, &c.session, &thread) {
            eprintln!("codex bridge: could not keep the thread id, so the next turn starts afresh: {e}");
        }
        let version = hello["userAgent"].as_str().and_then(|a| a.split('/').nth(1)).and_then(|v| v.split_whitespace().next()).map(String::from);
        let model = model.or(c.model.clone()).or_else(|| entry.and_then(|e| e["id"].as_str().map(String::from))).unwrap_or_default();
        Ok::<_, String>((thread, effort, TurnSetup { session: c.session.clone(), cwd: cwd.into_owned(), model, version, skills }))
    };
    let (thread, effort, setup) = match started.await {
        Ok(s) => s,
        Err(e) => return fail(&tr, format!("Codex could not start the run: {e}")),
    };
    tr.set_setup(setup);
    let mut b = Bridge { server, tr, thread, effort, turn: Turn::Idle, pending: HashMap::new(), queue: VecDeque::new(), session: c.session.clone() };
    let mut input = read_stdin();
    let mut stdin_open = true;
    loop {
        if !stdin_open && b.turn == Turn::Idle && b.queue.is_empty() && b.pending.is_empty() {
            return 0;
        }
        tokio::select! {
            line = b.server.lines.next_line() => match line {
                Ok(Some(line)) => b.server_line(&line).await,
                _ => {
                    if b.turn == Turn::Idle && !stdin_open {
                        return 0;
                    }
                    let _ = child.wait().await;
                    return fail(&b.tr, "Codex stopped before the turn ended".into());
                }
            },
            line = input.recv(), if stdin_open => match line {
                None => stdin_open = false,
                Some(line) => match incoming(&line) {
                    Incoming::User { text, uuid } => b.take(Input { text, uuid }).await,
                    Incoming::Interrupt => {
                        if let Turn::Running(t) = &b.turn {
                            let params = json!({ "threadId": b.thread, "turnId": t });
                            if let Ok(id) = b.server.send("turn/interrupt", params).await {
                                b.pending.insert(id, Pending::Other);
                            }
                        }
                    }
                    Incoming::Other => {}
                },
            },
        }
    }
}

