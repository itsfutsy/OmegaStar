//! The line a conversation you started gets when a piece of work that began there is closed in another run: news on its
//! newest finished turn, written from the piece itself, so nothing rests on an employee remembering to say it.

use super::*;

/// Most characters under a line, as `notify` allows an employee.
const WHY_CHARS: usize = 140;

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

/// The lines the end of `run` puts in the conversations that asked for what it closed, saved inside the transaction
/// that saves `run`: a run ends once, so each is written once, and a crash keeps both or neither. A line that cannot be
/// written is logged and never costs the run its save.
pub(super) fn at_end(db: &Store, run: &Run, at: Ts) -> Vec<Line> {
    if !run.state.is_finished() {
        return vec![];
    }
    db.tx(|| closed_by(db, run, at)).unwrap_or_else(|e| {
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

/// Whether `run`, a run in `work`, raised a card of its own that you have or had in front of you. The chores and loose
/// ends OmegaStar raises on a run say nothing of what came of it.
fn told_you(run: &Run, work: &Work) -> bool {
    let shown = |c: &Card| c.answer.as_ref().is_none_or(|a| !matches!(a.how, AnswerHow::Withdrawn | AnswerHow::Replaced));
    let own = |c: &Card| !matches!(c.ask, CardAsk::Chore { .. }) && !matches!(c.proposal, Some(Proposal::Resume { .. }));
    run.work.as_deref() == Some(work.id.as_str()) && run.cards.iter().any(|c| shown(c) && own(c))
}

/// Puts "`how`: title" about `work`, with `why` under it, on the newest finished turn of conversation `root`, and brings
/// the conversation back to the Inbox. An unseen line about the same piece gives way to it. While the first message is
/// still being worked on, that run holds the line and its end keeps it (`keep`).
fn say(db: &Store, root: String, work: &Work, how: &str, why: String, at: Ts) -> Result<Line> {
    let thread = Office::thread_in(db, &root)?;
    let mut turns: Vec<Run> = std::iter::once(thread.root).chain(thread.replies).collect();
    let on = turns.iter().rposition(|r| r.state.is_finished()).unwrap_or(0);
    let message = format!("{how}: {}", work.title);
    let card = Card::new(&message, Some(why.clone()), Some(key(&work.id)), CardAsk::News);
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
    async fn a_chore_the_closing_run_raised_does_not_count_as_telling_you() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let root = asked(&o.db, &ada);
        let (office, _) = opened(&o).await;
        let id = begun(&office, &root, &ada);

        works(&office, &o.dir, &ada, standup("s1"), Some(&id), &result(None), |run| {
            office.raise_chrome_chore(&run.id, "It could not open the page.").unwrap();
            office.work_done_tool(&run.id, &ada, &id, "The listing is live.", false).unwrap();
        })
        .await;
        assert_eq!(lines(&o.db, &root.id).len(), 1);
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
