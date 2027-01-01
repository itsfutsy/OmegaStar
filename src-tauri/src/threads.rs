//! Threads: a report and the replies you exchanged on it. A thread is a root run plus every later turn
//! whose `Run::reply_to` is that root. These are pure functions over runs; the Office loads the runs and
//! the Inbox, the Archive, the sidebar and the conversation screen show the same threads. A conversation
//! you started is a thread too (a task under the hood): its root is your first message rather than a
//! report, an answer a colleague brings back into it is one of its turns, and it is never filed into an
//! Inbox row.
//!
//! Rows group threads that belong together, so you see one row per piece of work rather than one per run:
//! a report with everything it set off in conversation, or an ask a report made with everything that came
//! back from it (`file`), and a schedule's failures in a row or everyone waiting on the same chore
//! (`merge_rows`). `needs_you` keeps a row accessible during a discussion. `inbox_entry` decides which
//! rows also appear in the Inbox. Open conversations remain available in Chats.

use crate::claude::clip;
use crate::model::*;
use std::collections::{HashMap, HashSet};

/// A task's name, cut from your first message. Long enough for a whole sentence: the screens cut a name to fit, with
/// the rest in a tooltip.
const TASK_LABEL_CHARS: usize = 120;

/// Later turns grouped under their root's id, oldest first.
pub fn group(replies: Vec<Run>) -> HashMap<String, Vec<Run>> {
    let mut out: HashMap<String, Vec<Run>> = HashMap::new();
    for r in replies {
        let root = r.thread_root().to_string();
        out.entry(root).or_default().push(r);
    }
    for v in out.values_mut() {
        v.sort_by_key(|r| r.created_at);
    }
    out
}

/// Each root with its replies, in the roots' order. Replies to roots not in `roots` are dropped.
fn assemble(roots: Vec<Run>, replies: Vec<Run>) -> Vec<Thread> {
    let mut grouped = group(replies);
    roots
        .into_iter()
        .map(|root| {
            let replies = grouped.remove(&root.id).unwrap_or_default();
            Thread::new(root, replies)
        })
        .collect()
}

/// When a thread last moved: its newest reply (sent or finished) or line put on it since, else the report itself.
pub fn activity_at(t: &Thread) -> Ts {
    t.turns()
        .flat_map(|r| r.cards.iter().filter_map(|c| c.said_at).chain([r.ended_at.unwrap_or(r.created_at)]))
        .max()
        .unwrap_or(t.root.created_at)
}

/// Runs that continue a conversation rather than start one: your replies, colleagues' asks and their
/// answers, and delegated work. Every other run is a report.
pub fn continues(kind: &RunKind) -> bool {
    matches!(kind, RunKind::Reply { .. } | RunKind::Answered { .. } | RunKind::Asked { .. } | RunKind::Delegated { .. })
}

/// How long a due check's run may work and still be a quick look. Longer, it did real work.
pub const CHECK_QUIET_MS: u64 = 30 * 60 * 1000;

/// Reports that stay out of the Inbox unless they flag something or break: quiet schedules, tidies
/// and nudges. A due check's run is quiet too, unless it ran longer than `CHECK_QUIET_MS`: then it reports
/// like other work.
pub fn quiet(r: &Run) -> bool {
    let long_check = r.kind.check_id().is_some() && r.duration_ms.is_some_and(|ms| ms > CHECK_QUIET_MS);
    matches!(r.kind, RunKind::Scheduled { quiet: true, .. } | RunKind::Tidy { .. } | RunKind::Nudge { .. }) && !long_check
}

/// The run raised a card or a flag, or was blocked on a tool (a tidy trying a command it may not run is not).
fn flagged(r: &Run) -> bool {
    !r.needs_you.is_empty() || blocked(r)
}

/// The run was blocked on a tool you could allow (a tidy trying a command it may not run is not).
pub fn blocked(r: &Run) -> bool {
    !r.denials.is_empty() && !matches!(r.kind, RunKind::Tidy { .. })
}

pub fn broke(r: &Run) -> bool {
    matches!(r.state, RunState::Failed | RunState::Lost)
}

/// A schedule's failures in a row before they need you: a routine that breaks once or twice usually works
/// the next time, and you see it in the Archive meanwhile.
pub const STREAK: usize = 3;

/// A finished run that might need you, before its thread is read: it raised something, was blocked, broke,
/// you replied to it (a reply can raise something), or you wrote into it. Every other report goes straight to the
/// Archive. The Inbox's query, `Store::finished_root_runs`, does this in SQL; its test holds the two equal.
#[cfg(test)]
pub fn could_need_you(r: &Run) -> bool {
    flagged(r) || broke(r) || r.replied_at.is_some() || r.steered
}

/// The newest run in a thread that has finished: the root, or the last reply that ended.
fn latest_finished(t: &Thread) -> &Run {
    t.replies.iter().rev().find(|r| r.ended_at.is_some()).unwrap_or(&t.root)
}

/// The last explicitly pinned question, newest turn first. A handoff, a check or a note leaves it in place.
pub fn chat_question<'a>(turns: impl Iterator<Item = &'a Run>) -> Option<&'a str> {
    for r in turns {
        if let Some(q) = r.chat_plan.as_ref().and_then(|plan| plan.question.as_deref()) {
            return Some(q);
        }
        if !keeps_question(r) {
            break;
        }
    }
    None
}

/// Preserve unanswered questions across handoffs, checks and legacy discussion-only messages.
pub fn keeps_question(r: &Run) -> bool {
    matches!(r.kind, RunKind::Answered { .. }) || r.check.is_some() || r.prompt.starts_with("Shared note (for discussion only)\n")
}

/// The finished turn `r` leaves you a question: one it pinned, or one it ends on. A handoff, a check or a note asks only
/// by pinning one. Mirrors a turn of `chatQuestion` in `lib/threads.ts`.
pub fn leaves_question(r: &Run) -> bool {
    let pinned = r.chat_plan.as_ref().is_some_and(|plan| plan.question.is_some());
    let last = r.summary.as_deref().and_then(|s| s.trim().lines().last()).unwrap_or_default();
    let ends_on_one = || !keeps_question(r) && !r.cards.iter().any(Card::asks_now) && last.trim().ends_with('?');
    r.ended_at.is_some() && (pinned || ends_on_one())
}

/// The card the turn `asked` raised waits on its employee, not on you: something you wrote in its chat since is
/// with them, and may settle it. It waits on you again once that turn ends, unless they recorded your answer
/// (`Office::answer_ask_tool`). Mirrors `repliedTo` in `lib/threads.ts`.
pub fn with_them(t: &Thread, asked: &Run, c: &Card) -> bool {
    c.is_open() && c.takes_words() && t.turns().any(|r| r.id != asked.id && r.has_your_words_since(asked.asked_at(c)))
}

/// Only an actionable request, a failure that reached the owner, or a material update belongs in the Inbox.
/// A paused request still holds its thread open for revision. Ordinary answers are available in Chats.
pub fn inbox_entry(row: &Thread, filed: bool) -> bool {
    row.with_related().filter(|t| t.root.archived_at.is_none()).any(|t| {
        t.turns().any(|r| r.state.is_finished() && r.cards.iter().any(|c| c.pending() && !c.discussing && !with_them(t, r, c)))
            || needs_review(t)
            || (broken(t) && (filed || !matches!(t.root.kind, RunKind::Scheduled { .. })))
    })
}

/// An unanswered card, unseen news, or something else that needs your attention.
pub fn asks_you(t: &Thread) -> bool {
    holds_card(t) || needs_review(t)
}

/// The Inbox and Active list treat cards differently. Both show a successful tidy's
/// unapproved proposal, a flag on the latest finished turn, or a tool awaiting permission.
/// A queued or running retry has already received permission.
pub fn needs_review(t: &Thread) -> bool {
    let last = latest_finished(t);
    let retrying = t.replies.last().is_some_and(|r| r.ended_at.is_none());
    (t.root.state == RunState::Succeeded && t.root.waiting_plan().is_some())
        || last.flags().next().is_some()
        || (blocked(last) && !retrying)
}

/// Some turn of the thread left a card you have not answered or news you have not seen.
pub fn holds_card(t: &Thread) -> bool {
    t.turns().any(|r| r.has_open_card() || r.has_news())
}

/// The thread's newest finished run broke for a reason you can act on: not the usage limit, which OmegaStar
/// waits out and retries itself.
pub fn broken(t: &Thread) -> bool {
    let last = latest_finished(t);
    broke(last) && !last.limited
}

/// Whether a finished run reaches your Inbox. `quiet_chain`: it is part of a hand-off a quiet report
/// started, so like that report it speaks up only when it flags something or breaks. `top`: its
/// employee reports to you; an agent below another agent reports to that manager unless it flags you.
/// A run you wrote into (`Run::steered`) always does.
/// A conversation you started never does, nor an answer that came back into one: you follow it as a
/// conversation of its own.
pub fn reaches_you(r: &Run, quiet_chain: bool, top: bool) -> bool {
    let turn = matches!(r.kind, RunKind::Reply { .. } | RunKind::ReplyCheck { .. } | RunKind::WaitLook { .. } | RunKind::Task { .. } | RunKind::Answered { thread: Some(_), .. });
    if r.kind.lane() != Lane::Work || turn || !r.state.is_finished() {
        return false;
    }
    if matches!(r.kind, RunKind::Nudge { .. }) && r.state == RunState::Cancelled {
        return false;
    }
    if flagged(r) || r.steered {
        return true;
    }
    if (quiet(r) || quiet_chain) && r.state == RunState::Succeeded {
        return false;
    }
    match r.kind {
        // Work handed to a colleague reports to whoever asked, unless it breaks on the way.
        RunKind::Asked { .. } | RunKind::Delegated { .. } => broke(r),
        // A weekly review reaches you whoever the employee reports to.
        RunKind::Scheduled { review: true, .. } => true,
        _ => top,
    }
}

/// The run a conversation run continues: the run a reply answers, the thread an answer came back into, else the ask it
/// brings back, and the run an ask or delegation came from when that run was itself part of a conversation. An ask a
/// report makes starts a row of its own, so one report's unrelated hand-offs don't share a row, and so does
/// one made in a conversation you started, which is never filed into a row.
fn continues_from<'a>(r: &'a Run, conversation: &HashMap<String, Run>) -> Option<&'a str> {
    match &r.kind {
        RunKind::Reply { to_run_id, .. } | RunKind::Answered { thread: Some(to_run_id), .. } => Some(to_run_id),
        RunKind::Answered { asked_run_id, .. } => Some(asked_run_id),
        RunKind::Asked { parent_run_id, .. } | RunKind::Delegated { parent_run_id } => conversation
            .get(parent_run_id.as_str())
            .filter(|p| !matches!(p.kind, RunKind::Reply { task: true, .. }))
            .map(|_| parent_run_id.as_str()),
        _ => None,
    }
}

/// The first run of the row `r` belongs to: a report, or an ask a report made. Follows
/// `continues_from` through `conversation` (the conversation runs linked to it, by id); a link to a run that is not
/// in it is the report the conversation started from.
fn anchor<'a>(r: &'a Run, conversation: &'a HashMap<String, Run>) -> &'a str {
    let mut cur = r;
    for _ in 0..64 {
        match continues_from(cur, conversation) {
            Some(next) => match conversation.get(next) {
                Some(n) => cur = n,
                None => return next,
            },
            None => break,
        }
    }
    &cur.id
}

/// One Inbox row before it is shown: every thread filed under it, oldest first, each with whether it
/// reaches you on its own.
#[derive(Debug, Clone)]
pub struct Row {
    pub members: Vec<(Thread, bool)>,
}

/// Files runs into rows. A row is a report with everything it set off in conversation (your replies,
/// colleagues' asks made inside that conversation, and their answers), or an ask a report made with
/// everything that came back from it. `starts` are the runs rows are wanted for; `conversation` is every
/// conversation run linked to them (`Store::conversation_runs`); `lookup` loads any other run; `top` holds
/// the employees who report to you. Rows come in the order their first run appears in `starts`.
pub fn file(starts: &[Run], conversation: Vec<Run>, lookup: impl Fn(&str) -> Option<Run>, top: &HashSet<String>) -> Vec<Row> {
    let conversation: HashMap<String, Run> = conversation.into_iter().map(|r| (r.id.clone(), r)).collect();
    let mut by_anchor: HashMap<String, Vec<&Run>> = HashMap::new();
    for r in conversation.values() {
        by_anchor.entry(anchor(r, &conversation).to_string()).or_default().push(r);
    }
    let mut seen = HashSet::new();
    let mut rows = vec![];
    for s in starts {
        let a = if continues(&s.kind) { anchor(conversation.get(&s.id).unwrap_or(s), &conversation).to_string() } else { s.id.clone() };
        if !seen.insert(a.clone()) {
            continue;
        }
        let first = conversation.get(&a).cloned().or_else(|| (s.id == a).then(|| s.clone())).or_else(|| lookup(&a));
        // Where the hand-off started: the report itself, or the run that made the first ask.
        let origin = match first.as_ref().map(|f| &f.kind) {
            Some(RunKind::Asked { parent_run_id, .. } | RunKind::Delegated { parent_run_id }) => lookup(parent_run_id),
            _ => first.clone(),
        };
        let quiet_chain = origin.is_some_and(|o| quiet(&o));
        let mut runs: Vec<Run> = by_anchor.get(&a).map(|v| v.iter().map(|r| (*r).clone()).collect()).unwrap_or_default();
        if let Some(f) = first.filter(|f| !conversation.contains_key(&f.id)) {
            runs.push(f);
        }
        if runs.is_empty() {
            runs.push(s.clone());
        }
        let (replies, mut roots): (Vec<Run>, Vec<Run>) = runs.into_iter().partition(|r| r.reply_to().is_some());
        roots.sort_by(|x, y| x.created_at.cmp(&y.created_at).then_with(|| x.id.cmp(&y.id)));
        let members = assemble(roots, replies)
            .into_iter()
            .map(|t| {
                let reach = reaches_you(&t.root, quiet_chain, top.contains(&t.root.employee_id));
                (t, reach)
            })
            .collect();
        rows.push(Row { members });
    }
    rows
}

/// Merges rows that belong together: one schedule's failures in a row, or everyone waiting on the same
/// chore. `key` names what a row belongs to, or None; rows with the same key become one, in the place of
/// the first.
pub fn merge_rows(rows: Vec<Row>, key: impl Fn(&Row) -> Option<String>) -> Vec<Row> {
    let mut out: Vec<Row> = vec![];
    let mut at: HashMap<String, usize> = HashMap::new();
    for row in rows {
        let key = key(&row);
        match key.as_ref().and_then(|k| at.get(k)) {
            Some(&i) => {
                out[i].members.extend(row.members);
                out[i].members.sort_by_key(|(t, _)| t.root.created_at);
            }
            None => {
                if let Some(k) = key {
                    at.insert(k, out.len());
                }
                out.push(row);
            }
        }
    }
    out
}

/// The run in a thread with a card waiting on your answer, newest first.
pub fn open_card(t: &Thread) -> Option<&Run> {
    t.turns().rev().find(|r| r.has_open_card())
}

/// Some turn of the thread has a card to answer before you can settle it. One paused while you discuss it is not:
/// settling closes that with the chat.
pub fn asks_now(t: &Thread) -> bool {
    t.turns().any(|r| r.cards.iter().any(Card::asks_now))
}

/// `chore:<subject>` for a row with a chore waiting on you, so everyone waiting on the same chore shares a row.
pub fn chore_key(row: &Row) -> Option<String> {
    row.members
        .iter()
        .flat_map(|(t, _)| t.turns())
        .flat_map(|r| r.open_cards())
        .find(|c| matches!(c.ask, CardAsk::Chore { .. }))
        .and_then(Card::topic)
}

/// `review@<year>-W<week>` for a weekly review, from its slot's local ISO week, so one week's reviews
/// across the team share a row.
pub fn review_week(r: &Run) -> Option<String> {
    let RunKind::Scheduled { slot, review: true, .. } = &r.kind else { return None };
    let iso = chrono::Datelike::iso_week(&slot.with_timezone(&chrono::Local));
    Some(format!("review@{}-W{:02}", iso.year(), iso.week()))
}

/// The routine a weekly review's card is about, sent with the phone's Inbox so the yes can say whose routine it stops
/// even when none of that routine's runs is in the Inbox.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardRoutine {
    /// The review run the card is on.
    pub run_id: String,
    /// The card's place among that run's cards.
    pub card: usize,
    /// The routine's name, as its schedule has it.
    pub label: String,
    /// The employee who runs it.
    pub owner_id: String,
}

/// Every word a card says, lowercased: its question, why, choices, list lines and brief.
fn card_words(c: &Card) -> String {
    let asked: Vec<&str> = match &c.ask {
        CardAsk::Choices { choices, .. } => choices.iter().map(String::as_str).collect(),
        CardAsk::Items { items, .. } => items.iter().map(|i| i.text.as_str()).collect(),
        _ => vec![],
    };
    let brief = c.brief.iter().map(|b| b.text.as_str());
    [c.message.as_str(), c.why.as_deref().unwrap_or("")].into_iter().chain(asked).chain(brief).collect::<Vec<_>>().join("\n").to_lowercase()
}

/// The routine a card names: the longest routine name the card says, the asker's own first, then the lowest schedule id,
/// so a tie always picks the same one. A weekly review never counts, since every card in the week comes from one, and
/// neither does the office review, which is not a routine. The computer and the phone both show this pick (`review_routines`).
pub fn routine_named<'a>(card: &Card, asker_id: &str, routines: &'a [Schedule]) -> Option<&'a Schedule> {
    let words = card_words(card);
    routines
        .iter()
        .filter(|s| !s.review && !s.office && !s.label.trim().is_empty() && words.contains(&s.label.trim().to_lowercase()))
        .max_by_key(|s| (s.employee_id == asker_id, s.label.trim().chars().count(), std::cmp::Reverse(s.id.as_str())))
}

/// For each card waiting on you in a thread led by a weekly review, in these threads and the threads filed with them,
/// the routine it names, if any. A card on any turn of the review counts, a reply you asked for included.
pub fn review_routines(threads: &[Thread], routines: &[Schedule]) -> Vec<CardRoutine> {
    review_routines_of(threads, routines, Card::is_open)
}

/// For each card you answered in a thread led by a weekly review, in these threads and the threads filed with them, the
/// routine it names, if any, so the filed week can say what you said yes to stopping. News asks nothing, so it names none.
pub fn answered_review_routines(threads: &[Thread], routines: &[Schedule]) -> Vec<CardRoutine> {
    review_routines_of(threads, routines, |c| c.answer.is_some() && c.ask != CardAsk::News)
}

/// `review_routines` over the cards `keep` takes.
fn review_routines_of(threads: &[Thread], routines: &[Schedule], keep: fn(&Card) -> bool) -> Vec<CardRoutine> {
    let reviews = threads.iter().flat_map(Thread::with_related).filter(|t| matches!(t.root.kind, RunKind::Scheduled { review: true, .. }));
    reviews
        .flat_map(Thread::turns)
        .flat_map(|r| r.cards.iter().enumerate().filter(|(_, c)| keep(c)).map(move |(i, c)| (r, i, c)))
        .filter_map(|(r, card, c)| {
            let s = routine_named(c, &r.employee_id, routines)?;
            Some(CardRoutine { run_id: r.id.clone(), card, label: s.label.trim().into(), owner_id: s.employee_id.clone() })
        })
        .collect()
}

/// Where a row is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    /// What needs you, until it no longer does.
    Inbox,
    /// Every row that reached you and needs nothing from you now, one line each, and the rows you archived.
    Archive,
}

/// A member thread that reaches you and you have not archived.
fn is_open(m: &(Thread, bool)) -> bool {
    m.1 && m.0.root.archived_at.is_none()
}

/// The row needs you: an open thread in it asks you something, broke where breakage needs you, or is a run you
/// wrote into or asked a question on (`Run::steered`), whose report waits for you like a reply until you mark it done. A schedule's
/// failures need you once `STREAK` of them are in a row; anything else that breaks, at once.
fn needs_you(row: &Row) -> bool {
    let open = || row.members.iter().filter(|m| is_open(m)).map(|(t, _)| t);
    if open().any(|t| asks_you(t) || t.root.steered) {
        return true;
    }
    let scheduled = |t: &Thread| matches!(t.root.kind, RunKind::Scheduled { .. });
    let failures = row.members.iter().filter(|(t, _)| scheduled(t) && broke(&t.root) && !t.root.limited).count();
    open().any(|t| broken(t) && (!scheduled(t) || failures >= STREAK))
}

/// A conversation still going on: a thread with later turns that you have not archived. The sidebar and the
/// conversation screen show it until you mark it done. A reply typed into a report while it worked is no later turn.
fn going_on(t: &Thread) -> bool {
    t.root.archived_at.is_none() && !t.replies.is_empty()
}

/// A conversation you are in: one going on (`going_on`) that you started (an older build's chat message an
/// answer came back into too) or typed into. Turns OmegaStar wrote from a tap (a card's answer, an approval)
/// alone do not make one, nor do questions you asked about a card (`Run::about_card`).
pub fn talking(t: &Thread) -> bool {
    going_on(t) && (matches!(t.root.kind, RunKind::Task { .. } | RunKind::Chat) || t.replies.iter().any(|r| !r.omega_wrote && !r.about_card))
}

/// You had a hand in this thread, settled since or not: you started it, wrote into it, or answered a card in it. What
/// its turns asked for (a colleague's answer, a hand-off's report, a check that came due) comes back into it.
pub fn joined(t: &Thread) -> bool {
    spoke(t) || t.replies.iter().any(|r| matches!(r.kind, RunKind::Reply { .. }))
}

/// A thread you talk in, settled since or not: you started it, or typed into it. A card you only tapped an answer to, or
/// asked about in the Inbox, does not make one.
pub fn spoke(t: &Thread) -> bool {
    matches!(t.root.kind, RunKind::Task { .. } | RunKind::Chat)
        || t.root.steered
        || t.replies.iter().any(|r| matches!(r.kind, RunKind::Reply { .. }) && !r.omega_wrote && !r.about_card)
}

/// A row as `view` shows it: the thread it is about, with its other threads in `related`, oldest first.
/// In the Inbox that is the newest open thread that asks you something or broke, else the newest open one;
/// None unless the row needs you. In the Archive it is the newest thread that reached you, leaving out any
/// conversation still going on (`going_on`); None while the row needs you, or if nothing else in it
/// reached you.
pub fn present(mut row: Row, view: View) -> Option<Thread> {
    if view == View::Archive {
        if needs_you(&row) {
            return None;
        }
        row.members.retain(|(t, _)| !going_on(t));
    }
    let newest = |pick: &dyn Fn(&(Thread, bool)) -> bool| {
        row.members
            .iter()
            .enumerate()
            .filter(|(_, m)| pick(m))
            .max_by_key(|(_, (t, _))| activity_at(t))
            .map(|(i, _)| i)
    };
    let lead = match view {
        View::Inbox => {
            if !needs_you(&row) {
                return None;
            }
            newest(&|m| is_open(m) && (asks_you(&m.0) || broken(&m.0))).or_else(|| newest(&is_open))?
        }
        View::Archive => newest(&|m| m.1)?,
    };
    let mut members: Vec<Thread> = row.members.into_iter().map(|(t, _)| t).collect();
    let mut lead = members.remove(lead);
    lead.related = members;
    Some(lead)
}

/// The later of the lead thread's last activity and the latest archive time in the row.
pub fn archive_at(t: &Thread) -> Ts {
    t.with_related().filter_map(|x| x.root.archived_at).fold(activity_at(t), Ts::max)
}

/// What a report was, as a thread is named: a schedule's label, "Manual run", a task's name, or the kind.
pub fn report_label(kind: &RunKind) -> String {
    match kind {
        RunKind::Scheduled { label, .. } | RunKind::Reply { label, .. } | RunKind::Task { label, .. } => label.clone(),
        RunKind::Manual => "Manual run".into(),
        k => crate::claude::kind_label(k),
    }
}

/// A reply's label on the thread rooted at `root`, and whether that thread is a task: a conversation you started (an
/// older build's chat message an answer came back into too) is named as a task is, work a colleague handed over by the
/// name the employee gave the thread, else by what was asked, and a report by its label.
pub fn reply_label(root: &Run) -> (String, bool) {
    let chat = matches!(root.kind, RunKind::Chat);
    let label = match &root.kind {
        RunKind::Asked { .. } | RunKind::Delegated { .. } => root.title.clone().unwrap_or_else(|| task_label(&root.prompt, &root.attachments)),
        _ if chat => task_label(&root.prompt, &root.attachments),
        kind => report_label(kind),
    };
    (label, chat || matches!(root.kind, RunKind::Task { .. }))
}

/// Text without markdown's emphasis and code marks, read the way CommonMark does: every backtick goes; a run of `_` goes
/// unless it sits between two letters or digits ("hello_world", "mcp__notes__read"); a run of `*` goes unless it is a
/// single `*` between two letters or digits ("2*3"), so "un**believ**able" loses its marks; a run of two or more `~`
/// goes and a single `~` stays ("~/notes"). Mirrors the frontend's `unmark`. Pure.
pub fn unmark(s: &str) -> String {
    let chars: Vec<char> = s.chars().filter(|&c| c != '`').collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if !matches!(c, '*' | '_' | '~') {
            out.push(c);
            i += 1;
            continue;
        }
        let end = (i..chars.len()).find(|&j| chars[j] != c).unwrap_or(chars.len());
        let inside = i > 0 && chars[i - 1].is_alphanumeric() && chars.get(end).is_some_and(|d| d.is_alphanumeric());
        let keep = match c {
            '_' => inside,
            '*' => inside && end - i == 1,
            _ => end - i == 1,
        };
        if keep {
            out.extend(&chars[i..end]);
        }
        i = end;
    }
    out
}

/// The first line of a report with markdown marks stripped, so an excerpt reads as plain text.
fn first_line(s: &str) -> String {
    let marks: &[char] = &['#', '>', '-', '*', ' '];
    s.lines()
        .map(|l| unmark(l.trim().trim_start_matches(marks)))
        .find(|l| !l.is_empty())
        .unwrap_or_default()
}

/// A task's name: the first sentence of your first message without the words that open a request, so
/// "Also, can you draft the Acme reply? Keep it short." is named "Draft the Acme reply". `files` name a
/// message that is only attachments.
pub fn task_label(text: &str, files: &[String]) -> String {
    const OPENERS: [&str; 9] = ["also", "and", "hey", "ok", "please", "can you", "could you", "would you", "i need you to"];
    const ENDS: [char; 6] = ['?', '.', '!', ',', ':', ';'];
    let line = first_line(text);
    let mut s = line.as_str();
    'strip: loop {
        s = s.trim_start_matches([',', ':', ' ']);
        for o in OPENERS {
            let at_boundary = s.get(o.len()..).is_some_and(|rest| rest.is_empty() || rest.starts_with([',', ':', ' ']));
            if at_boundary && s[..o.len()].eq_ignore_ascii_case(o) {
                s = &s[o.len()..];
                continue 'strip;
            }
        }
        break;
    }
    let sentence = ["? ", ". ", "! "].iter().filter_map(|end| s.find(end)).min().map_or(s, |i| &s[..i]);
    let s = match sentence.trim_end_matches(ENDS).trim() {
        "" => line.trim(),
        s => s,
    };
    if s.is_empty() {
        return if files.is_empty() { "New task".into() } else { clip(&files.join(", "), TASK_LABEL_CHARS) };
    }
    let mut label: String = s.chars().take(TASK_LABEL_CHARS).collect();
    if s.chars().count() > TASK_LABEL_CHARS {
        // Cut at a word, so the name never ends mid-word.
        if let Some(i) = label.rfind(' ') {
            label.truncate(i);
        }
        label = format!("{}…", label.trim_end_matches(ENDS));
    }
    let mut chars = label.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chore(employee: &str, subject: &str, answered: bool) -> Run {
        let mut r = Run::new(employee, RunKind::Manual, "go".into(), chrono::Utc::now());
        r.state = RunState::Failed;
        let mut card = Card::new("Waiting on you.", None, None, CardAsk::Chore { subject: subject.into(), url: None });
        card.answer = answered.then(|| CardAnswer { at: chrono::Utc::now(), how: AnswerHow::Tapped, text: "Done.".into(), held: false });
        r.cards = vec![card];
        r
    }

    fn row(r: Run) -> Row {
        Row { members: vec![(Thread::new(r, vec![]), true)] }
    }

    /// A non-review routine of `employee`'s named `label`.
    fn routine(employee: &str, label: &str) -> Schedule {
        Schedule {
            id: uuid::Uuid::new_v4().to_string(),
            employee_id: employee.into(),
            label: label.into(),
            cron: "0 7 * * *".into(),
            instruction: "Go.".into(),
            enabled: true,
            created_at: None,
            misfire: Misfire::CatchUp,
            quiet: false,
            model: None,
            effort: None,
            review: false,
            office: false,
            active_hours: false,
            urgent: false,
            condition: None,
            set_by_manager: false,
            unattended: false,
            work: None,
            condition_log: None,
            next_fire: None,
        }
    }

    /// `employee`'s weekly review asking `question`.
    fn review_asking(employee: &str, question: &str) -> Run {
        let kind = RunKind::Scheduled { schedule_id: "review".into(), slot: chrono::Utc::now(), label: "Weekly review".into(), quiet: false, model: None, effort: None, review: true, office: false };
        let mut r = Run::new(employee, kind, "Your weekly review.".into(), chrono::Utc::now());
        r.cards = vec![Card::new(question, None, None, CardAsk::Choices { choices: vec!["Stop it".into(), "Keep it".into()], recommended: 0, details: vec![] })];
        r
    }

    #[test]
    fn a_review_card_names_the_longest_routine_it_says_the_askers_own_first() {
        let routines = [routine("e2", "Payouts"), routine("e2", "Reconcile payouts"), routine("e1", "Payouts"), Schedule { review: true, ..routine("e1", "Weekly review") }, Schedule { office: true, ..routine("e1", "Office review") }];
        let asks = Thread::new(review_asking("e3", "Stop Reconcile payouts until the bank feed is back? It's my weekly review call."), vec![]);
        let named = review_routines(std::slice::from_ref(&asks), &routines);
        assert_eq!(named, vec![CardRoutine { run_id: asks.root.id.clone(), card: 0, label: "Reconcile payouts".into(), owner_id: "e2".into() }], "the longest name wins and neither review is ever the routine");
        let own = Thread::new(review_asking("e1", "Pause payouts for a week?"), vec![]);
        assert_eq!(review_routines(&[own], &routines)[0].owner_id, "e1", "the asker's own routine before a teammate's of the same name");
        let cited = Thread::new(review_asking("e1", "Pause payouts for a week? The office review found them idle."), vec![]);
        assert_eq!(review_routines(&[cited], &routines)[0].label, "Payouts", "the office review it cites is not the routine");
    }

    #[test]
    fn a_review_card_names_a_routine_whatever_its_case_or_letters() {
        let routines = [routine("e1", "Café orders")];
        let asks = Thread::new(review_asking("e1", "Stop CAFÉ ORDERS while the shop is shut?"), vec![]);
        assert_eq!(review_routines(&[asks], &routines).iter().map(|r| r.label.as_str()).collect::<Vec<_>>(), ["Café orders"]);
        let mut answered = review_asking("e1", "Stop café orders while the shop is shut?");
        answered.cards[0].answer = Some(CardAnswer { at: chrono::Utc::now(), how: AnswerHow::Tapped, text: "Chose: Stop it.".into(), held: false });
        let answered = Thread::new(answered, vec![]);
        assert!(review_routines(std::slice::from_ref(&answered), &routines).is_empty(), "an answered card names nothing for the phone");
        assert_eq!(answered_review_routines(&[answered], &routines).iter().map(|r| r.label.as_str()).collect::<Vec<_>>(), ["Café orders"], "the filed week names it");
        let mut not_review = review_asking("e1", "Stop café orders while the shop is shut?");
        not_review.kind = RunKind::Manual;
        assert!(review_routines(&[Thread::new(not_review, vec![])], &routines).is_empty(), "only a weekly review's card");
    }

    #[test]
    fn the_filed_week_names_the_routine_only_for_cards_you_answered() {
        let routines = [routine("e1", "Reconcile payouts")];
        let open = review_asking("e1", "Stop Reconcile payouts for now?");
        let mut news = review_asking("e1", "Reconcile payouts is back on.");
        news.cards[0].ask = CardAsk::News;
        news.cards[0].answer = Some(CardAnswer { at: chrono::Utc::now(), how: AnswerHow::Tapped, text: "Seen".into(), held: false });
        assert!(answered_review_routines(&[Thread::new(open, vec![]), Thread::new(news, vec![])], &routines).is_empty(), "an open card or news names nothing in the Archive");
    }

    #[test]
    fn a_tie_between_routines_of_one_length_picks_the_lowest_schedule_id_whatever_their_order() {
        let a = Schedule { id: "a".into(), ..routine("e2", "Stock count") };
        let b = Schedule { id: "b".into(), ..routine("e3", "Stock check") };
        let asks = review_asking("e1", "Stop Stock count and Stock check while we move?");
        for routines in [[a.clone(), b.clone()], [b.clone(), a.clone()]] {
            assert_eq!(routine_named(&asks.cards[0], "e1", &routines).map(|s| s.id.as_str()), Some("a"));
        }
        let padded = [Schedule { id: "z".into(), ..routine("e2", "  Stock count  ") }, Schedule { id: "y".into(), ..routine("e3", "Stock counts") }];
        let asks = review_asking("e1", "Stop Stock counts for now?");
        assert_eq!(routine_named(&asks.cards[0], "e1", &padded).map(|s| s.id.as_str()), Some("y"), "length is counted on the trimmed name");
    }

    #[test]
    fn a_card_on_a_reply_to_a_review_names_its_routine() {
        let routines = [routine("e1", "Reconcile payouts")];
        let mut root = review_asking("e1", "Anything else?");
        root.cards[0].answer = Some(CardAnswer { at: chrono::Utc::now(), how: AnswerHow::Typed, text: "Stop payouts till Thursday".into(), held: false });
        let mut reply = review_asking("e1", "Stop Reconcile payouts until Thursday?");
        reply.kind = RunKind::Reply { to_run_id: root.id.clone(), label: "Weekly review".into(), task: false, card: false };
        let named = review_routines(&[Thread::new(root, vec![reply.clone()])], &routines);
        assert_eq!(named, vec![CardRoutine { run_id: reply.id, card: 0, label: "Reconcile payouts".into(), owner_id: "e1".into() }]);
    }

    #[test]
    fn a_thread_with_an_unanswered_card_is_open() {
        let plain = Thread::new(Run::new("e1", RunKind::Manual, "go".into(), chrono::Utc::now()), vec![]);
        let waiting = Thread::new(chore("e1", "chrome", false), vec![]);
        let answered = Thread::new(chore("e1", "chrome", true), vec![]);
        assert!(!asks_now(&plain) && !asks_now(&answered) && asks_now(&waiting));
        let mut paused = waiting.clone();
        paused.root.cards[0].discussing = true;
        assert!(!asks_now(&paused) && open_card(&paused).is_some(), "you can settle it, but it is not answered");
        assert_eq!(open_card(&waiting).map(|r| &r.id), Some(&waiting.root.id));
        let mut reply = chore("e1", "chrome", false);
        reply.kind = RunKind::Reply { to_run_id: plain.root.id.clone(), label: "Manual run".into(), task: false, card: false };
        let with_reply = Thread::new(plain.root.clone(), vec![reply.clone()]);
        assert_eq!(open_card(&with_reply).map(|r| &r.id), Some(&reply.id));
    }

    #[test]
    fn everyone_waiting_on_one_chore_shares_a_row() {
        let rows = vec![
            row(chore("e1", "chrome", false)),
            row(chore("e2", "sign-in:acme", false)),
            row(chore("e2", "chrome", false)),
            row(chore("e3", "chrome", true)),
        ];
        let merged = merge_rows(rows, chore_key);
        let sizes: Vec<usize> = merged.iter().map(|r| r.members.len()).collect();
        assert_eq!(sizes, vec![2, 1, 1]);
        let employees: Vec<&str> = merged[0].members.iter().map(|(t, _)| t.root.employee_id.as_str()).collect();
        assert_eq!(employees, vec!["e1", "e2"]);
        assert_eq!(chore_key(&merged[1]).as_deref(), Some("chore:sign-in:acme"));
        assert_eq!(chore_key(&merged[2]), None, "an answered chore waits on nobody");
    }

    #[test]
    fn a_schedules_failures_still_merge() {
        let failed = |schedule: &str| {
            let kind = RunKind::Scheduled { schedule_id: schedule.into(), slot: chrono::Utc::now(), label: "Sweep".into(), quiet: true, model: None, effort: None, review: false, office: false };
            let mut r = Run::new("e1", kind, "go".into(), chrono::Utc::now());
            r.state = RunState::Failed;
            r
        };
        let streak = |row: &Row| match &row.members.first()?.0.root.kind {
            RunKind::Scheduled { schedule_id, .. } => Some(schedule_id.clone()),
            _ => None,
        };
        let merged = merge_rows(vec![row(failed("s1")), row(failed("s2")), row(failed("s1"))], streak);
        assert_eq!(merged.iter().map(|r| r.members.len()).collect::<Vec<_>>(), vec![2, 1]);
    }

    #[test]
    fn a_routine_needs_you_once_it_fails_three_times_in_a_row() {
        let failed = |limited: bool| {
            let kind = RunKind::Scheduled { schedule_id: "s1".into(), slot: chrono::Utc::now(), label: "Sweep".into(), quiet: true, model: None, effort: None, review: false, office: false };
            let mut r = Run::new("e1", kind, "go".into(), chrono::Utc::now());
            r.state = RunState::Failed;
            r.limited = limited;
            (Thread::new(r, vec![]), true)
        };
        let streak = |n: usize, limited: usize| Row { members: (0..n).map(|i| failed(i < limited)).collect() };
        assert!(!needs_you(&streak(1, 0)), "once is in the Archive");
        assert!(!needs_you(&streak(2, 0)));
        assert!(needs_you(&streak(3, 0)));
        assert!(!needs_you(&streak(3, 1)), "a failure from the usage limit does not count");
        let mut manual = Run::new("e1", RunKind::Manual, "go".into(), chrono::Utc::now());
        manual.state = RunState::Failed;
        assert!(needs_you(&row(manual.clone())), "anything else that breaks needs you at once");
        manual.limited = true;
        assert!(!needs_you(&row(manual)));
        assert!(present(streak(3, 0), View::Inbox).is_some());
        assert!(present(streak(2, 0), View::Inbox).is_none());
        assert!(present(streak(2, 0), View::Archive).is_some(), "the Archive shows what does not need you yet");
        assert!(present(streak(3, 0), View::Archive).is_none(), "nothing is in both");
    }

    #[test]
    fn a_thread_needs_you_for_cards_flags_and_blocks_not_reports() {
        let mut r = Run::new("e1", RunKind::Manual, "go".into(), chrono::Utc::now());
        r.state = RunState::Succeeded;
        r.ended_at = Some(chrono::Utc::now());
        r.summary = Some("Done.".into());
        let t = |r: &Run| Thread::new(r.clone(), vec![]);
        assert!(!asks_you(&t(&r)), "a plain report asks nothing");
        let mut card = Card::new("Merge it?", None, Some("ask:pr:1".into()), CardAsk::Choices { choices: vec!["Merge".into(), "Not now".into()], recommended: 0, details: vec![] });
        r.needs_you = vec!["Merge it?".into()];
        r.cards = vec![card.clone()];
        assert!(asks_you(&t(&r)));
        card.answer = Some(CardAnswer { at: chrono::Utc::now(), how: AnswerHow::Tapped, text: "Chose: Merge.".into(), held: false });
        r.cards = vec![card];
        assert!(!asks_you(&t(&r)), "an answered card asks nothing, though its message stays");
        r.needs_you.push("The tidy dropped a rule.".into());
        assert!(asks_you(&t(&r)), "a flag OmegaStar raised");
        r.needs_you.truncate(1);
        r.denials = vec![Denial { tool: "Bash".into(), brief: "ls".into(), suggested_rule: "Bash(ls:*)".into() }];
        assert!(asks_you(&t(&r)));
        let mut retried = Run::new("e1", RunKind::Reply { to_run_id: r.id.clone(), label: "Manual run".into(), task: false, card: false }, "ok".into(), chrono::Utc::now());
        retried.state = RunState::Succeeded;
        retried.ended_at = Some(chrono::Utc::now());
        assert!(!asks_you(&Thread::new(r.clone(), vec![retried.clone()])), "a retry that went through is no longer blocked");
        let mut retrying = retried.clone();
        retrying.state = RunState::Queued;
        retrying.ended_at = None;
        assert!(!asks_you(&Thread::new(r.clone(), vec![retrying])), "nor while the retry you allowed is on its way");
        r.denials.clear();
        r.needs_you.push("The tidy dropped a rule.".into());
        assert!(!asks_you(&Thread::new(r, vec![retried])), "a reply after a flag answers it");
    }

    #[test]
    fn news_asks_you_until_seen_but_holds_up_no_card() {
        let mut r = Run::new("e1", RunKind::Manual, "go".into(), chrono::Utc::now());
        r.state = RunState::Succeeded;
        r.ended_at = Some(chrono::Utc::now());
        r.needs_you = vec!["The spring sale is live.".into()];
        r.cards = vec![Card::new("The spring sale is live.", None, Some("ask:sale".into()), CardAsk::News)];
        let t = Thread::new(r.clone(), vec![]);
        assert!(asks_you(&t) && needs_you(&row(r.clone())), "it keeps its row in the Inbox");
        assert!(open_card(&t).is_none(), "so nothing waits on it");
        r.cards[0].answer = Some(CardAnswer { at: chrono::Utc::now(), how: AnswerHow::Tapped, text: String::new(), held: false });
        assert!(!asks_you(&Thread::new(r, vec![])), "seen");
    }

    #[test]
    fn a_check_that_worked_for_long_is_not_quiet() {
        let at = chrono::Utc::now();
        let scheduled = |schedule: &str| RunKind::Scheduled { schedule_id: schedule.into(), slot: at, label: "Check: Did it ship".into(), quiet: true, model: None, effort: None, review: false, office: false };
        let mut check = Run::new("e1", scheduled(&format!("{CHECK_PREFIX}c1")), "go".into(), at);
        check.state = RunState::Succeeded;
        check.duration_ms = Some(CHECK_QUIET_MS);
        assert!(quiet(&check) && !reaches_you(&check, false, true), "half an hour is still a quick look");
        check.duration_ms = Some(CHECK_QUIET_MS + 1);
        assert!(!quiet(&check) && reaches_you(&check, false, true), "longer is work, which reports");
        let mut routine = check.clone();
        routine.kind = scheduled("s1");
        assert!(quiet(&routine), "a quiet routine stays quiet however long it takes");
    }

    #[test]
    fn a_run_you_wrote_into_reaches_you_and_waits_until_you_mark_it_done() {
        let at = chrono::Utc::now();
        let routine = RunKind::Scheduled { schedule_id: "s1".into(), slot: at, label: "Sweep".into(), quiet: true, model: None, effort: None, review: false, office: false };
        let handed = RunKind::Asked { parent_run_id: "r1".into(), asked_by: "e2".into(), task: true };
        for kind in [routine, handed] {
            let mut r = Run::new("e1", kind, "go".into(), at);
            r.state = RunState::Succeeded;
            r.ended_at = Some(at);
            assert!(!reaches_you(&r, false, false), "{:?}", r.kind);
            r.steered = true;
            assert!(reaches_you(&r, false, false) && reaches_you(&r, true, false), "{:?}: you wrote into it", r.kind);
            let row = |r: &Run| Row { members: vec![(Thread::new(r.clone(), vec![]), reaches_you(r, false, false))] };
            assert!(needs_you(&row(&r)) && present(row(&r), View::Inbox).is_some(), "it waits for you like a reply");
            assert!(present(row(&r), View::Archive).is_none(), "nothing is in both");
            r.archived_at = Some(at);
            assert!(!needs_you(&row(&r)) && present(row(&r), View::Archive).is_some(), "marked done, it is in the Archive");
        }
        let mut turn = Run::new("e1", RunKind::Reply { to_run_id: "r1".into(), label: "Sweep".into(), task: false, card: false }, "go".into(), at);
        turn.state = RunState::Succeeded;
        turn.steered = true;
        assert!(!reaches_you(&turn, false, true), "a turn belongs to its thread");
    }

    #[test]
    fn a_review_reaches_you_whoever_its_employee_reports_to() {
        // Wednesday noon UTC falls in the same ISO week in every time zone.
        let slot = "2026-10-14T12:00:00Z".parse::<Ts>().unwrap();
        let kind = |review: bool| RunKind::Scheduled { schedule_id: "s1".into(), slot, label: "Weekly review".into(), quiet: false, model: None, effort: None, review, office: false };
        let mut review = Run::new("e2", kind(true), "go".into(), slot);
        review.state = RunState::Succeeded;
        assert!(reaches_you(&review, false, false), "a second-level employee's review");
        let mut routine = review.clone();
        routine.kind = kind(false);
        assert!(!reaches_you(&routine, false, false));
        assert_eq!(review_week(&review).as_deref(), Some("review@2026-W42"));
        assert_eq!(review_week(&routine), None);
    }

    #[test]
    fn an_answer_in_a_conversation_joins_it_and_reaches_you_only_there() {
        let at = chrono::Utc::now();
        let task = Run::new("e1", RunKind::Task { label: "Draft it".into(), from: None, context: String::new() }, "Draft it.".into(), at);
        let came = |thread: Option<String>| {
            let mut r = Run::new("e1", RunKind::Answered { asked_run_id: "r1".into(), from: "e2".into(), task: false, chat: false, thread }, "Bo answered.".into(), at);
            r.state = RunState::Succeeded;
            r.needs_you = vec!["Look at this.".into()];
            r
        };
        let turn = came(Some(task.id.clone()));
        let grouped = group(vec![turn.clone()]);
        assert_eq!(grouped.get(&task.id).map(|v| v.len()), Some(1));
        assert!(!reaches_you(&turn, false, true), "it is a turn of its conversation, even when it flags something");
        assert!(reaches_you(&came(None), false, true), "an answer to background work is a report of its own");
    }

    #[test]
    fn an_ask_from_a_reply_in_a_conversation_is_a_row_of_its_own() {
        let at = chrono::Utc::now();
        let task = Run::new("e1", RunKind::Task { label: "Draft it".into(), from: None, context: String::new() }, "Draft it.".into(), at);
        let report = Run::new("e1", RunKind::Manual, "Count the stock.".into(), at);
        let reply = |to: &Run, task: bool| Run::new("e1", RunKind::Reply { to_run_id: to.id.clone(), label: "Draft it".into(), task, card: false }, "Ask Bo.".into(), at);
        let ask = |from: &Run| {
            let mut r = Run::new("e2", RunKind::Asked { parent_run_id: from.id.clone(), asked_by: "e1".into(), task: false }, "What are the numbers?".into(), at);
            r.state = RunState::Failed;
            r
        };
        let (in_task, in_report) = (reply(&task, true), reply(&report, false));
        let (a, b) = (ask(&in_task), ask(&in_report));
        let known = [task.clone(), report.clone()];
        let lookup = |id: &str| known.iter().find(|r| r.id == id).cloned();
        let top = HashSet::from(["e1".to_string()]);
        let rows = file(&[a.clone(), b.clone()], vec![in_task, in_report, a.clone(), b.clone()], lookup, &top);
        let ids: Vec<Vec<&str>> = rows.iter().map(|r| r.members.iter().map(|(t, _)| t.root.id.as_str()).collect()).collect();
        assert_eq!(ids[0], vec![a.id.as_str()], "the conversation stays out of the row, so marking the ask done leaves it alone");
        assert_eq!(ids[1].len(), 2, "an ask from your reply to a report still joins the report's row");
        assert!(ids[1].contains(&report.id.as_str()) && ids[1].contains(&b.id.as_str()));
    }

    #[test]
    fn a_task_keeps_its_whole_first_sentence_as_its_name() {
        let sentence = "Can you check whether the Eastlake booking reminders went out on Saturday morning for every member";
        assert_eq!(task_label(sentence, &[]), "Check whether the Eastlake booking reminders went out on Saturday morning for every member");
        assert_eq!(task_label("hey, draft the Acme reply? Keep it short.", &[]), "Draft the Acme reply");
    }

    #[test]
    fn a_task_name_keeps_marks_inside_words_and_drops_markdown() {
        assert_eq!(task_label("Say hello_world back", &[]), "Say hello_world back");
        assert_eq!(task_label("Why did **propose_hire** fail?", &[]), "Why did propose_hire fail");
        assert_eq!(task_label("Read `notes_v2.md` and _summarise_ it, __now__", &[]), "Read notes_v2.md and summarise it, now");
        assert_eq!(task_label("Bump ~~v1~~ to 2*3 in ~/notes", &[]), "Bump v1 to 2*3 in ~/notes");
        assert_eq!(task_label("Call mcp__newsletter__create_campaign on snake__case", &[]), "Call mcp__newsletter__create_campaign on snake__case");
        assert_eq!(task_label("Rename __init__ to **bold**", &[]), "Rename init to bold");
        assert_eq!(task_label("这是**重要**的任务", &[]), "这是重要的任务");
        assert_eq!(task_label("That was un**believ**able", &[]), "That was unbelievable");
        assert_eq!(task_label("Read 𝐀_𝐁 and हिंदी_पाठ", &[]), "Read 𝐀_𝐁 and हिंदी_पाठ");
    }

    #[test]
    fn a_handed_over_thread_is_named_by_its_task_not_who_sent_it() {
        let at = chrono::Utc::now();
        let asked = Run::new("e2", RunKind::Asked { parent_run_id: "r1".into(), asked_by: "e1".into(), task: true }, "Please check the Eastlake invoices. Then report.".into(), at);
        let delegated = Run::new("e2", RunKind::Delegated { parent_run_id: "r1".into() }, "Draft the Acme reply".into(), at);
        assert_eq!(reply_label(&asked), ("Check the Eastlake invoices".into(), false));
        assert_eq!(reply_label(&delegated).0, "Draft the Acme reply");
        let named = Run { title: Some("Invoice run".into()), ..asked };
        assert_eq!(reply_label(&named).0, "Invoice run", "the name the employee gave the thread wins");
        let report = Run::new("e2", RunKind::Manual, "go".into(), at);
        assert_eq!(reply_label(&report).0, "Manual run");
        let titled_chat = Run { title: Some("Invoice run".into()), ..Run::new("e2", RunKind::Chat, "Draft the Acme reply".into(), at) };
        assert_eq!(reply_label(&titled_chat).0, "Draft the Acme reply", "only a hand-off takes the thread's name");
    }

    #[test]
    fn a_very_long_task_name_is_cut_at_a_word() {
        let long = "word ".repeat(60);
        let label = task_label(&long, &[]);
        assert!(label.ends_with('…'));
        assert!(label.chars().count() <= TASK_LABEL_CHARS + 1);
        assert!(label.trim_end_matches('…').ends_with(" word"), "it never ends mid-word: {label}");
    }
}
