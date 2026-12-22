//! The line a conversation you started gets when a piece of work that began there is closed or breaks in another run, or
//! stands still: news on its newest finished turn, written from the piece itself, so nothing rests on an employee
//! remembering to say it.

use super::*;

/// Most characters under a line, as `notify` allows an employee.
const WHY_CHARS: usize = 140;

/// How long a piece of work goes without a move before its conversation hears it stands still.
const STILL_AFTER: chrono::Duration = chrono::Duration::hours(24);
/// How long after its last move that is still worth saying, so a first start or a long sleep brings no pile of old ones.
const STILL_UNTIL: chrono::Duration = chrono::Duration::hours(48);

/// A line put in a conversation, to show once the write that holds it is saved (`Office::show_lines`).
pub(super) struct Line {
    /// The runs it changed.
    changed: Vec<Run>,
    /// The conversation's first message.
    root: String,
    message: String,
    why: String,
}

/// What lines about piece of work `id` are keyed by, so a newer one takes an unseen one's place.
fn key(id: &str) -> String {
    format!("work:{id}")
}

/// Whether `c` is a line OmegaStar put on a conversation.
fn is_line(c: &Card) -> bool {
    c.key.as_deref().is_some_and(|k| k.starts_with("work:"))
}

/// The conversation you started that `work` began in, by its first message. None for work a routine or a colleague's
/// ask began.
fn began_in(db: &Store, work: &Work) -> Result<Option<String>> {
    let start = db.run(&work.run_id)?;
    Ok(start.map(|s| conversation_of(db, &s.run)).transpose()?.flatten())
}

/// The lines the end of `run` puts in the conversations that asked for what it closed or broke in, saved inside the
/// transaction that saves `run`: a run ends once, so each is written once, and a crash keeps both or neither. A line
/// that cannot be written is logged and never costs the run its save.
pub(super) fn at_end(db: &Store, run: &Run, at: Ts) -> Vec<Line> {
    if !run.state.is_finished() {
        return vec![];
    }
    db.tx(|| {
        let mut lines = closed_by(db, run, at)?;
        lines.extend(broken_by(db, run, at)?);
        Ok(lines)
    })
    .unwrap_or_else(|e| {
        log!("run {}: telling the conversation its work began in failed: {e}", run.id);
        vec![]
    })
}

/// A line for each piece `run` closed that began in another conversation, unless `run` told you of it itself.
fn closed_by(db: &Store, run: &Run, at: Ts) -> Result<Vec<Line>> {
    let mut lines = vec![];
    for work in db.work_closed_in(&run.id)? {
        let Some(root) = began_in(db, &work)? else { continue };
        if conversation_of(db, run)?.as_deref() == Some(root.as_str()) || told_you(run, &work) {
            continue;
        }
        let how = if work.state == WorkState::Dropped { "Dropped" } else { "Done" };
        let why = cut(&threads::unmark(work.result.as_deref().unwrap_or("")), WHY_CHARS);
        lines.push(say(db, root, &work, how, why, at)?);
    }
    Ok(lines)
}

/// Whether `run`, a run in `work`, raised news of its own that you have or had in front of you. A card that asks you for
/// something does not say the work is closed, and news from a run outside `work` may be about anything.
fn told_you(run: &Run, work: &Work) -> bool {
    let shown = |c: &Card| c.answer.as_ref().is_none_or(|a| !matches!(a.how, AnswerHow::Withdrawn | AnswerHow::Replaced));
    run.work.as_deref() == Some(work.id.as_str()) && run.cards.iter().any(|c| c.ask == CardAsk::News && shown(c))
}

/// The line when `run` broke in an open piece that began in another conversation and nobody else hears of it.
fn broken_by(db: &Store, run: &Run, at: Ts) -> Result<Option<Line>> {
    if !threads::broke(run) || run.limited || !unheard(db, run)? {
        return Ok(None);
    }
    let work = run.work.as_deref().map(|id| db.work(id)).transpose()?.flatten();
    let Some(mut work) = work.filter(|w| w.state == WorkState::Open) else { return Ok(None) };
    let Some(root) = began_in(db, &work)? else { return Ok(None) };
    if conversation_of(db, run)?.as_deref() == Some(root.as_str()) {
        return Ok(None);
    }
    work.still_told = Some(at);
    db.save_work(&work)?;
    let why = format!("{} was on it, but {}. Reply here to start it again.", handoffs::colleague_name(db, &run.employee_id)?, runs::what_broke(run));
    say(db, root, &work, "Stopped", why, at).map(Some)
}

/// Whether nothing makes up for broken `run`: no later run does the same again (a routine's next slot, an answer
/// delivered again) and nobody is told of it (whoever handed the work over, or you, in the thread you typed in).
fn unheard(db: &Store, run: &Run) -> Result<bool> {
    let once = match &run.kind {
        RunKind::Answered { .. } => run.redelivered >= handoffs::REDELIVERIES,
        RunKind::Manual | RunKind::FollowUp { .. } | RunKind::HireDecided { .. } | RunKind::Unanswered { .. } | RunKind::Reply { card: true, .. } => true,
        // A check or wait runs once for each date it is set for.
        kind => kind.check_id().is_some(),
    };
    if !once {
        return Ok(false);
    }
    // Its hand-off's follow-up says it, unless the check it ran is still open (`handoffs::follow_up`).
    let check = run.check_id().map(|id| db.check(id)).transpose()?.flatten();
    Ok(check.is_some_and(|c| c.state == CheckState::Open) || handoffs::handed_origin(db, run)?.is_none())
}

/// A line for each open piece that began in a conversation and last moved between STILL_UNTIL and STILL_AFTER before
/// `at`, with nothing on its way in it. Once for each time it stops moving.
fn stood_still(db: &Store, at: Ts) -> Result<Vec<Line>> {
    let (since, before) = (at - STILL_UNTIL, at - STILL_AFTER);
    let mut lines = vec![];
    for mut work in db.quiet_work(since, before)? {
        let Some(root) = began_in(db, &work)? else { continue };
        let runs = db.runs_in_work(std::slice::from_ref(&work.id))?;
        let checks = db.open_checks_in_work(std::slice::from_ref(&work.id))?;
        let moved = work::last_moved(&work, runs.iter(), checks.iter());
        if moved < since || moved > before || work.still_told.is_some_and(|t| t >= moved) || waits(db, &root, &runs, &checks, at)? {
            continue;
        }
        work.still_told = Some(at);
        db.save_work(&work)?;
        lines.push(say(db, root, &work, "Not moving", "Nothing has happened on it for a day. Reply here to get it going.".into(), at)?);
    }
    Ok(lines)
}

/// Whether a piece of work with these `runs` and open `checks` waits on something that will move it: a turn of its
/// conversation `root` under way, a check or wait still to come, a card you have not settled, or a person's answer.
fn waits(db: &Store, root: &str, runs: &[Run], checks: &[Check], at: Ts) -> Result<bool> {
    let thread = Office::thread_in(db, root)?;
    if std::iter::once(&thread.root).chain(&thread.replies).any(|r| !r.state.is_finished()) {
        return Ok(true);
    }
    // One past its date whose run was made has had its turn.
    let due = db.checks_to_run(at)?;
    if checks.iter().any(|c| c.due_at > at || due.iter().any(|d| d.id == c.id)) {
        return Ok(true);
    }
    if runs.iter().flat_map(|r| &r.cards).any(|c| c.is_open() || c.put_off()) {
        return Ok(true);
    }
    let asked = db.requests(&RequestFilter { person_id: None, employee_id: None, state: Some(RequestState::Open) })?;
    Ok(asked.iter().any(|q| runs.iter().any(|r| q.run_id.as_deref() == Some(r.id.as_str()))))
}

/// Puts "`how`: title" about `work`, with `why` under it, on the newest finished turn of conversation `root`, and brings
/// the conversation back to the Inbox. An unseen line about the same piece gives way to it. While the first message is
/// still being worked on, that run holds the line and its end keeps it (`keep`).
fn say(db: &Store, root: String, work: &Work, how: &str, why: String, at: Ts) -> Result<Line> {
    let thread = Office::thread_in(db, &root)?;
    let mut turns: Vec<Run> = std::iter::once(thread.root).chain(thread.replies).collect();
    let on = turns.iter().rposition(|r| r.state.is_finished()).unwrap_or(0);
    let message = format!("{how}: {}", work.title);
    let card = Card { said_at: Some(at), ..Card::new(&message, Some(why.clone()), Some(key(&work.id)), CardAsk::News) };
    let mut changed = vec![];
    for (i, r) in turns.iter_mut().enumerate() {
        let before = r.clone();
        for c in r.cards.iter_mut().filter(|c| c.pending() && c.key == card.key) {
            r.needs_you.retain(|m| *m != c.message);
            c.answer = Some(CardAnswer { at, how: AnswerHow::Replaced, text: message.clone(), held: false });
        }
        if i == on {
            r.cards.push(card.clone());
            r.needs_you.push(message.clone());
        }
        if i == on || i == 0 {
            r.archived_at = None;
        }
        if *r != before {
            db.save_run(r)?;
            changed.push(r.clone());
        }
    }
    Ok(Line { changed, root, message, why })
}

/// Gives `run`, about to be saved over its stored copy, the lines put on that copy while it worked.
pub(super) fn keep(db: &Store, run: &mut Run) {
    let Ok(Some(stored)) = db.run(&run.id) else { return };
    for c in stored.run.cards.into_iter().filter(is_line) {
        if run.cards.iter().any(|x| x.key == c.key && x.message == c.message) {
            continue;
        }
        if c.pending() {
            run.needs_you.push(c.message.clone());
        }
        run.cards.push(c);
    }
}

/// `text` in at most `max` characters: the whole sentences that fit, else cut at a word. Pure.
fn cut(text: &str, max: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= max {
        return text.to_string();
    }
    let head: Vec<char> = text.chars().take(max + 1).collect();
    let ends = |i: usize| matches!(head[i], '。' | '！' | '？') || (matches!(head[i], '.' | '!' | '?') && head.get(i + 1) == Some(&' '));
    if let Some(i) = (0..max).rev().find(|&i| ends(i)) {
        return head[..=i].iter().collect();
    }
    let word = (1..max).rev().find(|&i| head[i] == ' ').unwrap_or(max - 1);
    let kept: String = head[..word].iter().collect();
    format!("{}…", kept.trim_end_matches([' ', ',', ';', ':']))
}

impl Office {
    /// Says in its conversation, once, that a piece of work stands still (`stood_still`). Not while you paused the
    /// office: then nothing is meant to move.
    pub(super) fn say_what_stands_still(&self, at: Ts) -> Result<()> {
        let lines = {
            let db = self.db();
            if db.settings()?.is_some_and(|s| s.paused) {
                return Ok(());
            }
            db.tx(|| stood_still(&db, at))?
        };
        self.show_lines(lines);
        Ok(())
    }

    /// Shows lines just saved: their runs on every screen, and a desktop notification for each unless you are in that
    /// conversation now, where it shows anyway.
    pub(super) fn show_lines(&self, lines: Vec<Line>) {
        for l in lines {
            for r in &l.changed {
                self.sink().run_updated(r);
            }
            if !self.in_live_conversation(&l.root, now()).unwrap_or(false) {
                self.sink().notify(&l.message, &l.why);
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::fixtures::{saved_run, task, Told};
    use crate::office::fixtures::{employee, office, saved, standup, Office0};
    use std::os::unix::fs::PermissionsExt;

    /// The office on `o`'s store with a Claude Code that waits for `go`, then prints `answer`, and what it tells your
    /// desktop.
    async fn opened(o: &Office0) -> (Office, Arc<Told>) {
        let claude = o.dir.join("claude");
        let script = "#!/bin/sh\nd=\"$(dirname \"$0\")\"\ni=0\nwhile [ ! -f \"$d/go\" ] && [ $i -lt 600 ]; do sleep 0.05; i=$((i+1)); done\ncat \"$d/answer\"\n";
        fs::write(&claude, script).unwrap();
        fs::set_permissions(&claude, fs::Permissions::from_mode(0o755)).unwrap();
        let settings = AppSettings { claude_path: Some(claude.display().to_string()), ..o.db.settings().unwrap().unwrap_or_default() };
        o.db.set_settings(&settings).unwrap();
        let told = Arc::new(Told::default());
        let office = Office::open(o.dir.clone(), told.clone(), Build::new("0.0.0".into())).await.unwrap();
        *lock(&office.0.account) = Some((now(), None));
        for e in o.db.employees().unwrap() {
            own_skills::scaffold_role_skill(&office.skills_dir(&e.id), &e, &[]).unwrap();
        }
        (office, told)
    }

    /// How a run's Claude Code ends: well, or broken with `error`.
    fn result(error: Option<&str>) -> String {
        json!({ "type": "result", "subtype": "success", "is_error": error.is_some(), "num_turns": 1, "duration_ms": 900, "result": error.unwrap_or("Done.") }).to_string()
    }

    /// Waits until run `id` is in a state `is` accepts.
    async fn until(office: &Office, id: &str, is: impl Fn(RunState) -> bool) {
        for _ in 0..600 {
            if is(office.run(id).unwrap().state) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let run = office.run(id).unwrap();
        panic!("run {id} is still {:?}: {:?}", run.state, run.error);
    }

    /// Queues a run of `e`'s, does `during` while it works, then lets it end as `answer` says, and gives it back.
    async fn works(office: &Office, dir: &Path, e: &Employee, kind: RunKind, work: Option<&str>, answer: &str, during: impl FnOnce(&Run)) -> Run {
        let _ = fs::remove_file(dir.join("go"));
        fs::write(dir.join("answer"), answer).unwrap();
        let mut run = Run::new(&e.id, kind, "Go on.".into(), now());
        run.work = work.map(String::from);
        assert!(office.db().insert_run(&run, &run.id).unwrap());
        office.pump();
        until(office, &run.id, |s| s == RunState::Running).await;
        during(&run);
        fs::write(dir.join("go"), "").unwrap();
        until(office, &run.id, |s| s != RunState::Running).await;
        // Its end tells the desktop just after it saves the run.
        tokio::time::sleep(Duration::from_millis(100)).await;
        office.run(&run.id).unwrap()
    }

    /// A conversation you started with `e` two days ago, in the Archive.
    fn asked(db: &Store, e: &Employee) -> Run {
        let mut root = saved_run(db, e, task("The listing"), "Get the Android listing live.", RunState::Succeeded, 2880, None);
        root.archived_at = Some(now());
        db.save_run(&root).unwrap();
        root
    }

    /// The piece of work "Android store listing", begun in run `run` of `e`'s.
    fn begun(office: &Office, run: &Run, e: &Employee) -> String {
        office.track_work_tool(&run.id, e, "", "Android store listing", "", &[], "").unwrap()["work"].as_str().unwrap().to_string()
    }

    /// The lines on run `id`: each with what it says, and whether you have still to see it.
    fn lines(db: &Store, id: &str) -> Vec<(String, String, bool)> {
        saved(db, id).cards.iter().filter(|c| is_line(c)).map(|c| (c.message.clone(), c.why.clone().unwrap(), c.pending())).collect()
    }

    /// One unseen line.
    fn line(message: &str, why: &str) -> Vec<(String, String, bool)> {
        vec![(message.into(), why.into(), true)]
    }

    #[tokio::test]
    async fn work_closed_in_a_routine_says_so_once_in_the_conversation_that_asked_for_it() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let root = asked(&o.db, &ada);
        let reply = RunKind::Reply { to_run_id: root.id.clone(), label: "The listing".into(), task: true, card: false };
        let turn = saved_run(&o.db, &ada, reply, "And the price?", RunState::Succeeded, 2000, Some(&root.id));
        let (office, told) = opened(&o).await;
        let id = begun(&office, &root, &ada);

        let ran = works(&office, &o.dir, &ada, standup("s1"), None, &result(None), |run| {
            office.work_done_tool(&run.id, &ada, &id, "The `listing` is live. It has five screenshots.", false).unwrap();
            assert!(lines(&o.db, &turn.id).is_empty(), "not before the run that closed it ends");
        })
        .await;

        assert_eq!((ran.state, ran.error), (RunState::Succeeded, None));
        assert_eq!(lines(&o.db, &turn.id), line("Done: Android store listing", "The listing is live. It has five screenshots."), "on the newest finished turn");
        assert!(lines(&o.db, &root.id).is_empty() && lines(&o.db, &ran.id).is_empty());
        assert_eq!(saved(&o.db, &root.id).archived_at, None, "the conversation is back in the Inbox");
        assert_eq!(saved(&o.db, &turn.id).needs_you, vec!["Done: Android store listing".to_string()]);
        assert_eq!(*lock(&told.0), vec!["The listing is live. It has five screenshots.".to_string()]);

        drop(office);
        let (_office, told) = opened(&o).await;
        assert_eq!(lines(&o.db, &turn.id).len(), 1, "a restart does not say it again");
        assert!(lock(&told.0).is_empty());
    }

    #[tokio::test]
    async fn work_closed_in_its_own_conversation_or_begun_by_a_routine_gets_no_line() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let root = asked(&o.db, &ada);
        let routine = saved_run(&o.db, &ada, standup("s1"), "Stand-up.", RunState::Succeeded, 2000, None);
        let (office, told) = opened(&o).await;
        let (here, routines) = (begun(&office, &root, &ada), begun(&office, &routine, &ada));

        let reply = RunKind::Reply { to_run_id: root.id.clone(), label: "The listing".into(), task: true, card: false };
        let turn = works(&office, &o.dir, &ada, reply, None, &result(None), |run| {
            office.work_done_tool(&run.id, &ada, &here, "It is live.", false).unwrap();
        })
        .await;
        let sweep = works(&office, &o.dir, &ada, standup("s2"), None, &result(None), |run| {
            office.work_done_tool(&run.id, &ada, &routines, "Swept.", false).unwrap();
        })
        .await;

        for id in [&root.id, &turn.id, &routine.id, &sweep.id] {
            assert!(lines(&o.db, id).is_empty());
        }
        assert!(lock(&told.0).is_empty());
    }

    #[tokio::test]
    async fn a_colleague_who_came_to_own_it_drops_it_and_the_conversation_hears_why() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", None);
        let root = asked(&o.db, &ada);
        let (office, _) = opened(&o).await;
        let id = begun(&office, &root, &ada);
        office.track_work_tool(&root.id, &ada, &id, "", "Bo", &[], "").unwrap();

        let asks = RunKind::Asked { parent_run_id: root.id.clone(), asked_by: ada.id.clone(), task: true };
        works(&office, &o.dir, &bo, asks, Some(&id), &result(None), |run| {
            office.work_done_tool(&run.id, &bo, &id, &format!("Abandonné: le café a fermé. {}", "é".repeat(200)), true).unwrap();
        })
        .await;

        assert_eq!(lines(&o.db, &root.id), line("Dropped: Android store listing", "Abandonné: le café a fermé."));
    }

    #[tokio::test]
    async fn a_run_that_told_you_itself_leaves_nothing_to_add() {
        for card_first in [true, false] {
            let o = office();
            let ada = employee(&o.db, "Ada", None);
            let root = asked(&o.db, &ada);
            let (office, _) = opened(&o).await;
            let id = begun(&office, &root, &ada);

            works(&office, &o.dir, &ada, standup("s1"), Some(&id), &result(None), |run| {
                let news = || office.ask_card(&run.id, &ada, Card::new("The listing is live", None, Some("ask:listing".into()), CardAsk::News), false).unwrap();
                if card_first {
                    news();
                }
                office.work_done_tool(&run.id, &ada, &id, "The listing is live.", false).unwrap();
                if !card_first {
                    news();
                }
            })
            .await;
            assert!(lines(&o.db, &root.id).is_empty(), "card first: {card_first}");
        }
    }

    #[tokio::test]
    async fn a_card_that_asks_you_for_something_does_not_count_as_telling_you() {
        for case in ["a chore", "a question"] {
            let o = office();
            let ada = employee(&o.db, "Ada", None);
            let root = asked(&o.db, &ada);
            let (office, _) = opened(&o).await;
            let id = begun(&office, &root, &ada);

            works(&office, &o.dir, &ada, standup("s1"), Some(&id), &result(None), |run| {
                if case == "a chore" {
                    office.raise_chrome_chore(&run.id, "It could not open the page.").unwrap();
                } else {
                    office.ask_card(&run.id, &ada, Card::new("Which plan is the studio on?", None, Some("ask:plan".into()), CardAsk::Question), false).unwrap();
                }
                office.work_done_tool(&run.id, &ada, &id, "The listing is live.", false).unwrap();
            })
            .await;
            assert_eq!(lines(&o.db, &root.id), line("Done: Android store listing", "The listing is live."), "{case}");
        }
    }

    #[tokio::test]
    async fn a_line_on_a_turn_days_old_brings_its_conversation_up_as_new() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let root = asked(&o.db, &ada);
        let (office, _) = opened(&o).await;
        let id = begun(&office, &root, &ada);
        let before = now();

        works(&office, &o.dir, &ada, standup("s1"), None, &result(None), |run| {
            office.work_done_tool(&run.id, &ada, &id, "It is live.", false).unwrap();
        })
        .await;
        let root = saved(&o.db, &root.id);
        assert!(root.ended_at.unwrap() < before);
        assert!(threads::activity_at(&root, &[]) >= before);
        assert_eq!(root.cards[0].said_at, Some(threads::activity_at(&root, &[])));
    }

    #[tokio::test]
    async fn in_a_conversation_you_are_in_the_line_shows_with_no_desktop_notification() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let mut root = asked(&o.db, &ada);
        root.replied_at = Some(now());
        o.db.save_run(&root).unwrap();
        let (office, told) = opened(&o).await;
        let id = begun(&office, &root, &ada);

        works(&office, &o.dir, &ada, standup("s1"), None, &result(None), |run| {
            office.work_done_tool(&run.id, &ada, &id, "It is live.", false).unwrap();
        })
        .await;
        assert_eq!(lines(&o.db, &root.id), line("Done: Android store listing", "It is live."));
        assert!(lock(&told.0).is_empty());
    }

    #[tokio::test]
    async fn a_first_message_still_being_worked_on_keeps_the_line_through_its_end() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", None);
        let (office, _) = opened(&o).await;
        fs::write(o.dir.join("answer"), result(None)).unwrap();
        let root = Run::new(&ada.id, task("The listing"), "Get the listing live.".into(), now());
        assert!(o.db.insert_run(&root, &root.id).unwrap());
        office.pump();
        until(&office, &root.id, |s| s == RunState::Running).await;
        let id = begun(&office, &root, &ada);
        office.track_work_tool(&root.id, &ada, &id, "", "Bo", &[], "").unwrap();
        let mut closing = saved_run(&o.db, &bo, standup("s1"), "Stand-up.", RunState::Running, 0, None);
        office.work_done_tool(&closing.id, &bo, &id, "It is live.", false).unwrap();
        (closing.state, closing.ended_at) = (RunState::Succeeded, Some(now()));
        o.db.tx(|| {
            o.db.save_run(&closing)?;
            Ok(at_end(&o.db, &closing, now()))
        })
        .unwrap();
        assert_eq!(saved(&o.db, &root.id).state, RunState::Running);

        fs::write(o.dir.join("go"), "").unwrap();
        until(&office, &root.id, |s| s == RunState::Succeeded).await;
        assert_eq!(lines(&o.db, &root.id), line("Done: Android store listing", "It is live."));
        assert_eq!(saved(&o.db, &root.id).needs_you, vec!["Done: Android store listing".to_string()]);
    }

    #[tokio::test]
    async fn work_closed_just_before_omegastar_stopped_is_said_once_when_it_starts_again() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let (finished, cut_off) = (asked(&o.db, &ada), asked(&o.db, &ada));
        let closing: Vec<Run> = (0..2).map(|i| saved_run(&o.db, &ada, standup(&format!("s{i}")), "Stand-up.", RunState::Running, 1, None)).collect();
        // Opening settles what was running, so both go back to work once the pieces are begun.
        let (office, _) = opened(&o).await;
        let works = [begun(&office, &finished, &ada), begun(&office, &cut_off, &ada)];
        for (run, id) in closing.iter().zip(&works) {
            o.db.save_run(run).unwrap();
            office.work_done_tool(&run.id, &ada, id, "It is live.", false).unwrap();
        }
        drop(office);
        // The first had its answer when OmegaStar stopped, the second carries on.
        let dir = o.dir.join("runs").join(&closing[0].id);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(TRANSCRIPT), result(None) + "\n").unwrap();
        let _ = fs::remove_file(o.dir.join("go"));
        fs::write(o.dir.join("answer"), result(None)).unwrap();

        let (office, told) = opened(&o).await;
        assert_eq!(lines(&o.db, &finished.id), line("Done: Android store listing", "It is live."));
        assert!(lines(&o.db, &cut_off.id).is_empty(), "its run is not over");
        fs::write(o.dir.join("go"), "").unwrap();
        office.pump();
        until(&office, &closing[1].id, |s| s == RunState::Succeeded).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(lines(&o.db, &cut_off.id), line("Done: Android store listing", "It is live."));
        assert_eq!(lock(&told.0).len(), 2);
    }

    /// Sets `e` a check on piece `id`, five days out, from run `run`, and gives back the kind of the run it makes.
    fn check_set(office: &Office, run: &Run, e: &Employee, id: &str) -> RunKind {
        office.check_later_tool(&run.id, e, &json!({ "what": "Is it live?", "how": "Open the store.", "inDays": 5, "work": id })).unwrap();
        let check = office.db().open_checks_in_work(&[id.to_string()]).unwrap().remove(0);
        standup(&format!("check:{}", check.id))
    }

    #[tokio::test]
    async fn a_check_that_breaks_says_what_stopped_and_what_comes_of_it_later_takes_its_place() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let root = asked(&o.db, &ada);
        let (office, told) = opened(&o).await;
        let id = begun(&office, &root, &ada);
        let check = check_set(&office, &root, &ada, &id);

        works(&office, &o.dir, &ada, check, Some(&id), &result(Some("ENOSPC: No space left on device, write")), |_| ()).await;
        let why = "Ada was on it, but the disk is full. Reply here to start it again.";
        assert_eq!(lines(&o.db, &root.id), line("Stopped: Android store listing", why));
        assert_eq!(saved(&o.db, &root.id).archived_at, None);
        assert_eq!(*lock(&told.0), vec![why.to_string()]);

        works(&office, &o.dir, &ada, standup("s1"), None, &result(None), |run| {
            office.work_done_tool(&run.id, &ada, &id, "It is live.", false).unwrap();
        })
        .await;
        let said = [("Stopped: Android store listing".to_string(), why.to_string(), false), ("Done: Android store listing".to_string(), "It is live.".to_string(), true)];
        assert_eq!(lines(&o.db, &root.id), said);
        assert_eq!(saved(&o.db, &root.id).needs_you, vec!["Done: Android store listing".to_string()], "one line to read");
    }

    #[tokio::test]
    async fn a_run_that_goes_again_or_is_heard_of_elsewhere_says_nothing_when_it_breaks() {
        let limit = r#"{"type":"result","subtype":"success","is_error":true,"num_turns":1,"duration_ms":530,"result":"You have hit your limit.","api_error_status":429,"api_error":"usage_limit_reached"}"#;
        let broken = result(Some("It broke."));
        for case in ["usage limit", "stopped by you", "routine", "hand-off", "own conversation"] {
            let o = office();
            let ada = employee(&o.db, "Ada", None);
            let bo = employee(&o.db, "Bo", None);
            let root = asked(&o.db, &ada);
            let (office, _) = opened(&o).await;
            let id = begun(&office, &root, &ada);
            let (who, kind) = match case {
                "routine" => (&ada, standup("s1")),
                "hand-off" => (&bo, RunKind::Asked { parent_run_id: root.id.clone(), asked_by: ada.id.clone(), task: true }),
                "own conversation" => (&ada, RunKind::Reply { to_run_id: root.id.clone(), label: "The listing".into(), task: true, card: true }),
                _ => (&ada, check_set(&office, &root, &ada, &id)),
            };
            let ran = works(&office, &o.dir, who, kind, Some(&id), if case == "usage limit" { limit } else { &broken }, |run| {
                if case == "stopped by you" {
                    office.cancel_run(&run.id).unwrap();
                }
            })
            .await;
            let state = match case {
                "usage limit" => RunState::Queued,
                "stopped by you" => RunState::Cancelled,
                _ => RunState::Failed,
            };
            assert_eq!(ran.state, state, "{case}");
            for r in std::iter::once(root.id.clone()).chain(o.db.runs_in_work(&[id]).unwrap().into_iter().map(|r| r.id)) {
                assert!(lines(&o.db, &r).is_empty(), "{case}");
            }
        }
    }

    #[test]
    fn a_limit_that_never_lifted_and_an_answer_still_to_come_again_say_nothing() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", None);
        let root = asked(&o.db, &ada);
        let work = Work { id: "w1".into(), title: "Android store listing".into(), owner: ada.id.clone(), state: WorkState::Open, created_at: now(), run_id: root.id.clone(), closed_at: None, result: None, closed_in: None, still_told: None };
        o.db.save_work(&work).unwrap();
        let answered = RunKind::Answered { asked_run_id: "gone".into(), from: bo.id.clone(), task: true, chat: false, thread: None };
        let said = |kind: RunKind, limited: bool, redelivered: u32| {
            let mut run = saved_run(&o.db, &ada, kind, "Go on.", RunState::Failed, 0, None);
            (run.work, run.limited, run.redelivered) = (Some("w1".into()), limited, redelivered);
            at_end(&o.db, &run, now()).len()
        };
        assert_eq!(said(RunKind::Manual, true, 0), 0);
        assert_eq!(said(RunKind::Manual, false, 0), 1);
        assert_eq!(said(answered.clone(), false, handoffs::REDELIVERIES - 1), 0);
        assert_eq!(said(answered, false, handoffs::REDELIVERIES), 1);
    }

    #[tokio::test]
    async fn work_that_stands_still_for_a_day_says_so_once_until_it_moves_again() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let root = asked(&o.db, &ada);
        let (office, told) = opened(&o).await;
        let id = begun(&office, &root, &ada);
        let begun_at = now();
        let after = |hours: i64| begun_at + chrono::Duration::hours(hours);
        let not_moving = line("Not moving: Android store listing", "Nothing has happened on it for a day. Reply here to get it going.");

        office.tick(after(23)).unwrap();
        assert!(lines(&o.db, &root.id).is_empty());
        office.tick(after(25)).unwrap();
        assert_eq!(lines(&o.db, &root.id), not_moving);
        assert_eq!(saved(&o.db, &root.id).archived_at, None);
        drop(office);
        let (office, _) = opened(&o).await;
        office.tick(after(26)).unwrap();
        assert_eq!((lines(&o.db, &root.id).len(), lock(&told.0).len()), (1, 1), "once, a restart between or not");

        let mut moved = saved_run(&o.db, &ada, standup("s1"), "Stand-up.", RunState::Succeeded, -30 * 60, None);
        moved.work = Some(id);
        o.db.save_run(&moved).unwrap();
        office.tick(after(53)).unwrap();
        assert_eq!(lines(&o.db, &root.id).len(), 1, "23 hours after it moved");
        office.tick(after(55)).unwrap();
        let said = lines(&o.db, &root.id);
        assert_eq!((said.len(), said[0].2, said[1..].to_vec()), (2, false, not_moving), "the newer line takes the unseen one's place");
    }

    #[tokio::test]
    async fn work_still_for_longer_than_two_days_or_waiting_on_something_says_nothing() {
        for case in ["60 hours", "a check", "your card", "your card, later", "a queued run", "a turn", "paused", "closed", "a routine's"] {
            let o = office();
            let ada = employee(&o.db, "Ada", None);
            let root = asked(&o.db, &ada);
            let (office, _) = opened(&o).await;
            let start = if case == "a routine's" { saved_run(&o.db, &ada, standup("s0"), "Stand-up.", RunState::Succeeded, 60, None) } else { root.clone() };
            let id = begun(&office, &start, &ada);
            let at = now() + chrono::Duration::hours(if case == "60 hours" { 60 } else { 25 });
            let mut run = saved_run(&o.db, &ada, standup("s1"), "Stand-up.", RunState::Succeeded, 0, None);
            run.work = Some(id.clone());
            match case {
                "a check" => {
                    check_set(&office, &root, &ada, &id);
                }
                "your card" | "your card, later" => {
                    let mut card = Card::new("Which price?", None, Some("price".into()), CardAsk::Question);
                    card.back_at = (case == "your card, later").then(|| at + chrono::Duration::days(1));
                    run.cards.push(card);
                }
                "a queued run" => {
                    run.state = RunState::Queued;
                    run.not_before = Some(at + chrono::Duration::days(1));
                }
                "a turn" => {
                    let reply = RunKind::Reply { to_run_id: root.id.clone(), label: "The listing".into(), task: true, card: false };
                    let mut turn = saved_run(&o.db, &ada, reply, "And the price?", RunState::Queued, 0, Some(&root.id));
                    turn.not_before = Some(at + chrono::Duration::days(1));
                    o.db.save_run(&turn).unwrap();
                }
                "paused" => {
                    office.set_paused(true).unwrap();
                }
                "closed" => {
                    office.work_done_tool(&root.id, &ada, &id, "It is live.", false).unwrap();
                }
                _ => (),
            }
            o.db.save_run(&run).unwrap();

            office.say_what_stands_still(at).unwrap();
            for r in [&root.id, &start.id, &run.id] {
                assert!(lines(&o.db, r).is_empty(), "{case}");
            }
        }
    }

    #[test]
    fn a_result_is_cut_at_a_sentence_or_a_word() {
        assert_eq!(cut("It is live.", 20), "It is live.");
        assert_eq!(cut("It is live. It has five screenshots.", 20), "It is live.");
        assert_eq!(cut("Version 1.2 is out, with screenshots", 22), "Version 1.2 is out…");
        assert_eq!(cut("Terminé. Le café a rouvert ses portes", 12), "Terminé.");
        assert_eq!(cut("完成。上架了新的截图", 6), "完成。");
        assert_eq!(cut("上架了新的截图和说明文字", 6), "上架了新的…");
    }
}
