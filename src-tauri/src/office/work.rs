//! Pieces of work that outlive their conversations: starting, opening and closing one (`track_work`, `my_work`,
//! `work_done`), and how one stands, read from the runs and checks attached to it.

use super::*;

/// Most characters in what came of a piece of work (`work_done`).
const RESULT_CHARS: usize = 500;
/// Most characters of a hand-off's ask in a piece of work's full state.
const ASKED_CHARS: usize = 150;
/// What `track_work` and `my_work` say when the calling run stays in the piece of work it was already in.
const STAYS: &str = "This run stays in the piece of work it was already in, so pass work with this id to the hand-offs, checks and waits that belong to this one.";
/// What `my_work` and the `work` argument say when the caller names a piece of work that is not theirs to join.
const NOT_YOURS: &str = "That piece of work is not yours and you hold no hand-off in it: my_work() lists yours.";

/// Whether employee `me` may open or join piece of work `work`: they own it, or hold a hand-off in it still queued or
/// running.
fn may_join(db: &Store, me: &str, work: &Work) -> Result<bool> {
    Ok(work.owner == me || held(db, me)?.contains(&work.id))
}

/// The open piece of work `id` names, for a hand-off or a check of employee `me` to join, when it is theirs to join.
/// None when `id` is empty.
pub(super) fn named_work(db: &Store, me: &str, id: &str) -> Result<Option<String>> {
    let id = id.trim();
    if id.is_empty() {
        return Ok(None);
    }
    match db.work(id)? {
        Some(w) if w.state == WorkState::Open && may_join(db, me, &w)? => Ok(Some(w.id)),
        Some(w) if w.state == WorkState::Open => Err(AppError::invalid(NOT_YOURS)),
        _ => Err(AppError::invalid(format!("'{id}' is not an open piece of work: my_work() lists yours."))),
    }
}

/// Puts run `run_id` and the first run of its thread in piece of work `work_id`, so what comes from either joins it.
/// A run already in a piece of work, open or closed, stays in it, so a closed piece keeps every run it had.
fn attach(db: &Store, run_id: &str, work_id: &str) -> Result<()> {
    let root = Office::thread_in(db, run_id)?.root;
    for id in std::iter::once(run_id).chain((root.id != run_id).then_some(root.id.as_str())) {
        if let Some(mut r) = db.run(id)?.map(|r| r.run).filter(|r| r.work.is_none()) {
            r.work = Some(work_id.to_string());
            db.save_run(&r)?;
        }
    }
    Ok(())
}

/// The open pieces of work employee `me` holds a hand-off in still queued or running.
fn held(db: &Store, me: &str) -> Result<Vec<String>> {
    Ok(db.active_runs_of(me)?.into_iter().filter(|r| r.parent_run_id().is_some()).filter_map(|r| r.work).collect())
}

/// The open pieces of work employee `me` has in hand: those they own and those they hold a hand-off in still
/// queued or running, oldest first.
pub(super) fn in_hand(db: &Store, me: &str) -> Result<Vec<Work>> {
    let mut works = db.open_work_of(me)?;
    let held: Vec<String> = held(db, me)?.into_iter().filter(|w| !works.iter().any(|x| &x.id == w)).collect();
    works.extend(db.works(&held)?.into_iter().filter(|w| w.state == WorkState::Open));
    Ok(works)
}

/// How each of `works` stands for employee `me`, reading in run `reader`, which is left out of what it reads, in one
/// pass over what is attached to them.
pub(super) fn views(db: &Store, employees: &[Employee], me: &str, reader: &str, works: Vec<Work>) -> Result<Vec<WorkView>> {
    let ids: Vec<String> = works.iter().map(|w| w.id.clone()).collect();
    let runs: Vec<Run> = db.runs_in_work(&ids)?.into_iter().filter(|r| r.id != reader).collect();
    let checks = db.open_checks_in_work(&ids)?;
    let waiters = db.waiters(&ids)?;
    let name = |id: &str| employees.iter().find(|e| e.id == id).map(|e| e.name.clone()).unwrap_or_else(|| "A former colleague".into());
    Ok(works
        .into_iter()
        .map(|work| {
            let mine: Vec<&Run> = runs.iter().filter(|r| r.work.as_deref() == Some(work.id.as_str())).rev().collect();
            let steps = mine
                .iter()
                .filter(|r| r.parent_run_id().is_some())
                .map(|r| Step {
                    who: name(&r.employee_id),
                    asked: claude::clip(r.prompt.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or(""), ASKED_CHARS),
                    state: StepState::of(r.state),
                })
                .collect();
            let mut cards: Vec<Card> = vec![];
            for c in mine.iter().flat_map(|r| r.cards.iter().rev()).filter(|c| c.is_open()) {
                if c.key.is_none() || !cards.iter().any(|x| x.key == c.key) {
                    cards.push(c.clone());
                }
            }
            let mut reports: Vec<(String, Ts, String)> = mine
                .iter()
                .filter_map(|r| Some((name(&r.employee_id), r.ended_at?, r.summary.clone().filter(|s| !s.trim().is_empty())?)))
                .collect();
            reports.sort_by_key(|r| std::cmp::Reverse(r.1));
            let checks: Vec<(String, Check)> =
                checks.iter().filter(|c| c.work.as_deref() == Some(work.id.as_str())).map(|c| (name(&c.employee_id), c.clone())).collect();
            let touched = mine
                .iter()
                .flat_map(|r| [Some(r.created_at), r.started_at, r.ended_at])
                .chain(checks.iter().map(|(_, c)| Some(c.created_at)))
                .chain([Some(work.created_at), work.closed_at])
                .flatten()
                .max()
                .unwrap_or(work.created_at);
            let waiters = waiters.iter().filter(|w| w.work_id == work.id).map(|w| (name(&w.employee_id), w.clone())).collect();
            WorkView { owner: name(&work.owner), mine: work.owner == me, steps, checks, cards, reports, waiters, touched, work }
        })
        .collect())
}

/// How many days a closed piece of work stays on the Activity page's list.
const FINISHED_DAYS: i64 = 7;
/// Most closed pieces of work on the Activity page's list.
const FINISHED_SHOWN: u32 = 3;
/// Most characters of what a piece of work waits on, on the Activity page.
const WAITS_ON_CHARS: usize = 120;

/// What employee `r`'s part is doing, as its newest run in the piece says: a run the usage limit stopped is queued
/// again, since OmegaStar retries it itself. Once you mark its thread done (`done`), a block or a failure in it is no
/// longer yours, so it reads as reported.
fn part_state(r: &Run, done: bool) -> PartState {
    match r.state {
        RunState::Queued => PartState::Queued,
        RunState::Running => PartState::Working,
        RunState::Failed | RunState::Lost if r.limited => PartState::Queued,
        RunState::Cancelled => PartState::Cancelled,
        _ if !done && threads::blocked(r) => PartState::Blocked,
        _ if !done && threads::broke(r) => PartState::Failed,
        _ => PartState::Reported,
    }
}

/// The turns of thread `t` that belong to piece of work `work`, as a thread of their own, oldest first: those in it,
/// those in no piece that follow one in it, and, when `work` is the first piece the thread reaches, those in no piece
/// before it. With it, whether a later turn of `t` belongs to another piece, which answers a block, flag or failure the
/// last turn in `work` left. None when no turn of `t` belongs to `work`.
fn turns_in(t: &Thread, work: &str) -> Option<(Thread, bool)> {
    let turns = || std::iter::once(&t.root).chain(&t.replies);
    let first = turns().find_map(|r| r.work.as_deref());
    let mut piece: Option<&str> = None;
    let mut kept = vec![];
    let mut moved_on = false;
    for r in turns() {
        piece = r.work.as_deref().or(piece);
        if piece.or(first).is_none_or(|w| w == work) {
            kept.push(r.clone());
            moved_on = false;
        } else {
            moved_on = !kept.is_empty();
        }
    }
    let mut kept = kept.into_iter();
    Some((Thread::new(kept.next()?, kept.collect()), moved_on))
}

/// Since when thread `t` has asked you something: the newest turn that left a card or news still waiting on you, else
/// its newest finished turn (a flag, or a tidy's changes to approve).
fn asked_at(t: &Thread) -> Ts {
    let at = |r: &Run| r.ended_at.unwrap_or(r.created_at);
    std::iter::once(&t.root)
        .chain(&t.replies)
        .filter(|r| r.has_open_card() || r.has_news())
        .map(at)
        .max()
        .unwrap_or_else(|| at(threads::latest_finished(t)))
}

/// How piece of work `work` stands, from `runs`, its runs oldest first, `held`, the threads those runs are turns of
/// with every turn in them, and `checks`, its open checks and waits soonest due first. A thread counts until you mark it
/// done, which archives its first run, and only by its turns in this piece (`turns_in`).
fn work_piece(work: Work, runs: &[&Run], held: &[&Thread], checks: &[&Check]) -> WorkPiece {
    let done: HashSet<&str> = held.iter().filter(|t| t.root.archived_at.is_some()).map(|t| t.root.id.as_str()).collect();
    let mut parts: Vec<WorkPart> = vec![];
    for r in runs.iter().filter(|r| r.employee_id != work.owner) {
        let state = part_state(r, done.contains(r.reply_to().unwrap_or(&r.id)));
        let part = WorkPart { employee_id: r.employee_id.clone(), run_id: r.id.clone(), state };
        match parts.iter_mut().find(|p| p.employee_id == r.employee_id) {
            Some(p) => *p = part,
            None => parts.push(part),
        }
    }
    let open: Vec<(Thread, bool)> = held.iter().filter(|t| t.root.archived_at.is_none()).filter_map(|t| turns_in(t, &work.id)).collect();
    let current = || open.iter().filter(|(_, moved_on)| !moved_on).map(|(t, _)| t);
    let ended = |t: &Thread| threads::latest_finished(t).ended_at;
    let blocked = current().filter(|t| threads::waits_on_tool(t)).filter_map(ended).max();
    let asks = open.iter().filter(|(t, moved_on)| if *moved_on { threads::holds_card(t) } else { threads::asks_you(t) }).map(|(t, _)| asked_at(t)).max();
    let failed = current().filter(|t| threads::broken(t) && !threads::on_its_way(t)).filter_map(ended).max();
    let wait = checks.iter().find(|c| c.waiting());
    let check = checks.iter().find(|c| c.wait.is_none());
    let (stands, since) = if let Some(t) = blocked {
        (Stands::Blocked, Some(t))
    } else if asks.is_some() {
        (Stands::Asks, asks)
    } else {
        match work.state {
            WorkState::Done => (Stands::Done, work.closed_at),
            WorkState::Dropped => (Stands::Dropped, work.closed_at),
            WorkState::Open => {
                if let Some(t) = failed {
                    (Stands::Failed, Some(t))
                } else if runs.iter().any(|r| matches!(r.state, RunState::Queued | RunState::Running)) {
                    (Stands::Working, None)
                } else if let Some(c) = wait {
                    (Stands::Waits, Some(c.created_at))
                } else if let Some(c) = check {
                    (Stands::Checks, Some(c.due_at))
                } else {
                    (Stands::Idle, None)
                }
            }
        }
    };
    let waits_on = (stands == Stands::Waits).then(|| wait.map(|c| claude::clip(&claude::one_line(&c.what), WAITS_ON_CHARS))).flatten();
    WorkPiece { stands, since, waits_on, parts, runs: runs.len(), work }
}

/// The colleagues `waiting` names, each once, for employee `me` to add as waiting on a piece of work. Refuses `me`
/// and a name that is not a colleague.
fn waiting_colleagues(db: &Store, me: &Employee, waiting: &[&str]) -> Result<Vec<Employee>> {
    let everyone = db.employees()?;
    let mut found: Vec<Employee> = vec![];
    for name in waiting.iter().flat_map(|n| n.split(',')).map(str::trim).filter(|n| !n.is_empty()) {
        let e = handoffs::colleague_in(&everyone, name)?;
        if e.id == me.id {
            return Err(AppError::invalid("You cannot wait on it yourself: name the colleagues to tell when it closes."));
        }
        if !found.iter().any(|x| x.id == e.id) {
            found.push(e);
        }
    }
    Ok(found)
}

/// Adds `colleagues` as waiting on `work`, added by `by` with what they wait for (`note`), inside the caller's
/// transaction, and tells them at once when it is closed already. What the caller's answer says of it.
fn add_waiters(db: &Store, work: &Work, by: &Employee, colleagues: &[Employee], note: &str, at: Ts) -> Result<String> {
    let (mut added, mut already, mut owner) = (vec![], vec![], None);
    for e in colleagues {
        if e.id == work.owner {
            owner = Some(e.name.clone());
            continue;
        }
        let w = Waiter {
            work_id: work.id.clone(),
            employee_id: e.id.clone(),
            added_by: by.id.clone(),
            added_at: at,
            note: (!note.is_empty()).then(|| note.to_string()),
            delivered_at: None,
            told: false,
        };
        if db.add_waiter(&w)? { added.push(e.name.clone()) } else { already.push(e.name.clone()) }
    }
    let mut says = vec![];
    if !added.is_empty() {
        let who = handoffs::and_list(&added);
        says.push(match work.state {
            WorkState::Open => format!("OmegaStar tells {who} when it closes, at the top of their next run; nobody is woken."),
            _ => {
                tell_waiters(db, work, &by.id, at)?;
                format!("It closed already, so OmegaStar tells {who} at the top of their next run; nobody was woken.")
            }
        });
    }
    if !already.is_empty() {
        says.push(format!("{} {} waiting on it already.", handoffs::and_list(&already), if already.len() == 1 { "was" } else { "were" }));
    }
    if let Some(owner) = owner {
        says.push(format!("{owner} owns it, so is not added."));
    }
    Ok(says.join(" "))
}

/// Tells each colleague waiting on closed piece `work` and not told yet how it closed, as news from `from` that starts
/// no run, and marks them told in the same write, inside the caller's transaction, so a restart neither loses nor
/// repeats it. A waiter who has come to own it, or has left the office, is marked told without news. The names told.
fn tell_waiters(db: &Store, work: &Work, from: &str, at: Ts) -> Result<Vec<String>> {
    let employees = db.employees()?;
    let mut told = vec![];
    for mut w in db.waiters(std::slice::from_ref(&work.id))?.into_iter().filter(|w| w.delivered_at.is_none()) {
        let to = employees.iter().find(|e| e.id == w.employee_id && e.id != work.owner);
        w.delivered_at = Some(at);
        w.told = to.is_some();
        db.save_waiter(&w)?;
        let Some(to) = to else { continue };
        let how = if work.state == WorkState::Dropped { "was dropped" } else { "is done" };
        let waited = match w.note.as_deref() {
            Some(n) if n.ends_with(['.', '?', '!', '…', '。', '？', '！']) => format!("You were waiting on it for: {n}"),
            Some(n) => format!("You were waiting on it for: {n}."),
            None => "You were waiting on it.".to_string(),
        };
        let text = format!("\"{}\" (work id `{}`) {how}. {waited} What came of it: {}", work.title, work.id, work.result.as_deref().unwrap_or(""));
        db.save_news(&News { id: uuid::Uuid::new_v4().to_string(), employee_id: to.id.clone(), from: from.to_string(), text, created_at: at, read_at: None, read_in: None, sent_in: None, task: None })?;
        told.push(to.name.clone());
    }
    Ok(told)
}

impl Office {
    /// The open pieces of work and those closed in the last week, for the Activity page: those that need you first,
    /// then the rest, each newest first, and the closed ones last. Reads every run and check in them in one pass.
    pub fn work_list(&self) -> Result<Vec<WorkPiece>> {
        let db = self.db();
        let since = now() - chrono::Duration::days(FINISHED_DAYS);
        let mut works = db.open_works()?;
        works.reverse();
        works.extend(db.closed_works(FINISHED_SHOWN)?.into_iter().filter(|w| w.closed_at.is_some_and(|t| t >= since)));
        let ids: Vec<String> = works.iter().map(|w| w.id.clone()).collect();
        let runs = db.runs_in_work(&ids)?;
        let checks = db.open_checks_in_work(&ids)?;
        // Each run's whole thread, as the Inbox reads it, first run included wherever it is. `piece` keeps the turns
        // that belong to each piece.
        let root_of = |r: &Run| r.reply_to().unwrap_or(&r.id).to_string();
        let roots: HashSet<String> = runs.iter().map(root_of).collect();
        let have: HashSet<&str> = runs.iter().map(|r| r.id.as_str()).collect();
        let missing: Vec<String> = roots.iter().filter(|id| !have.contains(id.as_str())).cloned().collect();
        let outside = db.runs_by_id(&missing)?;
        let mut turns = threads::group(db.turns_of(&roots.iter().cloned().collect::<Vec<_>>())?);
        let threads: HashMap<String, Thread> = runs
            .iter()
            .chain(&outside)
            .filter(|r| roots.contains(&r.id))
            .map(|r| (r.id.clone(), Thread::new(r.clone(), turns.remove(&r.id).unwrap_or_default())))
            .collect();
        let mut pieces: Vec<WorkPiece> = works
            .into_iter()
            .map(|w| {
                let mine: Vec<&Run> = runs.iter().filter(|r| r.work.as_deref() == Some(w.id.as_str())).collect();
                let mut seen = HashSet::new();
                let ts: Vec<&Thread> = mine.iter().filter_map(|r| threads.get(&root_of(r))).filter(|t| seen.insert(t.root.id.as_str())).collect();
                let due: Vec<&Check> = checks.iter().filter(|c| c.work.as_deref() == Some(w.id.as_str())).collect();
                work_piece(w, &mine, &ts, &due)
            })
            .collect();
        pieces.sort_by_key(|p| match p.stands {
            _ if p.work.state != WorkState::Open => 2,
            Stands::Blocked | Stands::Asks | Stands::Failed => 0,
            _ => 1,
        });
        Ok(pieces)
    }

    /// Starts a piece of work owned by the caller and puts the calling run in it, unless it is in one already. A run
    /// still in a piece it closed stays in it, and what it makes from now on joins the new one (`Store::default_work`).
    /// With `id`, its owner renames it (`title`) or passes it to a colleague (`owner`), which wakes nobody. `waiting`
    /// names colleagues told once, as news, when it closes (`add_waiters`); with `id`, its owner or anyone holding a
    /// hand-off in it adds them, and to a closed piece they are told at once.
    #[allow(clippy::too_many_arguments)]
    pub fn track_work_tool(&self, caller_run: &str, caller: &Employee, id: &str, title: &str, owner: &str, waiting: &[&str], waiting_for: &str) -> Result<Value> {
        let title = claude::one_line(title);
        if title.chars().count() > WORK_TITLE_CHARS {
            return Err(AppError::invalid(format!("title is at most {WORK_TITLE_CHARS} characters.")));
        }
        let waiting_for = claude::one_line(waiting_for);
        if waiting_for.chars().count() > WAITING_FOR_CHARS {
            return Err(AppError::invalid(format!("waitingFor is at most {WAITING_FOR_CHARS} characters.")));
        }
        let db = self.db();
        let colleagues = waiting_colleagues(&db, caller, waiting)?;
        if !waiting_for.is_empty() && colleagues.is_empty() {
            return Err(AppError::invalid("waitingFor goes with waiting: name the colleagues who wait."));
        }
        let at = now();
        if id.trim().is_empty() {
            if title.is_empty() {
                return Err(AppError::invalid("Give the work a title of a few words, e.g. 'Android store listing'."));
            }
            if !owner.trim().is_empty() {
                return Err(AppError::invalid("Start the work first, then pass it on with its id and owner."));
            }
            let work = Work {
                id: uuid::Uuid::new_v4().to_string(),
                title,
                owner: caller.id.clone(),
                state: WorkState::Open,
                created_at: at,
                run_id: caller_run.to_string(),
                closed_at: None,
                result: None,
            };
            let (joined, waiters) = db.tx(|| {
                db.save_work(&work)?;
                let waiters = add_waiters(&db, &work, caller, &colleagues, &waiting_for, at)?;
                let Some(run) = db.run(caller_run)?.map(|r| r.run) else { return Ok((false, waiters)) };
                if run.work.is_none() {
                    attach(&db, caller_run, &work.id)?;
                }
                Ok((db.default_work(caller_run)? == Some(work.id.clone()), waiters))
            })?;
            let note = if joined { "Started. Hand-offs, checks and waits from this run join it by themselves.".to_string() } else { format!("Started. {STAYS}") };
            let note = [note, waiters].join(" ").trim_end().to_string();
            return Ok(json!({ "work": work.id, "note": note }));
        }
        let changes = !title.is_empty() || !owner.trim().is_empty();
        if !changes && colleagues.is_empty() {
            return Err(AppError::invalid("Give a new title, owner or waiting."));
        }
        let mut work = if changes { owned_open(&db, caller, id)? } else { joinable(&db, caller, id)? };
        if !title.is_empty() {
            work.title = title;
        }
        let mut note = vec![];
        if !owner.trim().is_empty() {
            let others: Vec<Employee> = db.employees()?.into_iter().filter(|e| e.id != caller.id).collect();
            let to = handoffs::colleague_in(&others, owner)?;
            work.owner = to.id;
            note.push(format!("{} owns it now. It is in their Work in hand from their next run; nobody was woken.", to.name));
        } else if changes {
            note.push("Saved.".to_string());
        }
        note.push(db.tx(|| {
            if changes {
                db.save_work(&work)?;
            }
            add_waiters(&db, &work, caller, &colleagues, &waiting_for, at)
        })?);
        Ok(json!({ "work": work.id, "note": note.join(" ").trim_end() }))
    }

    /// Without `id`, the caller's work in hand, a line each. With `id`, a piece of work the caller owns or holds a
    /// hand-off in, in full, after putting the calling run and its thread in it when it is still open and the run is in
    /// no other open piece.
    pub fn my_work_tool(&self, caller_run: &str, caller: &Employee, id: &str) -> Result<Value> {
        let db = self.db();
        let employees = db.employees()?;
        let tz = office_zone(&db)?;
        if id.trim().is_empty() {
            let mut views = views(&db, &employees, &caller.id, caller_run, in_hand(&db, &caller.id)?)?;
            views.sort_by_key(|v| std::cmp::Reverse(v.touched));
            if views.is_empty() {
                return Ok(json!({ "work": "You have no work in hand. Start a piece with track_work(title)." }));
            }
            let lines: Vec<String> = views.iter().map(|v| format!("- {}", claude::work_line(v, &tz))).collect();
            return Ok(json!({ "work": lines.join("\n") }));
        }
        let work = piece(&db, id)?;
        if !may_join(&db, &caller.id, &work)? {
            return Err(AppError::invalid(NOT_YOURS));
        }
        let open = work.state == WorkState::Open;
        let stays = open && db.run(caller_run)?.and_then(|r| r.run.work).is_some_and(|w| w != work.id);
        if open && !stays {
            attach(&db, caller_run, &work.id)?;
        }
        let view = views(&db, &employees, &caller.id, caller_run, vec![work])?.remove(0);
        let lead = if open && !stays { "This run is now part of the work" } else { "The work" };
        let mut answer = json!({ "work": claude::work_state(&view, lead, &tz) });
        if stays {
            answer["note"] = json!(STAYS);
        }
        Ok(answer)
    }

    /// Its owner closes a piece of work as done, or as dropped, with what came of it, and in the same write tells each
    /// colleague waiting on it (`tell_waiters`).
    pub fn work_done_tool(&self, caller: &Employee, id: &str, result: &str, dropped: bool) -> Result<Value> {
        let result = claude::one_line(result);
        if result.is_empty() {
            return Err(AppError::invalid("Say in a sentence or two what came of it."));
        }
        if result.chars().count() > RESULT_CHARS {
            return Err(AppError::invalid(format!("result is at most {RESULT_CHARS} characters.")));
        }
        let db = self.db();
        let (work, told) = db.tx(|| {
            let mut work = owned_open(&db, caller, id)?;
            let state = if dropped { WorkState::Dropped } else { WorkState::Done };
            let told = close(&db, &mut work, state, result, &caller.id, now())?;
            Ok((work, told))
        })?;
        let told = if told.is_empty() { String::new() } else { format!(" OmegaStar tells {} at the top of their next run; nobody was woken.", handoffs::and_list(&told)) };
        Ok(json!({ "closed": work.state.as_str(), "note": format!("Closed.{told} Hand-offs, checks and waits still open in it carry on.") }))
    }
}

/// Closes open piece `work` as `state` with what came of it (`result`) and tells its waiters as news from `from`
/// (`tell_waiters`), inside the caller's transaction. The names told.
pub(super) fn close(db: &Store, work: &mut Work, state: WorkState, result: String, from: &str, at: Ts) -> Result<Vec<String>> {
    work.state = state;
    work.closed_at = Some(at);
    work.result = Some(result);
    db.save_work(work)?;
    tell_waiters(db, work, from, at)
}

/// What a piece of work its owner still had open says came of it once they are let go.
pub(super) const OWNER_LEFT: &str = "Its owner left the office.";

/// The piece of work `id`, open or closed.
fn piece(db: &Store, id: &str) -> Result<Work> {
    db.work(id.trim())?.ok_or_else(|| AppError::not_found(format!("'{}' is not a piece of work: my_work() lists yours.", id.trim())))
}

/// The open piece of work `id`, when `caller` owns it.
fn owned_open(db: &Store, caller: &Employee, id: &str) -> Result<Work> {
    let work = piece(db, id)?;
    if work.owner != caller.id {
        return Err(AppError::invalid("Only its owner changes or closes a piece of work."));
    }
    if work.state != WorkState::Open {
        return Err(AppError::invalid(format!("It was closed as {} already.", work.state.as_str())));
    }
    Ok(work)
}

/// The piece of work `id`, open or closed, when `caller` owns it or holds a hand-off in it (`may_join`).
fn joinable(db: &Store, caller: &Employee, id: &str) -> Result<Work> {
    let work = piece(db, id)?;
    if !may_join(db, &caller.id, &work)? {
        return Err(AppError::invalid(NOT_YOURS));
    }
    Ok(work)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{open_office, saved_run, task};
    use crate::office::fixtures::{employee, held_office, office, saved, standup};

    /// The text at `k` in a tool's answer.
    fn text(v: &Value, k: &str) -> String {
        v[k].as_str().unwrap_or_default().to_string()
    }

    /// The first message run `run` of `e`'s would get.
    fn note_for(db: &Store, e: &Employee, employees: &[Employee], run: &Run) -> String {
        let o = super::super::runs::opening(db, e, employees, run, &run.id, false, now()).unwrap().unwrap();
        claude::first_message(&claude::test_snapshot(crate::fixtures::acme(), e.clone(), Some(o), false), run)
    }

    /// Ends run `id` in `state`, reporting `summary`.
    fn finish(db: &Store, id: &str, state: RunState, summary: &str) {
        let mut r = saved(db, id);
        r.state = state;
        r.started_at.get_or_insert(r.created_at);
        r.ended_at = Some(now());
        r.summary = Some(summary.into());
        db.save_run(&r).unwrap();
    }

    #[tokio::test]
    async fn a_piece_of_work_outlives_the_run_that_started_it() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        let cy = employee(&o.db, "Cy", None);
        let employees = vec![ada.clone(), bo.clone(), cy.clone()];
        let start = saved_run(&o.db, &ada, RunKind::Manual, "Get the Android listing live.", RunState::Running, 60, None);
        let office = held_office(&o).await;

        let started = office.track_work_tool(&start.id, &ada, "", "Android store listing", "", &[], "").unwrap();
        let id = text(&started, "work");
        assert_eq!(text(&started, "note"), "Started. Hand-offs, checks and waits from this run join it by themselves.");
        let to_bo = office.delegate(&start.id, &ada, "Bo", "Write the listing copy.\nKeep it short.", Handoff::default()).unwrap();
        let to_cy = office.ask_colleague(&start.id, &ada, "Cy", "Which screenshots should lead?", "question", Handoff::default()).unwrap();
        let wait = office.wait_for_tool(&start.id, &ada, &json!({ "waitingFor": "Store review of the listing", "how": "Look in the console.", "inDays": 3 })).unwrap();
        for child in [&to_bo, &to_cy] {
            assert_eq!(saved(&o.db, &text(child, "runId")).work.as_deref(), Some(id.as_str()), "a hand-off joins the work of the run that made it");
        }
        assert_eq!(wait["check"]["work"], json!(id), "so does a wait");
        let mut ended = saved(&o.db, &start.id);
        ended.cards.push(Card::new("Approve the listing price?", None, Some("listing-price".into()), CardAsk::Question));
        o.db.save_run(&ended).unwrap();
        finish(&o.db, &start.id, RunState::Succeeded, "Handed the copy to Bo and asked Cy about screenshots.");
        finish(&o.db, &text(&to_bo, "runId"), RunState::Succeeded, "The copy is in the shared doc.");

        // A later run with nothing to do with it still sees it.
        let later = saved_run(&o.db, &ada, standup("s1"), "Stand-up.", RunState::Running, 0, None);
        let note = note_for(&o.db, &ada, &employees, &later);
        let line = format!(
            "Work in hand, last touched first:\n- \"Android store listing\" (work id `{id}`). Hand-offs open with Cy. Waits on: Store review of the listing; card `listing-price`. Last touched "
        );
        assert!(note.contains(&line), "{note}");
        let cy_sees = views(&o.db, &employees, &cy.id, "", in_hand(&o.db, &cy.id).unwrap()).unwrap();
        assert!(claude::work_line(&cy_sees[0], &chrono_tz::UTC).starts_with(&format!("\"Android store listing\" (work id `{id}`), Ada's.")), "Cy holds a hand-off in it");

        let full = text(&office.my_work_tool(&later.id, &ada, &id).unwrap(), "work");
        let tz = office_zone(&o.db).unwrap();
        let reported = saved(&o.db, &text(&to_bo, "runId")).ended_at.unwrap();
        let expected = format!(
            "This run is now part of the work \"Android store listing\" (work id `{id}`), yours, started {}.\n\
\nHand-offs, newest first:\n- Cy, queued: Which screenshots should lead?\n- Bo, reported: Write the listing copy.\n\n\
Open checks and waits:\n- Ada waits for: Store review of the listing (chase by {}, wait id `{}`)\n\n\
Cards not answered yet:\n- Approve the listing price? (key `listing-price`)\n\n\
Last reports, newest first:\n- Bo, {}: The copy is in the shared doc.\n- Ada, {}: Handed the copy to Bo and asked Cy about screenshots.",
            claude::office_time(o.db.work(&id).unwrap().unwrap().created_at, &tz).split(' ').take(3).collect::<Vec<_>>().join(" "),
            claude::office_time(wait["check"]["dueAt"].as_str().unwrap().parse().unwrap(), &tz).split(' ').take(3).collect::<Vec<_>>().join(" "),
            text(&wait["check"], "id"),
            claude::office_time(reported, &tz),
            claude::office_time(saved(&o.db, &start.id).ended_at.unwrap(), &tz),
        );
        assert_eq!(full, expected);
        assert_eq!(saved(&o.db, &later.id).work.as_deref(), Some(id.as_str()), "opening it puts this run in it");
        let attached = note_for(&o.db, &ada, &employees, &saved(&o.db, &later.id));
        assert!(attached.contains(&format!("This run is part of the work \"Android store listing\" (work id `{id}`), yours")), "{attached}");
        assert!(!attached.contains("Work in hand"), "shown once, in full: {attached}");

        assert!(office.work_done_tool(&bo, &id, "Done.", false).is_err(), "only its owner closes it");
        let closed = office.work_done_tool(&ada, &id, "The listing is live.", false).unwrap();
        assert_eq!(closed, json!({ "closed": "done", "note": "Closed. Hand-offs, checks and waits still open in it carry on." }));
        let next = saved_run(&o.db, &ada, standup("s1-next"), "Stand-up.", RunState::Running, 0, None);
        assert!(!note_for(&o.db, &ada, &employees, &next).contains("Work in hand"));
        assert!(in_hand(&o.db, &cy.id).unwrap().is_empty(), "closed for everyone");
        assert_eq!(text(&office.my_work_tool(&next.id, &ada, "").unwrap(), "work"), "You have no work in hand. Start a piece with track_work(title).");
        let shown = text(&office.my_work_tool(&next.id, &ada, &id).unwrap(), "work");
        assert!(shown.starts_with(&format!("The work \"Android store listing\" (work id `{id}`)")), "{shown}");
        assert_eq!(saved(&o.db, &next.id).work, None, "a closed piece is shown, not joined");
    }

    #[tokio::test]
    async fn a_resumed_conversation_shows_its_work_again_only_when_it_moved() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        let employees = vec![ada.clone(), bo.clone()];
        let first = saved_run(&o.db, &ada, task("The listing"), "Get the listing live.", RunState::Running, 60, None);
        let office = held_office(&o).await;
        let id = text(&office.track_work_tool(&first.id, &ada, "", "Android store listing", "", &[], "").unwrap(), "work");
        let to_bo = office.delegate(&first.id, &ada, "Bo", "Write the listing copy.", Handoff::default()).unwrap();
        finish(&o.db, &first.id, RunState::Succeeded, "Asked Bo for the copy.");
        let reply = |prompt: &str| {
            let kind = RunKind::Reply { to_run_id: first.id.clone(), label: "The listing".into(), task: true, card: false };
            let r = saved_run(&o.db, &ada, kind, prompt, RunState::Succeeded, 0, Some(&first.id));
            super::super::runs::opening(&o.db, &ada, &employees, &saved(&o.db, &r.id), &first.id, true, now()).unwrap().unwrap()
        };
        let quiet = reply("Thanks.");
        assert!(quiet.in_hand.is_empty(), "work in hand is for a fresh start");
        assert!(!claude::first_message(&claude::test_snapshot(crate::fixtures::acme(), ada.clone(), Some(quiet), false), &first).contains("This run is part of the work"));

        std::thread::sleep(std::time::Duration::from_millis(5));
        finish(&o.db, &text(&to_bo, "runId"), RunState::Succeeded, "The copy is in the shared doc.");
        let moved = reply("Any news?");
        let note = claude::first_message(&claude::test_snapshot(crate::fixtures::acme(), ada.clone(), Some(moved), false), &first);
        assert!(note.contains(&format!("This run is part of the work \"Android store listing\" (work id `{id}`)")), "{note}");
        assert!(note.contains("- Bo, reported: Write the listing copy."), "{note}");
    }

    #[tokio::test]
    async fn a_title_is_counted_in_characters_and_only_the_owner_passes_it_on() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", None);
        let run = saved_run(&o.db, &ada, RunKind::Manual, "Go.", RunState::Running, 0, None);
        let office = held_office(&o).await;
        assert!(office.track_work_tool(&run.id, &ada, "", &"é".repeat(WORK_TITLE_CHARS + 1), "", &[], "").is_err());
        let title = format!("Café {}", "é".repeat(WORK_TITLE_CHARS - 5));
        let id = text(&office.track_work_tool(&run.id, &ada, "", &title, "", &[], "").unwrap(), "work");
        assert_eq!(o.db.work(&id).unwrap().unwrap().title, title);
        assert!(office.track_work_tool(&run.id, &bo, &id, "", "Ada", &[], "").is_err(), "not Bo's to pass on");
        let passed = office.track_work_tool(&run.id, &ada, &id, "Café menu", "Bo", &[], "").unwrap();
        assert_eq!(text(&passed, "note"), "Bo owns it now. It is in their Work in hand from their next run; nobody was woken.");
        let w = o.db.work(&id).unwrap().unwrap();
        assert_eq!((w.title.as_str(), w.owner.as_str()), ("Café menu", bo.id.as_str()));
        assert!(o.db.active_runs_of(&bo.id).unwrap().is_empty(), "nobody was woken");
        assert!(office.delegate(&run.id, &ada, "Bo", "Go.", Handoff { work: "nope", ..Handoff::default() }).is_err());
    }

    #[tokio::test]
    async fn what_comes_from_a_piece_of_work_joins_it() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", None);
        let start = saved_run(&o.db, &ada, task("The listing"), "Get the listing live.", RunState::Running, 60, None);
        let office = held_office(&o).await;
        let id = text(&office.track_work_tool(&start.id, &ada, "", "Android store listing", "", &[], "").unwrap(), "work");
        let other = office.track_work_tool(&start.id, &ada, "", "Spring sale", "", &[], "").unwrap();
        assert_eq!(
            text(&other, "note"),
            "Started. This run stays in the piece of work it was already in, so pass work with this id to the hand-offs, checks and waits that belong to this one."
        );
        let other = text(&other, "work");
        let work = |r: &Run| saved(&o.db, &r.id).work;
        let mine = Some(id.clone());

        // A check set in it brings back a run in it.
        let check = office.check_later_tool(&start.id, &ada, &json!({ "what": "Is the listing live?", "how": "Open the store.", "inDays": 2 })).unwrap();
        assert_eq!(check["check"]["work"], json!(id));
        let kind = RunKind::Scheduled { schedule_id: format!("{CHECK_PREFIX}{}", text(&check["check"], "id")), slot: now(), label: "Check".into(), quiet: true, model: None, effort: None, review: false, office: false };
        assert_eq!(work(&saved_run(&o.db, &ada, kind, "Check.", RunState::Queued, 0, None)), mine);
        // Moved by id, it joins another piece only when told.
        let moved = office.check_later_tool(&start.id, &ada, &json!({ "id": text(&check["check"], "id"), "inDays": 3 })).unwrap();
        assert_eq!(moved["check"]["work"], json!(id));
        let moved = office.check_later_tool(&start.id, &ada, &json!({ "id": text(&check["check"], "id"), "work": other })).unwrap();
        assert_eq!(moved["check"]["work"], json!(other));

        // A reply in its conversation.
        let reply = RunKind::Reply { to_run_id: start.id.clone(), label: "The listing".into(), task: true, card: false };
        assert_eq!(work(&saved_run(&o.db, &ada, reply, "And the icon?", RunState::Queued, 0, Some(&start.id))), mine);

        // An answer coming back, and a report held for later, whose batch carries none of its own.
        let asked = saved_run(&o.db, &bo, RunKind::Asked { parent_run_id: start.id.clone(), asked_by: ada.id.clone(), task: false }, "Which icon?", RunState::Succeeded, 0, None);
        assert_eq!(work(&asked), mine);
        let answer = RunKind::Answered { asked_run_id: asked.id.clone(), from: bo.id.clone(), task: false, chat: false, thread: None };
        assert_eq!(work(&saved_run(&o.db, &ada, answer.clone(), "Bo answered.", RunState::Queued, 0, None)), mine);
        let mut batch = Run::new(&ada.id, answer, "Reports.".into(), now());
        batch.reports = vec![asked.id.clone()];
        assert!(o.db.insert_run(&batch, &batch.id).unwrap());
        assert_eq!(work(&batch), None);

        // A hand-off told to join another piece joins that one.
        let elsewhere = office.delegate(&start.id, &ada, "Bo", "Price the sale.", Handoff { work: &other, ..Handoff::default() });
        assert!(elsewhere.is_err(), "Bo is not Ada's report");
        let elsewhere = office.ask_colleague(&start.id, &ada, "Bo", "Price the sale.", "task", Handoff { work: &other, ..Handoff::default() }).unwrap();
        let handed = saved(&o.db, &text(&elsewhere, "runId"));
        assert_eq!(handed.work, Some(other.clone()));

        // Retried, it stays in the piece it was in, not the one of the run that asked.
        let mut lost = handed.clone();
        lost.state = RunState::Lost;
        lost.ended_at = Some(now());
        o.db.save_run(&lost).unwrap();
        o.db.mark_inited(&lost.id).unwrap();
        assert_eq!(office.retry_run(&lost.id).unwrap().work, Some(other.clone()));

        // Redelivered, a failed answer stays in its piece too.
        let mut failed = batch.clone();
        failed.work = mine.clone();
        failed.state = RunState::Failed;
        failed.ended_at = Some(now());
        o.db.save_run(&failed).unwrap();
        let (again, _) = super::super::handoffs::due_answers(&o.db, &failed).unwrap().pop().expect("sent again");
        assert_eq!(again.work, mine);
    }

    #[tokio::test]
    async fn opening_a_piece_of_work_mid_run_outlasts_the_run() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let first = saved_run(&o.db, &ada, task("The listing"), "Get the listing live.", RunState::Succeeded, 60, None);
        let turn = saved_run(&o.db, &ada, RunKind::Reply { to_run_id: first.id.clone(), label: "The listing".into(), task: true, card: false }, "Carry on.", RunState::Running, 0, Some(&first.id));
        let office = held_office(&o).await;
        let id = text(&office.track_work_tool(&turn.id, &ada, "", "Android store listing", "", &[], "").unwrap(), "work");
        assert_eq!((saved(&o.db, &turn.id).work, saved(&o.db, &first.id).work), (Some(id.clone()), Some(id.clone())), "the run and its conversation");
        // The run's end saves the copy it held from before.
        let mut held = turn.clone();
        super::super::runs::keep_yours(&mut held, &saved(&o.db, &turn.id));
        assert_eq!(held.work, Some(id.clone()));
        let next = RunKind::Reply { to_run_id: first.id.clone(), label: "The listing".into(), task: true, card: false };
        let next = saved_run(&o.db, &ada, next, "And now?", RunState::Queued, 0, Some(&first.id));
        assert_eq!(saved(&o.db, &next.id).work, Some(id), "the next turn joins it");
    }

    #[tokio::test]
    async fn my_work_opens_only_your_own_work_and_never_moves_a_run_out_of_another() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        let cy = employee(&o.db, "Cy", None);
        let start = saved_run(&o.db, &ada, RunKind::Manual, "Plan the spring menu.", RunState::Running, 60, None);
        let office = held_office(&o).await;
        let id = text(&office.track_work_tool(&start.id, &ada, "", "Spring menu", "", &[], "").unwrap(), "work");
        let to_bo = text(&office.delegate(&start.id, &ada, "Bo", "Price the new dishes.", Handoff::default()).unwrap(), "runId");

        // Cy neither owns it nor holds a hand-off in it.
        let cy_run = saved_run(&o.db, &cy, task("Cy's shelves"), "Count the shelves.", RunState::Running, 0, None);
        let cy_piece = text(&office.track_work_tool(&cy_run.id, &cy, "", "Shelf count", "", &[], "").unwrap(), "work");
        let refused = office.my_work_tool(&cy_run.id, &cy, &id).unwrap_err();
        assert_eq!(refused.message, "That piece of work is not yours and you hold no hand-off in it: my_work() lists yours.");
        assert_eq!(saved(&o.db, &cy_run.id).work, Some(cy_piece), "nothing attached");
        let fresh = saved_run(&o.db, &cy, RunKind::Manual, "Go.", RunState::Running, 0, None);
        assert!(office.my_work_tool(&fresh.id, &cy, &id).is_err());
        assert_eq!(saved(&o.db, &fresh.id).work, None);

        // Bo holds a hand-off in it, so may open it from a run in no piece.
        let bo_free = saved_run(&o.db, &bo, RunKind::Manual, "Go.", RunState::Running, 0, None);
        let shown = text(&office.my_work_tool(&bo_free.id, &bo, &id).unwrap(), "work");
        assert!(shown.starts_with(&format!("This run is now part of the work \"Spring menu\" (work id `{id}`), Ada's")), "{shown}");
        assert_eq!(saved(&o.db, &bo_free.id).work, Some(id.clone()));

        // Bo's hand-off run opening Bo's own piece stays in Ada's, which keeps the hand-off.
        let bo_own = text(&office.track_work_tool(&bo_free.id, &bo, "", "Bo's suppliers", "", &[], "").unwrap(), "work");
        let stays = office.my_work_tool(&to_bo, &bo, &bo_own).unwrap();
        assert!(text(&stays, "work").starts_with(&format!("The work \"Bo's suppliers\" (work id `{bo_own}`), yours")), "{stays}");
        assert_eq!(
            text(&stays, "note"),
            "This run stays in the piece of work it was already in, so pass work with this id to the hand-offs, checks and waits that belong to this one."
        );
        assert_eq!(saved(&o.db, &to_bo).work, Some(id.clone()));
        assert!(text(&office.my_work_tool(&start.id, &ada, &id).unwrap(), "work").contains("- Bo, queued: Price the new dishes."));
        assert!(text(&office.my_work_tool(&start.id, &ada, "").unwrap(), "work").contains("Hand-offs open with Bo."));
    }

    #[tokio::test]
    async fn a_closed_piece_of_work_is_never_inherited() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        let employees = vec![ada.clone(), bo.clone()];
        let first = saved_run(&o.db, &ada, task("The listing"), "Get the Android listing live.", RunState::Running, 60, None);
        let office = held_office(&o).await;
        let id = text(&office.track_work_tool(&first.id, &ada, "", "Android store listing", "", &[], "").unwrap(), "work");
        let check = office.check_later_tool(&first.id, &ada, &json!({ "what": "Is it live?", "how": "Open the store.", "inDays": 2 })).unwrap();
        let copy = text(&office.delegate(&first.id, &ada, "Bo", "Write the Android copy.", Handoff::default()).unwrap(), "runId");
        finish(&o.db, &copy, RunState::Succeeded, "The Android copy is in.");
        office.work_done_tool(&ada, &id, "The listing is live.", false).unwrap();
        finish(&o.db, &first.id, RunState::Succeeded, "Shipped.");
        let record = |work: &str| text(&office.my_work_tool("", &ada, work).unwrap(), "work");
        let closed = record(&id);
        assert!(closed.contains(": Shipped.") && closed.contains(": The Android copy is in."), "{closed}");

        let due = RunKind::Scheduled { schedule_id: format!("{CHECK_PREFIX}{}", text(&check["check"], "id")), slot: now(), label: "Check".into(), quiet: true, model: None, effort: None, review: false, office: false };
        assert_eq!(saved(&o.db, &saved_run(&o.db, &ada, due, "Check.", RunState::Queued, 0, None).id).work, None, "a check coming due");

        let turn = |prompt: &str| {
            let kind = RunKind::Reply { to_run_id: first.id.clone(), label: "The listing".into(), task: true, card: false };
            saved(&o.db, &saved_run(&o.db, &ada, kind, prompt, RunState::Queued, 0, Some(&first.id)).id)
        };
        let reply = turn("Now the iPhone one.");
        assert_eq!(reply.work, None, "a reply in its conversation");
        assert!(!note_for(&o.db, &ada, &employees, &reply).contains("This run is part of the work"));
        let started = office.track_work_tool(&reply.id, &ada, "", "iPhone store listing", "", &[], "").unwrap();
        assert_eq!(text(&started, "note"), "Started. Hand-offs, checks and waits from this run join it by themselves.");
        let new_id = text(&started, "work");
        let handed = office.delegate(&reply.id, &ada, "Bo", "Write the iPhone copy.", Handoff::default()).unwrap();
        assert_eq!(saved(&o.db, &text(&handed, "runId")).work, Some(new_id.clone()));
        assert_eq!(turn("And the screenshots?").work, Some(new_id), "the next turn joins the new piece");
        assert_eq!(saved(&o.db, &first.id).work, Some(id.clone()), "the first run stays in the piece it closed");
        assert_eq!(record(&id), closed, "which still lists every report it had");

    }

    #[tokio::test]
    async fn a_run_that_closed_its_piece_stays_in_it_and_what_it_makes_joins_the_new_one() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        let employees = vec![ada.clone(), bo.clone()];
        let office = held_office(&o).await;
        let first = saved_run(&o.db, &ada, task("The menu"), "Plan the menu.", RunState::Running, 60, None);
        let spring = text(&office.track_work_tool(&first.id, &ada, "", "Spring menu", "", &[], "").unwrap(), "work");
        let reader = saved_run(&o.db, &ada, RunKind::Manual, "Look.", RunState::Running, 0, None);
        office.work_done_tool(&ada, &spring, "Spring done.", false).unwrap();
        let record = || text(&office.my_work_tool(&reader.id, &ada, &spring).unwrap(), "work");
        let closed = record();

        let started = office.track_work_tool(&first.id, &ada, "", "Winter menu", "", &[], "").unwrap();
        assert_eq!(text(&started, "note"), "Started. Hand-offs, checks and waits from this run join it by themselves.");
        let winter = Some(text(&started, "work"));
        assert_eq!(saved(&o.db, &first.id).work, Some(spring.clone()), "the run stays in the piece it closed");
        let handed = office.delegate(&first.id, &ada, "Bo", "Price winter.", Handoff::default()).unwrap();
        let check = office.check_later_tool(&first.id, &ada, &json!({ "what": "Prices in?", "how": "Look.", "inDays": 1 })).unwrap();
        let wait = office.wait_for_tool(&first.id, &ada, &json!({ "waitingFor": "Supplier quote", "how": "Mail.", "inDays": 2 })).unwrap();
        assert_eq!(saved(&o.db, &text(&handed, "runId")).work, winter, "a hand-off");
        assert_eq!(check["check"]["work"].as_str().map(String::from), winter, "a check");
        assert_eq!(wait["check"]["work"].as_str().map(String::from), winter, "a wait");
        assert_eq!(record(), closed, "the closed piece is as it was");

        finish(&o.db, &first.id, RunState::Succeeded, "Started winter.");
        let reply = RunKind::Reply { to_run_id: first.id.clone(), label: "The menu".into(), task: true, card: false };
        assert_eq!(saved(&o.db, &saved_run(&o.db, &ada, reply, "Go on.", RunState::Running, 0, Some(&first.id)).id).work, winter, "the next turn");
        let due = RunKind::Scheduled { schedule_id: format!("{CHECK_PREFIX}{}", text(&check["check"], "id")), slot: now(), label: "Check".into(), quiet: true, model: None, effort: None, review: false, office: false };
        assert_eq!(saved(&o.db, &saved_run(&o.db, &ada, due, "Check.", RunState::Queued, 0, None).id).work, winter, "the check coming due");
        let later = saved_run(&o.db, &ada, RunKind::Manual, "Stand-up.", RunState::Queued, 0, None);
        assert!(note_for(&o.db, &ada, &employees, &later).contains("Winter menu"));
        let full = text(&office.my_work_tool(&later.id, &ada, winter.as_deref().unwrap()).unwrap(), "work");
        for line in ["- Bo, queued: Price winter.", "Prices in?", "Supplier quote"] {
            assert!(full.contains(line), "{line}: {full}");
        }
    }

    #[tokio::test]
    async fn naming_a_piece_of_work_you_neither_own_nor_hold_creates_nothing() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        let cy = employee(&o.db, "Cy", None);
        let dee = employee(&o.db, "Dee", Some(&cy.id));
        let start = saved_run(&o.db, &ada, RunKind::Manual, "Plan the spring menu.", RunState::Running, 60, None);
        let office = held_office(&o).await;
        let id = text(&office.track_work_tool(&start.id, &ada, "", "Spring menu", "", &[], "").unwrap(), "work");
        office.delegate(&start.id, &ada, "Bo", "Price the new dishes.", Handoff::default()).unwrap();
        let inside = || (o.db.runs_in_work(std::slice::from_ref(&id)).unwrap().len(), o.db.open_checks_in_work(std::slice::from_ref(&id)).unwrap().len());
        let before = inside();
        let refusal = "That piece of work is not yours and you hold no hand-off in it: my_work() lists yours.";

        let cy_run = saved_run(&o.db, &cy, RunKind::Manual, "Restock.", RunState::Running, 0, None);
        let how = Handoff { work: &id, ..Handoff::default() };
        let check = office.check_later_tool(&cy_run.id, &cy, &json!({ "what": "Is the flour in?", "how": "Ask the shop.", "inDays": 2, "work": id }));
        assert_eq!(check.unwrap_err().message, refusal, "check_later");
        let wait = office.wait_for_tool(&cy_run.id, &cy, &json!({ "waitingFor": "The flour order", "how": "Look in the mail.", "inDays": 2, "work": id }));
        assert_eq!(wait.unwrap_err().message, refusal, "wait_for");
        assert!(o.db.checks(&cy.id, None).unwrap().is_empty());
        let asked = office.ask_colleague(&cy_run.id, &cy, "Ada", "Which dishes need flour?", "question", how);
        assert_eq!(asked.unwrap_err().message, refusal, "ask_colleague");
        let handed = office.delegate(&cy_run.id, &cy, "Dee", "Order the flour.", how);
        assert_eq!(handed.unwrap_err().message, refusal, "delegate");
        assert!(o.db.active_runs_of(&dee.id).unwrap().is_empty());
        assert_eq!(o.db.active_runs_of(&ada.id).unwrap().len(), 1, "only Ada's own run");

        // Moving a check of Cy's own into it is refused too, and leaves the check as it was.
        let own = office.check_later_tool(&cy_run.id, &cy, &json!({ "what": "Is the flour in?", "how": "Ask the shop.", "inDays": 2 })).unwrap();
        let moved = office.check_later_tool(&cy_run.id, &cy, &json!({ "id": text(&own["check"], "id"), "work": id }));
        assert_eq!(moved.unwrap_err().message, refusal);
        assert_eq!(o.db.check(&text(&own["check"], "id")).unwrap().unwrap().work, None);
        assert_eq!(inside(), before, "nothing joined the piece");

        // Bo holds a hand-off in it, so may name it from any run.
        let bo_run = saved_run(&o.db, &bo, RunKind::Manual, "Go.", RunState::Running, 0, None);
        let bo_check = office.check_later_tool(&bo_run.id, &bo, &json!({ "what": "Are the prices in?", "how": "Open the sheet.", "inDays": 1, "work": id })).unwrap();
        assert_eq!(bo_check["check"]["work"], json!(id));
    }

    #[tokio::test]
    async fn the_activity_page_lists_each_piece_of_work_with_where_it_stands() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        let cy = employee(&o.db, "Cy", None);
        let office = held_office(&o).await;
        let stands = |title: &str| office.work_list().unwrap().into_iter().find(|p| p.work.title == title).unwrap();

        let start = saved_run(&o.db, &ada, RunKind::Manual, "Plan the price change.", RunState::Running, 60, None);
        let prices = text(&office.track_work_tool(&start.id, &ada, "", "Price change", "", &[], "").unwrap(), "work");
        let to_bo = text(&office.delegate(&start.id, &ada, "Bo", "Draft the email.", Handoff::default()).unwrap(), "runId");
        let p = stands("Price change");
        assert_eq!((p.stands, p.since), (Stands::Working, None));
        assert_eq!(p.parts, vec![WorkPart { employee_id: bo.id.clone(), run_id: to_bo.clone(), state: PartState::Queued }], "the owner is not a part");
        finish(&o.db, &to_bo, RunState::Succeeded, "Wrote it, but the newsletter tool was refused.");
        let mut stopped = saved(&o.db, &to_bo);
        stopped.denials.push(Denial { tool: "mcp__newsletter__create".into(), brief: "Create the draft".into(), suggested_rule: "mcp__newsletter__create".into() });
        o.db.save_run(&stopped).unwrap();
        let to_cy = text(&office.ask_colleague(&start.id, &ada, "Cy", "Check the billing.", "task", Handoff::default()).unwrap(), "runId");
        let p = stands("Price change");
        assert_eq!((p.stands, p.since), (Stands::Blocked, stopped.ended_at), "waiting on you beats a hand-off at work");
        let states: Vec<(String, PartState)> = p.parts.iter().map(|x| (x.employee_id.clone(), x.state)).collect();
        assert_eq!(states, vec![(bo.id.clone(), PartState::Blocked), (cy.id.clone(), PartState::Queued)]);
        assert_eq!(p.runs, 3);
        let picked: Vec<String> = office.work_runs(&prices, 10).unwrap().into_iter().map(|r| r.id).collect();
        assert_eq!(picked, vec![to_cy.clone(), to_bo.clone(), start.id.clone()], "a picked piece shows its runs, newest first, whoever ran them");
        assert_eq!(office.work_runs(&prices, 1).unwrap().len(), 1);

        let mut again = saved_run(&o.db, &bo, RunKind::Manual, "Try the draft again.", RunState::Succeeded, 0, None);
        again.work = Some(prices.clone());
        o.db.save_run(&again).unwrap();
        let p = stands("Price change");
        assert_eq!((p.stands, p.since), (Stands::Blocked, stopped.ended_at), "Bo's other run leaves the stopped hand-off waiting on you");
        assert_eq!(p.parts[0], WorkPart { employee_id: bo.id.clone(), run_id: again.id.clone(), state: PartState::Reported }, "a chip opens Bo's newest run");

        let other = saved_run(&o.db, &ada, RunKind::Manual, "Quote the Zürich studio.", RunState::Running, 0, None);
        office.track_work_tool(&other.id, &ada, "", "Jahrespreis für Zoë", "", &[], "").unwrap();
        let what = format!("Antwort von Zoë über den Jahrespreis {}", "ü".repeat(200));
        office.wait_for_tool(&other.id, &ada, &json!({ "waitingFor": what, "how": "Look in the mail.", "inDays": 3 })).unwrap();
        finish(&o.db, &other.id, RunState::Succeeded, "Sent the quote.");
        let p = stands("Jahrespreis für Zoë");
        assert_eq!(p.stands, Stands::Waits);
        assert_eq!(p.waits_on, Some(format!("{}...", what.chars().take(WAITS_ON_CHARS).collect::<String>())));
        assert!(p.since.is_some());

        let broken = saved_run(&o.db, &cy, RunKind::Manual, "Reconcile.", RunState::Running, 0, None);
        office.track_work_tool(&broken.id, &cy, "", "Reconcile payouts", "", &[], "").unwrap();
        finish(&o.db, &broken.id, RunState::Failed, "");
        for (title, days) in [("Waitlist launch", 0), ("Old launch", 14)] {
            let r = saved_run(&o.db, &ada, RunKind::Manual, "Launch.", RunState::Running, 0, None);
            let id = text(&office.track_work_tool(&r.id, &ada, "", title, "", &[], "").unwrap(), "work");
            office.work_done_tool(&ada, &id, "Live.", false).unwrap();
            let mut w = o.db.work(&id).unwrap().unwrap();
            w.closed_at = Some(now() - chrono::Duration::days(days));
            o.db.save_work(&w).unwrap();
        }

        let list: Vec<(String, Stands)> = office.work_list().unwrap().into_iter().map(|p| (p.work.title, p.stands)).collect();
        let want = [("Reconcile payouts", Stands::Failed), ("Price change", Stands::Blocked), ("Jahrespreis für Zoë", Stands::Waits), ("Waitlist launch", Stands::Done)];
        assert_eq!(list, want.map(|(t, s)| (t.to_string(), s)).to_vec(), "what needs you first, then the newest, then closed this week");

        let mut done = saved(&o.db, &to_bo);
        done.archived_at = Some(now());
        o.db.save_run(&done).unwrap();
        assert_eq!(stands("Price change").stands, Stands::Working, "marked done, the stopped hand-off no longer holds it up, and Cy is still at work");
    }

    #[tokio::test]
    async fn a_piece_of_work_counts_only_its_own_turns_of_a_conversation() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let office = held_office(&o).await;
        let stands = |title: &str| office.work_list().unwrap().into_iter().find(|p| p.work.title == title).unwrap();
        let go = || Card::new("Print the Sommer menu?", None, Some("ask:print".into()), CardAsk::Choices { choices: vec!["Not now".into(), "Print".into()], recommended: 1, details: vec![] });

        let start = saved_run(&o.db, &ada, RunKind::Manual, "Plan the spring menu.", RunState::Running, 60, None);
        let spring = text(&office.track_work_tool(&start.id, &ada, "", "Frühlingsmenü", "", &[], "").unwrap(), "work");
        finish(&o.db, &start.id, RunState::Succeeded, "The menu is live.");
        let mut flagged = saved(&o.db, &start.id);
        flagged.needs_you = vec!["Two dishes still lack a price.".into()];
        o.db.save_run(&flagged).unwrap();
        office.work_done_tool(&ada, &spring, "Live.", false).unwrap();
        assert_eq!(stands("Frühlingsmenü").stands, Stands::Asks, "a closed piece asks while its last turn flags something");

        let reply = RunKind::Reply { to_run_id: start.id.clone(), label: "Manual run".into(), task: false, card: false };
        let turn = saved_run(&o.db, &ada, reply, "Now plan the summer menu.", RunState::Running, 0, None);
        assert_eq!(turn.work, None, "a turn after its piece closed joins none by itself");
        let summer = text(&office.track_work_tool(&turn.id, &ada, "", "Sommermenü", "", &[], "").unwrap(), "work");
        assert_eq!(saved(&o.db, &start.id).work.as_deref(), Some(spring.as_str()), "the first run stays in the closed piece");
        finish(&o.db, &turn.id, RunState::Succeeded, "Drafted it.");
        let mut carded = saved(&o.db, &turn.id);
        carded.cards = vec![go()];
        o.db.save_run(&carded).unwrap();

        let closed_at = o.db.work(&spring).unwrap().unwrap().closed_at;
        let p = stands("Frühlingsmenü");
        assert_eq!((p.stands, p.since, p.runs), (Stands::Done, closed_at, 1), "the later turn answered the flag, and its card is the summer menu's");
        let p = stands("Sommermenü");
        assert_eq!((p.stands, p.since, p.runs), (Stands::Asks, carded.ended_at, 1));
        let asking: Vec<String> = office.work_list().unwrap().into_iter().filter(|p| p.stands == Stands::Asks).map(|p| p.work.id).collect();
        assert_eq!(asking, vec![summer], "one card asks once");
    }

    #[tokio::test]
    async fn a_card_from_before_any_piece_asks_only_in_the_first_piece_its_conversation_reaches() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let office = held_office(&o).await;
        let stands = |title: &str| office.work_list().unwrap().into_iter().find(|p| p.work.title == title).unwrap();
        let reply = |to: &Run, prompt: &str| {
            let kind = RunKind::Reply { to_run_id: to.id.clone(), label: "Manual run".into(), task: false, card: false };
            saved_run(&o.db, &ada, kind, prompt, RunState::Running, 0, None)
        };

        let mut asked = saved_run(&o.db, &ada, RunKind::Manual, "Which café sign?", RunState::Succeeded, 60, None);
        asked.cards = vec![Card::new("Pick the café sign?", None, Some("ask:sign".into()), CardAsk::Question)];
        o.db.save_run(&asked).unwrap();
        let first = reply(&asked, "Order the sign.");
        let sign = text(&office.track_work_tool(&first.id, &ada, "", "Café sign", "", &[], "").unwrap(), "work");
        finish(&o.db, &first.id, RunState::Succeeded, "Ordered it.");
        office.work_done_tool(&ada, &sign, "Ordered.", false).unwrap();
        let then = reply(&asked, "Now the awning.");
        text(&office.track_work_tool(&then.id, &ada, "", "Markise für den Garten", "", &[], "").unwrap(), "work");
        finish(&o.db, &then.id, RunState::Succeeded, "Measured it.");
        let mut asked = saved(&o.db, &asked.id);
        asked.work = None;
        o.db.save_run(&asked).unwrap();

        assert_eq!(stands("Café sign").stands, Stands::Asks);
        assert_eq!(stands("Markise für den Garten").stands, Stands::Idle, "the card came before the awning");
        let asking: Vec<String> = office.work_list().unwrap().into_iter().filter(|p| p.stands == Stands::Asks).map(|p| p.work.id).collect();
        assert_eq!(asking, vec![sign], "one card asks once");
    }

    #[tokio::test]
    async fn a_piece_of_work_judges_its_own_turn_after_another_piece_s_turn() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let office = held_office(&o).await;
        let stands = |title: &str| office.work_list().unwrap().into_iter().find(|p| p.work.title == title).unwrap();
        let start = saved_run(&o.db, &ada, RunKind::Manual, "Paint the terrace.", RunState::Running, 60, None);
        let terrace = text(&office.track_work_tool(&start.id, &ada, "", "Terrace", "", &[], "").unwrap(), "work");
        finish(&o.db, &start.id, RunState::Succeeded, "Booked the painter.");
        let side = saved_run(&o.db, &ada, RunKind::Manual, "Fix the awning.", RunState::Running, 50, None);
        let awning = text(&office.track_work_tool(&side.id, &ada, "", "Awning", "", &[], "").unwrap(), "work");
        finish(&o.db, &side.id, RunState::Succeeded, "Asked for a quote.");
        let turn = |prompt: &str, work: &str| {
            let kind = RunKind::Reply { to_run_id: start.id.clone(), label: "Manual run".into(), task: false, card: false };
            let mut r = saved_run(&o.db, &ada, kind, prompt, RunState::Succeeded, 0, None);
            r.work = Some(work.to_string());
            o.db.save_run(&r).unwrap();
            r
        };

        turn("And the awning?", &awning);
        let mut back = turn("Back to the terrace.", &terrace);
        back.needs_you = vec!["The painter wants a colour.".into()];
        o.db.save_run(&back).unwrap();

        let p = stands("Terrace");
        assert_eq!((p.stands, p.since, p.runs), (Stands::Asks, back.ended_at, 2), "its own later turn flags something");
        assert_eq!(stands("Awning").stands, Stands::Idle, "the terrace's turn after it is not the awning's");
    }

    #[tokio::test]
    async fn a_piece_of_work_judges_each_hand_off_until_you_mark_it_done() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        let cy = employee(&o.db, "Cy", Some(&ada.id));
        let office = held_office(&o).await;
        let stands = |title: &str| office.work_list().unwrap().into_iter().find(|p| p.work.title == title).unwrap();
        let mark_done = |id: &str| {
            let mut r = saved(&o.db, id);
            r.archived_at = Some(now());
            o.db.save_run(&r).unwrap();
        };

        let start = saved_run(&o.db, &ada, RunKind::Manual, "Open the café terrace.", RunState::Running, 60, None);
        text(&office.track_work_tool(&start.id, &ada, "", "Café terrace", "", &[], "").unwrap(), "work");
        let to_bo = text(&office.delegate(&start.id, &ada, "Bo", "Book the permit.", Handoff::default()).unwrap(), "runId");
        let to_cy = text(&office.delegate(&start.id, &ada, "Cy", "Order the chairs.", Handoff::default()).unwrap(), "runId");
        finish(&o.db, &start.id, RunState::Succeeded, "Handed out the permit and the chairs.");
        finish(&o.db, &to_bo, RunState::Failed, "");
        let mut going = saved(&o.db, &to_cy);
        (going.state, going.started_at) = (RunState::Running, Some(now()));
        o.db.save_run(&going).unwrap();
        let p = stands("Café terrace");
        assert_eq!((p.stands, p.since), (Stands::Failed, saved(&o.db, &to_bo).ended_at), "a failed hand-off needs you while another is at work");
        let states: Vec<(&str, PartState)> = p.parts.iter().map(|x| (x.employee_id.as_str(), x.state)).collect();
        assert_eq!(states, vec![(bo.id.as_str(), PartState::Failed), (cy.id.as_str(), PartState::Working)]);
        mark_done(&to_bo);
        let p = stands("Café terrace");
        assert_eq!((p.stands, p.parts[0].state), (Stands::Working, PartState::Reported), "marked done, the failure is no longer yours");

        let r = saved_run(&o.db, &ada, RunKind::Manual, "Renew the lease.", RunState::Running, 30, None);
        let lease = text(&office.track_work_tool(&r.id, &ada, "", "Lease renewal", "", &[], "").unwrap(), "work");
        let signing = text(&office.delegate(&r.id, &ada, "Bo", "Sign the lease.", Handoff::default()).unwrap(), "runId");
        finish(&o.db, &r.id, RunState::Succeeded, "Asked Bo to sign.");
        finish(&o.db, &signing, RunState::Succeeded, "The signing tool was refused.");
        let mut stopped = saved(&o.db, &signing);
        stopped.denials.push(Denial { tool: "mcp__sign__send".into(), brief: "Send for signing".into(), suggested_rule: "mcp__sign__send".into() });
        o.db.save_run(&stopped).unwrap();
        office.work_done_tool(&ada, &lease, "Renewed by hand.", false).unwrap();
        let p = stands("Lease renewal");
        assert_eq!((p.stands, p.since, p.parts[0].state), (Stands::Blocked, stopped.ended_at, PartState::Blocked), "a closed piece stays blocked on you");
        mark_done(&signing);
        let p = stands("Lease renewal");
        assert_eq!((p.stands, p.parts[0].state), (Stands::Done, PartState::Reported), "marked done, the hand-off is blocked no longer");
    }

    #[tokio::test]
    async fn a_piece_of_work_asks_you_while_a_card_or_a_flag_in_it_waits_on_you() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        let office = held_office(&o).await;
        let stands = |title: &str| office.work_list().unwrap().into_iter().find(|p| p.work.title == title).unwrap();
        let go = || Card::new("Send the March prices?", None, Some("ask:prices".into()), CardAsk::Choices { choices: vec!["Not now".into(), "Send".into()], recommended: 1, details: vec![] });

        let asking = saved_run(&o.db, &ada, RunKind::Manual, "Draft the price note.", RunState::Running, 60, None);
        text(&office.track_work_tool(&asking.id, &ada, "", "Preise für Zoë", "", &[], "").unwrap(), "work");
        finish(&o.db, &asking.id, RunState::Succeeded, "The note is ready.");
        let mut carded = saved(&o.db, &asking.id);
        carded.cards = vec![go()];
        o.db.save_run(&carded).unwrap();
        let p = stands("Preise für Zoë");
        assert_eq!((p.stands, p.since), (Stands::Asks, carded.ended_at));
        office.answer_card(&asking.id, 0, CardReply::Choice { index: 1 }).unwrap();
        assert_eq!(stands("Preise für Zoë").stands, Stands::Working, "the answer goes back and the piece moves on");

        let flagged = saved_run(&o.db, &ada, RunKind::Manual, "Tidy the files.", RunState::Running, 0, None);
        text(&office.track_work_tool(&flagged.id, &ada, "", "Supplier files", "", &[], "").unwrap(), "work");
        finish(&o.db, &flagged.id, RunState::Succeeded, "Some files are unsorted.");
        let mut f = saved(&o.db, &flagged.id);
        f.needs_you = vec!["3 imported files are not sorted yet.".into()];
        o.db.save_run(&f).unwrap();
        let p = stands("Supplier files");
        assert_eq!((p.stands, p.since), (Stands::Asks, f.ended_at), "a flag with no card asks you too");

        let closing = saved_run(&o.db, &ada, RunKind::Manual, "Wrap up the launch.", RunState::Running, 0, None);
        let launch = text(&office.track_work_tool(&closing.id, &ada, "", "Spring launch", "", &[], "").unwrap(), "work");
        finish(&o.db, &closing.id, RunState::Succeeded, "Launched.");
        let mut c = saved(&o.db, &closing.id);
        c.cards = vec![go()];
        o.db.save_run(&c).unwrap();
        office.work_done_tool(&ada, &launch, "Live.", false).unwrap();
        assert_eq!(stands("Spring launch").stands, Stands::Asks, "a closed piece still asks while its card is open");

        let checking = saved_run(&o.db, &ada, RunKind::Manual, "Watch the sign-ups.", RunState::Running, 0, None);
        text(&office.track_work_tool(&checking.id, &ada, "", "Sign-up watch", "", &[], "").unwrap(), "work");
        let check = office.check_later_tool(&checking.id, &ada, &json!({ "what": "Did sign-ups move?", "how": "Count them.", "inDays": 2 })).unwrap();
        let to_bo = text(&office.delegate(&checking.id, &ada, "Bo", "Pull the numbers.", Handoff::default()).unwrap(), "runId");
        finish(&o.db, &checking.id, RunState::Succeeded, "Set a check.");
        finish(&o.db, &to_bo, RunState::Failed, "");
        let mut limited = saved(&o.db, &to_bo);
        limited.limited = true;
        o.db.save_run(&limited).unwrap();
        let p = stands("Sign-up watch");
        let due = o.db.check(check["check"]["id"].as_str().unwrap()).unwrap().unwrap().due_at;
        assert_eq!((p.stands, p.since), (Stands::Checks, Some(due)));
        assert_eq!((p.parts[0].employee_id.as_str(), p.parts[0].state), (bo.id.as_str(), PartState::Queued));
        let mut cancelled = limited.clone();
        (cancelled.state, cancelled.limited) = (RunState::Cancelled, false);
        o.db.save_run(&cancelled).unwrap();
        assert_eq!(stands("Sign-up watch").parts[0].state, PartState::Cancelled);

        for title in ["Old menu", "Window display", "Staff rota", "Winter menu"] {
            let r = saved_run(&o.db, &ada, RunKind::Manual, "Start.", RunState::Running, 0, None);
            let id = text(&office.track_work_tool(&r.id, &ada, "", title, "", &[], "").unwrap(), "work");
            finish(&o.db, &r.id, RunState::Succeeded, "Started.");
            office.work_done_tool(&ada, &id, "Not needed after all.", true).unwrap();
        }
        let closed: Vec<(String, Stands)> = office.work_list().unwrap().into_iter().filter(|p| p.work.state != WorkState::Open).map(|p| (p.work.title, p.stands)).collect();
        let want = [("Winter menu", Stands::Dropped), ("Staff rota", Stands::Dropped), ("Window display", Stands::Dropped)];
        assert_eq!(closed, want.map(|(t, s)| (t.to_string(), s)).to_vec(), "only the three closed last");
    }

    /// The first message run `run` of `e`'s gets when it starts, with what came in for them since their last run.
    fn caught_up_note(db: &Store, e: &Employee, employees: &[Employee], run: &Run) -> String {
        let mut o = super::super::runs::opening(db, e, employees, run, &run.id, false, now()).unwrap().unwrap();
        super::super::handoffs::catch_up(db, employees, run, &mut o).unwrap();
        claude::first_message(&claude::test_snapshot(crate::fixtures::acme(), e.clone(), Some(o), false), run)
    }

    /// What `e` has been told, read or not, as each news text.
    fn told(db: &Store, e: &Employee) -> Vec<String> {
        db.news_since(&e.id, now() - chrono::Duration::days(1)).unwrap().into_iter().map(|n| n.text).collect()
    }

    #[tokio::test]
    async fn a_colleague_waiting_outside_the_chain_is_told_once_when_the_work_closes() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", None);
        let cy = employee(&o.db, "Cy", Some(&ada.id));
        let employees = vec![ada.clone(), bo.clone(), cy.clone()];
        // A conversation Pat started with Ada, where Ada promises Bo an outcome. Bo is in no hand-off of it.
        let talk = saved_run(&o.db, &ada, task("Launch"), "Run the launch checks and tell Bo when they pass.", RunState::Running, 0, None);
        let office = held_office(&o).await;
        let started = office.track_work_tool(&talk.id, &ada, "", "Launch checks", "", &["Bo"], "the launch checks passing").unwrap();
        let id = text(&started, "work");
        assert_eq!(
            text(&started, "note"),
            "Started. Hand-offs, checks and waits from this run join it by themselves. OmegaStar tells Bo when it closes, at the top of their next run; nobody is woken."
        );
        office.delegate(&talk.id, &ada, "Cy", "Run the checks.", Handoff::default()).unwrap();
        let line = text(&office.my_work_tool(&talk.id, &ada, "").unwrap(), "work");
        assert!(line.contains("Hand-offs open with Cy. Colleagues waiting: Bo."), "{line}");
        let full = text(&office.my_work_tool(&talk.id, &ada, &id).unwrap(), "work");
        assert!(full.contains("Colleagues told when it closes:\n- Bo: the launch checks passing"), "{full}");
        finish(&o.db, &talk.id, RunState::Succeeded, "Started the checks.");

        // Closed from another run, with the first conversation long over.
        let later = saved_run(&o.db, &ada, standup("s1"), "Stand-up.", RunState::Running, 0, None);
        let closed = office.work_done_tool(&ada, &id, "All checks pass.", false).unwrap();
        assert_eq!(
            closed,
            json!({ "closed": "done", "note": "Closed. OmegaStar tells Bo at the top of their next run; nobody was woken. Hand-offs, checks and waits still open in it carry on." })
        );
        assert!(o.db.active_runs_of(&bo.id).unwrap().is_empty(), "no run was started for Bo");
        let news = format!("\"Launch checks\" (work id `{id}`) is done. You were waiting on it for: the launch checks passing. What came of it: All checks pass.");
        assert_eq!(told(&o.db, &bo), vec![news.clone()]);
        assert!(told(&o.db, &ada).is_empty() && told(&o.db, &cy).is_empty(), "only the waiter is told");

        let first = saved_run(&o.db, &bo, standup("s2"), "Stand-up.", RunState::Running, 0, None);
        let note = caught_up_note(&o.db, &bo, &employees, &first);
        assert_eq!(note.matches(&news).count(), 1, "{note}");
        assert!(note.contains("News from colleagues. It needs no reply:\n- Ada, "), "{note}");
        let next = saved_run(&o.db, &bo, standup("s2-next"), "Stand-up.", RunState::Running, 0, None);
        assert!(!caught_up_note(&o.db, &bo, &employees, &next).contains(&news), "told once");
        let shown = text(&office.my_work_tool(&later.id, &ada, &id).unwrap(), "work");
        assert!(shown.contains("- Bo: the launch checks passing (told "), "{shown}");
    }

    #[tokio::test]
    async fn several_waiters_are_each_told_once_and_closing_again_tells_nobody() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        let cy = employee(&o.db, "Cy", None);
        let dee = employee(&o.db, "Dee", None);
        let run = saved_run(&o.db, &ada, RunKind::Manual, "Plan the spring menu.", RunState::Running, 0, None);
        let office = held_office(&o).await;
        let id = text(&office.track_work_tool(&run.id, &ada, "", "Spring menu", "", &["Cy", "cy"], "").unwrap(), "work");

        // Bo holds a hand-off in it, so may add a colleague from his own run.
        let to_bo = text(&office.delegate(&run.id, &ada, "Bo", "Price the new dishes.", Handoff::default()).unwrap(), "runId");
        let added = office.track_work_tool(&to_bo, &bo, &id, "", "", &["Dee", "Cy", "Ada"], "").unwrap();
        assert_eq!(
            text(&added, "note"),
            "OmegaStar tells Dee when it closes, at the top of their next run; nobody is woken. Cy was waiting on it already. Ada owns it, so is not added."
        );
        assert!(office.track_work_tool(&to_bo, &bo, &id, "Winter menu", "", &[], "").is_err(), "only its owner renames it");
        let me = office.track_work_tool(&run.id, &ada, &id, "", "", &["Ada"], "").unwrap_err();
        assert_eq!(me.message, "You cannot wait on it yourself: name the colleagues to tell when it closes.");
        let unknown = office.track_work_tool(&run.id, &ada, &id, "", "", &["Zed"], "").unwrap_err();
        assert_eq!(unknown.message, "'Zed' is not a colleague. Call colleagues() for the list.");
        let alone = office.track_work_tool(&run.id, &ada, &id, "", "", &[], "the menu").unwrap_err();
        assert_eq!(alone.message, "waitingFor goes with waiting: name the colleagues who wait.");
        let outsider = saved_run(&o.db, &cy, RunKind::Manual, "Go.", RunState::Running, 0, None);
        let refused = office.track_work_tool(&outsider.id, &cy, &id, "", "", &["Dee"], "").unwrap_err();
        assert_eq!(refused.message, NOT_YOURS);
        finish(&o.db, &outsider.id, RunState::Succeeded, "Looked.");

        let closed = office.work_done_tool(&ada, &id, "The menu is printed.", false).unwrap();
        assert_eq!(text(&closed, "note"), "Closed. OmegaStar tells Cy and Dee at the top of their next run; nobody was woken. Hand-offs, checks and waits still open in it carry on.");
        assert!(office.work_done_tool(&ada, &id, "Printed twice.", false).is_err(), "closing twice is refused");
        let news = format!("\"Spring menu\" (work id `{id}`) is done. You were waiting on it. What came of it: The menu is printed.");
        for e in [&cy, &dee] {
            assert_eq!(told(&o.db, e), vec![news.clone()], "{} told once", e.name);
            assert!(o.db.active_runs_of(&e.id).unwrap().is_empty());
        }
        assert!(told(&o.db, &ada).is_empty() && told(&o.db, &bo).is_empty());
    }

    #[tokio::test]
    async fn a_waiter_who_comes_to_own_the_work_is_not_told() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", None);
        let run = saved_run(&o.db, &ada, RunKind::Manual, "Go.", RunState::Running, 0, None);
        let office = held_office(&o).await;
        let id = text(&office.track_work_tool(&run.id, &ada, "", "Shelf count", "", &["Bo"], "").unwrap(), "work");
        office.track_work_tool(&run.id, &ada, &id, "", "Bo", &[], "").unwrap();
        let closed = office.work_done_tool(&bo, &id, "Counted.", false).unwrap();
        assert_eq!(text(&closed, "note"), "Closed. Hand-offs, checks and waits still open in it carry on.");
        assert!(told(&o.db, &bo).is_empty());
    }

    #[tokio::test]
    async fn waiters_survive_a_restart_and_are_told_once() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", None);
        let run = saved_run(&o.db, &ada, RunKind::Manual, "Go.", RunState::Running, 0, None);
        let office = held_office(&o).await;
        let id = text(&office.track_work_tool(&run.id, &ada, "", "Android store listing", "", &["Bo"], "the listing going live").unwrap(), "work");
        drop(office);

        let office = open_office(&o.dir).await;
        office.work_done_tool(&ada, &id, "The listing is live.", false).unwrap();
        drop(office);
        let office = open_office(&o.dir).await;
        assert!(office.work_done_tool(&ada, &id, "Live.", false).is_err());
        let again = office.track_work_tool(&run.id, &ada, &id, "", "", &["Bo"], "").unwrap();
        assert_eq!(text(&again, "note"), "Bo was waiting on it already.");
        let disk = Store::open(&o.dir.join("office.db")).unwrap();
        assert_eq!(
            told(&disk, &bo),
            vec![format!("\"Android store listing\" (work id `{id}`) is done. You were waiting on it for: the listing going live. What came of it: The listing is live.")]
        );
        assert!(disk.waiters(std::slice::from_ref(&id)).unwrap()[0].delivered_at.is_some(), "marked told on disk");
    }

    #[tokio::test]
    async fn dropped_work_tells_its_waiters_it_was_dropped() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", None);
        let run = saved_run(&o.db, &ada, RunKind::Manual, "Go.", RunState::Running, 0, None);
        let office = held_office(&o).await;
        let note = format!("le menu d'été prêt, {}", "é".repeat(WAITING_FOR_CHARS));
        assert!(office.track_work_tool(&run.id, &ada, "", "Café menu", "", &["Bo"], &note).is_err(), "counted in characters");
        let note: String = note.chars().take(WAITING_FOR_CHARS).collect();
        let id = text(&office.track_work_tool(&run.id, &ada, "", "Café menu", "", &["Bo"], &note).unwrap(), "work");
        office.work_done_tool(&ada, &id, "Abandonné: le fournisseur a fermé.", true).unwrap();
        assert_eq!(
            told(&o.db, &bo),
            vec![format!("\"Café menu\" (work id `{id}`) was dropped. You were waiting on it for: {note}. What came of it: Abandonné: le fournisseur a fermé.")]
        );
    }

    #[tokio::test]
    async fn a_waiter_added_after_the_work_closed_is_told_at_once() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", None);
        let run = saved_run(&o.db, &ada, RunKind::Manual, "Go.", RunState::Running, 0, None);
        let office = held_office(&o).await;
        let id = text(&office.track_work_tool(&run.id, &ada, "", "Shelf count", "", &[], "").unwrap(), "work");
        office.work_done_tool(&ada, &id, "Counted: 40 shelves.", false).unwrap();
        assert!(told(&o.db, &bo).is_empty());
        let later = office.track_work_tool(&run.id, &ada, &id, "", "", &["Bo"], "").unwrap();
        assert_eq!(text(&later, "note"), "It closed already, so OmegaStar tells Bo at the top of their next run; nobody was woken.");
        let news = vec![format!("\"Shelf count\" (work id `{id}`) is done. You were waiting on it. What came of it: Counted: 40 shelves.")];
        assert_eq!(told(&o.db, &bo), news);
        office.track_work_tool(&run.id, &ada, &id, "", "", &["Bo"], "").unwrap();
        assert_eq!(told(&o.db, &bo), news, "once");
        assert!(o.db.active_runs_of(&bo.id).unwrap().is_empty());
        assert!(office.track_work_tool(&run.id, &ada, &id, "Shelves", "", &[], "").is_err(), "a closed piece is not renamed");
    }

    #[tokio::test]
    async fn letting_go_of_its_owner_drops_the_work_and_tells_its_waiters_once() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", None);
        let cy = employee(&o.db, "Cy", Some(&ada.id));
        let run = saved_run(&o.db, &ada, RunKind::Manual, "Go.", RunState::Running, 0, None);
        let office = held_office(&o).await;
        let id = text(&office.track_work_tool(&run.id, &ada, "", "Price list", "", &["Bo"], "the new prices").unwrap(), "work");
        let to_cy = text(&office.delegate(&run.id, &ada, "Cy", "Check the prices.", Handoff::default()).unwrap(), "runId");

        office.let_go(&ada.id).unwrap();
        let news = vec![format!(
            "\"Price list\" (work id `{id}`) was dropped. You were waiting on it for: the new prices. What came of it: Its owner left the office."
        )];
        assert_eq!(told(&o.db, &bo), news);
        assert_eq!(o.db.work(&id).unwrap().unwrap().state, WorkState::Dropped);
        assert!(o.db.open_work_of(&ada.id).unwrap().is_empty());
        assert_eq!(text(&office.my_work_tool(&to_cy, &cy, "").unwrap(), "work"), "You have no work in hand. Start a piece with track_work(title).");
        assert!(o.db.active_runs_of(&bo.id).unwrap().is_empty(), "nobody is woken");
        assert!(told(&o.db, &cy).is_empty());
        assert!(office.work_done_tool(&ada, &id, "Done after all.", false).is_err(), "closed once");
        assert_eq!(told(&o.db, &bo), news, "told once");
    }

    #[tokio::test]
    async fn the_full_view_says_which_waiters_were_never_told() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", None);
        let cy = employee(&o.db, "Cy", None);
        let dee = employee(&o.db, "Dee", None);
        let run = saved_run(&o.db, &ada, RunKind::Manual, "Go.", RunState::Running, 0, None);
        let office = held_office(&o).await;
        let id = text(&office.track_work_tool(&run.id, &ada, "", "Shelf count", "", &["Bo", "Cy", "Dee"], "the count").unwrap(), "work");
        office.track_work_tool(&run.id, &ada, &id, "", "Bo", &[], "").unwrap();
        office.let_go(&cy.id).unwrap();
        office.work_done_tool(&bo, &id, "Counted.", false).unwrap();

        let bo_run = saved_run(&o.db, &bo, RunKind::Manual, "Go.", RunState::Running, 0, None);
        let full = text(&office.my_work_tool(&bo_run.id, &bo, &id).unwrap(), "work");
        assert!(full.contains("Bo: the count (not told: came to own it)"), "{full}");
        assert!(full.contains("A former colleague: the count (not told: left the office)"), "{full}");
        assert!(full.contains("Dee: the count (told "), "{full}");
        assert_eq!(told(&o.db, &dee).len(), 1);
        assert!(told(&o.db, &bo).is_empty() && told(&o.db, &cy).is_empty());
    }

    #[tokio::test]
    async fn waiting_given_as_one_string_with_commas_names_each_colleague() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        employee(&o.db, "Bo", None);
        employee(&o.db, "Zoë", None);
        let run = saved_run(&o.db, &ada, RunKind::Manual, "Go.", RunState::Running, 0, None);
        let office = held_office(&o).await;
        let started = office.track_work_tool(&run.id, &ada, "", "Shelf count", "", &[" Bo, Zoë ,, "], "").unwrap();
        assert_eq!(text(&started, "note"), "Started. Hand-offs, checks and waits from this run join it by themselves. OmegaStar tells Bo and Zoë when it closes, at the top of their next run; nobody is woken.");
        let id = text(&started, "work");
        let unknown = office.track_work_tool(&run.id, &ada, &id, "", "", &["Bo, Zed"], "").unwrap_err();
        assert_eq!(unknown.message, "'Zed' is not a colleague. Call colleagues() for the list.");
        let me = office.track_work_tool(&run.id, &ada, &id, "", "", &["Bo, Ada"], "").unwrap_err();
        assert_eq!(me.message, "You cannot wait on it yourself: name the colleagues to tell when it closes.");
    }

    #[tokio::test]
    async fn a_note_ending_in_a_question_or_an_exclamation_gets_no_extra_dot() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", None);
        let cy = employee(&o.db, "Cy", None);
        let dee = employee(&o.db, "Dee", None);
        let run = saved_run(&o.db, &ada, RunKind::Manual, "Go.", RunState::Running, 0, None);
        let office = held_office(&o).await;
        let id = text(&office.track_work_tool(&run.id, &ada, "", "Launch", "", &["Bo"], "is it live?").unwrap(), "work");
        office.track_work_tool(&run.id, &ada, &id, "", "", &["Cy"], "¡ya está listo!").unwrap();
        office.track_work_tool(&run.id, &ada, &id, "", "", &["Dee"], "the launch.").unwrap();
        office.work_done_tool(&ada, &id, "Live.", false).unwrap();
        let said = |e: &Employee| told(&o.db, e).remove(0);
        assert!(said(&bo).contains("You were waiting on it for: is it live? What came of it"), "{}", said(&bo));
        assert!(said(&cy).contains("You were waiting on it for: ¡ya está listo! What came of it"), "{}", said(&cy));
        assert!(said(&dee).contains("You were waiting on it for: the launch. What came of it"), "{}", said(&dee));
    }

    #[tokio::test]
    async fn adding_a_waiter_while_the_owner_closes_the_work_tells_them_once() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", None);
        let run = saved_run(&o.db, &ada, RunKind::Manual, "Go.", RunState::Running, 0, None);
        let office = held_office(&o).await;
        let id = text(&office.track_work_tool(&run.id, &ada, "", "Shelf count", "", &[], "").unwrap(), "work");
        let start = std::sync::Arc::new(std::sync::Barrier::new(3));
        let adders: Vec<_> = (0..2)
            .map(|_| {
                let (office, start, ada, run, id) = (office.clone(), start.clone(), ada.clone(), run.id.clone(), id.clone());
                std::thread::spawn(move || {
                    start.wait();
                    office.track_work_tool(&run, &ada, &id, "", "", &["Bo"], "the count").unwrap();
                })
            })
            .collect();
        let closer = {
            let (office, start, ada, id) = (office.clone(), start.clone(), ada.clone(), id.clone());
            std::thread::spawn(move || {
                start.wait();
                office.work_done_tool(&ada, &id, "Counted.", false).unwrap();
            })
        };
        for t in adders.into_iter().chain([closer]) {
            t.join().unwrap();
        }
        assert_eq!(told(&o.db, &bo), vec![format!("\"Shelf count\" (work id `{id}`) is done. You were waiting on it for: the count. What came of it: Counted.")]);
        assert_eq!(o.db.waiters(std::slice::from_ref(&id)).unwrap().len(), 1);
    }

    #[tokio::test]
    async fn an_office_saved_before_waiters_opens_and_its_work_takes_them() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", None);
        let run = saved_run(&o.db, &ada, RunKind::Manual, "Go.", RunState::Running, 0, None);
        let old = Work {
            id: "w-old".into(),
            title: "Spring menu".into(),
            owner: ada.id.clone(),
            state: WorkState::Open,
            created_at: now(),
            run_id: run.id.clone(),
            closed_at: None,
            result: None,
        };
        o.db.save_work(&old).unwrap();
        rusqlite::Connection::open(o.dir.join("office.db")).unwrap().execute_batch("DROP TABLE waiters").unwrap();
        let office = held_office(&o).await;
        let full = text(&office.my_work_tool(&run.id, &ada, "w-old").unwrap(), "work");
        assert!(!full.contains("Colleagues told"), "{full}");
        office.track_work_tool(&run.id, &ada, "w-old", "", "", &["Bo"], "").unwrap();
        office.work_done_tool(&ada, "w-old", "Printed.", false).unwrap();
        assert_eq!(told(&o.db, &bo), vec!["\"Spring menu\" (work id `w-old`) is done. You were waiting on it. What came of it: Printed.".to_string()]);
    }
}
