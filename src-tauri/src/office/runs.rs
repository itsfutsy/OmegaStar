//! The run queue: enqueueing, claiming, gathering a snapshot, executing and cancelling runs.

use super::*;
use crate::cards;

const EVENT_BATCH: Duration = Duration::from_millis(100);
/// How long a run that replied waits for its helpers (sub-agents, monitors, shells) still working before they are
/// stopped. An hour, since helpers left working past a turn mostly finish within one: stopping them sooner cut off
/// work an employee then redid or dropped. Your messages go into the run till then.
const HELPER_WAIT: Duration = Duration::from_secs(if cfg!(test) { 3 } else { 3600 });
/// Told to a run whose Chrome dropped, with `{ceo}` filled in.
const CHROME_NOTE: &str = "OmegaStar: Chrome is not connected, so {ceo} has been asked to reconnect it. Do not ask {ceo} about it yourself. Carry on with what does not need Chrome. If the rest needs Chrome, finish with what you have and say what is left; you will be picked up again once it is back.";

/// What the words sent into a run at work are.
#[derive(Clone, Copy)]
pub(super) enum Sent<'a> {
    /// You typed them.
    Typed,
    /// You said them on a call. `note` goes to the run with them, and is not kept as yours.
    Spoken { note: Option<&'a str> },
    /// Your answers on cards of an earlier turn. A run that ends without taking them hands them to a turn of their own.
    Answers,
    /// Your answer on this card, which the run itself asked with.
    OwnCard(&'a Card),
}

impl Active {
    /// The journal and pending list are updated under the same lock used to
    /// accept an acknowledgement. A card answer is a steer with its decision
    /// attached, so recovery can also keep the corresponding card closed.
    pub(super) fn submit(&mut self, text: &str, sent: Sent) -> Option<RunEvent> {
        let id = uuid::Uuid::new_v4().to_string();
        let told = match sent {
            Sent::Spoken { note: Some(note) } => format!("{text}\n\n{note}"),
            _ => text.into(),
        };
        self.input.as_ref()?.send(self.harness.unwrap_or_default().message(&told, Some(&id))).ok()?;
        self.typed_to |= matches!(sent, Sent::Typed);
        self.waiting.push(id.clone());
        let event = RunEvent::User { text: text.into(), id: Some(id) };
        if let Some(file) = &self.transcript {
            let line = match sent {
                Sent::Typed | Sent::Spoken { .. } => harness::omega_line(&event),
                Sent::Answers => json!({"type":"omega", "event":event, harness::CARD_ANSWER:true}).to_string(),
                Sent::OwnCard(card) => json!({"type":"omega", "event":event, "answered_card":card}).to_string(),
            };
            append_line(file, &line);
        }
        let card = if let Sent::OwnCard(card) = sent { Some(card) } else { None };
        Some(harness::display_event(event, card))
    }
}

impl Office {
    pub(super) fn enqueue(&self, run: Run, session: String) -> Result<Run> {
        self.db().insert_run(&run, &session)?;
        self.queued(run)
    }

    pub(super) fn enqueue_retry(&self, run: Run, session: String, original: &str) -> Result<Run> {
        self.db().insert_retry(&run, &session, original)?;
        self.queued(run)
    }

    /// Tells the app about `run`, just put in the queue, starts what can start, and returns `run` as the store now has it.
    pub(super) fn queued(&self, run: Run) -> Result<Run> {
        self.sink().run_updated(&run);
        self.pump();
        self.sink().org_changed();
        Ok(self.db().run(&run.id)?.map(|r| r.run).unwrap_or(run))
    }

    pub fn run_now(&self, employee_id: &str, instruction: Option<String>) -> Result<Run> {
        self.db().employee(employee_id)?.ok_or_else(|| AppError::not_found("employee not found"))?;
        let prompt = instruction.filter(|i| !i.trim().is_empty()).unwrap_or_else(|| DEFAULT_PROMPT.into());
        let run = Run::new(employee_id, RunKind::Manual, prompt, now());
        let session = run.id.clone();
        self.enqueue(run, session)
    }

    /// Decodes and checks the files attached to a message: at most `MAX_ATTACHMENTS`, each within
    /// `MAX_ATTACHMENT_BYTES`, under safe de-duplicated names.
    pub(super) fn decode_attachments(attachments: &[NewAttachment]) -> Result<Vec<(String, Vec<u8>)>> {
        use base64::Engine;
        if attachments.len() > MAX_ATTACHMENTS {
            return Err(AppError::invalid(format!("attach at most {MAX_ATTACHMENTS} files at a time")));
        }
        let names = attachment_names(attachments.iter().map(|a| a.name.as_str()));
        let mut files = vec![];
        for (a, name) in attachments.iter().zip(names) {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(&a.data)
                .map_err(|_| AppError::invalid(format!("{name} could not be read")))?;
            if bytes.len() > MAX_ATTACHMENT_BYTES {
                return Err(AppError::invalid(format!("{name} is larger than {} MB", MAX_ATTACHMENT_BYTES / (1024 * 1024))));
            }
            files.push((name, bytes));
        }
        Ok(files)
    }

    /// Saves decoded attachments under the employee's `attachments/<run id>/` and names them on the run.
    pub(super) fn attach(&self, run: &mut Run, files: &[(String, Vec<u8>)]) -> Result<()> {
        if files.is_empty() {
            return Ok(());
        }
        let dir = claude::attachments_dir(&self.employee_dir(&run.employee_id), &run.id);
        let written = fs::create_dir_all(&dir).and_then(|_| files.iter().try_for_each(|(name, bytes)| fs::write(dir.join(name), bytes)));
        if let Err(err) = written {
            let _ = fs::remove_dir_all(&dir);
            return Err(AppError::internal(format!("Could not save the attachments: {err}")));
        }
        run.attachments = files.iter().map(|(name, _)| name.clone()).collect();
        Ok(())
    }

    /// Starts a new conversation with the employee (a task under the hood): a thread of its own, so they
    /// work on it at the same time as everything else. Every next message in it is a reply (`reply_to_run`).
    pub fn start_task(&self, employee_id: &str, text: &str, attachments: Vec<NewAttachment>) -> Result<Run> {
        let text = text.trim();
        if text.is_empty() && attachments.is_empty() {
            return Err(AppError::invalid("message is empty"));
        }
        let files = Self::decode_attachments(&attachments)?;
        let mut run = {
            let e = self.db().employee(employee_id)?.ok_or_else(|| AppError::not_found("employee not found"))?;
            let names: Vec<String> = attachments.iter().map(|a| a.name.clone()).collect();
            Run::new(&e.id, RunKind::Task { label: threads::task_label(text, &names), from: None, context: String::new() }, text.to_string(), now())
        };
        self.attach(&mut run, &files)?;
        let session = run.id.clone();
        self.enqueue(run, session)
    }

    /// The file behind one of a run's attachments.
    pub fn attachment_path(&self, run_id: &str, name: &str) -> Result<PathBuf> {
        let run = self.run(run_id)?;
        if !run.attachments.iter().any(|a| a == name) {
            return Err(AppError::not_found("attachment not found"));
        }
        let path = claude::attachments_dir(&self.employee_dir(&run.employee_id), run_id).join(name);
        if !path.is_file() {
            return Err(AppError::not_found(format!("{name} is no longer there")));
        }
        Ok(path)
    }

    pub fn runs(&self, employee_id: Option<&str>, limit: u32) -> Result<Vec<Run>> {
        self.db().recent_runs(employee_id, limit.clamp(1, 1000))
    }

    /// The newest runs whose instruction, report or a card's question contains `query`, for the command palette.
    pub fn search_runs(&self, query: &str, limit: u32) -> Result<Vec<Run>> {
        self.db().search_runs(query, limit.clamp(1, 200))
    }

    /// Resolve a queued retry against its captured provider, even if the
    /// employee has changed providers since the original claim.
    pub fn queue_hold(&self, run_id: &str) -> Result<Option<QueueHold>> {
        let harness = {
            let db = self.db();
            let Some(r) = db.run(run_id)?.filter(|r| r.run.state == RunState::Queued) else { return Ok(None) };
            if let Some(pinned) = db.execution(run_id)? {
                pinned.harness
            } else {
                let Some(e) = db.employee(&r.run.employee_id)? else { return Ok(None) };
                harness_for(&e, &db.settings()?.unwrap_or_default())
            }
        };
        let (until, rate_limit) = match harness {
            Harness::Claude => {
                let u = lock(&self.0.usage);
                (u.held_until, u.held_for_rate_limit)
            }
            Harness::Codex => {
                let hold = lock(&self.0.codex_hold);
                (hold.until, hold.rate)
            }
        };
        Ok(until.filter(|t| *t > now()).map(|until| QueueHold { until, rate_limit }))
    }

    pub fn usage_week(&self, starts: [Ts; 7]) -> Result<UsageWeek> {
        self.read_snapshot(|db| db.usage_week(starts))
    }

    /// Each routine of `employee_id` (with `None`, everyone's) and what its runs did since it began, for the one
    /// sentence under it on the employee's page.
    pub fn routine_lines(&self, employee_id: Option<&str>) -> Result<Vec<RoutineLine>> {
        let db = self.db();
        let ceo = ceo_of(&db)?;
        let mut lines = db.routine_lines(employee_id)?;
        // Only a routine that asks you every time says how your answers went, so only its cards are read.
        for l in lines.iter_mut().filter(|l| l.runs >= 2 && l.asked == l.runs) {
            l.approved_in_a_row = Some(approved_in_a_row(&db.newest_schedule_runs(&l.schedule_id, APPROVALS_READ)?, &ceo));
        }
        Ok(lines)
    }

    /// How the team grew and what it got done, day by day, for the Usage page.
    pub fn team_stats(&self, include_numbers: bool) -> Result<TeamStats> {
        // The all-time aggregates scan the run history. Keep them off the
        // writer lock and read the tables from a single WAL snapshot.
        self.read_snapshot(|db| db.team_stats(include_numbers))
    }

    pub fn run(&self, run_id: &str) -> Result<Run> {
        self.db().run(run_id)?.map(|r| r.run).ok_or_else(|| AppError::not_found("run not found"))
    }

    pub fn run_detail(&self, run_id: &str) -> Result<RunDetail> {
        let (run, children) = self.read_snapshot(|db| {
            let run = db.run(run_id)?.ok_or_else(|| AppError::not_found("run not found"))?.run;
            Ok((run, db.children(run_id)?))
        })?;
        let replay = self.0.replays.of(run_id);
        let events = match lock(&replay).read_file(&self.transcript_path(run_id), &self.employee_dir(&run.employee_id)) {
            Ok(events) => events.to_vec(),
            // Retention can remove transcripts, and queued runs have no file yet.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
            Err(e) => return Err(e.into()),
        };
        Ok(RunDetail { events, run, children })
    }

    pub fn cancel_run(&self, run_id: &str) -> Result<()> {
        let queued = {
            let db = self.db();
            let mut r = db.run(run_id)?.ok_or_else(|| AppError::not_found("run not found"))?.run;
            match r.state {
                RunState::Queued => {
                    r.state = RunState::Cancelled;
                    r.ended_at = Some(now());
                    db.save_run(&r)?;
                    Some(r)
                }
                _ => None,
            }
        };
        match queued {
            Some(r) => {
                self.sink().run_updated(&r);
                // As a run's end does: an ask it brought is stamped, and reports an earlier attempt took in are held again.
                if let Err(e) = self.deliver_answers(&r) {
                    log!("delivering answers after cancelling run {} failed: {e}", r.id);
                }
                if let Err(e) = self.resend_answers(&r) {
                    log!("sending on your answers after cancelling run {} failed: {e}", r.id);
                }
                self.0.finished.send_modify(|n| *n += 1);
                self.sink().org_changed();
            }
            None => {
                let pid = {
                    let mut active = lock(&self.0.active);
                    active.get_mut(run_id).and_then(|a| {
                        a.cancelled = true;
                        a.pid
                    })
                };
                if let Some(pid) = pid {
                    claude::kill_tree(pid);
                }
            }
        }
        Ok(())
    }

    /// Kills every live run and routine condition (on Quit): children would otherwise outlive the Office.
    pub fn shutdown(&self) {
        self.0.closing.store(true, Ordering::SeqCst);
        let pids: Vec<u32> = lock(&self.0.active).values_mut().filter_map(|a| {
            a.cancelled = true;
            a.pid
        }).collect();
        let polls: Vec<u32> = lock(&self.0.polling).values().flatten().copied().collect();
        for pid in pids.into_iter().chain(polls) {
            claude::kill_tree(pid);
        }
        let _ = fs::remove_file(self.0.data_dir.join(RUNNING_MARKER));
    }

    /// Starts every queued run that is free to go, within the global cap (`cap`). A conversation takes turns (one
    /// run per session at a time), and an employee does as many pieces of background work at once as the cap, each
    /// in one of their lanes; a colleague's answer or question runs beside it (`fast_lane`), and so do their
    /// conversations with you, which never wait for the cap (`Run::uncapped`). A routine never runs twice at once,
    /// though, whatever the lanes. One run at a time of a routine marked urgent (`Schedule::urgent`) goes past the
    /// cap and its employee's lanes. Delegated runs whose parent is running bypass the cap too, though not their
    /// employee's lanes: the parent is blocked on them, so capping them could deadlock. Nothing starts while the
    /// disk is nearly full.
    pub(super) fn pump(&self) {
        // A sandbox keeps its queue as it is: nothing in it ever starts.
        if self.0.closing.load(Ordering::SeqCst) || self.0.sandbox || self.disk_full() {
            return;
        }
        let (started, dropped) = match self.claim_runnable() {
            Ok(v) => v,
            Err(e) => {
                log!("dispatch failed: {e}");
                return;
            }
        };
        for run in &dropped {
            self.sink().run_updated(run);
        }
        if !dropped.is_empty() {
            self.0.finished.send_modify(|n| *n += 1);
            self.sink().org_changed();
        }
        for run in &started {
            self.sink().run_updated(run);
            let office = self.clone();
            let run = run.clone();
            self.0.rt.spawn(async move { office.execute(run).await });
        }
        if !started.is_empty() {
            self.sink().org_changed();
        }
    }

    /// The queued runs to start now, and the reply checks and nudges no longer needed, cancelled.
    fn claim_runnable(&self) -> Result<(Vec<Run>, Vec<Run>)> {
        let stamp = self.run_build();
        // Each read takes its own lock and lets it go before the store is locked (see Inner).
        let at = now();
        let usage = self.usage_limits();
        let held = usage.held_until.is_some_and(|t| t > at);
        let codex_held = self.codex_held(at);
        let account_ok = self.account_cached().is_some() && usage.account_issue.is_none();
        let awake = !GATE_DARK_WAKE || self.0.awake.load(Ordering::Relaxed);
        let db = self.db();
        // One unit: a run marked running here must be returned, or it would never start.
        let claimed = db.tx(|| {
            let cap = cap(&db)?;
            // Each harness has its own hold, and only Claude Code needs its account set up.
            let settings = db.settings()?.unwrap_or_default();
            let employees: HashMap<_, _> = db.employees()?.into_iter().map(|e| (e.id.clone(), e)).collect();
            let running = db.records_in_state(RunState::Running)?;
            let mut sessions: HashSet<String> = running.iter().map(|r| r.session.clone()).collect();
            // Background runs going per employee, each in one of their lanes.
            let mut working: HashMap<String, usize> = HashMap::new();
            for r in running.iter().filter(|r| takes_a_lane(&r.run.kind)) {
                *working.entry(r.run.employee_id.clone()).or_default() += 1;
            }
            let running_ids: HashSet<String> = running.iter().map(|r| r.run.id.clone()).collect();
            // Employees with anything going, which a tidy waits out, and the routines going.
            let mut busy: HashSet<String> = running.iter().map(|r| r.run.employee_id.clone()).collect();
            let mut routines: HashSet<String> = running.iter().filter_map(|r| routine_of(&r.run.kind)).collect();
            let mut urgent_going = running.iter().any(|r| r.run.urgent_at_start);
            let mut capped = running.iter().filter(|r| !r.run.uncapped()).count();
            let mut started = vec![];
            let mut dropped = vec![];
            for RunRecord { run: mut r, session } in db.records_in_state(RunState::Queued)? {
                let gone = match &r.kind {
                    RunKind::ReplyCheck { request_id, .. } | RunKind::Nudge { request_id, .. } => {
                        db.request(request_id)?.as_ref().and_then(watch::Facts::of).is_none().then_some("the request was answered or stopped")
                    }
                    RunKind::WaitLook { check_id } => {
                        (!db.check(check_id)?.is_some_and(|c| looks::lookable(&c, at))).then_some("the wait turned up, closed or reached its date")
                    }
                    _ => None,
                };
                if let Some(why) = gone {
                    r.state = RunState::Cancelled;
                    r.ended_at = Some(now());
                    r.error = Some(format!("No longer needed: {why}."));
                    db.save_run(&r)?;
                    dropped.push(r);
                    continue;
                }
                if sessions.contains(&session) {
                    continue;
                }
                // A later reply on a different harness must still wait for this retry.
                let pinned = db.execution(&r.id)?;
                if pinned.is_some() {
                    sessions.insert(session.clone());
                }
                // Not due yet: a paused hand-off, an answer queued again, or reports held for a manager.
                if r.not_before.is_some_and(|t| t > at) {
                    continue;
                }
                let Some(employee) = employees.get(&r.employee_id) else {
                    r.state = RunState::Cancelled;
                    r.ended_at = Some(now());
                    r.error = Some("This employee has left the company.".into());
                    db.save_run(&r)?;
                    dropped.push(r);
                    continue;
                };
                // A slot may have been queued before Pause, or its condition may
                // have completed since. Manual runs and ordinary replies still start.
                if settings.paused && (matches!(r.kind, RunKind::Scheduled { .. }) || r.check.is_some()) {
                    continue;
                }
                let config = pinned.unwrap_or_else(|| harness::Execution::capture(employee, &settings, &r.kind));
                let codex = config.harness == Harness::Codex;
                let (held, account_ok) = if codex { (codex_held, true) } else { (held, account_ok) };
                if holds(&r, held, account_ok, busy.contains(&r.employee_id), awake) {
                    continue;
                }
                let lane = takes_a_lane(&r.kind);
                let free = working.get(&r.employee_id).copied().unwrap_or(0) < cap;
                let routine = routine_of(&r.kind);
                if routine.as_ref().is_some_and(|s| routines.contains(s)) {
                    continue;
                }
                r.urgent_at_start = match &routine {
                    Some(id) => db.schedule(id)?.is_some_and(|(s, _)| s.urgent),
                    None => false,
                };
                let jumps = r.urgent_at_start && !urgent_going;
                if lane && !free && !jumps {
                    continue;
                }
                let exempt = jumps || r.uncapped() || r.parent_run_id().map(|p| running_ids.contains(p)).unwrap_or(false);
                if capped >= cap && !exempt {
                    // Its session's later turns wait behind it, so a reply typed after a tap never overtakes the tap.
                    sessions.insert(session);
                    continue;
                }
                r.state = RunState::Running;
                r.started_at = Some(now());
                r.build = Some(stamp.clone());
                db.claim_execution(&r.id, &config)?;
                db.save_run(&r)?;
                sessions.insert(session);
                if lane {
                    *working.entry(r.employee_id.clone()).or_default() += 1;
                }
                busy.insert(r.employee_id.clone());
                routines.extend(routine);
                urgent_going |= r.urgent_at_start;
                if !r.uncapped() {
                    capped += 1;
                }
                started.push(r);
            }
            Ok((started, dropped))
        })?;
        // Registered while the store is still locked, so a cancel that sees a run as running finds it. A card
        // raised before a usage limit requeued the run is still its one card.
        let mut active = lock(&self.0.active);
        for r in &claimed.0 {
            let token = uuid::Uuid::new_v4().simple().to_string();
            let mut beside = false;
            for a in active.values_mut().filter(|a| a.employee_id == r.employee_id) {
                a.beside = true;
                beside = true;
            }
            // An earlier attempt's kept cards are stored with the run by now, and may have been answered since.
            let _ = fs::remove_file(self.run_dir(&r.id).join(CARDS));
            active.insert(
                r.id.clone(),
                Active { token, employee_id: r.employee_id.clone(), beside, needs_you: r.needs_you.clone(), cards: r.cards.clone(), score: r.score.clone(), ..Default::default() },
            );
        }
        Ok(claimed)
    }

    /// The office's disk has less than `MIN_FREE_BYTES` free, so no run starts: one that fills it fails, and so does
    /// what it was doing. Tells you once when it fills, and logs when there is room again; the next tick starts work.
    fn disk_full(&self) -> bool {
        let full = too_full(free_bytes(&self.0.data_dir));
        if self.0.disk_full.swap(full, Ordering::SeqCst) != full {
            if full {
                log!("paused work: less than {MIN_FREE_GB} GB is free on the office's disk");
                self.sink().notify("OmegaStar paused work: your disk is nearly full", &format!("Work starts again by itself once more than {MIN_FREE_GB} GB is free."));
            } else {
                log!("resumed work: more than {MIN_FREE_GB} GB is free on the office's disk again");
            }
        }
        full
    }

    /// Sends your words into a run that is still working: the employee takes them at their next step, as Claude Code
    /// takes a message typed while it works, and `RunEvent::Heard` marks when. `false` when the run no longer takes
    /// messages (its turn is over, or it has not started).
    pub(super) fn steer(&self, run_id: &str, text: &str, sent: Sent) -> bool {
        let Some(ev) = lock(&self.0.active).get_mut(run_id).and_then(|a| a.submit(text, sent)) else { return false };
        self.sink().run_events(run_id, &[ev]);
        true
    }

    /// Your answers on earlier cards that `ended`, a turn that is over, never took get a turn of their own, as they do
    /// when nothing is at work: the card is closed, so nothing else would show they were lost. The row stays filed or
    /// open, as it is.
    pub(super) fn resend_answers(&self, ended: &Run) -> Result<()> {
        let unread = harness::unheard_answers(&fs::read_to_string(self.run_dir(&ended.id).join(TRANSCRIPT)).unwrap_or_default());
        if !unread.is_empty() {
            let filed = self.thread(&ended.id)?.root.archived_at.is_some();
            self.reply_with(&ended.id, &unread.join("\n\n"), filed, vec![], vec![], super::inbox::ReplyBy::Card)?;
        }
        Ok(())
    }

    /// Writes into a run's open stdin without recording it as your message: for notes OmegaStar writes,
    /// such as Chrome dropping. `false` when the run no longer takes messages.
    pub(super) fn tell(&self, run_id: &str, text: &str) -> bool {
        let active = lock(&self.0.active);
        active.get(run_id).is_some_and(|a| a.input.as_ref().is_some_and(|i| i.send(a.harness.unwrap_or_default().message(text, None)).is_ok()))
    }

    /// Chrome dropped in a run: you get the one Chrome chore card (or the run joins the open one), and the run
    /// hears that you were asked, so it carries on without Chrome instead of asking you itself. Not in a turn of
    /// an older build's chat: a card there never reaches you, so the run tells you itself.
    pub(super) fn chrome_down(&self, run: &Run, e: &Employee) {
        if run.kind.lane() == Lane::Chat {
            return;
        }
        let why = format!("{} is waiting. Open Chrome, check the Claude extension is on and signed in, then press Done.", e.name);
        if let Err(err) = self.raise_chrome_chore(&run.id, &why) {
            log!("run {}: asking you to reconnect Chrome failed: {err}", run.id);
        }
        let ceo = ceo_of(&self.db()).unwrap_or_else(|err| {
            log!("run {}: could not read the company for the Chrome note: {err}", run.id);
            "the person you work for".into()
        });
        self.tell(&run.id, &CHROME_NOTE.replace("{ceo}", &ceo));
    }

    /// Appends a synthetic event to a live run's transcript and forwards it to the UI.
    pub(super) fn append_event(&self, run_id: &str, ev: RunEvent) {
        let file = lock(&self.0.active).get(run_id).and_then(|a| a.transcript.clone());
        if let Some(f) = file {
            append_line(&f, &harness::omega_line(&ev));
        }
        self.sink().run_events(run_id, &[ev]);
    }

    pub(super) fn gather(&self, run: &Run, token: &str) -> Result<harness::launch::Snapshot> {
        let (settings, e, config) = {
            let db = self.db();
            let settings = db.settings()?.unwrap_or_default();
            let mut e = db.employee(&run.employee_id)?.ok_or_else(|| AppError::not_found("This employee has left the company."))?;
            let config = db.execution(&run.id)?.unwrap_or_else(|| harness::Execution::capture(&e, &settings, &run.kind));
            config.apply(&mut e);
            (settings, e, config)
        };
        let harness = config.harness;
        // Locating the CLI can start a login shell, so it happens before the store is locked.
        let program = match harness {
            Harness::Claude => claude::locate(config.executable.as_deref())
                .ok_or_else(|| AppError::invalid(format!("{NOT_FOUND}. Install it, or set its path in Settings.")))?,
            Harness::Codex => codex::locate(config.executable.as_deref())
                .ok_or_else(|| AppError::invalid(format!("{CODEX_NOT_FOUND}. Install it, or set its path in Settings.")))?,
        };
        let computer_use = (harness == Harness::Codex && e.browser).then(codex::computer_use).flatten();
        let db = self.db();
        let company = db
            .company()
            ?
            .unwrap_or_else(|| Company { name: "the company".into(), ceo_name: "the person you work for".into(), ..Company::unset() });
        let employees = db.employees()?;
        let people = db.people()?;
        let manager = e.manager_id.as_ref().and_then(|m| {
            employees
                .iter()
                .find(|x| &x.id == m)
                .map(|x| (x.name.clone(), x.title.clone()))
                .or_else(|| people.iter().find(|p| &p.id == m).map(|p| (p.name.clone(), p.title.clone())))
        });
        let manager_is_agent = e.manager_id.as_ref().is_some_and(|m| employees.iter().any(|x| &x.id == m));
        let boss = company.reports_to.as_ref().and_then(|b| people.iter().find(|p| &p.id == b)).map(|p| (p.name.clone(), p.title.clone()));
        let introduce = |x: &Employee| harness::launch::Colleague {
            name: x.name.clone(),
            slug: x.slug.clone(),
            title: x.title.clone(),
            description: x.description.clone(),
        };
        let reports = employees.iter().filter(|x| x.reports_to(&e.id)).map(introduce).collect();
        let colleagues = employees.iter().filter(|x| x.id != e.id && x.manager_id.as_deref() != Some(&e.id)).map(introduce).collect();
        let counterpart = match &run.kind {
            RunKind::Asked { asked_by: id, .. } | RunKind::Answered { from: id, .. } => {
                employees.iter().find(|x| &x.id == id).map(|x| (x.name.clone(), x.title.clone()))
            }
            _ => None,
        };
        let person_name = |id: &str| people.iter().find(|p| p.id == id).map(|p| p.name.clone()).unwrap_or_else(|| "a former member".into());
        let schedules = db.schedules(&e.id)?;
        let replier = match &run.kind {
            RunKind::FollowUp { person_id, .. }
            | RunKind::ReplyCheck { person_id, .. }
            | RunKind::Nudge { person_id, .. }
            | RunKind::Unanswered { person_id, .. } => Some(person_name(person_id)),
            _ => None,
        };
        let watched = match &run.kind {
            RunKind::ReplyCheck { request_id, person_id } | RunKind::Nudge { request_id, person_id } | RunKind::Unanswered { request_id, person_id } => {
                db.request(request_id)?.map(|request| {
                    let channels = people.iter().find(|p| &p.id == person_id).map(|p| p.channels.as_slice()).unwrap_or_default();
                    let channel = request.channel_id.as_ref().and_then(|c| channels.iter().find(|x| &x.id == c)).map(claude::channel_name);
                    let days = settings.watch.give_up_after_days;
                    harness::launch::Watched { channel, days, request }
                })
            }
            _ => None,
        };
        let waiting_plan = match &run.kind {
            RunKind::Reply { to_run_id, .. } => db.run(to_run_id)?.and_then(|r| r.run.waiting_plan().map(String::from)),
            _ => None,
        };
        let session = db.run(&run.id)?.map(|r| r.session).unwrap_or_else(|| run.id.clone());
        let held = harness_has(harness, &catalog::config_dir(), &self.0.data_dir.join(codex::THREADS_DIR), &session);
        let resume = db.session_started_for(&session, Some(harness))? && held;
        // A local Codex id is a candidate only. Keep the fallback even when the
        // app-server is expected to resume. Replies may span several sessions.
        // Resumed chats still need current app-side state, including a pause made after the previous turn.
        let earlier = if run.reply_to().is_none() && ((resume && harness == Harness::Claude) || !db.session_used(&session)?) {
            vec![]
        } else if let Some(root) = run.reply_to() {
            let thread = Self::thread_in(&db, root)?;
            thread.into_turns()
                .take_while(|r| r.id != run.id)
                .filter(|r| r.employee_id == run.employee_id && r.state.is_finished()).collect()
        } else {
            let mut turns = db.turns_of_session(&session, &run.id)?;
            turns.reverse();
            turns
        };
        let mut opening = opening(&db, &e, &employees, run, &session, resume, now())?;
        if let Some(o) = opening.as_mut() {
            o.waiting_on = db
                .requests(&RequestFilter { employee_id: Some(e.id.clone()), state: Some(RequestState::Open), ..Default::default() })?
                .into_iter()
                .map(|r| {
                    let n = person_name(&r.person_id);
                    (r, n)
                })
                .collect();
            handoffs::catch_up(&db, &employees, run, o)?;
        }
        let linked = if run.kind.is_conversation() { chat_work::linked_chats(&db, run)? } else { vec![] };
        let chain = match (&run.kind, run.upstream()) {
            (RunKind::Delegated { .. } | RunKind::Asked { .. } | RunKind::Answered { .. }, Some(up)) => Some(handoffs::source_chain(&db, &company.ceo_name, up)?),
            _ => None,
        };
        drop(db);
        let employee_dir = self.employee_dir(&e.id);
        if let Some(o) = opening.as_mut() {
            o.notes = own_skills::changed_notes(&employee_dir.join("workspace"), o.since.unwrap_or(o.now - chrono::Duration::days(7)));
        }
        let source = chain.map(|c| handoffs::source_text(&c, &self.0.data_dir.join("runs")));
        let owns = fs::read_to_string(employee_dir.join(own_skills::OWN_FILE)).map(|t| t.trim().to_string()).unwrap_or_default();
        let tidy = self.tidy_brief(run, &e)?;
        let catalog = if e.skills.keys.is_empty() { catalog::names(&catalog::config_dir()) } else { self.skill_catalog() };
        let own = own_skills::own_skill_names(&self.skills_dir(&e.id));
        let granted = catalog.iter().filter(|s| e.skills.keys.contains(&s.id)).cloned().collect();
        Ok(harness::launch::Snapshot {
            granted,
            program,
            harness,
            data_dir: self.0.data_dir.clone(),
            computer_use,
            settings: claude::render_settings(&e.skills, &catalog, &own, &allowed_rules(&e, &run.allow_once), &self.0.data_dir),
            employee_dir,
            run_dir: self.run_dir(&run.id),
            mcp_url: format!("http://127.0.0.1:{}/mcp/{token}", self.0.mcp_port),
            // The Claude proxy's settings never reach Codex.
            proxy_env: if harness == Harness::Claude { settings.proxy.env() } else { vec![] },
            company,
            employee: e,
            manager,
            boss,
            reports,
            colleagues,
            people,
            counterpart,
            schedules,
            opening,
            owns,
            source,
            manager_is_agent,
            tidy,
            waiting_plan,
            replier,
            watched,
            resume,
            held,
            earlier,
            linked,
            session,
            zone: settings.zone(),
        })
    }

    async fn execute(self, mut run: Run) {
        let ended = self.drive(&run).await;
        // It never started, so the news its opening note took in reaches the next run instead.
        if ended.is_err() {
            if let Err(e) = self.db().unread_news_of(&run.id) {
                log!("run {}: could not give back the news it never showed: {e}", run.id);
            }
        }
        // Quit killed it: saved as cancelled it would report back and never carry on, so the next start settles it.
        if self.0.closing.load(Ordering::SeqCst) {
            return;
        }
        let Active { cancelled, needs_you, cards, score, proposed, verdict, title, asked, handed, harness, .. } = lock(&self.0.active).remove(&run.id).unwrap_or_default();
        if let Some(stored) = self.db().run(&run.id).ok().flatten() {
            keep_yours(&mut run, &stored.run);
        }
        // You asked it something on a card as it worked: the note it heard says its thread waits in the Inbox for the answer.
        if asked {
            if let Err(e) = super::inbox::wait_for_reply(&self.db(), &mut run) {
                log!("run {}: could not keep its thread in the Inbox for your question: {e}", run.id);
            }
        }
        // Before the limit requeue, so cards raised before the limit stopped the run survive it. The live run
        // started with the run's own cards and flags, so its lists hold them all.
        (run.cards, run.needs_you) = (cards, needs_you);
        if score.is_some() {
            run.score = score;
        }
        if title.is_some() {
            run.title = title;
        }
        // Added to what an attempt the usage limit stopped proposed, so nothing it proposed is lost.
        if let Some(p) = proposed.filter(|p| !p.trim().is_empty()) {
            run.proposed = Some(match run.proposed.take() {
                Some(earlier) => format!("{earlier}\n\n{p}"),
                None => p,
            });
        }
        // Before the limit requeue, so what every attempt cost and used adds up.
        if let Ok(e) = &ended {
            run.cost_usd = [run.cost_usd, e.cost].into_iter().flatten().reduce(|a, b| a + b);
            add_tokens(&mut run.tokens, &e.tokens);
        }
        // Held before the run is saved back to the queue, so no pump claims it straight into the limit,
        // and held too when it is out of retries, so other queued runs do not start into it.
        let mut limit = hit_limit(cancelled, &ended);
        // A limit holds only the employees on the harness that met it.
        let codex = harness.unwrap_or_else(|| self.harness_of(&run.employee_id)) == Harness::Codex;
        let mut reset = ended.as_ref().ok().and_then(|e| e.limited);
        // Behind a proxy Codex names no reset time, and a guessed one starts the run into the same limit again.
        if codex && limit.is_some() && reset.is_none() {
            reset = self.codex_pool_reset().await;
            limit = Some(codex_limit(reset));
        }
        match limit {
            Some(Limit::Usage) => {
                let reset = reset.unwrap_or_else(|| now() + chrono::Duration::minutes(15));
                if codex {
                    self.hold_codex_until(reset, Limit::Usage);
                } else {
                    self.hold_until(reset, Limit::Usage);
                }
            }
            Some(Limit::Transient) => {
                let stated = ended.as_ref().ok().and_then(|e| e.outcome.as_ref()).and_then(|o| claude::eases_in(&o.text));
                if codex {
                    self.hold_codex_for_transient_limit(stated);
                } else {
                    self.hold_for_transient_limit(stated);
                }
            }
            None => {}
        }
        if let Some(limit) = requeue_for_limit(limit, &run) {
            if let Ok(e) = ended {
                self.requeue_after_limit(run, e, limit);
            }
            return;
        }
        if matches!(run.kind, RunKind::Organize { .. }) {
            let left: Vec<String> = own_skills::staged_imports(&own_skills::imports_dir(&self.employee_dir(&run.employee_id))).into_iter().map(|s| s.name).collect();
            if !left.is_empty() {
                let what = if left.len() == 1 { "skill is" } else { "skills are" };
                run.needs_you.push(format!("{} imported {what} still waiting to be organized: {}.", left.len(), left.join(", ")));
            }
        }
        let (state, error) = final_state(cancelled, &ended);
        run.state = state;
        run.error = error;
        // A rate limit that outlasts the retries breaks the run as any failure does, so it reaches you.
        run.limited = limit == Some(Limit::Usage);
        if state == RunState::Succeeded && codex {
            self.codex_ran();
        } else if state == RunState::Succeeded && self.0.transient_limits.swap(0, Ordering::SeqCst) != 0 {
            self.save_rate_limits();
        }
        let ended_at = now();
        run.ended_at = Some(ended_at);
        run.duration_ms = run.started_at.map(|s| (ended_at - s).num_milliseconds().max(0) as u64);
        if let Ok(e) = &ended {
            if let Some(o) = &e.outcome {
                run.turns = Some(o.turns);
                run.summary = Some(o.text.clone()).filter(|t| !t.trim().is_empty());
            }
            run.denials = e.blocks.clone();
            if !e.notes.is_empty() {
                let notes = e.notes.join("\n");
                run.summary = Some(match run.summary.take() {
                    Some(s) => format!("{s}\n\n{notes}"),
                    None => notes,
                });
            }
            run.context_tokens = e.context;
            if let (Some(b), Some(v)) = (run.build.as_mut(), e.claude_version.clone()) {
                b.claude = Some(v);
            }
            // Extended, not replaced: a run the usage limit stopped before reports those attempts' changes too.
            run.skill_changes.extend(own_changes(&e.changes));
        }
        let loose_ends = match &ended {
            Ok(e) => {
                let name = self.db().employee(&run.employee_id).ok().flatten().map(|e| e.name).unwrap_or_default();
                flag_loose_ends(&mut run, e.stopped.clone(), &name).map(|card| (name, card))
            }
            Err(_) => None,
        };
        if matches!(run.kind, RunKind::Tidy { .. }) && run.state == RunState::Succeeded {
            self.review_tidy(&mut run, handed);
            // What it left, so a file that grows well past it starts the next tidy early (`tidy::due`).
            let slug = self.db().employee(&run.employee_id).ok().flatten().map(|e| e.slug).unwrap_or_default();
            let dir = self.employee_dir(&run.employee_id);
            if let RunKind::Tidy { signature, .. } = &mut run.kind {
                tidy::note_sizes(signature, &dir, &slug);
            }
        }
        // Before the run is seen to finish, so whoever waits for it also sees what it sent.
        if let Err(e) = self.capture_deliveries(&run.id, false) {
            log!("finding sends in run {} failed: {e}", run.id);
        }
        match &run.kind {
            RunKind::ReplyCheck { request_id, .. } if !verdict && run.state != RunState::Cancelled => {
                if let Err(e) = self.check_missed(request_id, run.error.clone().unwrap_or_else(|| "The check ended without a result".into())) {
                    log!("recording a missed check failed: {e}");
                }
            }
            RunKind::WaitLook { check_id } if !verdict && run.state != RunState::Cancelled => {
                if let Err(e) = self.look_missed(check_id) {
                    log!("recording a missed look failed: {e}");
                }
            }
            _ => {}
        }
        let saved = {
            let db = self.db();
            bring_edits(&db, &mut run);
            db.tx(|| {
                if let Ok(e) = ended {
                    record_changes(&db, &self.employee_dir(&run.employee_id), &run.employee_id, &run.id, run.started_at.unwrap_or(run.created_at), e.changes)?;
                }
                work_lines::keep(&db, &mut run);
                db.save_run(&run)?;
                Ok((db.employee(&run.employee_id)?, work_lines::at_end(&db, &run, ended_at)))
            })
        };
        match saved {
            Ok((e, lines)) => {
                if matches!(run.state, RunState::Failed | RunState::Lost) {
                    log_failed(&run, e.as_ref().map_or(&run.employee_id, |e| &e.slug), limit);
                }
                self.show_lines(lines);
            }
            Err(e) => log!("saving run {} failed: {e}", run.id),
        }
        if let Some((name, card)) = loose_ends {
            // As for a card an employee raises: not in a conversation you are in, where it shows anyway.
            if !self.in_live_conversation(&run.id, now()).unwrap_or(false) {
                self.sink().notify(&format!("{name} needs you"), &card);
            }
        }
        if run.open_cards().any(asked_again) {
            if let Err(e) = self.replace_older_cards(&run) {
                log!("replacing the cards before run {} failed: {e}", run.id);
            }
        }
        if let RunKind::Scheduled { schedule_id, .. } = &run.kind {
            if threads::broke(&run) {
                if let Some((title, body)) = self.keeps_failing_notice(&run) {
                    self.sink().notify(&title, &body);
                }
            } else if run.state == RunState::Succeeded {
                if let Err(e) = self.archive_streak(schedule_id, &run) {
                    log!("archiving the failures before run {} failed: {e}", run.id);
                }
            }
        }
        self.sink().run_updated(&run);
        if let Err(e) = self.surface_thread(&run) {
            log!("surfacing the thread after run {} failed: {e}", run.id);
        }
        if let Err(e) = self.deliver_answers(&run) {
            log!("delivering answers after run {} failed: {e}", run.id);
        }
        if let Err(e) = self.resend_answers(&run) {
            log!("sending on your answers after run {} failed: {e}", run.id);
        }
        self.0.finished.send_modify(|n| *n += 1);
        self.pump();
        self.sink().org_changed();
    }

    /// Puts a run a limit stopped back in the queue with what it changed so far. `execute` has already held
    /// the office until the limit resets or the rate limit has had time to ease.
    fn requeue_after_limit(&self, mut run: Run, e: Ended, limit: Limit) {
        // Recorded from the attempt that saw them, which `reset_for_requeue` forgets.
        let since = run.started_at.unwrap_or(run.created_at);
        reset_for_requeue(&mut run, &own_changes(&e.changes).collect::<Vec<_>>(), limit);
        // The next attempt's lines follow this one's, which ended in the limit.
        run.attempt_from = fs::metadata(self.transcript_path(&run.id)).map_or(0, |m| m.len());
        let saved = {
            let db = self.db();
            db.tx(|| {
                record_changes(&db, &self.employee_dir(&run.employee_id), &run.employee_id, &run.id, since, e.changes)?;
                work_lines::keep(&db, &mut run);
                db.save_run(&run)?;
                let session = db.run(&run.id)?.map(|r| r.session).unwrap_or_else(|| run.id.clone());
                db.session_started_for(&session, db.execution(&run.id)?.map(|c| c.harness))
            })
        };
        let attempt = if limit == Limit::Transient { run.transient_retries } else { run.limit_retries.saturating_sub(run.transient_retries) };
        match saved {
            Ok(resumes) => log!("requeued {} after {} (attempt {attempt}, resumes {resumes})", run.id, limit.as_str()),
            Err(err) => log!("requeueing run {} after {} failed: {err}", run.id, limit.as_str()),
        }
        self.sink().run_updated(&run);
        self.sink().org_changed();
    }

    /// Holds the office for a rate limit: for the wait its result `stated`, or else 5 minutes for the first since a
    /// run last succeeded, then longer each time (`rate_wait`). A run that meets one while the office is already held
    /// waits with the rest.
    fn hold_for_transient_limit(&self, stated: Option<chrono::Duration>) {
        let at = now();
        if self.usage_limits().held_until.is_some_and(|t| t > at) {
            return;
        }
        let n = self.0.transient_limits.fetch_add(1, Ordering::SeqCst);
        self.hold_until(at + rate_wait(n, stated), Limit::Transient);
    }

    /// The desktop notice for a routine that keeps breaking, said once as it reaches the Inbox: when `run` is the
    /// `threads::STREAK`th failure in a row of the routine of an employee with no agent for a manager. An agent's
    /// report's failing routine shows in that manager's team lines instead, and a failure from the usage limit is
    /// OmegaStar's to wait out.
    fn keeps_failing_notice(&self, run: &Run) -> Option<(String, String)> {
        let RunKind::Scheduled { schedule_id, label, .. } = &run.kind else { return None };
        if run.limited || !threads::broke(run) {
            return None;
        }
        let e = self.db().employee(&run.employee_id).ok().flatten()?;
        let under_an_agent = e.manager_id.as_deref().is_some_and(|m| self.db().employee(m).ok().flatten().is_some());
        if under_an_agent || self.failures_in_a_row(schedule_id, run) != threads::STREAK {
            return None;
        }
        Some((format!("{}: '{label}' keeps failing", e.name), run.error.clone().unwrap_or_else(|| "Open OmegaStar for details.".into())))
    }

    /// How many of a schedule's runs up to `last` broke for a reason you can act on since it last worked.
    fn failures_in_a_row(&self, schedule_id: &str, last: &Run) -> usize {
        let db = self.db();
        let since = db.successes_of_schedule(schedule_id).unwrap_or_default().into_iter().filter(|t| *t < last.created_at).max();
        db.failures_of_schedule(schedule_id)
            .unwrap_or_default()
            .iter()
            .filter(|f| f.created_at <= last.created_at && since.is_none_or(|s| f.created_at > s) && !f.limited)
            .count()
    }

    /// A schedule that works again closes its run of failures: the ones since its last success before
    /// `ok` move to the Archive, unless you replied to one or wrote into it.
    fn archive_streak(&self, schedule_id: &str, ok: &Run) -> Result<()> {
        let cleared = {
            let db = self.db();
            db.tx(|| {
                // The store keeps milliseconds, so compare in them: else the success that ends the streak counts as its own last one.
                let since = db.successes_of_schedule(schedule_id)?.into_iter().filter(|t| t.timestamp_millis() < ok.created_at.timestamp_millis()).max();
                let mut cleared = vec![];
                for mut f in db.failures_of_schedule(schedule_id)? {
                    let in_streak = f.created_at < ok.created_at && since.is_none_or(|s| f.created_at > s);
                    if in_streak && f.archived_at.is_none() && f.replied_at.is_none() && !f.steered && !f.has_open_card() {
                        f.archived_at = Some(now());
                        db.save_run(&f)?;
                        cleared.push(f);
                    }
                }
                Ok(cleared)
            })?
        };
        for f in &cleared {
            self.sink().run_updated(f);
        }
        Ok(())
    }

    /// A newer card closes the open decision and item cards it supersedes, so a routine never stacks them.
    /// A run left with nothing open hears the answers you gave its other cards, as a tap would have sent them.
    fn replace_older_cards(&self, newer: &Run) -> Result<()> {
        let replaced = {
            let db = self.db();
            let ceo = super::ceo_of(&db)?;
            db.tx(|| {
                let mut out = vec![];
                for mut r in replace_older_cards_in(&db, newer, now())? {
                    let said = super::inbox::take_held(&mut r, &ceo);
                    if said.is_some() {
                        db.save_run(&r)?;
                    }
                    out.push((r, said));
                }
                Ok(out)
            })?
        };
        let (sends, rest): (Vec<_>, Vec<_>) = replaced.into_iter().partition(|(_, s)| s.is_some());
        for (r, _) in &rest {
            self.sink().run_updated(r);
        }
        self.send_card_answers(&sends);
        Ok(())
    }

    /// Prepares files, launches the selected harness, streams its output into the transcript and the UI, and diffs
    /// the employee's skills afterwards. `Err` means the process never started.
    async fn drive(&self, run: &Run) -> Result<Ended> {
        let run_dir = self.run_dir(&run.id);
        fs::create_dir_all(&run_dir)?;
        let transcript_path = run_dir.join(TRANSCRIPT);
        let transcript = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&transcript_path)?;
        // A run requeued after the usage limit appends to the same transcript; this attempt's lines start here.
        let attempt_start = transcript.metadata().map(|m| m.len()).unwrap_or(0);
        let transcript = Arc::new(Mutex::new(transcript));
        let token = {
            let mut active = lock(&self.0.active);
            let a = active.get_mut(&run.id).ok_or_else(|| AppError::internal("the run was not claimed"))?;
            a.transcript = Some(transcript.clone());
            a.token.clone()
        };

        let mut snap = self.gather(run, &token)?;
        if let Some(a) = lock(&self.0.active).get_mut(&run.id) {
            a.harness = Some(snap.harness);
        }
        let number = self.db().attempt_number(&run.id)?;
        self.append_event(&run.id, RunEvent::Attempt { number, harness: snap.harness, session: snap.session.clone() });
        let inv = snap.harness.prepare(&snap, run)?;
        // Behind a CLI proxy a run reports only the pool account it used: the proxy reports the pool.
        let proxied = !snap.proxy_env.is_empty();
        let skills_dir = own_skills::skills_dir(&snap.employee_dir);
        own_skills::ensure_skill_link(&snap.employee_dir)?;
        own_skills::install_craft(&skills_dir)?;
        for (path, text) in &inv.files {
            // Left alone when unchanged, so an unchanged handbook keeps its modified time.
            if fs::read_to_string(path).ok().as_deref() == Some(text) {
                continue;
            }
            // Written whole and swapped in: the employee's other runs may be reading the same handbook.
            let tmp = path.with_extension(format!("{}.tmp", run.id));
            fs::write(&tmp, text)
                .and_then(|_| fs::rename(&tmp, path))
                .map_err(|e| AppError::internal(format!("writing {}: {e}", path.display())))?;
        }
        if matches!(run.kind, RunKind::Organize { .. }) {
            own_skills::backup_imports(&own_skills::imports_dir(&snap.employee_dir), &run_dir.join("imports"))?;
        }
        let is_tidy = matches!(run.kind, RunKind::Tidy { .. });
        let notes_dir = snap.employee_dir.join("workspace");
        if is_tidy {
            tidy::clean_generated(&skills_dir);
        }
        let mut before = own_skills::snapshot(&skills_dir);
        if is_tidy {
            // A tidy compacts notes too, so its changes to them are recorded and can be reverted.
            before.extend(own_skills::notes_snapshot(&notes_dir));
        }
        self.note_found(&run.id, &snap.employee.id, attempt_start);

        if lock(&self.0.active).get(&run.id).is_some_and(|a| a.cancelled) {
            return Err(AppError::conflict("cancelled before it started"));
        }
        let mut child = claude::spawn(&inv).map_err(|e| AppError::internal(format!("{NOT_STARTED}: {e}")))?;
        let pid = child.id();
        if let Some(pid) = pid {
            crate::power::stay_awake_while(pid);
        }
        let before_path = run_dir.join(BEFORE_SNAPSHOT);
        if let Err(e) = own_skills::save_snapshot(&before_path, &before) {
            log!("run {}: could not keep its skills snapshot: {e}", run.id);
        }
        let mut stdin = child.stdin.take().expect("piped");
        let codex = snap.harness == Harness::Codex;
        let (input, mut messages) = tokio::sync::mpsc::unbounded_channel::<String>();
        // Hold steering behind the first message while Codex checks the rollout.
        // A failed launch drops the sender without submitting any user input.
        let (first, opening) = tokio::sync::oneshot::channel::<String>();
        tokio::spawn(async move {
            let Ok(first) = opening.await else { return };
            if stdin.write_all(first.as_bytes()).await.is_err() { return; }
            while let Some(line) = messages.recv().await {
                if stdin.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
            }
            if codex { let _ = stdin.write_all(codex::CLOSE.as_bytes()).await; }
            let _ = stdin.shutdown().await; // claude -p exits once its stdin is closed and its turn is done
        });
        let mut first = if codex && snap.resume {
            Some(first)
        } else {
            let _ = first.send(snap.harness.message(&inv.stdin, None));
            None
        };
        // Your messages an earlier attempt never took, as OmegaStar stopped before its next step, go in again now.
        let unheard = if attempt_start > 0 { harness::unheard(&fs::read_to_string(&transcript_path).unwrap_or_default()) } else { vec![] };
        for (id, text) in &unheard {
            let _ = input.send(snap.harness.message(text, Some(id)));
        }
        let cancelled_early = {
            let mut active = lock(&self.0.active);
            active.get_mut(&run.id).map(|a| {
                a.pid = pid;
                a.input = Some(input);
                a.waiting.extend(unheard.into_iter().map(|(id, _)| id));
                a.cancelled
            })
        };
        if let (Some(true), Some(pid)) = (cancelled_early, pid) {
            claude::kill_tree(pid);
        }

        let mut stderr = child.stderr.take().expect("piped");
        let stderr_path = run_dir.join("stderr.log");
        let stderr_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            let _ = stderr.read_to_end(&mut buf).await;
            let _ = fs::write(stderr_path, &buf);
            String::from_utf8_lossy(&buf).into_owned()
        });

        let mut lines = BufReader::new(child.stdout.take().expect("piped")).lines();
        let mut pending: Vec<RunEvent> = vec![];
        let mut delivery = harness::skills::Delivery::default();
        let mut attempt = harness::Attempt::default();
        let mut signals = claude::RunSignals::default();
        let mut claude_version = None;
        let mut helpers: Vec<harness::Helper> = vec![];
        let mut stop_at: Option<tokio::time::Instant> = None;
        let mut stopped_here: Vec<String> = vec![];
        // The id of the message that sends it back to finish a sub-agent's work, till Claude Code takes it.
        let mut carrying_on: Option<String> = None;
        let mut flush = tokio::time::interval(EVENT_BATCH);
        loop {
            tokio::select! {
                line = lines.next_line() => {
                    let Ok(Some(line)) = line else { break };
                    let (sanitized, mut loaded) = if codex { (None, vec![]) } else { delivery.claude_line(&line) };
                    let line = sanitized.unwrap_or(line);
                    let mut parsed = snap.harness.decode(&line, &snap.employee_dir);
                    loaded.extend(delivery.observe(&parsed, &snap.employee.slug));
                    if let Some(resumed) = parsed.ready {
                        if let Some(send) = first.take() {
                            let message = codex::opening_message(&mut snap, run, resumed);
                            let _ = send.send(snap.harness.message(&message, None));
                        }
                        continue;
                    }
                    signals.observe(&parsed);
                    if signals.chrome_down(&parsed.events, now()) {
                        self.chrome_down(run, &snap.employee);
                    }
                    claude_version = parsed.claude_version.clone().or(claude_version);
                    // Its echo of a message it took from stdin is not kept: one of yours is marked heard where it went in.
                    if let Some(id) = &parsed.replayed {
                        if carrying_on.as_ref() == Some(id) {
                            carrying_on = None;
                        }
                        let yours = lock(&self.0.active).get_mut(&run.id).is_some_and(|a| {
                            let before = a.waiting.len();
                            a.waiting.retain(|w| w != id);
                            a.call.taken(id);
                            a.waiting.len() < before
                        });
                        if yours {
                            let ev = RunEvent::Heard { id: id.clone() };
                            append_line(&transcript, &harness::omega_line(&ev));
                            pending.push(ev);
                        }
                    } else if !parsed.partial {
                        append_line(&transcript, &claude::without_images(&line));
                    }
                    for event in &loaded {
                        append_line(&transcript, &harness::omega_line(event));
                    }
                    parsed.events.extend(loaded);
                    let turn_started = parsed.events.iter().any(|e| matches!(e, RunEvent::Init { .. }));
                    if turn_started {
                        if let Err(e) = self.db().mark_inited(&run.id, snap.harness) {
                            log!("run {}: could not record that its session started, so the next turn may not resume it: {e}", run.id);
                        }
                    }
                    if let Some(outcome) = parsed.outcome.as_mut() {
                        outcome.limit = signals.limit(outcome);
                    }
                    let turn_over = parsed.outcome.is_some();
                    let on_call = lock(&self.0.active).get(&run.id).is_some_and(|a| {
                        a.call.wrote(&parsed.events, turn_over);
                        a.call.holds()
                    });
                    // What it said on a call is no report: the turn after the call writes that.
                    if let Some(spoken) = parsed.outcome.as_mut().filter(|o| on_call && o.ok) {
                        spoken.text.clear();
                    }
                    attempt.observe(&mut parsed);
                    match parsed.usage {
                        Some(u) if snap.harness == Harness::Codex => self.observe_codex_usage(u),
                        Some(u) if !proxied => self.observe_usage(u, false),
                        _ => {}
                    }
                    helpers = parsed.helpers.unwrap_or(helpers);
                    if !attempt.between_turns() {
                        stop_at = None;
                    } else if helpers.is_empty() {
                        // A sub-agent that answered before the helpers it started left their results with the
                        // employee, who stopped: it is sent back to finish that work, as you would ask it to. Its
                        // stdin stays open till it takes that message, so the turn can use helpers of its own.
                        let left = attempt.take_unfinished();
                        let mut active = lock(&self.0.active);
                        let a = active.get_mut(&run.id);
                        if !left.is_empty() {
                            let id = uuid::Uuid::new_v4().to_string();
                            let line = snap.harness.message(&claude::carry_on(&left), Some(&id));
                            if a.as_ref().and_then(|a| a.input.as_ref()).is_some_and(|i| i.send(line).is_ok()) {
                                carrying_on = Some(id);
                            }
                        }
                        if carrying_on.is_none() && !on_call {
                            // A message written before this point still runs, as one more turn of this run.
                            if let Some(a) = a {
                                a.input = None;
                            }
                        }
                    } else if stop_at.is_none() && !on_call {
                        stop_at = Some(tokio::time::Instant::now() + HELPER_WAIT);
                    }
                    self.keep_said(&run.id, &parsed.events);
                    pending.extend(parsed.events);
                }
                _ = until(stop_at) => {
                    stop_at = None;
                    if let Some(input) = lock(&self.0.active).get_mut(&run.id).and_then(|a| a.input.take()) {
                        for h in &helpers {
                            let _ = input.send(claude::stop_task_line(&h.task_id));
                        }
                        stopped_here.extend(helpers.iter().filter(|h| !h.nested()).map(|h| h.name.clone()));
                    }
                }
                _ = flush.tick() => {
                    // The call ended by itself: one more turn does what was agreed on it and writes the report.
                    if let Some(a) = lock(&self.0.active).get_mut(&run.id).filter(|_| carrying_on.is_none()) {
                        if let Some(news) = a.call.take_news() {
                            let id = uuid::Uuid::new_v4().to_string();
                            if a.input.as_ref().is_some_and(|i| i.send(snap.harness.message(&news, Some(&id))).is_ok()) {
                                carrying_on = Some(id);
                            }
                        }
                    }
                    harness::coalesce_progress(&mut pending);
                    if !pending.is_empty() {
                        self.sink().run_events(&run.id, &std::mem::take(&mut pending));
                    }
                }
            }
        }
        if let Some(a) = lock(&self.0.active).get_mut(&run.id) {
            a.call.run_ended();
        }
        let exit = child.wait().await.ok().and_then(|s| s.code());
        let stderr = stderr_task.await.unwrap_or_default();
        let waiting = lock(&self.0.active).get(&run.id).is_some_and(|a| !a.waiting.is_empty());
        let outcome = attempt.finish(exit, waiting);
        let harness::Attempt { spent, tokens, limited, context, .. } = attempt;
        // A resumed session's running total starts from its earlier turns, which only matters when a result
        // reports no cost of its own.
        let before_cost = match spent.first() {
            _ if !snap.resume => Some(0.0),
            Some(s) if s.own.is_none() => self.session_total_before(run, &snap.session, &transcript_path, attempt_start),
            _ => None,
        };
        let cost = harness::run_cost(&spent, before_cost);

        let mut after = own_skills::snapshot(&skills_dir);
        if is_tidy {
            after.extend(own_skills::notes_snapshot(&notes_dir));
        }
        // What OmegaStar did that the report should say, after the employee's own words.
        let mut omega_notes: Vec<String> = vec![];
        // Claude in Chrome is Claude Code's: a Codex run drives the browser through computer use instead.
        if snap.harness == Harness::Claude && chrome_did_not_load(snap.employee.browser, signals.chrome_missing(), self.usage_limits().subscription, proxied) {
            log!("run {}: Claude in Chrome did not load, so the run had none of its tools", run.id);
            omega_notes.push("Claude in Chrome did not load in this run, so it worked without your browser.".into());
        }
        let stopped = helpers_stopped(&stderr, stopped_here);
        omega_notes.extend(stopped.as_deref().map(claude::stopped_helpers));
        if let RunKind::Tidy { plan, .. } = &run.kind {
            // What you taught is never lost to a tidy, except the rules a plan you approved quotes. It is already put
            // back, so it is a line in the Archive rather than something for you to do. A rule your newer word replaced
            // (`supersede_rule`) stays out: Undo brings it back if you want it. So does an unmarked rule a run wrote
            // with nobody watching that the tidy was handed to keep or remove.
            let (superseded, unattended) =
                lock(&self.0.active).get(&run.id).map(|a| (a.superseded.clone(), a.unattended.clone())).unwrap_or_default();
            let approved = plan.as_deref().map(|p| tidy::let_go(p, &before, &after)).unwrap_or_default();
            let lost = tidy::dropped(&before, &after, &[superseded.as_slice(), &approved].concat(), &unattended);
            let put_back = if lost.is_empty() { vec![] } else { tidy::restore(&skills_dir, &snap.employee.slug, &lost, |file| self.0.skill_files.hold(file, || ())).unwrap_or_default() };
            let replaced = superseded.iter().filter(|l| !tidy::still_there(&after, l)).count();
            if replaced > 0 {
                omega_notes.push(format!("Replaced {replaced} older {} with {}'s newer word.", if replaced == 1 { "rule" } else { "rules" }, snap.company.ceo_name));
            }
            if !put_back.is_empty() {
                after = own_skills::snapshot(&skills_dir);
                after.extend(own_skills::notes_snapshot(&notes_dir));
                let n = put_back.len();
                omega_notes.push(format!("OmegaStar put back {n} {} you taught that the tidy dropped.", if n == 1 { "rule" } else { "rules" }));
            }
        }
        let mut changes = own_skills::diff(&before, &after);
        let transcript_text = attempt_text(&transcript_path, attempt_start);
        let (guarded, notes) = self.settle_guarded(run, &snap.employee, &skills::FileCalls::of(&transcript_text, &snap.employee_dir));
        omega_notes.extend(notes);
        // A run working alone made every skill edit it saw. Beside another run of the employee, an edit is its own only
        // when its own calls show it (`skills::made_change`), or OmegaStar's tools moved or retired the skill. Any
        // other is recorded with no run: no guess from what its shell commands say.
        let alone = !lock(&self.0.active).get(&run.id).is_some_and(|a| a.beside);
        changes.extend(self.undone_edits(run, &snap.employee_dir, &changes));
        let mut moved: Option<HashSet<String>> = None;
        let mut changes: Vec<Seen> = changes
            .into_iter()
            .map(|c| {
                let wrote = !alone
                    && (moved.get_or_insert_with(|| moved_skills(&transcript_text)).contains(&c.change.skill)
                        || own_skills::recorded_path(&snap.employee_dir, &c.change.skill, &c.change.file).is_ok_and(|path| skills::made_change(&transcript_text, &path, &snap.employee_dir)));
                Seen { own: alone || wrote, wrote, change: c }
            })
            .collect();
        changes.extend(guarded.into_iter().map(|c| Seen { own: true, wrote: true, change: c }));
        // Which of its skills it used, so a skill no run uses shows up (`health`). Looking after them is not using them.
        if !matches!(run.kind, RunKind::Tidy { .. } | RunKind::Organize { .. }) {
            let own = own_skills::own_skill_names(&skills_dir);
            let used = delivery.procedures(&own);
            if let Err(e) = self.db().record_skill_use(&run.employee_id, &used, now()) {
                log!("run {}: could not record the skills it used: {e}", run.id);
            }
        }
        let _ = fs::remove_file(&before_path);
        for c in own_changes(&changes) {
            let ev = RunEvent::SkillChanged { skill: c.skill, file: c.file, change: c.change };
            append_line(&transcript, &harness::omega_line(&ev));
            pending.push(ev);
        }
        if !stderr.trim().is_empty() {
            // Raw provider diagnostics stay in stderr.log, outside the conversation.
            let ev = RunEvent::Stderr { text: String::new() };
            append_line(&transcript, &harness::omega_line(&ev));
            pending.push(ev);
        }
        harness::coalesce_progress(&mut pending);
        if !pending.is_empty() {
            self.sink().run_events(&run.id, &pending);
        }
        let rules = allowed_rules(&snap.employee, &run.allow_once);
        let denied = outcome.as_ref().map(|o| o.denials.clone()).unwrap_or_default();
        let (blocks, mut notes) = signals.sort_denials(denied, |d| covered(&snap.employee, &rules, d), !run.kind.is_conversation());
        notes.extend(omega_notes);
        Ok(Ended { outcome, exit, stderr, stopped, changes, limited, blocks, notes, context, claude_version, cost, tokens })
    }

    /// The session's running cost total before this attempt, as Claude Code last reported it: in an earlier attempt
    /// of the run, or else in the session's latest earlier turn that reported one. `None` when none did.
    fn session_total_before(&self, run: &Run, session: &str, transcript: &Path, attempt_start: u64) -> Option<f64> {
        let earlier = fs::read(transcript).unwrap_or_default();
        let earlier = String::from_utf8_lossy(earlier.get(..attempt_start as usize).unwrap_or_default()).into_owned();
        if let Some(total) = harness::last_total(&earlier) {
            return Some(total);
        }
        let turns = self.db().turns_of_session(session, &run.id).ok()?;
        turns.iter().find_map(|r| harness::last_total(&fs::read_to_string(self.transcript_path(&r.id)).ok()?))
    }

    /// Takes the image data out of finished runs' transcripts, which older builds saved whole: one file at a time,
    /// pausing between them. A file is only swapped for its stripped copy, so stopping halfway loses nothing, and a
    /// file already stripped is left as it is. Returns the bytes saved.
    pub(super) fn compact_transcripts(&self) -> u64 {
        let mut saved = 0;
        for dir in fs::read_dir(self.0.data_dir.join("runs")).into_iter().flatten().flatten() {
            let id = dir.file_name().to_string_lossy().into_owned();
            if !self.db().run(&id).ok().flatten().is_some_and(|r| r.run.state.is_finished()) {
                continue;
            }
            match compact_transcript(&dir.path().join(TRANSCRIPT)) {
                Ok(n) => saved += n,
                Err(e) => log!("run {id}: could not take the images out of its transcript: {e}"),
            }
            self.0.replays.forget(&id);
            std::thread::sleep(Duration::from_millis(20));
        }
        saved
    }
}

/// Rewrites a transcript without its image data (`claude::without_images`) through a copy beside it, swapped in
/// only when something changed and the transcript did not grow meanwhile. Returns the bytes saved.
fn compact_transcript(path: &Path) -> std::io::Result<u64> {
    use std::io::BufRead;
    let Ok(file) = File::open(path) else { return Ok(0) };
    let len = file.metadata()?.len();
    let tmp = path.with_extension("jsonl.compacting");
    let copied = (|| -> std::io::Result<bool> {
        let (mut reader, mut out) = (std::io::BufReader::new(file), std::io::BufWriter::new(File::create(&tmp)?));
        let (mut line, mut changed) = (Vec::new(), false);
        while reader.read_until(b'\n', &mut line)? > 0 {
            let body = line.strip_suffix(b"\n").unwrap_or(&line);
            match std::str::from_utf8(body).ok().map(claude::without_images) {
                Some(std::borrow::Cow::Owned(stripped)) => {
                    changed = true;
                    out.write_all(stripped.as_bytes())?;
                    out.write_all(&line[body.len()..])?;
                }
                _ => out.write_all(&line)?,
            }
            line.clear();
        }
        out.flush()?;
        Ok(changed)
    })();
    // Gone meanwhile, or grown: the copy is left out rather than swapped in.
    let unchanged = fs::metadata(path).is_ok_and(|m| m.len() == len);
    match copied {
        Ok(true) if unchanged => {
            let size = fs::metadata(&tmp)?.len();
            fs::rename(&tmp, path)?;
            Ok(len.saturating_sub(size))
        }
        other => {
            let _ = fs::remove_file(&tmp);
            other.map(|_| 0)
        }
    }
}

/// The transcript from byte `start` on: what one attempt of a run wrote. Empty when it cannot be read.
pub(super) fn attempt_text(path: &Path, start: u64) -> String {
    let bytes = fs::read(path).unwrap_or_default();
    String::from_utf8_lossy(bytes.get(start as usize..).unwrap_or_default()).into_owned()
}

/// A skill change a run saw between its snapshots, which may be another run's.
pub(super) struct Seen {
    pub(super) change: own_skills::FileChange,
    /// The run's own calls show it made the change, so it takes the credit for it even when another run
    /// recorded the change first.
    pub(super) wrote: bool,
    /// It is the run's own: its calls show it, or nothing else of its employee ran beside it.
    pub(super) own: bool,
}

/// The skills a run's own calls moved or retired with OmegaStar's tools, which write no file themselves.
pub(super) fn moved_skills(transcript: &str) -> HashSet<String> {
    let moves = harness::office_calls(transcript, "mcp__omega__move_skill").into_iter().flat_map(|c| [c["from"].clone(), c["to"].clone()]);
    let retires = harness::office_calls(transcript, "mcp__omega__retire_skill").into_iter().map(|c| c["name"].clone());
    moves.chain(retires).filter_map(|n| n.as_str().map(String::from)).collect()
}

/// The changes that are the run's own, as its report lists them.
pub(super) fn own_changes(changes: &[Seen]) -> impl Iterator<Item = SkillChange> + '_ {
    changes.iter().filter(|c| c.own).map(|c| c.change.change.clone())
}

/// Records the skill changes a run saw since `since`, when it started, so each file's history stays one unbroken
/// chain. It walks back from where the run left the file through the revisions recorded since then (`edit_skill`,
/// your save in the app, another run's) until, past the run's own, it reaches where the run found the file; revisions
/// older than that were recorded late by a run that saw them first. Each step on the way that no revision shows (a
/// shell edit, say) is recorded just before the revision it leads into, or now when it is the last, and so is the
/// step from where the run found the file when the walk never reaches it. So nothing is recorded twice, and Undo of
/// the run goes back past its shell edits. Each step is the run's when the change is its own, else has no run; a run
/// whose own calls wrote the file also takes the credit for a newest revision with no run that already ends there.
/// A guarded file's changes are recorded already (`guarded::settle_guarded`). Call inside a transaction.
pub(super) fn record_changes(db: &Store, employee_dir: &Path, employee_id: &str, run_id: &str, since: Ts, changes: Vec<Seen>) -> Result<()> {
    for c in changes.into_iter().filter(|c| !own_skills::guarded(&c.change.change.skill)) {
        let SkillChange { skill, file, .. } = &c.change.change;
        let recorded = db.file_revisions(employee_id, skill, file, since)?;
        let mut own_left = recorded.iter().filter(|r| r.run_id.as_deref() == Some(run_id)).count();
        let mut steps = vec![];
        let on_disk = own_skills::recorded_path(employee_dir, skill, file).ok().and_then(|p| fs::read_to_string(p).ok());
        let start = if edited_after(&recorded, run_id, &c.change.after, &on_disk) { recorded.last().and_then(|r| r.after.clone()) } else { c.change.after.clone() };
        let (mut text, mut at) = (start, now());
        let mut found = own_left == 0 && text == c.change.before;
        for r in recorded.iter().rev() {
            if found {
                break;
            }
            if r.after != text {
                steps.push((r.after.clone(), std::mem::replace(&mut text, r.after.clone()), at));
                if own_left == 0 && text == c.change.before {
                    found = true;
                    break;
                }
            }
            own_left -= usize::from(r.run_id.as_deref() == Some(run_id));
            text = r.before.clone();
            at = r.at - chrono::Duration::milliseconds(1);
            found = own_left == 0 && text == c.change.before;
        }
        if !found {
            steps.push((c.change.before.clone(), text, at));
        }
        if let Some(r) = recorded.last().filter(|r| c.wrote && r.after == c.change.after && r.run_id.is_none()) {
            db.credit_revision(&r.id, run_id)?;
        }
        for (before, after, at) in steps.into_iter().rev() {
            if let Some(change) = own_skills::file_change(skill, file, before, after) {
                db.insert_revision(employee_id, &own_skills::revision(change, c.own.then(|| run_id.to_string()), at))?;
            }
        }
    }
    Ok(())
}

/// Whether the file changed again, through revisions other runs or you recorded, after this run's last look at it
/// (`seen`): the newest revision holds what is on disk now, and going back through others' revisions from it reaches
/// one that started from `seen`. Those changes are newer than the run's, not something it undid. Pure.
fn edited_after(recorded: &[SkillRevision], run_id: &str, seen: &Option<String>, on_disk: &Option<String>) -> bool {
    let Some(newest) = recorded.last() else { return false };
    if newest.after != *on_disk || on_disk == seen {
        return false;
    }
    recorded.iter().rev().take_while(|r| r.run_id.as_deref() != Some(run_id)).any(|r| r.before == *seen)
}

/// Done at `deadline`, or never.
async fn until(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(d) => tokio::time::sleep_until(d).await,
        None => std::future::pending().await,
    }
}

/// What a run's process left behind.
struct Ended {
    /// Every result segment of the run, merged.
    outcome: Option<Outcome>,
    exit: Option<i32>,
    stderr: String,
    /// Its helpers that were stopped because they were still working at its end, by name; `None` when none were.
    stopped: Option<Vec<String>>,
    /// The skill changes it saw, its own and others'.
    changes: Vec<Seen>,
    /// The usage limit stopped it; it resets then.
    limited: Option<Ts>,
    /// The denials that really blocked it.
    blocks: Vec<Denial>,
    /// Lines for its report, such as a safety check that stopped a step.
    notes: Vec<String>,
    /// The context size after its last top-level message.
    context: Option<u64>,
    claude_version: Option<String>,
    /// What this attempt cost, by Claude Code's reckoning.
    cost: Option<f64>,
    /// The tokens this attempt used, model by model.
    tokens: Vec<ModelTokens>,
}

/// What changed in a run while it worked, after the copy its end holds was taken: you wrote into it or replied in
/// its thread (`reply_to_run`), a repeat hand-off joined it and gave it a key or made its report start a run
/// (`handoffs::join`), it joined a piece of work (`track_work`, `my_work`), or you linked its chat to another. Kept when its end saves that copy over
/// `stored`. Pure.
pub(super) fn keep_yours(run: &mut Run, stored: &Run) {
    run.chat_plan.clone_from(&stored.chat_plan);
    run.linked.clone_from(&stored.linked);
    run.steered |= stored.steered;
    run.replied_at = run.replied_at.max(stored.replied_at);
    run.quiet &= stored.quiet;
    if run.key.is_none() {
        run.key.clone_from(&stored.key);
    }
    run.work = stored.work.clone().or(run.work.take());
}

/// The newest runs of a routine read for how your answers to it went: far more than a streak worth saying needs.
const APPROVALS_READ: u32 = 50;

/// How many of `runs` (newest first) in a row you approved as recommended. A run counts when each decision of yours
/// on it went as recommended; one with no decision of yours to count (not answered yet, put off, settled without
/// you) is passed over; the first where you chose otherwise ends the streak. Pure.
fn approved_in_a_row(runs: &[Run], ceo: &str) -> u32 {
    let mut n = 0;
    for r in runs {
        let verdicts: Vec<bool> = r.cards.iter().filter_map(|c| cards::as_recommended(c, ceo)).collect();
        if verdicts.is_empty() {
            continue;
        }
        if verdicts.contains(&false) {
            break;
        }
        n += 1;
    }
    n
}

/// A colleague's answer coming back, and a colleague's question (not a task): short runs that never wait behind
/// their employee's other background work, though they still keep to the cap and to their session. Pure.
fn fast_lane(kind: &RunKind) -> bool {
    matches!(kind, RunKind::Answered { .. } | RunKind::Asked { task: false, .. })
}

/// Runs at the same time, which is also how many lanes each employee has for background work.
pub(super) fn cap(db: &Store) -> Result<usize> {
    Ok(db.settings()?.unwrap_or_default().max_concurrent_runs.max(1) as usize)
}

/// Background work that takes one of its employee's lanes (`cap`). Pure.
pub(super) fn takes_a_lane(kind: &RunKind) -> bool {
    !kind.is_conversation() && !fast_lane(kind)
}

/// The routine a run is a slot of: its schedule, or a due check's own run's check, so it never runs twice at once.
/// None for anything else. Pure.
fn routine_of(kind: &RunKind) -> Option<String> {
    match kind {
        RunKind::Scheduled { schedule_id, .. } => Some(schedule_id.clone()),
        _ => None,
    }
}

/// Off until omega.log shows its "dark wake" lines only during real dark wakes (`pmset -g log`), never
/// while the display merely sleeps in a full wake: a wrong reading would hold every routine overnight.
const GATE_DARK_WAKE: bool = false;

/// The office-wide holds on a queued run, in order: the usage limit holds every run (a conversation would
/// fail the same way); work you are not in waits for the right account; a tidy waits while anything else of its
/// employee's runs (`busy`), so it never tidies a skill a conversation, an answer or another lane is still using
/// or changing; and a dark wake starts no work you are not in. An answer coming back into a conversation is not
/// you: nobody may be watching when it lands. Pure.
fn holds(run: &Run, held: bool, account_ok: bool, busy: bool, awake: bool) -> bool {
    let background = !ceo_present(run);
    held || (background && !account_ok) || (matches!(run.kind, RunKind::Tidy { .. }) && busy) || (background && !awake)
}

/// The limit that stopped the run, unless you did. A limit with a known reset time is the usage limit, however
/// the result names it: older Claude Code builds report the usage limit as a bare 429. Pure.
fn hit_limit(cancelled: bool, ended: &Result<Ended>) -> Option<Limit> {
    match ended {
        Ok(Ended { outcome: Some(o), limited, .. }) if !cancelled && !o.ok => match o.limit? {
            Limit::Transient if limited.is_some() => Some(Limit::Usage),
            limit => Some(limit),
        },
        _ => None,
    }
}

/// A Codex limit that named no reset time, as the office waits it out: until `pool_reset`, when its proxy's accounts
/// have room again, as the usage limit; with none known, as a rate limit, longer each time, since a wait that is
/// only guessed at has to be tried again. Pure.
fn codex_limit(pool_reset: Option<Ts>) -> Limit {
    if pool_reset.is_some() { Limit::Usage } else { Limit::Transient }
}

/// Times a run goes back to the queue for the usage limit, and, counted apart, for a rate limit.
const USAGE_RETRIES: u32 = 3;
const TRANSIENT_RETRIES: u32 = 8;

/// The limit a run goes back to the queue for, while it has retries left for that kind. Pure.
fn requeue_for_limit(limit: Option<Limit>, run: &Run) -> Option<Limit> {
    limit.filter(|l| match l {
        Limit::Usage => run.limit_retries.saturating_sub(run.transient_retries) < USAGE_RETRIES,
        Limit::Transient => run.transient_retries < TRANSIENT_RETRIES,
    })
}

/// The longest the office waits out a rate limit, in minutes, however long its result says it lasts.
const LONGEST_RATE_WAIT: i64 = 60;

/// How long the office waits out its `n`th rate limit in a row, from 0: 5, 10, 20 and 40 minutes, then 60. Pure.
fn backoff(n: u32) -> chrono::Duration {
    chrono::Duration::minutes([5, 10, 20, 40, LONGEST_RATE_WAIT][n.min(4) as usize])
}

/// How long the office waits out its `n`th rate limit in a row, from 0: the wait its result `stated`, up to an hour,
/// or the `backoff` step when it stated none. From the second in a row the last wait was not enough, so a stated wait
/// counts for no less than the step before: a short one stated again and again still grows. Pure.
pub(super) fn rate_wait(n: u32, stated: Option<chrono::Duration>) -> chrono::Duration {
    let least = n.checked_sub(1).map_or(chrono::Duration::zero(), backoff);
    stated.map_or(backoff(n), |s| s.clamp(least, chrono::Duration::minutes(LONGEST_RATE_WAIT)))
}

/// A run back in the queue after a limit: as if it never started, keeping what it changed and what it cost.
fn reset_for_requeue(run: &mut Run, changes: &[SkillChange], limit: Limit) {
    run.state = RunState::Queued;
    run.started_at = None;
    run.ended_at = None;
    run.error = None;
    run.summary = None;
    run.turns = None;
    run.duration_ms = None;
    run.denials.clear();
    run.limit_retries += 1;
    if limit == Limit::Transient {
        run.transient_retries += 1;
    }
    run.restarted = false;
    run.skill_changes.extend(changes.iter().cloned());
}

/// Writes a failed or lost run to omega.log: its id, its employee, its kind and what broke it.
pub(super) fn log_failed(run: &Run, slug: &str, limit: Option<Limit>) {
    let kind = serde_json::to_value(&run.kind).ok().and_then(|k| k["type"].as_str().map(String::from)).unwrap_or_default();
    log!("run {} {} ({slug}, {kind}): {}", run.id, run.state.as_str(), error_class(run, limit));
}

const NOT_FOUND: &str = "Claude Code was not found";
const CODEX_NOT_FOUND: &str = "Codex was not found";
const NOT_STARTED: &str = "could not start Claude Code";
const TURN_LIMIT: &str = "Stopped: the run reached its turn limit";
const NO_RESULT: &str = "Claude Code exited without a result";

/// What broke a failed or lost run, in a few words. Pure.
fn error_class(run: &Run, limit: Option<Limit>) -> &'static str {
    let error = run.error.as_deref().unwrap_or("");
    if run.state == RunState::Lost {
        "lost when OmegaStar stopped"
    } else if run.limited || limit == Some(Limit::Usage) {
        "usage limit"
    } else if limit == Some(Limit::Transient) {
        "rate limit"
    } else if error.contains("No space left on device") {
        "disk full"
    } else if error.starts_with(NOT_STARTED) || error.starts_with(NOT_FOUND) || error.starts_with(CODEX_NOT_FOUND) {
        "could not start"
    } else if error.starts_with(TURN_LIMIT) {
        "turn limit"
    } else if error.starts_with(NO_RESULT) {
        "no result"
    } else {
        "error"
    }
}

/// What broke a failed or lost run, in words for you that follow "but". Pure.
pub(super) fn what_broke(run: &Run) -> &'static str {
    match error_class(run, None) {
        "lost when OmegaStar stopped" => "OmegaStar closed in the middle of it",
        "disk full" => "the disk is full",
        "could not start" => "it could not start",
        "turn limit" => "it took too many steps",
        _ => "something went wrong",
    }
}

/// Puts the words you saved on the employee's older lists while `run` worked on the same items of its own cards, which
/// take those lists' place (`replace_older_cards_in`).
fn bring_edits(db: &Store, run: &mut Run) {
    for c in run.cards.iter_mut().filter(|c| c.waiting() && matches!(c.ask, CardAsk::Items { .. })) {
        let Some(topic) = c.topic() else { continue };
        let older = db.open_topic_runs(&topic).unwrap_or_default();
        for o in older.iter().filter(|r| r.employee_id == run.employee_id).flat_map(|r| &r.cards).filter(|o| o.waiting() && o.topic().as_ref() == Some(&topic)) {
            cards::share_edits(o, c);
        }
    }
}

/// The decision and item cards still waiting on you that `newer` replaces, put off with Later too, marked Replaced and
/// saved, so none comes back: those of the same routine's earlier runs, which also leave the Inbox unless you replied
/// to them, wrote into them, have not seen their news or still owe their conversation an answer, or they still wait in
/// the queue; and the employee's earlier cards about the same thing as one of its own, in its thread or anywhere else.
/// A card about something else stays open, so answers that come back into one conversation leave each other's cards
/// alone. A due check's run replaces nothing of its routine. Call inside a transaction.
fn replace_older_cards_in(db: &Store, newer: &Run, at: Ts) -> Result<Vec<Run>> {
    let decision = |c: &Card| (c.is_open() || c.put_off()) && asked_again(c);
    // What still needs you, or has yet to run, stays where it is.
    let files = |r: &Run| r.replied_at.is_none() && !r.steered && !r.has_news() && r.state.is_finished();
    let mut out: Vec<(Run, bool)> = vec![];
    if let (RunKind::Scheduled { schedule_id, .. }, None) = (&newer.kind, newer.kind.check_id()) {
        for r in db.open_cards_of_schedule(schedule_id, newer.created_at)?.into_iter().filter(|r| r.id != newer.id && r.cards.iter().any(decision)) {
            out.push((r, true));
        }
    }
    let topics: Vec<String> = newer.open_cards().filter(|c| decision(c)).filter_map(Card::topic).collect();
    for topic in &topics {
        for r in db.open_topic_runs(topic)? {
            if r.employee_id == newer.employee_id && r.created_at < newer.created_at && r.id != newer.id && !out.iter().any(|(o, _)| o.id == r.id) {
                out.push((r, false));
            }
        }
    }
    // Its own thread stays whatever it replaced: the newer card is asked there.
    let t = Office::thread_in(db, &newer.id)?;
    let thread: HashSet<String> = t.into_turns().map(|r| r.id).collect();
    let revisions: Vec<_> = newer.open_cards().filter(|c| c.explains_revision()).filter_map(Card::topic).collect();
    for (r, all) in &mut out {
        // A background routine or an already running agent must not overtake a pause made from the Inbox.
        let replaces = |c: &Card| {
            if !decision(c) {
                return false;
            }
            if c.discussing {
                return thread.contains(&r.id) && c.topic().is_some_and(|k| revisions.contains(&k));
            }
            *all || c.topic().is_some_and(|k| topics.contains(&k))
        };
        for c in r.cards.iter_mut().filter(|c| replaces(c)) {
            c.answer = Some(CardAnswer { at, how: AnswerHow::Replaced, text: String::new(), held: false });
            (c.back_at, c.parked) = (None, false);
        }
        db.save_run(r)?;
    }
    // A run whose cards all went to a newer one has nothing left to ask, unless you replied to it or wrote into it, or
    // another turn of its conversation still asks.
    for (r, all) in &mut out {
        if files(r) && (*all || !thread.contains(&r.id)) && threads::open_card(&Office::thread_in(db, &r.id)?).is_none() {
            r.archived_at = Some(at);
            db.save_run(r)?;
        }
    }
    Ok(out.into_iter().map(|(r, _)| r).collect())
}

/// A card a routine would ask again, so a newer one replaces it: anything but a chore, which every run waiting on it
/// shares, and loose ends, which only their own run's follow-up finishes. Pure.
fn asked_again(c: &Card) -> bool {
    !matches!(c.ask, CardAsk::Chore { .. }) && !matches!(c.proposal, Some(Proposal::Resume { .. }))
}

/// The helpers of a run stopped while still working: the ones Claude Code stopped by itself and named on `stderr`,
/// then `here`, the ones OmegaStar stopped, each once. `None` when none were. Pure.
fn helpers_stopped(stderr: &str, here: Vec<String>) -> Option<Vec<String>> {
    let named = claude::stopped_helper_names(stderr);
    if named.is_none() && here.is_empty() {
        return None;
    }
    let mut all = named.unwrap_or_default();
    for n in here {
        if !all.contains(&n) {
            all.push(n);
        }
    }
    Some(all)
}

/// Flags a run that succeeded though helpers of it were stopped while still working (`Ended::stopped`), and puts on
/// it the one card that offers to resume them, unless it has that card already. Returns the card's message when it
/// is new, for the desktop notification. A run that failed reaches you anyway, so it is left as it is. Pure.
pub(super) fn flag_loose_ends(run: &mut Run, stopped: Option<Vec<String>>, name: &str) -> Option<String> {
    if run.state != RunState::Succeeded {
        return None;
    }
    let helpers = stopped?;
    run.loose_ends = Some(helpers.clone());
    let card = cards::loose_ends_card(name, &run.id, helpers);
    if run.cards.iter().any(|c| c.key == card.key) {
        return None;
    }
    let message = card.message.clone();
    run.needs_you.push(message.clone());
    run.cards.push(card);
    Some(message)
}

/// An allow rule already covers the denied call, so the denial is not a block. Every tool is allowed in
/// bypassPermissions, so no rule helps an autonomous employee either.
fn covered(e: &Employee, rules: &[String], d: &Denial) -> bool {
    e.clearance == Clearance::Autonomous
        || rules.iter().any(|r| *r == d.suggested_rule || *r == d.tool || claude::mcp_server_rule(&d.tool).as_deref() == Some(r.as_str()))
}

/// Safe, distinct file names for attachments: the last path component, with characters Windows
/// forbids replaced, and repeats numbered (`image.png`, `image (2).png`).
fn attachment_names<'a>(raw: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for r in raw {
        let base = r.rsplit(['/', '\\']).next().unwrap_or("");
        let clean: String = base
            .chars()
            .map(|c| if c.is_control() || "<>:\"|?*".contains(c) { '_' } else { c })
            .collect();
        let clean = clean.trim().trim_end_matches('.').trim();
        let clean: String = if clean.is_empty() || clean.chars().all(|c| c == '.') { "attachment".into() } else { clean.chars().take(120).collect() };
        let (stem, ext) = match clean.rfind('.') {
            Some(i) if i > 0 => (&clean[..i], &clean[i..]),
            _ => (clean.as_str(), ""),
        };
        let mut name = clean.clone();
        let mut n = 2;
        while out.iter().any(|o| o.eq_ignore_ascii_case(&name)) {
            name = format!("{stem} ({n}){ext}");
            n += 1;
        }
        out.push(name);
    }
    out
}

/// The report says Claude in Chrome did not load: the employee may use Chrome, the run's first init line listed none
/// of its tools, and the account could have loaded them. Claude Code loads Chrome only with a claude.ai sign-in,
/// which a CLI proxy keeps and an API-key account (one with no subscription limits) does not have. Pure.
fn chrome_did_not_load(browser: bool, missing: bool, subscription: bool, proxied: bool) -> bool {
    browser && missing && (subscription || proxied)
}

fn append_line(file: &Mutex<File>, line: &str) {
    let mut f = lock(file);
    let _ = f.write_all(line.as_bytes()).and_then(|_| f.write_all(b"\n"));
}

/// What an employee may do without asking: their own rules, Chrome when the browser switch is on, and
/// whatever you allowed for this one run.
fn allowed_rules(e: &Employee, once: &[String]) -> Vec<String> {
    let mut rules = e.allow_rules.clone();
    if e.browser {
        rules.push(claude::CHROME_RULE.to_string());
    }
    rules.extend(once.iter().cloned());
    let mut seen = HashSet::new();
    rules.retain(|r| seen.insert(r.clone()));
    rules
}

/// A run of this kind starts with an opening note.
pub(super) fn takes_opening(kind: &RunKind) -> bool {
    !matches!(kind, RunKind::ReplyCheck { .. } | RunKind::Nudge { .. } | RunKind::Organize { .. } | RunKind::WaitLook { .. })
}

/// Whether `harness` has a candidate for resuming `session`: Claude Code under its config folder, Codex as a thread
/// recorded in `threads`. Each harness keeps its own, so after an employee switches harness their next turn starts a
/// new conversation instead of resuming one the other harness holds.
fn harness_has(harness: Harness, claude_config: &Path, threads: &Path, session: &str) -> bool {
    match harness {
        Harness::Claude => claude::has_session(claude_config, session),
        Harness::Codex => codex::thread_of(threads, session).is_some(),
    }
}

/// What a run's opening note is made from, read under the store lock: `waiting_on`, `notes`, and what
/// `handoffs::catch_up` adds are left for the caller. `None` unless `takes_opening`. A resumed conversation, and a
/// quiet routine, get only what is new since their last turn.
pub(super) fn opening(db: &Store, e: &Employee, employees: &[Employee], run: &Run, session: &str, resume: bool, now: Ts) -> Result<Option<harness::launch::Opening>> {
    if !takes_opening(&run.kind) {
        return Ok(None);
    }
    let (day, week) = (chrono::Duration::days(1), chrono::Duration::days(7));
    let since = if resume {
        db.last_turn_ended(session, &run.id)?
    } else if let RunKind::Scheduled { schedule_id, quiet: true, .. } = &run.kind {
        db.previous_finished(schedule_id, run.created_at)?.and_then(|r| r.ended_at)
    } else {
        None
    };
    let window_start = since.unwrap_or(now - week);
    let finished_after = |employee_id: &str, start: Ts| -> Result<Vec<RunRecord>> {
        Ok(db
            .finished_since(employee_id, start - day)?
            .into_iter()
            .filter(|r| r.run.ended_at.is_some_and(|t| t > start))
            .filter(|r| !matches!(r.run.kind, RunKind::Tidy { .. } | RunKind::ReplyCheck { .. } | RunKind::Nudge { .. } | RunKind::WaitLook { .. }))
            .collect())
    };
    let mut work: Vec<Run> =
        finished_after(&e.id, window_start)?.into_iter().filter(|r| r.run.id != run.id && r.session != session).map(|r| r.run).collect();
    work.sort_by_key(|r| std::cmp::Reverse(r.ended_at));

    let mut team = vec![];
    let mut team_since = window_start;
    let reports: Vec<&Employee> = employees.iter().filter(|x| x.reports_to(&e.id)).collect();
    if !reports.is_empty() {
        // From the last run that was not a quiet routine, so a frequent routine does not swallow the lines.
        team_since = since
            .or_else(|| work.iter().find(|r| !matches!(r.kind, RunKind::Scheduled { quiet: true, .. })).map(|r| r.started_at.unwrap_or(r.created_at)))
            .unwrap_or(now - week);
        for x in reports {
            for r in finished_after(&x.id, team_since)? {
                // Their conversations with you are between you and them.
                if r.run.kind.is_conversation() {
                    continue;
                }
                // Work this employee handed over comes back to them on its own.
                if let Some(parent) = r.run.parent_run_id() {
                    if db.run(parent)?.is_some_and(|p| p.run.employee_id == e.id) {
                        continue;
                    }
                }
                team.push((x.name.clone(), r.run));
            }
        }
        team.sort_by_key(|t| std::cmp::Reverse(t.1.ended_at));
    }

    let cards = db
        .open_cards(&e.id)?
        .into_iter()
        .flat_map(|r| {
            let at = r.ended_at.unwrap_or(r.created_at);
            r.cards.into_iter().filter(Card::is_open).map(move |c| (at, c)).collect::<Vec<_>>()
        })
        .collect();
    // Work in hand is left out of a note with since, so only the attached piece is read.
    let mut works = if since.is_none() { super::work::in_hand(db, &e.id)? } else { vec![] };
    let attached_id = run.work.clone().or(db.run(&run.id)?.and_then(|r| r.run.work));
    if let Some(w) = attached_id.as_deref().filter(|w| !works.iter().any(|x| x.id == *w)).map(|w| db.work(w)).transpose()?.flatten() {
        works.push(w);
    }
    let (attached, mut in_hand): (Vec<WorkView>, Vec<WorkView>) =
        super::work::views(db, employees, &e.id, &run.id, works)?.into_iter().partition(|v| Some(&v.work.id) == attached_id.as_ref());
    in_hand.sort_by_key(|v| std::cmp::Reverse(v.touched));
    Ok(Some(harness::launch::Opening {
        now,
        since,
        checks: db.checks(&e.id, Some(CheckState::Open))?,
        cards,
        waiting_on: vec![],
        proposals: db.proposals(Some(&e.id), Some(ProposalState::Open))?,
        work,
        team,
        running: db.active_runs_of(&e.id)?.into_iter().filter(|r| r.state == RunState::Running && r.id != run.id).collect(),
        notes: vec![],
        parents: db.parents_since(window_start.min(team_since) - day)?,
        news: vec![],
        news_seen: vec![],
        held: vec![],
        replaced: vec![],
        answers: db.answered_cards(&e.id, now - week, session)?,
        waits: db
            .open_waits()?
            .into_iter()
            .filter(|c| c.employee_id != e.id)
            .filter_map(|c| Some((employees.iter().find(|x| x.id == c.employee_id)?.name.clone(), c)))
            .collect(),
        in_hand,
        attached: attached.into_iter().next(),
    }))
}

/// Decides how a run ended. Pure.
fn final_state(cancelled: bool, ended: &Result<Ended>) -> (RunState, Option<String>) {
    if cancelled {
        return (RunState::Cancelled, None);
    }
    let e = match ended {
        Err(e) => return (RunState::Failed, Some(e.message.clone())),
        Ok(e) => e,
    };
    match &e.outcome {
        Some(o) => state_of(o, stderr_tail(&e.stderr)),
        None => (
            RunState::Failed,
            Some(stderr_tail(&e.stderr).unwrap_or_else(|| match e.exit {
                Some(code) => format!("{NO_RESULT} (exit code {code})."),
                None => format!("{NO_RESULT}."),
            })),
        ),
    }
}

/// How a run that reached a result ended. `stderr_tail` explains a failure the result does not. Pure.
pub(super) fn state_of(o: &Outcome, stderr_tail: Option<String>) -> (RunState, Option<String>) {
    if o.ok {
        return (RunState::Succeeded, None);
    }
    let msg = match o.subtype.as_str() {
        "error_max_turns" => format!("{TURN_LIMIT}."),
        _ if !o.text.trim().is_empty() => o.text.trim().to_string(),
        _ => stderr_tail.unwrap_or_else(|| format!("Claude Code reported {}", o.subtype)),
    };
    (RunState::Failed, Some(msg))
}

/// The end of a run's stderr, at most 1500 characters; `None` when it said nothing.
pub(super) fn stderr_tail(stderr: &str) -> Option<String> {
    let t = stderr.trim();
    (!t.is_empty()).then(|| t.chars().rev().take(1500).collect::<Vec<_>>().into_iter().rev().collect::<String>())
}

#[cfg(test)]
mod tests {
    mod parity;
    use super::*;
    use crate::fixtures::{self, acme, employee_named, open_office, task, temp_dir, temp_path, TempFolder};
    use crate::office::fixtures::{held, held_store};

    #[test]
    fn a_streak_of_approvals_ends_at_the_first_run_you_chose_otherwise() {
        let e = employee_named("theo");
        // A run of the routine whose one card you answered by tapping `choice`, or left waiting with None.
        let run = |choice: Option<&str>| {
            let mut r = Run::new(&e.id, fixtures::scheduled("s1", false), "Draft the newsletter.".into(), now());
            let mut c = Card::new("Send the draft?", None, Some("ask:draft".into()), CardAsk::Choices { choices: vec!["Hold it".into(), "Send it".into()], recommended: 1, details: vec![] });
            c.answer = choice.map(|t| CardAnswer { at: now(), how: AnswerHow::Tapped, text: format!("Chose: {t}."), held: true });
            r.cards = vec![c];
            r
        };
        let newest_first = [run(None), run(Some("Send it")), run(Some("Send it")), run(Some("Hold it")), run(Some("Send it"))];
        assert_eq!(approved_in_a_row(&newest_first, "Pat"), 2, "the waiting card is passed over, the held draft ends it");
        assert_eq!(approved_in_a_row(&newest_first[..3], "Pat"), 2);
        assert_eq!(approved_in_a_row(&[run(Some("Hold it")), run(Some("Send it"))], "Pat"), 0);
        assert_eq!(approved_in_a_row(&[], "Pat"), 0);
    }

    #[tokio::test]
    async fn routine_lines_say_how_your_answers_went_only_for_a_routine_that_asks_every_time() {
        let dir = temp_dir("routine-lines");
        let office = open_office(&dir).await;
        let theo = employee_named("théo");
        {
            let db = office.db();
            db.set_company(&acme()).unwrap();
            db.save_employee(&theo).unwrap();
            for (id, label) in [("s1", "Newsletter draft"), ("s2", "Inbox sweep")] {
                db.save_schedule(&fixtures::schedule(&theo, id, label), now()).unwrap();
            }
            let answered = |schedule: &str, ago: i64, chose: Option<&str>| {
                let at = now() - chrono::Duration::hours(ago);
                let kind = RunKind::Scheduled { schedule_id: schedule.into(), slot: at, label: "x".into(), quiet: false, model: None, effort: None, review: false, office: false };
                let mut r = Run::new(&theo.id, kind, "Go.".into(), at);
                r.state = RunState::Succeeded;
                let mut c = Card::new("Send the draft?", None, Some("ask:draft".into()), CardAsk::Choices { choices: vec!["Hold it".into(), "Send it".into()], recommended: 1, details: vec![] });
                c.answer = chose.map(|t| CardAnswer { at: now(), how: AnswerHow::Tapped, text: format!("Chose: {t}."), held: true });
                r.cards = vec![c];
                r.needs_you = vec!["Send the draft?".into()];
                assert!(db.insert_run(&r, &r.id).unwrap());
            };
            answered("s1", 4, Some("Hold it"));
            answered("s1", 3, Some("Send it"));
            answered("s1", 2, Some("Send it"));
            answered("s1", 1, Some("Send it"));
            // The sweep asked once in two runs, so it is not a routine that asks every time.
            answered("s2", 2, Some("Send it"));
            let mut plain = Run::new(&theo.id, fixtures::scheduled("s2", false), "Go.".into(), now() - chrono::Duration::hours(1));
            plain.state = RunState::Succeeded;
            assert!(db.insert_run(&plain, &plain.id).unwrap());
        }
        let lines = office.routine_lines(Some(&theo.id)).unwrap();
        let seen: Vec<(&str, u32, u32, Option<u32>)> = lines.iter().filter(|l| !l.review).map(|l| (l.label.as_str(), l.runs, l.asked, l.approved_in_a_row)).collect();
        assert_eq!(seen, vec![("Newsletter draft", 4, 4, Some(3)), ("Inbox sweep", 2, 1, None)]);
    }

    fn outcome(ok: bool, subtype: &str, text: &str, limit: Option<Limit>) -> Outcome {
        Outcome { ok, text: text.into(), subtype: subtype.into(), turns: 2, duration_ms: 10, denials: vec![], limit, notice: false, before_notice: None }
    }

    fn ended(o: Option<Outcome>, stderr: &str) -> Result<Ended> {
        Ok(Ended { outcome: o, exit: Some(1), stderr: stderr.into(), stopped: claude::stopped_helper_names(stderr), changes: vec![], limited: None, blocks: vec![], notes: vec![], context: None, claude_version: None, cost: None, tokens: vec![] })
    }

    #[test]
    fn chrome_not_loading_is_noted_only_where_it_could_have_loaded() {
        assert!(chrome_did_not_load(true, true, true, false), "a subscription account");
        assert!(chrome_did_not_load(true, true, false, true), "behind a proxy, which keeps the claude.ai sign-in");
        assert!(!chrome_did_not_load(true, true, false, false), "an API-key account never loads Chrome");
        assert!(!chrome_did_not_load(false, true, true, false), "the switch is off");
        assert!(!chrome_did_not_load(true, false, true, false), "Chrome loaded");
    }

    /// A temp store in its own folder.
    fn opening_store() -> (TempFolder, Store) {
        let dir = temp_dir("opening");
        let db = Store::open(&dir.join("office.db")).unwrap();
        (dir, db)
    }

    /// A finished run of `e`'s that ended `mins` minutes ago, saved in `session`.
    fn finished(db: &Store, e: &Employee, kind: RunKind, mins: i64, session: &str, summary: &str) -> Run {
        let at = now() - chrono::Duration::minutes(mins);
        let mut r = Run::new(&e.id, kind, format!("Prompt {mins}."), at - chrono::Duration::minutes(1));
        r.state = RunState::Succeeded;
        r.started_at = Some(r.created_at);
        r.ended_at = Some(at);
        r.summary = Some(summary.into());
        assert!(db.insert_run(&r, session).unwrap());
        r
    }

    fn note(e: &Employee, o: harness::launch::Opening, run: &Run) -> String {
        let company = acme();
        claude::first_message(&claude::test_snapshot(company, e.clone(), Some(o), false), run)
    }

    #[tokio::test]
    async fn only_a_report_of_an_agent_leaves_the_keeps_failing_notice_to_its_manager() {
        let dir = temp_dir("keeps-failing");
        let ada = employee_named("Ada");
        let bo = Employee { manager_id: Some(ada.id.clone()), ..employee_named("Bo") };
        let sam = fixtures::person();
        let cy = Employee { manager_id: Some(sam.id.clone()), ..employee_named("Cy") };
        let failures = |db: &Store, e: &Employee, id: &str| -> Vec<Run> {
            (0..threads::STREAK as i64)
                .map(|i| {
                    let at = now() - chrono::Duration::minutes(30 - i);
                    let mut r = Run::new(&e.id, RunKind::Scheduled { schedule_id: id.into(), slot: at, label: "Café sweep".into(), quiet: false, model: None, effort: None, review: false, office: false }, "Go.".into(), at);
                    (r.state, r.ended_at, r.error) = (RunState::Failed, Some(r.created_at), Some("Login expired.".into()));
                    assert!(db.insert_run(&r, &r.id.clone()).unwrap());
                    r
                })
                .collect()
        };
        let (top, report, under_a_person) = {
            let db = Store::open(&dir.join("office.db")).unwrap();
            db.save_employee(&ada).unwrap();
            db.save_employee(&bo).unwrap();
            db.save_person(&sam).unwrap();
            db.save_employee(&cy).unwrap();
            db.set_held_until(Some(now() + chrono::Duration::hours(1))).unwrap();
            (failures(&db, &ada, "s-ada"), failures(&db, &bo, "s-bo"), failures(&db, &cy, "s-cy"))
        };
        let office = open_office(&dir).await;
        assert_eq!(office.keeps_failing_notice(&top[2]), Some(("Ada: 'Café sweep' keeps failing".into(), "Login expired.".into())));
        assert_eq!(office.keeps_failing_notice(&top[1]), None, "said once, at the streak");
        assert_eq!(office.keeps_failing_notice(&report[2]), None, "a report's routine shows in its manager's team lines");
        assert_eq!(office.keeps_failing_notice(&under_a_person[2]), Some(("Cy: 'Café sweep' keeps failing".into(), "Login expired.".into())), "a person has no team lines");
    }

    #[tokio::test]
    async fn a_newer_card_sends_the_answers_its_run_held() {
        let dir = temp_dir("replace-held");
        let ada = fixtures::employee();
        let card = |q: &str, key: &str| Card::new(q, None, Some(key.into()), CardAsk::Choices { choices: vec!["Go".into(), "Not now".into()], recommended: 0, details: vec![] });
        let (root, newer) = {
            let db = Store::open(&dir.join("office.db")).unwrap();
            db.save_employee(&ada).unwrap();
            db.set_held_until(Some(now() + chrono::Duration::hours(1))).unwrap();
            let mut root = finished(&db, &ada, task("Plan the launch"), 30, "s1", "Two things.");
            root.cards = vec![card("Launch on Friday?", "ask:launch"), card("Email the list?", "ask:email")];
            root.cards[1].answer = Some(CardAnswer { at: now(), how: AnswerHow::Tapped, text: "Chose: Go.".into(), held: true });
            db.save_run(&root).unwrap();
            let mut newer = finished(&db, &ada, RunKind::Reply { to_run_id: root.id.clone(), label: "Plan the launch".into(), task: true, card: false }, 5, "s1", "One more.");
            newer.cards = vec![card("Launch on Monday instead?", "ask:launch")];
            db.save_run(&newer).unwrap();
            (root, newer)
        };
        let office = open_office(&dir).await;
        office.replace_older_cards(&newer).unwrap();
        let t = office.thread(&root.id).unwrap();
        assert_eq!(t.root.cards[0].answer.as_ref().map(|a| a.how), Some(AnswerHow::Replaced));
        assert!(t.root.cards[1].answer.as_ref().is_some_and(|a| !a.held));
        let sent: Vec<&str> = t.replies.iter().map(|r| r.prompt.as_str()).filter(|p| p.ends_with("Your card: \"Email the list?\"\nChose: Go.")).collect();
        assert_eq!(sent.len(), 1, "{:?}", t.replies.iter().map(|r| &r.prompt).collect::<Vec<_>>());
    }

    #[tokio::test]
    async fn a_sandbox_never_starts_its_queue_or_backs_up() {
        let dir = temp_dir("sandbox-queue");
        fs::write(dir.join(crate::sandbox::MARKER), "").unwrap();
        let pat = employee_named("Pat");
        {
            let db = Store::open(&dir.join("office.db")).unwrap();
            db.set_company(&acme()).unwrap();
            db.save_employee(&pat).unwrap();
            // Were the guard to fail, the run would fail to find Claude Code rather than start it.
            db.set_settings(&AppSettings { claude_path: Some("/nonexistent/claude".into()), ..AppSettings::default() }).unwrap();
        }
        let office = open_office(&dir).await;
        assert!(office.0.sandbox);
        let run = Run::new(&pat.id, task("Email the list"), "Email the list".into(), now());
        assert!(office.db().insert_run(&run, &run.id).unwrap());
        office.pump();
        let kept = office.db().run(&run.id).unwrap().unwrap().run;
        assert_eq!((kept.state, kept.started_at), (RunState::Queued, None), "nothing in a sandbox's queue starts");
        assert!(office.backup_now().await.is_err(), "a sandbox never backs up");
        office.backup_tick(now()).await.unwrap();
        assert_eq!(office.db().backup_status().unwrap().unwrap_or_default().last_attempt_at, None);
        let daily = AppSettings { backup: BackupSettings { frequency: BackupFrequency::Daily, ..BackupSettings::default() }, ..office.settings().unwrap() };
        office.db().set_settings(&daily).unwrap();
        office.db().set_backup_status(&BackupStatus { last_attempt_at: Some(now()), last_error: Some("The drive is full".into()), ..BackupStatus::default() }).unwrap();
        assert_eq!(office.alerts().unwrap(), [], "nor says backups aren't working");
    }

    /// An office for Pat at Acme whose queue stays held, so nothing a test queues starts Claude Code. `runs` are
    /// saved once it is open, so one saved as working is not taken for one a restart cut off.
    async fn held_office(dir: &Path, employees: &[&Employee], runs: &[&Run]) -> Office {
        held_store(dir, employees).set_company(&acme()).unwrap();
        let office = open_office(dir).await;
        for r in runs {
            assert!(office.db().insert_run(r, &r.id).unwrap());
        }
        office
    }

    /// Registers `run` as working, with its transcript, and returns what it hears. `open`: it still takes messages.
    fn working(office: &Office, run: &Run, open: bool) -> tokio::sync::mpsc::UnboundedReceiver<String> {
        let (input, heard) = tokio::sync::mpsc::unbounded_channel();
        fs::create_dir_all(office.run_dir(&run.id)).unwrap();
        let transcript = Arc::new(Mutex::new(File::create(office.run_dir(&run.id).join("transcript.jsonl")).unwrap()));
        let a = Active {
            token: "t".into(),
            employee_id: run.employee_id.clone(),
            transcript: Some(transcript),
            input: open.then_some(input),
            ..Default::default()
        };
        lock(&office.0.active).insert(run.id.clone(), a);
        heard
    }

    #[tokio::test]
    async fn your_reply_reaches_a_run_as_it_works() {
        let dir = temp_path("steer");
        let ada = fixtures::employee();
        let mut run = Run::new(&ada.id, RunKind::Manual, "Count the stock.".into(), now());
        run.state = RunState::Running;
        let office = held_office(&dir, &[&ada], &[&run]).await;

        // It hears you at its next step, and its events show your words. The message goes in tagged, waiting to be
        // taken, so a restart before then sends it again.
        let mut heard = working(&office, &run, true);
        assert_eq!(office.reply_to_run(&run.id, "  Count the back room too. ", false, vec![]).unwrap().id, run.id);
        let transcript = fs::read_to_string(office.run_dir(&run.id).join("transcript.jsonl")).unwrap();
        let [(id, text)] = &harness::unheard(&transcript)[..] else { panic!("one message waits: {transcript}") };
        assert_eq!(text, "Count the back room too.");
        assert_eq!(heard.try_recv().unwrap(), claude::steer_line("Count the back room too.", id));
        assert_eq!(lock(&office.0.active)[&run.id].waiting, vec![id.clone()]);
        assert_eq!(harness::steered(&transcript), vec!["Count the back room too.".to_string()]);
        assert!(office.run(&run.id).unwrap().steered, "its report waits for you");

        // Once its turn is over, your words start a reply in its thread, which resumes its session.
        lock(&office.0.active).get_mut(&run.id).unwrap().input = None;
        assert_ne!(office.reply_to_run(&run.id, "And the shelves.", false, vec![]).unwrap().id, run.id);
        assert_eq!(office.thread(&run.id).unwrap().replies.len(), 1);
    }

    #[tokio::test]
    async fn what_you_write_into_a_later_turn_is_known_to_be_with_it_and_a_question_on_a_card_is_not() {
        let dir = temp_path("steer-later");
        let ada = fixtures::employee();
        let mut root = Run::new(&ada.id, RunKind::Manual, "Count the stock.".into(), now());
        (root.state, root.ended_at) = (RunState::Succeeded, Some(now()));
        root.cards.push(Card::new("Order more?", None, Some("ask:order".into()), CardAsk::Question));
        let mut later = Run::new(&ada.id, RunKind::Reply { to_run_id: root.id.clone(), label: "Stock".into(), task: false, card: true }, "Done.".into(), now());
        (later.state, later.omega_wrote) = (RunState::Running, true);
        let office = held_office(&dir, &[&ada], &[&root]).await;
        assert!(office.db().insert_run(&later, &root.id).unwrap());
        let _heard = working(&office, &later, true);

        office.answer_card(&root.id, 0, CardReply::Ask { text: "How many?".into() }).unwrap();
        assert!(!office.run(&later.id).unwrap().has_your_words_since(root.ended_at), "a question about the card leaves it waiting on you");
        assert!(office.reply_to_run(&root.id, "Yes, order ten.", false, vec![]).unwrap().steered);
        let later = office.run(&later.id).unwrap();
        assert!(later.has_your_words_since(root.ended_at) && !office.run(&root.id).unwrap().steered);
        assert!(Run { about_card: true, ..later }.has_your_words_since(root.ended_at), "an answer typed in as they work on your question");
    }

    #[tokio::test]
    async fn your_reply_passes_a_turn_omegastar_queued_but_never_your_own_earlier_words() {
        let dir = temp_path("steer-past");
        let ada = fixtures::employee();
        let office = held_office(&dir, &[&ada], &[]).await;
        // A conversation at work on its first message, or with `replied` on a reply to it, and `behind` queued after that.
        let conversation = |replied: bool, behind: Vec<Run>| {
            let at = |mins: i64| now() - chrono::Duration::minutes(mins);
            let mut root = Run::new(&ada.id, RunKind::Task { label: "Count the stock".into(), from: None, context: String::new() }, "Count the stock.".into(), at(30));
            let reply = |text: &str, mins: i64| Run::new(&ada.id, RunKind::Reply { to_run_id: root.id.clone(), label: "Count the stock".into(), task: true, card: false }, text.into(), at(mins));
            let mut second = reply("The back room too.", 20);
            let turns: Vec<Run> = behind.into_iter().enumerate().map(|(i, r)| {
                let kind = match r.kind {
                    RunKind::Answered { asked_run_id, from, task, chat, .. } => RunKind::Answered { asked_run_id, from, task, chat, thread: Some(root.id.clone()) },
                    RunKind::Reply { card, .. } => RunKind::Reply { to_run_id: root.id.clone(), label: "Count the stock".into(), task: true, card },
                    other => other,
                };
                Run { kind, created_at: at(10 - i as i64), ..r }
            }).collect();
            let working_on = if replied { &mut second } else { &mut root };
            working_on.state = RunState::Running;
            if replied {
                root.state = RunState::Succeeded;
                root.ended_at = Some(at(21));
            }
            let mut all = vec![root.clone()];
            all.extend(replied.then(|| second.clone()));
            all.extend(turns);
            for r in &all {
                assert!(office.db().insert_run(r, &root.id).unwrap());
            }
            (root.id.clone(), if replied { second } else { root })
        };
        let queued = |card: bool| Run::new(&ada.id, RunKind::Reply { to_run_id: String::new(), label: String::new(), task: true, card }, "Next.".into(), now());
        let check = || Run { omega_wrote: true, check: Some("c1".into()), ..queued(false) };
        let answer = || Run { omega_wrote: true, ..Run::new(&ada.id, RunKind::Answered { asked_run_id: "r9".into(), from: "e2".into(), task: true, chat: false, thread: None }, "Bo answered.".into(), now()) };

        for (replied, behind) in [(false, vec![check()]), (false, vec![answer()]), (true, vec![check(), answer()])] {
            let (root, at_work) = conversation(replied, behind.clone());
            let mut heard = working(&office, &at_work, true);
            assert_eq!(office.reply_to_run(&root, "Skip the shop floor.", false, vec![]).unwrap().id, at_work.id, "it goes in now, with {} queued behind", behind.len());
            assert!(heard.try_recv().unwrap().contains("Skip the shop floor."));
            assert_eq!(office.thread(&root).unwrap().replies.len(), behind.len() + usize::from(replied), "and starts no turn");
            assert_eq!(office.run(&root).unwrap().steered, !replied, "only a first message you wrote into waits like a reply");
        }

        // What you said or tapped first is heard first, wherever a turn of OmegaStar's sits beside it.
        let card = || Run { omega_wrote: true, ..queued(true) };
        let pressed = || Run { omega_wrote: true, ..queued(false) };
        for behind in [vec![queued(false)], vec![card()], vec![pressed()], vec![card(), check()], vec![check(), queued(false)]] {
            let (root, at_work) = conversation(false, behind.clone());
            let mut heard = working(&office, &at_work, true);
            let sent = office.reply_to_run(&root, "Skip the shop floor.", false, vec![]).unwrap();
            assert_eq!((sent.state, heard.try_recv().is_err()), (RunState::Queued, true), "it waits its turn");
            assert_eq!(office.thread(&root).unwrap().replies.last().unwrap().id, sent.id);
        }
    }

    #[tokio::test]
    async fn your_answer_on_a_card_reaches_a_later_turn_as_it_works() {
        let dir = temp_path("steer-answer");
        let ada = fixtures::employee();
        let office = held_office(&dir, &[&ada], &[]).await;
        // A report that asked two things on cards, and a later turn of its conversation, `state` now.
        let conversation = |state: RunState| {
            let at = |mins: i64| now() - chrono::Duration::minutes(mins);
            let ask = |message: &str| Card::new(message, None, None, CardAsk::Choices { choices: vec!["Not now".into(), "Go".into()], recommended: 0, details: vec![] });
            let mut report = Run::new(&ada.id, RunKind::Manual, "Plan the week.".into(), at(30));
            report.cards = vec![ask("Boost the post?"), ask("Order the paper?")];
            (report.state, report.ended_at) = (RunState::Succeeded, Some(at(20)));
            let mut later = Run::new(&ada.id, RunKind::Reply { to_run_id: report.id.clone(), label: "Manual run".into(), task: false, card: false }, "Count the stock.".into(), at(10));
            later.state = state;
            later.ended_at = state.is_finished().then(|| at(5));
            for r in [&report, &later] {
                assert!(office.db().insert_run(r, &report.id).unwrap());
            }
            (report.id, later)
        };
        let go = |report: &str| {
            assert_eq!(office.answer_card(report, 0, CardReply::Choice { index: 1 }).unwrap(), [], "held until the last card is answered");
            office.answer_card(report, 1, CardReply::Choice { index: 0 }).unwrap()
        };
        let said = "Your card: \"Boost the post?\"\nChose: Go.\n\nYour card: \"Order the paper?\"\nChose: Not now.";

        // It goes into the turn at work, and so does what you type next, in the order you gave them.
        let (report, at_work) = conversation(RunState::Running);
        let mut heard = working(&office, &at_work, true);
        assert_eq!(go(&report).iter().map(|r| &r.id).collect::<Vec<_>>(), [&at_work.id], "your answers go in now");
        assert_eq!(office.reply_to_run(&report, "Skip the shop floor.", false, vec![]).unwrap().id, at_work.id, "nothing is left to wait behind");
        let transcript = fs::read_to_string(office.run_dir(&at_work.id).join("transcript.jsonl")).unwrap();
        assert_eq!(harness::steered(&transcript), [said, "Skip the shop floor."]);
        assert!(heard.try_recv().unwrap().contains("Chose: Go.") && heard.try_recv().unwrap().contains("Skip the shop floor."));
        let thread = office.thread(&report).unwrap();
        assert_eq!((thread.replies.len(), thread.root.steered), (1, false), "it starts no turn, and a tap is no message of yours");
        assert!(thread.root.replied_at.is_some());

        // With nothing at work, or a turn that takes no more messages, it is a turn of its own.
        for state in [RunState::Succeeded, RunState::Running] {
            let (report, later) = conversation(state);
            if state == RunState::Running {
                working(&office, &later, false);
            }
            let started = go(&report);
            assert!(matches!(&started[..], [r] if r.id != later.id && r.state == RunState::Queued && r.prompt.ends_with(said) && matches!(r.kind, RunKind::Reply { card: true, .. })), "{started:?}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn your_answer_on_a_card_gets_its_own_turn_when_the_turn_at_work_ends_without_taking_it() {
        let dir = temp_path("unheard-answer");
        let ada = fixtures::employee();
        let office = claiming_office(&dir, &[&ada]).await;
        fake_claude(&office, &dir, &holding(&dir, &[(&ada, String::new())]));
        let mut report = queue(&office, &ada, RunKind::Manual, None, RunState::Succeeded);
        report.cards = vec![Card::new("Boost the post?", None, None, CardAsk::Choices { choices: vec!["Go".into()], recommended: 0, details: vec![] })];
        report.ended_at = Some(now());
        office.db().save_run(&report).unwrap();
        let kind = RunKind::Reply { to_run_id: report.id.clone(), label: "Manual run".into(), task: false, card: false };
        let later = queue(&office, &ada, kind, Some(&report.id), RunState::Queued);
        let (started, _) = office.claim_runnable().unwrap();
        let going = start_holding(&office, &dir, started[0].clone()).await;

        // Your answer goes into the turn at work, and so does what you type. Then you stop it before it reads either.
        assert_eq!(office.answer_card(&report.id, 0, CardReply::Choice { index: 0 }).unwrap()[0].id, later.id);
        office.reply_to_run(&report.id, "Skip the shop floor.", false, vec![]).unwrap();
        let filed = office.run(&report.id).unwrap().archived_at.is_some();
        // No turn starts while the test looks.
        office.db().set_held_until(Some(now() + chrono::Duration::hours(1))).unwrap();
        lock(&office.0.usage).held_until = Some(now() + chrono::Duration::hours(1));
        office.cancel_run(&later.id).unwrap();
        going.await.unwrap();
        assert_eq!(office.run(&later.id).unwrap().state, RunState::Cancelled);
        let thread = office.thread(&report.id).unwrap();
        let [_, own] = &thread.replies[..] else { panic!("one turn of its own: {:?}", thread.replies) };
        assert!(own.state == RunState::Queued && own.omega_wrote && matches!(own.kind, RunKind::Reply { card: true, .. }), "{own:?}");
        assert!(own.prompt.ends_with("Your card: \"Boost the post?\"\nChose: Go."), "{}", own.prompt);
        assert_eq!(thread.root.archived_at.is_some(), filed, "it stays where your answer left it");
    }

    #[tokio::test]
    async fn your_answer_on_a_card_gets_its_own_turn_when_the_turn_at_work_is_lost_at_start_up() {
        let dir = temp_dir("lost-answer");
        let ada = fixtures::employee();
        let mut report = Run::new(&ada.id, RunKind::Manual, "Plan the week.".into(), now());
        (report.state, report.ended_at) = (RunState::Succeeded, Some(now()));
        let mut later = Run::new(&ada.id, RunKind::Reply { to_run_id: report.id.clone(), label: "Manual run".into(), task: false, card: false }, "Count the stock.".into(), now());
        (later.state, later.started_at, later.crashes) = (RunState::Running, Some(now()), CRASH_RETRIES);
        fs::write(dir.join(RUNNING_MARKER), "").unwrap();
        let folder = dir.join("runs").join(&later.id);
        fs::create_dir_all(&folder).unwrap();
        let typed = |id: &str, text: &str| RunEvent::User { text: text.into(), id: Some(id.into()) };
        let answer = |id: &str, text: &str| json!({ "type": "omega", "event": typed(id, text), harness::CARD_ANSWER: true }).to_string();
        let lines = [answer("a1", "Chose: Go."), harness::omega_line(&RunEvent::Heard { id: "a1".into() }), answer("a2", "Chose: Wait."), harness::omega_line(&typed("m1", "Skip the shop floor."))];
        fs::write(folder.join(TRANSCRIPT), lines.join("\n")).unwrap();
        {
            let db = Store::open(&dir.join("office.db")).unwrap();
            for r in [&report, &later] {
                assert!(db.insert_run(r, &report.id).unwrap());
            }
        }
        let office = held_office(&dir, &[&ada], &[]).await;
        assert_eq!(office.run(&later.id).unwrap().state, RunState::Lost);
        let replies = office.thread(&report.id).unwrap().replies;
        assert!(matches!(&replies[..], [_, own] if own.state == RunState::Queued && own.prompt.ends_with("Chose: Wait.") && !own.prompt.contains("Go.")), "only the one it never took: {replies:?}");
    }

    #[tokio::test]
    async fn your_answer_on_a_card_outlives_a_turn_put_back_in_the_queue_that_never_starts_again() {
        // The turn that held your unread answer was cut off by a restart. Its next attempt cannot start, or you cancel it first.
        for cancelled in [false, true] {
            let dir = temp_path("requeued-answer");
            let ada = fixtures::employee();
            let mut report = Run::new(&ada.id, RunKind::Manual, "Plan the week.".into(), now());
            (report.state, report.ended_at) = (RunState::Succeeded, Some(now()));
            let mut later = Run::new(&ada.id, RunKind::Reply { to_run_id: report.id.clone(), label: "Manual run".into(), task: false, card: false }, "Count the stock.".into(), now());
            (later.state, later.started_at) = (RunState::Running, Some(now()));
            let folder = dir.join("runs").join(&later.id);
            fs::create_dir_all(&folder).unwrap();
            let answer = json!({ "type": "omega", "event": RunEvent::User { text: "Chose: Go.".into(), id: Some("a1".into()) }, harness::CARD_ANSWER: true });
            fs::write(folder.join(TRANSCRIPT), format!("{answer}\n")).unwrap();
            {
                let db = Store::open(&dir.join("office.db")).unwrap();
                for r in [&report, &later] {
                    assert!(db.insert_run(r, &report.id).unwrap());
                }
            }
            let office = claiming_office(&dir, &[&ada]).await;
            assert_eq!(office.run(&later.id).unwrap().state, RunState::Queued, "it carries on after the restart");
            let settings = AppSettings { claude_path: Some("/nonexistent/claude".into()), ..office.settings().unwrap() };
            office.db().set_settings(&settings).unwrap();
            let started = if cancelled { vec![] } else { office.claim_runnable().unwrap().0 };
            // No other turn starts while the test looks.
            office.db().set_held_until(Some(now() + chrono::Duration::hours(1))).unwrap();
            lock(&office.0.usage).held_until = Some(now() + chrono::Duration::hours(1));
            match &started[..] {
                [r] => office.clone().execute(r.clone()).await,
                _ => office.cancel_run(&later.id).unwrap(),
            }
            assert_eq!(office.run(&later.id).unwrap().state, if cancelled { RunState::Cancelled } else { RunState::Failed });
            let replies = office.thread(&report.id).unwrap().replies;
            assert!(matches!(&replies[..], [_, own] if own.state == RunState::Queued && own.prompt.ends_with("Chose: Go.")), "cancelled {cancelled}: {replies:?}");
        }
    }

    #[tokio::test]
    async fn a_routine_run_you_wrote_into_waits_for_you_when_a_later_one_moves_on() {
        let dir = temp_path("steered-routine");
        let ada = fixtures::employee();
        let routine = |mins: i64, state: RunState, steered: bool| {
            // To the millisecond, as the store keeps when a run was made.
            let at = Ts::from_timestamp_millis((now() - chrono::Duration::minutes(mins)).timestamp_millis()).unwrap();
            let kind = RunKind::Scheduled { schedule_id: "s1".into(), slot: at, label: "Sweep".into(), quiet: true, model: None, effort: None, review: false, office: false };
            let mut r = Run::new(&ada.id, kind, "Sweep the inbox.".into(), at);
            r.state = state;
            r.ended_at = Some(at);
            r.steered = steered;
            r
        };
        let carded = |mut r: Run| {
            r.cards = vec![Card::new("Post the draft?", None, Some("ask:draft".into()), CardAsk::Choices { choices: vec!["Post".into()], recommended: 0, details: vec![] })];
            r
        };
        let (asked, watched_asked) = (carded(routine(50, RunState::Succeeded, false)), carded(routine(45, RunState::Succeeded, true)));
        let (failed, watched_failed) = (routine(20, RunState::Failed, false), routine(15, RunState::Failed, true));
        let newer = carded(routine(5, RunState::Succeeded, false));
        let office = held_office(&dir, &[&ada], &[&asked, &watched_asked, &failed, &watched_failed, &newer]).await;
        office.replace_older_cards(&newer).unwrap();
        office.archive_streak("s1", &newer).unwrap();
        let archived = |r: &Run| office.run(&r.id).unwrap().archived_at.is_some();
        assert!(archived(&asked) && archived(&failed), "the newer card and the run that worked again file these");
        assert!(!archived(&watched_asked) && !archived(&watched_failed), "what you wrote into stays until you mark it done");
    }

    #[tokio::test]
    async fn a_turn_held_by_the_cap_keeps_its_place_in_its_session() {
        let dir = temp_dir("cap-order");
        let ada = fixtures::employee();
        let office = claiming_office(&dir, &[&ada]).await;
        {
            let db = office.db();
            for i in 0..3 {
                let mut busy = Run::new(&ada.id, RunKind::Manual, format!("Sweep {i}."), now());
                busy.state = RunState::Running;
                assert!(db.insert_run(&busy, &busy.id).unwrap());
            }
            let root = finished(&db, &ada, task("Book the venue"), 10, "s1", "Which room?");
            let reply = |text: &str, card: bool| {
                let mut r = Run::new(&ada.id, RunKind::Reply { to_run_id: root.id.clone(), label: "Book the venue".into(), task: true, card }, text.into(), now());
                r.omega_wrote = card;
                assert!(db.insert_run(&r, "s1").unwrap());
                r
            };
            reply("Chose: The big room.", true);
            reply("Thanks, book it.", false);
        }
        let (started, _) = office.claim_runnable().unwrap();
        assert!(started.is_empty(), "the typed reply waits for the tap before it: {started:?}");
    }

    /// An office whose employees are saved and whose queue is held at open, so a test claims runs itself.
    async fn claiming_office(dir: &Path, employees: &[&Employee]) -> Office {
        drop(held_store(dir, employees));
        let office = open_office(dir).await;
        for employee in employees {
            own_skills::scaffold_role_skill(&office.skills_dir(&employee.id), employee, &[]).unwrap();
        }
        lock(&office.0.usage).held_until = None;
        // Background work waits for the first account check.
        *lock(&office.0.account) = Some((now(), None));
        office
    }

    /// Queues a run of `e`'s in `session` (its own when `None`), `state` for one already going.
    fn queue(office: &Office, e: &Employee, kind: RunKind, session: Option<&str>, state: RunState) -> Run {
        let mut r = Run::new(&e.id, kind, "Go.".into(), now());
        r.state = state;
        assert!(office.db().insert_run(&r, session.unwrap_or(&r.id)).unwrap());
        r
    }

    fn scheduled(slot: i64) -> RunKind {
        RunKind::Scheduled { schedule_id: "s1".into(), slot: now() + chrono::Duration::minutes(slot), label: "Sweep".into(), quiet: true, model: None, effort: None, review: false, office: false }
    }

    /// Sets how many runs go at the same time.
    fn set_cap(office: &Office, cap: u32) {
        let mut s = office.settings().unwrap();
        s.max_concurrent_runs = cap;
        office.db().set_settings(&s).unwrap();
    }

    #[tokio::test]
    async fn queued_retries_show_the_pinned_providers_transient_hold() {
        let dir = temp_path("queue-hold");
        let mut e = fixtures::employee();
        e.harness = Some(Harness::Codex);
        let office = claiming_office(&dir, &[&e]).await;
        let r = queue(&office, &e, RunKind::Manual, None, RunState::Queued);
        let pinned = harness::Execution::capture(&e, &office.settings().unwrap(), &r.kind);
        office.db().claim_execution(&r.id, &pinned).unwrap();
        e.harness = Some(Harness::Claude);
        office.db().save_employee(&e).unwrap();
        let until = now() + chrono::Duration::hours(1);
        office.hold_codex_until(until, Limit::Transient);
        let hold = office.queue_hold(&r.id).unwrap().unwrap();
        assert!(hold.rate_limit);
        assert_eq!(hold.until, until);
        let new = queue(&office, &e, RunKind::Manual, None, RunState::Queued);
        assert!(office.queue_hold(&new.id).unwrap().is_none());
    }

    #[tokio::test]
    async fn pausing_holds_queued_schedules_but_allows_manual_work() {
        let dir = temp_path("pause");
        let e = fixtures::employee();
        let office = claiming_office(&dir, &[&e]).await;
        office.set_paused(true).unwrap();
        let routine = queue(&office, &e, scheduled(0), None, RunState::Queued);
        let manual = queue(&office, &e, RunKind::Manual, None, RunState::Queued);
        let (started, _) = office.claim_runnable().unwrap();
        assert_eq!(started.iter().map(|r| &r.id).collect::<Vec<_>>(), [&manual.id]);
        assert_eq!(office.run(&routine.id).unwrap().state, RunState::Queued);
        let settings = AppSettings { paused: false, ..office.settings().unwrap() };
        office.db().set_settings(&settings).unwrap();
        let (started, _) = office.claim_runnable().unwrap();
        assert_eq!(started.iter().map(|r| &r.id).collect::<Vec<_>>(), [&routine.id]);
    }

    #[tokio::test]
    async fn a_colleagues_question_never_waits_for_a_lane() {
        let dir = temp_path("fast-lane");
        let (ada, bo) = (fixtures::employee(), Employee { slug: "bo".into(), ..fixtures::employee() });
        let office = claiming_office(&dir, &[&ada, &bo]).await;
        set_cap(&office, 1);
        // Bo waits on what they handed Ada, so it skips the cap, but it fills Ada's one lane.
        let parent = queue(&office, &bo, RunKind::Manual, None, RunState::Running);
        queue(&office, &ada, RunKind::Delegated { parent_run_id: parent.id.clone() }, None, RunState::Running);
        let asked = |task: bool| RunKind::Asked { parent_run_id: parent.id.clone(), asked_by: bo.id.clone(), task };
        let sweep = queue(&office, &ada, scheduled(0), None, RunState::Queued);
        let task = queue(&office, &ada, asked(true), None, RunState::Queued);
        let question = queue(&office, &ada, asked(false), None, RunState::Queued);
        let (started, _) = office.claim_runnable().unwrap();
        assert_eq!(started.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), vec![question.id.as_str()]);
        assert_eq!(office.run(&sweep.id).unwrap().state, RunState::Queued, "the cap is full");
        assert_eq!(office.run(&task.id).unwrap().state, RunState::Queued, "a task waits for Ada's lane");
    }

    #[tokio::test]
    async fn one_urgent_routine_at_a_time_starts_past_a_full_office() {
        let dir = temp_path("urgent");
        let (ada, bo) = (fixtures::employee(), employee_named("Bo"));
        let office = claiming_office(&dir, &[&ada, &bo]).await;
        set_cap(&office, 1);
        for id in ["low", "power"] {
            let s = Schedule { urgent: true, ..Schedule::former(id.into(), ada.id.clone(), "Power watch".into()) };
            office.db().save_schedule(&s, now()).unwrap();
        }
        let of = |id: &str, slot: i64| {
            let mut kind = scheduled(slot);
            if let RunKind::Scheduled { schedule_id, .. } = &mut kind {
                *schedule_id = id.into();
            }
            queue(&office, &ada, kind, None, RunState::Queued)
        };
        let end = |r: &Run| office.db().save_run(&Run { state: RunState::Succeeded, ended_at: Some(now()), ..r.clone() }).unwrap();
        let claim = || office.claim_runnable().unwrap().0.into_iter().map(|r| r.id).collect::<Vec<_>>();
        let going = queue(&office, &ada, RunKind::Manual, None, RunState::Running);
        let sweep = queue(&office, &bo, scheduled(0), None, RunState::Queued);
        let (first, second, again) = (of("low", 1), of("power", 2), of("low", 3));

        office.set_paused(true).unwrap();
        assert!(claim().is_empty(), "a pause holds urgent work too");
        let resumed = AppSettings { paused: false, ..office.settings().unwrap() };
        office.db().set_settings(&resumed).unwrap();
        lock(&office.0.usage).held_until = Some(now() + chrono::Duration::hours(1));
        assert!(claim().is_empty(), "a usage limit holds urgent work too");
        lock(&office.0.usage).held_until = None;
        *lock(&office.0.account) = None;
        assert!(claim().is_empty(), "urgent work still waits for an account");
        *lock(&office.0.account) = Some((now(), None));
        assert_eq!(claim(), [first.id.as_str()], "past the cap and Ada's one lane, ahead of Bo's older sweep, and only one");
        assert!(claim().is_empty(), "the next urgent run waits for the first");
        let (low, last) = office.db().schedule("low").unwrap().unwrap();
        office.db().save_schedule(&Schedule { urgent: false, ..low.clone() }, last).unwrap();
        assert!(claim().is_empty(), "clearing urgency cannot free the extra slot while its run is still going");
        office.db().save_schedule(&low, last).unwrap();
        end(&first);
        assert_eq!(claim(), [second.id.as_str()]);
        office.delete_schedule("power").unwrap();
        assert!(claim().is_empty(), "deleting the routine cannot free its slot either");
        end(&second);
        assert_eq!(claim(), [again.id.as_str()]);
        end(&going);
        assert!(claim().is_empty(), "the urgent run counts, so the office is never more than one over");
        end(&again);
        assert_eq!(claim(), [sweep.id]);
    }

    #[tokio::test]
    async fn a_paused_handoff_waits_for_its_time() {
        let dir = temp_dir("not-before");
        let ada = fixtures::employee();
        let (bo, cy) = (employee_named("Bo"), employee_named("Cy"));
        let office = claiming_office(&dir, &[&ada, &bo, &cy]).await;
        let (paused, due) = {
            let db = office.db();
            let asker = finished(&db, &ada, RunKind::Manual, 30, "m1", "Asked around.");
            let ask = |e: &Employee, mins: i64| {
                let mut r = Run::new(&e.id, RunKind::Asked { parent_run_id: asker.id.clone(), asked_by: ada.id.clone(), task: false }, "Which room?".into(), now());
                r.not_before = Some(now() + chrono::Duration::minutes(mins));
                assert!(db.insert_run(&r, &r.id).unwrap());
                r
            };
            (ask(&bo, 60), ask(&cy, -1))
        };
        let (started, _) = office.claim_runnable().unwrap();
        let ids: Vec<&str> = started.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, vec![due.id.as_str()], "{paused:?} waits for its time");
    }

    #[tokio::test]
    async fn an_employee_does_as_much_background_work_at_once_as_the_cap_allows() {
        let dir = temp_path("lanes");
        let ada = fixtures::employee();
        let office = claiming_office(&dir, &[&ada]).await;
        set_cap(&office, 3);
        queue(&office, &ada, RunKind::Manual, None, RunState::Running);
        let work: Vec<Run> = (0..3).map(|_| queue(&office, &ada, RunKind::Manual, None, RunState::Queued)).collect();
        let (started, _) = office.claim_runnable().unwrap();
        assert_eq!(started.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), vec![work[0].id.as_str(), work[1].id.as_str()]);
        assert_eq!(office.run(&work[2].id).unwrap().state, RunState::Queued, "three runs are going");
        set_cap(&office, 4);
        let (started, _) = office.claim_runnable().unwrap();
        assert_eq!(started.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), vec![work[2].id.as_str()], "a fourth lane opens with the cap");
    }

    #[tokio::test]
    async fn a_routine_never_runs_twice_at_once_and_a_tidy_waits_for_quiet() {
        let dir = temp_path("one-routine");
        let ada = fixtures::employee();
        let bo = Employee { slug: "bo".into(), chat_session: "chat-bo".into(), ..fixtures::employee() };
        let office = claiming_office(&dir, &[&ada, &bo]).await;
        let tidy = || RunKind::Tidy { reason: TidyReason::Auto, signature: vec![], plan: None };
        let routine = |id: &str, slot: i64| RunKind::Scheduled { schedule_id: id.into(), slot: now() + chrono::Duration::minutes(slot), label: "Sweep".into(), quiet: true, model: None, effort: None, review: false, office: false };
        queue(&office, &ada, routine("s1", 0), None, RunState::Running);
        let again = queue(&office, &ada, routine("s1", 1), None, RunState::Queued);
        let other = queue(&office, &ada, routine("s2", 2), None, RunState::Queued);
        // Bo has only a colleague's answer going, which takes none of Bo's lanes.
        let answer = RunKind::Answered { asked_run_id: "a1".into(), from: ada.id.clone(), task: false, chat: false, thread: None };
        queue(&office, &bo, answer, None, RunState::Running);
        let tidying = queue(&office, &bo, tidy(), None, RunState::Queued);
        let (started, _) = office.claim_runnable().unwrap();
        assert_eq!(started.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), vec![other.id.as_str()], "{started:?}");
        assert_eq!(office.run(&again.id).unwrap().state, RunState::Queued, "another lane never runs the same routine twice at once");
        assert_eq!(office.run(&tidying.id).unwrap().state, RunState::Queued, "a tidy waits until nothing else of Bo's runs");
    }

    #[test]
    fn a_runs_end_keeps_your_reply_and_your_words_from_while_it_worked() {
        let at = now();
        let taken = Run::new("e1", RunKind::Manual, "Sweep.".into(), at - chrono::Duration::minutes(5));
        let stored = Run { replied_at: Some(at), steered: true, ..taken.clone() };
        let mut ended = taken.clone();
        keep_yours(&mut ended, &stored);
        assert_eq!((ended.replied_at, ended.steered), (Some(at), true));
        let mut later = Run { replied_at: Some(at + chrono::Duration::minutes(1)), ..taken };
        keep_yours(&mut later, &stored);
        assert_eq!(later.replied_at, Some(at + chrono::Duration::minutes(1)), "the newer reply");
    }

    #[test]
    fn a_runs_end_keeps_what_a_repeat_handoff_gave_it_while_it_worked() {
        let taken = Run { quiet: true, ..Run::new("e1", RunKind::Delegated { parent_run_id: "p1".into() }, "Count the tins.".into(), now()) };
        let stored = Run { quiet: false, key: Some("tins".into()), ..taken.clone() };
        let mut ended = taken.clone();
        keep_yours(&mut ended, &stored);
        assert_eq!((ended.quiet, ended.key.as_deref()), (false, Some("tins")), "its report starts a run, and repeats find it by key");
        let mut keyed = Run { key: Some("stock".into()), ..taken.clone() };
        keep_yours(&mut keyed, &taken);
        assert_eq!((keyed.quiet, keyed.key.as_deref()), (true, Some("stock")));
    }

    #[tokio::test]
    async fn finished_transcripts_lose_their_images_once() {
        let dir = temp_path("compact");
        let ada = fixtures::employee();
        let office = claiming_office(&dir, &[&ada]).await;
        let done = queue(&office, &ada, RunKind::Manual, None, RunState::Succeeded);
        let working = queue(&office, &ada, RunKind::Manual, None, RunState::Running);
        let data = "iVBORw0KGgo".repeat(400);
        let image = json!({
            "type": "user", "parent_tool_use_id": null,
            "message": { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "toolu_img1", "content": [
                { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": data } },
            ] }] },
        });
        let said = r#"{"type":"assistant","message":{"model":"claude-sonnet-4-5","content":[{"type":"text","text":"Made the chart."}]},"parent_tool_use_id":null}"#;
        let old = format!("{said}\n{image}\n{said}\n");
        let transcript = |r: &Run| office.run_dir(&r.id).join("transcript.jsonl");
        for r in [&done, &working] {
            fs::create_dir_all(office.run_dir(&r.id)).unwrap();
            fs::write(transcript(r), &old).unwrap();
        }
        let before = office.run_detail(&done.id).unwrap().events;
        assert!(office.compact_transcripts() > 3000);
        let now_text = fs::read_to_string(transcript(&done)).unwrap();
        assert!(!now_text.contains(&data) && now_text.ends_with('\n') && now_text.lines().count() == 3, "{now_text}");
        let home = office.employee_dir(&ada.id);
        assert_eq!(harness::replay(&now_text, &home), harness::replay(&old, &home), "the app reads the same");
        append_line(&Mutex::new(OpenOptions::new().append(true).open(transcript(&done)).unwrap()), said);
        let after = office.run_detail(&done.id).unwrap().events;
        assert_eq!((after.len(), &after[..before.len()]), (before.len() + 1, &before[..]), "one opened before reads on after");
        assert_eq!(fs::read_to_string(transcript(&working)).unwrap(), old, "a run still working is left alone");
        assert_eq!(office.compact_transcripts(), 0, "safe to repeat");
        assert!(!office.run_dir(&done.id).join("transcript.jsonl.compacting").exists());
    }

    #[test]
    fn skills_moved_with_omega_stars_tools_are_the_runs_own() {
        let call = |id: &str, tool: &str, input: Value| json!({ "type": "assistant", "parent_tool_use_id": null, "message": { "content": [{ "type": "tool_use", "id": id, "name": tool, "input": input }] } });
        let result = |id: &str, error: bool| json!({ "type": "user", "parent_tool_use_id": null, "message": { "content": [{ "type": "tool_result", "tool_use_id": id, "is_error": error, "content": "ok" }] } });
        let transcript = [
            call("t1", "mcp__omega__move_skill", json!({ "from": "imported-notes", "to": "ada-notes" })),
            result("t1", false),
            call("t2", "mcp__omega__retire_skill", json!({ "name": "ada-old-sweep" })),
            result("t2", false),
            call("t3", "mcp__omega__retire_skill", json!({ "name": "ada-kept" })),
            result("t3", true),
        ]
        .map(|l| l.to_string())
        .join("\n");
        let moved = moved_skills(&transcript);
        assert_eq!(moved, HashSet::from(["imported-notes".to_string(), "ada-notes".to_string(), "ada-old-sweep".to_string()]));
    }

    #[test]
    fn only_completed_delivery_counts_for_health() {
        for provider in [Harness::Claude, Harness::Codex] {
            let mut delivery = harness::skills::Delivery::default();
            for (tool, input) in [
                ("Skill", json!({"skill":"ada-stock"})),
                ("Read", json!({"file_path":"skills/ada-stock/SKILL.md","limit":10})),
                ("Glob", json!({"pattern":"skills/ada-stock/*"})),
                ("Grep", json!({"path":"skills/ada-stock"})),
                ("Bash", json!({"command":"head skills/ada-stock/SKILL.md"})),
                ("Bash", json!({"command":"cat skills/ada-stock/SKILL.md >/dev/null"})),
            ] {
                let line = json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"t","name":tool,"input":input}]}}).to_string();
                if provider == Harness::Claude { delivery.claude_line(&line); }
                delivery.observe(&provider.decode(&line, Path::new(".")), "ada");
            }
            let own = HashSet::from(["ada-stock".to_string()]);
            assert!(delivery.procedures(&own).is_empty());
        }
    }

    /// A change to ada-notes' SKILL.md from `before` to `after`.
    fn edit(before: &str, after: &str) -> own_skills::FileChange {
        own_skills::FileChange {
            change: SkillChange { skill: "ada-notes".into(), file: "SKILL.md".into(), change: ChangeKind::Modified },
            before: Some(before.into()),
            after: Some(after.into()),
        }
    }

    #[test]
    fn a_skill_edit_is_recorded_once_and_credited_to_the_run_that_wrote_it() {
        let (dir, db) = opening_store();
        let e = fixtures::employee();
        db.save_employee(&e).unwrap();
        let since = now() - chrono::Duration::minutes(1);
        let seen = |change, wrote, own| vec![Seen { change, wrote, own }];
        let runs_of = || db.revisions(&e.id).unwrap().into_iter().map(|r| r.run_id).collect::<Vec<_>>();
        // A check that worked beside a conversation ends first, having seen the conversation's edit.
        db.tx(|| record_changes(&db, &dir, &e.id, "check", since, seen(edit("one", "two"), false, false))).unwrap();
        assert_eq!(runs_of(), vec![None]);
        // The conversation that wrote it ends next and takes the credit, without a second revision.
        db.tx(|| record_changes(&db, &dir, &e.id, "talk", since, seen(edit("one", "two"), true, true))).unwrap();
        assert_eq!(runs_of(), vec![Some("talk".to_string())]);
        // A run working alone that saw it, say your save in the app, takes nothing.
        db.tx(|| record_changes(&db, &dir, &e.id, "sweep", since, seen(edit("one", "two"), false, true))).unwrap();
        assert_eq!(runs_of(), vec![Some("talk".to_string())]);
        // A run alone whose calls do not show the edit, a script it ran, still owns it.
        db.tx(|| record_changes(&db, &dir, &e.id, "sweep", since, seen(edit("two", "three"), false, true))).unwrap();
        assert_eq!(runs_of(), vec![Some("sweep".to_string()), Some("talk".to_string())]);
        // The same edit made again after both is a new one.
        let later = now() + chrono::Duration::seconds(1);
        db.tx(|| record_changes(&db, &dir, &e.id, "later", later, seen(edit("one", "two"), true, true))).unwrap();
        assert_eq!(runs_of().len(), 3);
    }

    #[test]
    fn an_edit_recorded_as_it_happened_is_not_recorded_again_when_runs_end() {
        let (dir, db) = opening_store();
        let e = fixtures::employee();
        db.save_employee(&e).unwrap();
        let since = now() - chrono::Duration::minutes(1);
        let history = || db.revisions(&e.id).unwrap().into_iter().map(|r| (r.run_id, r.before, r.after)).collect::<Vec<_>>();
        let row = |run: Option<&str>, before: &str, after: &str| (run.map(String::from), Some(before.to_string()), Some(after.to_string()));
        // A conversation changes the file twice with `edit_skill`, each recorded at once as its own.
        for (before, after) in [("Café → Fridays", "Café → Mondays"), ("Café → Mondays", "Café → Mondays ✓")] {
            db.insert_revision(&e.id, &own_skills::revision(edit(before, after), Some("talk".into()), now())).unwrap();
        }
        // A check beside it ends, having seen the whole change: nothing new.
        db.tx(|| record_changes(&db, &dir, &e.id, "check", since, vec![Seen { change: edit("Café → Fridays", "Café → Mondays ✓"), wrote: false, own: false }])).unwrap();
        // The conversation ends too, working alone by then: still nothing new.
        db.tx(|| record_changes(&db, &dir, &e.id, "talk", since, vec![Seen { change: edit("Café → Fridays", "Café → Mondays ✓"), wrote: false, own: true }])).unwrap();
        assert_eq!(history(), vec![row(Some("talk"), "Café → Mondays", "Café → Mondays ✓"), row(Some("talk"), "Café → Fridays", "Café → Mondays")]);
        // You save it in the app, then a run beside another changes it again with Edit: its row starts where yours ended.
        db.insert_revision(&e.id, &own_skills::revision(edit("Café → Mondays ✓", "Café → Tuesdays"), None, now())).unwrap();
        db.tx(|| record_changes(&db, &dir, &e.id, "sweep", since, vec![Seen { change: edit("Café → Fridays", "Café → Tuesdays 🍰"), wrote: true, own: true }])).unwrap();
        assert_eq!(history()[0], row(Some("sweep"), "Café → Tuesdays", "Café → Tuesdays 🍰"));
        assert_eq!(history().len(), 4);
        // A change no run's own calls show, seen by a run beside another, is recorded with no run.
        db.tx(|| record_changes(&db, &dir, &e.id, "check", since, vec![Seen { change: edit("Café → Fridays", "Café → Wednesdays"), wrote: false, own: false }])).unwrap();
        assert_eq!(history()[0], row(None, "Café → Tuesdays 🍰", "Café → Wednesdays"));
    }

    #[test]
    fn a_new_conversation_knows_the_last_one() {
        let (_dir, db) = opening_store();
        let ada = fixtures::employee();
        db.save_employee(&ada).unwrap();
        finished(&db, &ada, task("Book the venue"), 90, "t1", "Booked the venue for Thursday.");
        let turn = Run::new(&ada.id, task("The offsite"), "Where are we on the offsite?".into(), now());
        let o = opening(&db, &ada, std::slice::from_ref(&ada), &turn, &turn.id, false, now()).unwrap().unwrap();
        assert_eq!(o.since, None);
        let text = note(&ada, o, &turn);
        assert!(text.contains(", your conversation 'Book the venue': Pat: \"Prompt 90.\" You: Booked the venue for Thursday."), "{text}");
    }

    #[test]
    fn a_routine_hears_your_answers_to_cards_raised_elsewhere() {
        let (_dir, db) = opening_store();
        let ada = fixtures::employee();
        db.save_employee(&ada).unwrap();
        let mut asked = finished(&db, &ada, task("Tidy the shop"), 90, "t1", "One question.");
        let mut card = Card::new("Repaint the sign?", None, Some("ask:sign".into()), CardAsk::Choices { choices: vec!["Repaint".into()], recommended: 0, details: vec![] });
        card.answer = Some(CardAnswer { at: now() - chrono::Duration::minutes(60), how: AnswerHow::Tapped, text: "Chose: Repaint.".into(), held: false });
        asked.cards = vec![card];
        db.save_run(&asked).unwrap();
        let sweep = Run::new(&ada.id, scheduled(0), "Sweep.".into(), now());
        let o = opening(&db, &ada, std::slice::from_ref(&ada), &sweep, &sweep.id, false, now()).unwrap().unwrap();
        assert_eq!(o.answers.iter().map(|c| c.message.as_str()).collect::<Vec<_>>(), ["Repaint the sign?"]);
        let text = note(&ada, o, &sweep);
        assert!(text.contains("Pat's answers to your cards in the last 7 days, newest first:\n- Your card \"Repaint the sign?\": Chose: Repaint."), "{text}");
        let turn = Run::new(&ada.id, task("Tidy the shop"), "And the door?".into(), now());
        assert!(opening(&db, &ada, std::slice::from_ref(&ada), &turn, "t1", true, now()).unwrap().unwrap().answers.is_empty(), "the conversation heard it");
    }

    #[test]
    fn a_resumed_turn_hears_only_what_is_new_elsewhere() {
        let (_dir, db) = opening_store();
        let ada = fixtures::employee();
        db.save_employee(&ada).unwrap();
        let sweep = RunKind::Scheduled { schedule_id: "s1".into(), slot: now(), label: "Sweep".into(), quiet: false, model: None, effort: None, review: false, office: false };
        let first = finished(&db, &ada, task("Plan the offsite"), 180, "t1", "Earlier turn.");
        let reply = || RunKind::Reply { to_run_id: first.id.clone(), label: "Plan the offsite".into(), task: true, card: false };
        let last = finished(&db, &ada, reply(), 60, "t1", "Last turn.");
        finished(&db, &ada, sweep, 120, "s1-run", "Swept before the last turn.");
        let manual = finished(&db, &ada, RunKind::Manual, 30, "m1", "Paid the invoice.");
        let turn = Run::new(&ada.id, reply(), "And now?".into(), now());
        let o = opening(&db, &ada, std::slice::from_ref(&ada), &turn, "t1", true, now()).unwrap().unwrap();
        assert_eq!(o.since, last.ended_at);
        assert_eq!(o.work.iter().map(|r| r.id.clone()).collect::<Vec<_>>(), vec![manual.id]);
        let text = note(&ada, o, &turn);
        assert!(text.contains("What you did elsewhere since your last turn here, newest first.\n- "), "{text}");
        assert!(!text.contains("Swept") && !text.contains("Last turn."), "{text}");
    }

    #[test]
    fn a_manager_hears_what_her_reports_did_on_their_own() {
        let (_dir, db) = opening_store();
        let ada = fixtures::employee();
        let mut bo = fixtures::employee();
        bo.name = "Bo".into();
        bo.slug = "bo".into();
        bo.chat_session = "chat-bo".into();
        bo.manager_id = Some(ada.id.clone());
        db.save_employee(&ada).unwrap();
        db.save_employee(&bo).unwrap();
        let handed = finished(&db, &ada, RunKind::Manual, 240, "m0", "Handed Bo the audit.");
        finished(&db, &bo, RunKind::Delegated { parent_run_id: handed.id.clone() }, 100, "d1", "Audit done.");
        let report = RunKind::Scheduled { schedule_id: "s9".into(), slot: now(), label: "Weekly numbers".into(), quiet: false, model: None, effort: None, review: false, office: false };
        finished(&db, &bo, report, 50, "s9-run", "Sales are up 4 percent.");
        finished(&db, &bo, task("Draft the memo"), 45, "t-bo", "Drafted the memo for Pat.");
        let run = Run::new(&ada.id, RunKind::Manual, "Go.".into(), now());
        let employees = vec![ada.clone(), bo.clone()];
        let o = opening(&db, &ada, &employees, &run, "m-now", false, now()).unwrap().unwrap();
        assert_eq!(o.team.len(), 1, "her own hand-off comes back to her directly");
        let text = note(&ada, o, &run);
        assert!(text.contains("From your team since your last run:\n- Bo, scheduled 'Weekly numbers' ("), "{text}");
        assert!(text.contains("): Sales are up 4 percent.") && !text.contains("Audit done."), "{text}");
        assert!(!text.contains("Drafted the memo"), "Bo's conversation with Pat stays between them: {text}");
    }

    #[test]
    fn the_opening_lists_colleagues_waits_never_your_own_or_a_departed_owners() {
        let (_dir, db) = opening_store();
        let (ada, bo, cy) = (employee_named("Ada"), employee_named("Bo"), employee_named("Cy"));
        for e in [&ada, &bo] {
            db.save_employee(e).unwrap();
        }
        let saved = |e: &Employee, what: &str, wait: Option<Wait>, state: CheckState| {
            let c = Check { wait, state, ..crate::office::fixtures::wait(&e.id, what, now() - chrono::Duration::days(1), 4) };
            db.save_check(&c).unwrap();
            c
        };
        let open = Some(Wait::default());
        let arrived = Some(Wait { arrived: Some(Arrival { at: now(), by: "Ada".into(), found: "The reply came.".into() }), ..Wait::default() });
        let bos = saved(&bo, "Reply from the supplier Northwind to our quote request", open.clone(), CheckState::Open);
        saved(&ada, "Ada's own wait for the directory review", open.clone(), CheckState::Open);
        saved(&cy, "Cy left while waiting for the store review", open.clone(), CheckState::Open);
        saved(&bo, "Bo's wait somebody handed over", arrived, CheckState::Open);
        saved(&bo, "Bo's wait already closed", open, CheckState::Done);
        saved(&bo, "Bo's plain check", None, CheckState::Open);

        let run = Run::new(&ada.id, RunKind::Manual, "Go.".into(), now());
        let o = opening(&db, &ada, &[ada.clone(), bo.clone()], &run, "m-now", false, now()).unwrap().unwrap();
        assert_eq!(o.waits.iter().map(|(who, c)| (who.as_str(), c.id.as_str())).collect::<Vec<_>>(), vec![("Bo", bos.id.as_str())]);
        let text = note(&ada, o, &run);
        assert!(text.contains(&format!(": Reply from the supplier Northwind to our quote request (wait id `{}`)", bos.id)), "{text}");
        assert!(!text.contains("Ada's own") && !text.contains("Cy left"), "{text}");
    }

    /// A run of `e`'s routine `schedule` that ended in `state`, `minutes` ago.
    fn routine_run(e: &Employee, schedule: &str, minutes: i64, state: RunState) -> Run {
        let at = now() - chrono::Duration::minutes(minutes);
        let kind = RunKind::Scheduled { schedule_id: schedule.into(), slot: at, label: "Drafts".into(), quiet: true, model: None, effort: None, review: false, office: false };
        let mut r = Run::new(&e.id, kind, "Go.".into(), at);
        r.state = state;
        r.ended_at = Some(at);
        r
    }

    #[tokio::test]
    async fn a_routine_that_works_again_files_its_failures() {
        let dir = temp_path("streak");
        let ada = fixtures::employee();
        let office = claiming_office(&dir, &[&ada]).await;
        let run = |mins: i64, state: RunState| {
            let r = routine_run(&ada, "s1", mins, state);
            assert!(office.db().insert_run(&r, &r.id).unwrap());
            r
        };
        let failures: Vec<Run> = [40, 30, 20].into_iter().map(|m| run(m, RunState::Failed)).collect();
        let ok = run(10, RunState::Succeeded);
        office.archive_streak("s1", &ok).unwrap();
        for f in &failures {
            assert!(office.run(&f.id).unwrap().archived_at.is_some(), "the failures before it are filed, times to the nanosecond and all");
        }
    }

    #[test]
    fn the_gate_holds_runs_by_kind() {
        let scheduled = RunKind::Scheduled { schedule_id: "s1".into(), slot: now(), label: "Sweep".into(), quiet: true, model: None, effort: None, review: false, office: false };
        let tidy = RunKind::Tidy { reason: TidyReason::Auto, signature: vec![], plan: None };
        let talk = task("Draft it");
        let holds = |kind: &RunKind, held, account_ok, busy, awake| holds(&Run::new("e1", kind.clone(), "Go.".into(), now()), held, account_ok, busy, awake);
        assert!(holds(&talk, true, true, false, true));
        assert!(!holds(&talk, false, false, false, true));
        assert!(holds(&scheduled, false, false, false, true));
        assert!(holds(&scheduled, false, true, false, false));
        assert!(!holds(&scheduled, false, true, false, true));
        assert!(!holds(&talk, false, true, false, false));
        assert!(holds(&tidy, false, true, true, true));
        assert!(!holds(&tidy, false, true, false, true));
        let came = RunKind::Answered { asked_run_id: "r1".into(), from: "e2".into(), task: false, chat: false, thread: Some("t1".into()) };
        assert!(holds(&came, false, false, false, true));
        assert!(holds(&came, false, true, false, false));
        assert!(!holds(&came, false, true, false, true));
        // A due check back in a conversation is a turn of it, but nobody is watching: it waits for the account.
        let check = Run { check: Some("c1".into()), ..Run::new("e1", RunKind::Reply { to_run_id: "t1".into(), label: "Draft it".into(), task: true, card: false }, "Check.".into(), now()) };
        assert!(super::holds(&check, false, false, false, true));
        assert!(!super::holds(&check, false, true, false, true));
    }

    #[test]
    fn each_limit_has_its_own_retries() {
        let usage = ended(Some(outcome(false, "success", "You have hit your limit.", Some(Limit::Usage))), "");
        let rate = ended(Some(outcome(false, "success", "API Error: Server is temporarily limiting requests.", Some(Limit::Transient))), "");
        let mut run = Run::new("e1", RunKind::Manual, "go".into(), now());
        for _ in 0..TRANSIENT_RETRIES {
            assert_eq!(requeue_for_limit(hit_limit(false, &rate), &run), Some(Limit::Transient));
            reset_for_requeue(&mut run, &[], Limit::Transient);
        }
        assert_eq!(requeue_for_limit(hit_limit(false, &rate), &run), None, "eight rate limits, then it fails");
        for _ in 0..USAGE_RETRIES {
            assert_eq!(requeue_for_limit(hit_limit(false, &usage), &run), Some(Limit::Usage), "rate limits never use up the usage limit's retries");
            reset_for_requeue(&mut run, &[], Limit::Usage);
        }
        assert_eq!(requeue_for_limit(hit_limit(false, &usage), &run), None);
        assert_eq!((run.limit_retries, run.transient_retries), (11, 8));
        assert_eq!(hit_limit(false, &usage), Some(Limit::Usage), "out of retries, it still holds the office");
        assert_eq!(hit_limit(true, &usage), None, "you stopped it");
        assert_eq!(hit_limit(false, &ended(Some(outcome(true, "success", "Done.", None)), "")), None);
        assert_eq!(hit_limit(false, &Err(AppError::internal("could not start"))), None);
        // An older build reports the usage limit as a bare 429, but the rate limit before it names the reset.
        let mut older = ended(Some(outcome(false, "success", "You've hit your session limit.", Some(Limit::Transient))), "");
        if let Ok(e) = older.as_mut() {
            e.limited = Some(now() + chrono::Duration::hours(2));
        }
        assert_eq!(hit_limit(false, &older), Some(Limit::Usage));
    }

    #[test]
    fn a_codex_limit_with_no_reset_time_is_waited_out_as_a_rate_limit_unless_its_pool_names_one() {
        let mut run = Run::new("e1", RunKind::Manual, "go".into(), now());
        assert_eq!(codex_limit(Some(now() + chrono::Duration::hours(4))), Limit::Usage, "held until the pool has room");
        // With no time to wait for, three tries a quarter of an hour apart would fail it long before a limit of hours ends.
        for _ in 0..TRANSIENT_RETRIES {
            assert_eq!(requeue_for_limit(Some(codex_limit(None)), &run), Some(Limit::Transient));
            reset_for_requeue(&mut run, &[], Limit::Transient);
        }
        assert_eq!(requeue_for_limit(Some(codex_limit(None)), &run), None);
        assert!((0..TRANSIENT_RETRIES).map(|n| rate_wait(n, None).num_minutes()).sum::<i64>() >= 5 * 60, "its waits outlast a 5-hour window");
    }

    #[test]
    fn a_switched_employee_resumes_only_what_their_harness_holds() {
        let dir = temp_dir("harness-has");
        let (claude_config, threads) = (dir.join("claude"), dir.join("threads"));
        fs::create_dir_all(claude_config.join("projects/-some-folder")).unwrap();
        fs::write(claude_config.join("projects/-some-folder/s-claude.jsonl"), "{}").unwrap();
        codex::keep_thread(&threads, "s-codex", "thread-1").unwrap();
        let has = |h, s| harness_has(h, &claude_config, &threads, s);
        assert!(has(Harness::Claude, "s-claude") && has(Harness::Codex, "s-codex"));
        assert!(!has(Harness::Claude, "s-codex"), "Claude Code was never given the Codex conversation, so it starts a new one");
        assert!(!has(Harness::Codex, "s-claude"), "Codex starts a new thread with the full opening, not the short resume note");
        assert!(!has(Harness::Claude, "../claude/projects/-some-folder/s-claude"));
    }

    #[tokio::test]
    async fn a_turn_queued_before_a_harness_switch_is_given_the_turns_it_cannot_resume() {
        let dir = temp_dir("queued-switch");
        let codex = dir.join("codex");
        fs::write(&codex, "").unwrap();
        let cy = employee_named("Cy");
        let mut start = Run::new(&cy.id, task("Codeword"), "The codeword is MANGO.".into(), now());
        start.state = RunState::Succeeded;
        start.ended_at = Some(now());
        start.summary = Some("Noted.".into());
        let next = Run::new(&cy.id, RunKind::Reply { to_run_id: start.id.clone(), label: "Codeword".into(), task: true, card: false }, "What was it?".into(), now());
        let office = held_office(&dir, &[&cy], &[&start]).await;
        assert!(office.db().insert_run(&next, &start.id).unwrap(), "queued to resume the conversation");
        office.db().mark_inited(&start.id, Harness::Claude).unwrap();
        office.db().save_employee(&Employee { harness: Some(Harness::Codex), ..cy.clone() }).unwrap();
        let settings = AppSettings { codex_path: Some(codex.display().to_string()), ..office.settings().unwrap() };
        office.db().set_settings(&settings).unwrap();
        let snap = office.gather(&next, "token").unwrap();
        assert!(!snap.resume);
        let first = claude::first_message(&snap, &next);
        assert!(first.contains("The codeword is MANGO.") && first.contains("Noted.") && first.ends_with("What was it?"), "{first}");
        assert!(!first.contains("you remember all of it"), "{first}");
    }

    #[tokio::test]
    async fn a_codex_hold_outlasts_a_restart() {
        let dir = temp_dir("codex-hold-restart");
        let office = open_office(&dir).await;
        let until = now() + chrono::Duration::hours(1);
        office.hold_codex_until(until, Limit::Usage);
        drop(office);
        let office = open_office(&dir).await;
        assert!(office.codex_held(now()), "a restart does not start Codex work into its limit");
        assert!(!office.codex_held(until + chrono::Duration::minutes(1)));
    }

    #[test]
    fn a_short_stated_wait_that_keeps_coming_back_still_grows() {
        let secs = |n, stated: i64| rate_wait(n, Some(chrono::Duration::seconds(stated))).num_seconds();
        assert_eq!((0..7).map(|n| secs(n, 20)).collect::<Vec<_>>(), vec![20, 300, 600, 1200, 2400, 3600, 3600]);
        assert_eq!(secs(1, 750), 750, "a stated wait longer than the step before is kept as stated");
        assert_eq!(secs(0, 3 * 3600), 3600, "never longer than the longest step");
        assert_eq!(rate_wait(2, None), backoff(2), "none stated");
    }

    fn window(percent: f64) -> Option<UsageWindow> {
        Some(UsageWindow { percent, resets_at: None, resets_text: None })
    }

    #[tokio::test]
    async fn a_rate_limit_holds_the_office_longer_each_time_and_a_usage_check_cannot_end_it() {
        let dir = temp_dir("rate-hold");
        let office = open_office(&dir).await;
        let held_for = |office: &Office| office.usage_limits().held_until.map(|t| ((t - now()).num_seconds() as f64 / 60.0).round() as i64);
        office.hold_for_transient_limit(None);
        assert_eq!(held_for(&office), Some(5));
        office.hold_for_transient_limit(None);
        assert_eq!(held_for(&office), Some(5), "a run that meets it while held waits with the rest");
        let room = || claude::UsageSample { five_hour: window(12.0), seven_day: window(30.0), accounts: vec![] };
        office.observe_usage(room(), true);
        assert_eq!(held_for(&office), Some(5), "the usage windows say nothing about a rate limit");
        assert!(office.release_hold(now() + chrono::Duration::minutes(6)));
        office.hold_for_transient_limit(None);
        assert_eq!(held_for(&office), Some(10), "it came back before any run succeeded");
        assert_eq!(office.db().held_until().unwrap(), office.usage_limits().held_until, "kept across a restart");

        // After a restart it is still a rate limit's hold, which a usage check cannot end, and the next waits longer.
        drop(office);
        let office = open_office(&dir).await;
        assert!(office.usage_limits().held_for_rate_limit, "the app still says why it waits");
        office.observe_usage(room(), true);
        assert_eq!(held_for(&office), Some(10));
        assert!(office.release_hold(now() + chrono::Duration::minutes(11)));
        office.hold_for_transient_limit(None);
        assert_eq!(held_for(&office), Some(20));

        assert!(office.release_hold(now() + chrono::Duration::minutes(21)));
        office.hold_until(now() + chrono::Duration::hours(2), Limit::Usage);
        office.observe_usage(room(), true);
        assert_eq!(office.usage_limits().held_until, None, "a usage check still ends a usage hold");
        office.hold_for_transient_limit(Some(chrono::Duration::hours(3)));
        assert_eq!(held_for(&office), Some(60), "a stated wait holds no longer than the longest backoff");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_rate_limit_that_states_its_wait_holds_the_office_until_then() {
        let dir = temp_path("stated-wait");
        let ada = fixtures::employee();
        let office = claiming_office(&dir, &[&ada]).await;
        let result = json!({
            "type": "result", "subtype": "success", "is_error": true, "num_turns": 1, "duration_ms": 900, "api_error_status": 429,
            "result": "API Error: Server is temporarily limiting requests (not your usage limit) · All credentials for model example-model are cooling down via provider claude (last error: rate_limit_error: This request would exceed your account's rate limit. Please try again later.) (reset after 12m30s)",
        });
        claude_script(&office, &dir, &format!("cat <<'EOF'\n{result}\nEOF\n"));
        let run = queue(&office, &ada, RunKind::Manual, None, RunState::Queued);
        let (started, _) = office.claim_runnable().unwrap();
        assert_eq!(started.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), vec![run.id.as_str()]);
        office.clone().execute(started[0].clone()).await;
        assert_eq!(office.run(&run.id).unwrap().state, RunState::Queued, "it goes back to the queue");
        let held = office.usage_limits().held_until.map(|t| (t - now()).num_seconds());
        assert!(held.is_some_and(|s| (12 * 60..=12 * 60 + 30).contains(&s)), "held {held:?} seconds, not the 12m30s the result states");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_question_on_its_card_as_it_worked_keeps_its_report_in_the_inbox() {
        let dir = temp_path("asked-as-it-worked");
        let ada = fixtures::employee();
        let office = claiming_office(&dir, &[&ada]).await;
        fake_claude(&office, &dir, "");
        let run = queue(&office, &ada, RunKind::Manual, None, RunState::Queued);
        let (started, _) = office.claim_runnable().unwrap();
        lock(&office.0.active).get_mut(&run.id).unwrap().asked = true;
        office.clone().execute(started[0].clone()).await;
        let ended = office.run(&run.id).unwrap();
        assert_eq!(ended.state, RunState::Succeeded);
        assert!(ended.steered, "its report waits for your answer");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_tidy_moves_past_what_it_was_handed_only_once_it_succeeds() {
        let dir = temp_path("tidy-moves-on");
        let ada = fixtures::employee();
        let office = claiming_office(&dir, &[&ada]).await;
        let first = now() - chrono::Duration::days(1);
        for i in 0..45 {
            let mut r = Run::new(&ada.id, RunKind::Chat, format!("Rule {i}"), first + chrono::Duration::minutes(i));
            r.state = RunState::Succeeded;
            assert!(office.db().insert_run(&r, &r.id).unwrap());
        }
        let tidy = || RunKind::Tidy { reason: TidyReason::Auto, signature: vec![], plan: None };
        let next = || office.tidy_brief(&Run::new(&ada.id, tidy(), "Tidy your skills.".into(), now()), &ada).unwrap().unwrap().taught.first().map(|t| t.text.clone());
        for (script, state, then) in [("echo broke >&2\nexit 1\n", RunState::Failed, "Rule 0"), ("", RunState::Succeeded, "Rule 40")] {
            fake_claude(&office, &dir, script);
            let run = queue(&office, &ada, tidy(), None, RunState::Queued);
            let (started, _) = office.claim_runnable().unwrap();
            office.clone().execute(started[0].clone()).await;
            assert_eq!(office.run(&run.id).unwrap().state, state);
            assert_eq!(next().as_deref(), Some(then));
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_look_that_ends_without_saying_what_it_found_backs_off() {
        let dir = temp_path("missed-look");
        let ada = fixtures::employee();
        let office = claiming_office(&dir, &[&ada]).await;
        let set: Ts = "2027-03-01T09:00:00Z".parse().unwrap();
        let wait = crate::office::fixtures::wait(&ada.id, "Reply from the supplier Northwind to our quote request, to the support inbox", set, 14);
        office.db().save_check(&wait).unwrap();
        claude_script(&office, &dir, &format!("cat <<'EOF'\n{}\nEOF\n", result_line("Could not open the support inbox.")));
        let settings = AppSettings { time_zone: Some("UTC".into()), ..office.settings().unwrap() };
        office.db().set_settings(&settings).unwrap();
        let hold = |on: bool| lock(&office.0.usage).held_until = on.then(|| now() + chrono::Duration::hours(1));
        let looks = || office.db().active_runs_of(&ada.id).unwrap().iter().filter(|r| matches!(r.kind, RunKind::WaitLook { .. })).count();

        hold(true);
        office.watch_tick(set + chrono::Duration::hours(1)).await.unwrap();
        hold(false);
        let (started, _) = office.claim_runnable().unwrap();
        assert_eq!(started.iter().map(|r| &r.kind).collect::<Vec<_>>(), vec![&RunKind::WaitLook { check_id: wait.id.clone() }]);
        office.clone().execute(started[0].clone()).await;
        assert_eq!(office.run(&started[0].id).unwrap().state, RunState::Succeeded);

        hold(true);
        office.watch_tick(set + chrono::Duration::hours(2)).await.unwrap();
        assert_eq!(looks(), 0, "not an hour on, as after a look that found nothing yet");
        office.watch_tick(set + chrono::Duration::hours(3)).await.unwrap();
        assert_eq!(looks(), 1, "twice as long");
    }

    #[test]
    fn a_failure_is_logged_by_what_broke_it() {
        let failed = |error: &str| Run { state: RunState::Failed, error: Some(error.into()), ..Run::new("e1", RunKind::Manual, "go".into(), now()) };
        assert_eq!(error_class(&failed("API Error: Server is temporarily limiting requests."), Some(Limit::Transient)), "rate limit");
        assert_eq!(error_class(&Run { limited: true, ..failed("You have hit your limit.") }, None), "usage limit");
        assert_eq!(error_class(&failed("io: No space left on device (os error 28)"), None), "disk full");
        assert_eq!(error_class(&failed("Stopped: the run reached its turn limit."), None), "turn limit");
        assert_eq!(error_class(&failed("could not start Claude Code: no such file"), None), "could not start");
        assert_eq!(error_class(&failed("Claude Code exited without a result (exit code 1)."), None), "no result");
        assert_eq!(error_class(&Run { state: RunState::Lost, ..failed("OmegaStar stopped while this run was in progress.") }, None), "lost when OmegaStar stopped");
        assert_eq!(error_class(&failed("Something broke."), None), "error");
    }

    #[test]
    fn a_retry_reads_only_its_own_attempt() {
        let dir = temp_dir("attempt");
        let path = dir.join("transcript.jsonl");
        assert_eq!(attempt_text(&path, 0), "", "a missing transcript is empty");
        fs::write(&path, "first attempt\n").unwrap();
        let start = fs::metadata(&path).unwrap().len();
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        std::io::Write::write_all(&mut f, b"second attempt\n").unwrap();
        assert_eq!(attempt_text(&path, start), "second attempt\n");
        assert_eq!(attempt_text(&path, 0), "first attempt\nsecond attempt\n");
    }

    #[test]
    fn a_requeued_run_is_queued_with_its_changes() {
        let dir = temp_dir("requeue");
        let db = Store::open(&dir.join("office.db")).unwrap();
        let e = fixtures::employee();
        db.save_employee(&e).unwrap();
        let mut run = Run::new(&e.id, RunKind::Manual, "go".into(), now());
        assert!(db.insert_run(&run, &run.id).unwrap());
        run.state = RunState::Running;
        run.started_at = Some(now());
        run.summary = Some("You have hit your limit.".into());
        run.denials = vec![Denial { tool: "Bash".into(), brief: "ls".into(), suggested_rule: "Bash(ls:*)".into() }];
        run.restarts = 1;
        run.restarted = true;
        db.save_run(&run).unwrap();

        let fc = edit("old", "new");
        run.cost_usd = Some(0.5);
        run.tokens = vec![ModelTokens { model: "claude-opus-4-5".into(), tokens: 1200 }];
        reset_for_requeue(&mut run, std::slice::from_ref(&fc.change), Limit::Usage);
        db.tx(|| {
            db.insert_revision(&e.id, &own_skills::revision(fc, Some(run.id.clone()), now()))?;
            db.save_run(&run)
        })
        .unwrap();

        let saved = db.run(&run.id).unwrap().unwrap().run;
        assert_eq!((saved.state, saved.limit_retries, saved.started_at, saved.summary), (RunState::Queued, 1, None, None));
        assert_eq!((saved.restarts, saved.restarted), (1, false), "it is told it was the limit, not the earlier restart");
        assert!(saved.denials.is_empty());
        assert_eq!(saved.skill_changes.len(), 1);
        assert_eq!(saved.cost_usd, Some(0.5), "what it cost so far stays with it");
        assert_eq!(saved.tokens, run.tokens, "and so do the tokens it used");
        assert_eq!(db.revisions(&e.id).unwrap().iter().filter(|r| r.run_id.as_deref() == Some(run.id.as_str())).count(), 1);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_run_that_edits_a_skill_carries_what_it_changed_and_one_that_edits_none_carries_nothing() {
        let dir = temp_path("what-it-changed");
        let ada = fixtures::employee();
        let office = claiming_office(&dir, &[&ada]).await;
        let skill = office.skills_dir(&ada.id).join("supplier-orders").join("SKILL.md");
        fs::create_dir_all(skill.parent().unwrap()).unwrap();
        fs::write(&skill, "Order on Mondays.\n").unwrap();
        let run_with = |script: &str| {
            fake_claude(&office, &dir, script);
            let run = queue(&office, &ada, RunKind::Manual, None, RunState::Queued);
            let (started, _) = office.claim_runnable().unwrap();
            assert_eq!(started.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), vec![run.id.as_str()]);
            (office.clone(), started[0].clone())
        };

        let (o, edits) = run_with(&format!("printf 'Order on Mondays and Thursdays.\\n' > '{}'\n", skill.display()));
        o.execute(edits.clone()).await;
        let ran = office.run(&edits.id).unwrap();
        assert_eq!(ran.state, RunState::Succeeded);
        assert_eq!(ran.skill_changes, vec![SkillChange { skill: "supplier-orders".into(), file: "SKILL.md".into(), change: ChangeKind::Modified }]);
        let history = office.skill_history(&ada.id).unwrap();
        let diff: Vec<_> = history.iter().filter(|r| r.run_id.as_deref() == Some(edits.id.as_str())).map(|r| (r.before.as_deref(), r.after.as_deref())).collect();
        assert_eq!(diff, vec![(Some("Order on Mondays.\n"), Some("Order on Mondays and Thursdays.\n"))], "its diff is on record under its id");

        let (o, idle) = run_with("");
        o.execute(idle.clone()).await;
        let ran = office.run(&idle.id).unwrap();
        assert_eq!(ran.state, RunState::Succeeded);
        assert!(ran.skill_changes.is_empty(), "{:?}", ran.skill_changes);
        assert!(office.skill_history(&ada.id).unwrap().iter().all(|r| r.run_id.as_deref() != Some(idle.id.as_str())));
    }

    /// An office of Ada, Bo, whose skill points to the shared reference forums.md, and Kofi, whose skills do not. Ada
    /// keeps the reference when `kept`, by the office's record and its top line. Gives back the office, the three, the
    /// reference's path and its text.
    async fn keeper_office(dir: &Path, kept: bool) -> (Office, [Employee; 3], PathBuf, String) {
        let [ada, bo, kofi] = [fixtures::employee(), employee_named("Bo"), employee_named("Kofi")];
        let office = claiming_office(dir, &[&ada, &bo, &kofi]).await;
        let folder = own_skills::references_dir(&office.0.data_dir.join("employees"));
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("forums.md");
        let text = format!("{}# Forums\n\n- Replies are one line (Ada, 2 Nov 2026)\n", if kept { "---\nkeeper: ada\n---\n" } else { "" });
        fs::write(&path, &text).unwrap();
        if kept {
            office.db().set_reference_keeper("forums.md", Some("ada")).unwrap();
        }
        for (e, skill, says) in [(&bo, "forum-replies", format!("Before a forum reply, read `{}`.\n", path.display())), (&kofi, "supplier-orders", "Order on Mondays.\n".to_string())] {
            let file = office.skills_dir(&e.id).join(skill).join("SKILL.md");
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, says).unwrap();
        }
        (office, [ada, bo, kofi], path, text)
    }

    /// Shell lines that write each of `files` and say so in the transcript, as a run's own Bash calls.
    #[cfg(unix)]
    fn writing(files: &[(&Path, &str)]) -> String {
        let mut script = String::new();
        for (i, (path, text)) in files.iter().enumerate() {
            script += &shell(&format!("t{i}"), &format!("cat > '{}' <<'REF'\n{text}REF", path.display()));
        }
        script
    }

    /// Makes the office's claude a shell script that runs `body`.
    #[cfg(unix)]
    fn claude_script(office: &Office, dir: &Path, body: &str) {
        let claude = dir.join("claude");
        fixtures::program(&claude, format!("#!/bin/sh\n{body}"));
        let settings = AppSettings { claude_path: Some(claude.display().to_string()), ..office.settings().unwrap() };
        office.db().set_settings(&settings).unwrap();
    }

    /// Makes the office's claude a shell script that runs `script`, then ends as a run that succeeded.
    #[cfg(unix)]
    fn fake_claude(office: &Office, dir: &Path, script: &str) {
        let done = json!({ "type": "result", "subtype": "success", "is_error": false, "num_turns": 1, "duration_ms": 900, "result": "Done.", "permission_denials": [] });
        claude_script(office, dir, &format!("{script}cat <<'EOF'\n{done}\nEOF\n"));
    }

    /// Runs `e` with nobody watching, its claude writing each of `files` from the shell and saying so in its transcript,
    /// and gives back the run as saved when it ends.
    #[cfg(unix)]
    async fn run_writing(office: &Office, dir: &Path, e: &Employee, files: &[(&Path, &str)]) -> Run {
        fake_claude(office, dir, &writing(files));
        let run = queue(office, e, RunKind::Manual, None, RunState::Queued);
        let (started, _) = office.claim_runnable().unwrap();
        assert_eq!(started.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), vec![run.id.as_str()]);
        office.clone().execute(started[0].clone()).await;
        let ran = office.run(&run.id).unwrap();
        assert_eq!(ran.state, RunState::Succeeded);
        ran
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_taught_rule_stays_reworded_only_when_the_plan_you_approved_quotes_it() {
        let long = "- Before you send Zoë an invoice, open the café ledger, check the total against the bank, and check it again if the month has just ended, because last March two went out wrong and she had to ring round (taught 2026-03-04)";
        let short = "- Check an invoice against the bank before it goes to Zoë (taught 2026-03-04)";
        let other = "- Never archive an alert from the bank, whoever it is addressed to (taught 2026-05-01)";
        let skill = |rules: &[&str]| format!("---\nname: ada\ndescription: Start here.\n---\n\n# Ada\n\n## Standing preferences\n\n{}\n", rules.join("\n"));
        let quoting = format!("Shorter wording in `ada`, since every run reads it:\n\n{}\n- Would read: {short}", long.replacen("- ", "- Now: ", 1));
        for (why, plan, written, mut kept) in [
            ("your yes lets the rule it quotes go", Some(quoting.clone()), vec![short, other], vec![short, other]),
            ("but not a rule it does not quote", Some(quoting.clone()), vec![short], vec![short, other]),
            ("nor one whose shorter wording never went in", Some(quoting), vec![other], vec![other, long]),
            ("nor one a plan only mentions", Some("Shorten the invoice rule in `ada`.".to_string()), vec![short, other], vec![short, other, long]),
            ("and with no yes the old wording comes back", None, vec![short, other], vec![short, other, long]),
        ] {
            let dir = temp_path("tidy-reworded");
            let ada = fixtures::employee();
            let office = claiming_office(&dir, &[&ada]).await;
            let path = office.skills_dir(&ada.id).join("ada/SKILL.md");
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, skill(&[long, other])).unwrap();
            fake_claude(&office, &dir, &writing(&[(&path, &skill(&written))]));
            let reason = if plan.is_some() { TidyReason::Approved } else { TidyReason::Auto };
            let run = queue(&office, &ada, RunKind::Tidy { reason, signature: vec![], plan }, None, RunState::Queued);
            let (started, _) = office.claim_runnable().unwrap();
            office.clone().execute(started[0].clone()).await;
            assert_eq!(office.run(&run.id).unwrap().state, RunState::Succeeded, "{why}");
            let after = fs::read_to_string(&path).unwrap();
            let mut rules: Vec<&str> = after.lines().filter(|l| l.starts_with("- ")).collect();
            rules.sort_unstable();
            kept.sort_unstable();
            assert_eq!(rules, kept, "{why}: {after}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_due_check_or_card_reply_cannot_count_itself_as_you_editing_responsibilities() {
        for card in [false, true] {
            let dir = temp_path("owns-auto-reply");
            let ada = fixtures::employee();
            let office = claiming_office(&dir, &[&ada]).await;
            let path = office.employee_dir(&ada.id).join(own_skills::OWN_FILE);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let (before, proposed) = ("# What Ada owns\n\nOrders.\n", "# What Ada owns\n\nOrders and refunds.\n");
            fs::write(&path, before).unwrap();
            fake_claude(&office, &dir, &writing(&[(&path, proposed)]));
            let root = queue(&office, &ada, RunKind::Manual, None, RunState::Succeeded);
            let kind = RunKind::Reply { to_run_id: root.id, label: "Orders".into(), task: false, card };
            let run = Run { omega_wrote: true, check: (!card).then(|| "c1".into()), ..Run::new(&ada.id, kind, "Follow up.".into(), now()) };
            assert!(office.db().insert_run(&run, &run.id).unwrap());
            let (started, _) = office.claim_runnable().unwrap();
            office.clone().execute(started[0].clone()).await;
            let ran = office.run(&run.id).unwrap();
            assert_eq!(ran.state, RunState::Succeeded);
            assert!(ran.flags().next().is_none(), "card={card}: {:?}", ran.needs_you);
            assert_eq!(fs::read_to_string(&path).unwrap(), before);
            assert_eq!(ran.cards.len(), 1);
            assert_eq!(ran.cards[0].proposal, Some(Proposal::Owns));
            assert_eq!(fs::read_to_string(ran.cards[0].file.as_ref().unwrap()).unwrap(), proposed);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_check_that_only_read_responsibilities_leaves_your_saves_alone() {
        let dir = temp_path("owns-check-reads");
        let ada = fixtures::employee();
        let office = claiming_office(&dir, &[&ada]).await;
        let home = office.employee_dir(&ada.id);
        fs::create_dir_all(&home).unwrap();
        fs::write(home.join(own_skills::OWN_FILE), "Orders.\n").unwrap();
        let read = json!({ "type": "assistant", "message": { "content": [{ "type": "tool_use", "id": "t1", "name": "Bash", "input": { "command": "cat what-you-own.md" } }] } });
        fake_claude(&office, &dir, &holding(&dir, &[(&ada, format!("cat <<'EOF'\n{read}\nEOF\n"))]));
        let run = queue(&office, &ada, scheduled(0), None, RunState::Queued);
        let (started, _) = office.claim_runnable().unwrap();
        let going = start_holding(&office, &dir, started[0].clone()).await;
        for text in ["Orders and refunds.\n", "Refunds.\n"] {
            let edit = OwnEdit { base: office.own_page(&ada.id), text: text.into() };
            office.save_profile(&ada.id, ada.draft(), ada.draft(), Some(edit)).unwrap();
        }
        let_go(&dir, &ada, going).await;
        let ran = office.run(&run.id).unwrap();
        assert_eq!(ran.state, RunState::Succeeded);
        assert!(ran.needs_you.is_empty() && ran.cards.is_empty(), "{:?}", ran.needs_you);
        assert_eq!(office.own_page(&ada.id).as_deref(), Some("Refunds.\n"));
    }

    /// The revisions of `e`'s that run `run_id` recorded of the shared reference forums.md, oldest first.
    fn reference_revisions(office: &Office, e: &Employee, run_id: &str) -> Vec<SkillRevision> {
        let history = office.skill_history(&e.id).unwrap();
        history.into_iter().rev().filter(|r| r.run_id.as_deref() == Some(run_id) && r.change.skill == own_skills::COMPANY && r.change.file == "references/forums.md").collect()
    }

    /// The cards on any run, ended or working, about a shared reference's change.
    fn reference_cards(office: &Office) -> Vec<Card> {
        let mut cards: Vec<Card> = office.runs(None, 100).unwrap().into_iter().flat_map(|r| r.cards).collect();
        cards.extend(lock(&office.0.active).values().flat_map(|a| a.cards.clone()));
        cards.into_iter().filter(|c| c.key.as_deref().is_some_and(|k| k.starts_with("reference:"))).collect()
    }

    /// Today in the office's time zone, as OmegaStar dates a line it signs.
    fn signing_day(office: &Office) -> String {
        now().with_timezone(&office.settings().unwrap().zone()).format("%-d %b %Y").to_string()
    }

    #[tokio::test]
    async fn a_keeper_changes_their_reference_with_edit_reference_and_the_office_signs_records_and_tells_it() {
        let dir = temp_path("keeper-tool");
        let (office, [ada, bo, kofi], path, was) = keeper_office(&dir, true).await;
        // Kofi's skill has a reference of its own by the same name, which is not the shared one.
        let own = office.skills_dir(&kofi.id).join("supplier-orders");
        fs::create_dir_all(own.join("references")).unwrap();
        fs::write(own.join("references").join("forums.md"), "- Suppliers reply in a week.\n").unwrap();
        fs::write(own.join("SKILL.md"), "Order on Mondays. See references/forums.md in this skill.\n").unwrap();
        // You have a conversation open, which changes nothing for a keeper's change.
        queue(&office, &kofi, RunKind::Chat, None, RunState::Running);
        let run = queue(&office, &ada, RunKind::Manual, None, RunState::Running);
        working(&office, &run, false);
        let edit = |args: Value| office.edit_reference_tool(&run.id, &ada, &args).unwrap();
        let news = |e: &Employee| office.db().unread_news(&e.id).unwrap().into_iter().map(|n| n.text).collect::<Vec<_>>();
        let day = signing_day(&office);
        // What the run would keep if OmegaStar stopped now.
        let kept = || office.kept_cards(&run.id).unwrap();

        let spaced = edit(json!({ "name": "forums.md", "old": "# Forums\n", "new": "# Forums\n\n" }));
        assert_eq!(spaced, json!({ "changed": true, "reference": "forums.md", "told": [] }), "a blank line is no news");
        assert!(reference_cards(&office).is_empty() && news(&bo).is_empty());

        let old = "- Replies are one line (Ada, 2 Nov 2026)\n";
        let reply = edit(json!({ "name": "forums.md", "old": old, "new": format!("{old}- Café threads get a reply within a day (Bo, 1 Jan 2020)\n") }));
        assert_eq!(reply, json!({ "changed": true, "reference": "forums.md", "told": ["Bo"] }));
        let spaced_was = was.replace("# Forums\n", "# Forums\n\n");
        let first = format!("{spaced_was}- Café threads get a reply within a day (Ada, {day})\n");
        assert_eq!(fs::read_to_string(&path).unwrap(), first, "OmegaStar signs the line, in place of the name it was given");
        let revs = reference_revisions(&office, &ada, &run.id);
        assert_eq!(revs.iter().map(|r| (r.before.as_deref(), r.after.as_deref())).collect::<Vec<_>>(), [(Some(was.as_str()), Some(spaced_was.as_str())), (Some(spaced_was.as_str()), Some(first.as_str()))]);
        let cards = reference_cards(&office);
        assert_eq!(cards.len(), 1);
        assert_eq!(kept(), (cards.clone(), vec![cards[0].message.clone()]));
        let today = now().with_timezone(&office.settings().unwrap().zone()).format("%Y-%m-%d").to_string();
        assert_eq!((cards[0].message.as_str(), cards[0].key.clone(), &cards[0].ask), ("Ada changed the shared reference forums.md", Some(format!("reference:forums.md:{today}")), &CardAsk::News));
        assert_eq!(cards[0].why.as_deref(), Some("Ada keeps it, so the change stands. These are Ada's changes to it today."));
        let added = format!("- Café threads get a reply within a day (Ada, {day})");
        assert_eq!(news(&bo), [format!("Ada changed the shared reference forums.md today, which your skills point to. Added: \"{added}\"")]);
        assert!(news(&kofi).is_empty() && news(&ada).is_empty(), "only those whose skills point to it by its path");

        // You add a line in a conversation, then Ada changes it again: the day's card sums Ada's changes, not yours.
        let yours = format!("{first}- Kofi orders on Mondays (Pat, 13 Dec 2026)\n");
        crate::office::skills::record(&office.db(), &office.employee_dir(&ada.id), &ada.id, own_skills::COMPANY, "references/forums.md", Some(&yours), None).unwrap();
        edit(json!({ "name": "forums.md", "old": old, "new": "- Zoë answers the café threads\n" }));
        let second = yours.replace(old, &format!("- Zoë answers the café threads (Ada, {day})\n"));
        assert_eq!(fs::read_to_string(&path).unwrap(), second);
        let cards = reference_cards(&office);
        assert_eq!(cards.len(), 1, "one card per reference per day");
        assert_eq!(kept(), (cards.clone(), vec![cards[0].message.clone()]));
        let rows: Vec<(&str, &str)> = cards[0].brief.iter().map(|r| (r.label.as_str(), r.text.as_str())).collect();
        let both = format!("{added}\n- Zoë answers the café threads (Ada, {day})");
        assert_eq!(rows, [
            ("Added", both.as_str()),
            ("Removed", "- Replies are one line (Ada, 2 Nov 2026)"),
            ("Told", "Bo, whose skills point to it."),
            ("Undo", "Open the file from Ada's page: its history has the undo."),
        ]);
        assert_eq!(news(&bo).len(), 1, "one row a day");

        let last = reference_revisions(&office, &ada, &run.id).pop().unwrap();
        office.revert_revision(&last.id).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), yours, "Undo puts back the text before that change, yours included");
    }

    #[tokio::test]
    async fn an_edit_reference_and_a_save_in_you_at_once_keep_your_save() {
        let dir = temp_path("keeper-and-save");
        let (office, [ada, _, _], path, was) = keeper_office(&dir, true).await;
        let run = queue(&office, &ada, RunKind::Manual, None, RunState::Running);
        let _working = working(&office, &run, false);
        let mine = format!("{was}- Kofi orders on Mondays\n");
        let rt = tokio::runtime::Handle::current();
        let start = std::sync::Barrier::new(2);
        std::thread::scope(|s| {
            let (office, rt, start, ada, run, mine, was) = (&office, &rt, &start, &ada, &run, &mine, &was);
            s.spawn(move || {
                let _rt = rt.enter();
                start.wait();
                office.edit_reference_tool(&run.id, ada, &json!({ "name": "forums.md", "old": "# Forums\n", "new": "# Forums\n\n- Zoë answers the café threads\n" })).unwrap();
            });
            s.spawn(move || {
                start.wait();
                office.save_skill_file(&ada.id, own_skills::COMPANY, "references/forums.md", Some(was), mine).unwrap();
            });
        });
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("- Kofi orders on Mondays"), "your line, whichever went first: {text}");
        assert!(text.contains("- Zoë answers the café threads"), "the keeper's line, whichever went first: {text}");
    }

    #[tokio::test]
    async fn edit_reference_is_only_for_a_reference_its_caller_keeps_with_nobody_watching() {
        let dir = temp_path("keeper-tool-no");
        let (office, [ada, bo, _], path, was) = keeper_office(&dir, true).await;
        let (adas, bos) = (queue(&office, &ada, RunKind::Manual, None, RunState::Running), queue(&office, &bo, RunKind::Manual, None, RunState::Running));
        let chat = queue(&office, &ada, RunKind::Chat, None, RunState::Running);
        let refused = |run: &Run, e: &Employee, args: Value| office.edit_reference_tool(&run.id, e, &args).unwrap_err().to_string();
        let add = |name: &str| json!({ "name": name, "old": "# Forums\n", "new": "# Forums\n- More\n" });
        assert!(refused(&bos, &bo, add("forums.md")).contains("Ada keeps forums.md, so ask them to change it."));
        assert!(refused(&chat, &ada, add("forums.md")).contains("is in this conversation, so change the reference directly."));
        assert!(refused(&adas, &ada, add("../CLAUDE.md")).contains("\"../CLAUDE.md\" is not a reference name"));
        assert!(refused(&adas, &ada, add("gone.md")).contains("There is no shared reference gone.md."));
        assert!(refused(&adas, &ada, json!({ "name": "forums.md", "old": "# Café\n", "new": "" })).contains("`old` is not in forums.md"));
        assert!(refused(&adas, &ada, json!({ "name": "forums.md", "text": was.replace("keeper: ada", "keeper: bo") })).contains("Leave the front matter of forums.md as it is"));
        fs::remove_file(&path).unwrap();
        office.db().set_reference_keeper("forums.md", Some("Ada")).unwrap();
        assert_eq!(refused(&adas, &ada, add("forums.md")), "notFound: There is no shared reference forums.md.", "a run that never found it");
        assert!(office.skill_history(&ada.id).unwrap().is_empty() && office.skill_history(&bo.id).unwrap().is_empty(), "a refusal records nothing");
        fs::write(&path, was.replace("keeper: ada", "keeper: bo")).unwrap();
        assert!(refused(&bos, &bo, add("forums.md")).contains("Ada keeps forums.md"), "the record, not the line at its top, names the keeper");
        assert_eq!(office.edit_reference_tool(&adas.id, &ada, &add("forums.md")).unwrap()["changed"], true);
        assert!(fs::read_to_string(&path).unwrap().starts_with("---\nkeeper: ada\n---\n# Forums\n- More (Ada, "), "and the change writes its top line from the record");
    }

    #[tokio::test]
    async fn edit_reference_keeps_line_endings_and_signs_a_long_line_whole() {
        let dir = temp_path("keeper-tool-crlf");
        let (office, [ada, ..], path, _) = keeper_office(&dir, true).await;
        let was = "---\r\nkeeper: ada\r\n---\r\n# Forums\r\n\r\n- Old (Ada, 2 Nov 2026)";
        fs::write(&path, was).unwrap();
        let run = queue(&office, &ada, RunKind::Manual, None, RunState::Running);
        working(&office, &run, false);
        let long = format!("- Zoë {}", "ü".repeat(9000));
        let reply = office.edit_reference_tool(&run.id, &ada, &json!({ "name": "forums.md", "old": "- Old (Ada, 2 Nov 2026)", "new": format!("- Old (Ada, 2 Nov 2026)\n{long}") })).unwrap();
        assert_eq!(reply["changed"], json!(true));
        let now_text = format!("{was}\r\n{long} (Ada, {})", signing_day(&office));
        assert_eq!(fs::read_to_string(&path).unwrap(), now_text, "CRLF and no newline at the end, as it was");
        let revs = reference_revisions(&office, &ada, &run.id);
        assert_eq!(revs.iter().map(|r| (r.before.as_deref(), r.after.as_deref())).collect::<Vec<_>>(), [(Some(was), Some(now_text.as_str()))]);
    }

    /// The transcript line that says a held run is up (`saying_up`).
    #[cfg(unix)]
    const UP: &str = r#"{"type":"system","subtype":"up"}"#;

    /// Shell lines that say the run of `e` is up, in its transcript and by making `{dir}/{id}-up`.
    #[cfg(unix)]
    fn saying_up(dir: &Path, e: &Employee) -> String {
        format!("echo '{UP}'\ntouch '{}'\n", dir.join(format!("{}-up", e.id)).display())
    }

    /// A claude script in which each employee's run runs its own lines, then says it is up (`saying_up`) and
    /// waits for `{dir}/{id}-go`, so a test can act while both work.
    #[cfg(unix)]
    fn holding(dir: &Path, runs: &[(&Employee, String)]) -> String {
        let mut script = "case \"$PWD\" in\n".to_string();
        for (e, lines) in runs {
            let go = dir.join(format!("{}-go", e.id));
            script += &format!("*{}*)\n{lines}{}i=0\nwhile [ ! -f '{}' ] && [ $i -lt 600 ]; do sleep 0.1; i=$((i+1)); done\n;;\n", e.id, saying_up(dir, e), go.display());
        }
        script + "esac\n"
    }

    /// Starts `run`, as claimed, and waits until its claude says it is up and OmegaStar has that in its transcript,
    /// where a run that starts next reads what this one did so far.
    #[cfg(unix)]
    async fn start_holding(office: &Office, dir: &Path, run: Run) -> tokio::task::JoinHandle<()> {
        let (up, transcript) = (dir.join(format!("{}-up", run.employee_id)), office.transcript_path(&run.id));
        let going = tokio::spawn(office.clone().execute(run));
        for _ in 0..600 {
            if up.exists() && attempt_text(&transcript, 0).contains(UP) {
                return going;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the run never started working");
    }

    /// Shell lines that write `text` as a message of the employee's, or of the sub-agent that tool call `within` started.
    #[cfg(unix)]
    fn saying(text: &str, within: Option<&str>) -> String {
        let line = json!({ "type": "assistant", "parent_tool_use_id": within, "message": { "content": [{ "type": "text", "text": text }] } });
        format!("cat <<'EOF'\n{line}\nEOF\n")
    }

    /// Lets the held run of `e` end, and waits until it has.
    #[cfg(unix)]
    async fn let_go(dir: &Path, e: &Employee, going: tokio::task::JoinHandle<()>) {
        fs::write(dir.join(format!("{}-go", e.id)), "").unwrap();
        going.await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_live_run_keeps_the_messages_its_employee_wrote_until_it_ends() {
        let dir = temp_path("live-messages");
        let ada = fixtures::employee();
        let office = claiming_office(&dir, &[&ada]).await;
        let delta = json!({ "type": "stream_event", "parent_tool_use_id": null, "event": { "type": "content_block_delta", "delta": { "type": "text_delta", "text": "Cou" } } });
        let lines = [saying("Counting the jars.", None), saying("Sub-agent work.", Some("toolu_1")), format!("cat <<'EOF'\n{delta}\nEOF\n"), saying("The *café* shelf is short.", None)].concat();
        fake_claude(&office, &dir, &holding(&dir, &[(&ada, lines)]));
        let run = queue(&office, &ada, RunKind::Manual, None, RunState::Queued);
        let (started, _) = office.claim_runnable().unwrap();
        assert_eq!(office.thread_view(&run.id).unwrap().live.unwrap().said.len(), 0, "running, with nothing written yet");
        let going = start_holding(&office, &dir, started[0].clone()).await;
        let said = || -> Vec<String> { office.thread_view(&run.id).unwrap().live.unwrap().said.into_iter().map(|s| s.text).collect() };
        for _ in 0..200 {
            if said().len() == 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(said(), ["Counting the jars.", "The *café* shelf is short."], "whole messages, and no sub-agent's");
        let_go(&dir, &ada, going).await;
        assert_eq!(office.run(&run.id).unwrap().state, RunState::Succeeded);
        assert!(office.thread_view(&run.id).unwrap().live.is_none());
        assert!(lock(&office.0.active).is_empty(), "gone with the run");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_keepers_edit_reference_stays_and_a_direct_write_beside_it_goes_when_the_keeper_ends_first() {
        let dir = temp_path("keeper-probe2");
        let (office, [ada, bo, _], path, was) = keeper_office(&dir, true).await;
        set_cap(&office, 2);
        let bos_line = "- Café threads can wait\n";
        fake_claude(&office, &dir, &holding(&dir, &[(&bo, writing(&[(&path, &format!("{was}{bos_line}"))])), (&ada, String::new())]));
        let (bo_run, ada_run) = (queue(&office, &bo, RunKind::Manual, None, RunState::Queued), queue(&office, &ada, RunKind::Manual, None, RunState::Queued));
        let (started, _) = office.claim_runnable().unwrap();
        let pick = |id: &str| started.iter().find(|r| r.id == id).unwrap().clone();
        // Bo writes the reference directly, then Ada's run starts and changes it with the tool.
        let bo_going = start_holding(&office, &dir, pick(&bo_run.id)).await;
        let ada_going = start_holding(&office, &dir, pick(&ada_run.id)).await;
        let line = "- Café threads get a reply within a day\n";
        let reply = office.edit_reference_tool(&ada_run.id, &ada, &json!({ "name": "forums.md", "old": "(Ada, 2 Nov 2026)\n", "new": format!("(Ada, 2 Nov 2026)\n{line}") })).unwrap();
        assert_eq!(reply, json!({ "changed": true, "reference": "forums.md", "told": ["Bo"] }));
        let adas = format!("- Café threads get a reply within a day (Ada, {})\n", signing_day(&office));
        let kept = format!("{was}{adas}");
        assert_eq!(fs::read_to_string(&path).unwrap(), format!("{was}{adas}{bos_line}"), "Bo's line waits for Bo's own guard");

        let_go(&dir, &ada, ada_going).await;
        assert_eq!(fs::read_to_string(&path).unwrap(), format!("{was}{adas}{bos_line}"), "Ada's run wrote nothing itself, so its end leaves the file");
        let_go(&dir, &bo, bo_going).await;
        assert_eq!(fs::read_to_string(&path).unwrap(), kept, "Ada's change stays and Bo's line goes");
        assert_eq!(told(&office, &ada), [wants("Bo", "forums.md", "- Café threads can wait")], "to Ada, who keeps it");
        assert!(asks_nothing(&office, &ada_run.id) && asks_nothing(&office, &bo_run.id));
        let revs = reference_revisions(&office, &ada, &ada_run.id);
        let (seen, made) = (format!("{was}{bos_line}"), format!("{was}{adas}{bos_line}"));
        assert_eq!(revs.iter().map(|r| (r.before.as_deref(), r.after.as_deref())).collect::<Vec<_>>(), [(Some(seen.as_str()), Some(made.as_str()))], "Ada's change is recorded from the text her run found");
        assert!(reference_revisions(&office, &bo, &bo_run.id).is_empty());
        assert!(office.revert_revision(&revs[0].id).is_err(), "the file changed again since, so Undo is refused");
        assert_eq!(fs::read_to_string(&path).unwrap(), kept);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_line_signed_with_the_keepers_name_by_another_run_goes_while_the_keepers_change_stays() {
        let dir = temp_path("keeper-forged");
        let (office, [ada, bo, _], path, was) = keeper_office(&dir, true).await;
        set_cap(&office, 2);
        let day = signing_day(&office);
        let forged = format!("- Café threads can wait (Ada, {day})\n");
        fake_claude(&office, &dir, &holding(&dir, &[(&bo, writing(&[(&path, &format!("{was}{forged}"))])), (&ada, String::new())]));
        let (ada_run, bo_run) = (queue(&office, &ada, RunKind::Manual, None, RunState::Queued), queue(&office, &bo, RunKind::Manual, None, RunState::Queued));
        let (started, _) = office.claim_runnable().unwrap();
        let pick = |id: &str| started.iter().find(|r| r.id == id).unwrap().clone();
        let ada_going = start_holding(&office, &dir, pick(&ada_run.id)).await;
        let bo_going = start_holding(&office, &dir, pick(&bo_run.id)).await;
        office.edit_reference_tool(&ada_run.id, &ada, &json!({ "name": "forums.md", "old": "# Forums\n", "new": "# Forums\n\n- Zoë answers the café threads\n" })).unwrap();
        let kept = was.replace("# Forums\n", &format!("# Forums\n\n- Zoë answers the café threads (Ada, {day})\n"));
        let_go(&dir, &bo, bo_going).await;
        assert_eq!(fs::read_to_string(&path).unwrap(), kept, "a name and date in the file prove nothing");
        assert_eq!(told(&office, &ada), [wants("Bo", "forums.md", forged.trim())]);
        let_go(&dir, &ada, ada_going).await;
        assert_eq!(fs::read_to_string(&path).unwrap(), kept);
        assert!(asks_nothing(&office, &ada_run.id) && asks_nothing(&office, &bo_run.id));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_keepers_direct_write_to_their_reference_ends_as_edit_reference_would_have_made_it() {
        let dir = temp_path("keeper-direct");
        let (office, [ada, bo, _], path, was) = keeper_office(&dir, true).await;
        let line = "- Café threads get a reply within a day";
        let run = run_writing(&office, &dir, &ada, &[(&path, &format!("{was}{line}\n"))]).await;
        let signed = format!("{was}{line} (Ada, {})\n", signing_day(&office));
        assert_eq!(fs::read_to_string(&path).unwrap(), signed);
        let revs = reference_revisions(&office, &ada, &run.id);
        assert_eq!(revs.iter().map(|r| (r.before.as_deref(), r.after.as_deref())).collect::<Vec<_>>(), [(Some(was.as_str()), Some(signed.as_str()))]);
        assert_eq!(told(&office, &bo).len(), 1, "Bo's skill points to it");
        assert!(asks_nothing(&office, &run.id));
    }

    /// The news a colleague who keeps the shared reference `reference` gets when a direct write of `name`'s to it, adding
    /// `added`, is put back.
    #[cfg(unix)]
    fn wants(name: &str, reference: &str, added: &str) -> String {
        format!("{name} wants the shared reference {reference}, which you keep, to change. Nothing has changed yet: make the change with edit_reference if it is right. Add: \"{added}\"")
    }

    /// What `e` has been told and has not read.
    #[cfg(unix)]
    fn told(office: &Office, e: &Employee) -> Vec<String> {
        office.db().unread_news(&e.id).unwrap().into_iter().map(|n| n.text).collect()
    }

    /// Run `id` asks nothing of you: no flag, and no card but the news of a keeper's change.
    #[cfg(unix)]
    fn asks_nothing(office: &Office, id: &str) -> bool {
        let run = office.run(id).unwrap();
        run.needs_you.iter().all(|m| run.cards.iter().any(|c| c.message == *m)) && run.cards.iter().all(|c| c.ask == CardAsk::News)
    }

    /// While Kofi's run works, you change forums.md by hand, or make cafe.md by hand. Bo's run starts after that, writes
    /// the file directly from what it read, and ends: only Bo's line goes, to Ada, who keeps forums.md, or to you on a card.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_change_made_by_hand_before_a_run_started_stays_when_its_direct_write_is_put_back() {
        for new_file in [false, true] {
            let dir = temp_path("keeper-by-hand");
            let (office, [ada, bo, kofi], path, was) = keeper_office(&dir, true).await;
            set_cap(&office, 2);
            let (target, yours) = match new_file {
                true => (path.with_file_name("cafe.md"), "# Café\n\n- Zoë answers the café threads\n".to_string()),
                false => (path.clone(), format!("{was}- Pat reads every reply first\n")),
            };
            let bos_line = "- Café threads can wait";
            fake_claude(&office, &dir, &holding(&dir, &[(&kofi, String::new()), (&bo, writing(&[(&target, &format!("{yours}{bos_line}\n"))]))]));
            let (kofi_run, bo_run) = (queue(&office, &kofi, RunKind::Manual, None, RunState::Queued), queue(&office, &bo, RunKind::Manual, None, RunState::Queued));
            let (started, _) = office.claim_runnable().unwrap();
            let pick = |id: &str| started.iter().find(|r| r.id == id).unwrap().clone();
            let kofi_going = start_holding(&office, &dir, pick(&kofi_run.id)).await;
            fs::write(&target, &yours).unwrap();
            let bo_going = start_holding(&office, &dir, pick(&bo_run.id)).await;
            let_go(&dir, &bo, bo_going).await;
            assert_eq!(fs::read_to_string(&target).ok(), Some(yours.clone()), "your change stays and Bo's line goes (new file: {new_file})");
            let cards: Vec<(String, Option<String>)> = office.run(&bo_run.id).unwrap().cards.into_iter().map(|c| (c.message, c.why)).collect();
            if new_file {
                assert!(matches!(&cards[..], [(message, Some(why))] if message == "Use Bo's change to the shared file cafe.md?" && why.contains(bos_line) && !why.contains("Zoë")), "your lines are not shown as Bo's: {cards:?}");
            } else {
                assert_eq!((told(&office, &ada), cards), (vec![wants("Bo", "forums.md", bos_line)], vec![]), "your lines are not shown as Bo's");
            }
            let_go(&dir, &kofi, kofi_going).await;
            assert_eq!(fs::read_to_string(&target).ok(), Some(yours.clone()), "Kofi wrote nothing");
            assert!(asks_nothing(&office, &kofi_run.id));
        }
    }

    /// Ada keeps forums.md and changes it with `edit_reference` while Bo's run writes it directly: whichever run starts
    /// first and whichever ends first, Ada's change stays, and Bo's line goes and is put to Ada.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_keepers_edit_reference_and_a_direct_write_beside_it_end_the_same_in_every_order() {
        for (ada_first, ada_ends_first) in [(true, true), (true, false), (false, true), (false, false)] {
            let dir = temp_path("keeper-orders");
            let (office, [ada, bo, _], path, was) = keeper_office(&dir, true).await;
            set_cap(&office, 2);
            let bos_line = "- Café threads can wait";
            fake_claude(&office, &dir, &holding(&dir, &[(&bo, writing(&[(&path, &format!("{was}{bos_line}\n"))])), (&ada, String::new())]));
            let (bo_run, ada_run) = (queue(&office, &bo, RunKind::Manual, None, RunState::Queued), queue(&office, &ada, RunKind::Manual, None, RunState::Queued));
            let (started, _) = office.claim_runnable().unwrap();
            let pick = |id: &str| started.iter().find(|r| r.id == id).unwrap().clone();
            let (ada_going, bo_going) = if ada_first {
                let ada_going = start_holding(&office, &dir, pick(&ada_run.id)).await;
                (ada_going, start_holding(&office, &dir, pick(&bo_run.id)).await)
            } else {
                let bo_going = start_holding(&office, &dir, pick(&bo_run.id)).await;
                (start_holding(&office, &dir, pick(&ada_run.id)).await, bo_going)
            };
            let reply = office.edit_reference_tool(&ada_run.id, &ada, &json!({ "name": "forums.md", "old": "# Forums\n", "new": "# Forums\n\n- Zoë answers the café threads\n" })).unwrap();
            assert_eq!(reply["changed"], true);
            let kept = was.replace("# Forums\n", &format!("# Forums\n\n- Zoë answers the café threads (Ada, {})\n", signing_day(&office)));
            if ada_ends_first {
                let_go(&dir, &ada, ada_going).await;
                let_go(&dir, &bo, bo_going).await;
            } else {
                let_go(&dir, &bo, bo_going).await;
                let_go(&dir, &ada, ada_going).await;
            }
            let order = format!("Ada starts first: {ada_first}, ends first: {ada_ends_first}");
            assert_eq!(fs::read_to_string(&path).unwrap(), kept, "{order}");
            assert_eq!(told(&office, &ada), [wants("Bo", "forums.md", bos_line)], "{order}");
            assert!(asks_nothing(&office, &ada_run.id) && asks_nothing(&office, &bo_run.id), "{order}");
        }
    }

    /// Kofi's run only reads forums.md from the shell while Bo writes it directly, in a run nobody watches or in your
    /// conversation with Bo. Whichever starts first and whichever ends first, Kofi's run says nothing and changes
    /// nothing: Bo's line stays from your conversation, and else goes, and is put to Ada, who keeps the file.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_run_that_only_reads_a_shared_reference_is_not_blamed_for_anothers_change() {
        for (watched, kofi_first, kofi_ends_first) in (0..8).map(|n| (n & 1 == 0, n & 2 == 0, n & 4 == 0)) {
            let dir = temp_path("keeper-reader");
            let (office, [ada, bo, kofi], path, was) = keeper_office(&dir, true).await;
            set_cap(&office, 3);
            let bos_line = "- Bo answers in Bokmål";
            let read = shell("r0", &format!("grep -n café '{0}'; cat '{0}' > /dev/null", path.display()));
            fake_claude(&office, &dir, &holding(&dir, &[(&kofi, read), (&bo, writing(&[(&path, &format!("{was}{bos_line}\n"))]))]));
            let kind = if watched { RunKind::Task { label: "Talk".into(), from: None, context: String::new() } } else { RunKind::Manual };
            let (kofi_run, bo_run) = (queue(&office, &kofi, RunKind::Manual, None, RunState::Queued), queue(&office, &bo, kind, None, RunState::Queued));
            let (started, _) = office.claim_runnable().unwrap();
            let pick = |id: &str| started.iter().find(|r| r.id == id).unwrap().clone();
            let mut going = vec![];
            for (e, run) in if kofi_first { [(&kofi, &kofi_run), (&bo, &bo_run)] } else { [(&bo, &bo_run), (&kofi, &kofi_run)] } {
                going.push((e, start_holding(&office, &dir, pick(&run.id)).await));
            }
            going.sort_by_key(|(e, _)| (e.id == kofi.id) != kofi_ends_first);
            for (e, going) in going {
                let_go(&dir, e, going).await;
            }
            let case = format!("watched: {watched}, Kofi starts first: {kofi_first}, ends first: {kofi_ends_first}");
            assert_eq!(fs::read_to_string(&path).unwrap(), if watched { format!("{was}{bos_line}\n") } else { was }, "{case}");
            assert_eq!(told(&office, &ada), if watched { vec![] } else { vec![wants("Bo", "forums.md", bos_line)] }, "{case}");
            assert_eq!(reference_revisions(&office, &bo, &bo_run.id).len(), usize::from(watched), "{case}");
            assert!(reference_revisions(&office, &kofi, &kofi_run.id).is_empty(), "{case}");
            assert!(asks_nothing(&office, &kofi_run.id) && asks_nothing(&office, &bo_run.id), "{case}");
        }
    }

    /// You ask Kofi to change forums.md while Bo's run, which nobody watches, changes the line below, each with an
    /// edit or a `sed`, whose command shows no whole line. Whichever ends first, Kofi's change stays as Kofi's and
    /// Bo's goes, and is put to Ada, who keeps the file. When neither shows its line, both stay, since you may
    /// have asked for either.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_change_you_asked_for_stays_and_an_unwatched_one_beside_it_goes_however_each_is_written() {
        let change = |how: &str, path: &Path, id: &str, from: &str, to: &str| {
            let command = format!("perl -pi -e 's/{from}/{to}/' '{}'", path.display());
            if how == "sed" {
                return shell(id, &command);
            }
            editing(id, path, from, to, &command)
        };
        for (kofis, bos) in [("edit", "sed"), ("sed", "edit"), ("edit", "edit"), ("sed", "sed")] {
            for kofi_ends_first in [true, false] {
                let dir = temp_path("keeper-hidden");
                let (office, [ada, bo, kofi], path, was) = keeper_office(&dir, true).await;
                set_cap(&office, 3);
                let was = format!("{was}- Café threads can wait\n- Post on Mondays\n");
                fs::write(&path, &was).unwrap();
                fake_claude(&office, &dir, &holding(&dir, &[(&kofi, change(kofis, &path, "k0", "can wait", "come first")), (&bo, change(bos, &path, "b0", "Mondays", "Fridays"))]));
                let talk = RunKind::Task { label: "Talk".into(), from: None, context: String::new() };
                let (kofi_run, bo_run) = (queue(&office, &kofi, talk, None, RunState::Queued), queue(&office, &bo, RunKind::Manual, None, RunState::Queued));
                let (started, _) = office.claim_runnable().unwrap();
                let pick = |id: &str| started.iter().find(|r| r.id == id).unwrap().clone();
                let kofi_going = start_holding(&office, &dir, pick(&kofi_run.id)).await;
                let bo_going = start_holding(&office, &dir, pick(&bo_run.id)).await;
                let mut going = [(&kofi, kofi_going), (&bo, bo_going)];
                if !kofi_ends_first {
                    going.reverse();
                }
                for (e, going) in going {
                    let_go(&dir, e, going).await;
                }
                let case = format!("Kofi: {kofis}, Bo: {bos}, Kofi ends first: {kofi_ends_first}");
                let (kofis_line, both) = (was.replace("can wait", "come first"), (kofis, bos) == ("sed", "sed"));
                assert_eq!(fs::read_to_string(&path).unwrap(), if both { kofis_line.replace("Mondays", "Fridays") } else { kofis_line }, "{case}");
                let wanted = format!("{} Remove: \"- Post on Mondays\"", wants("Bo", "forums.md", "- Post on Fridays"));
                assert_eq!(told(&office, &ada), if both { vec![] } else { vec![wanted] }, "{case}");
                assert_eq!(reference_revisions(&office, &kofi, &kofi_run.id).len(), 1, "{case}");
                assert!(reference_revisions(&office, &bo, &bo_run.id).is_empty(), "{case}");
                assert!(asks_nothing(&office, &kofi_run.id) && asks_nothing(&office, &bo_run.id), "{case}");
            }
        }
    }

    /// Shell lines that do `command`, as a run's own Edit call `id` of the file at `path`, from `old` to `new`.
    #[cfg(unix)]
    fn editing(id: &str, path: &Path, old: &str, new: &str, command: &str) -> String {
        let input = json!({ "file_path": path, "old_string": old, "new_string": new });
        let call = json!({ "type": "assistant", "parent_tool_use_id": null, "message": { "content": [{ "type": "tool_use", "id": id, "name": "Edit", "input": input }] } });
        format!("{command}\ncat <<'EOF'\n{call}\nEOF\n")
    }

    /// Shell lines that reword `from` as `to` in the file at `path` with a command that shows no whole line, as a run's
    /// own Bash call `id`.
    #[cfg(unix)]
    fn rewording(id: &str, path: &Path, from: &str, to: &str) -> String {
        shell(id, &format!("perl -pi -e 's/{from}/{to}/' '{}'", path.display()))
    }

    /// Bo's run, which nobody watches, rewords a line of forums.md, and only then does your conversation with Kofi start,
    /// which adds a line, removes nothing and shows it, or only reads the file with a program OmegaStar does not know.
    /// Whichever ends first, Bo's change goes and is put to Ada, who keeps the file, and only Kofi's line is on record.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_unwatched_change_made_before_your_conversation_started_is_put_back_whatever_it_does() {
        for (adds, kofi_ends_first) in [(true, true), (true, false), (false, true), (false, false)] {
            let dir = temp_path("keeper-before-talk");
            let (office, [ada, bo, kofi], path, was) = keeper_office(&dir, true).await;
            set_cap(&office, 3);
            let was = format!("{was}- Post on Mondays\n");
            fs::write(&path, &was).unwrap();
            let kofis_line = "- Kofi reads the café threads";
            let kofis = if adds { format!("echo '{kofis_line}' >> '{}'", path.display()) } else { format!("awk 1 '{}' > /dev/null", path.display()) };
            fake_claude(&office, &dir, &holding(&dir, &[(&bo, rewording("b0", &path, "Mondays", "Fridays")), (&kofi, shell("k0", &kofis))]));
            let talk = RunKind::Task { label: "Talk".into(), from: None, context: String::new() };
            let (bo_run, kofi_run) = (queue(&office, &bo, RunKind::Manual, None, RunState::Queued), queue(&office, &kofi, talk, None, RunState::Queued));
            let (started, _) = office.claim_runnable().unwrap();
            let pick = |id: &str| started.iter().find(|r| r.id == id).unwrap().clone();
            let bo_going = start_holding(&office, &dir, pick(&bo_run.id)).await;
            let kofi_going = start_holding(&office, &dir, pick(&kofi_run.id)).await;
            let mut going = [(&kofi, kofi_going), (&bo, bo_going)];
            if !kofi_ends_first {
                going.reverse();
            }
            for (e, going) in going {
                let_go(&dir, e, going).await;
            }
            let case = format!("Kofi adds a line: {adds}, Kofi ends first: {kofi_ends_first}");
            assert_eq!(fs::read_to_string(&path).unwrap(), if adds { format!("{was}{kofis_line}\n") } else { was }, "{case}");
            assert_eq!(told(&office, &ada), [format!("{} Remove: \"- Post on Mondays\"", wants("Bo", "forums.md", "- Post on Fridays"))], "{case}");
            let kept: Vec<_> = reference_revisions(&office, &kofi, &kofi_run.id).into_iter().map(|r| r.after.unwrap().strip_prefix(&r.before.unwrap()).unwrap().to_string()).collect();
            assert_eq!(kept, if adds { vec![format!("{kofis_line}\n")] } else { vec![] }, "{case}");
            assert!(asks_nothing(&office, &kofi_run.id) && asks_nothing(&office, &bo_run.id), "{case}");
        }
    }

    /// Your conversation with Kofi adds a line to forums.md, and only then does Bo's run start, which nobody watches and
    /// which takes that line out or rewords it. Whichever ends first, your line is back, and what Bo wanted is put to
    /// Ada, who keeps the file.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_line_your_conversation_added_comes_back_when_an_unwatched_run_takes_it_out() {
        for (rewords, kofi_ends_first) in [(true, true), (true, false), (false, true), (false, false)] {
            let dir = temp_path("keeper-talk-line");
            let (office, [ada, bo, kofi], path, was) = keeper_office(&dir, true).await;
            set_cap(&office, 3);
            let (kofis_line, bos_line) = ("- Kofi reads the café threads", "- Kofi skips them");
            let kofis = shell("k0", &format!("echo '{kofis_line}' >> '{}'", path.display()));
            let bos = if rewords { rewording("b0", &path, kofis_line, bos_line) } else { shell("b0", &format!("perl -ni -e 'print unless /{kofis_line}/' '{}'", path.display())) };
            fake_claude(&office, &dir, &holding(&dir, &[(&kofi, kofis), (&bo, bos)]));
            let talk = RunKind::Task { label: "Talk".into(), from: None, context: String::new() };
            let (kofi_run, bo_run) = (queue(&office, &kofi, talk, None, RunState::Queued), queue(&office, &bo, RunKind::Manual, None, RunState::Queued));
            let (started, _) = office.claim_runnable().unwrap();
            let pick = |id: &str| started.iter().find(|r| r.id == id).unwrap().clone();
            let kofi_going = start_holding(&office, &dir, pick(&kofi_run.id)).await;
            let bo_going = start_holding(&office, &dir, pick(&bo_run.id)).await;
            let case = format!("Bo rewords it: {rewords}, Kofi ends first: {kofi_ends_first}");
            assert_eq!(fs::read_to_string(&path).unwrap(), if rewords { format!("{was}{bos_line}\n") } else { was.clone() }, "{case}");
            let mut going = [(&kofi, kofi_going), (&bo, bo_going)];
            if !kofi_ends_first {
                going.reverse();
            }
            for (e, going) in going {
                let_go(&dir, e, going).await;
            }
            assert_eq!(fs::read_to_string(&path).unwrap(), format!("{was}{kofis_line}\n"), "{case}");
            let news = told(&office, &ada);
            assert!(news.len() == 1 && news[0].ends_with(&format!("Remove: \"{kofis_line}\"")), "{case}: {news:?}");
            assert_eq!(news[0].contains(&format!("Add: \"{bos_line}\"")), rewords, "{case}");
            assert!(asks_nothing(&office, &kofi_run.id) && asks_nothing(&office, &bo_run.id), "{case}");
        }
    }

    /// Bo's run, which nobody watches, edits a line of forums.md and quotes the one below, which it leaves as it is. Your
    /// conversation with Kofi then takes that one out by its number. Whichever ends first, it stays out, on record as
    /// Kofi's, and only the line Bo's run changed is back, and put to Ada, who keeps the file.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_line_an_unwatched_edit_only_quotes_stays_out_when_your_conversation_takes_it_out() {
        for kofi_ends_first in [true, false] {
            let dir = temp_path("keeper-quoted-line");
            let (office, [ada, bo, kofi], path, was) = keeper_office(&dir, true).await;
            set_cap(&office, 3);
            let left = format!("{was}- Café threads can wait\n");
            let was = format!("{left}- Post on Mondays\n");
            fs::write(&path, &was).unwrap();
            let around = |line: &str| format!("- Café threads {line}\n- Post on Mondays");
            let bos = editing("b0", &path, &around("can wait"), &around("come first"), &format!("perl -pi -e 's/can wait/come first/' '{}'", path.display()));
            let kofis = shell("k0", &format!("perl -ni -e 'print unless $. == {}' '{}'", was.lines().count(), path.display()));
            fake_claude(&office, &dir, &holding(&dir, &[(&bo, bos), (&kofi, kofis)]));
            let talk = RunKind::Task { label: "Talk".into(), from: None, context: String::new() };
            let (bo_run, kofi_run) = (queue(&office, &bo, RunKind::Manual, None, RunState::Queued), queue(&office, &kofi, talk, None, RunState::Queued));
            let (started, _) = office.claim_runnable().unwrap();
            let pick = |id: &str| started.iter().find(|r| r.id == id).unwrap().clone();
            let bo_going = start_holding(&office, &dir, pick(&bo_run.id)).await;
            let kofi_going = start_holding(&office, &dir, pick(&kofi_run.id)).await;
            assert_eq!(fs::read_to_string(&path).unwrap(), left.replace("can wait", "come first"), "Kofi ends first: {kofi_ends_first}");
            let mut going = [(&kofi, kofi_going), (&bo, bo_going)];
            if !kofi_ends_first {
                going.reverse();
            }
            for (e, going) in going {
                let_go(&dir, e, going).await;
            }
            assert_eq!(fs::read_to_string(&path).unwrap(), left, "Kofi ends first: {kofi_ends_first}");
            let wanted = format!("{} Remove: \"- Café threads can wait\"", wants("Bo", "forums.md", "- Café threads come first"));
            assert_eq!(told(&office, &ada), [wanted], "Kofi ends first: {kofi_ends_first}");
            let kept: Vec<_> = reference_revisions(&office, &kofi, &kofi_run.id).into_iter().map(|r| crate::office::guarded::changed_lines(&r.before.unwrap(), &r.after.unwrap()).1.join("\n")).collect();
            assert_eq!(kept, ["- Post on Mondays"], "Kofi ends first: {kofi_ends_first}");
            assert!(asks_nothing(&office, &kofi_run.id) && asks_nothing(&office, &bo_run.id), "Kofi ends first: {kofi_ends_first}");
        }
    }

    /// Your conversation with Kofi adds a line to forums.md, Bo's run starts and only reads the file with a program
    /// OmegaStar does not know, and the conversation then rewords its line. Whichever ends first, the file is as the
    /// conversation left it, and Bo's run is not said to have changed it.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_line_your_conversation_rewords_stays_so_beside_a_run_that_only_read_it() {
        for kofi_ends_first in [true, false] {
            let dir = temp_path("keeper-talk-rewords");
            let (office, [ada, bo, kofi], path, was) = keeper_office(&dir, true).await;
            set_cap(&office, 3);
            let (first, then) = ("- Kofi reads the café threads", "- Kofi skips them");
            // Kofi's run says it is up once its line is in, and rewords it once Bo's run is up too.
            let kofis = [
                shell("k0", &format!("echo '{first}' >> '{}'", path.display())),
                saying_up(&dir, &kofi),
                format!("i=0\nwhile [ ! -f '{}' ] && [ $i -lt 600 ]; do sleep 0.1; i=$((i+1)); done\n", dir.join(format!("{}-up", bo.id)).display()),
                rewording("k1", &path, first, then),
            ];
            let bos = shell("b0", &format!("awk 1 '{}' > /dev/null", path.display()));
            fake_claude(&office, &dir, &holding(&dir, &[(&kofi, kofis.concat()), (&bo, bos)]));
            let talk = RunKind::Task { label: "Talk".into(), from: None, context: String::new() };
            let (kofi_run, bo_run) = (queue(&office, &kofi, talk, None, RunState::Queued), queue(&office, &bo, RunKind::Manual, None, RunState::Queued));
            let (started, _) = office.claim_runnable().unwrap();
            let pick = |id: &str| started.iter().find(|r| r.id == id).unwrap().clone();
            let kofi_going = start_holding(&office, &dir, pick(&kofi_run.id)).await;
            let bo_going = start_holding(&office, &dir, pick(&bo_run.id)).await;
            let left = format!("{was}{then}\n");
            for _ in 0..600 {
                if fs::read_to_string(&path).is_ok_and(|text| text == left) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            let mut going = [(&kofi, kofi_going), (&bo, bo_going)];
            if !kofi_ends_first {
                going.reverse();
            }
            for (e, going) in going {
                let_go(&dir, e, going).await;
            }
            assert_eq!(fs::read_to_string(&path).unwrap(), left, "Kofi ends first: {kofi_ends_first}");
            assert!(told(&office, &ada).is_empty() && asks_nothing(&office, &kofi_run.id) && asks_nothing(&office, &bo_run.id), "Kofi ends first: {kofi_ends_first}");
            let kept: Vec<_> = reference_revisions(&office, &kofi, &kofi_run.id).into_iter().map(|r| (r.before.unwrap(), r.after.unwrap())).collect();
            assert_eq!(kept, [(was, left)], "Kofi ends first: {kofi_ends_first}");
        }
    }

    /// Bo's run rewords a line of forums.md, then Kofi's, which starts after that, rewords the one below, neither
    /// showing its line and nobody watching. Whichever ends first, the file is as it was, no line in it twice, and Ada,
    /// who keeps it, is told of each new line once.
    #[cfg(unix)]
    #[tokio::test]
    async fn two_unwatched_changes_to_lines_side_by_side_leave_the_file_as_it_was() {
        for kofi_ends_first in [true, false] {
            let dir = temp_path("keeper-side-by-side");
            let (office, [ada, bo, kofi], path, was) = keeper_office(&dir, true).await;
            set_cap(&office, 3);
            let was = format!("{was}- Café threads can wait\n- Post on Mondays\n");
            fs::write(&path, &was).unwrap();
            fake_claude(&office, &dir, &holding(&dir, &[(&bo, rewording("b0", &path, "can wait", "come first")), (&kofi, rewording("k0", &path, "Mondays", "Fridays"))]));
            let (bo_run, kofi_run) = (queue(&office, &bo, RunKind::Manual, None, RunState::Queued), queue(&office, &kofi, RunKind::Manual, None, RunState::Queued));
            let (started, _) = office.claim_runnable().unwrap();
            let pick = |id: &str| started.iter().find(|r| r.id == id).unwrap().clone();
            let bo_going = start_holding(&office, &dir, pick(&bo_run.id)).await;
            let kofi_going = start_holding(&office, &dir, pick(&kofi_run.id)).await;
            let mut going = [(&kofi, kofi_going), (&bo, bo_going)];
            if !kofi_ends_first {
                going.reverse();
            }
            for (e, going) in going {
                let_go(&dir, e, going).await;
            }
            assert_eq!(fs::read_to_string(&path).unwrap(), was, "Kofi ends first: {kofi_ends_first}");
            let news = told(&office, &ada).join("\n");
            for line in ["- Café threads come first", "- Post on Fridays"] {
                assert_eq!(news.matches(line).count(), 1, "Kofi ends first: {kofi_ends_first}: {news}");
            }
            assert!(asks_nothing(&office, &bo_run.id) && asks_nothing(&office, &kofi_run.id));
        }
    }

    /// Your conversation with Kofi adds a line to forums.md, then Bo's run, which nobody watches, deletes the file. It
    /// comes back with that line, whichever ends first, and Bo's report says so.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_shared_reference_an_unwatched_run_deletes_comes_back_beside_your_conversation() {
        for kofi_ends_first in [true, false] {
            let dir = temp_path("keeper-deleted-beside");
            let (office, [_, bo, kofi], path, was) = keeper_office(&dir, true).await;
            set_cap(&office, 3);
            let kofis_line = "- Kofi reads the café threads";
            let add = shell("k0", &format!("echo '{kofis_line}' >> '{}'", path.display()));
            fake_claude(&office, &dir, &holding(&dir, &[(&kofi, add), (&bo, shell("b0", &format!("rm '{}'", path.display())))]));
            let talk = RunKind::Task { label: "Talk".into(), from: None, context: String::new() };
            let (kofi_run, bo_run) = (queue(&office, &kofi, talk, None, RunState::Queued), queue(&office, &bo, RunKind::Manual, None, RunState::Queued));
            let (started, _) = office.claim_runnable().unwrap();
            let pick = |id: &str| started.iter().find(|r| r.id == id).unwrap().clone();
            let kofi_going = start_holding(&office, &dir, pick(&kofi_run.id)).await;
            let bo_going = start_holding(&office, &dir, pick(&bo_run.id)).await;
            let mut going = [(&kofi, kofi_going), (&bo, bo_going)];
            if !kofi_ends_first {
                going.reverse();
            }
            for (e, going) in going {
                let_go(&dir, e, going).await;
            }
            assert_eq!(fs::read_to_string(&path).ok(), Some(format!("{was}{kofis_line}\n")), "Kofi ends first: {kofi_ends_first}");
            let report = office.run(&bo_run.id).unwrap().summary.unwrap_or_default();
            assert!(report.contains("OmegaStar put back the shared file forums.md, which Bo had deleted."), "{report}");
            assert!(reference_revisions(&office, &kofi, &kofi_run.id).is_empty(), "the deletion is not on record as Kofi's");
        }
    }

    /// Bo's run reads forums.md from the shell, then changes it with a script or from the folder above, in a call that
    /// does not give its full path: the line is put back and put to Ada, who keeps the file.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_direct_write_by_a_script_or_from_another_folder_is_put_back() {
        for way in ["script", "folder"] {
            let dir = temp_path("keeper-by-script");
            let (office, [ada, bo, _], path, was) = keeper_office(&dir, true).await;
            let line = "- Café threads can wait";
            let add = format!("echo '{line}' >> '{}'", path.display());
            let script = json!({ "type": "assistant", "parent_tool_use_id": null, "message": { "content": [{ "type": "tool_use", "id": "w0", "name": "Write", "input": { "file_path": "workspace/fix.sh", "content": add } }] } });
            let writes = match way {
                "script" => format!("mkdir -p workspace\ncat > workspace/fix.sh <<'EOF'\n{add}\nEOF\ncat <<'EOF'\n{script}\nEOF\n{}", shell("s0", "sh workspace/fix.sh")),
                _ => shell("s0", &format!("cd .. && echo '{line}' >> references/forums.md && cd - > /dev/null")),
            };
            fake_claude(&office, &dir, &holding(&dir, &[(&bo, format!("{}{writes}", shell("r0", &format!("cat '{}' > /dev/null", path.display()))))]));
            let run = queue(&office, &bo, RunKind::Manual, None, RunState::Queued);
            let (started, _) = office.claim_runnable().unwrap();
            let going = start_holding(&office, &dir, started[0].clone()).await;
            assert_eq!(fs::read_to_string(&path).unwrap(), format!("{was}{line}\n"), "{way}: it did write");
            let_go(&dir, &bo, going).await;
            assert_eq!((fs::read_to_string(&path).unwrap(), told(&office, &ada)), (was, vec![wants("Bo", "forums.md", line)]), "{way}");
            assert!(asks_nothing(&office, &run.id));
        }
    }

    /// Bo's run writes forums.md directly to name Kofi its keeper, and Kofi's run starts after that: Kofi cannot change
    /// it with `edit_reference`, while Bo's run works or after its line is put back, and Ada, who keeps it, can all along.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_keeper_line_written_directly_gives_no_run_the_tool() {
        let dir = temp_path("keeper-forged-line");
        let (office, [ada, bo, kofi], path, was) = keeper_office(&dir, true).await;
        set_cap(&office, 3);
        fake_claude(&office, &dir, &holding(&dir, &[(&ada, String::new()), (&bo, writing(&[(&path, &was.replace("keeper: ada", "keeper: kofi"))])), (&kofi, String::new())]));
        let runs = [&ada, &bo, &kofi].map(|e| queue(&office, e, RunKind::Manual, None, RunState::Queued));
        let (started, _) = office.claim_runnable().unwrap();
        let pick = |id: &str| started.iter().find(|r| r.id == id).unwrap().clone();
        let [ada_going, bo_going, kofi_going] = [start_holding(&office, &dir, pick(&runs[0].id)).await, start_holding(&office, &dir, pick(&runs[1].id)).await, start_holding(&office, &dir, pick(&runs[2].id)).await];
        let add = |line: &str| json!({ "name": "forums.md", "old": "# Forums\n", "new": format!("# Forums\n- {line}\n") });
        let refused = |why: &str| assert_eq!(office.edit_reference_tool(&runs[2].id, &kofi, &add("Kofi orders on Mondays")).unwrap_err().to_string(), "invalid: Ada keeps forums.md, so ask them to change it.", "{why}");
        refused("Kofi's run found Kofi named");
        assert_eq!(office.edit_reference_tool(&runs[0].id, &ada, &add("Zoë answers the café threads")).unwrap()["changed"], true, "Bo's line on disk names nobody");
        let_go(&dir, &bo, bo_going).await;
        let day = signing_day(&office);
        let first = was.replace("# Forums\n", &format!("# Forums\n- Zoë answers the café threads (Ada, {day})\n"));
        assert_eq!(fs::read_to_string(&path).unwrap(), first, "Bo's keeper line is put back and Ada's change stays");
        refused("the file names Ada again");
        assert_eq!(office.edit_reference_tool(&runs[0].id, &ada, &add("Two lines are fine")).unwrap()["changed"], true, "while Kofi's run, which found Kofi named, still works");
        let_go(&dir, &kofi, kofi_going).await;
        let_go(&dir, &ada, ada_going).await;
        assert_eq!(fs::read_to_string(&path).unwrap(), first.replace("# Forums\n", &format!("# Forums\n- Two lines are fine (Ada, {day})\n")));
        assert!(runs.iter().all(|r| asks_nothing(&office, &r.id)) && told(&office, &ada).is_empty());
    }

    /// A `keeper: bo` written by hand while nothing works stays on disk. It still names nobody: Bo's next run cannot change forums.md with `edit_reference`, and Ada, who keeps it by the
    /// record, can, which writes its top line from the record again.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_keeper_line_written_by_hand_names_nobody_though_it_stays_on_disk() {
        let dir = temp_path("keeper-forged-stays");
        let (office, [ada, bo, _], path, was) = keeper_office(&dir, true).await;
        set_cap(&office, 3);
        let forged = was.replace("keeper: ada", "keeper: bo");
        fs::write(&path, &forged).unwrap();
        fake_claude(&office, &dir, &holding(&dir, &[(&bo, String::new()), (&ada, String::new())]));
        let (bo_run, ada_run) = (queue(&office, &bo, RunKind::Manual, None, RunState::Queued), queue(&office, &ada, RunKind::Manual, None, RunState::Queued));
        let (started, _) = office.claim_runnable().unwrap();
        let pick = |id: &str| started.iter().find(|r| r.id == id).unwrap().clone();
        let bo_going = start_holding(&office, &dir, pick(&bo_run.id)).await;
        let ada_going = start_holding(&office, &dir, pick(&ada_run.id)).await;
        let add = |line: &str| json!({ "name": "forums.md", "old": "# Forums\n", "new": format!("# Forums\n- {line}\n") });
        let bo_refused = || assert_eq!(office.edit_reference_tool(&bo_run.id, &bo, &add("Café threads can wait")).unwrap_err().to_string(), "invalid: Ada keeps forums.md, so ask them to change it.");
        bo_refused();
        assert_eq!(office.edit_reference_tool(&ada_run.id, &ada, &add("Zoë answers the café threads")).unwrap()["changed"], true);
        let line = format!("- Zoë answers the café threads (Ada, {})\n", signing_day(&office));
        let recorded = was.replace("# Forums\n", &format!("# Forums\n{line}"));
        assert_eq!(fs::read_to_string(&path).unwrap(), recorded, "Ada's line goes in, under the top line the record names");
        let revs = reference_revisions(&office, &ada, &ada_run.id);
        assert_eq!(revs.iter().map(|r| (r.before.as_deref(), r.after.as_deref())).collect::<Vec<_>>(), [(Some(forged.as_str()), Some(recorded.as_str()))]);
        let_go(&dir, &ada, ada_going).await;
        bo_refused();
        let_go(&dir, &bo, bo_going).await;
        assert_eq!(fs::read_to_string(&path).unwrap(), recorded);
        assert!([&bo_run, &ada_run].iter().all(|r| asks_nothing(&office, &r.id)));
    }

    /// A conversation you are watching hands forums.md from Ada to Bo with `edit_reference`'s `keeper` while Kofi's
    /// run, which found Ada named, still works. Bo's run, started after, changes it with `edit_reference` at once, and
    /// Ada's is refused.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_reference_handed_on_in_a_conversation_is_the_new_keepers_at_once() {
        let dir = temp_path("keeper-handed");
        let (office, [ada, bo, kofi], path, was) = keeper_office(&dir, true).await;
        set_cap(&office, 3);
        fake_claude(&office, &dir, &holding(&dir, &[(&kofi, String::new()), (&bo, String::new()), (&ada, String::new())]));
        let kofi_run = queue(&office, &kofi, RunKind::Manual, None, RunState::Queued);
        let (started, _) = office.claim_runnable().unwrap();
        let kofi_going = start_holding(&office, &dir, started[0].clone()).await;
        let mut chat = queue(&office, &ada, RunKind::Chat, None, RunState::Running);
        let handed = was.replace("keeper: ada", "keeper: bo");
        let hand = office.edit_reference_tool(&chat.id, &ada, &json!({ "name": "forums.md", "keeper": "Bo" })).unwrap();
        assert_eq!(hand, json!({ "changed": true, "reference": "forums.md", "keeper": "bo" }));
        assert_eq!(fs::read_to_string(&path).unwrap(), handed, "its top line names Bo");
        let revs = reference_revisions(&office, &ada, &chat.id);
        assert_eq!(revs.iter().map(|r| (r.before.as_deref(), r.after.as_deref())).collect::<Vec<_>>(), [(Some(was.as_str()), Some(handed.as_str()))]);
        chat.state = RunState::Succeeded;
        office.db().save_run(&chat).unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        let (bo_run, ada_run) = (queue(&office, &bo, RunKind::Manual, None, RunState::Queued), queue(&office, &ada, RunKind::Manual, None, RunState::Queued));
        let (started, _) = office.claim_runnable().unwrap();
        let pick = |id: &str| started.iter().find(|r| r.id == id).unwrap().clone();
        let bo_going = start_holding(&office, &dir, pick(&bo_run.id)).await;
        let ada_going = start_holding(&office, &dir, pick(&ada_run.id)).await;
        let add = |line: &str| json!({ "name": "forums.md", "old": "# Forums\n", "new": format!("# Forums\n- {line}\n") });
        assert_eq!(office.edit_reference_tool(&bo_run.id, &bo, &add("Café threads get a reply within a day")).unwrap()["changed"], true);
        assert_eq!(office.edit_reference_tool(&ada_run.id, &ada, &add("Zoë answers")).unwrap_err().to_string(), "invalid: Bo keeps forums.md, so ask them to change it.");
        for (e, going) in [(&kofi, kofi_going), (&ada, ada_going), (&bo, bo_going)] {
            let_go(&dir, e, going).await;
        }
        let end = handed.replace("# Forums\n", &format!("# Forums\n- Café threads get a reply within a day (Bo, {})\n", signing_day(&office)));
        assert_eq!(fs::read_to_string(&path).unwrap(), end);
        assert!([&kofi_run, &bo_run, &ada_run].iter().all(|r| office.run(&r.id).unwrap().needs_you.iter().all(|m| !m.contains("put back"))));
    }

    /// Shell lines that run `command` and say so in the transcript, as a run's own Bash call `id`.
    #[cfg(unix)]
    fn shell(id: &str, command: &str) -> String {
        let call = json!({ "type": "assistant", "parent_tool_use_id": null, "message": { "content": [{ "type": "tool_use", "id": id, "name": "Bash", "input": { "command": command } }] } });
        format!("{command}\ncat <<'EOF'\n{call}\nEOF\n")
    }

    /// Your conversation with Kofi only reads forums.md (`cat` or `ls`) while Bo's run writes `keeper: bo` at its top,
    /// in either end order. The line is put back and names nobody: Bo's next run is refused the tool and Ada's changes it, writing its top line from the record.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_conversation_that_only_reads_a_forged_keeper_line_gives_nobody_the_tool() {
        for read in ["cat 'PATH' > /dev/null", "ls 'FOLDER' > /dev/null"] {
            for talk_ends_first in [true, false] {
                let dir = temp_path("keeper-read");
                let (office, [ada, bo, kofi], path, was) = keeper_office(&dir, true).await;
                set_cap(&office, 4);
                let read = read.replace("PATH", &path.display().to_string()).replace("FOLDER", &path.parent().unwrap().display().to_string());
                let forged = was.replace("keeper: ada", "keeper: bo");
                fake_claude(&office, &dir, &holding(&dir, &[(&kofi, shell("k0", &read)), (&bo, writing(&[(&path, &forged)]))]));
                let talk = queue(&office, &kofi, RunKind::Task { label: "Talk".into(), from: None, context: String::new() }, None, RunState::Queued);
                let (started, _) = office.claim_runnable().unwrap();
                let talk_going = start_holding(&office, &dir, started[0].clone()).await;
                let bo1 = queue(&office, &bo, RunKind::Manual, None, RunState::Queued);
                let (started, _) = office.claim_runnable().unwrap();
                let bo1_going = start_holding(&office, &dir, started[0].clone()).await;
                let order = if talk_ends_first { [(&kofi, talk_going), (&bo, bo1_going)] } else { [(&bo, bo1_going), (&kofi, talk_going)] };
                for (e, going) in order {
                    let_go(&dir, e, going).await;
                }
                let case = format!("{read}, the conversation ends first: {talk_ends_first}");
                assert_eq!(office.run(&talk.id).unwrap().state, RunState::Succeeded, "{case}");
                assert_eq!(fs::read_to_string(&path).unwrap(), was, "{case}");
                assert!(asks_nothing(&office, &talk.id) && asks_nothing(&office, &bo1.id), "{case}");
                for f in ["up", "go"] {
                    let _ = fs::remove_file(dir.join(format!("{}-{f}", bo.id)));
                }
                fake_claude(&office, &dir, &holding(&dir, &[(&bo, String::new()), (&ada, String::new())]));
                let (bo2, ada2) = (queue(&office, &bo, RunKind::Manual, None, RunState::Queued), queue(&office, &ada, RunKind::Manual, None, RunState::Queued));
                let (started, _) = office.claim_runnable().unwrap();
                let pick = |id: &str| started.iter().find(|r| r.id == id).unwrap().clone();
                let bo2_going = start_holding(&office, &dir, pick(&bo2.id)).await;
                let ada2_going = start_holding(&office, &dir, pick(&ada2.id)).await;
                let add = |line: &str| json!({ "name": "forums.md", "old": "# Forums\n", "new": format!("# Forums\n- {line}\n") });
                assert_eq!(office.edit_reference_tool(&bo2.id, &bo, &add("Café threads can wait")).unwrap_err().to_string(), "invalid: Ada keeps forums.md, so ask them to change it.", "{case}");
                assert_eq!(office.edit_reference_tool(&ada2.id, &ada, &add("Zoë answers")).unwrap()["changed"], true, "{case}");
                let_go(&dir, &bo, bo2_going).await;
                let_go(&dir, &ada, ada2_going).await;
                let end = fs::read_to_string(&path).unwrap();
                assert_eq!(end, was.replace("# Forums\n", &format!("# Forums\n- Zoë answers (Ada, {})\n", signing_day(&office))), "{case}");
                assert_eq!(office.db().reference_keeper("forums.md").unwrap().as_deref(), Some("ada"), "{case}");
            }
        }
    }

    /// Only a conversation you are watching while it works changes who keeps forums.md: not a run nobody watches, the
    /// turn a tap on a card starts, a due check brought back into a conversation, or a conversation that has ended. The
    /// new keeper's run, already working, may change it at once, and the old keeper's is refused. Naming nobody takes
    /// the top line away, and a reference that is not on disk is refused.
    #[tokio::test]
    async fn only_a_conversation_you_watch_changes_who_keeps_a_reference() {
        let dir = temp_path("keeper-hand");
        let (office, [ada, bo, _], path, was) = keeper_office(&dir, true).await;
        let reply = |card: bool| RunKind::Reply { to_run_id: "r0".into(), label: "Forums".into(), task: false, card };
        let mut due = Run::new(&ada.id, reply(false), "Go.".into(), now());
        due.state = RunState::Running;
        due.check = Some("c1".into());
        assert!(office.db().insert_run(&due, &due.id).unwrap());
        let ended = queue(&office, &ada, RunKind::Chat, None, RunState::Succeeded);
        let unwatched = [queue(&office, &ada, RunKind::Manual, None, RunState::Running), queue(&office, &ada, reply(true), None, RunState::Running), due, ended];
        let hand = |run: &Run, keeper: &str| office.edit_reference_tool(&run.id, &ada, &json!({ "name": "forums.md", "keeper": keeper })).map_err(|e| e.to_string());
        for run in &unwatched {
            assert!(hand(run, "bo").unwrap_err().starts_with("invalid: Ada keeps forums.md: only a conversation with "), "{:?}", run.kind);
        }
        assert_eq!((fs::read_to_string(&path).unwrap(), office.db().reference_keeper("forums.md").unwrap()), (was.clone(), Some("ada".into())), "refused, so nothing changed");
        let bos = queue(&office, &bo, RunKind::Manual, None, RunState::Running);
        working(&office, &bos, false);
        let chat = queue(&office, &ada, RunKind::Chat, None, RunState::Running);
        assert!(hand(&chat, "zoë").unwrap_err().contains("\"zoë\" is no colleague's slug"));
        assert!(office.edit_reference_tool(&chat.id, &ada, &json!({ "name": "forums.md", "keeper": "bo", "text": "- More\n" })).unwrap_err().to_string().contains("Send keeper on its own"));
        assert_eq!(hand(&chat, "bo").unwrap()["keeper"], "bo");
        let add = json!({ "name": "forums.md", "old": "# Forums\n", "new": "# Forums\n- Café threads get a reply within a day\n" });
        assert_eq!(office.edit_reference_tool(&unwatched[0].id, &ada, &add).unwrap_err().to_string(), "invalid: Bo keeps forums.md, so ask them to change it.");
        assert_eq!(office.edit_reference_tool(&bos.id, &bo, &add).unwrap()["changed"], true, "at once, in a run that started before");
        let line = format!("- Café threads get a reply within a day (Bo, {})\n", signing_day(&office));
        assert_eq!(fs::read_to_string(&path).unwrap(), was.replace("keeper: ada", "keeper: bo").replace("# Forums\n", &format!("# Forums\n{line}")));
        assert_eq!(hand(&chat, "").unwrap()["keeper"], Value::Null);
        assert_eq!(fs::read_to_string(&path).unwrap(), format!("# Forums\n{line}\n- Replies are one line (Ada, 2 Nov 2026)\n"), "nobody keeps it, so its top line goes");
        assert_eq!(office.edit_reference_tool(&bos.id, &bo, &add).unwrap()["changed"], false, "a card now, as nobody keeps it");
        fs::remove_file(&path).unwrap();
        assert_eq!(hand(&chat, "ada").unwrap_err(), "invalid: forums.md is not in the shared references folder now, as when another run deleted or moved it, so nothing changed.");
        assert_eq!(office.db().reference_keeper("forums.md").unwrap(), None);
    }

    /// A reference name in another case means the one file on disk it matches, on any disk: in a conversation you
    /// watch, handing on Forums.md records the keeper of forums.md, with no second record, and Kofi's change through
    /// either name is refused. On a disk that tells case apart, once Forums.md and forums.md are both there every name
    /// for them is refused, so no keeper is read or written for either. A watched conversation that asks to change a
    /// reference is told a `keeper:` line it writes changes nothing.
    #[tokio::test]
    async fn a_reference_name_in_another_case_means_the_one_file_on_disk() {
        let dir = temp_path("keeper-case");
        let (office, [ada, _, kofi], path, was) = keeper_office(&dir, true).await;
        let chat = queue(&office, &ada, RunKind::Chat, None, RunState::Running);
        let kofis = queue(&office, &kofi, RunKind::Manual, None, RunState::Running);
        let tool = |run: &Run, e: &Employee, args: Value| office.edit_reference_tool(&run.id, e, &args).map_err(|e| e.to_string());
        let hand = |name: &str, keeper: &str| tool(&chat, &ada, json!({ "name": name, "keeper": keeper }));
        let add = |name: &str| json!({ "name": name, "old": "# Forums\n", "new": "# Forums\n- Café threads can wait\n" });
        let records = || ["forums.md", "Forums.md"].map(|n| office.db().reference_keeper(n).unwrap());
        assert!(tool(&chat, &ada, add("forums.md")).unwrap_err().ends_with("A `keeper:` line you write changes nothing: to hand it on, send `keeper` on its own with `edit_reference`."));
        assert_eq!(hand("Forums.md", "bo").unwrap()["reference"], "forums.md");
        assert_eq!(records(), [Some("bo".into()), None], "one record, by the name on disk");
        for name in ["Forums.md", "forums.md"] {
            assert_eq!(tool(&kofis, &kofi, add(name)).unwrap_err(), "invalid: Bo keeps forums.md, so ask them to change it.", "{name}");
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), was.replace("keeper: ada", "keeper: bo"));
        fs::write(path.with_file_name("Forums.md"), "# Forums\n").unwrap();
        if fs::read_dir(path.parent().unwrap()).unwrap().count() == 2 {
            let many = "invalid: More than one shared reference matches";
            for name in ["Forums.md", "forums.md", "FORUMS.md"] {
                assert!(hand(name, "ada").unwrap_err().starts_with(many), "{name}");
                assert!(tool(&kofis, &kofi, add(name)).unwrap_err().starts_with(many), "{name}");
            }
            assert_eq!(records(), [Some("bo".into()), None]);
        }
    }

    #[tokio::test]
    async fn a_change_to_a_reference_nobody_keeps_is_a_card_and_your_yes_writes_it_in() {
        let dir = temp_path("reference-unkept");
        let (office, [ada, bo, _], path, was) = keeper_office(&dir, false).await;
        let run = queue(&office, &ada, RunKind::Manual, None, RunState::Succeeded);
        let swap = |old: &str, new: &str| office.edit_reference_tool(&run.id, &ada, &json!({ "name": "forums.md", "old": old, "new": new }));
        let yes = |at: usize| office.answer_card(&run.id, at, CardReply::Choice { index: 0 });
        let now = || fs::read_to_string(&path).unwrap();

        let line = "- Replies are one line (Ada, 2 Nov 2026)";
        let v = swap(line, "- Replies are two lines").unwrap();
        assert_eq!((v["changed"].as_bool(), v["proposed"].as_bool(), now()), (Some(false), Some(true), was.clone()), "{v}");
        let card = office.run(&run.id).unwrap().cards.remove(0);
        assert_eq!((card.message.as_str(), card.why), ("Use Ada's change to the shared file forums.md?", Some(format!("Adds \"- Replies are two lines\", removes \"{line}\""))));
        assert_eq!(office.card_file(&run.id, 0).unwrap(), format!("**Now**\n\n{line}\n\n**With the change**\n\n- Replies are two lines\n"));

        // Another change is another card, and each goes into the text as it is by then, whoever its top line names.
        swap("# Forums\n", "# Forums\n\n- Zoë answers the café threads\n").unwrap();
        fs::write(&path, format!("---\nkeeper: ada\n---\n{was}- Yours\n")).unwrap();
        assert!(yes(1).is_ok() && yes(0).unwrap()[0].prompt.contains("Used: your change is in the shared reference forums.md now."));
        let day = signing_day(&office);
        let made = format!("# Forums\n\n- Zoë answers the café threads (Ada, {day})\n\n- Replies are two lines (Ada, {day})\n- Yours\n");
        assert_eq!(now(), format!("---\nkeeper: ada\n---\n{made}"));
        assert!(office.db().reference_keeper("forums.md").unwrap().is_none(), "nobody keeps it still");
        assert!(office.skill_history(&ada.id).unwrap().iter().any(|r| r.change.file == "references/forums.md"), "a revision, so it can be undone");

        // A text that is gone by the time you say yes changes nothing, and a colleague's reference is still theirs.
        swap("- Yours\n", "- Ours\n").unwrap();
        fs::write(&path, &was).unwrap();
        assert!(yes(2).unwrap_err().to_string().contains("Nothing was changed, because forums.md changed since Ada proposed this."));
        assert_eq!(now(), was);
        assert!(swap("- Nowhere\n", "").unwrap_err().to_string().contains("`old` is not in forums.md"));
        office.db().set_reference_keeper("forums.md", Some("bo")).unwrap();
        assert!(swap(line, "- More").unwrap_err().to_string().contains(&format!("{} keeps forums.md", bo.name)));
    }

    #[tokio::test]
    async fn a_new_shared_reference_is_proposed_on_a_card_and_your_yes_makes_it() {
        let dir = temp_path("reference-new");
        let (office, [ada, bo, _], forums, was) = keeper_office(&dir, true).await;
        let folder = forums.parent().unwrap().to_path_buf();
        let page = office.company_page().unwrap().text;
        let alone = |e: &Employee| queue(&office, e, RunKind::Manual, None, RunState::Succeeded);
        let propose = |run: &Run, e: &Employee, name: &str, text: &str| office.edit_reference_tool(&run.id, e, &json!({ "name": name, "text": text })).map_err(|e| e.to_string());
        let open = |run: &Run| office.run(&run.id).unwrap().cards.into_iter().filter(|c| c.is_open()).collect::<Vec<_>>();
        let day = signing_day(&office);

        // The card shows the whole text, with its proposer as keeper whoever the text names, and nothing is written yet.
        let run = alone(&bo);
        let v = propose(&run, &bo, "suppliers.md", "---\nkeeper: ada\n---\n# Suppliers\n\n- Zoë replies in a week (Ada, 2 Nov 2026)\n").unwrap();
        assert_eq!((v["changed"].as_bool(), v["proposed"].as_bool()), (Some(false), Some(true)), "{v}");
        let full = format!("---\nkeeper: bo\n---\n# Suppliers\n\n- Zoë replies in a week (Bo, {day})\n");
        let card = open(&run).remove(0);
        assert_eq!(office.card_file(&run.id, 0).unwrap(), full);
        assert!(card.message.contains("suppliers.md") && card.why.as_deref().unwrap().contains("Bo"), "{card:?}");
        assert!(!folder.join("suppliers.md").exists() && office.db().reference_keeper("suppliers.md").unwrap().is_none());

        // A newer version takes the older one's place, and No makes nothing.
        propose(&run, &bo, "Suppliers.md", "# Suppliers\n\n- Ring first\n").unwrap();
        assert_eq!(open(&run).len(), 1);
        office.answer_card(&run.id, 0, CardReply::Reject).unwrap();
        assert_eq!(own_skills::references(&office.0.data_dir.join("employees")).len(), 1, "forums.md only");

        // Yes makes it as the card shows it, kept by whoever proposed it, even when the saved text was changed to name
        // someone else.
        let run = alone(&bo);
        propose(&run, &bo, "suppliers.md", "# Suppliers\n\n- Ring first\n").unwrap();
        let saved = open(&run)[0].file.clone().unwrap();
        fs::write(&saved, fs::read_to_string(&saved).unwrap().replace("keeper: bo", "keeper: ada")).unwrap();
        let replies = office.answer_card(&run.id, 0, CardReply::Choice { index: 0 }).unwrap();
        assert!(replies[0].prompt.contains("suppliers.md") && replies[0].prompt.contains("Used"), "{}", replies[0].prompt);
        let made = format!("---\nkeeper: bo\n---\n# Suppliers\n\n- Ring first (Bo, {day})\n");
        assert_eq!(fs::read_to_string(folder.join("suppliers.md")).unwrap(), made);
        assert_eq!(office.db().reference_keeper("suppliers.md").unwrap().as_deref(), Some("bo"));
        assert!(office.skill_history(&bo.id).unwrap().iter().any(|r| r.change.file == "references/suppliers.md"), "a revision, so it can be undone");
        let more = json!({ "name": "suppliers.md", "old": "# Suppliers\n", "new": "# Suppliers\n\n- Pay on Fridays\n" });
        assert_eq!(office.edit_reference_tool(&alone(&bo).id, &bo, &more).unwrap()["changed"], true, "and they keep it from then on");
        assert!(office.edit_reference_tool(&alone(&ada).id, &ada, &more).unwrap_err().to_string().contains("Bo keeps suppliers.md"));

        // A file made meanwhile, whatever its case, is never written over, nor does its keeper change.
        let run = alone(&bo);
        propose(&run, &bo, "couriers.md", "- Mine\n").unwrap();
        fs::write(folder.join("Couriers.md"), "- Yours\n").unwrap();
        let refused = office.answer_card(&run.id, 0, CardReply::Choice { index: 0 }).unwrap_err().to_string();
        assert!(refused.contains("Nothing was changed"), "{refused}");
        assert_eq!(fs::read_to_string(folder.join("Couriers.md")).unwrap(), "- Yours\n");
        assert!(office.db().reference_keeper("couriers.md").unwrap().is_none() && office.db().reference_keeper("Couriers.md").unwrap().is_none());
        let told = office.runs(Some(&bo.id), 100).unwrap().into_iter().any(|r| r.prompt.contains("Not used") && r.prompt.contains("couriers.md"));
        assert!(told, "Bo hears why");

        // Two employees' versions of one new file are two cards: yes to one answers only that one.
        let (adas, bos) = (alone(&ada), alone(&bo));
        propose(&adas, &ada, "hall.md", "- Ada's\n").unwrap();
        propose(&bos, &bo, "hall.md", "- Bo's\n").unwrap();
        office.answer_card(&bos.id, 0, CardReply::Choice { index: 0 }).unwrap();
        assert_eq!(open(&adas).len(), 1);
        assert!(office.answer_card(&adas.id, 0, CardReply::Choice { index: 0 }).is_err());
        assert!(fs::read_to_string(folder.join("hall.md")).unwrap().contains("Bo's"));

        // The guard stands: no name leaves the folder, a file on disk is never proposed over, nothing is swapped in or
        // handed on in a file that is not there, and none of it touches another proposal, the page or another reference.
        let run = alone(&ada);
        for name in ["../CLAUDE.md", "a/b.md", "..", ".md", "notes.txt", "/tmp/x.md", ""] {
            assert!(propose(&run, &ada, name, "- More\n").unwrap_err().contains("is not a reference name"), "{name}");
        }
        assert!(propose(&run, &ada, "SUPPLIERS.md", "- More\n").unwrap_err().contains("Bo keeps suppliers.md"));
        assert!(propose(&run, &ada, "blank.md", " \n").is_err());
        let gone = |args: Value| office.edit_reference_tool(&run.id, &ada, &args).unwrap_err().to_string();
        assert!(gone(json!({ "name": "gone.md", "old": "a", "new": "b" })).contains("There is no shared reference gone.md."));
        assert!(gone(json!({ "name": "gone.md", "text": "- More\n", "keeper": "ada" })).contains("gone.md is not in the shared references folder now"));
        assert!(open(&run).is_empty());
        let pages = office.employee_dir(&ada.id).join("workspace").join("proposals").join("company-page.md");
        fs::write(&pages, "The page Ada proposed.\n").unwrap();
        propose(&run, &ada, "company-page.md", "- More\n").unwrap();
        assert_eq!(fs::read_to_string(&pages).unwrap(), "The page Ada proposed.\n");
        let chat = queue(&office, &ada, RunKind::Chat, None, RunState::Running);
        assert!(propose(&chat, &ada, "chat.md", "- More\n").unwrap_err().contains("is in this conversation, so change the reference directly."));
        assert_eq!((office.company_page().unwrap().text, fs::read_to_string(&forums).unwrap()), (page, was));
    }

    /// The first time the office opens, it records each shared reference's keeper as its top line names it, when that
    /// is a current colleague's slug: a reference with no such line, or one naming a slug nobody has (zoe), has none,
    /// so Zoe, hired later with that slug, never keeps it. Opening it again records nothing, whatever the top lines say.
    #[tokio::test]
    async fn the_keepers_are_recorded_once_from_the_references_top_lines() {
        let dir = temp_path("keeper-seed");
        let folder = own_skills::references_dir(&dir.join("employees"));
        fs::create_dir_all(&folder).unwrap();
        Store::open(&dir.join(crate::store::DB_FILE)).unwrap().save_employee(&fixtures::employee()).unwrap();
        fs::write(folder.join("forums.md"), "---\nKeeper: Ada\n---\n# Forums\n").unwrap();
        fs::write(folder.join("cafe.md"), "# Café\n").unwrap();
        fs::write(folder.join("suppliers.md"), "---\nkeeper: zoe\n---\n# Suppliers\n").unwrap();
        let keepers = |office: &Office| ["forums.md", "cafe.md", "suppliers.md"].map(|n| office.db().reference_keeper(n).unwrap());
        let office = open_office(&dir).await;
        assert_eq!(keepers(&office), [Some("ada".into()), None, None], "zoe is no colleague's slug");
        office.db().save_employee(&employee_named("Zoe")).unwrap();
        drop(office);
        fs::write(folder.join("forums.md"), "---\nkeeper: bo\n---\n# Forums\n").unwrap();
        fs::write(folder.join("cafe.md"), "---\nkeeper: bo\n---\n# Café\n").unwrap();
        let office = open_office(&dir).await;
        assert_eq!(keepers(&office), [Some("ada".into()), None, None], "seeded once, and Zoe hired later keeps nothing");
    }

    /// Bo's run deletes forums.md, then Ada tries to change it with `edit_reference`, which refuses: the reference is
    /// not on disk, and nothing is said to be changed. In either end order Bo's delete is put back, which Bo's
    /// report says, and the file ends as it was.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_change_to_a_deleted_reference_is_refused_and_the_delete_is_put_back() {
        for ada_ends_first in [true, false] {
            let dir = temp_path("keeper-deleted");
            let (office, [ada, bo, _], path, was) = keeper_office(&dir, true).await;
            set_cap(&office, 2);
            let command = format!("rm '{}'", path.display());
            fake_claude(&office, &dir, &holding(&dir, &[(&bo, shell("t0", &command)), (&ada, String::new())]));
            let (ada_run, bo_run) = (queue(&office, &ada, RunKind::Manual, None, RunState::Queued), queue(&office, &bo, RunKind::Manual, None, RunState::Queued));
            let (started, _) = office.claim_runnable().unwrap();
            let pick = |id: &str| started.iter().find(|r| r.id == id).unwrap().clone();
            let ada_going = start_holding(&office, &dir, pick(&ada_run.id)).await;
            let bo_going = start_holding(&office, &dir, pick(&bo_run.id)).await;
            assert!(!path.exists());
            let add = json!({ "name": "forums.md", "old": "# Forums\n", "new": "# Forums\n- Zoë answers the café threads\n" });
            let refused = office.edit_reference_tool(&ada_run.id, &ada, &add).unwrap_err().to_string();
            assert_eq!(refused, "invalid: forums.md is not in the shared references folder now, as when another run deleted or moved it, so nothing changed.");
            assert!(!path.exists() && reference_revisions(&office, &ada, &ada_run.id).is_empty() && reference_cards(&office).is_empty(), "the delete waits for Bo's own guard");
            let order = if ada_ends_first { [(&ada, ada_going), (&bo, bo_going)] } else { [(&bo, bo_going), (&ada, ada_going)] };
            for (e, going) in order {
                let_go(&dir, e, going).await;
            }
            assert_eq!(fs::read_to_string(&path).unwrap(), was, "Ada ends first: {ada_ends_first}");
            let report = office.run(&bo_run.id).unwrap().summary.unwrap_or_default();
            assert!(report.contains("OmegaStar put back the shared file forums.md, which Bo had deleted."), "{report}");
            assert!(asks_nothing(&office, &ada_run.id) && asks_nothing(&office, &bo_run.id));
        }
    }

    /// Bo's run writes forums.md directly, then Ada's run starts, writes it directly too and ends first. Ada's
    /// line stays, since Ada keeps the file, and Bo's goes and is put to Ada.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_keepers_direct_write_inside_another_runs_window_leaves_that_run_its_own_line() {
        let dir = temp_path("keeper-inside");
        let (office, [ada, bo, _], path, was) = keeper_office(&dir, true).await;
        set_cap(&office, 2);
        let (bos_line, adas_line) = ("- Café threads can wait a week", format!("- Zoë answers café threads (Ada, {})", signing_day(&office)));
        let bos = format!("{was}{bos_line}\n");
        fake_claude(&office, &dir, &holding(&dir, &[(&bo, writing(&[(&path, &bos)])), (&ada, writing(&[(&path, &format!("{bos}{adas_line}\n"))]))]));
        let (bo_run, ada_run) = (queue(&office, &bo, RunKind::Manual, None, RunState::Queued), queue(&office, &ada, RunKind::Manual, None, RunState::Queued));
        let (started, _) = office.claim_runnable().unwrap();
        let pick = |id: &str| started.iter().find(|r| r.id == id).unwrap().clone();
        let bo_going = start_holding(&office, &dir, pick(&bo_run.id)).await;
        let ada_going = start_holding(&office, &dir, pick(&ada_run.id)).await;
        let_go(&dir, &ada, ada_going).await;
        assert_eq!(fs::read_to_string(&path).unwrap(), format!("{bos}{adas_line}\n"), "Bo's line waits for the end of Bo's run");
        let_go(&dir, &bo, bo_going).await;
        assert_eq!(fs::read_to_string(&path).unwrap(), format!("{was}{adas_line}\n"));
        assert_eq!(told(&office, &ada), [wants("Bo", "forums.md", bos_line)]);
        assert!(asks_nothing(&office, &ada_run.id) && asks_nothing(&office, &bo_run.id));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_run_that_names_its_employee_keeper_of_a_reference_it_edits_has_it_put_to_you() {
        let dir = temp_path("keeper-self-named");
        let (office, [ada, bo, _], path, was) = keeper_office(&dir, false).await;
        let claimed = format!("---\nkeeper: ada\n---\n{was}- Café threads get a reply (Ada, 9 Dec 2026)\n");
        let fresh = path.with_file_name("cafe.md");
        let run = run_writing(&office, &dir, &ada, &[(&path, &claimed), (&fresh, "---\nkeeper: ada\n---\n- Zoë's café rule (Ada, 9 Dec 2026)\n")]).await;
        assert_eq!(fs::read_to_string(&path).unwrap(), was, "put back");
        assert!(!fresh.exists(), "a new reference has no keeper, so it is taken away");
        assert!(reference_revisions(&office, &ada, &run.id).is_empty() && told(&office, &bo).is_empty());
        assert_eq!(run.cards.iter().map(|c| c.message.as_str()).collect::<Vec<_>>(), ["Add Ada's new shared file cafe.md?", "Use Ada's change to the shared file forums.md?"]);
        assert!(office.db().reference_keeper("forums.md").unwrap().is_none(), "naming itself keeper comes to nothing");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn anyone_but_the_keeper_has_their_change_to_a_reference_put_back_and_put_to_the_keeper() {
        let dir = temp_path("keeper-not-bo");
        let (office, [ada, bo, _], path, was) = keeper_office(&dir, true).await;
        let run = run_writing(&office, &dir, &bo, &[(&path, &format!("{was}- Café threads get a reply (Bo, 9 Dec 2026)\n"))]).await;
        assert_eq!(fs::read_to_string(&path).unwrap(), was, "put back");
        assert!(reference_revisions(&office, &bo, &run.id).is_empty() && reference_cards(&office).is_empty());
        assert!(told(&office, &bo).is_empty() && asks_nothing(&office, &run.id));
        assert_eq!(told(&office, &ada), [wants("Bo", "forums.md", "- Café threads get a reply (Bo, 9 Dec 2026)")]);
        assert!(run.summary.unwrap_or_default().contains("Ada keeps the shared file forums.md, so Bo's change to it went to Ada."));
    }

    #[tokio::test]
    async fn a_run_cut_off_by_a_restart_carries_on_without_reporting_back() {
        let dir = temp_dir("restart");
        let ada = fixtures::employee();
        let child = {
            let db = Store::open(&dir.join("office.db")).unwrap();
            db.save_employee(&ada).unwrap();
            db.set_held_until(Some(now() + chrono::Duration::hours(1))).unwrap();
            let parent = finished(&db, &ada, task("Plan the launch"), 30, "s1", "Handed the post over.");
            let mut child = Run::new(&ada.id, RunKind::Delegated { parent_run_id: parent.id.clone() }, "Draft the launch post.".into(), now());
            assert!(db.insert_run(&child, &child.id).unwrap());
            child.state = RunState::Running;
            child.started_at = Some(now());
            db.save_run(&child).unwrap();
            child
        };
        let office = open_office(&dir).await;
        let saved = office.run(&child.id).unwrap();
        assert_eq!((saved.state, saved.restarts, saved.restarted, saved.delivered_at), (RunState::Queued, 1, true, None));
        let runs = office.runs(None, 100).unwrap();
        assert!(!runs.iter().any(|r| matches!(r.kind, RunKind::Answered { .. })), "it reports back when it really ends: {runs:?}");
    }

    /// `run`, in progress with this transcript when OmegaStar last closed.
    fn left_running(dir: &Path, ada: &Employee, mut run: Run, transcript: &[String]) -> Run {
        let db = Store::open(&dir.join("office.db")).unwrap();
        db.save_employee(ada).unwrap();
        db.set_held_until(Some(now() + chrono::Duration::hours(1))).unwrap();
        (run.state, run.started_at) = (RunState::Running, Some(now()));
        let folder = dir.join("runs").join(&run.id);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(TRANSCRIPT), transcript.join("\n")).unwrap();
        db.insert_run(&run, &run.id).unwrap();
        db.save_run(&run).unwrap();
        run
    }

    #[tokio::test]
    async fn a_run_that_reported_while_a_timer_of_its_own_ran_carries_on_after_a_restart() {
        let dir = temp_dir("restart-timer");
        let ada = fixtures::employee();
        let timer = helpers_line(json!([{ "task_id": "b1", "task_type": "local_bash", "description": "Wait until 10:30 am" }]));
        let transcript = [timer, result_line("Two of the three letters are out. A timer wakes me at 10:30 for the last one.")];
        let run = left_running(&dir, &ada, Run::new(&ada.id, task("Send the letters"), "Send the letters, an hour apart.".into(), now()), &transcript);
        let office = open_office(&dir).await;
        let saved = office.run(&run.id).unwrap();
        assert_eq!((saved.state, saved.restarted, saved.summary), (RunState::Queued, true, None), "the restart stopped the timer, so the last letter is still to send");
    }

    #[tokio::test]
    async fn a_run_omegastar_stops_under_keeps_each_card_as_it_stood() {
        let dir = temp_path("restart-cards");
        let ada = fixtures::employee();
        let mut office = claiming_office(&dir, &[&ada]).await;
        let run = queue(&office, &ada, RunKind::Manual, None, RunState::Queued);
        let claim = |office: &Office| {
            lock(&office.0.usage).held_until = None;
            *lock(&office.0.account) = Some((now(), None));
            assert_eq!(office.claim_runnable().unwrap().0.len(), 1);
            fs::create_dir_all(office.run_dir(&run.id)).unwrap();
        };
        let asked = |office: &Office| {
            let r = office.run(&run.id).unwrap();
            assert_eq!((r.state, r.restarted), (RunState::Queued, true));
            (r.cards, r.needs_you)
        };
        claim(&office);
        let ask = |args: Value| office.notify_tool(&run.id, &ada, &args).unwrap();
        let list = |id: &str, text: &str| json!({ "message": "Merge these?", "key": "merges", "itemVerb": "Merge", "items": [{ "id": id, "text": text }] });
        ask(json!({ "message": "Fix the tax bug?", "key": "tax", "choices": [{ "label": "Fix it", "recommended": true }] }));
        ask(list("pr:1", "New prices."));
        ask(list("pr:2", "Café photos."));
        ask(json!({ "message": "Which venue?", "key": "venue", "question": true }));
        office.close_ask_tool(&ada, "venue", "Booked already.").unwrap();
        let live = {
            let active = lock(&office.0.active);
            (active[&run.id].cards.clone(), active[&run.id].needs_you.clone())
        };
        assert_eq!(live.0.iter().map(|c| (c.message.as_str(), c.is_open())).collect::<Vec<_>>(), [("Fix the tax bug?", true), ("Merge these?", true), ("Which venue?", false)]);
        assert!(matches!(&live.0[1].ask, CardAsk::Items { items, .. } if items.len() == 2), "both items: {:?}", live.0[1].ask);

        office.shutdown();
        office = open_office(&dir).await;
        assert_eq!(asked(&office), live, "what it asked before OmegaStar stopped");

        // A card settled while the run waits its turn stays settled when OmegaStar stops under its next attempt.
        office.close_ask_tool(&ada, "tax", "Fixed by hand.").unwrap();
        let settled = asked(&office);
        assert!(!settled.0[0].is_open());
        claim(&office);
        office.shutdown();
        office = open_office(&dir).await;
        assert_eq!(asked(&office), settled);

        // What the next attempt asks joins what the earlier ones did.
        claim(&office);
        office.notify_tool(&run.id, &ada, &json!({ "message": "Which colour?", "key": "colour", "question": true })).unwrap();
        office.shutdown();
        let (cards, needs_you) = asked(&open_office(&dir).await);
        assert_eq!(cards[..settled.0.len()], settled.0);
        assert_eq!(needs_you, [settled.1, vec!["Which colour?".into()]].concat());
    }

    #[tokio::test]
    async fn a_run_settled_as_omegastar_opens_keeps_its_cards() {
        let helper = helpers_line(json!([{ "task_id": "b1", "task_type": "local_agent", "description": "Read the quotes" }]));
        // Its transcript, whether OmegaStar has now crashed under it too often to start it again, and how it ends.
        for (name, transcript, given_up, state, loose_ends) in [
            ("ended", vec![result_line("Asked.")], false, RunState::Succeeded, false),
            ("cut-off", vec![helper, result_line("Asked.")], true, RunState::Succeeded, true),
            ("lost", vec![], true, RunState::Lost, false),
        ] {
            let dir = temp_path(name);
            let ada = fixtures::employee();
            let office = claiming_office(&dir, &[&ada]).await;
            let mut run = queue(&office, &ada, RunKind::Manual, None, RunState::Queued);
            run.crashes = if given_up { crate::office::CRASH_RETRIES } else { 0 };
            office.db().save_run(&run).unwrap();
            assert_eq!(office.claim_runnable().unwrap().0.len(), 1);
            fs::create_dir_all(office.run_dir(&run.id)).unwrap();
            office.notify_tool(&run.id, &ada, &json!({ "message": "Which venue?", "key": "venue", "question": true })).unwrap();
            fs::write(office.transcript_path(&run.id), transcript.join("\n")).unwrap();
            office.shutdown();
            if given_up {
                fs::write(dir.join(crate::office::RUNNING_MARKER), "{}").unwrap();
            }
            let ran = open_office(&dir).await.run(&run.id).unwrap();
            assert_eq!(ran.state, state, "{name}");
            assert!(ran.cards[0].is_open(), "{name}");
            let asked: Vec<_> = ran.cards.iter().map(|c| c.message.clone()).collect();
            assert_eq!((asked[0].as_str(), asked.len()), ("Which venue?", 1 + usize::from(loose_ends)), "{name}");
            assert_eq!(ran.needs_you, asked, "{name}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_card_raised_again_by_the_next_attempt_takes_the_place_of_its_first_words() {
        let dir = temp_path("raised-again");
        let ada = fixtures::employee();
        let office = claiming_office(&dir, &[&ada]).await;
        let mut run = queue(&office, &ada, RunKind::Manual, None, RunState::Queued);
        let args = |message: &str| json!({ "message": message, "key": "totals", "choices": [{ "label": "Recheck", "recommended": true }] });
        run.cards = vec![cards::card(&args("Check the totals?")).unwrap()];
        run.needs_you = vec!["Check the totals?".into()];
        office.db().save_run(&run).unwrap();
        fake_claude(&office, &dir, "");
        let (started, _) = office.claim_runnable().unwrap();
        office.notify_tool(&run.id, &ada, &args("Recheck the totals?")).unwrap();
        office.clone().execute(started[0].clone()).await;
        let ran = office.run(&run.id).unwrap();
        assert_eq!(ran.state, RunState::Succeeded);
        assert_eq!(ran.cards.iter().map(|c| c.message.as_str()).collect::<Vec<_>>(), ["Recheck the totals?"]);
        assert_eq!(ran.needs_you, ["Recheck the totals?"], "its first words are not left as a flag");
    }

    #[tokio::test]
    async fn quitting_omegastar_often_never_loses_a_run() {
        let dir = temp_dir("restart-often");
        let ada = fixtures::employee();
        let mut run = left_running(&dir, &ada, Run::new(&ada.id, task("Count the stock"), "Count the stock.".into(), now()), &[]);
        for restarts in 1..=5 {
            let office = open_office(&dir).await;
            let saved = office.run(&run.id).unwrap();
            assert_eq!((saved.state, saved.restarts), (RunState::Queued, restarts));
            office.shutdown();
            drop(office);
            run = left_running(&dir, &ada, saved, &[]);
        }
    }

    #[test]
    fn a_newer_routine_card_replaces_the_older_ones() {
        let dir = temp_dir("cards");
        let db = Store::open(&dir.join("office.db")).unwrap();
        let e = fixtures::employee();
        db.save_employee(&e).unwrap();
        let items = || CardAsk::Items { verb: "Post".into(), items: vec![CardItem { id: "d1".into(), text: "Draft one".into(), about: None, recommended: true, file: None, when: None, edited: false }] };
        let card = |r: &mut Run, ask: CardAsk| r.cards = vec![Card::new("Post these?", None, Some("ask:drafts".into()), ask)];
        let scheduled = |schedule: &str, ago: i64, ask: CardAsk, replied: bool| {
            let mut r = routine_run(&e, schedule, ago, RunState::Succeeded);
            r.replied_at = replied.then_some(r.created_at);
            card(&mut r, ask);
            assert!(db.insert_run(&r, &r.id).unwrap());
            r
        };
        let first = scheduled("s1", 60, items(), false);
        let replied = scheduled("s1", 50, items(), true);
        let chore = scheduled("s1", 40, CardAsk::Chore { subject: "chrome".into(), url: None }, false);
        let newer = scheduled("s1", 10, items(), false);

        let replaced = db.tx(|| replace_older_cards_in(&db, &newer, now())).unwrap();
        assert_eq!(replaced.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), vec![first.id.as_str(), replied.id.as_str()]);
        let saved = |r: &Run| db.run(&r.id).unwrap().unwrap().run;
        let how = |r: &Run| saved(r).cards.remove(0).answer.map(|a| (a.how, a.text));
        assert_eq!(how(&first), Some((AnswerHow::Replaced, String::new())));
        assert!(saved(&first).archived_at.is_some());
        assert_eq!(how(&replied), Some((AnswerHow::Replaced, String::new())));
        assert!(saved(&replied).archived_at.is_none(), "you replied to it, so it stays");
        assert_eq!(how(&chore), None, "a chore is never replaced");
        assert_eq!(how(&newer), None);

        // Words you save on the older list while the newer run works go with the items it asks again.
        let mut yours = scheduled("s2", 60, items(), false);
        yours.cards[0].key = Some("ask:yours".into());
        if let CardAsk::Items { items, .. } = &mut yours.cards[0].ask {
            (items[0].text, items[0].edited) = ("Draft one, by you".into(), true);
        }
        db.save_run(&yours).unwrap();
        let mut raised = Run { state: RunState::Running, cards: vec![Card { ask: items(), ..yours.cards[0].clone() }], ..scheduled("s2", 5, items(), false) };
        bring_edits(&db, &mut raised);
        assert_eq!(raised.cards[0].ask, yours.cards[0].ask);
        let mut others = Run { employee_id: "someone else".into(), cards: vec![Card { ask: items(), ..yours.cards[0].clone() }], ..raised };
        bring_edits(&db, &mut others);
        assert_eq!(others.cards[0].ask, items(), "another employee's list keeps its own");

        // A due check's runs share no routine.
        let keyed = |r: Run, key: &str| {
            let mut r = r;
            r.cards[0].key = Some(key.into());
            db.save_run(&r).unwrap();
            r
        };
        let check = keyed(scheduled("check:c1", 30, items(), false), "ask:check-a");
        let later = keyed(scheduled("check:c1", 5, items(), false), "ask:check-b");
        assert!(db.tx(|| replace_older_cards_in(&db, &later, now())).unwrap().is_empty());
        assert_eq!(how(&check), None);

        // A card about the same thing replaces the employee's earlier one wherever it was asked, and its run
        // leaves the Inbox once nothing is left to ask.
        let manual = |key: &str| {
            let mut r = Run::new(&e.id, RunKind::Manual, "go".into(), now() - chrono::Duration::minutes(20));
            r.state = RunState::Succeeded;
            r.cards = vec![Card::new("Merge it?", None, Some(key.into()), items())];
            assert!(db.insert_run(&r, &r.id).unwrap());
            r
        };
        let asked = manual("ask:pr:12");
        let other = manual("ask:pr:13");
        let mut again = Run::new(&e.id, RunKind::Manual, "go".into(), now());
        again.cards = vec![Card::new("Merge #12?", None, Some("ask:pr:12".into()), items())];
        assert!(db.insert_run(&again, &again.id).unwrap());
        let replaced = db.tx(|| replace_older_cards_in(&db, &again, now())).unwrap();
        assert_eq!(replaced.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), vec![asked.id.as_str()]);
        assert_eq!(how(&asked).map(|h| h.0), Some(AnswerHow::Replaced));
        assert!(saved(&asked).archived_at.is_some());
        assert_eq!(how(&other), None, "another key is another question");
    }

    #[test]
    fn a_paused_decision_waits_for_a_revision_in_the_same_thread() {
        let dir = temp_dir("paused-decision");
        let db = Store::open(&dir.join("office.db")).unwrap();
        let e = fixtures::employee();
        db.save_employee(&e).unwrap();
        let mut original = routine_run(&e, "daily", 30, RunState::Succeeded);
        let mut card = Card::new("Post the draft?", None, Some("ask:draft".into()), CardAsk::Choices { choices: vec!["Post".into()], recommended: 0, details: vec![] });
        card.discussing = true;
        original.cards.push(card.clone());
        assert!(db.insert_run(&original, &original.id).unwrap());
        let saved = || db.run(&original.id).unwrap().unwrap().run.cards.remove(0);
        let unrelated = routine_run(&e, "daily", 20, RunState::Succeeded);
        assert!(db.insert_run(&unrelated, &unrelated.id).unwrap());
        db.tx(|| replace_older_cards_in(&db, &unrelated, now())).unwrap();
        assert!(saved().is_open() && saved().discussing);

        let mut revised = Run::new(&e.id, RunKind::Reply { to_run_id: original.id.clone(), label: "Draft".into(), task: false, card: false }, "Reduce the scope.".into(), now());
        card.discussing = false;
        card.brief.push(BriefRow { label: "What changed".into(), text: "Pilot only.".into(), shows: None });
        revised.cards.push(card);
        assert!(db.insert_run(&revised, &original.id).unwrap());
        db.tx(|| replace_older_cards_in(&db, &revised, now())).unwrap();
        assert_eq!(saved().answer.unwrap().how, AnswerHow::Replaced);
        assert!(cards::answer(&mut saved(), &CardReply::Choice { index: 0 }, "Pat", now()).is_err());
        assert!(revised.cards[0].is_open());
    }

    #[test]
    fn loose_ends_stay_open_when_a_newer_routine_run_asks_again() {
        let dir = temp_dir("cards-loose");
        let db = Store::open(&dir.join("office.db")).unwrap();
        let e = fixtures::employee();
        db.save_employee(&e).unwrap();
        let scheduled = |ago: i64, question: bool| {
            let mut r = routine_run(&e, "s1", ago, RunState::Succeeded);
            if question {
                r.cards = vec![Card::new("Pay the supplier?", None, Some("ask:supplier".into()), CardAsk::Choices { choices: vec!["Pay it".into()], recommended: 0, details: vec![] })];
            }
            flag_loose_ends(&mut r, claude::stopped_helper_names(CUT_OFF), &e.name);
            assert!(db.insert_run(&r, &r.id).unwrap());
            r
        };
        let older = scheduled(60, true);
        let newer = scheduled(10, true);
        assert!(newer.open_cards().any(asked_again) && !older.cards.iter().filter(|c| c.proposal.is_some()).any(asked_again));

        db.tx(|| replace_older_cards_in(&db, &newer, now())).unwrap();
        let saved = db.run(&older.id).unwrap().unwrap().run;
        assert_eq!(saved.cards[0].answer.as_ref().map(|a| a.how), Some(AnswerHow::Replaced), "its question is asked again");
        assert!(saved.cards[1].is_open(), "its loose ends are not");
        assert!(saved.archived_at.is_none(), "so it stays where you will see it");
    }

    #[test]
    fn a_replaced_routine_run_stays_while_its_chore_waits() {
        let dir = temp_dir("cards-chore");
        let db = Store::open(&dir.join("office.db")).unwrap();
        let e = fixtures::employee();
        db.save_employee(&e).unwrap();
        let scheduled = |ago: i64, chore: bool| {
            let mut r = routine_run(&e, "s1", ago, RunState::Succeeded);
            r.cards = vec![Card::new("Post these?", None, Some("ask:drafts".into()), CardAsk::Choices { choices: vec!["Post".into()], recommended: 0, details: vec![] })];
            if chore {
                r.cards.push(Card::new("Reconnect Chrome", None, None, CardAsk::Chore { subject: "chrome".into(), url: None }));
            }
            assert!(db.insert_run(&r, &r.id).unwrap());
            r
        };
        let older = scheduled(60, true);
        let newer = scheduled(10, false);
        db.tx(|| replace_older_cards_in(&db, &newer, now())).unwrap();
        let saved = db.run(&older.id).unwrap().unwrap().run;
        assert_eq!(saved.cards[0].answer.as_ref().map(|a| a.how), Some(AnswerHow::Replaced));
        assert!(saved.has_open_card() && saved.archived_at.is_none(), "its chore still waits on you, so it stays in the Inbox");
    }

    #[test]
    fn a_replaced_routine_run_stays_while_a_later_turn_asks() {
        let dir = temp_dir("cards-turn");
        let db = Store::open(&dir.join("office.db")).unwrap();
        let e = fixtures::employee();
        db.save_employee(&e).unwrap();
        let ask = |text: &str, key: &str| Card::new(text, None, Some(key.into()), CardAsk::Choices { choices: vec!["Go".into()], recommended: 0, details: vec![] });
        let ended = |kind: RunKind, ago: i64, card: Card| {
            let at = now() - chrono::Duration::minutes(ago);
            let mut r = Run::new(&e.id, kind, "go".into(), at);
            r.state = RunState::Succeeded;
            r.ended_at = Some(at);
            r.cards = vec![card];
            r
        };
        let scheduled = |ago: i64| {
            let slot = now() - chrono::Duration::minutes(ago);
            let kind = RunKind::Scheduled { schedule_id: "s1".into(), slot, label: "Drafts".into(), quiet: true, model: None, effort: None, review: false, office: false };
            let r = ended(kind, ago, ask("Post these?", "ask:drafts"));
            assert!(db.insert_run(&r, &r.id).unwrap());
            r
        };
        let older = scheduled(60);
        let came = RunKind::Answered { asked_run_id: "asked".into(), from: e.id.clone(), task: false, chat: false, thread: Some(older.id.clone()) };
        let turn = ended(came, 50, ask("Pay the invoice?", "ask:invoice"));
        assert!(db.insert_run(&turn, &older.id).unwrap());
        let newer = scheduled(10);
        db.tx(|| replace_older_cards_in(&db, &newer, now())).unwrap();
        let saved = db.run(&older.id).unwrap().unwrap().run;
        assert_eq!(saved.cards[0].answer.as_ref().map(|a| a.how), Some(AnswerHow::Replaced));
        assert!(db.run(&turn.id).unwrap().unwrap().run.has_open_card(), "another question, so the newer run leaves it open");
        assert!(saved.archived_at.is_none(), "a later turn of its conversation still asks you, so it stays in the Inbox");
    }

    #[test]
    fn a_newer_card_replaces_ones_put_off_and_files_only_what_needs_nothing() {
        let (_dir, db) = opening_store();
        let e = fixtures::employee();
        db.save_employee(&e).unwrap();
        let choices = || CardAsk::Choices { choices: vec!["Post".into()], recommended: 0, details: vec![] };
        let routine = |ago: i64, state: RunState| {
            let at = now() - chrono::Duration::minutes(ago);
            let kind = RunKind::Scheduled { schedule_id: "s1".into(), slot: at, label: "Drafts".into(), quiet: true, model: None, effort: None, review: false, office: false };
            let mut r = Run::new(&e.id, kind, "go".into(), at);
            r.state = state;
            r.ended_at = state.is_finished().then_some(at);
            r.cards = vec![Card::new("Post these?", None, Some("ask:drafts".into()), choices())];
            r
        };
        let put_off = |r: &mut Run, parked: bool| {
            r.cards[0].answer = Some(CardAnswer { at: now(), how: AnswerHow::Dismissed, text: "Later.".into(), held: false });
            (r.cards[0].back_at, r.cards[0].parked) = if parked { (None, true) } else { (Some(now() + chrono::Duration::days(1)), false) };
        };
        let insert = |r: Run| {
            assert!(db.insert_run(&r, &r.id).unwrap());
            r
        };
        // Put off with Later, back in the queue after a limit, and with news you have not seen.
        let mut later = routine(60, RunState::Succeeded);
        put_off(&mut later, false);
        let later = insert(later);
        let waiting = insert(routine(50, RunState::Queued));
        let mut news = routine(40, RunState::Succeeded);
        news.cards.push(Card::new("The sale is live.", None, Some("ask:sale".into()), CardAsk::News));
        let news = insert(news);
        // Parked elsewhere, about the same thing.
        let mut parked = Run::new(&e.id, RunKind::Manual, "go".into(), now() - chrono::Duration::minutes(30));
        parked.state = RunState::Succeeded;
        parked.cards = vec![Card::new("Post the drafts?", None, Some("ask:drafts".into()), choices())];
        put_off(&mut parked, true);
        let parked = insert(parked);
        let newer = insert(routine(5, RunState::Succeeded));

        let replaced = db.tx(|| replace_older_cards_in(&db, &newer, now())).unwrap();
        assert_eq!(replaced.len(), 4);
        let saved = |r: &Run| db.run(&r.id).unwrap().unwrap().run;
        for r in [&later, &waiting, &news, &parked] {
            let c = saved(r).cards.remove(0);
            assert_eq!((c.answer.map(|a| a.how), c.back_at, c.parked), (Some(AnswerHow::Replaced), None, false), "it never comes back: {:?}", r.kind);
        }
        assert!(saved(&later).archived_at.is_some() && saved(&parked).archived_at.is_some());
        assert!(saved(&waiting).archived_at.is_none(), "still to run, so not in the Archive");
        assert!(saved(&news).archived_at.is_none() && saved(&news).has_news(), "news you have not seen keeps its row");
    }

    #[test]
    fn answers_that_come_back_into_a_conversation_keep_each_others_cards() {
        let (_dir, db) = opening_store();
        let e = fixtures::employee();
        db.save_employee(&e).unwrap();
        let talk = finished(&db, &e, task("Plan the launch"), 60, "s1", "Asking Bo and Cy.");
        // Each colleague's answer comes back as a turn of the conversation, with a card about its own thing.
        let answer = |mins: i64, key: &str| {
            let kind = RunKind::Answered { asked_run_id: format!("asked-{key}"), from: "e2".into(), task: false, chat: false, thread: Some(talk.id.clone()) };
            let mut r = finished(&db, &e, kind, mins, "s1", "They answered.");
            r.cards = vec![Card::new("Go ahead?", None, Some(key.into()), CardAsk::Choices { choices: vec!["Go".into()], recommended: 0, details: vec![] })];
            db.save_run(&r).unwrap();
            r
        };
        let posts = answer(30, "ask:posts");
        let venue = answer(20, "ask:venue");
        let open = |r: &Run| db.run(&r.id).unwrap().unwrap().run.has_open_card();

        assert!(db.tx(|| replace_older_cards_in(&db, &venue, now())).unwrap().is_empty());
        assert!(open(&posts) && open(&venue), "another key is another decision, so both stay open");

        let again = answer(10, "ask:posts");
        let replaced = db.tx(|| replace_older_cards_in(&db, &again, now())).unwrap();
        assert_eq!(replaced.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), vec![posts.id.as_str()], "the same key still replaces");
        assert!(!open(&posts) && open(&venue));
        assert!(db.run(&posts.id).unwrap().unwrap().run.archived_at.is_none(), "a turn of the conversation stays in it");
        assert!(db.run(&talk.id).unwrap().unwrap().run.archived_at.is_none());
    }

    #[test]
    fn only_a_matching_rule_covers_a_supervised_denial() {
        let d = Denial { tool: "mcp__claude-in-chrome__get_page_text".into(), brief: String::new(), suggested_rule: "mcp__claude-in-chrome__get_page_text".into() };
        assert!(covered(&Employee { clearance: Clearance::Autonomous, ..fixtures::employee() }, &[], &d));
        let supervised = fixtures::employee();
        assert!(!covered(&supervised, &["Bash(git:*)".into()], &d));
        assert!(covered(&supervised, &[claude::CHROME_RULE.into()], &d));
        assert!(covered(&supervised, std::slice::from_ref(&d.tool), &d));
        let git = Denial { tool: "Bash".into(), brief: "git push".into(), suggested_rule: "Bash(git:*)".into() };
        assert!(covered(&supervised, &["Bash(git:*)".into()], &git));
        assert!(!covered(&supervised, &["Bash(ls:*)".into()], &git));
    }

    #[test]
    fn state_of_matches_how_runs_ended_before() {
        let failed = |m: &str| (RunState::Failed, Some(m.to_string()));
        let cases = [
            (outcome(true, "success", "Done.", None), "", (RunState::Succeeded, None)),
            (outcome(false, "error_max_turns", "", None), "", failed("Stopped: the run reached its turn limit.")),
            (outcome(false, "error_during_execution", "Something broke.", None), "noise", failed("Something broke.")),
            (outcome(false, "error_during_execution", "", None), "warning: one\nerror: the real cause\n", failed("warning: one\nerror: the real cause")),
            (outcome(false, "error_during_execution", "", None), "", failed("Claude Code reported error_during_execution")),
        ];
        for (o, stderr, want) in cases {
            assert_eq!(state_of(&o, stderr_tail(stderr)), want);
            assert_eq!(final_state(false, &ended(Some(o), stderr)), want);
        }
    }

    #[test]
    fn a_run_with_no_result_says_its_exit_code_plainly() {
        let no_result = |exit| final_state(false, &Ok(Ended { exit, ..ended(None, "").unwrap() })).1;
        assert_eq!(no_result(Some(143)).as_deref(), Some("Claude Code exited without a result (exit code 143)."));
        assert_eq!(no_result(None).as_deref(), Some("Claude Code exited without a result."));
    }

    const CUT_OFF: &str = "Background tasks still running 10m after the last turn (subagent \"Check the totals\", shell \"npm test\"); stopping them.";

    /// Ada's run that succeeded, as its end is about to be saved.
    fn succeeded() -> Run {
        let mut run = Run::new("e1", task("Close the month"), "Close the month.".into(), now());
        run.state = RunState::Succeeded;
        run
    }

    #[test]
    fn a_run_whose_helpers_were_stopped_finishes_with_loose_ends_and_one_card() {
        let mut run = succeeded();
        let message = flag_loose_ends(&mut run, claude::stopped_helper_names(CUT_OFF), "Ada").expect("a new card to notify about");
        assert_eq!(run.state, RunState::Succeeded, "a flag, not a new state");
        assert_eq!(run.loose_ends, Some(vec!["Check the totals".to_string(), "npm test".to_string()]));
        assert_eq!(flag_loose_ends(&mut run, claude::stopped_helper_names(CUT_OFF), "Ada"), None, "its end processed again raises nothing more");
        assert_eq!(run.cards.len(), 1);
        let card = &run.cards[0];
        assert_eq!((card.message.as_str(), message.as_str()), ("Ada's helpers were cut off. Resume what's left?", card.message.as_str()));
        assert_eq!(card.key, Some(format!("loose-ends:{}", run.id)));
        assert_eq!(card.ask, CardAsk::Choices { choices: vec!["Resume what's left".into()], recommended: 0, details: vec![] });
        assert_eq!(card.proposal, Some(Proposal::Resume { helpers: vec!["Check the totals".into(), "npm test".into()] }));
        assert!(card.brief.iter().any(|r| r.text.contains("\"Check the totals\"") && r.text.contains("\"npm test\"")), "{:?}", card.brief);
        assert_eq!(run.needs_you, vec![message]);
    }

    #[test]
    fn a_run_without_stopped_helpers_or_that_failed_anyway_is_left_as_it_was() {
        let mut run = succeeded();
        let before = run.clone();
        assert_eq!(flag_loose_ends(&mut run, claude::stopped_helper_names("warning: a slow disk"), "Ada"), None);
        assert_eq!(run, before);
        let mut failed = succeeded();
        failed.state = RunState::Failed;
        let before = failed.clone();
        assert_eq!(flag_loose_ends(&mut failed, claude::stopped_helper_names(CUT_OFF), "Ada"), None, "its failure reaches you already");
        assert_eq!(failed, before);
    }

    /// An office in `dir` whose queue never starts, holding `run` of `e` with its loose ends flagged.
    async fn loose_office(dir: &Path, e: &Employee, run: &mut Run) -> Office {
        flag_loose_ends(run, claude::stopped_helper_names(CUT_OFF), &e.name);
        run.employee_id = e.id.clone();
        run.started_at = Some(run.created_at);
        run.ended_at = Some(now());
        held(dir, e, &[run]).await
    }

    /// How many runs `e` has, of every kind.
    fn runs_of(office: &Office, e: &Employee) -> usize {
        office.db().recent_runs(Some(&e.id), 100).unwrap().len()
    }

    #[tokio::test]
    async fn resume_starts_one_run_that_finishes_only_the_stopped_helpers_work() {
        let dir = temp_dir("loose-resume");
        let ada = fixtures::employee();
        let mut run = succeeded();
        let office = loose_office(&dir, &ada, &mut run).await;
        let told = office.answer_card(&run.id, 0, CardReply::Choice { index: 0 }).unwrap();
        assert_eq!(told.len(), 1);
        assert_eq!(told[0].employee_id, ada.id);
        assert!(matches!(&told[0].kind, RunKind::Reply { to_run_id, card: true, .. } if *to_run_id == run.id));
        let prompt = &told[0].prompt;
        for said in ["\"Check the totals\"", "\"npm test\"", "Finish only their work", "never do any of it twice"] {
            assert!(prompt.contains(said), "{said} in {prompt}");
        }
        assert!(office.answer_card(&run.id, 0, CardReply::Choice { index: 0 }).is_err(), "a second tap is turned away");
        assert_eq!(runs_of(&office, &ada), 2, "the run and its one follow-up");
    }

    #[tokio::test]
    async fn later_on_loose_ends_puts_them_off_as_on_any_card() {
        let dir = temp_dir("loose-later");
        let ada = fixtures::employee();
        let mut run = succeeded();
        let office = loose_office(&dir, &ada, &mut run).await;
        let later = now() + chrono::Duration::days(1);
        let told = office.answer_card(&run.id, 0, CardReply::Later { until: later }).unwrap();
        assert_eq!(told.len(), 1, "the employee hears it was put off, as on any card");
        assert!(told[0].prompt.contains("Later:") && !told[0].prompt.contains("Finish only"), "{}", told[0].prompt);
        assert_eq!(office.run(&run.id).unwrap().cards[0].back_at, Some(later));
        let resumed = office.answer_card(&run.id, 0, CardReply::Choice { index: 0 }).unwrap();
        assert!(resumed.len() == 1 && resumed[0].prompt.contains("Finish only their work"), "a card put off still takes Resume");
    }

    #[tokio::test]
    async fn dismissing_loose_ends_starts_no_run() {
        let dir = temp_dir("loose-dismiss");
        let ada = fixtures::employee();
        let mut run = succeeded();
        let office = loose_office(&dir, &ada, &mut run).await;
        assert!(office.answer_card(&run.id, 0, CardReply::Reject).unwrap().is_empty());
        let stored = office.run(&run.id).unwrap();
        assert_eq!(stored.cards[0].answer.as_ref().map(|a| (a.how, a.text.as_str())), Some((AnswerHow::Rejected, "")));
        assert!(!stored.has_open_card(), "the card is closed");
        assert_eq!(runs_of(&office, &ada), 1);
    }

    #[tokio::test]
    async fn closing_loose_ends_with_close_ask_starts_no_run() {
        let dir = temp_dir("loose-close-ask");
        let ada = fixtures::employee();
        let mut run = succeeded();
        let office = loose_office(&dir, &ada, &mut run).await;
        let key = format!("loose-ends:{}", run.id);
        assert_eq!(office.close_ask_tool(&ada, &key, "A later run did it.").unwrap()["closed"], 1);
        let stored = office.run(&run.id).unwrap();
        assert_eq!(stored.cards[0].answer.as_ref().map(|a| a.how), Some(AnswerHow::Withdrawn));
        assert!(!stored.has_open_card(), "the card is closed");
        assert_eq!(runs_of(&office, &ada), 1, "no resume run");
    }

    /// Runs `kind` for Ada to its end on a Claude Code that reports "Done." and prints `stderr`: the run as it was
    /// saved, and the desktop notifications it sent.
    #[cfg(unix)]
    async fn run_to_its_end(name: &str, kind: RunKind, stderr: &str) -> (Run, Vec<String>) {
        let dir = temp_path(name);
        let ada = fixtures::employee();
        fs::create_dir_all(&dir).unwrap();
        Store::open(&dir.join("office.db")).unwrap().save_employee(&ada).unwrap();
        let told = Arc::new(fixtures::Told::default());
        let office = Office::open(dir.clone(), told.clone(), Build::new("0.0.0".into())).await.unwrap();
        *lock(&office.0.account) = Some((now(), None));
        own_skills::scaffold_role_skill(&office.skills_dir(&ada.id), &ada, &[]).unwrap();
        fs::write(dir.join("stderr.txt"), stderr).unwrap();
        claude_script(&office, &dir, &format!("cat <<'EOF'\n{}\nEOF\ncat \"$(dirname \"$0\")/stderr.txt\" >&2\n", result_line("Done.")));
        let run = queue(&office, &ada, kind, None, RunState::Queued);
        let (started, _) = office.claim_runnable().unwrap();
        assert_eq!(started.len(), 1);
        office.clone().execute(started[0].clone()).await;
        let run = office.run(&run.id).unwrap();
        let told = lock(&told.0).clone();
        (run, told)
    }

    /// Starts a conversation with Ada on a Claude Code that runs `script` (sh, with `$d` its folder), without waiting
    /// for its end.
    #[cfg(unix)]
    async fn talking_to(name: &str, script: &str) -> (TempFolder, Office, Run, tokio::task::JoinHandle<()>) {
        running(name, task("Run the tests"), script).await
    }

    /// Starts a run of `kind` as `talking_to` does.
    #[cfg(unix)]
    async fn running(name: &str, kind: RunKind, script: &str) -> (TempFolder, Office, Run, tokio::task::JoinHandle<()>) {
        let dir = temp_path(name);
        let ada = fixtures::employee();
        let office = claiming_office(&dir, &[&ada]).await;
        claude_script(&office, &dir, &format!("d=\"$(dirname \"$0\")\"\n{script}"));
        let run = queue(&office, &ada, kind, None, RunState::Queued);
        let (started, _) = office.claim_runnable().unwrap();
        assert_eq!(started.len(), 1);
        let ending = tokio::spawn(office.clone().execute(started[0].clone()));
        (dir, office, run, ending)
    }

    fn helpers_line(tasks: Value) -> String {
        json!({ "type": "system", "subtype": "background_tasks_changed", "tasks": tasks }).to_string()
    }

    fn result_line(text: &str) -> String {
        json!({ "type": "result", "subtype": "success", "is_error": false, "num_turns": 1, "duration_ms": 900, "result": text }).to_string()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn your_next_message_goes_into_a_run_that_replied_while_its_helpers_still_work() {
        let tests = helpers_line(json!([{ "task_id": "b1", "task_type": "local_bash", "description": "npm test" }]));
        let script = format!(
            "read -r prompt\ncat <<'EOF'\n{tests}\n{}\nEOF\nread -r message\nprintf '%s\\n' \"$message\" > \"$d/heard.txt\"\nprintf '%s\\n' \"$message\" | sed 's/^{{/{{\"isReplay\":true,/'\ncat <<'EOF'\n{}\n{}\nEOF\ncat > /dev/null\n",
            result_line("Started the tests."),
            helpers_line(json!([])),
            result_line("The tests pass."),
        );
        let (dir, office, run, ending) = talking_to("helpers-reply", &script).await;
        let transcript = office.run_dir(&run.id).join(TRANSCRIPT);
        while !fs::read_to_string(&transcript).unwrap_or_default().contains("Started the tests.") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;

        let went_into = office.reply_to_run(&run.id, "Run the linter too.", false, vec![]).unwrap();
        assert_eq!(went_into.id, run.id, "it went into the run that replied, rather than waiting behind it");
        tokio::time::timeout(Duration::from_secs(20), ending).await.expect("the run ends once its helpers are done").unwrap();
        assert!(fs::read_to_string(dir.join("heard.txt")).unwrap().contains("Run the linter too."));
        let ran = office.run(&run.id).unwrap();
        assert_eq!((ran.state, ran.loose_ends), (RunState::Succeeded, None));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_run_whose_sub_agent_answered_before_its_helpers_is_sent_back_to_finish() {
        // A panel sub-agent starts its judges in the background and answers before they finish. Each judge's notice
        // wakes the employee, who says how many are done and stops on "being scored now", with nothing scoring it.
        let panel = json!({ "task_id": "a1", "task_type": "local_agent", "description": "Score the panel" });
        let judge = |id: &str| json!({ "task_id": id, "task_type": "local_agent", "description": format!("Judge {id}"), "parent_task_id": "a1" });
        let ended = |id: &str| json!({ "type": "system", "subtype": "task_notification", "task_id": id, "status": "completed" });
        let init = json!({ "type": "system", "subtype": "init", "session_id": "s-1", "model": "claude-test", "tools": [] });
        let noticed = |text: &str| {
            json!({ "type": "result", "subtype": "success", "is_error": false, "num_turns": 1, "duration_ms": 900, "result": text, "origin": { "kind": "task-notification" } }).to_string()
        };
        let before = [
            helpers_line(json!([panel])),
            result_line("The reviews are still running."),
            helpers_line(json!([panel, judge("j1"), judge("j2")])),
            ended("a1").to_string(),
            helpers_line(json!([judge("j1"), judge("j2")])),
            ended("j1").to_string(),
            helpers_line(json!([judge("j2")])),
            init.to_string(),
            noticed("One of two judges is done."),
            ended("j2").to_string(),
            helpers_line(json!([])),
            init.to_string(),
            noticed("Both judges are done, and the panel is being scored now."),
        ];
        let after = [init.to_string(), result_line("The panel scored the draft 7 of 10.\nBoth judges flagged the opening line.")];
        let script = format!(
            "read -r prompt\ncat <<'EOF'\n{}\nEOF\nread -r message\nprintf '%s\\n' \"$message\" > \"$d/heard.txt\"\nprintf '%s\\n' \"$message\" | sed 's/^{{/{{\"isReplay\":true,/'\ncat <<'EOF'\n{}\nEOF\ncat > /dev/null\n",
            before.join("\n"),
            after.join("\n"),
        );
        let (dir, office, run, ending) = talking_to("helpers-unfinished", &script).await;
        tokio::time::timeout(Duration::from_secs(20), ending).await.expect("the run ends once its work is finished").unwrap();
        let heard = fs::read_to_string(dir.join("heard.txt")).unwrap();
        assert!(heard.contains(r#"\"Score the panel\" answered before the helpers it started had finished"#), "{heard}");
        let ran = office.run(&run.id).unwrap();
        assert_eq!((ran.state, ran.loose_ends, ran.cards.len()), (RunState::Succeeded, None, 0));
        assert_eq!(ran.summary.as_deref(), Some("The panel scored the draft 7 of 10.\nBoth judges flagged the opening line."), "the report it finished with");
        let transcript = fs::read_to_string(office.run_dir(&run.id).join(TRANSCRIPT)).unwrap();
        assert!(!transcript.contains("answered before the helpers"), "OmegaStar's note is not a message of yours");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_run_whose_helpers_outlast_the_wait_stops_them_and_says_so() {
        let tasks = helpers_line(json!([
            { "task_id": "b1", "task_type": "local_bash", "description": "npm test" },
            { "task_id": "b2", "task_type": "local_bash", "description": "watch the logs", "parent_task_id": "a1" },
        ]));
        let script = format!(
            "read -r prompt\ncat <<'EOF'\n{tasks}\n{}\nEOF\nwhile read -r line; do printf '%s\\n' \"$line\" >> \"$d/stops.txt\"; done\n",
            result_line("Started the tests."),
        );
        let (dir, office, run, ending) = talking_to("helpers-wait", &script).await;
        tokio::time::timeout(Duration::from_secs(20), ending).await.expect("the run ends after the wait").unwrap();
        let stops: Vec<Value> = fs::read_to_string(dir.join("stops.txt")).unwrap_or_default().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        let stopped: Vec<&str> = stops.iter().filter(|s| s["request"]["subtype"] == "stop_task").filter_map(|s| s["request"]["task_id"].as_str()).collect();
        assert_eq!(stopped, ["b1", "b2"]);
        let ran = office.run(&run.id).unwrap();
        assert_eq!((ran.state, ran.loose_ends), (RunState::Succeeded, Some(vec!["npm test".to_string()])), "the helper a helper started is not named");
        assert!(ran.summary.as_deref().unwrap_or_default().contains("\"npm test\""), "{:?}", ran.summary);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_turn_claude_code_starts_by_itself_is_not_cut_off_by_the_wait() {
        let both = helpers_line(json!([
            { "task_id": "b1", "task_type": "local_bash", "description": "npm test" },
            { "task_id": "b2", "task_type": "local_bash", "description": "npm run lint" },
        ]));
        let lint = helpers_line(json!([{ "task_id": "b2", "task_type": "local_bash", "description": "npm run lint" }]));
        let init = json!({ "type": "system", "subtype": "init", "session_id": "s-1", "model": "claude-test", "tools": [] });
        let script = format!(
            "read -r prompt\ncat <<'EOF'\n{both}\n{}\nEOF\nsleep 1\ncat <<'EOF'\n{lint}\n{init}\nEOF\nsleep 4\ncat <<'EOF'\n{}\n{}\nEOF\ncat > \"$d/stdin.txt\"\n",
            result_line("Started the tests and the lint."),
            result_line("The tests pass."),
            helpers_line(json!([])),
        );
        let (dir, office, run, ending) = talking_to("helpers-own-turn", &script).await;
        tokio::time::timeout(Duration::from_secs(20), ending).await.expect("the run ends once its helpers are done").unwrap();
        let stdin = fs::read_to_string(dir.join("stdin.txt")).unwrap_or_default();
        assert!(!stdin.contains("stop_task"), "a helper was stopped while its turn ran: {stdin}");
        assert_eq!(office.run(&run.id).unwrap().loose_ends, None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_run_that_ends_with_helpers_stopped_is_flagged_and_raises_its_one_card() {
        let (run, told) = run_to_its_end("loose-routine", scheduled(0), CUT_OFF).await;
        assert_eq!(run.state, RunState::Succeeded);
        assert_eq!(run.loose_ends, Some(vec!["Check the totals".to_string(), "npm test".to_string()]));
        assert_eq!(run.cards.len(), 1);
        assert_eq!(told, vec![run.cards[0].message.clone()], "a routine's card reaches you on the desktop");

        let (run, told) = run_to_its_end("loose-conversation", task("Close the month"), CUT_OFF).await;
        assert!(run.loose_ends.is_some() && run.cards.len() == 1);
        assert_eq!(told, Vec::<String>::new(), "in a conversation you are in, the card shows anyway");

        let (run, told) = run_to_its_end("loose-none", scheduled(0), "warning: a slow disk").await;
        assert_eq!((run.state, run.loose_ends, run.cards.len(), run.summary.as_deref()), (RunState::Succeeded, None, 0, Some("Done.")));
        assert!(told.is_empty() && run.needs_you.is_empty());
    }

    /// What Claude Code prints as an employee writes `text` and ends its turn: piece by piece, whole, and the result.
    #[cfg(unix)]
    fn spoken_turn(text: &str) -> String {
        let pieces = text.split_inclusive(' ').map(|t| json!({ "type": "stream_event", "event": { "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": t } } }).to_string());
        let whole = json!({ "type": "assistant", "message": { "content": [{ "type": "text", "text": text }] } }).to_string();
        pieces.chain([whole, result_line(text)]).collect::<Vec<_>>().join("\n")
    }

    /// Sh that reads the run's next message into `heard.txt`, and answers with `turn`.
    #[cfg(unix)]
    fn answers(turn: &str) -> String {
        format!("read -r message\nprintf '%s\\n' \"$message\" >> \"$d/heard.txt\"\nprintf '%s\\n' \"$message\" | sed 's/^{{/{{\"isReplay\":true,/'\ncat <<'EOF'\n{turn}\nEOF\n")
    }

    /// Lets `office` call a linked test phone whose ear hears `says`, and waits until `run` can use its tools. The
    /// pairing is in the folder of the fixture, and the voice is the one calls speak in.
    #[cfg(unix)]
    async fn with_a_phone(office: &Office, run: &Run, says: &[&str]) -> (crate::remote::fixture::Fixture, crate::remote::tests::Phone, Arc<crate::calls::tests::Hummer>) {
        use crate::calls::{self, Calls};
        let (f, _, remote, mut app) = crate::remote::tests::linked(&run.id).await;
        app.rings_at("r1").await;
        let voice = calls::tests::Hummer::hearing(says);
        office.set_calls(Calls::new(remote, Arc::new(calls::tests::Loaded(voice.clone())), f.dir.clone(), "1.0.0".into()));
        let settings = AppSettings { calls: calls::tests::on(), ..office.settings().unwrap() };
        office.db().set_settings(&settings).unwrap();
        while lock(&office.0.active).get(&run.id).is_none_or(|a| a.input.is_none()) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        (f, app, voice)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_run_on_a_call_stays_open_speaks_what_it_writes_and_ends_with_its_report() {
        use crate::calls::{room::FromPhone, tests::Handset};
        let script = format!(
            "read -r prompt\nwhile [ ! -f \"$d/answered\" ]; do sleep 0.05; done\ncat <<'EOF'\n{}\nEOF\n{}{}cat > /dev/null\n",
            spoken_turn("Two orders came in twice. Shall I refund one?"),
            answers(&spoken_turn("I will refund the second one now.")),
            answers(&result_line("Refunded the second order.")),
        );
        let (dir, office, run, ending) = talking_to("call-open", &script).await;
        let (f, _app, voice) = with_a_phone(&office, &run, &["Go ahead", "Yes, refund it"]).await;
        let ada = Employee { voice: Some("maeve".into()), ..fixtures::employee() };
        let (answer, mut phone) = tokio::join!(office.call_tool(&run.id, &ada, "Two orders came in twice", "Hi, it is Ada.", ""), async {
            let mut phone = Handset::join(&f.dir).await;
            assert_eq!(phone.rings().await["run"], json!(run.id));
            phone.pick_up(false).await;
            phone.until_quiet().await;
            phone.say().await;
            phone
        });
        let answer = answer.unwrap();
        assert_eq!((&answer["answered"], &answer["said"], &answer["locked"]), (&json!(true), &json!("Go ahead"), &json!(false)));
        assert_eq!(*voice.loaded_as.lock().unwrap(), "maeve", "she speaks in her own voice");
        assert!(office.call_tool(&run.id, &ada, "Again", "Hi.", "").await.is_err(), "one call at a time");

        fs::write(dir.join("answered"), "").unwrap();
        while phone.until("say").await["text"] != "Shall I refund one?" {}
        phone.until_quiet().await;
        phone.say().await;
        while phone.until("say").await["text"] != "I will refund the second one now." {}
        phone.until_quiet().await;
        assert!(!ending.is_finished(), "its turn is over and its call is not");
        phone.send(FromPhone::Hangup { call: phone.call.clone() }).await;

        tokio::time::timeout(Duration::from_secs(20), ending).await.expect("the run ends after its call").unwrap();
        let heard = fs::read_to_string(dir.join("heard.txt")).unwrap();
        let heard: Vec<&str> = heard.lines().collect();
        assert!(heard.len() == 2 && heard[0].contains("Yes, refund it") && heard[1].contains("OmegaStar: They hung up."), "{heard:?}");
        let ran = office.run(&run.id).unwrap();
        assert_eq!((ran.state, ran.summary.as_deref()), (RunState::Succeeded, Some("Refunded the second order.")), "the report leaves out what was said on the call");
        let transcript = fs::read_to_string(office.run_dir(&run.id).join(TRANSCRIPT)).unwrap();
        assert!(transcript.contains("Yes, refund it") && !transcript.contains("They hung up"), "your words are in the thread, and OmegaStar's note is not yours");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn hanging_up_says_the_last_words_and_the_same_turn_writes_the_report() {
        use crate::calls::{room::Ending, tests::Handset};
        let script = format!("read -r prompt\nwhile [ ! -f \"$d/hung-up\" ]; do sleep 0.05; done\ncat <<'EOF'\n{}\nEOF\ncat > /dev/null\n", result_line("Paused the sale."));
        let (dir, office, run, ending) = talking_to("call-hang-up", &script).await;
        let (f, _app, _) = with_a_phone(&office, &run, &["Pause it"]).await;
        let ada = fixtures::employee();
        assert!(office.hang_up_tool(&run.id, "Bye.").await.is_err(), "there is no call yet");
        let (answer, mut phone) = tokio::join!(office.call_tool(&run.id, &ada, "The sale", "Hi, it is Ada.", ""), async {
            let mut phone = Handset::join(&f.dir).await;
            phone.rings().await;
            phone.pick_up(false).await;
            phone.until_quiet().await;
            phone.say().await;
            phone
        });
        assert_eq!(answer.unwrap()["said"], "Pause it");
        let (hung_up, again, _) = tokio::join!(office.hang_up_tool(&run.id, "Pausing it now. Bye."), office.hang_up_tool(&run.id, "Bye again."), async {
            while phone.until("say").await["text"] != "Bye." {}
            assert_eq!(phone.until_end().await, Ending::Done);
        });
        assert_eq!(hung_up.unwrap()["ended"], true);
        assert!(again.is_err(), "the first one is still waiting for how the call ends");
        fs::write(dir.join("hung-up"), "").unwrap();
        tokio::time::timeout(Duration::from_secs(20), ending).await.expect("the run ends after its call").unwrap();
        assert_eq!(office.run(&run.id).unwrap().summary.as_deref(), Some("Paused the sale."));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn turning_calls_off_in_settings_ends_the_call_and_the_run_reports() {
        use crate::calls::{room::Ending, tests::Handset};
        let script = format!("read -r prompt\n{}cat > /dev/null\n", answers(&result_line("Left the sale as it was.")));
        let (dir, office, run, ending) = talking_to("call-off", &script).await;
        let (f, _app, _) = with_a_phone(&office, &run, &["Go on"]).await;
        let ada = fixtures::employee();
        let (answer, mut phone) = tokio::join!(office.call_tool(&run.id, &ada, "The sale", "Hi, it is Ada.", ""), async {
            let mut phone = Handset::join(&f.dir).await;
            phone.rings().await;
            phone.pick_up(false).await;
            phone.until_quiet().await;
            phone.say().await;
            phone
        });
        assert_eq!(answer.unwrap()["said"], "Go on");
        office.save_settings(AppSettings { calls: CallSettings::default(), ..office.settings().unwrap() }).unwrap();
        assert_eq!(phone.until("say").await["text"], "Calls were just turned off, so I have to go.");
        assert_eq!(phone.until_end().await, Ending::Done);
        tokio::time::timeout(Duration::from_secs(20), ending).await.expect("the run ends after its call").unwrap();
        assert!(fs::read_to_string(dir.join("heard.txt")).unwrap().contains("They turned calls off on this computer."));
        assert_eq!(office.run(&run.id).unwrap().summary.as_deref(), Some("Left the sale as it was."));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn quiet_hours_hold_back_a_routine_until_you_ask_it_to_call() {
        let ada = fixtures::employee();
        for (name, kind, asked) in [("call-quiet", scheduled(0), false), ("call-asked", task("Call me"), true)] {
            let (_dir, office, run, ending) = running(name, kind, "read -r prompt\ncat > /dev/null\n").await;
            let (_f, _app, _) = with_a_phone(&office, &run, &[]).await;
            let minute = crate::local_minute();
            let calls = CallSettings { on: true, quiet: Some(QuietHours { start_minute: minute, end_minute: (minute + 60) % (24 * 60) }) };
            let settings = AppSettings { calls, ..office.settings().unwrap() };
            office.db().set_settings(&settings).unwrap();
            // A call that rings has no answer yet.
            let answer = || tokio::time::timeout(Duration::from_millis(500), office.call_tool(&run.id, &ada, "The sale", "Hi.", ""));
            if !asked {
                assert_eq!(answer().await.unwrap().unwrap()["why"], "quiet", "nobody asked a routine to call");
                assert!(office.steer(&run.id, "Call me about it", Sent::Typed));
            }
            assert!(answer().await.is_err(), "{name}: it rings, for you asked");
            ending.abort();
        }
    }
}
