//! Hand-offs between employees: delegating, asking a colleague, sharing news and awaiting reports; the loop guard that
//! paces them; and how their reports are held, brought home and caught up on, with where each hand-off began.

use super::*;
use crate::cards;

/// The loop guard: once a chain holds PAIR_HANDOFFS asks between the same two employees within PAIR_WINDOW, or
/// CHAIN_HANDOFFS hand-offs in all, the next hand-off waits PAUSE and goes as a chain of its own. Answers never count,
/// and delegated work counts only toward the chain: the daily cap on tasks covers it. Once it paused PAUSES_PER_DAY
/// asks between the same two employees in a day, it stops the next one between them.
const PAIR_HANDOFFS: usize = 6;
const PAIR_WINDOW: chrono::Duration = chrono::Duration::hours(2);
const CHAIN_HANDOFFS: usize = 40;
const PAUSE: chrono::Duration = chrono::Duration::hours(1);
const PAUSES_PER_DAY: u32 = 2;
/// Most runs the walk up a chain of hand-offs goes through, against a damaged trail.
const CHAIN_HOPS: usize = 64;
/// Most tasks a manager hands one report in a day.
pub(super) const TASKS_PER_DAY: u32 = 4;
/// Reports held for a manager reach them in one run once this long passes without another, and never later than
/// HOLD_MAX after the first.
const HOLD: chrono::Duration = chrono::Duration::minutes(30);
const HOLD_MAX: chrono::Duration = chrono::Duration::hours(2);
/// An answer resumes the asker's session only while that is under a day old and its context under this.
const FRESH_TOKENS: u64 = 120_000;
/// An answer whose run failed goes again this many more times, each after REDELIVER_AFTER.
pub(super) const REDELIVERIES: u32 = 2;
const REDELIVER_AFTER: chrono::Duration = chrono::Duration::minutes(10);
/// Under Claude Code's 300 s idle abort, so a wait never races it.
const AWAIT_LIMIT: Duration = Duration::from_secs(240);
/// Most runs `source_chain` walks back through hand-offs.
const SOURCE_HOPS: usize = 12;
/// What `ask_colleague` takes as `to` for news to every colleague.
const EVERYONE: &str = "everyone";

/// How a hand-off goes beyond who and what: `key` says which hand-off it is, so the asker's repeat with the same key joins
/// their one still queued or running instead of starting another; with `quiet` its report waits for the asker's next
/// run; `work` is the id of the piece of work it joins, when not the asking run's.
#[derive(Debug, Default, Clone, Copy)]
pub struct Handoff<'a> {
    pub key: &'a str,
    pub quiet: bool,
    pub work: &'a str,
}

impl Office {
    /// Hands a direct report a task. Refuses one who is working further up this chain (they would wait on each
    /// other) and a fifth task in a day, except in a conversation you are in, joins a task of the caller's with the
    /// same key that is still queued or running (`same_work`), and pauses one the loop guard stops. A join starts no
    /// run, so on purpose it counts toward neither the daily cap nor the loop guard.
    pub fn delegate(&self, caller_run: &str, caller: &Employee, to: &str, task: &str, how: Handoff) -> Result<Value> {
        if task.trim().is_empty() {
            return Err(AppError::invalid("task is empty"));
        }
        let at = now();
        let key = handoff_key(how.key);
        let (report, run, joined, ahead, place) = {
            let db = self.db();
            let work = super::work::named_work(&db, &caller.id, how.work)?;
            let into = match &work { Some(w) => Some(w.clone()), None => db.default_work(caller_run)? };
            let reports: Vec<Employee> = db.employees()?.into_iter().filter(|e| e.reports_to(&caller.id)).collect();
            let report = find_employee(&reports, to)
                .ok_or_else(|| AppError::invalid(format!("'{to}' is not one of your direct reports. Call team() for the list.")))?
                .clone();
            let (up, chain) = chain_up(&db, caller_run)?;
            if waiting_up(&up, &report.id) {
                return Err(AppError::invalid(format!(
                    "{} is already waiting on you further up this chain, so they cannot take this now. Finish with what you have, and say in your report what you still need from them.",
                    report.name
                )));
            }
            let here = up.first().map(|r| super::conversation_of(&db, r)).transpose()?.flatten();
            let conversation = here.is_some();
            let (run, joined) = match key.as_deref().map(|k| same_work(&db, &caller.id, &report.id, k, true, into.as_deref())).transpose()?.flatten() {
                Some(r) => join(&db, r, &caller.name, task.trim(), true, how, into.clone())?,
                None => {
                    if !conversation && db.delegated_since(&caller.id, &report.id, day_start(at, &office_zone(&db)?))? >= TASKS_PER_DAY {
                        return Err(AppError::invalid(format!(
                            "{} already has {TASKS_PER_DAY} tasks from you today. Put the rest in your plan for tomorrow.",
                            report.name
                        )));
                    }
                    let mut run = Run::new(&report.id, RunKind::Delegated { parent_run_id: caller_run.to_string() }, task.trim().to_string(), at);
                    (run.key, run.quiet, run.work) = (key, how.quiet, work);
                    guard(&db, &mut run, chain, caller, &report)?;
                    (run, None)
                }
            };
            let ahead = queue_ahead(&db, &run, at)?;
            let place = if joined.is_some() { comes_back(&db, &run, here.as_deref())? } else { (conversation, !conversation, false) };
            // Into the queue before the store is let go, so a repeat at the same moment finds it and joins it.
            if joined.is_none() {
                db.insert_run(&run, &run.id)?;
            }
            (report, run, joined, ahead, place)
        };
        #[cfg(test)]
        line_up(caller_run);
        let (conversation, held, elsewhere) = place;
        let back = handoff_note(&report.name, "Their report", ahead, conversation, held, run.quiet, elsewhere);
        let (run, note) = match joined {
            Some(added) => {
                let note = format!("{} {back}", self.pass_on(&run, added, caller_run, caller, &report.name, task.trim())?);
                (run, note)
            }
            None => {
                let run = self.queued(run)?;
                let note = match run.not_before {
                    Some(t) => paused_note(&report.name, "Their report", t, &self.settings()?.zone()),
                    None => back,
                };
                (run, note)
            }
        };
        self.append_event(
            caller_run,
            RunEvent::Delegated { child_run_id: run.id.clone(), employee_id: report.id.clone(), task: task.trim().to_string() },
        );
        Ok(json!({ "runId": run.id, "employee": report.name, "state": run.state, "note": note }))
    }

    /// Asks any other agent one question, with kind "task" hands them a task, or with kind "info" leaves them
    /// news that starts no run (`share_news`). Refuses a colleague who is working further up this chain (they
    /// would wait on each other), joins a request of the caller's with the same key that is still queued or running
    /// (`same_work`) or, keys apart, one they have not started yet, and pauses a hand-off the loop guard stops.
    pub fn ask_colleague(&self, caller_run: &str, caller: &Employee, to: &str, question: &str, kind: &str, how: Handoff) -> Result<Value> {
        let task = kind == "task";
        if question.trim().is_empty() {
            return Err(AppError::invalid(if task { "task is empty" } else if kind == "info" { "the news is empty" } else { "question is empty" }));
        }
        if kind == "info" {
            return self.share_news(caller_run, caller, to, question.trim());
        }
        if to.trim().eq_ignore_ascii_case(EVERYONE) {
            return Err(AppError::invalid("Only news (kind info) goes to everyone. Ask one colleague at a time."));
        }
        let at = now();
        let what = if task { "Their report" } else { "The answer" };
        let key = handoff_key(how.key);
        let (colleague, run, joined, ahead, place) = {
            let db = self.db();
            let work = super::work::named_work(&db, &caller.id, how.work)?;
            let into = match &work { Some(w) => Some(w.clone()), None => db.default_work(caller_run)? };
            let others: Vec<Employee> = db.employees()?.into_iter().filter(|e| e.id != caller.id).collect();
            let colleague = colleague_in(&others, to)?;
            let (up, chain) = chain_up(&db, caller_run)?;
            if waiting_up(&up, &colleague.id) {
                return Err(AppError::invalid(format!(
                    "{} is already waiting on you further up this chain, so they cannot answer now. Answer with what you have, and say in your report what you still need from them.",
                    colleague.name
                )));
            }
            let here = up.first().map(|r| super::conversation_of(&db, r)).transpose()?.flatten();
            // Without the same key, a request of the caller's they have not started yet takes this one too, when both
            // came from the same place, belong to the same piece of work and no two keys tell them apart, so one answer
            // covers both and goes where the first would have.
            let earlier = match key.as_deref().map(|k| same_work(&db, &caller.id, &colleague.id, k, false, into.as_deref())).transpose()?.flatten() {
                Some(r) => Some(r),
                None => {
                    let asked_in = |r: &Run| Ok::<_, AppError>(r.parent_run_id().and_then(|p| inbox::run_of(&db, p)).map(|p| super::conversation_of(&db, &p)).transpose()?.flatten());
                    let mut earlier = None;
                    for r in db.active_runs_of(&colleague.id)? {
                        let fits = untouched(&r)
                            && matches!(&r.kind, RunKind::Asked { asked_by, .. } if *asked_by == caller.id)
                            && (r.key.is_none() || key.is_none())
                            && same_piece(&r, into.as_deref());
                        if fits && asked_in(&r)? == here {
                            earlier = Some(r);
                            break;
                        }
                    }
                    earlier
                }
            };
            let (run, joined) = match earlier {
                Some(r) => join(&db, r, &caller.name, question.trim(), task, how, into.clone())?,
                None => {
                    let kind = RunKind::Asked { parent_run_id: caller_run.to_string(), asked_by: caller.id.clone(), task };
                    let mut run = Run::new(&colleague.id, kind, question.trim().to_string(), at);
                    (run.key, run.quiet, run.work) = (key, how.quiet, work);
                    guard(&db, &mut run, chain, caller, &colleague)?;
                    (run, None)
                }
            };
            let ahead = queue_ahead(&db, &run, at)?;
            let place = if joined.is_some() { comes_back(&db, &run, here.as_deref())? } else { (here.is_some(), false, false) };
            // Into the queue before the store is let go, so a repeat at the same moment finds it and joins it.
            if joined.is_none() {
                db.insert_run(&run, &run.id)?;
            }
            (colleague, run, joined, ahead, place)
        };
        #[cfg(test)]
        line_up(caller_run);
        let (conversation, held, elsewhere) = place;
        let back = handoff_note(&colleague.name, what, ahead, conversation, held, run.quiet, elsewhere);
        let (run, note) = match joined {
            Some(added) => {
                let note = format!("{} {back}", self.pass_on(&run, added, caller_run, caller, &colleague.name, question.trim())?);
                (run, note)
            }
            None => {
                let run = self.queued(run)?;
                let note = match run.not_before {
                    Some(t) => paused_note(&colleague.name, what, t, &self.settings()?.zone()),
                    None => back,
                };
                (run, note)
            }
        };
        self.append_event(
            caller_run,
            RunEvent::Asked { child_run_id: run.id.clone(), employee_id: colleague.id.clone(), question: question.trim().to_string(), task },
        );
        Ok(json!({ "runId": run.id, "colleague": colleague.name, "state": run.state, "note": note }))
    }

    /// Leaves news from `caller_run` for one colleague, or with `to` "everyone" for every colleague: it starts no run
    /// and nothing comes back. Each reads it at the top of their next run (`catch_up`), or inside `caller_run`'s report
    /// when that comes back to them first (`sent_news`).
    fn share_news(&self, caller_run: &str, caller: &Employee, to: &str, text: &str) -> Result<Value> {
        let names: Vec<String> = {
            let db = self.db();
            let others: Vec<Employee> = db.employees()?.into_iter().filter(|e| e.id != caller.id).collect();
            let to = if to.trim().eq_ignore_ascii_case(EVERYONE) { others } else { vec![colleague_in(&others, to)?] };
            if to.is_empty() {
                return Err(AppError::invalid("You have no colleagues to tell."));
            }
            let at = now();
            db.tx(|| {
                for e in &to {
                    let news = News { id: uuid::Uuid::new_v4().to_string(), employee_id: e.id.clone(), from: caller.id.clone(), text: text.to_string(), created_at: at, read_at: None, read_in: None, sent_in: Some(caller_run.to_string()), task: None };
                    db.save_news(&news)?;
                }
                Ok(())
            })?;
            to.into_iter().map(|e| e.name).collect()
        };
        let note = format!("OmegaStar shows this to {} at the top of their next run. It starts no run, and nothing comes back.", cards::listed(&names));
        Ok(json!({ "told": names, "note": note }))
    }

    pub async fn await_reports(&self, caller: &Employee, run_ids: &[String]) -> Result<Value> {
        let mut rx = self.0.finished.subscribe();
        let deadline = tokio::time::Instant::now() + AWAIT_LIMIT;
        loop {
            let runs = {
                let db = self.db();
                let mut v = vec![];
                for id in run_ids {
                    let r = db.run(id)?.ok_or_else(|| AppError::not_found(format!("run {id} not found")))?.run;
                    let parent_ok = r.parent_run_id().and_then(|p| inbox::run_of(&db, p)).map(|p| p.employee_id == caller.id);
                    if parent_ok != Some(true) {
                        return Err(AppError::invalid(format!("run {id} was not delegated or asked by you")));
                    }
                    v.push(r);
                }
                v
            };
            let done = runs.iter().all(|r| r.state.is_finished());
            if done || tokio::time::Instant::now() >= deadline {
                self.mark_delivered(runs.iter().filter(|r| r.state.is_finished()).map(|r| r.id.as_str()))?;
                let names: HashMap<String, String> = self.db().employees()?.into_iter().map(|e| (e.id, e.name)).collect();
                let db = self.db();
                let reports = runs
                    .iter()
                    .map(|r| {
                        let mut report = json!({
                            "runId": r.id, "employee": names.get(&r.employee_id), "state": r.state,
                            "summary": r.summary, "error": r.error,
                        });
                        let back = r.state.is_finished() && r.state != RunState::Cancelled;
                        let sent = if back { sent_news(&db, r, &caller.id, now())? } else { vec![] };
                        if !sent.is_empty() {
                            report["news"] = json!(sent);
                        }
                        Ok(report)
                    })
                    .collect::<Result<Vec<Value>>>()?;
                let note = if done {
                    "All reports are in."
                } else {
                    "Some runs are still going. Each comes back to you when it finishes, so you can finish now; call await_reports again only if you need it in this run."
                };
                return Ok(json!({ "reports": reports, "note": note }));
            }
            let _ = tokio::time::timeout_at(deadline, rx.changed()).await;
        }
    }

    /// Records that these finished answers and reports reached whoever handed them over.
    fn mark_delivered<'a>(&self, run_ids: impl Iterator<Item = &'a str>) -> Result<()> {
        let db = self.db();
        for id in run_ids {
            if let Some(mut r) = db.run(id)?.map(|d| d.run) {
                if matches!(r.kind, RunKind::Asked { .. } | RunKind::Delegated { .. }) && r.delivered_at.is_none() {
                    r.delivered_at = Some(now());
                    db.save_run(&r)?;
                }
            }
        }
        Ok(())
    }

    /// Brings every finished answer or report whose asker's run ended without collecting it to the
    /// asker, as an Answered run, or holds it for them (`hold`), and queues a failed answer again. Called
    /// whenever a run ends, since either side can end last; the check and `delivered_at` happen under one
    /// lock, so each is delivered exactly once.
    pub(super) fn deliver_answers(&self, ended: &Run) -> Result<()> {
        let due = due_answers(&self.db(), ended)?;
        for (run, session) in due {
            if run.redelivered > 0 {
                self.enqueue_retry(run, session, &ended.id)?;
            } else {
                self.enqueue(run, session)?;
            }
        }
        Ok(())
    }

    /// Sends `caller`'s further words `text` from `caller_run` into `earlier`, the hand-off to `to` they join, as it
    /// works, unless `join` already added them to its prompt (`added`). When the run cannot take them in, they are left
    /// as news for `to`'s next run instead, so they are never lost. The start of the note to the caller: where the words went.
    fn pass_on(&self, earlier: &Run, added: bool, caller_run: &str, caller: &Employee, to: &str, text: &str) -> Result<String> {
        let from = &caller.name;
        self.sink().run_updated(earlier);
        if added {
            return Ok(format!("{to} had not started your earlier request yet, so OmegaStar added this one to it, and one answer covers both."));
        }
        if self.tell(&earlier.id, &format!("{from} added this to the work you are doing for them:\n\n{}", claude::untagged(text))) {
            return Ok(format!("{to} is already working on your earlier request with this key, so OmegaStar passed this on to it instead of starting another, and one answer covers both."));
        }
        let text = format!(
            "{from} added this to their request \"{}\" while you were working on it, too late for that run to hear it. Do what it asks that your report did not cover, and tell {from} you did:\n\n{text}",
            claude::clip(&earlier.prompt, 80)
        );
        let news = News { id: uuid::Uuid::new_v4().to_string(), employee_id: earlier.employee_id.clone(), from: caller.id.clone(), text, created_at: now(), read_at: None, read_in: None, sent_in: Some(caller_run.to_string()), task: None };
        self.db().save_news(&news)?;
        Ok(format!(
            "{to} is already working on your earlier request with this key, so OmegaStar started no second run. That run could not take this in while it works, so OmegaStar left it for {to} at the top of their next run, and the report on your earlier request may not cover it."
        ))
    }
}

/// Test seam: hand-offs from the runs listed here wait at their barrier once they have looked for earlier work to join
/// and let go of the store, so a test can line two up at that point.
#[cfg(test)]
static LINE_UP: Mutex<Vec<(String, Arc<std::sync::Barrier>)>> = Mutex::new(Vec::new());

/// Waits at the barrier `LINE_UP` lists for `caller_run`, if any.
#[cfg(test)]
fn line_up(caller_run: &str) {
    let barrier = lock(&LINE_UP).iter().find(|(id, _)| id == caller_run).map(|(_, b)| b.clone());
    if let Some(b) = barrier {
        b.wait();
    }
}

/// A hand-off key as `key` names it, so the same words match however they are typed: trimmed, lowercased, and each
/// run of whitespace one dash. None when empty.
fn handoff_key(key: &str) -> Option<String> {
    let k = key.split_whitespace().collect::<Vec<_>>().join("-").to_lowercase();
    (!k.is_empty()).then_some(k)
}

/// Where the report of `earlier`, the hand-off a repeat joins, really comes back, as `handoff_note` takes it: whether
/// into a conversation (`conversation_of` its asker's run), whether it is held (`held`), and whether that differs from
/// `here`, the conversation the repeat came from, if any.
fn comes_back(db: &Store, earlier: &Run, here: Option<&str>) -> Result<(bool, bool, bool)> {
    let Some(parent) = earlier.parent_run_id().map(|p| db.run(p)).transpose()?.flatten() else { return Ok((here.is_some(), false, false)) };
    let root = super::conversation_of(db, &parent.run)?;
    Ok((root.is_some(), held(db, earlier, &parent)?, root.as_deref() != here))
}

/// Whether a repeat in piece of work `work` may join hand-off `r`: unless both are in a piece and the pieces differ, so
/// each piece keeps the hand-offs made for it. One made before its asker started a piece joins it with the repeat (`join`).
fn same_piece(r: &Run, work: Option<&str>) -> bool {
    r.work.is_none() || work.is_none() || r.work.as_deref() == work
}

/// The hand-off of the same kind (a task delegated, with `delegated`, else a question or task asked) from `caller` to
/// `to` with this `key` in the same piece of work (`same_piece`) that is still queued or running, which a repeat joins.
fn same_work(db: &Store, caller: &str, to: &str, key: &str, delegated: bool, work: Option<&str>) -> Result<Option<Run>> {
    Ok(db.active_runs_of(to)?.into_iter().find(|r| {
        let lane = if delegated { matches!(r.kind, RunKind::Delegated { .. }) } else { matches!(r.kind, RunKind::Asked { .. }) };
        lane && r.key.as_deref() == Some(key) && same_piece(r, work) && r.parent_run_id().and_then(|p| inbox::run_of(db, p)).is_some_and(|p| p.employee_id == caller)
    }))
}

/// A repeat hand-off joining `earlier` instead of starting a run: while `earlier` has not started, `from`'s words `text`
/// are added to its prompt, and a task added to a question makes it one. Either way it takes the repeat's key when it
/// had none, and its piece of work `work` when it was in none, and its report starts a run unless both were quiet (`how`). With `Some(whether they were added)`, for
/// `Office::pass_on`, which sends them otherwise.
fn join(db: &Store, mut earlier: Run, from: &str, text: &str, task: bool, how: Handoff, work: Option<String>) -> Result<(Run, Option<bool>)> {
    let added = untouched(&earlier);
    let mut changed = false;
    if added {
        earlier.prompt = format!("{}\n\nLater, {from} added:\n\n{text}", earlier.prompt);
        if let RunKind::Asked { task: t, .. } = &mut earlier.kind {
            *t |= task;
        }
        changed = true;
    }
    if earlier.key.is_none() {
        earlier.key = handoff_key(how.key);
        changed |= earlier.key.is_some();
    }
    if earlier.work.is_none() && work.is_some() {
        earlier.work = work;
        changed = true;
    }
    if earlier.quiet && !how.quiet {
        earlier.quiet = false;
        changed = true;
    }
    if changed {
        db.save_run(&earlier)?;
    }
    Ok((earlier, Some(added)))
}

/// The note `delegate` and `ask_colleague` return: the hand-off comes back either way, so wait only for a quick
/// one. `ahead`: the runs ahead of it while its colleague is busy (`queue_ahead`). `conversation`: it was handed
/// over in a conversation you started, so it comes back there. `held`: a report held for your next run (`hold`).
/// `quiet`: it waits for your next run and starts none (`leave_report`). `elsewhere`: it joined an earlier request
/// whose report goes back where that came from, not where this one did (`comes_back`).
fn handoff_note(name: &str, what: &str, ahead: usize, conversation: bool, held: bool, quiet: bool, elsewhere: bool) -> String {
    let wait = match ahead {
        0 => String::new(),
        1 => format!("{name} is busy with other work: 1 run is ahead of this one, so this starts when that finishes. "),
        n => format!("{name} is busy with other work: {n} runs are ahead of this one, so this starts when those finish. "),
    };
    let back = if quiet {
        "it waits at the top of your next run and starts no run, unless their run fails".to_string()
    } else if held {
        let outside = if elsewhere { " outside this conversation, where your earlier request came from," } else { "," };
        format!(
            "OmegaStar keeps it for your next run{outside} or brings it with any other reports from your team in one run once {} minutes pass without a new one",
            HOLD.num_minutes()
        )
    } else if conversation && elsewhere {
        "OmegaStar starts a new run for you when it arrives, as the next turn of the conversation your earlier request came from".to_string()
    } else if elsewhere {
        "OmegaStar starts a new run for you when it arrives, outside this conversation, where your earlier request came from".to_string()
    } else if conversation {
        "OmegaStar starts a new run for you when it arrives, as your next turn in this conversation".to_string()
    } else {
        "OmegaStar starts a new run for you when it arrives".to_string()
    };
    format!(
        "{wait}{what} comes back to you either way. Wait for it with await_reports only if it should take a few minutes and you need it \
before you finish. Otherwise finish now: {back}."
    )
}

/// The note a hand-off the loop guard paused returns, in words that blame nobody: OmegaStar paused it, not the colleague.
/// The time reads in the office's zone `tz`.
fn paused_note(name: &str, what: &str, at: Ts, tz: &chrono_tz::Tz) -> String {
    format!(
        "OmegaStar paused this hand-off to keep the chain short. It goes to {name} by itself at {}, and {} comes back to you as usual. \
Do not send it again or set a check for it: finish now.",
        at.with_timezone(tz).format("%-I:%M %P"),
        what.to_lowercase()
    )
}

/// The runs up the chain of hand-offs from `run_id`, itself first, as far as the run a person or a schedule
/// started, and the chain a hand-off from it joins (`Run::chain`): the nearest one stored on the way, else that run.
fn chain_up(db: &Store, run_id: &str) -> Result<(Vec<Run>, String)> {
    let (mut up, mut chain): (Vec<Run>, Option<String>) = (vec![], None);
    let mut cur = db.run(run_id)?.map(|d| d.run);
    while let Some(r) = cur {
        if chain.is_none() {
            chain = r.chain.clone().or_else(|| r.upstream().is_none().then(|| r.id.clone()));
        }
        cur = match r.upstream() {
            Some(p) if up.len() < CHAIN_HOPS => db.run(p)?.map(|d| d.run),
            _ => None,
        };
        up.push(r);
    }
    let chain = chain.or_else(|| up.last().map(|r| r.id.clone())).unwrap_or_else(|| run_id.to_string());
    Ok((up, chain))
}

/// `employee_id` is still at work further up the chain `up`, waiting on its end: a hand-off to them would wait on itself.
fn waiting_up(up: &[Run], employee_id: &str) -> bool {
    up.iter().any(|r| !r.state.is_finished() && r.employee_id == employee_id)
}

/// The loop guard on a new hand-off `run` from `from` to `to` in the chain `chain`: it joins the chain, unless it is an
/// ask and the chain already holds PAIR_HANDOFFS asks between the same two employees within PAIR_WINDOW, or the chain
/// holds CHAIN_HANDOFFS hand-offs in all. Then it waits PAUSE and starts a chain of its own. An ask is refused, in words
/// that blame nobody, once PAUSES_PER_DAY asks between the two were paused today.
fn guard(db: &Store, run: &mut Run, chain: String, from: &Employee, to: &Employee) -> Result<()> {
    let ask = matches!(run.kind, RunKind::Asked { .. });
    if ask && db.paused_asks(&from.id, &to.id, day_start(run.created_at, &office_zone(db)?))? >= PAUSES_PER_DAY {
        return Err(AppError::invalid(format!(
            "OmegaStar stopped this hand-off: {} and {} have passed this back and forth all day. Finish with what you have and say in your report what is still open.",
            from.name, to.name
        )));
    }
    let handoffs = db.chain_handoffs(&chain)?;
    let since = run.created_at - PAIR_WINDOW;
    let between = |a: &String, b: &String| (*a == from.id && *b == to.id) || (*a == to.id && *b == from.id);
    let pair = handoffs.iter().filter(|(a, b, at, delegated)| ask && !delegated && *at > since && between(a, b)).count();
    if pair < PAIR_HANDOFFS && handoffs.len() < CHAIN_HANDOFFS {
        run.chain = Some(chain);
    } else {
        run.chain = Some(run.id.clone());
        run.not_before = Some(run.created_at + PAUSE);
    }
    Ok(())
}

/// How many runs are ahead of `of` while its employee is busy: their background work running, and queued before
/// it and due. 0 when it starts without waiting: a question or an answer, which runs beside other work, or work
/// that finds one of its employee's lanes free (`runs::cap`).
fn queue_ahead(db: &Store, of: &Run, at: Ts) -> Result<usize> {
    if !runs::takes_a_lane(&of.kind) {
        return Ok(0);
    }
    let lanes = runs::cap(db)?;
    let work: Vec<Run> = db.active_runs_of(&of.employee_id)?.into_iter().filter(|r| r.id != of.id && runs::takes_a_lane(&r.kind)).collect();
    let ahead = work.iter().filter(|r| r.state == RunState::Running || (r.created_at <= of.created_at && r.not_before.is_none_or(|t| t <= at))).count();
    Ok(if ahead < lanes { 0 } else { ahead })
}

/// A queued run that never started, so what it was asked can still change.
fn untouched(r: &Run) -> bool {
    r.state == RunState::Queued && r.restarts == 0 && r.limit_retries == 0
}

/// The colleague `to` names: by id, slug or name, or by a first name only one of them has.
pub(super) fn colleague_in(others: &[Employee], to: &str) -> Result<Employee> {
    let key = to.trim().to_lowercase();
    let by_first: Vec<&Employee> = others.iter().filter(|e| e.name.split_whitespace().next().map(str::to_lowercase) == Some(key.clone())).collect();
    find_employee(others, to)
        .or(if by_first.len() == 1 { Some(by_first[0]) } else { None })
        .cloned()
        .ok_or_else(|| AppError::invalid(format!("'{to}' is not a colleague. Call colleagues() for the list.")))
}

/// An employee's name, for a hand-off they may have left since.
/// Who news OmegaStar sends itself is from (`News::from`), as employees read it: "OmegaStar".
pub(super) const FROM_OMEGASTAR: &str = "omegastar";

/// The name news from `from` is signed with: the employee's, OmegaStar for news it sends itself, else "A former
/// colleague". Pure.
fn sender(employees: &[Employee], from: &str) -> String {
    match employees.iter().find(|e| e.id == from) {
        Some(e) => e.name.clone(),
        None if from == FROM_OMEGASTAR => "OmegaStar".into(),
        None => "A former colleague".into(),
    }
}

pub(super) fn colleague_name(db: &Store, id: &str) -> Result<String> {
    Ok(db.employee(id)?.map(|e| e.name).unwrap_or_else(|| "A former colleague".into()))
}

/// The start of the day `t` falls in, on the office's calendar (`tz`).
pub(super) fn day_start(t: Ts, tz: &chrono_tz::Tz) -> Ts {
    let midnight = t.with_timezone(tz).date_naive().and_time(chrono::NaiveTime::MIN);
    midnight.and_local_timezone(*tz).earliest().map(|d| d.with_timezone(&Utc)).unwrap_or(t - chrono::Duration::days(1))
}

/// The employee's own work, which takes in the reports held for them: not a conversation with you, a tidy, or a
/// hand-off from someone else, which each do only what they were asked.
fn own_work(kind: &RunKind) -> bool {
    !kind.is_conversation() && !matches!(kind, RunKind::Tidy { .. } | RunKind::Asked { .. } | RunKind::Delegated { .. })
}

/// What came in for the employee since their last run, for this run's opening note: news from colleagues, now
/// read in this run (`News::read_in`), with the reports of quiet hand-offs (`leave_report`) among the held reports;
/// when the run is their own work (`own_work`), the reports held for them, which it brings in place of their queued
/// run (`Run::noted_in`); and their cards a newer card replaced. A tidy takes in none of it. A check or a routine also hears the news an earlier run read since `heard_since` (`news_seen`).
pub(super) fn catch_up(db: &Store, employees: &[Employee], run: &Run, o: &mut claude::Opening) -> Result<()> {
    if !catches_up(&run.kind) {
        return Ok(());
    }
    let name = |id: &str| sender(employees, id);
    db.tx(|| {
        for mut n in db.unread_news(&run.employee_id)? {
            match &n.task {
                Some(task) => o.held.push((name(&n.from), task.clone(), n.text.clone(), None)),
                None => o.news.push((n.created_at, name(&n.from), n.text.clone())),
            }
            n.read_at = Some(o.now);
            n.read_in = Some(run.id.clone());
            db.save_news(&n)?;
        }
        if let Some(since) = heard_since(db, run)? {
            let seen = db.news_since(&run.employee_id, since)?.into_iter().filter(|n| n.read_in.as_deref() != Some(run.id.as_str()));
            o.news_seen = seen.map(|n| (n.created_at, name(&n.from), n.text)).collect();
        }
        let batch = db.active_runs_of(&run.employee_id)?.into_iter().find(|r| r.id != run.id && untouched(r) && !r.reports.is_empty());
        if let Some(batch) = batch.filter(|_| own_work(&run.kind)) {
            for id in &batch.reports {
                let Some(mut h) = db.run(id)?.map(|r| r.run) else { continue };
                let work = h.work.as_deref().map(|w| db.work(w)).transpose()?.flatten().map(|w| w.title);
                o.held.push((name(&h.employee_id), h.prompt.clone(), report_to(db, &h, &run.employee_id, o.now)?, work));
                h.noted_in = Some(run.id.clone());
                db.save_run(&h)?;
            }
            db.delete_queued_run(&batch.id)?;
        }
        // Since their last run with a note started: it was told of anything replaced before then.
        let last = db
            .work_runs(&run.employee_id, 50)?
            .into_iter()
            .filter(|r| r.id != run.id && catches_up(&r.kind))
            .filter_map(|r| r.started_at)
            .max();
        if let Some(since) = last {
            o.replaced = db.replaced_cards(&run.employee_id, since)?;
        }
        Ok(())
    })
}

/// A run of this kind hears what came in since the last such run.
fn catches_up(kind: &RunKind) -> bool {
    runs::takes_opening(kind) && !matches!(kind, RunKind::Tidy { .. })
}

/// Since when a check or routine run hears colleague news, read or not: when its check was set (a moved check keeps
/// that), or when its routine's last run started, or was set if it has not run. `None` for any other run, and for a
/// routine an older build set that has not run since.
fn heard_since(db: &Store, run: &Run) -> Result<Option<Ts>> {
    if let Some(id) = run.check_id() {
        return Ok(db.check(id)?.map(|c| c.created_at));
    }
    let RunKind::Scheduled { schedule_id, .. } = &run.kind else { return Ok(None) };
    if let Some(last) = db.previous_finished(schedule_id, run.created_at)? {
        return Ok(Some(last.started_at.unwrap_or(last.created_at)));
    }
    Ok(db.schedule(schedule_id)?.and_then(|(s, _)| s.created_at))
}

/// The answers and reports `ended` lets through: its finished Asked and Delegated children, and itself
/// when it was one, whose asker's run has finished too, each with the session it runs in. Each is
/// stamped delivered as it is found, so a second call finds nothing; a direct report's finished task is held
/// for its manager instead (`hold`), and a quiet one that succeeded is left for the asker's next run (`leave_report`).
/// When `ended` failed or was lost, an answer it brought goes again (`redeliver`); when it failed, was lost or you
/// stopped it, the reports its opening note brought are held or left again.
pub(super) fn due_answers(db: &Store, ended: &Run) -> Result<Vec<(Run, String)>> {
    let ceo = ceo_of(db)?;
    let at = now();
    let mut ids: Vec<String> = db.children(&ended.id)?.into_iter().map(|r| r.id).collect();
    if ended.parent_run_id().is_some() {
        ids.push(ended.id.clone());
    }
    let mut due: Vec<_> = follow_up(db, &ceo, ended, at)?.into_iter().collect();
    for id in ids {
        let Some(mut c) = db.run(&id)?.map(|d| d.run) else { continue };
        let Some(parent_run_id) = c.parent_run_id().map(String::from) else { continue };
        if !c.state.is_finished() || (c.delivered_at.is_some() && c.owed.is_empty()) {
            continue;
        }
        let Some(parent) = db.run(&parent_run_id)? else { continue };
        if !parent.run.state.is_finished() {
            continue; // still working: it collects with await_reports, or gets it when it ends
        }
        let first = c.delivered_at.is_none();
        let owed = std::mem::take(&mut c.owed);
        c.delivered_at.get_or_insert(at);
        db.save_run(&c)?;
        // Its first report, unless the asker collected it already or you stopped it.
        if first && c.state != RunState::Cancelled {
            if c.quiet && c.state == RunState::Succeeded {
                leave_report(db, &c, &parent.run.employee_id, report_to(db, &c, &parent.run.employee_id, at)?, at)?;
            } else if held(db, &c, &parent)? {
                hold(db, &ceo, &c, &parent, at)?;
            } else if let Some(d) = answered_run(db, &ceo, &c, &parent, &report_to(db, &c, &parent.run.employee_id, at)?, None)? {
                due.push(d);
            }
        }
        for o in owed {
            let Some(later) = db.run(&o.run_id)?.map(|d| d.run) else { continue };
            due.extend(bring_follow_up(db, &ceo, &c, &parent, &later, &o.note, at)?);
        }
    }
    due.extend(redeliver(db, ended, at)?);
    // Taken in by a run that did not finish, they would reach nobody: the manager's next run brings them after all.
    if matches!(ended.state, RunState::Failed | RunState::Lost | RunState::Cancelled) {
        db.unread_reports_of(&ended.id)?;
        for mut r in db.noted_in(&ended.id)? {
            r.noted_in = None;
            db.save_run(&r)?;
            if let Some(parent) = r.parent_run_id().map(|p| db.run(p)).transpose()?.flatten() {
                hold(db, &ceo, &r, &parent, at)?;
            }
        }
    }
    Ok(due)
}

/// Whether a finished hand-off waits for its asker (`hold`) rather than coming back at once: a direct report's
/// task, handed over outside any conversation you had a hand in (`conversation_of`). Questions and tasks between colleagues come back at once.
fn held(db: &Store, handed: &Run, parent: &RunRecord) -> Result<bool> {
    Ok(matches!(handed.kind, RunKind::Delegated { .. }) && parent.run.kind.lane() == Lane::Work && super::conversation_of(db, &parent.run)?.is_none())
}

/// Leaves `text`, a report on a quiet hand-off, for its asker `to` as news (`News::task`): it tops their next run's
/// opening note with the held reports and starts no run.
fn leave_report(db: &Store, handed: &Run, to: &str, text: String, at: Ts) -> Result<()> {
    db.save_news(&News { id: uuid::Uuid::new_v4().to_string(), employee_id: to.to_string(), from: handed.employee_id.clone(), text, created_at: at, read_at: None, read_in: None, sent_in: None, task: Some(handed.prompt.clone()) })
}

/// Holds a direct report's finished task for its manager, in the one queued run that brings them every report
/// held for them (`Run::reports`). It starts once HOLD passes without another, or HOLD_MAX after the first, so a
/// steady trickle never holds them for good, unless a run of the manager's own work takes them in first
/// (`catch_up`). Written here, under the lock that looks for it, so reports that come back together share one run.
fn hold(db: &Store, ceo: &str, handed: &Run, parent: &RunRecord, at: Ts) -> Result<()> {
    let manager = &parent.run.employee_id;
    if db.employee(manager)?.is_none() {
        return Ok(());
    }
    let (mut run, session, new) = match db.active_runs_of(manager)?.into_iter().find(|r| untouched(r) && !r.reports.is_empty()) {
        Some(b) => {
            let session = db.run(&b.id)?.map(|r| r.session).unwrap_or_else(|| b.id.clone());
            (b, session, false)
        }
        None => {
            let kind = RunKind::Answered { asked_run_id: handed.id.clone(), from: handed.employee_id.clone(), task: true, chat: false, thread: None };
            let mut run = Run::new(manager, kind, String::new(), at);
            run.omega_wrote = true;
            let session = answer_session(db, parent, at)?.0.unwrap_or_else(|| run.id.clone());
            (run, session, true)
        }
    };
    run.reports.push(handed.id.clone());
    run.not_before = Some((at + HOLD).min(run.created_at + HOLD_MAX));
    run.prompt = held_prompt(db, ceo, &run.reports, &session)?;
    if new {
        db.insert_run(&run, &session)?;
    } else {
        db.save_run(&run)?;
    }
    Ok(())
}

/// What the run bringing held reports says: each as a returned report says it, quoting where its manager's run
/// started unless this run resumes that run's session, and how many there are when there are several.
fn held_prompt(db: &Store, ceo: &str, reports: &[String], session: &str) -> Result<String> {
    let resumes = db.session_started(session)?;
    let (mut parts, mut quoted) = (vec![], HashSet::new());
    for id in reports {
        let Some(h) = db.run(id)?.map(|r| r.run) else { continue };
        let Some(parent) = h.parent_run_id().map(|p| db.run(p)).transpose()?.flatten() else { continue };
        let quote = !(resumes && parent.session == session) && quoted.insert(parent.run.id.clone());
        parts.push(answer_text(ceo, &colleague_name(db, &h.employee_id)?, &h, &parent.run, quote, &report_to(db, &h, &parent.run.employee_id, now())?, None));
    }
    Ok(match parts.len() {
        1 => parts.remove(0),
        n => format!("{n} reports from your team came back after your run had ended.\n\n{}", parts.join("\n\n---\n\n")),
    })
}

/// An answer whose run failed or was lost, queued again after REDELIVER_AFTER as a new answered run for the same
/// ask, up to REDELIVERIES more times; after that it stays failed where you can see it. None for anything else,
/// and when the asker has left.
fn redeliver(db: &Store, ended: &Run, at: Ts) -> Result<Option<(Run, String)>> {
    let failed = matches!(ended.state, RunState::Failed | RunState::Lost);
    if !failed || !matches!(ended.kind, RunKind::Answered { .. }) || ended.redelivered >= REDELIVERIES || db.employee(&ended.employee_id)?.is_none() {
        return Ok(None);
    }
    let Some(rec) = db.run(&ended.id)? else { return Ok(None) };
    let mut again = Run::new(&ended.employee_id, ended.kind.clone(), ended.prompt.clone(), at);
    again.omega_wrote = ended.omega_wrote;
    again.reports = ended.reports.clone();
    again.redelivered = ended.redelivered + 1;
    again.work = ended.work.clone();
    again.not_before = Some(at + REDELIVER_AFTER);
    Ok(Some((again, rec.session)))
}

/// The run that brings what came of `ended` to whoever handed its work over, when `ended` carried on that work after
/// its first report (`handed_origin`): a check, wait or pull request watch set in it came due, or you answered a card
/// or replied. It says so above the report, and they get it once, as `ended` ends once; after a quiet hand-off, one
/// that succeeded is left for their next run instead (`leave_report`). When the asker's run still works, the hand-off
/// owes it the follow-up instead (`Run::owed`), and it comes once that run ends. None for a run you stopped,
/// a check's run that leaves its check or a new one open (it moved the date, and the run that closes the last one
/// brings the result), and work nobody handed over.
fn follow_up(db: &Store, ceo: &str, ended: &Run, at: Ts) -> Result<Option<(Run, String)>> {
    if ended.state == RunState::Cancelled {
        return Ok(None);
    }
    let Some(mut handed) = handed_origin(db, ended)?.filter(|r| r.state.is_finished()) else { return Ok(None) };
    let Some(parent) = handed.parent_run_id().map(|p| db.run(p)).transpose()?.flatten() else { return Ok(None) };
    let from = colleague_name(db, &ended.employee_id)?;
    let what = match (ended.check_id(), &ended.kind) {
        (Some(id), _) => {
            let Some(c) = db.check(id)? else { return Ok(None) };
            let open = db.checks(&ended.employee_id, Some(CheckState::Open))?;
            if c.state == CheckState::Open || open.iter().any(|n| n.run_id.as_deref() == Some(ended.id.as_str())) {
                return Ok(None);
            }
            format!("a check {from} set came due ({})", c.what)
        }
        (None, RunKind::Reply { to_run_id, card: true, .. }) => {
            let cards = db.run(to_run_id)?.map(|r| r.run.cards).unwrap_or_default();
            let answer = cards.iter().rev().filter_map(|c| c.answer.as_ref()).find(|a| !a.text.is_empty()).map(|a| format!(" ({})", a.text)).unwrap_or_default();
            format!("{ceo} answered {from}'s card{answer}")
        }
        _ => format!("{ceo} replied to {from} on it"),
    };
    let note = format!("This follows their earlier report: {what} and {from} carried on.");
    if !parent.run.state.is_finished() {
        if !handed.owed.iter().any(|o| o.run_id == ended.id) {
            handed.owed.push(Owed { run_id: ended.id.clone(), note });
            db.save_run(&handed)?;
        }
        return Ok(None);
    }
    bring_follow_up(db, ceo, &handed, &parent, ended, &note, at)
}

/// Brings `parent`'s employee the follow-up `ended` carried on `handed` with, under `note`: left for their next run
/// after a quiet hand-off that succeeded (`leave_report`), else a run of its own (`answered_run`).
fn bring_follow_up(db: &Store, ceo: &str, handed: &Run, parent: &RunRecord, ended: &Run, note: &str, at: Ts) -> Result<Option<(Run, String)>> {
    let report = report_to(db, ended, &parent.run.employee_id, at)?;
    if handed.quiet && ended.state == RunState::Succeeded {
        leave_report(db, handed, &parent.run.employee_id, format!("{note}\n\n{report}"), at)?;
        return Ok(None);
    }
    answered_run(db, ceo, handed, parent, &report, Some(note))
}

/// The Asked or Delegated run whose work `run` carries on, walking back up to CHAIN_HOPS runs from a check's run to
/// the run that set the check and from a reply to the run it replies to. None for the hand-off itself, and when the
/// walk reaches work nobody handed over.
pub(super) fn handed_origin(db: &Store, run: &Run) -> Result<Option<Run>> {
    let mut seen = HashSet::new();
    let mut up = came_from(db, run)?;
    for _ in 0..CHAIN_HOPS {
        let Some(id) = up.take().filter(|id| seen.insert(id.clone())) else { break };
        let Some(r) = db.run(&id)?.map(|r| r.run) else { break };
        if r.parent_run_id().is_some() {
            return Ok(Some(r));
        }
        up = came_from(db, &r)?;
    }
    Ok(None)
}

/// The run `run` carries on from: the one that set the check it does, or the one it replies to.
fn came_from(db: &Store, run: &Run) -> Result<Option<String>> {
    Ok(match (run.check_id(), &run.kind) {
        (Some(id), _) => db.check(id)?.and_then(|c| c.run_id),
        (None, RunKind::Reply { to_run_id, .. }) => Some(to_run_id.clone()),
        _ => None,
    })
}

/// What a finished run reports back: its summary, or why it did not finish.
fn report_of(r: &Run) -> String {
    match (r.state, r.summary.as_deref()) {
        (RunState::Succeeded, Some(s)) => s.to_string(),
        (RunState::Succeeded, None) => "(no report)".to_string(),
        (state, _) => format!("They did not finish ({}): {}", state.as_str(), r.error.as_deref().unwrap_or("no details")),
    }
}

/// What a finished run reports back to `to`: the news it sent them while it ran (`sent_news`), marked as such and each
/// cut like a news line, then its report (`report_of`). The news leads because every reader cuts a long report at its
/// end, which must not cut the news with it.
fn report_to(db: &Store, handed: &Run, to: &str, at: Ts) -> Result<String> {
    let sent: Vec<String> = sent_news(db, handed, to, at)?.iter().map(|s| format!("- {}", claude::clip(s, 1500))).collect();
    let report = report_of(handed);
    Ok(if sent.is_empty() { report } else { format!("While they worked on it, they also sent you:\n\n{}\n\nThen they reported back:\n\n{report}", sent.join("\n")) })
}

/// The news `handed` sent `to` while it ran, oldest first, which comes inside its report so it never comes apart as
/// well: what `to` had not read yet is read now, in `handed` (`News::read_in`). What an earlier run of theirs showed
/// them stays out.
fn sent_news(db: &Store, handed: &Run, to: &str, at: Ts) -> Result<Vec<String>> {
    let mut sent = vec![];
    for mut n in db.news_sent_in(to, &handed.id)? {
        if n.read_at.is_none() {
            n.read_at = Some(at);
            n.read_in = Some(handed.id.clone());
            db.save_news(&n)?;
        }
        if n.read_in.as_deref() == Some(handed.id.as_str()) {
            sent.push(n.text);
        }
    }
    Ok(sent)
}

/// Whether a hand-off was a task (delegated, or asked as one) rather than a question.
fn is_task(handed: &Run) -> bool {
    !matches!(handed.kind, RunKind::Asked { task: false, .. })
}

/// The run that brings `handed`'s answer or report (`report`) to whoever handed it over, from
/// `parent`, and the session it runs in. When the asker handed it over in a conversation you had a hand in, started by
/// you or not and settled since or not, it is that conversation's next turn, in the session the conversation continues in. An older build's chat message
/// counts as one, and so does an answer turn of its chat that asked on (`conversation_of`), as `adopt_chat_turns`
/// makes them, though the message's first answer gets a fresh session rather than the old chat's. Otherwise it
/// resumes the asking run's session while that is fresh enough (`answer_session`). It quotes where the asker's run
/// started only when it does not resume it.
/// None when the asker has left.
fn answered_run(db: &Store, ceo: &str, handed: &Run, parent: &RunRecord, report: &str, note: Option<&str>) -> Result<Option<(Run, String)>> {
    let Some(asker) = db.employee(&parent.run.employee_id)? else { return Ok(None) };
    let from = colleague_name(db, &handed.employee_id)?;
    let into = super::conversation_of(db, &parent.run)?.map(|root| Office::thread_in(db, &root)).transpose()?;
    let (session, resumes) = match &into {
        Some(t) if matches!(t.root.kind, RunKind::Chat) && t.replies.is_empty() => (None, false),
        Some(t) => {
            let (rec, resumes) = Office::next_turn(db, t)?;
            (resumes.then_some(rec.session), resumes)
        }
        None if parent.run.kind.lane() == Lane::Chat => (None, false),
        None => answer_session(db, parent, now())?,
    };
    let prompt = answer_text(ceo, &from, handed, &parent.run, !resumes, report, note);
    let thread = into.map(|t| t.root.id);
    let kind = RunKind::Answered { asked_run_id: handed.id.clone(), from: handed.employee_id.clone(), task: is_task(handed), chat: false, thread };
    let mut run = Run::new(&asker.id, kind, prompt, now());
    run.omega_wrote = true;
    let session = session.unwrap_or_else(|| run.id.clone());
    Ok(Some((run, session)))
}

/// The session an answer to `parent`, a run outside any conversation of yours, runs in, and whether it resumes
/// it. The asker's session holds everything it knew, but once it began over a day ago or its context passed
/// FRESH_TOKENS, the answer starts a fresh one (None) rather than compact it again. A session that never started is
/// the answer's to start; one the other harness holds (its employee switched since) is left to it.
fn answer_session(db: &Store, parent: &RunRecord, at: Ts) -> Result<(Option<String>, bool)> {
    if !db.session_started(&parent.session)? {
        return Ok((if db.session_used(&parent.session)? { None } else { Some(parent.session.clone()) }, false));
    }
    let (began, context) = db.session_size(&parent.session)?;
    if began.is_some_and(|t| at - t > chrono::Duration::days(1)) || context.is_some_and(|c| c > FRESH_TOKENS) {
        return Ok((None, false));
    }
    Ok((Some(parent.session.clone()), true))
}

/// The words that bring `handed`'s answer or report (`report`) from `from` to whoever handed it over in `parent`:
/// `note` when there is one, where `parent` had started when `quote` (the run does not resume it), the ask and the report.
fn answer_text(ceo: &str, from: &str, handed: &Run, parent: &Run, quote: bool, report: &str, note: Option<&str>) -> String {
    let (did, yours, theirs) =
        if is_task(handed) { ("finished the task you handed them", "Your task", "Their report") } else { ("answered your question", "Your question", "Their answer") };
    let mut prompt = format!("{from} {did}.");
    if let Some(n) = note {
        prompt += &format!("\n\n{n}");
    }
    if quote {
        let origin = if ceo_in(&parent.kind) && !parent.omega_wrote {
            format!("You were talking with {ceo}, whose message was:")
        } else {
            "Your run had started from:".to_string()
        };
        prompt += &format!("\n\n{origin}\n\n{}", claude::clip(&parent.prompt, 2000));
    }
    prompt + &format!("\n\n{yours}:\n\n{}\n\n{theirs}:\n\n{}", handed.prompt, claude::clip(report, 20000))
}

/// Where a hand-off began, read from the store under its lock; `source_text` turns it into a note
/// from the transcripts once the lock is released.
pub(super) struct SourceChain {
    ceo: String,
    /// Whoever `from` belongs to, who sent the hand-off on.
    sender: String,
    /// The hand-off runs walked back through, nearest first, with their employees' names.
    handoffs: Vec<(Run, String)>,
    /// The first run that did not come from a hand-off, with its employee's name; None when it is gone.
    origin: Option<(Run, String)>,
    /// For a hire decision: your note on the proposal.
    note: Option<String>,
    /// For a follow-up: the person who replied.
    person: Option<String>,
}

/// Walks back from the run `from` (the upstream of a hand-off) to the run the work began in.
pub(super) fn source_chain(db: &Store, ceo: &str, from: &str) -> Result<SourceChain> {
    let mut chain = SourceChain { ceo: ceo.to_string(), sender: String::new(), handoffs: vec![], origin: None, note: None, person: None };
    let mut seen = HashSet::new();
    let mut next = Some(from.to_string());
    for _ in 0..SOURCE_HOPS {
        let Some(id) = next.take().filter(|id| seen.insert(id.clone())) else { break };
        let Some(rec) = db.run(&id)? else { break };
        let name = db.employee(&rec.run.employee_id)?.map(|e| e.name).unwrap_or_else(|| "a former colleague".into());
        if chain.sender.is_empty() {
            chain.sender = name.clone();
        }
        if let Some(up) = rec.run.upstream() {
            next = Some(up.to_string());
            chain.handoffs.push((rec.run, name));
            continue;
        }
        match &rec.run.kind {
            RunKind::HireDecided { proposal_id, .. } => chain.note = db.proposal(proposal_id)?.and_then(|p| p.note),
            RunKind::FollowUp { person_id, .. } => {
                chain.person = Some(db.person(person_id)?.map(|p| p.name).unwrap_or_else(|| "a former member".into()))
            }
            _ => {}
        }
        chain.origin = Some((rec.run, name));
        break;
    }
    if chain.sender.is_empty() {
        chain.sender = "the sender".into();
    }
    Ok(chain)
}

/// A note on where a hand-off began, quoting your own words where there are some, with what you
/// wrote into its runs on the way. Reads the runs' transcripts under `runs_dir`.
pub(super) fn source_text(chain: &SourceChain, runs_dir: &Path) -> String {
    let ceo = &chain.ceo;
    let steered = |id: &str| harness::steered(&fs::read_to_string(runs_dir.join(id).join(TRANSCRIPT)).unwrap_or_default());
    let quote = |s: &str| format!("> \"{}\"", claude::clip(&claude::one_line(s), 600));
    let missing = format!("Where this began is no longer on record, so treat it as {}'s own request.", chain.sender);
    let mut text = match &chain.origin {
        None => missing,
        Some((r, _)) if r.omega_wrote => format!(
            "This began with a message OmegaStar wrote in the app from something {ceo} did there. It is not {ceo}'s own words, except where it quotes them:\n{}",
            quote(&r.prompt)
        ),
        Some((r, employee)) => match &r.kind {
            RunKind::Manual if r.prompt == DEFAULT_PROMPT => format!("This began when {ceo} started a run for {employee} from the app, with no instructions."),
            RunKind::Manual | RunKind::Chat | RunKind::Task { .. } | RunKind::Reply { .. } => {
                format!("This began with {ceo}'s own message to {employee}:\n{}", quote(&r.prompt))
            }
            RunKind::HireDecided { .. } => {
                let mut t = format!("This began with {ceo}'s decision on a hire {employee} proposed; OmegaStar wrote the message.");
                if let Some(n) = &chain.note {
                    t += &format!(" {ceo}'s note: \"{}\"", claude::clip(&claude::one_line(n), 600));
                }
                t
            }
            RunKind::Scheduled { label, .. } => format!("This began with {employee}'s scheduled '{label}', not a message from {ceo}."),
            RunKind::FollowUp { .. } => format!(
                "This began with {}'s reply to a request from {employee}, not a message from {ceo}.",
                chain.person.as_deref().unwrap_or("a former member")
            ),
            RunKind::Tidy { .. }
            | RunKind::Organize { .. }
            | RunKind::ReplyCheck { .. }
            | RunKind::Nudge { .. }
            | RunKind::Unanswered { .. }
            | RunKind::WaitLook { .. } => {
                format!("This began with {employee}'s {}, which OmegaStar started, not a message from {ceo}.", claude::kind_label(&r.kind))
            }
            // A hand-off is never an origin: the walk goes on past it.
            RunKind::Delegated { .. } | RunKind::Asked { .. } | RunKind::Answered { .. } => missing,
        },
    };
    // Each is quoted by itself, so a long first message never crowds out what you decided after it.
    for (r, employee) in chain.origin.iter().chain(chain.handoffs.iter().rev()) {
        let said = steered(&r.id);
        if !said.is_empty() {
            text += &format!("\n{ceo} also wrote into {employee}'s run on the way:");
            for s in said {
                text += &format!("\n{}", quote(&s));
            }
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{open_office, saved_run, task};
    use crate::office::fixtures::{employee, held_office, office, saved, standup, wait, Office0};

    fn delegated(parent: &Run) -> RunKind {
        RunKind::Delegated { parent_run_id: parent.id.clone() }
    }

    fn asked(parent: &Run, task: bool) -> RunKind {
        RunKind::Asked { parent_run_id: parent.id.clone(), asked_by: parent.employee_id.clone(), task }
    }

    fn delivered(db: &Store, r: &Run) -> bool {
        db.run(&r.id).unwrap().unwrap().run.delivered_at.is_some()
    }

    #[test]
    fn a_late_report_comes_home_once() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        let parent = saved_run(&o.db, &ada, RunKind::Manual, "Plan the launch.", RunState::Succeeded, 30, None);
        o.db.mark_inited(&parent.id, Harness::Claude).unwrap();
        let child = saved_run(&o.db, &bo, asked(&parent, true), "Count the stock.", RunState::Succeeded, 20, None);

        let due = due_answers(&o.db, &child).unwrap();
        assert_eq!(due.len(), 1);
        let (a, session) = &due[0];
        assert_eq!(a.employee_id, ada.id);
        assert_eq!(a.kind, RunKind::Answered { asked_run_id: child.id.clone(), from: bo.id.clone(), task: true, chat: false, thread: None });
        assert_eq!(session, &parent.id, "it resumes the manager's session");
        assert!(a.omega_wrote);
        assert!(a.prompt.starts_with("Bo finished the task you handed them.\n\nYour task:\n\nCount the stock.\n\nTheir report:\n\nBo did it."), "{}", a.prompt);
        assert!(delivered(&o.db, &child));
        assert!(due_answers(&o.db, &child).unwrap().is_empty(), "delivered once");
        assert!(due_answers(&o.db, &parent).unwrap().is_empty());
    }

    #[tokio::test]
    async fn reports_come_home_when_a_run_is_lost_at_startup() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        // Ada was waiting on Bo's report when the app quit; Bo's own hand-off to Cy was lost with it.
        let parent = saved_run(&o.db, &ada, RunKind::Manual, "Plan the launch.", RunState::Running, 30, None);
        let child = saved_run(&o.db, &bo, delegated(&parent), "Count the stock.", RunState::Succeeded, 20, None);
        let cy = employee(&o.db, "Cy", Some(&bo.id));
        let asker = saved_run(&o.db, &bo, RunKind::Manual, "Price the stock.", RunState::Succeeded, 25, None);
        let lost = saved_run(&o.db, &cy, delegated(&asker), "Check the prices.", RunState::Running, 20, None);
        // Both already went back to the queue after as many crashes as a run may, so this one loses them.
        for mut r in [parent.clone(), lost.clone()] {
            r.crashes = CRASH_RETRIES;
            o.db.save_run(&r).unwrap();
        }
        fs::write(o.dir.join(RUNNING_MARKER), "").unwrap();

        let office = open_office(&o.dir).await;
        assert!(delivered(&o.db, &child), "the lost manager still gets the report that waited for it");
        assert!(delivered(&o.db, &lost), "the lost hand-off reports back to who handed it over");
        let answered: Vec<Run> = o.db.runs_in_state(RunState::Queued).unwrap();
        let to = |id: &str| answered.iter().find(|r| matches!(&r.kind, RunKind::Answered { asked_run_id, .. } if asked_run_id == id)).map(|r| r.employee_id.clone());
        assert_eq!(to(&child.id), Some(ada.id.clone()));
        assert_eq!(to(&lost.id), Some(bo.id.clone()));
        drop(office);
    }

    #[tokio::test]
    async fn a_report_waits_for_a_manager_the_restart_put_back_in_the_queue() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        let parent = saved_run(&o.db, &ada, RunKind::Manual, "Plan the launch.", RunState::Running, 30, None);
        let child = saved_run(&o.db, &bo, delegated(&parent), "Count the stock.", RunState::Succeeded, 20, None);

        let office = open_office(&o.dir).await;
        assert_eq!(o.db.run(&parent.id).unwrap().unwrap().run.state, RunState::Queued, "it carries on");
        assert!(!delivered(&o.db, &child), "it collects the report with await_reports, or gets it when it ends");
        drop(office);
    }

    #[test]
    fn a_report_waits_for_its_manager_to_finish() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        let mut parent = saved_run(&o.db, &ada, RunKind::Manual, "Plan the launch.", RunState::Running, 30, None);
        let child = saved_run(&o.db, &bo, asked(&parent, true), "Count the stock.", RunState::Succeeded, 20, None);
        assert!(due_answers(&o.db, &child).unwrap().is_empty(), "the manager can still collect it");
        assert!(!delivered(&o.db, &child));

        parent.state = RunState::Succeeded;
        parent.ended_at = Some(now());
        o.db.save_run(&parent).unwrap();
        let due = due_answers(&o.db, &parent).unwrap();
        assert_eq!(due.len(), 1);
        assert!(matches!(&due[0].0.kind, RunKind::Answered { asked_run_id, .. } if *asked_run_id == child.id));
    }

    #[test]
    fn a_stopped_or_collected_report_is_not_brought_back() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        let parent = saved_run(&o.db, &ada, RunKind::Manual, "Plan the launch.", RunState::Succeeded, 30, None);
        let stopped = saved_run(&o.db, &bo, delegated(&parent), "Count the stock.", RunState::Cancelled, 20, None);
        assert!(due_answers(&o.db, &stopped).unwrap().is_empty());
        assert!(delivered(&o.db, &stopped), "stamped all the same");

        let mut collected = saved_run(&o.db, &bo, delegated(&parent), "Count the till.", RunState::Succeeded, 20, None);
        collected.delivered_at = Some(now());
        o.db.save_run(&collected).unwrap();
        assert!(due_answers(&o.db, &collected).unwrap().is_empty());
        assert!(due_answers(&o.db, &parent).unwrap().is_empty());
    }

    #[test]
    fn an_answer_to_an_ask_from_a_conversation_is_its_next_turn() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        let task = task("The numbers");
        let parent = saved_run(&o.db, &ada, task, "Ask Bo for the numbers.", RunState::Succeeded, 30, None);
        o.db.mark_inited(&parent.id, Harness::Claude).unwrap();
        let mut child = saved_run(&o.db, &bo, asked(&parent, false), "What are the numbers?", RunState::Succeeded, 20, None);
        child.needs_you = vec!["Look at this.".into()];
        o.db.save_run(&child).unwrap();

        let (a, session) = due_answers(&o.db, &child).unwrap().remove(0);
        assert_eq!(a.kind, RunKind::Answered { asked_run_id: child.id.clone(), from: bo.id.clone(), task: false, chat: false, thread: Some(parent.id.clone()) });
        assert_eq!(session, parent.id, "the conversation's session");
        assert!(a.kind.is_conversation());
        assert_eq!(a.kind.lane(), Lane::Work);
        assert!(a.prompt.starts_with("Bo answered your question.\n\nYour question:"), "it resumes the conversation, so it quotes nothing: {}", a.prompt);

        assert!(o.db.insert_run(&a, &session).unwrap());
        assert_eq!(Office::thread_in(&o.db, &parent.id).unwrap().replies.iter().map(|r| r.id.clone()).collect::<Vec<_>>(), vec![a.id.clone()]);
        assert!(!o.db.conversation_runs(std::slice::from_ref(&child)).unwrap().iter().any(|r| r.id == a.id));
        let rows = Office::rows(&o.db, crate::threads::View::Inbox).unwrap();
        let filed: Vec<&str> = rows.iter().flat_map(Thread::with_related).map(|t| t.root.id.as_str()).collect();
        assert!(filed.contains(&child.id.as_str()), "the flagged answer has its row: {filed:?}");
        assert!(!filed.contains(&a.id.as_str()), "the turn is in no row");

        // An ask from your reply in the conversation comes back into it too, after the turn before it.
        let reply = RunKind::Reply { to_run_id: parent.id.clone(), label: "The numbers".into(), task: true, card: false };
        let replied = saved_run(&o.db, &ada, reply, "And the totals?", RunState::Succeeded, 5, Some(&parent.id));
        let again = saved_run(&o.db, &bo, asked(&replied, false), "And the totals?", RunState::Succeeded, 2, None);
        let (b, session) = due_answers(&o.db, &again).unwrap().remove(0);
        assert!(matches!(&b.kind, RunKind::Answered { thread: Some(t), .. } if *t == parent.id), "{:?}", b.kind);
        assert_eq!(session, parent.id);
    }

    #[test]
    fn an_answer_comes_back_into_a_thread_you_joined_whoever_started_it_and_settled_or_not() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        let report = saved_run(&o.db, &ada, RunKind::Manual, "Count the stock.", RunState::Succeeded, 60, None);
        o.db.mark_inited(&report.id, Harness::Claude).unwrap();
        let before = saved_run(&o.db, &bo, delegated(&report), "Count the shelves.", RunState::Succeeded, 55, None);
        assert!(due_answers(&o.db, &before).unwrap().is_empty(), "nobody is in the thread yet, so the report is held for Ada's next run");
        let held = o.db.active_runs_of(&ada.id).unwrap().remove(0);
        assert!(matches!(held.kind, RunKind::Answered { thread: None, .. }) && !held.reports.is_empty());

        // You answer the report: with a tap on a card, or in your own words.
        for (card, settled) in [(true, false), (false, false), (false, true)] {
            let reply = RunKind::Reply { to_run_id: report.id.clone(), label: "Manual run".into(), task: false, card };
            let mut turn = saved_run(&o.db, &ada, reply, "Ask Bo for the totals.", RunState::Succeeded, 30, Some(&report.id));
            turn.omega_wrote = card;
            o.db.save_run(&turn).unwrap();
            o.db.save_run(&Run { archived_at: settled.then(now), ..saved(&o.db, &report.id) }).unwrap();
            let child = saved_run(&o.db, &bo, delegated(&turn), "What are the totals?", RunState::Succeeded, 20, None);
            let (a, session) = due_answers(&o.db, &child).unwrap().remove(0);
            assert_eq!(a.reply_to(), Some(report.id.as_str()), "card {card}, settled {settled}");
            assert_eq!(session, report.id, "the thread's session");
            o.db.insert_run(&Run { state: RunState::Succeeded, ended_at: Some(now()), ..a.clone() }, &session).unwrap();
            assert_eq!(Office::thread_in(&o.db, &report.id).unwrap().replies.last().map(|r| &r.id), Some(&a.id));
        }
    }

    #[test]
    fn an_answer_in_a_report_s_thread_stays_in_its_row() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        let report = saved_run(&o.db, &ada, RunKind::Manual, "Count the stock.", RunState::Succeeded, 60, None);
        let reply = RunKind::Reply { to_run_id: report.id.clone(), label: "Manual run".into(), task: false, card: false };
        let reply = saved_run(&o.db, &ada, reply, "Ask Bo.", RunState::Succeeded, 30, Some(&report.id));
        let ask = saved_run(&o.db, &bo, asked(&reply, false), "What are the totals?", RunState::Succeeded, 25, None);
        let came = RunKind::Answered { asked_run_id: ask.id.clone(), from: bo.id.clone(), task: false, chat: false, thread: Some(report.id.clone()) };
        let mut answer = saved_run(&o.db, &ada, came, "Bo answered.", RunState::Succeeded, 20, Some(&report.id));
        // The answer asks on, and raises a card.
        let deeper = saved_run(&o.db, &bo, asked(&answer, false), "Do they include the till?", RunState::Succeeded, 10, None);
        let choices = CardAsk::Choices { choices: vec!["Order".into(), "Wait".into()], recommended: 0, details: vec![] };
        answer.cards = vec![Card::new("Order more?", None, Some("stock".into()), choices)];
        answer.needs_you = vec!["Order more?".into()];
        o.db.save_run(&answer).unwrap();

        let whole: HashSet<&str> = [&reply, &ask, &answer, &deeper].map(|r| r.id.as_str()).into();
        for start in [&report, &ask, &answer, &deeper] {
            let found = o.db.conversation_runs(std::slice::from_ref(start)).unwrap();
            assert_eq!(found.iter().map(|r| r.id.as_str()).collect::<HashSet<_>>(), whole, "from {:?}", start.kind);
        }
        let rows = Office::rows(&o.db, crate::threads::View::Inbox).unwrap();
        // The report raised nothing itself, so its row comes from the thread its turns are in.
        let open = Office::conversations_in(&o.db).unwrap();
        assert!(rows.len() <= 1);
        let t = open.threads.iter().find(|t| t.root.id == report.id).expect("the thread is listed once, with its turns");
        assert_eq!(t.replies.iter().map(|r| &r.id).collect::<Vec<_>>(), [&reply.id, &answer.id]);
        assert!(open.inbox.contains(&report.id), "its card is in the Inbox");
        assert!(!open.threads.iter().flat_map(Thread::with_related).any(|t| t.root.id == answer.id), "the turn is no thread of its own");
    }

    #[test]
    fn an_answer_to_an_older_builds_chat_comes_back_into_its_message_in_a_fresh_session() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        let parent = saved_run(&o.db, &ada, RunKind::Chat, "Ask Bo for the numbers.", RunState::Succeeded, 30, Some(&ada.chat_session));
        o.db.mark_inited(&parent.id, Harness::Claude).unwrap();
        let child = saved_run(&o.db, &bo, asked(&parent, false), "What are the numbers?", RunState::Succeeded, 20, None);
        let (a, session) = due_answers(&o.db, &child).unwrap().remove(0);
        assert_eq!(a.kind, RunKind::Answered { asked_run_id: child.id.clone(), from: bo.id.clone(), task: false, chat: false, thread: Some(parent.id.clone()) });
        assert_eq!(session, a.id, "never into the old chat");
        assert!(a.prompt.starts_with("Bo answered your question.\n\nYou were talking with Pat, whose message was:\n\nAsk Bo for the numbers."), "{}", a.prompt);
    }

    #[test]
    fn an_ask_from_an_older_builds_chat_answer_turn_comes_back_into_the_chat_message() {
        let o = office();
        let di = employee(&o.db, "Di", None);
        let ada = employee(&o.db, "Ada", Some(&di.id));
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        let cy = employee(&o.db, "Cy", None);
        let message = saved_run(&o.db, &ada, RunKind::Chat, "Ask Bo for the numbers.", RunState::Succeeded, 40, Some(&ada.chat_session));
        o.db.mark_inited(&message.id, Harness::Claude).unwrap();
        let first = saved_run(&o.db, &bo, asked(&message, false), "What are the numbers?", RunState::Succeeded, 30, None);
        let came = RunKind::Answered { asked_run_id: first.id.clone(), from: bo.id.clone(), task: false, chat: true, thread: None };
        let turn = saved_run(&o.db, &ada, came, "Bo answered your question.", RunState::Succeeded, 20, Some(&ada.chat_session));
        let child = saved_run(&o.db, &cy, asked(&turn, false), "Do they include the till?", RunState::Succeeded, 10, None);
        let (a, _) = due_answers(&o.db, &child).unwrap().remove(0);
        assert_eq!(a.kind, RunKind::Answered { asked_run_id: child.id.clone(), from: cy.id.clone(), task: false, chat: false, thread: Some(message.id.clone()) });
    }

    #[test]
    fn a_report_quotes_where_its_run_started_only_when_it_does_not_resume_it() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        let never_started = saved_run(&o.db, &ada, RunKind::Manual, "Plan the launch.", RunState::Failed, 30, None);
        let child = saved_run(&o.db, &bo, asked(&never_started, true), "Count the stock.", RunState::Succeeded, 20, None);
        let (a, session) = due_answers(&o.db, &child).unwrap().remove(0);
        assert_eq!(session, never_started.id);
        assert!(a.prompt.contains("\n\nYour run had started from:\n\nPlan the launch.\n\nYour task:"), "{}", a.prompt);

        let came = RunKind::Answered { asked_run_id: child.id.clone(), from: bo.id.clone(), task: true, chat: false, thread: None };
        let answered = saved_run(&o.db, &ada, came, "Bo finished the task you handed them.", RunState::Succeeded, 10, None);
        let child = saved_run(&o.db, &bo, asked(&answered, true), "Count the till.", RunState::Failed, 5, None);
        let (a, _) = due_answers(&o.db, &child).unwrap().remove(0);
        assert!(a.prompt.contains("\n\nYour run had started from:\n\nBo finished the task"), "{}", a.prompt);
        assert!(a.prompt.contains("Their report:\n\nThey did not finish (failed): no details"), "{}", a.prompt);
    }

    /// Saves check `id`, set by `who` in `run`, in `state`.
    fn check_in(db: &Store, who: &Employee, id: &str, run: &Run, state: CheckState) {
        let c = Check {
            id: id.into(),
            employee_id: who.id.clone(),
            pr: None,
            wait: None,
            work: None,
            what: "Try the café build on both phones".into(),
            how: "Open it on each phone.".into(),
            due_at: now(),
            state,
            created_at: now(),
            run_id: Some(run.id.clone()),
            closed_at: None,
            result: None,
        };
        db.save_check(&c).unwrap();
    }

    /// The kind of the run check `id` starts when it comes due outside any conversation, `ago` minutes ago.
    fn check_run(id: &str, ago: i64) -> RunKind {
        RunKind::Scheduled { schedule_id: format!("{CHECK_PREFIX}{id}"), slot: now() - chrono::Duration::minutes(ago), label: "Check: Try the café build".into(), quiet: true, model: None, effort: None, review: false, office: false }
    }

    #[test]
    fn a_check_set_in_handed_work_reports_to_whoever_handed_it_once_it_closes() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", None);
        let parent = saved_run(&o.db, &ada, RunKind::Manual, "Plan the launch.", RunState::Succeeded, 30, None);
        o.db.mark_inited(&parent.id, Harness::Claude).unwrap();
        let child = saved_run(&o.db, &bo, asked(&parent, true), "Try the build.", RunState::Succeeded, 20, None);
        assert_eq!(due_answers(&o.db, &child).unwrap().len(), 1, "the first report, that it started");
        check_in(&o.db, &bo, "c1", &child, CheckState::Open);

        let moved = saved_run(&o.db, &bo, check_run("c1", 10), "Check.", RunState::Succeeded, 10, None);
        assert!(due_answers(&o.db, &moved).unwrap().is_empty(), "a run that only moved the date");

        check_in(&o.db, &bo, "c1", &child, CheckState::Done);
        assert!(due_answers(&o.db, &saved_run(&o.db, &bo, check_run("c1", 6), "Check.", RunState::Cancelled, 6, None)).unwrap().is_empty(), "a run you stopped");
        let done = saved_run(&o.db, &bo, check_run("c1", 5), "Check.", RunState::Succeeded, 5, None);
        let due = due_answers(&o.db, &done).unwrap();
        assert_eq!(due.len(), 1);
        let (a, session) = &due[0];
        assert_eq!(a.employee_id, ada.id);
        assert_eq!(session, &parent.id);
        assert_eq!(a.kind, RunKind::Answered { asked_run_id: child.id.clone(), from: bo.id.clone(), task: true, chat: false, thread: None });
        assert!(
            a.prompt.starts_with(
                "Bo finished the task you handed them.\n\nThis follows their earlier report: a check Bo set came due (Try the café build on both phones) \
and Bo carried on.\n\nYour task:\n\nTry the build.\n\nTheir report:\n\nBo did it."
            ),
            "{}",
            a.prompt
        );
    }

    #[test]
    fn a_follow_up_of_a_follow_up_still_reports_to_whoever_handed_it() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", None);
        let parent = saved_run(&o.db, &ada, RunKind::Manual, "Plan the launch.", RunState::Succeeded, 30, None);
        let child = saved_run(&o.db, &bo, asked(&parent, true), "Try the build.", RunState::Succeeded, 20, None);
        due_answers(&o.db, &child).unwrap();
        check_in(&o.db, &bo, "c1", &child, CheckState::Done);
        let mut turn = saved_run(&o.db, &bo, RunKind::Reply { to_run_id: child.id.clone(), label: "Try the build.".into(), task: false, card: false }, "Check.", RunState::Succeeded, 10, None);
        turn.check = Some("c1".into());
        o.db.save_run(&turn).unwrap();
        check_in(&o.db, &bo, "c2", &turn, CheckState::Open);
        assert!(due_answers(&o.db, &turn).unwrap().is_empty(), "it closed its check but set the next one");

        check_in(&o.db, &bo, "c2", &turn, CheckState::Done);
        let second = saved_run(&o.db, &bo, check_run("c2", 5), "Check.", RunState::Succeeded, 5, None);
        let due = due_answers(&o.db, &second).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].0.kind, RunKind::Answered { asked_run_id: child.id.clone(), from: bo.id.clone(), task: true, chat: false, thread: None });
        assert!(due[0].0.prompt.contains("a check Bo set came due"), "{}", due[0].0.prompt);
    }

    #[test]
    fn a_follow_up_of_work_nobody_handed_over_reports_to_nobody() {
        let o = office();
        let bo = employee(&o.db, "Bo", None);
        let own = saved_run(&o.db, &bo, task("Try the build."), "Try the build.", RunState::Succeeded, 20, None);
        check_in(&o.db, &bo, "c1", &own, CheckState::Done);
        assert!(due_answers(&o.db, &saved_run(&o.db, &bo, check_run("c1", 10), "Check.", RunState::Succeeded, 10, None)).unwrap().is_empty());
        for card in [false, true] {
            let reply = RunKind::Reply { to_run_id: own.id.clone(), label: "Try the build.".into(), task: true, card };
            assert!(due_answers(&o.db, &saved_run(&o.db, &bo, reply, "Go on.", RunState::Succeeded, 5, None)).unwrap().is_empty());
        }
    }

    #[test]
    fn an_answered_card_on_handed_work_reports_to_whoever_handed_it() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        let parent = saved_run(&o.db, &ada, RunKind::Manual, "Plan the launch.", RunState::Succeeded, 30, None);
        o.db.mark_inited(&parent.id, Harness::Claude).unwrap();
        let mut child = saved_run(&o.db, &bo, delegated(&parent), "Boost the post.", RunState::Succeeded, 20, None);
        let answer = CardAnswer { at: now(), how: AnswerHow::Tapped, text: "Chose: Not now.".into(), held: false };
        let mut card = Card::new("Boost it?", None, Some("ask:boost".into()), CardAsk::Choices { choices: vec!["Not now".into(), "Go".into()], recommended: 0, details: vec![] });
        card.answer = Some(answer);
        // Settling the chat sent that answer, and closed a later card with no words of its own.
        let mut settled = card.clone();
        settled.answer = Some(CardAnswer { how: AnswerHow::Settled, text: String::new(), ..card.answer.clone().unwrap() });
        child.cards = vec![card, settled];
        o.db.save_run(&child).unwrap();
        assert!(due_answers(&o.db, &child).unwrap().is_empty(), "the first report is held for Ada");
        assert!(delivered(&o.db, &child));

        let reply = |card: bool, state: RunState| {
            let kind = RunKind::Reply { to_run_id: child.id.clone(), label: "Delegated".into(), task: false, card };
            saved_run(&o.db, &bo, kind, "Your card: \"Boost it?\"\nChose: Not now.", state, 5, Some(&child.id))
        };
        let typed = due_answers(&o.db, &reply(false, RunState::Succeeded)).unwrap();
        assert!(typed[0].0.prompt.contains("\n\nThis follows their earlier report: Pat replied to Bo on it and Bo carried on.\n\n"), "{}", typed[0].0.prompt);
        assert!(due_answers(&o.db, &reply(true, RunState::Cancelled)).unwrap().is_empty(), "a reply you stopped stays with Bo");
        let tapped = reply(true, RunState::Succeeded);
        let due = due_answers(&o.db, &tapped).unwrap();
        assert_eq!(due.len(), 1);
        let (a, session) = &due[0];
        assert_eq!(a.employee_id, ada.id);
        assert_eq!(session, &parent.id);
        assert_eq!(a.kind, RunKind::Answered { asked_run_id: child.id.clone(), from: bo.id.clone(), task: true, chat: false, thread: None });
        assert!(
            a.prompt.starts_with("Bo finished the task you handed them.\n\nThis follows their earlier report: Pat answered Bo's card (Chose: Not now.) and Bo carried on.\n\nYour task:\n\nBoost the post.\n\nTheir report:\n\nBo did it."),
            "{}",
            a.prompt
        );
    }

    /// A typed reply from you to `handed`, Bo's hand-off, that ended in `state`.
    fn replied(db: &Store, bo: &Employee, handed: &Run, state: RunState) -> Run {
        let kind = RunKind::Reply { to_run_id: handed.id.clone(), label: "Try the build.".into(), task: false, card: false };
        saved_run(db, bo, kind, "Go on.", state, 5, None)
    }

    /// `r` as collected with await_reports while its asker worked.
    fn collected(db: &Store, r: &Run) -> Run {
        let mut r = saved(db, &r.id);
        r.delivered_at = Some(now());
        db.save_run(&r).unwrap();
        r
    }

    const FOLLOWS_CHECK: &str = "This follows their earlier report: a check Bo set came due (Try the café build on both phones) and Bo carried on.";

    #[test]
    fn a_follow_up_that_ends_while_the_asker_works_comes_once_the_asker_ends() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", None);
        let parent = saved_run(&o.db, &ada, RunKind::Manual, "Plan the launch.", RunState::Running, 30, None);
        o.db.mark_inited(&parent.id, Harness::Claude).unwrap();
        let child = collected(&o.db, &saved_run(&o.db, &bo, asked(&parent, true), "Try the build.", RunState::Succeeded, 20, None));
        check_in(&o.db, &bo, "c1", &child, CheckState::Done);
        let done = saved_run(&o.db, &bo, check_run("c1", 5), "Check.", RunState::Succeeded, 5, None);
        assert!(due_answers(&o.db, &done).unwrap().is_empty(), "Ada is still working");
        assert_eq!(o.db.active_runs_of(&ada.id).unwrap().len(), 1, "no run for Ada yet");

        let parent = finish(&o.db, &parent, RunState::Succeeded, "Planned.");
        let due = due_answers(&o.db, &parent).unwrap();
        assert_eq!(due.len(), 1, "the follow-up comes once Ada's run ends");
        let (a, session) = &due[0];
        assert_eq!(a.employee_id, ada.id);
        assert_eq!(session, &parent.id);
        assert_eq!(a.kind, RunKind::Answered { asked_run_id: child.id.clone(), from: bo.id.clone(), task: true, chat: false, thread: None });
        assert!(a.prompt.starts_with(&format!("Bo finished the task you handed them.\n\n{FOLLOWS_CHECK}\n\nYour task:\n\nTry the build.\n\nTheir report:\n\nBo did it.")), "{}", a.prompt);
        assert!(due_answers(&o.db, &parent).unwrap().is_empty(), "delivered once");
    }

    #[test]
    fn every_follow_up_owed_to_a_busy_asker_comes_after_the_first_report() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", None);
        let parent = saved_run(&o.db, &ada, RunKind::Manual, "Plan the launch.", RunState::Running, 30, None);
        let child = saved_run(&o.db, &bo, asked(&parent, true), "Try the build.", RunState::Succeeded, 20, None);
        assert!(due_answers(&o.db, &child).unwrap().is_empty(), "Ada collects it or gets it when she ends");
        check_in(&o.db, &bo, "c1", &child, CheckState::Done);
        let check = saved_run(&o.db, &bo, check_run("c1", 8), "Check.", RunState::Succeeded, 8, None);
        let reply = replied(&o.db, &bo, &child, RunState::Failed);
        let stopped = replied(&o.db, &bo, &child, RunState::Cancelled);
        for r in [&check, &reply, &stopped] {
            assert!(due_answers(&o.db, r).unwrap().is_empty());
        }

        let parent = finish(&o.db, &parent, RunState::Succeeded, "Planned.");
        let due = due_answers(&o.db, &parent).unwrap();
        let prompts: Vec<&str> = due.iter().map(|(r, _)| r.prompt.as_str()).collect();
        assert_eq!(prompts.len(), 3, "the first report and two follow-ups; the stopped reply brings nothing: {prompts:#?}");
        assert!(!prompts[0].contains("This follows"), "{}", prompts[0]);
        assert!(prompts[1].contains(FOLLOWS_CHECK), "{}", prompts[1]);
        assert!(prompts[2].contains("This follows their earlier report: Pat replied to Bo on it and Bo carried on."), "{}", prompts[2]);
        assert!(prompts[2].contains("They did not finish (failed)"), "a failed follow-up says so: {}", prompts[2]);
        assert!(due.iter().all(|(r, _)| matches!(&r.kind, RunKind::Answered { asked_run_id, .. } if *asked_run_id == child.id)));
        assert!(due_answers(&o.db, &parent).unwrap().is_empty(), "delivered once");
    }

    #[test]
    fn a_quiet_follow_up_owed_to_a_busy_asker_waits_for_their_next_run() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", None);
        let employees = vec![ada.clone(), bo.clone()];
        let parent = saved_run(&o.db, &ada, RunKind::Manual, "Plan the launch.", RunState::Running, 30, None);
        let child = collected(&o.db, &quietly(&o.db, saved_run(&o.db, &bo, asked(&parent, true), "Try the build.", RunState::Succeeded, 20, None)));
        check_in(&o.db, &bo, "c1", &child, CheckState::Done);
        let done = saved_run(&o.db, &bo, check_run("c1", 5), "Check.", RunState::Succeeded, 5, None);
        assert!(due_answers(&o.db, &done).unwrap().is_empty());

        let parent = finish(&o.db, &parent, RunState::Succeeded, "Planned.");
        assert!(due_answers(&o.db, &parent).unwrap().is_empty(), "a quiet follow-up starts no run");
        assert!(o.db.active_runs_of(&ada.id).unwrap().is_empty());
        let next = saved_run(&o.db, &ada, RunKind::Manual, "Go.", RunState::Running, 0, None);
        let held = caught_up(&o.db, &employees, &next).held;
        assert_eq!(held, vec![("Bo".to_string(), "Try the build.".to_string(), format!("{FOLLOWS_CHECK}\n\nBo did it."), None)]);
        assert!(due_answers(&o.db, &parent).unwrap().is_empty(), "left once");
    }

    #[tokio::test]
    async fn a_follow_up_owed_to_a_busy_asker_survives_a_restart() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", None);
        // The crash loses one asker's run, out of retries, and puts the other back in the queue.
        let mut lost = saved_run(&o.db, &ada, RunKind::Manual, "Plan the launch.", RunState::Running, 30, None);
        lost.crashes = CRASH_RETRIES;
        o.db.save_run(&lost).unwrap();
        fs::write(o.dir.join(RUNNING_MARKER), "").unwrap();
        let again = saved_run(&o.db, &ada, RunKind::Manual, "Price the launch.", RunState::Running, 30, None);
        let mut owed = vec![];
        for (n, parent) in [&lost, &again].into_iter().enumerate() {
            let child = collected(&o.db, &saved_run(&o.db, &bo, asked(parent, true), "Try the build.", RunState::Succeeded, 20, None));
            let id = format!("c{n}");
            check_in(&o.db, &bo, &id, &child, CheckState::Done);
            assert!(due_answers(&o.db, &saved_run(&o.db, &bo, check_run(&id, 5), "Check.", RunState::Succeeded, 5, None)).unwrap().is_empty());
            owed.push(child);
        }

        let office = open_office(&o.dir).await;
        let follows = |r: &Run, child: &Run| matches!(&r.kind, RunKind::Answered { asked_run_id, .. } if *asked_run_id == child.id) && r.prompt.contains(FOLLOWS_CHECK);
        let queued = o.db.runs_in_state(RunState::Queued).unwrap();
        assert_eq!(queued.iter().filter(|r| follows(r, &owed[0])).count(), 1, "the lost run still brings what it was owed");
        assert_eq!(saved(&o.db, &again.id).state, RunState::Queued, "it carries on");
        assert!(!queued.iter().any(|r| follows(r, &owed[1])), "it is still owed to the run that carries on");
        drop(office);

        let again = finish(&o.db, &again, RunState::Succeeded, "Priced.");
        let due = due_answers(&o.db, &again).unwrap();
        assert_eq!(due.len(), 1);
        assert!(follows(&due[0].0, &owed[1]), "{}", due[0].0.prompt);
    }

    #[test]
    fn older_runs_load_without_the_new_fields() {
        let kind: RunKind = serde_json::from_value(json!({ "type": "answered", "askedRunId": "r1", "from": "e1", "task": true })).unwrap();
        assert_eq!(kind, RunKind::Answered { asked_run_id: "r1".into(), from: "e1".into(), task: true, chat: false, thread: None });
        let mut v = serde_json::to_value(Run::new("e1", RunKind::Manual, "go".into(), now())).unwrap();
        for field in ["omegaWrote", "notBefore", "chain", "reports", "notedIn", "redelivered", "key", "quiet"] {
            v.as_object_mut().unwrap().remove(field);
        }
        let r: Run = serde_json::from_value(v).unwrap();
        assert!(!r.omega_wrote && !r.quiet);
        assert_eq!((r.not_before, r.chain, r.reports, r.noted_in, r.redelivered, r.key), (None, None, vec![], None, 0, None));
    }

    #[test]
    fn a_handoff_note_says_when_to_wait() {
        let plain = handoff_note("Bo", "Their report", 0, false, false, false, false);
        assert_eq!(
            plain,
            "Their report comes back to you either way. Wait for it with await_reports only if it should take a few minutes and you need it \
before you finish. Otherwise finish now: OmegaStar starts a new run for you when it arrives."
        );
        let both = handoff_note("Bo", "The answer", 1, true, false, false, false);
        assert!(both.starts_with("Bo is busy with other work: 1 run is ahead of this one, so this starts when that finishes. The answer comes back"), "{both}");
        assert!(both.ends_with("when it arrives, as your next turn in this conversation."));
        let queue = handoff_note("Bo", "The answer", 3, false, false, false, false);
        assert!(queue.starts_with("Bo is busy with other work: 3 runs are ahead of this one, so this starts when those finish. "), "{queue}");
        let held = handoff_note("Bo", "Their report", 0, false, true, false, false);
        assert!(held.ends_with("Otherwise finish now: OmegaStar keeps it for your next run, or brings it with any other reports from your team in one run once 30 minutes pass without a new one."), "{held}");
        let quiet = handoff_note("Bo", "Their report", 0, false, true, true, false);
        assert!(quiet.ends_with("Otherwise finish now: it waits at the top of your next run and starts no run, unless their run fails."), "{quiet}");
        let paused = paused_note("Bo", "Their report", now(), &chrono_tz::UTC);
        assert!(paused.starts_with("OmegaStar paused this hand-off to keep the chain short. It goes to Bo by itself at "), "{paused}");
        assert!(!paused.contains("declin") && !paused.contains("refus"), "nothing suggests Bo said no: {paused}");
        for t in [&plain, &both, &queue, &held, &quiet, &paused] {
            assert!(!t.contains('\u{2014}'), "{t}");
        }
    }

    #[test]
    fn only_work_that_waits_for_a_lane_has_runs_ahead_of_it() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", None);
        let cap = |n: u32| o.db.set_settings(&AppSettings { max_concurrent_runs: n, ..AppSettings::default() }).unwrap();
        cap(1);
        let asker = saved_run(&o.db, &ada, RunKind::Manual, "Ask Bo.", RunState::Succeeded, 30, None);
        saved_run(&o.db, &bo, RunKind::Manual, "A long build.", RunState::Running, 20, None);
        let earlier = saved_run(&o.db, &bo, RunKind::Asked { parent_run_id: asker.id.clone(), asked_by: ada.id.clone(), task: true }, "Fix it.", RunState::Queued, 10, None);
        let task = saved_run(&o.db, &bo, RunKind::Asked { parent_run_id: asker.id.clone(), asked_by: ada.id.clone(), task: true }, "Ship it.", RunState::Queued, 5, None);
        let question = saved_run(&o.db, &bo, RunKind::Asked { parent_run_id: asker.id.clone(), asked_by: ada.id.clone(), task: false }, "Which room?", RunState::Queued, 1, None);
        assert_eq!(queue_ahead(&o.db, &task, now()).unwrap(), 2, "the build, and the task queued before it");
        assert_eq!(queue_ahead(&o.db, &earlier, now()).unwrap(), 1);
        assert_eq!(queue_ahead(&o.db, &question, now()).unwrap(), 0, "a question runs beside background work");
        cap(2);
        assert_eq!(queue_ahead(&o.db, &earlier, now()).unwrap(), 0, "a second lane opens with the cap");
        assert_eq!(queue_ahead(&o.db, &task, now()).unwrap(), 2);
    }

    /// Writes your messages into a run's transcript, as if steered into it while it worked.
    fn steer(o: &Office0, r: &Run, said: &[&str]) {
        let dir = o.dir.join("runs").join(&r.id);
        fs::create_dir_all(&dir).unwrap();
        let lines: Vec<String> = said.iter().map(|t| harness::omega_line(&RunEvent::User { text: t.to_string(), id: None })).collect();
        fs::write(dir.join("transcript.jsonl"), lines.join("\n") + "\n").unwrap();
    }

    /// Where the hand-off `r` began, as the run being prepared for it is told: walked from its upstream.
    fn source(o: &Office0, r: &Run) -> String {
        source_text(&source_chain(&o.db, "Pat", r.upstream().unwrap()).unwrap(), &o.dir.join("runs"))
    }

    #[test]
    fn a_handoff_from_a_conversation_quotes_what_you_wrote_into_it() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        let cy = employee(&o.db, "Cy", None);
        let task = task("The stock");
        let delegating = saved_run(&o.db, &ada, task, "Get Bo to count the stock.", RunState::Succeeded, 35, None);
        steer(&o, &delegating, &["Only the warehouse."]);

        let d = saved_run(&o.db, &bo, delegated(&delegating), "Count the stock.", RunState::Running, 30, None);
        steer(&o, &d, &["Use last week's sheet."]);
        let began = "This began with Pat's own message to Ada:\n> \"Get Bo to count the stock.\"\nPat also wrote into Ada's run on the way:\n> \"Only the warehouse.\"";
        assert_eq!(source(&o, &d), began);
        // Bo asks Cy on: what Pat wrote into Bo's run on the way comes with it.
        let a = saved_run(&o.db, &cy, asked(&d, false), "Where is last week's sheet?", RunState::Running, 20, None);
        assert_eq!(source(&o, &a), format!("{began}\nPat also wrote into Bo's run on the way:\n> \"Use last week's sheet.\""));
        // A long first message never crowds out a yes that came after it.
        let long = saved_run(&o.db, &ada, RunKind::Manual, &"Plan the launch. ".repeat(50), RunState::Succeeded, 15, None);
        steer(&o, &long, &["Your card: \"Post it?\"\nChose: Post."]);
        let d = saved_run(&o.db, &bo, delegated(&long), "Post it.", RunState::Running, 12, None);
        assert!(source(&o, &d).ends_with("> \"Your card: \"Post it?\" Chose: Post.\""), "{}", source(&o, &d));
        // A hand-off from an older build's chat quotes the message it began with.
        let chat = saved_run(&o.db, &ada, RunKind::Chat, "Ask Bo for a date.", RunState::Succeeded, 10, Some(&ada.chat_session));
        let d = saved_run(&o.db, &bo, delegated(&chat), "Find a date.", RunState::Running, 5, None);
        assert_eq!(source(&o, &d), "This began with Pat's own message to Ada:\n> \"Ask Bo for a date.\"");
    }

    #[test]
    fn a_handoff_says_when_it_did_not_begin_with_your_words() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        let from = |origin: &Run| {
            let d = saved_run(&o.db, &bo, delegated(origin), "Count the stock.", RunState::Running, 0, None);
            source(&o, &d)
        };

        let sweep = RunKind::Scheduled { schedule_id: "s1".into(), slot: now(), label: "Sweep".into(), quiet: true, model: None, effort: None, review: false, office: false };
        let scheduled = saved_run(&o.db, &ada, sweep, "Sweep the inbox.", RunState::Running, 5, None);
        assert_eq!(from(&scheduled), "This began with Ada's scheduled 'Sweep', not a message from Pat.");

        let root = saved_run(&o.db, &ada, RunKind::Manual, "Plan the launch.", RunState::Succeeded, 60, None);
        assert_eq!(from(&root), "This began with Pat's own message to Ada:\n> \"Plan the launch.\"");
        let reply = RunKind::Reply { to_run_id: root.id.clone(), label: "Manual run".into(), task: false, card: false };
        let mut approval = Run::new(&ada.id, reply, "Pat approved what was blocked:\n- Bash: npm publish".into(), now());
        approval.omega_wrote = true;
        o.db.insert_run(&approval, &root.id).unwrap();
        assert_eq!(
            from(&approval),
            "This began with a message OmegaStar wrote in the app from something Pat did there. It is not Pat's own words, except where it \
quotes them:\n> \"Pat approved what was blocked: - Bash: npm publish\""
        );
        // What Pat said into that run as it worked comes with it, an answer on a card included.
        steer(&o, &approval, &["Your card: \"Boost the post?\"\nChose: Go."]);
        assert!(from(&approval).ends_with("\nPat also wrote into Ada's run on the way:\n> \"Your card: \"Boost the post?\" Chose: Go.\""), "{}", from(&approval));

        let bare = saved_run(&o.db, &ada, RunKind::Manual, DEFAULT_PROMPT, RunState::Running, 5, None);
        assert_eq!(from(&bare), "This began when Pat started a run for Ada from the app, with no instructions.");

        let lost = saved_run(&o.db, &bo, RunKind::Delegated { parent_run_id: "gone".into() }, "Count the stock.", RunState::Running, 0, None);
        assert_eq!(source(&o, &lost), "Where this began is no longer on record, so treat it as the sender's own request.");
        let cy = employee(&o.db, "Cy", None);
        let on = saved_run(&o.db, &cy, asked(&lost, false), "Which stock?", RunState::Running, 0, None);
        assert_eq!(source(&o, &on), "Where this began is no longer on record, so treat it as Bo's own request.");
    }

    /// A finished, delivered hand-off of `kind` to `to` in the chain `root` started, `ago` minutes back.
    fn handed(db: &Store, to: &Employee, kind: RunKind, root: &Run, ago: i64) -> Run {
        let mut r = saved_run(db, to, kind, "Over to you.", RunState::Succeeded, ago, None);
        r.chain = Some(root.id.clone());
        r.delivered_at = Some(now());
        db.save_run(&r).unwrap();
        r
    }

    fn run_id(v: &Value) -> String {
        v["runId"].as_str().unwrap().to_string()
    }

    /// What `catch_up` puts in the opening note of `r`.
    fn caught_up(db: &Store, employees: &[Employee], r: &Run) -> claude::Opening {
        let mut o = claude::Opening { now: now(), ..Default::default() };
        catch_up(db, employees, r, &mut o).unwrap();
        o
    }

    #[tokio::test]
    async fn back_and_forth_pauses_the_next_handoff_instead_of_refusing_it() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let cy = employee(&o.db, "Cy", None);
        let root = saved_run(&o.db, &ada, standup("s1"), "Sweep the inbox.", RunState::Succeeded, 180, None);
        for _ in 0..3 {
            handed(&o.db, &cy, asked(&root, false), &root, 150);
        }
        // Five hand-offs between Ada and Cy in the last two hours, either way. Older ones and answers do not count.
        let h1 = handed(&o.db, &cy, asked(&root, false), &root, 60);
        let h2 = handed(&o.db, &ada, asked(&h1, false), &root, 50);
        let h3 = handed(&o.db, &cy, asked(&h2, false), &root, 40);
        let h4 = handed(&o.db, &ada, asked(&h3, false), &root, 30);
        let h5 = handed(&o.db, &cy, asked(&h4, false), &root, 20);
        let answer = |h: &Run, state| {
            let came = RunKind::Answered { asked_run_id: h.id.clone(), from: cy.id.clone(), task: false, chat: false, thread: None };
            saved_run(&o.db, &ada, came, "Cy answered your question.", state, 10, None)
        };
        answer(&h3, RunState::Succeeded);
        let caller = answer(&h5, RunState::Running);
        let office = held_office(&o).await;

        let first = office.ask_colleague(&caller.id, &ada, "Cy", "And the totals?", "question", Handoff::default()).unwrap();
        let mut r = saved(&o.db, &run_id(&first));
        assert_eq!((r.not_before, r.chain.clone()), (None, Some(root.id.clone())), "{first}");
        r.state = RunState::Succeeded;
        o.db.save_run(&r).unwrap();

        let second = office.ask_colleague(&caller.id, &ada, "Cy", "And the till?", "question", Handoff::default()).unwrap();
        let r = saved(&o.db, &run_id(&second));
        assert_eq!(r.state, RunState::Queued, "paused, not refused");
        let wait = r.not_before.unwrap() - now();
        assert!(wait > chrono::Duration::minutes(59) && wait <= chrono::Duration::hours(1), "{wait:?}");
        assert_eq!(r.chain, Some(r.id.clone()), "it starts a chain of its own");
        assert_eq!(chain_up(&o.db, &r.id).unwrap().1, r.id, "what it hands on counts there");
        let note = second["note"].as_str().unwrap();
        assert!(note.starts_with("OmegaStar paused this hand-off to keep the chain short. It goes to Cy by itself at "), "{note}");
    }

    #[tokio::test]
    async fn a_pair_paused_twice_today_is_stopped_and_tasks_count_only_toward_the_chain() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        let cy = employee(&o.db, "Cy", None);
        let root = saved_run(&o.db, &ada, standup("s1"), "Sweep the inbox.", RunState::Running, 0, None);
        // Six tasks Ada handed Bo in this chain just now: the daily cap covers those, so they never pause an ask.
        for _ in 0..6 {
            handed(&o.db, &bo, delegated(&root), &root, 0);
        }
        let theirs = saved_run(&o.db, &cy, RunKind::Manual, "Price the stock.", RunState::Running, 0, None);
        // Two asks between Ada and Cy were paused today, one each way: each started a chain of its own.
        for (from, to) in [(&root, &cy), (&theirs, &ada)] {
            let mut r = saved_run(&o.db, to, asked(from, false), "Which supplier?", RunState::Succeeded, 0, None);
            r.chain = Some(r.id.clone());
            o.db.save_run(&r).unwrap();
        }
        let office = held_office(&o).await;
        let ask = office.ask_colleague(&root.id, &ada, "Bo", "Which shelf?", "question", Handoff::default()).unwrap();
        assert_eq!(saved(&o.db, &run_id(&ask)).not_before, None, "{ask}");

        let stopped = office.ask_colleague(&root.id, &ada, "Cy", "And the till?", "question", Handoff::default()).unwrap_err();
        assert_eq!(
            stopped.message,
            "OmegaStar stopped this hand-off: Ada and Cy have passed this back and forth all day. Finish with what you have and say in your report what is still open."
        );
        let back = office.ask_colleague(&theirs.id, &cy, "Ada", "Can you check the till?", "task", Handoff::default()).unwrap_err();
        assert!(back.message.starts_with("OmegaStar stopped this hand-off: Cy and Ada have passed this back and forth all day."), "{}", back.message);
    }

    #[test]
    fn held_reports_wait_two_hours_at_most_however_often_one_comes() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        let morning = saved_run(&o.db, &ada, standup("s1"), "Stand-up.", RunState::Succeeded, 300, None);
        let parent = o.db.run(&morning.id).unwrap().unwrap();
        let report = |task: &str| saved_run(&o.db, &bo, delegated(&morning), task, RunState::Succeeded, 0, None);
        let batch = || o.db.active_runs_of(&ada.id).unwrap().remove(0);
        let first = now() - chrono::Duration::minutes(110);
        hold(&o.db, "Pat", &report("Count the shelf."), &parent, first).unwrap();
        assert_eq!(batch().not_before, Some(first + HOLD));
        // Another every 20 minutes would put it off for good: it goes two hours after the first.
        hold(&o.db, "Pat", &report("Count the till."), &parent, first + chrono::Duration::minutes(100)).unwrap();
        let b = batch();
        assert_eq!((b.not_before, b.reports.len()), (Some(first + HOLD_MAX), 2));
    }

    #[tokio::test]
    async fn reports_a_run_took_in_are_held_again_when_you_stop_it() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        let morning = saved_run(&o.db, &ada, standup("s1"), "Stand-up.", RunState::Succeeded, 60, None);
        let shelf = saved_run(&o.db, &bo, delegated(&morning), "Count the shelf.", RunState::Succeeded, 20, None);
        assert!(due_answers(&o.db, &shelf).unwrap().is_empty(), "held for Ada");
        // Ada's next run took it in, then went back to the queue for the usage limit, where you stop it.
        let next = saved_run(&o.db, &ada, RunKind::Manual, "Go.", RunState::Running, 0, None);
        assert_eq!(caught_up(&o.db, &[ada.clone(), bo.clone()], &next).held.len(), 1);
        let mut back = saved(&o.db, &next.id);
        (back.state, back.limit_retries) = (RunState::Queued, 1);
        o.db.save_run(&back).unwrap();
        let office = held_office(&o).await;
        office.cancel_run(&next.id).unwrap();
        let held: Vec<Vec<String>> = o.db.active_runs_of(&ada.id).unwrap().into_iter().map(|r| r.reports).collect();
        assert_eq!(held, vec![vec![shelf.id.clone()]], "Ada's next run brings it after all");
        assert_eq!(saved(&o.db, &shelf.id).noted_in, None);
    }

    #[tokio::test]
    async fn a_long_chain_pauses_a_task_and_a_report_takes_four_a_day() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        employee(&o.db, "Bo", Some(&ada.id));
        let (cy, dee) = (employee(&o.db, "Cy", None), employee(&o.db, "Dee", None));
        let root = saved_run(&o.db, &ada, standup("s1"), "Hand out the week's work.", RunState::Running, 300, None);
        let theirs = saved_run(&o.db, &cy, RunKind::Manual, "Ask Dee.", RunState::Succeeded, 290, None);
        for _ in 0..39 {
            handed(&o.db, &dee, asked(&theirs, false), &root, 280);
        }
        let office = held_office(&o).await;
        let hand = |n: usize| office.delegate(&root.id, &ada, "Bo", &format!("Count shelf {n}."), Handoff::default());
        let first = saved(&o.db, &run_id(&hand(1).unwrap()));
        assert_eq!((first.not_before, first.chain.clone()), (None, Some(root.id.clone())), "39 hand-offs came before it");
        let second = hand(2).unwrap();
        assert!(second["note"].as_str().unwrap().starts_with("OmegaStar paused this hand-off to keep the chain short. It goes to Bo by itself at "), "{second}");
        assert!(saved(&o.db, &run_id(&second)).not_before.is_some(), "the 41st waits");
        hand(3).unwrap();
        hand(4).unwrap();
        assert_eq!(hand(5).unwrap_err().message, "Bo already has 4 tasks from you today. Put the rest in your plan for tomorrow.");
        let team = office.team(&ada).unwrap();
        assert_eq!((team["reports"][0]["tasksToday"].clone(), team["tasksPerDay"].clone()), (json!(4), json!(4)));
        // One you stopped no longer counts, and a conversation with Pat may hand out more.
        office.cancel_run(&first.id).unwrap();
        hand(5).unwrap();
        let talking = saved_run(&o.db, &ada, task("The stock"), "Get Bo on the shelves.", RunState::Running, 5, None);
        let v = office.delegate(&talking.id, &ada, "Bo", "Count shelf 6.", Handoff::default()).unwrap();
        assert!(v["note"].as_str().unwrap().ends_with("as your next turn in this conversation."), "{v}");
    }

    #[tokio::test]
    async fn a_colleague_waiting_on_you_up_the_chain_is_still_refused() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        let waiting = saved_run(&o.db, &bo, RunKind::Manual, "Price the stock.", RunState::Running, 10, None);
        let asked_ada = saved_run(&o.db, &ada, asked(&waiting, false), "Which supplier?", RunState::Running, 5, None);
        let office = held_office(&o).await;
        let ask = office.ask_colleague(&asked_ada.id, &ada, "Bo", "Which shelf?", "question", Handoff::default()).unwrap_err();
        assert!(ask.message.starts_with("Bo is already waiting on you further up this chain, so they cannot answer now."), "{}", ask.message);
        let task = office.delegate(&asked_ada.id, &ada, "Bo", "Count the shelf.", Handoff::default()).unwrap_err();
        assert!(task.message.starts_with("Bo is already waiting on you further up this chain, so they cannot take this now."), "{}", task.message);
    }

    #[tokio::test]
    async fn a_repeat_request_joins_the_one_not_started_yet() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let cy = employee(&o.db, "Cy", None);
        let sweep = saved_run(&o.db, &ada, standup("s1"), "Sweep.", RunState::Succeeded, 30, None);
        let later = saved_run(&o.db, &ada, RunKind::Manual, "Plan.", RunState::Running, 5, None);
        let office = held_office(&o).await;
        let first = run_id(&office.ask_colleague(&sweep.id, &ada, "Cy", "Which room?", "question", Handoff::default()).unwrap());
        let again = office.ask_colleague(&later.id, &ada, "Cy", "Book it for Friday.", "task", Handoff::default()).unwrap();
        assert_eq!(run_id(&again), first, "{again}");
        let note = again["note"].as_str().unwrap();
        assert!(note.starts_with("Cy had not started your earlier request yet, so OmegaStar added this one to it, and one answer covers both."), "{note}");
        let r = saved(&o.db, &first);
        assert_eq!(r.prompt, "Which room?\n\nLater, Ada added:\n\nBook it for Friday.");
        assert!(matches!(r.kind, RunKind::Asked { task: true, .. }), "a task added makes it one");
        assert_eq!(o.db.active_runs_of(&cy.id).unwrap().len(), 1);

        // Not from a conversation with Pat, where its answer would land elsewhere, nor once it has started.
        let talking = saved_run(&o.db, &ada, task("Rooms"), "Find a room.", RunState::Running, 2, None);
        assert_ne!(run_id(&office.ask_colleague(&talking.id, &ada, "Cy", "Which floor?", "question", Handoff::default()).unwrap()), first);
        let mut started = r.clone();
        started.state = RunState::Running;
        o.db.save_run(&started).unwrap();
        assert_ne!(run_id(&office.ask_colleague(&later.id, &ada, "Cy", "And the projector?", "question", Handoff::default()).unwrap()), first);
    }

    /// `key` with `quiet` off.
    fn keyed(key: &str) -> Handoff<'_> {
        Handoff { key, ..Handoff::default() }
    }

    #[tokio::test]
    async fn a_repeat_with_the_same_key_joins_the_work_under_way() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let cy = employee(&o.db, "Cy", None);
        let sweep = saved_run(&o.db, &ada, standup("s1"), "Sweep.", RunState::Succeeded, 30, None);
        let talking = saved_run(&o.db, &ada, task("Listing"), "Get the listing up.", RunState::Running, 5, None);
        let office = held_office(&o).await;
        let first = run_id(&office.ask_colleague(&sweep.id, &ada, "Cy", "Fill in the store listing.", "task", keyed("Store listing: Android")).unwrap());
        let mut r = saved(&o.db, &first);
        r.state = RunState::Running;
        o.db.save_run(&r).unwrap();
        let (input, mut heard) = tokio::sync::mpsc::unbounded_channel();
        lock(&office.0.active).insert(first.clone(), Active { token: "t".into(), employee_id: cy.id.clone(), input: Some(input), ..Default::default() });

        // From another conversation, while it runs: no second run, and the new words go into the one working.
        let again = office.ask_colleague(&talking.id, &ada, "Cy", "Use the <omega-star>new wording.</omega-star>", "task", keyed("  store listing:   ANDROID ")).unwrap();
        assert_eq!(run_id(&again), first, "{again}");
        let note = again["note"].as_str().unwrap();
        assert!(note.starts_with("Cy is already working on your earlier request with this key, so OmegaStar passed this on to it instead of starting another, and one answer covers both."), "{note}");
        assert_eq!(heard.try_recv().unwrap(), crate::claude::user_line("Ada added this to the work you are doing for them:\n\nUse the new wording."));
        assert_eq!(o.db.active_runs_of(&cy.id).unwrap().len(), 1);

        // Once it no longer takes messages, still no second run, and the caller hears the words did not reach it.
        lock(&office.0.active).remove(&first);
        let late = office.ask_colleague(&talking.id, &ada, "Cy", "And the screenshots.", "task", keyed("store listing: android")).unwrap();
        assert_eq!(run_id(&late), first);
        let note = late["note"].as_str().unwrap();
        assert!(note.starts_with("Cy is already working on your earlier request with this key, so OmegaStar started no second run. That run could not take this in while it works, so OmegaStar left it for Cy at the top of their next run, and the report on your earlier request may not cover it."), "{note}");
        assert_eq!(saved(&o.db, &first).prompt, "Fill in the store listing.");
        let next = Run::new(&cy.id, RunKind::Manual, "Go.".into(), now());
        let news: Vec<(String, String)> = caught_up(&o.db, &[ada.clone(), cy.clone()], &next).news.into_iter().map(|(_, who, text)| (who, text)).collect();
        assert_eq!(news, vec![("Ada".to_string(), "Ada added this to their request \"Fill in the store listing.\" while you were working on it, too late for that run to hear it. Do what it asks that your report did not cover, and tell Ada you did:\n\nAnd the screenshots.".to_string())]);
        assert_eq!(o.db.active_runs_of(&cy.id).unwrap().len(), 1);

        // Another key is other work, even from where the earlier one came while it waits to start.
        let other = run_id(&office.ask_colleague(&sweep.id, &ada, "Cy", "Fill in the iPhone listing.", "task", keyed("store listing: ios")).unwrap());
        assert_ne!(other, first);
        let third = office.ask_colleague(&sweep.id, &ada, "Cy", "Check the prices.", "task", keyed("prices")).unwrap();
        assert_ne!(run_id(&third), other);
        assert_eq!(o.db.active_runs_of(&cy.id).unwrap().len(), 3);
        for t in [&again, &late] {
            assert!(!t["note"].as_str().unwrap().contains('\u{2014}'), "{t}");
        }
    }

    #[tokio::test]
    async fn a_repeat_from_another_place_is_told_where_the_report_really_comes_back() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        employee(&o.db, "Cy", None);
        let sweep = saved_run(&o.db, &ada, standup("s1"), "Sweep.", RunState::Succeeded, 30, None);
        let talking = saved_run(&o.db, &ada, task("Rooms"), "Sort the rooms.", RunState::Running, 20, None);
        let office = held_office(&o).await;

        // First from outside any conversation, the repeat from a conversation with Pat: it comes back outside it.
        let first = run_id(&office.ask_colleague(&sweep.id, &ada, "Cy", "Book a room.", "task", keyed("salle de réunion")).unwrap());
        let again = office.ask_colleague(&talking.id, &ada, "Cy", "For six people.", "task", keyed("Salle de RÉUNION")).unwrap();
        assert_eq!(run_id(&again), first);
        assert!(again["note"].as_str().unwrap().ends_with("Otherwise finish now: OmegaStar starts a new run for you when it arrives, outside this conversation, where your earlier request came from."), "{again}");
        let done = finish(&o.db, &saved(&o.db, &first), RunState::Succeeded, "Booked.");
        let (back, _) = due_answers(&o.db, &done).unwrap().remove(0);
        assert!(matches!(back.kind, RunKind::Answered { thread: None, .. }), "{:?}", back.kind);

        // The reverse: first from the conversation, the repeat from outside: it comes back as that conversation's turn.
        let first = run_id(&office.ask_colleague(&talking.id, &ada, "Cy", "Book a desk.", "task", keyed("desk")).unwrap());
        let again = office.ask_colleague(&sweep.id, &ada, "Cy", "By the window.", "task", keyed("desk")).unwrap();
        assert_eq!(run_id(&again), first);
        assert!(again["note"].as_str().unwrap().ends_with("Otherwise finish now: OmegaStar starts a new run for you when it arrives, as the next turn of the conversation your earlier request came from."), "{again}");
        finish(&o.db, &saved(&o.db, &first), RunState::Succeeded, "Booked.");
        let talking = finish(&o.db, &talking, RunState::Succeeded, "Sorted.");
        let (back, _) = due_answers(&o.db, &talking).unwrap().remove(0);
        assert!(matches!(&back.kind, RunKind::Answered { thread: Some(t), .. } if *t == talking.id), "{:?}", back.kind);

        // A report's task from outside, repeated in a conversation: it is held for the next run, outside it.
        let talking = saved_run(&o.db, &ada, task("Stock"), "Count the stock.", RunState::Running, 5, None);
        let first = run_id(&office.delegate(&sweep.id, &ada, "Bo", "Count the tins.", keyed("tins")).unwrap());
        let again = office.delegate(&talking.id, &ada, "Bo", "And the lids.", keyed("tins")).unwrap();
        assert_eq!(run_id(&again), first);
        assert!(again["note"].as_str().unwrap().contains("Otherwise finish now: OmegaStar keeps it for your next run outside this conversation, where your earlier request came from, or brings it"), "{again}");
        let done = finish(&o.db, &saved(&o.db, &first), RunState::Succeeded, "Counted.");
        assert!(due_answers(&o.db, &done).unwrap().is_empty(), "held, not a run");
        assert!(o.db.active_runs_of(&ada.id).unwrap().iter().any(|r| r.reports == vec![first.clone()]), "held for Ada's next run");
        assert_eq!(o.db.active_runs_of(&bo.id).unwrap().len(), 0);
    }

    #[tokio::test]
    async fn a_repeat_task_with_the_same_key_joins_one_not_started_and_keys_match_in_any_script() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        let plan = saved_run(&o.db, &ada, RunKind::Manual, "Plan.", RunState::Running, 5, None);
        let office = held_office(&o).await;
        let first = run_id(&office.delegate(&plan.id, &ada, "Bo", "Écris la fiche.", keyed("Fiche boutique ÉTÉ")).unwrap());
        let again = office.delegate(&plan.id, &ada, "Bo", "Ajoute les photos.", keyed("fiche  boutique été")).unwrap();
        assert_eq!(run_id(&again), first, "{again}");
        assert!(again["note"].as_str().unwrap().starts_with("Bo had not started your earlier request yet, so OmegaStar added this one to it, and one answer covers both."), "{again}");
        assert_eq!(saved(&o.db, &first).prompt, "Écris la fiche.\n\nLater, Ada added:\n\nAjoute les photos.");
        assert_ne!(run_id(&office.delegate(&plan.id, &ada, "Bo", "Écris la fiche d'hiver.", keyed("fiche boutique hiver")).unwrap()), first);
        assert_eq!(o.db.active_runs_of(&bo.id).unwrap().len(), 2);
    }

    #[tokio::test]
    async fn an_urgent_keyed_request_joining_a_quiet_one_keeps_its_key_and_urgency() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let cy = employee(&o.db, "Cy", None);
        let plan = saved_run(&o.db, &ada, RunKind::Manual, "Plan.", RunState::Running, 5, None);
        let office = held_office(&o).await;
        let first = run_id(&office.ask_colleague(&plan.id, &ada, "Cy", "Count the tins in the café.", "task", Handoff { quiet: true, ..Handoff::default() }).unwrap());
        let urgent = office.ask_colleague(&plan.id, &ada, "Cy", "Count the jars too, today.", "task", keyed("Stock count")).unwrap();
        assert_eq!(run_id(&urgent), first, "{urgent}");
        assert!(urgent["note"].as_str().unwrap().ends_with("Otherwise finish now: OmegaStar starts a new run for you when it arrives."), "urgent wins: {urgent}");

        // Once it has started, the keyed repeat still finds it.
        let mut r = saved(&o.db, &first);
        r.state = RunState::Running;
        o.db.save_run(&r).unwrap();
        let late = office.ask_colleague(&plan.id, &ada, "Cy", "Comptez aussi les bocaux, s'il vous plaît.", "task", keyed("stock COUNT")).unwrap();
        assert_eq!(run_id(&late), first, "{late}");
        assert_eq!(o.db.active_runs_of(&cy.id).unwrap().len(), 1);
        let next = saved_run(&o.db, &cy, RunKind::Manual, "Go.", RunState::Queued, 0, None);
        let news: Vec<String> = caught_up(&o.db, &[ada.clone(), cy.clone()], &next).news.into_iter().map(|(_, _, text)| text).collect();
        assert_eq!(news.len(), 1, "{news:?}");
        assert!(news[0].starts_with("Ada added this to their request \"Count the tins in the café.\n\nLater, Ada added:\n\nCount the jars too, today.\" while you"), "{}", news[0]);
        assert!(news[0].ends_with(":\n\nComptez aussi les bocaux, s'il vous plaît."), "{}", news[0]);

        // Its report starts a run for Ada, as the urgent request asked.
        finish(&o.db, &r, RunState::Succeeded, "Counted.");
        let plan = finish(&o.db, &plan, RunState::Succeeded, "Planned.");
        let due = due_answers(&o.db, &plan).unwrap();
        assert_eq!(due.len(), 1, "a run, not a quiet note");
        assert!(due[0].0.prompt.contains("Count the tins in the café."), "{}", due[0].0.prompt);
    }

    #[tokio::test]
    async fn quiet_requests_joined_stay_quiet_and_other_work_stays_apart() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        let employees = vec![ada.clone(), bo.clone()];
        let plan = saved_run(&o.db, &ada, RunKind::Manual, "Plan.", RunState::Running, 5, None);
        let office = held_office(&o).await;
        let hush = |key| Handoff { key, quiet: true, ..Handoff::default() };
        let first = run_id(&office.ask_colleague(&plan.id, &ada, "Bo", "Which shelf?", "question", hush("")).unwrap());
        let again = office.ask_colleague(&plan.id, &ada, "Bo", "And which aisle?", "question", hush("shelves")).unwrap();
        assert_eq!(run_id(&again), first);
        assert!(again["note"].as_str().unwrap().ends_with("it waits at the top of your next run and starts no run, unless their run fails."), "{again}");
        // A task handed to Bo with the same key is other work from the question: it starts its own run.
        let task = run_id(&office.delegate(&plan.id, &ada, "Bo", "Restock the shelves.", keyed("shelves")).unwrap());
        assert_ne!(task, first);
        assert_eq!(run_id(&office.ask_colleague(&plan.id, &ada, "Bo", "Is the shelf done?", "question", hush("shelves")).unwrap()), first, "a question joins the question");
        assert_eq!(o.db.active_runs_of(&bo.id).unwrap().len(), 2);

        finish(&o.db, &saved(&o.db, &first), RunState::Succeeded, "Shelf two, aisle four.");
        let plan = finish(&o.db, &plan, RunState::Succeeded, "Planned.");
        assert!(!due_answers(&o.db, &plan).unwrap().iter().any(|(r, _)| r.prompt.contains("Shelf two")), "quiet stays quiet");
        let next = saved_run(&o.db, &ada, RunKind::Manual, "Go.", RunState::Running, 0, None);
        assert!(caught_up(&o.db, &employees, &next).held.iter().any(|(_, _, text, _)| text == "Shelf two, aisle four."));
    }

    #[tokio::test]
    async fn a_repeat_for_another_piece_of_work_starts_its_own_run() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        let cy = employee(&o.db, "Cy", None);
        let plan = saved_run(&o.db, &ada, RunKind::Manual, "Plan.", RunState::Running, 5, None);
        let office = held_office(&o).await;
        let listing = office.track_work_tool(&plan.id, &ada, "", "Android store listing", "", &[], "").unwrap()["work"].as_str().unwrap().to_string();
        let sale = office.track_work_tool(&plan.id, &ada, "", "Spring sale", "", &[], "").unwrap()["work"].as_str().unwrap().to_string();
        let into = |work| Handoff { key: "photos", work, ..Handoff::default() };

        let first = run_id(&office.ask_colleague(&plan.id, &ada, "Cy", "Take the photos.", "task", into("")).unwrap());
        assert_eq!(saved(&o.db, &first).work, Some(listing.clone()));
        let other = run_id(&office.ask_colleague(&plan.id, &ada, "Cy", "Take the sale photos.", "task", into(&sale)).unwrap());
        assert_ne!(other, first, "the same key in another piece is another request");
        assert_eq!(saved(&o.db, &other).work, Some(sale.clone()));
        assert_eq!(run_id(&office.ask_colleague(&plan.id, &ada, "Cy", "In colour.", "task", into(&listing)).unwrap()), first, "the same piece still joins");
        let unkeyed = run_id(&office.ask_colleague(&plan.id, &ada, "Cy", "Which lens?", "question", Handoff { work: &sale, ..Handoff::default() }).unwrap());
        assert_eq!(unkeyed, other, "no key: it joins the one not started in its own piece");
        assert_eq!(saved(&o.db, &first).prompt, "Take the photos.\n\nLater, Ada added:\n\nIn colour.");
        assert_eq!(o.db.active_runs_of(&cy.id).unwrap().len(), 2);

        // One asked before any piece was started joins a repeat from a piece, and is then in that piece.
        let early = saved_run(&o.db, &ada, RunKind::Manual, "Early.", RunState::Running, 9, None);
        let before = run_id(&office.ask_colleague(&early.id, &ada, "Cy", "Frame the prints.", "task", Handoff { key: "frames", ..Handoff::default() }).unwrap());
        assert_eq!(saved(&o.db, &before).work, None);
        let joined = run_id(&office.ask_colleague(&plan.id, &ada, "Cy", "Black frames.", "task", Handoff { key: "frames", work: &sale, ..Handoff::default() }).unwrap());
        assert_eq!(joined, before, "a request in no piece is joined, not done twice");
        assert_eq!(saved(&o.db, &before).work, Some(sale.clone()), "and joins the repeat's piece");
        let frames = |work| Handoff { key: "frames", work, ..Handoff::default() };
        assert_eq!(run_id(&office.ask_colleague(&early.id, &ada, "Cy", "Matte glass.", "task", frames("")).unwrap()), before, "a repeat in no piece joins it");
        assert_eq!(saved(&o.db, &before).work, Some(sale.clone()), "and leaves it in its piece");
        assert_ne!(run_id(&office.ask_colleague(&plan.id, &ada, "Cy", "Frame the listing shots.", "task", frames(&listing)).unwrap()), before, "once in a piece, another piece's repeat starts its own");
        assert_eq!(o.db.active_runs_of(&cy.id).unwrap().len(), 4);

        let first = run_id(&office.delegate(&plan.id, &ada, "Bo", "Price the photos.", into("")).unwrap());
        assert_ne!(run_id(&office.delegate(&plan.id, &ada, "Bo", "Price the sale photos.", into(&sale)).unwrap()), first);
        let hang = |work| Handoff { key: "hang", work, ..Handoff::default() };
        let before = run_id(&office.delegate(&early.id, &ada, "Bo", "Hang the prints.", hang("")).unwrap());
        assert_eq!(run_id(&office.delegate(&plan.id, &ada, "Bo", "In the window.", hang(&sale)).unwrap()), before, "a task delegated in no piece is joined too");
        assert_eq!(saved(&o.db, &before).work, Some(sale.clone()));
        assert_eq!(o.db.active_runs_of(&bo.id).unwrap().len(), 3);
    }

    #[tokio::test]
    async fn keyed_handoffs_at_the_same_moment_start_one_run() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        let cy = employee(&o.db, "Cy", None);
        let plan = saved_run(&o.db, &ada, RunKind::Manual, "Plan.", RunState::Running, 5, None);
        let office = held_office(&o).await;
        lock(&LINE_UP).push((plan.id.clone(), Arc::new(std::sync::Barrier::new(2))));
        let (at, by, from) = (&office, &ada, plan.id.as_str());
        let ids: Vec<String> = std::thread::scope(|s| {
            let ask = |words: &'static str| s.spawn(move || run_id(&at.ask_colleague(from, by, "Cy", words, "task", keyed("prix d'été")).unwrap()));
            let (a, b) = (ask("Price the jars."), ask("Price the lids."));
            vec![a.join().unwrap(), b.join().unwrap()]
        });
        assert_eq!(ids[0], ids[1], "both calls name the one run");
        assert_eq!(o.db.active_runs_of(&cy.id).unwrap().len(), 1);
        let tasks: Vec<String> = std::thread::scope(|s| {
            let hand = |words: &'static str| s.spawn(move || run_id(&at.delegate(from, by, "Bo", words, keyed("tins")).unwrap()));
            let (a, b) = (hand("Count the tins."), hand("Count the tin lids."));
            vec![a.join().unwrap(), b.join().unwrap()]
        });
        assert_eq!(tasks[0], tasks[1]);
        assert_eq!(o.db.active_runs_of(&bo.id).unwrap().len(), 1);
        lock(&LINE_UP).retain(|(id, _)| *id != plan.id);
    }

    /// Saves `r` as a quiet hand-off.
    fn quietly(db: &Store, mut r: Run) -> Run {
        r.quiet = true;
        db.save_run(&r).unwrap();
        r
    }

    #[test]
    fn a_quiet_report_starts_no_run_and_tops_the_next_one() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        let cy = employee(&o.db, "Cy", None);
        let employees = vec![ada.clone(), bo.clone(), cy.clone()];
        let parent = saved_run(&o.db, &ada, RunKind::Manual, "Plan the launch.", RunState::Succeeded, 30, None);
        let asked_cy = quietly(&o.db, saved_run(&o.db, &cy, asked(&parent, true), "Count the tins.", RunState::Succeeded, 20, None));
        let handed_bo = quietly(&o.db, saved_run(&o.db, &bo, delegated(&parent), "Count the jars.", RunState::Succeeded, 20, None));
        assert!(due_answers(&o.db, &asked_cy).unwrap().is_empty());
        assert!(due_answers(&o.db, &handed_bo).unwrap().is_empty());
        assert!(delivered(&o.db, &asked_cy) && delivered(&o.db, &handed_bo));
        assert!(o.db.active_runs_of(&ada.id).unwrap().is_empty(), "no run, and no held run either");

        let next = saved_run(&o.db, &ada, RunKind::Manual, "Go.", RunState::Running, 0, None);
        let opening = caught_up(&o.db, &employees, &next);
        assert!(opening.news.is_empty(), "{:?}", opening.news);
        let reports = vec![("Cy".to_string(), "Count the tins.".to_string(), "Cy did it.".to_string(), None), ("Bo".into(), "Count the jars.".into(), "Bo did it.".into(), None)];
        assert_eq!(opening.held, reports);
        assert!(caught_up(&o.db, &employees, &Run::new(&ada.id, RunKind::Manual, "Go.".into(), now())).held.is_empty(), "shown once");

        // The run that showed them failed, so they wait for the next one again.
        let next = finish(&o.db, &next, RunState::Failed, "API error");
        due_answers(&o.db, &next).unwrap();
        assert_eq!(caught_up(&o.db, &employees, &Run::new(&ada.id, RunKind::Manual, "Go.".into(), now())).held, reports);

        // A quiet task that failed still starts a run.
        let failed = quietly(&o.db, saved_run(&o.db, &cy, asked(&parent, true), "Count the lids.", RunState::Failed, 10, None));
        let due = due_answers(&o.db, &failed).unwrap();
        assert_eq!(due.len(), 1);
        assert!(matches!(&due[0].0.kind, RunKind::Answered { asked_run_id, .. } if *asked_run_id == failed.id));
    }

    #[test]
    fn a_follow_up_of_a_quiet_handoff_starts_no_run_and_tops_the_next_one() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let cy = employee(&o.db, "Cy", None);
        let employees = vec![ada.clone(), cy.clone()];
        let parent = saved_run(&o.db, &ada, RunKind::Manual, "Plan the launch.", RunState::Succeeded, 30, None);
        let child = quietly(&o.db, saved_run(&o.db, &cy, asked(&parent, true), "Count the tins.", RunState::Succeeded, 20, None));
        due_answers(&o.db, &child).unwrap();
        check_in(&o.db, &cy, "c1", &child, CheckState::Done);
        let done = saved_run(&o.db, &cy, check_run("c1", 10), "Check.", RunState::Succeeded, 10, None);
        assert!(due_answers(&o.db, &done).unwrap().is_empty());
        assert!(o.db.active_runs_of(&ada.id).unwrap().is_empty(), "no run");

        let next = saved_run(&o.db, &ada, RunKind::Manual, "Go.", RunState::Running, 0, None);
        let held = caught_up(&o.db, &employees, &next).held;
        assert_eq!(held.len(), 2, "{held:?}");
        let (from, task, text, _) = &held[1];
        assert_eq!((from.as_str(), task.as_str()), ("Cy", "Count the tins."));
        assert_eq!(text, "This follows their earlier report: a check Cy set came due (Try the café build on both phones) and Cy carried on.\n\nCy did it.");

        let reply = RunKind::Reply { to_run_id: child.id.clone(), label: "Count the tins.".into(), task: false, card: false };
        let failed = saved_run(&o.db, &cy, reply, "Go on.", RunState::Failed, 5, None);
        let due = due_answers(&o.db, &failed).unwrap();
        assert_eq!(due.len(), 1, "a follow-up that failed still starts a run");
        assert!(matches!(&due[0].0.kind, RunKind::Answered { asked_run_id, .. } if *asked_run_id == child.id));
    }

    #[tokio::test]
    async fn await_reports_returns_a_quiet_report() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let cy = employee(&o.db, "Cy", None);
        let waiting = saved_run(&o.db, &ada, RunKind::Manual, "Plan the launch.", RunState::Running, 30, None);
        let child = quietly(&o.db, saved_run(&o.db, &cy, asked(&waiting, false), "How many tins?", RunState::Succeeded, 20, None));
        let office = held_office(&o).await;
        let v = office.await_reports(&ada, std::slice::from_ref(&child.id)).await.unwrap();
        assert_eq!(v["reports"][0]["summary"], "Cy did it.");
        drop(office);
        let waiting = finish(&o.db, &waiting, RunState::Succeeded, "Planned.");
        assert!(due_answers(&o.db, &waiting).unwrap().is_empty());
        assert!(o.db.unread_news(&ada.id).unwrap().is_empty(), "collected, so not left for the next run as well");
    }

    #[tokio::test]
    async fn news_starts_no_run_and_tops_the_next_one() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", None);
        let cy = employee(&o.db, "Cy", None);
        let sender = saved_run(&o.db, &ada, RunKind::Manual, "Ship it.", RunState::Running, 5, None);
        let office = held_office(&o).await;
        let one = office.ask_colleague(&sender.id, &ada, "Bo", "The new opening hours are up.", "info", Handoff::default()).unwrap();
        assert_eq!(one["note"], "OmegaStar shows this to Bo at the top of their next run. It starts no run, and nothing comes back.");
        let all = office.ask_colleague(&sender.id, &ada, "everyone", "We close at noon on Friday.", "info", Handoff::default()).unwrap();
        assert_eq!(all["told"], json!(["Bo", "Cy"]));
        assert!(all["note"].as_str().unwrap().starts_with("OmegaStar shows this to Bo and Cy at the top of their next run."), "{all}");
        assert!(o.db.active_runs_of(&bo.id).unwrap().is_empty() && o.db.active_runs_of(&cy.id).unwrap().is_empty(), "news starts no run");
        let err = office.ask_colleague(&sender.id, &ada, "everyone", "Who is free?", "question", Handoff::default()).unwrap_err();
        assert!(err.message.starts_with("Only news (kind info) goes to everyone."), "{}", err.message);
        drop(office);

        let employees = vec![ada.clone(), bo.clone(), cy.clone()];
        let tidy = Run::new(&bo.id, RunKind::Tidy { reason: TidyReason::Auto, signature: vec![], plan: None }, "Tidy.".into(), now());
        assert!(caught_up(&o.db, &employees, &tidy).news.is_empty(), "a tidy leaves it for real work");
        let next = Run::new(&bo.id, RunKind::Manual, "Go.".into(), now());
        let news: Vec<(String, String)> = caught_up(&o.db, &employees, &next).news.into_iter().map(|(_, who, text)| (who, text)).collect();
        assert_eq!(news, vec![("Ada".into(), "The new opening hours are up.".into()), ("Ada".into(), "We close at noon on Friday.".into())]);
        assert!(o.db.unread_news(&bo.id).unwrap().is_empty(), "read once shown");
        assert_eq!(o.db.unread_news(&cy.id).unwrap().len(), 1);
        // A run that never started gives back the news it took in, so the next one shows it.
        assert_eq!(o.db.unread_news_of(&next.id).unwrap(), 2);
        let again = Run::new(&bo.id, RunKind::Manual, "Go.".into(), now());
        assert_eq!(caught_up(&o.db, &employees, &again).news.len(), 2);
    }

    /// News from `from` to `to`, sent `ago` minutes back.
    fn sent(db: &Store, from: &Employee, to: &Employee, text: &str, ago: i64) {
        let at = now() - chrono::Duration::minutes(ago);
        db.save_news(&News { id: uuid::Uuid::new_v4().to_string(), employee_id: to.id.clone(), from: from.id.clone(), text: text.into(), created_at: at, read_at: None, read_in: None, sent_in: None, task: None }).unwrap();
    }

    /// The colleague news an opening lists as already seen in an earlier run: (who, what).
    fn seen(o: &claude::Opening) -> Vec<(String, String)> {
        o.news_seen.iter().map(|(_, who, text)| (who.clone(), text.clone())).collect()
    }

    /// Saves `e`'s check `c1`, set 40 minutes ago to chase the supplier order.
    fn chase(db: &Store, e: &Employee) {
        let check = wait(&e.id, "Chase the supplier order", now() - chrono::Duration::minutes(40), 0);
        db.save_check(&Check { id: "c1".into(), wait: None, due_at: now(), ..check }).unwrap();
    }

    #[test]
    fn a_check_hears_the_news_since_it_was_set_even_when_another_run_read_it() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let ben = employee(&o.db, "Ben", None);
        let employees = vec![ada.clone(), ben.clone()];
        let ago = |mins: i64| now() - chrono::Duration::minutes(mins);
        sent(&o.db, &ada, &ben, "The supplier now delivers on Tuesdays.", 50);
        // T0: Ben sets a check to chase the supplier order.
        chase(&o.db, &ben);
        // T1: Ada tells Ben the order is cancelled.
        sent(&o.db, &ada, &ben, "The supplier order is cancelled.", 30);
        // T2: Ben's unrelated task reads both.
        let unrelated = Run::new(&ben.id, task("Update the price list."), "Go.".into(), ago(20));
        let read = caught_up(&o.db, &employees, &unrelated);
        assert_eq!(read.news.len(), 2);
        assert!(read.news_seen.is_empty());
        // T3: the check runs, and hears the T1 news but not the one from before T0.
        let kind = RunKind::Scheduled { schedule_id: format!("{CHECK_PREFIX}c1"), slot: now(), label: "Check: Chase the supplier order".into(), quiet: true, model: None, effort: None, review: false, office: false };
        let due = caught_up(&o.db, &employees, &Run::new(&ben.id, kind, "Check.".into(), now()));
        assert!(due.news.is_empty(), "nothing it hears for the first time");
        assert_eq!(seen(&due), vec![("Ada".into(), "The supplier order is cancelled.".into())]);
        // The same check, come back into the conversation it was set in, hears it too.
        let reply = RunKind::Reply { to_run_id: unrelated.id.clone(), label: "Update the price list.".into(), task: true, card: false };
        let turn = Run { check: Some("c1".into()), ..Run::new(&ben.id, reply, "Check.".into(), now()) };
        assert_eq!(seen(&caught_up(&o.db, &employees, &turn)), vec![("Ada".into(), "The supplier order is cancelled.".into())]);
        let manual = caught_up(&o.db, &employees, &Run::new(&ben.id, RunKind::Manual, "Go.".into(), now()));
        assert!(manual.news.is_empty() && manual.news_seen.is_empty());
    }

    #[test]
    fn news_a_check_hears_for_the_first_time_shows_once() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let ben = employee(&o.db, "Ben", None);
        let employees = vec![ada.clone(), ben.clone()];
        chase(&o.db, &ben);
        sent(&o.db, &ada, &ben, "The supplier order is cancelled.", 30);
        let kind = RunKind::Scheduled { schedule_id: format!("{CHECK_PREFIX}c1"), slot: now(), label: "Check: Chase the supplier order".into(), quiet: true, model: None, effort: None, review: false, office: false };
        let due = caught_up(&o.db, &employees, &Run::new(&ben.id, kind, "Check.".into(), now()));
        assert_eq!(due.news.len(), 1, "in today's place");
        assert!(due.news_seen.is_empty(), "not twice");
    }

    #[tokio::test]
    async fn a_routine_hears_the_news_since_it_was_set_or_last_ran_even_when_another_run_read_it() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let ben = employee(&o.db, "Ben", None);
        let employees = vec![ada.clone(), ben.clone()];
        let ago = |mins: i64| now() - chrono::Duration::minutes(mins);
        let office = held_office(&o).await;
        let draft = ScheduleDraft {
            id: None,
            employee_id: ben.id.clone(),
            label: "Supplier sweep".into(),
            cron: "0 9 * * *".into(),
            instruction: "Chase open supplier orders.".into(),
            enabled: true,
            quiet: true,
            model: None,
            effort: None,
            active_hours: false,
            urgent: false,
            condition: None,
        };
        let s = office.save_schedule(draft.clone()).unwrap();
        let set = s.created_at.expect("a new schedule keeps when it was set");
        let edited = office.save_schedule(ScheduleDraft { id: Some(s.id.clone()), instruction: "Chase every supplier order.".into(), ..draft }).unwrap();
        assert_eq!(edited.created_at, Some(set), "an edit keeps it");
        drop(office);
        let (mut s, last) = o.db.schedule(&s.id).unwrap().unwrap();
        // T0: the routine was set.
        s.created_at = Some(ago(60));
        o.db.save_schedule(&s, last).unwrap();
        sent(&o.db, &ada, &ben, "The supplier now delivers on Tuesdays.", 70);
        // T1: Ada tells Ben the order is cancelled; T2: Ben's unrelated task reads it.
        sent(&o.db, &ada, &ben, "The supplier order is cancelled.", 50);
        assert_eq!(caught_up(&o.db, &employees, &Run::new(&ben.id, task("Update the price list."), "Go.".into(), ago(40))).news.len(), 2);
        // T3: its first firing hears the T1 news, not the one from before it was set.
        let first = saved_run(&o.db, &ben, standup(&s.id), "Sweep.", RunState::Succeeded, 30, None);
        assert_eq!(seen(&caught_up(&o.db, &employees, &first)), vec![("Ada".into(), "The supplier order is cancelled.".into())]);
        // The next firing hears only what came after the last one.
        sent(&o.db, &ada, &ben, "The new supplier starts in March.", 20);
        assert_eq!(caught_up(&o.db, &employees, &Run::new(&ben.id, task("Book the van."), "Go.".into(), ago(10))).news.len(), 1);
        let next = caught_up(&o.db, &employees, &Run::new(&ben.id, standup(&s.id), "Sweep.".into(), now()));
        assert_eq!(seen(&next), vec![("Ada".into(), "The new supplier starts in March.".into())]);
    }

    #[test]
    fn a_reports_finished_task_waits_for_the_managers_next_run() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        let cy = employee(&o.db, "Cy", Some(&ada.id));
        let morning = saved_run(&o.db, &ada, standup("s1"), "Stand-up.", RunState::Succeeded, 60, None);
        o.db.mark_inited(&morning.id, Harness::Claude).unwrap();
        let shelf = saved_run(&o.db, &bo, delegated(&morning), "Count the shelf.", RunState::Succeeded, 20, None);
        let till = saved_run(&o.db, &cy, delegated(&morning), "Count the till.", RunState::Succeeded, 10, None);
        let queued = |db: &Store| db.active_runs_of(&ada.id).unwrap();

        assert!(due_answers(&o.db, &shelf).unwrap().is_empty(), "held, not brought back at once");
        assert!(delivered(&o.db, &shelf));
        let first = queued(&o.db).remove(0);
        assert_eq!(first.kind, RunKind::Answered { asked_run_id: shelf.id.clone(), from: bo.id.clone(), task: true, chat: false, thread: None });
        assert_eq!(first.reports, vec![shelf.id.clone()]);
        assert_eq!(o.db.run(&first.id).unwrap().unwrap().session, morning.id, "it resumes the stand-up");
        assert!(first.prompt.starts_with("Bo finished the task you handed them.\n\nYour task:\n\nCount the shelf.\n\nTheir report:\n\nBo did it."), "{}", first.prompt);
        let wait = first.not_before.unwrap() - now();
        assert!(wait > chrono::Duration::minutes(29) && wait <= chrono::Duration::minutes(30), "{wait:?}");

        assert!(due_answers(&o.db, &till).unwrap().is_empty());
        let both = queued(&o.db);
        assert_eq!(both.len(), 1, "one run brings them all");
        let both = &both[0];
        assert_eq!(both.reports, vec![shelf.id.clone(), till.id.clone()]);
        assert!(both.prompt.starts_with("2 reports from your team came back after your run had ended.\n\nBo finished the task"), "{}", both.prompt);
        assert!(both.prompt.contains("\n\n---\n\nCy finished the task you handed them.\n\nYour task:\n\nCount the till."), "{}", both.prompt);
        assert!(both.not_before >= first.not_before, "a new report pushes it back");

        // A conversation with Pat leaves them, and the next run of Ada's own work takes them in, in place of the held run.
        let employees = vec![ada.clone(), bo.clone(), cy.clone()];
        let chat = Run::new(&ada.id, task("Stock"), "How is the count going?".into(), now());
        assert!(caught_up(&o.db, &employees, &chat).held.is_empty());
        let next = saved_run(&o.db, &ada, RunKind::Manual, "Go.", RunState::Running, 0, None);
        let took = caught_up(&o.db, &employees, &next).held;
        let said = |who: &str, task: &str| (who.to_string(), task.to_string(), format!("{who} did it."), None);
        assert_eq!(took, vec![said("Bo", "Count the shelf."), said("Cy", "Count the till.")]);
        assert!(o.db.run(&both.id).unwrap().is_none(), "the held run is gone");
        assert_eq!(saved(&o.db, &shelf.id).noted_in, Some(next.id.clone()));

        // That run failed, so they are held again.
        let mut failed = saved(&o.db, &next.id);
        failed.state = RunState::Failed;
        o.db.save_run(&failed).unwrap();
        assert!(due_answers(&o.db, &failed).unwrap().is_empty());
        assert_eq!(queued(&o.db).into_iter().map(|r| r.reports).collect::<Vec<_>>(), vec![vec![shelf.id.clone(), till.id.clone()]]);
        assert_eq!(saved(&o.db, &shelf.id).noted_in, None);
    }

    /// Saves `r` as ended in `state`, reporting `report`: its summary when it succeeded, else its error.
    fn finish(db: &Store, r: &Run, state: RunState, report: &str) -> Run {
        let mut r = saved(db, &r.id);
        (r.state, r.ended_at) = (state, Some(now()));
        if state == RunState::Succeeded {
            r.summary = Some(report.into());
        } else {
            r.error = Some(report.into());
        }
        db.save_run(&r).unwrap();
        r
    }

    #[tokio::test]
    async fn news_a_reports_run_sent_comes_inside_its_report_and_starts_no_run() {
        let o = office();
        let ben = employee(&o.db, "Ben", None);
        let ada = employee(&o.db, "Ada", Some(&ben.id));
        let morning = saved_run(&o.db, &ben, standup("s1"), "Stand-up.", RunState::Succeeded, 60, None);
        let office = held_office(&o).await;
        office.track_work_tool(&morning.id, &ben, "", "Shelf count", "", &[], "").unwrap();
        let r = saved_run(&o.db, &ada, delegated(&morning), "Count the shelf.", RunState::Running, 20, None);
        office.ask_colleague(&r.id, &ada, "Ben", "The shelf count is late.", "info", Handoff::default()).unwrap();
        drop(office);
        assert!(o.db.active_runs_of(&ben.id).unwrap().is_empty(), "the message starts no run");

        let r = finish(&o.db, &r, RunState::Succeeded, "The shelf holds 40 tins.");
        assert!(due_answers(&o.db, &r).unwrap().is_empty(), "held for Ben's next run");
        let queued = o.db.active_runs_of(&ben.id).unwrap();
        assert_eq!(queued.iter().map(|q| q.reports.clone()).collect::<Vec<_>>(), vec![vec![r.id.clone()]], "one run, the one any held report gets");
        assert!(queued[0].prompt.ends_with("While they worked on it, they also sent you:\n\n- The shelf count is late.\n\nThen they reported back:\n\nThe shelf holds 40 tins."), "if it starts by itself: {}", queued[0].prompt);

        let next = saved_run(&o.db, &ben, RunKind::Manual, "Go.", RunState::Running, 0, None);
        let opening = caught_up(&o.db, &[ada.clone(), ben.clone()], &next);
        assert!(opening.news.is_empty(), "{:?}", opening.news);
        let report = "While they worked on it, they also sent you:\n\n- The shelf count is late.\n\nThen they reported back:\n\nThe shelf holds 40 tins.";
        assert_eq!(opening.held, vec![("Ada".to_string(), "Count the shelf.".to_string(), report.to_string(), Some("Shelf count".to_string()))], "with the work it is part of");
        let left: Vec<String> = o.db.active_runs_of(&ben.id).unwrap().into_iter().map(|q| q.id).collect();
        assert_eq!(left, vec![next.id.clone()], "no run of Ben's is left for the message");
    }

    #[tokio::test]
    async fn folded_news_leads_a_long_report_and_is_cut_like_a_news_line() {
        let o = office();
        let ben = employee(&o.db, "Ben", None);
        let ada = employee(&o.db, "Ada", Some(&ben.id));
        let morning = saved_run(&o.db, &ben, standup("s1"), "Stand-up.", RunState::Succeeded, 60, None);
        let office = held_office(&o).await;
        let r = saved_run(&o.db, &ada, delegated(&morning), "Count the shelf.", RunState::Running, 20, None);
        office.ask_colleague(&r.id, &ada, "Ben", &"The shelf count is late. ".repeat(80), "info", Handoff::default()).unwrap();
        drop(office);
        let r = finish(&o.db, &r, RunState::Succeeded, &"Counted every tin on the shelf twice. ".repeat(170));
        due_answers(&o.db, &r).unwrap();

        let next = saved_run(&o.db, &ben, RunKind::Manual, "Go.", RunState::Running, 0, None);
        let held = caught_up(&o.db, &[ada.clone(), ben.clone()], &next).held.remove(0).2;
        assert!(held.starts_with("While they worked on it, they also sent you:\n\n- The shelf count is late. "), "{held}");
        let report = held.find("...\n\nThen they reported back:\n\nCounted every tin").expect("the report, after the cut news");
        assert!(report < 1600, "{report}");
    }

    #[tokio::test]
    async fn news_folds_into_the_report_on_every_way_it_comes_back() {
        let o = office();
        let ben = employee(&o.db, "Ben", None);
        let ada = employee(&o.db, "Ada", None);
        let asking = saved_run(&o.db, &ben, RunKind::Manual, "Plan the launch.", RunState::Succeeded, 60, None);
        o.db.mark_inited(&asking.id, Harness::Claude).unwrap();
        let talking = saved_run(&o.db, &ben, task("The stock"), "Get Ada to count the shelf.", RunState::Succeeded, 60, None);
        let office = held_office(&o).await;
        let waiting = saved_run(&o.db, &ben, RunKind::Manual, "Price the stock.", RunState::Running, 30, None);
        let sent = |parent: &Run, text: &str| {
            let r = saved_run(&o.db, &ada, asked(parent, true), "Count the shelf.", RunState::Running, 20, None);
            office.ask_colleague(&r.id, &ada, "Ben", text, "info", Handoff::default()).unwrap();
            finish(&o.db, &r, RunState::Succeeded, "The shelf holds 40 tins.")
        };

        // A run of Ben's own that brings it.
        let r = sent(&asking, "The shelf count is late.");
        let (a, _) = due_answers(&o.db, &r).unwrap().remove(0);
        let tail = "Their report:\n\nWhile they worked on it, they also sent you:\n\n- The shelf count is late.\n\nThen they reported back:\n\nThe shelf holds 40 tins.";
        assert!(a.prompt.ends_with(tail), "{}", a.prompt);
        // What came of Pat's answer on Ada's card after that, from the run that carried on.
        let on = RunKind::Reply { to_run_id: r.id.clone(), label: "Asked".into(), task: false, card: true };
        let carried = saved_run(&o.db, &ada, on, "Your card: \"Order more tins?\"\nChose: Go.", RunState::Running, 5, Some(&r.id));
        office.ask_colleague(&carried.id, &ada, "Ben", "The tins are ordered.", "info", Handoff::default()).unwrap();
        let carried = finish(&o.db, &carried, RunState::Succeeded, "Ordered 20 tins.");
        let (a, _) = due_answers(&o.db, &carried).unwrap().remove(0);
        assert!(a.prompt.ends_with("Their report:\n\nWhile they worked on it, they also sent you:\n\n- The tins are ordered.\n\nThen they reported back:\n\nOrdered 20 tins."), "{}", a.prompt);
        // The next turn of the conversation Ben handed it over in.
        let (a, _) = due_answers(&o.db, &sent(&talking, "The till is short.")).unwrap().remove(0);
        assert!(matches!(&a.kind, RunKind::Answered { thread: Some(t), .. } if *t == talking.id), "{:?}", a.kind);
        assert!(a.prompt.ends_with("While they worked on it, they also sent you:\n\n- The till is short.\n\nThen they reported back:\n\nThe shelf holds 40 tins."), "{}", a.prompt);
        // Collected while Ben's run still waits on it.
        let r = sent(&waiting, "The door sticks.");
        let got = office.await_reports(&ben, std::slice::from_ref(&r.id)).await.unwrap();
        assert_eq!(got["reports"][0]["news"], json!(["The door sticks."]), "{got}");
        drop(office);
        assert!(o.db.unread_news(&ben.id).unwrap().is_empty(), "none of it comes again as news");
    }

    #[tokio::test]
    async fn only_unread_news_the_reporting_run_sent_its_asker_folds_in() {
        let o = office();
        let ben = employee(&o.db, "Ben", None);
        let ada = employee(&o.db, "Ada", Some(&ben.id));
        let cy = employee(&o.db, "Cy", None);
        let everyone = vec![ada.clone(), ben.clone(), cy.clone()];
        let morning = saved_run(&o.db, &ben, standup("s1"), "Stand-up.", RunState::Succeeded, 60, None);
        let office = held_office(&o).await;
        let r = saved_run(&o.db, &ada, delegated(&morning), "Count the shelf.", RunState::Running, 20, None);
        let other = saved_run(&o.db, &ada, RunKind::Manual, "Sweep the inbox.", RunState::Running, 20, None);
        let tell = |run: &Run, to: &str, text: &str| {
            office.ask_colleague(&run.id, &ada, to, text, "info", Handoff::default()).unwrap();
        };
        tell(&r, "Ben", "The shelf count is late.");
        // A run of Ben's in between already showed him that one.
        let between = saved_run(&o.db, &ben, RunKind::Manual, "Go.", RunState::Running, 10, None);
        assert_eq!(caught_up(&o.db, &everyone, &between).news.len(), 1);
        tell(&r, "Ben", "The first shelf holds 30.");
        tell(&r, "Cy", "The shelf is free from noon.");
        tell(&other, "Ben", "The inbox is clear.");
        tell(&r, "Ben", "The second shelf holds 10.");
        drop(office);

        let r = finish(&o.db, &r, RunState::Succeeded, "The shelf holds 40 tins.");
        assert!(due_answers(&o.db, &r).unwrap().is_empty());
        let next = saved_run(&o.db, &ben, RunKind::Manual, "Go.", RunState::Running, 0, None);
        let opening = caught_up(&o.db, &everyone, &next);
        let report = "While they worked on it, they also sent you:\n\n- The first shelf holds 30.\n- The second shelf holds 10.\n\nThen they reported back:\n\nThe shelf holds 40 tins.";
        assert_eq!(opening.held.iter().map(|(_, _, said, _)| said.as_str()).collect::<Vec<_>>(), vec![report], "both, in order, and not the one he read");
        let news: Vec<String> = opening.news.into_iter().map(|(_, _, text)| text).collect();
        assert_eq!(news, vec!["The inbox is clear.".to_string()], "another run's news still comes as news");
        let cys: Vec<String> = o.db.unread_news(&cy.id).unwrap().into_iter().map(|n| n.text).collect();
        assert_eq!(cys, vec!["The shelf is free from noon.".to_string()]);
    }

    #[tokio::test]
    async fn news_from_a_stopped_run_still_comes_as_news_and_a_failed_run_brings_it_in_its_report() {
        let o = office();
        let ben = employee(&o.db, "Ben", None);
        let ada = employee(&o.db, "Ada", Some(&ben.id));
        let morning = saved_run(&o.db, &ben, standup("s1"), "Stand-up.", RunState::Succeeded, 60, None);
        let office = held_office(&o).await;
        let stopped = saved_run(&o.db, &ada, delegated(&morning), "Count the shelf.", RunState::Running, 20, None);
        office.ask_colleague(&stopped.id, &ada, "Ben", "The shelf count is late.", "info", Handoff::default()).unwrap();
        let failed = saved_run(&o.db, &ada, delegated(&morning), "Count the till.", RunState::Running, 20, None);
        office.ask_colleague(&failed.id, &ada, "Ben", "The till is short.", "info", Handoff::default()).unwrap();
        drop(office);

        let stopped = finish(&o.db, &stopped, RunState::Cancelled, "Stopped.");
        assert!(due_answers(&o.db, &stopped).unwrap().is_empty(), "no report comes back");
        let failed = finish(&o.db, &failed, RunState::Failed, "The tool crashed.");
        assert!(due_answers(&o.db, &failed).unwrap().is_empty(), "held for Ben's next run");
        let next = saved_run(&o.db, &ben, RunKind::Manual, "Go.", RunState::Running, 0, None);
        let opening = caught_up(&o.db, &[ada.clone(), ben.clone()], &next);
        let news: Vec<String> = opening.news.into_iter().map(|(_, _, text)| text).collect();
        assert_eq!(news, vec!["The shelf count is late.".to_string()], "as news, as before");
        let report = "While they worked on it, they also sent you:\n\n- The till is short.\n\nThen they reported back:\n\nThey did not finish (failed): The tool crashed.";
        assert_eq!(opening.held.iter().map(|(_, _, said, _)| said.as_str()).collect::<Vec<_>>(), vec![report]);
    }

    #[test]
    fn a_task_handed_over_in_a_conversation_comes_back_at_once() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        let talking = saved_run(&o.db, &ada, task("The stock"), "Get Bo to count the shelf.", RunState::Succeeded, 30, None);
        let counted = saved_run(&o.db, &bo, delegated(&talking), "Count the shelf.", RunState::Succeeded, 20, None);
        let due = due_answers(&o.db, &counted).unwrap();
        assert!(matches!(&due[0].0.kind, RunKind::Answered { thread: Some(t), .. } if *t == talking.id), "{due:?}");
    }

    #[test]
    fn an_answer_to_a_long_or_old_session_starts_a_fresh_one() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", None);
        let asker = |kind: RunKind, prompt: &str, ago: i64, context: u64| {
            let mut r = saved_run(&o.db, &ada, kind, prompt, RunState::Succeeded, ago, None);
            r.context_tokens = Some(context);
            o.db.save_run(&r).unwrap();
            o.db.mark_inited(&r.id, Harness::Claude).unwrap();
            r
        };
        let answer_to = |parent: &Run| {
            let child = saved_run(&o.db, &bo, asked(parent, false), "Which room?", RunState::Succeeded, 5, None);
            due_answers(&o.db, &child).unwrap().remove(0)
        };
        let (a, session) = answer_to(&asker(RunKind::Manual, "Plan the launch.", 30, 150_000));
        assert_eq!(session, a.id, "a fresh session");
        assert!(a.prompt.contains("\n\nYour run had started from:\n\nPlan the launch.\n\nYour question:"), "{}", a.prompt);
        let (a, session) = answer_to(&asker(RunKind::Manual, "Plan the week.", 2 * 24 * 60, 20_000));
        assert_eq!(session, a.id, "a session over a day old");
        let recent = asker(RunKind::Manual, "Plan the day.", 30, 20_000);
        assert_eq!(answer_to(&recent).1, recent.id, "a short, recent one resumes");
        // Never for a conversation with Pat.
        let talking = asker(task("The offsite"), "Plan the offsite.", 3 * 24 * 60, 150_000);
        let (a, session) = answer_to(&talking);
        assert_eq!(session, talking.id);
        assert!(matches!(&a.kind, RunKind::Answered { thread: Some(t), .. } if *t == talking.id));
    }

    #[test]
    fn a_failed_answer_goes_again_twice_then_stays_failed() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", None);
        let parent = saved_run(&o.db, &ada, RunKind::Manual, "Plan the launch.", RunState::Succeeded, 30, None);
        o.db.mark_inited(&parent.id, Harness::Claude).unwrap();
        let answer_for = |question: &str| {
            let child = saved_run(&o.db, &bo, asked(&parent, false), question, RunState::Succeeded, 20, None);
            due_answers(&o.db, &child).unwrap().remove(0)
        };
        let (mut answer, session) = answer_for("Which room?");
        answer.reports = vec!["r9".into()];
        let mut tries = 0;
        loop {
            assert!(o.db.insert_run(&answer, &session).unwrap());
            answer.state = if tries == 1 { RunState::Lost } else { RunState::Failed };
            answer.ended_at = Some(now());
            o.db.save_run(&answer).unwrap();
            let Some((again, s)) = due_answers(&o.db, &answer).unwrap().pop() else { break };
            tries += 1;
            assert_eq!((&again.kind, &again.prompt, &again.reports, &s), (&answer.kind, &answer.prompt, &answer.reports, &session));
            assert_eq!(again.redelivered, tries);
            let wait = again.not_before.unwrap() - now();
            assert!(wait > chrono::Duration::minutes(9) && wait <= chrono::Duration::minutes(10), "{wait:?}");
            answer = again;
        }
        assert_eq!(tries, 2, "two more tries, then it stays failed");

        let (mut stopped, session) = answer_for("Which floor?");
        assert!(o.db.insert_run(&stopped, &session).unwrap());
        stopped.state = RunState::Cancelled;
        o.db.save_run(&stopped).unwrap();
        assert!(due_answers(&o.db, &stopped).unwrap().is_empty(), "you stopped it");
    }

    #[test]
    fn the_next_run_hears_which_cards_were_replaced_since_the_last() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let replaced = |message: &str, mins: i64| {
            let mut r = saved_run(&o.db, &ada, RunKind::Manual, "Go.", RunState::Succeeded, 300, None);
            let mut card = Card::new(message, None, Some(format!("ask:card-{mins}")), CardAsk::Choices { choices: vec!["Go".into()], recommended: 0, details: vec![] });
            card.answer = Some(CardAnswer { at: now() - chrono::Duration::minutes(mins), how: AnswerHow::Replaced, text: String::new(), held: false });
            r.cards = vec![card];
            o.db.save_run(&r).unwrap();
        };
        replaced("Order more paper?", 180);
        replaced("Book the bigger room?", 60);
        let started = |kind: RunKind, mins: i64| {
            let mut r = saved_run(&o.db, &ada, kind, "Go.", RunState::Succeeded, mins, None);
            r.started_at = Some(now() - chrono::Duration::minutes(mins));
            o.db.save_run(&r).unwrap();
        };
        started(RunKind::Manual, 120);
        started(RunKind::Tidy { reason: TidyReason::Auto, signature: vec![], plan: None }, 30);
        let next = saved_run(&o.db, &ada, RunKind::Manual, "Go.", RunState::Running, 0, None);
        let said: Vec<String> = caught_up(&o.db, std::slice::from_ref(&ada), &next).replaced.into_iter().map(|(_, c)| c.message).collect();
        assert_eq!(said, vec!["Book the bigger room?".to_string()], "the last run heard of the earlier one, and a tidy hears of none");
    }
}
