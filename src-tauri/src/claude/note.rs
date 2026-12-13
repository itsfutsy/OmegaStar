//! The note at the top of a run's first message: what changed around the employee since their last
//! run, from the time and your answers to what their team finished.

use super::*;

/// How a request the employee is waiting on stands, as their opening note says it.
fn watch_status(r: &HumanRequest) -> &'static str {
    let Some(d) = &r.delivery else { return "**not recorded as sent**: call `sent` once you have sent it" };
    match (&d.locator, d.watch.as_ref().map(|w| &w.phase)) {
        (_, Some(WatchPhase::Stopped { .. })) => "stopped watching",
        (_, Some(WatchPhase::GaveUp { .. })) => "gave up",
        (Locator::TeamsChat { server: Some(_), .. }, _) => "sent via Teams, OmegaStar is watching",
        _ => "sent, OmegaStar checks for replies",
    }
}

/// A moment on the office's clock (`tz`), the way a person writes it: "Tue 6 Oct 1:15 pm".
pub fn office_time(t: Ts, tz: &chrono_tz::Tz) -> String {
    t.with_timezone(tz).format("%a %-d %b %-I:%M %P").to_string()
}

/// A day on the office's calendar (`tz`): "Tue 6 Oct".
fn office_day(t: Ts, tz: &chrono_tz::Tz) -> String {
    t.with_timezone(tz).format("%a %-d %b").to_string()
}

pub fn kind_label(k: &RunKind) -> String {
    match k {
        RunKind::Manual => "manual".into(),
        RunKind::Chat => "chat".into(),
        RunKind::Scheduled { label, .. } => format!("scheduled '{label}'"),
        RunKind::Delegated { .. } => "delegated by your manager".into(),
        RunKind::Asked { task: false, .. } => "question from a colleague".into(),
        RunKind::Asked { task: true, .. } => "task from a colleague".into(),
        RunKind::Answered { .. } => "a colleague's answer".into(),
        RunKind::FollowUp { .. } => "follow-up on a reply".into(),
        RunKind::Organize { .. } => "organized imported skills".into(),
        RunKind::Tidy { reason: TidyReason::Approved, .. } => "tidy of your skills (approved changes)".into(),
        RunKind::Tidy { .. } => "tidy of your skills and notes".into(),
        RunKind::Reply { task: false, .. } => "reply to your report".into(),
        RunKind::Reply { task: true, label, .. } => format!("reply in your conversation '{label}'"),
        RunKind::Task { label, .. } => format!("conversation '{label}'"),
        RunKind::HireDecided { approved: true, .. } => "hire proposal approved".into(),
        RunKind::HireDecided { approved: false, .. } => "hire proposal declined".into(),
        RunKind::ReplyCheck { .. } => "reply check".into(),
        RunKind::Nudge { .. } => "nudge to a person".into(),
        RunKind::Unanswered { .. } => "no reply to a request".into(),
        RunKind::WaitLook { .. } => "look for a wait".into(),
    }
}

const WORK_LINES: usize = 12;

const TEAM_LINES: usize = 8;

const NOTE_LINES: usize = 8;

const ANSWER_LINES: usize = 10;

const SEEN_LINES: usize = 10;

const WAIT_LINES: usize = 10;

fn ended(r: &Run) -> Ts {
    r.ended_at.unwrap_or(r.created_at)
}

/// The schedule and label of a routine's run that ended without flagging anything, with its error when it
/// failed: any routine's when `every` is set, else only a quiet one's.
fn routine_run(r: &Run, every: bool) -> Option<(&str, &str, Option<&str>)> {
    let RunKind::Scheduled { schedule_id, label, quiet, .. } = &r.kind else { return None };
    match r.state {
        _ if !quiet && !every => None,
        _ if !r.needs_you.is_empty() => None,
        RunState::Succeeded => Some((schedule_id, label, None)),
        RunState::Failed => Some((schedule_id, label, Some(r.error.as_deref().unwrap_or("no details")))),
        _ => None,
    }
}

/// How a finished run ended: the start and end of its report, or why it did not finish, and what it raised.
fn result(r: &Run) -> String {
    let mut t = if r.state == RunState::Succeeded {
        r.summary.as_deref().filter(|s| !s.trim().is_empty()).map(|s| ends(s, 150)).unwrap_or_else(|| "no report".into())
    } else {
        format!("did not finish: {}", clip(&one_line(r.error.as_deref().unwrap_or(r.state.as_str())), 150))
    };
    if let Some(raised) = r.needs_you.first() {
        t += &format!(" (you raised: {})", clip(&one_line(raised), 120));
    }
    t
}

struct Fold<'a> {
    schedule: &'a str,
    label: &'a str,
    error: Option<&'a str>,
    runs: Vec<&'a Run>,
}

/// One line per run with its time, `line` writing each; a quiet routine's successful unflagged runs
/// fold into one line per schedule at the newest one's time, led by `lead`, and so do its failures with
/// the same error. With `every_routine` (a report's runs, in their manager's note) any routine's runs fold so.
/// A run is said to reach someone when it is one of `parents`: it asked or delegated something.
/// A folded line's times read in `tz`.
fn run_lines<'a>(runs: impl Iterator<Item = &'a Run>, every_routine: bool, lead: &str, parents: &HashSet<String>, tz: &chrono_tz::Tz, line: impl Fn(&Run) -> String) -> Vec<(Ts, String)> {
    let mut lines = vec![];
    let mut folds: Vec<Fold> = vec![];
    for r in runs {
        let Some((schedule, label, error)) = routine_run(r, every_routine) else {
            lines.push((ended(r), line(r)));
            continue;
        };
        match folds.iter_mut().find(|f| f.schedule == schedule && f.error == error) {
            Some(f) => f.runs.push(r),
            None => folds.push(Fold { schedule, label, error, runs: vec![r] }),
        }
    }
    folds.sort_by_key(|f| f.error.is_none());
    for Fold { label, error, runs, .. } in folds {
        let newest = *runs.iter().max_by_key(|r| ended(r)).expect("a fold has a run");
        if runs.len() == 1 {
            lines.push((ended(newest), line(newest)));
            continue;
        }
        let oldest = runs.iter().map(|r| ended(r)).min().expect("a fold has a run");
        let (n, since, at) = (runs.len(), office_day(oldest, tz), office_time(ended(newest), tz));
        let n = if matches!(newest.kind, RunKind::Scheduled { quiet: true, .. }) { format!("{n} quiet") } else { n.to_string() };
        let text = match error {
            Some(error) => format!("{lead}{label}: {n} runs since {since} did not finish, the latest at {at}: {}", clip(&one_line(error), 150)),
            None => {
                let reached = runs.iter().filter(|r| parents.contains(&r.id)).count();
                let reach = if reached == 0 { "none reached anyone".to_string() } else { format!("{reached} reached someone") };
                let latest = clip(&one_line(newest.summary.as_deref().unwrap_or("no report")), 140);
                format!("{lead}{label}: {n} runs since {since}, {reach}. Latest ({at}): {latest}")
            }
        };
        lines.push((ended(newest), text));
    }
    lines
}

/// Lines newest first, at most `max`, then how many were left out.
fn newest_first(mut lines: Vec<(Ts, String)>, max: usize) -> Vec<String> {
    lines.sort_by_key(|line| std::cmp::Reverse(line.0));
    let left = lines.len().saturating_sub(max);
    let mut v: Vec<String> = lines.into_iter().take(max).map(|(_, l)| l).collect();
    if left > 0 {
        v.push(format!("({left} older {} left out)", if left == 1 { "entry" } else { "entries" }));
    }
    v
}

/// The lines under the "What I decide alone" heading of what the employee owns, as written, so an exception
/// under them keeps its place, down to the next heading as high.
fn decide_alone(owns: &str) -> Vec<&str> {
    let mut level = None;
    let mut lines = vec![];
    for line in owns.lines().map(str::trim_end) {
        let t = line.trim_start();
        let depth = t.chars().take_while(|c| *c == '#').count();
        if depth > 0 && t[depth..].starts_with(' ') && level.is_none_or(|l| depth <= l) {
            level = t.to_lowercase().contains("decide alone").then_some(depth);
        } else if level.is_some() && !t.is_empty() {
            lines.push(line);
        }
    }
    lines
}

/// Each section that has lines, as its title over a bullet per line.
fn render(sections: Vec<(String, Vec<String>)>) -> Vec<String> {
    sections
        .into_iter()
        .filter(|(_, lines)| !lines.is_empty())
        .map(|(title, lines)| format!("{title}\n{}", lines.iter().map(|l| format!("- {l}")).collect::<Vec<_>>().join("\n")))
        .collect()
}

/// Colleagues' waits, soonest due first, at most `WAIT_LINES` and then how many were left out, under a heading that asks
/// the reader to hand over any that turns up. Every run sees them all, so whatever turns up in its work reaches whoever
/// waits for it; a resumed conversation saw the rest at its start, so it gets only those set since its last turn.
fn waits(o: &Opening, resume: bool, tz: &chrono_tz::Tz) -> (String, Vec<String>) {
    let mut waits: Vec<&(String, Check)> = o.waits.iter().filter(|(_, c)| !resume || o.since.is_none_or(|since| c.created_at > since)).collect();
    waits.sort_by_key(|(_, c)| c.due_at);
    let left = waits.len().saturating_sub(WAIT_LINES);
    let mut lines: Vec<String> = waits
        .into_iter()
        .take(WAIT_LINES)
        .map(|(who, c)| format!("{who}, since {}: {} (wait id `{}`)", office_day(c.created_at, tz), clip(&one_line(&c.what), 300), c.id))
        .collect();
    if left > 0 {
        lines.push(format!("({left} more left out)"));
    }
    let which = if resume { "Colleagues started waiting for these from outside the office since your last turn here" } else { "Colleagues are waiting for these from outside the office" };
    (format!("{which}. If one turns up in this run, hand it over with `arrived`, whoever ends up dealing with it:"), lines)
}

/// Most lines in "Work in hand".
const IN_HAND_LINES: usize = 8;
/// Most hand-offs one piece of work's full state lists.
const STEP_LINES: usize = 8;
/// Most open cards one piece of work's full state lists.
const WORK_CARD_LINES: usize = 8;
/// Most open checks and waits one piece of work's full state lists.
const CHECK_LINES: usize = 8;
/// Most reports one piece of work's full state quotes.
const WORK_REPORTS: usize = 3;
/// Most colleagues told when it closes that one piece of work's full state lists.
const WAITER_LINES: usize = 8;
/// Most things a line in "Work in hand" says it waits on.
const WAITS_SHOWN: usize = 3;

/// The first `max` lines, then how many were left out.
fn capped(mut lines: Vec<String>, max: usize) -> Vec<String> {
    let left = lines.len().saturating_sub(max);
    lines.truncate(max);
    if left > 0 {
        lines.push(format!("({left} more left out)"));
    }
    lines
}

/// How a card is named in a piece of work: its key as `notify` takes it, or else its question.
fn card_name(c: &Card) -> String {
    match &c.key {
        Some(k) => format!("`{}`", crate::cards::key_label(k)),
        None => format!("\"{}\"", clip(&one_line(&c.message), 120)),
    }
}

/// One piece of work in "Work in hand": its title and id, whose it is when not the reader's, who holds its open
/// hand-offs, which colleagues wait to be told it closed, what it waits on (open waits and cards) and when anything in it last moved.
pub fn work_line(v: &WorkView, tz: &chrono_tz::Tz) -> String {
    let mut line = format!("\"{}\" (work id `{}`)", v.work.title, v.work.id);
    if !v.mine {
        line += &format!(", {}'s", v.owner);
    }
    line.push('.');
    let mut holders: Vec<&str> = vec![];
    for s in v.steps.iter().filter(|s| s.state.open()) {
        if !holders.contains(&s.who.as_str()) {
            holders.push(&s.who);
        }
    }
    if !holders.is_empty() {
        line += &format!(" Hand-offs open with {}.", holders.join(", "));
    }
    let waiting: Vec<&str> =
        v.waiters.iter().filter(|(_, w)| w.delivered_at.is_none() && w.employee_id != v.work.owner).map(|(who, _)| who.as_str()).collect();
    if !waiting.is_empty() {
        line += &format!(" Colleagues waiting: {}.", waiting.join(", "));
    }
    let mut waits: Vec<String> = v
        .checks
        .iter()
        .filter(|(_, c)| c.waiting())
        .map(|(_, c)| clip(&one_line(&c.what), 120).trim_end_matches('.').to_string())
        .chain(v.cards.iter().map(|c| format!("card {}", card_name(c))))
        .collect();
    if !waits.is_empty() {
        let left = waits.len().saturating_sub(WAITS_SHOWN);
        waits.truncate(WAITS_SHOWN);
        if left > 0 {
            waits.push(format!("{left} more"));
        }
        line += &format!(" Waits on: {}.", waits.join("; "));
    }
    line + &format!(" Last touched {}.", office_time(v.touched, tz))
}

/// One piece of work in full after `lead`: whose it is and how it stands, its hand-offs with who holds each and their
/// state, its open checks and waits, its open cards, its last reports and the colleagues told when it closes, each
/// list capped.
pub fn work_state(v: &WorkView, lead: &str, tz: &chrono_tz::Tz) -> String {
    let w = &v.work;
    let whose = if v.mine { "yours".to_string() } else { format!("{}'s", v.owner) };
    let mut head = format!("{lead} \"{}\" (work id `{}`), {whose}, started {}", w.title, w.id, office_day(w.created_at, tz));
    match w.state {
        WorkState::Open => head.push('.'),
        state => {
            let on = w.closed_at.map(|t| format!(" on {}", office_day(t, tz))).unwrap_or_default();
            head += &format!(", closed as {}{on}: {}", state.as_str(), clip(&one_line(w.result.as_deref().unwrap_or("")), 300));
        }
    }
    let steps = v.steps.iter().map(|s| format!("{}, {}: {}", s.who, s.state.as_str(), s.asked)).collect();
    let checks = v
        .checks
        .iter()
        .map(|(who, c)| match &c.wait {
            Some(_) => format!("{who} waits for: {} (chase by {}, wait id `{}`)", clip(&one_line(&c.what), 300), office_day(c.due_at, tz), c.id),
            None => format!("{who}'s check due {}: {} (check id `{}`)", office_day(c.due_at, tz), clip(&one_line(&c.what), 300), c.id),
        })
        .collect();
    let checks = capped(checks, CHECK_LINES);
    let cards = v
        .cards
        .iter()
        .map(|c| {
            let key = c.key.as_deref().map(|k| format!(" (key `{}`)", crate::cards::key_label(k))).unwrap_or_default();
            format!("{}{key}", clip(&one_line(&c.message), 300))
        })
        .collect();
    let reports = v.reports.iter().take(WORK_REPORTS).map(|(who, at, text)| format!("{who}, {}: {}", office_time(*at, tz), clip(&one_line(text), 600))).collect();
    let waiters = v
        .waiters
        .iter()
        .map(|(who, w)| {
            let note = w.note.as_deref().map(|n| format!(": {}", clip(n, 300))).unwrap_or_default();
            let told = match w.delivered_at {
                None => String::new(),
                Some(t) if w.told => format!(" (told {})", office_time(t, tz)),
                Some(_) if w.employee_id == v.work.owner => " (not told: came to own it)".into(),
                Some(_) => " (not told: left the office)".into(),
            };
            format!("{who}{note}{told}")
        })
        .collect();
    let parts = render(vec![
        ("Hand-offs, newest first:".into(), capped(steps, STEP_LINES)),
        ("Open checks and waits:".into(), checks),
        ("Cards not answered yet:".into(), capped(cards, WORK_CARD_LINES)),
        ("Last reports, newest first:".into(), reports),
        ("Colleagues told when it closes:".into(), capped(waiters, WAITER_LINES)),
    ]);
    std::iter::once(head).chain(parts).collect::<Vec<_>>().join("\n\n")
}

/// The note at the top of a run's first message: the time, what you approved for the employee, your answers
/// to their cards and what colleagues wait for from outside the office, news from colleagues and the reports
/// held for the employee, what waits and which of their cards were replaced, what they did lately, what their
/// team finished, what else is running and which notes changed. With `since`, only what is new since then.
/// `None` when the run gets no note; a quiet routine with nothing new gets only what you approved and answered
/// and colleagues' waits, so its first message stays the same while they do.
pub(super) fn opening_note(s: &Snapshot, run: &Run) -> Option<String> {
    let o = s.opening.as_ref()?;
    let (ceo, tz) = (&s.company.ceo_name, &s.zone);
    let since = o.since.is_some();
    let new = |t: Ts| o.since.is_none_or(|since| t > since);
    let mut sections: Vec<(String, Vec<String>)> = vec![];

    // In your words, so a session that has not heard them works within them: Claude Code's checks look for
    // your approval in the conversation, not in the handbook.
    // What they decide alone in what they own, then within each responsibility.
    let mut standing = vec![];
    let mut approved: Vec<String> = decide_alone(&s.owns).into_iter().map(String::from).collect();
    approved.extend(s.employee.responsibilities.iter().filter_map(|r| Some(format!("- {}: {}", r.name, one_line(r.decides.as_deref()?)))));
    if !s.resume && !approved.is_empty() {
        standing.push(format!("{ceo} has approved these for you to do without asking:\n{}", approved.join("\n")));
    }
    let answers = o
        .answers
        .iter()
        .filter_map(|c| Some((c, c.answer.as_ref()?)))
        .filter(|(_, a)| !s.resume || new(a.at))
        .take(ANSWER_LINES)
        .map(|(c, a)| {
            let said = clip(&one_line(&a.text), 1000);
            let said = match a.how {
                AnswerHow::Typed => format!("\"{said}\""),
                AnswerHow::Dismissed => format!("{ceo} pressed Not now without doing it, so it is closed and will not come back. Raise it again only if you still need it."),
                _ => said,
            };
            format!("Your card \"{}\": {said}", clip(&one_line(&c.message), 300))
        })
        .collect();
    let when = if s.resume { "since your last turn here" } else { "in the last 7 days, newest first" };
    standing.extend(render(vec![(format!("{ceo}'s answers to your cards {when}:"), answers)]));
    standing.extend(render(vec![waits(o, s.resume, tz)]));

    let in_hand = if since { vec![] } else { o.in_hand.iter().map(|v| work_line(v, tz)).collect() };
    sections.push(("Work in hand, last touched first:".into(), capped(in_hand, IN_HAND_LINES)));
    let news = o.news.iter().map(|(at, who, text)| format!("{who}, {}: {}", office_time(*at, tz), clip(&one_line(text), 1500))).collect();
    sections.push(("News from colleagues. It needs no reply:".into(), news));
    let seen = o.news_seen.iter().map(|(at, who, text)| (*at, format!("{who}, {}, already seen in an earlier run: {}", office_time(*at, tz), clip(&one_line(text), 1500)))).collect();
    let set = if run.check_id().is_some() { "check was set" } else { "routine last ran or was set" };
    sections.push((format!("News from colleagues since this {set}. It may settle what this run would do or ask:"), newest_first(seen, SEEN_LINES)));
    let held = o
        .held
        .iter()
        .map(|(who, task, report, work)| {
            let work = work.as_ref().map(|t| format!(" Work: \"{t}\"."));
            format!("{who}.{} Task: {}\n  Report: {}", work.unwrap_or_default(), clip(&one_line(task), 1500), clip(&one_line(report), 6000))
        })
        .collect();
    sections.push((
        "Reports from your team that came back after your run had ended. They reach you only here, so act on each in this run:".into(),
        held,
    ));

    let mut waiting = vec![];
    for c in o.checks.iter().filter(|c| c.due_at <= o.now && new(c.due_at)) {
        waiting.push(format!("Check due {}: {} (check id `{}`). `my_checks` has how.", office_day(c.due_at, tz), clip(&one_line(&c.what), 300), c.id));
    }
    let later = o.checks.iter().filter(|c| c.due_at > o.now).count();
    if !since && later > 0 {
        waiting.push(if later == 1 { "1 more open check is not due yet.".to_string() } else { format!("{later} more open checks are not due yet.") });
    }
    let cards: Vec<&(Ts, Card)> = o.cards.iter().filter(|(at, _)| new(*at)).collect();
    for (at, c) in &cards {
        let key = c.key.as_deref().filter(|_| !matches!(c.ask, CardAsk::Chore { .. })).map(|k| format!(" (key `{}`)", crate::cards::key_label(k))).unwrap_or_default();
        waiting.push(format!("Card to {ceo} since {}, not answered yet{key}: {}", office_time(*at, tz), clip(&one_line(&c.message), 300)));
    }
    if cards.iter().any(|(_, c)| !matches!(c.ask, CardAsk::Chore { .. })) {
        waiting.push(format!("A card settled without {ceo} gets `close_ask(key, reason)`; one still needed stays as it is: do not ask it again."));
    }
    for (r, who) in o.waiting_on.iter().filter(|(r, _)| new(r.created_at)) {
        let kind = r.kind.as_str();
        let kind = kind[..1].to_uppercase() + &kind[1..];
        let sent = r.delivery.as_ref().map_or(r.created_at, |d| d.sent_at);
        let due = r.due_at.map(|d| format!(", due {}", office_day(d, tz))).unwrap_or_default();
        waiting.push(format!(
            "{kind} to {who}, sent {}{due}: {} (request id `{}`), {}",
            office_day(sent, tz),
            clip(&one_line(&r.message), 300),
            r.id,
            watch_status(r)
        ));
    }
    for p in o.proposals.iter().filter(|p| new(p.created_at)) {
        waiting.push(format!(
            "Hire proposal for {}, {}, waiting on {ceo} since {} (proposal id `{}`)",
            p.draft.name,
            p.draft.title,
            office_day(p.created_at, tz),
            p.id
        ));
    }
    sections.push((if since { "Waiting, new since your last turn here:" } else { "Waiting:" }.into(), waiting));

    let replaced = o
        .replaced
        .iter()
        .map(|(at, c)| {
            let key = c.key.as_deref().map(|k| format!(" (key `{}`)", crate::cards::key_label(k))).unwrap_or_default();
            let why = c.answer.as_ref().map(|a| a.text.as_str()).filter(|t| !t.is_empty());
            match why {
                None => format!("\"{}\"{key} was replaced by a newer card on {}, so it is no longer in {ceo}'s Inbox.", clip(&one_line(&c.message), 300), office_time(*at, tz)),
                Some(why) => format!("\"{}\"{key} was closed on {}, so it is no longer in {ceo}'s Inbox. {why}", clip(&one_line(&c.message), 300), office_time(*at, tz)),
            }
        })
        .collect();
    sections.push((format!("Your cards replaced since your last run. Ask again only if one still needs {ceo}:"), replaced));

    let what = |r: &Run| match &r.kind {
        RunKind::Chat | RunKind::Answered { chat: true, .. } => format!("conversation with {ceo}"),
        RunKind::Reply { label, task: false, .. } => format!("reply in your thread on '{label}'"),
        RunKind::Reply { label, task: true, .. } | RunKind::Task { label, .. } => format!("your conversation '{label}'"),
        k => kind_label(k),
    };
    let wrote = |r: &Run| if r.omega_wrote { "OmegaStar".to_string() } else { ceo.clone() };
    let work = run_lines(o.work.iter(), false, "", &o.parents, tz, |r| {
        let said = if r.kind.is_conversation() { format!(" {}: \"{}\" You:", wrote(r), clip(&one_line(&r.prompt), 160)) } else { String::new() };
        format!("{}, {}:{said} {}", office_time(ended(r), tz), what(r), result(r))
    });
    let title = if since {
        "What you did elsewhere since your last turn here, newest first."
    } else {
        "What you have been doing, last 7 days, newest first. Each line keeps how the report began and how it ended."
    };
    sections.push((title.into(), newest_first(work, WORK_LINES)));

    let mut team = vec![];
    let mut names: Vec<&str> = vec![];
    for (name, _) in &o.team {
        if !names.contains(&name.as_str()) {
            names.push(name);
        }
    }
    for name in names {
        let runs = o.team.iter().filter(|(n, _)| n == name).map(|(_, r)| r);
        team.extend(run_lines(runs, true, &format!("{name}, "), &o.parents, tz, |r| format!("{name}, {} ({}): {}", kind_label(&r.kind), office_time(ended(r), tz), result(r))));
    }
    sections.push((format!("From your team since your last {}:", if since { "turn here" } else { "run" }), newest_first(team, TEAM_LINES)));

    let running = o
        .running
        .iter()
        .map(|r| {
            let said = if r.kind.is_conversation() {
                format!(": {} {} \"{}\"", wrote(r), if r.omega_wrote { "wrote" } else { "said" }, clip(&one_line(&r.prompt), 150))
            } else {
                String::new()
            };
            format!("{}, started {}{said}", what(r), office_time(r.started_at.unwrap_or(r.created_at), tz))
        })
        .collect();
    sections.push(("Also running now, in your other conversations. Do not repeat what they do outside, such as sending, posting or paying:".into(), running));

    let mut notes: Vec<String> = o.notes.iter().take(NOTE_LINES).map(|(file, at)| format!("`workspace/{file}` ({})", office_time(*at, tz))).collect();
    if o.notes.len() > NOTE_LINES {
        notes.push(format!("+{} more", o.notes.len() - NOTE_LINES));
    }
    sections.push((format!("Your notes changed {}:", if since { "since then" } else { "this week" }), notes));

    let now = format!("Now: {} ({}).", o.now.with_timezone(tz).format("%A %-d %B %Y, %-I:%M %P"), tz.name());
    let attached = o.attached.as_ref().filter(|v| new(v.touched)).map(|v| work_state(v, "This run is part of the work", tz));
    let sections: Vec<String> = attached.into_iter().chain(render(sections)).collect();
    if sections.is_empty() && since && matches!(run.kind, RunKind::Scheduled { quiet: true, .. }) {
        return (!standing.is_empty()).then(|| standing.join("\n\n"));
    }
    Some(std::iter::once(now).chain(standing).chain(sections).collect::<Vec<_>>().join("\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claude::fixtures::*;
    use crate::fixtures::scheduled;

    #[test]
    fn a_quiet_routines_same_failure_folds_into_one_line() {
        let failed = |error: &str, mins: i64| {
            let mut r = run(scheduled("s1", true));
            r.state = RunState::Failed;
            r.ended_at = Some(chrono::Utc::now() - chrono::Duration::minutes(mins));
            r.error = Some(error.into());
            r
        };
        let runs = [failed("Usage limit reached.", 30), failed("Usage limit reached.", 20), failed("Usage limit reached.", 10), failed("Login expired.", 5)];
        let lines = run_lines(runs.iter(), false, "", &HashSet::new(), &chrono_tz::UTC, |_| "one run".into());
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines.iter().any(|(_, l)| l.starts_with("Inbox sweep: 3 quiet runs since ") && l.ends_with(": Usage limit reached.")), "{lines:?}");
        assert!(lines.iter().any(|(_, l)| l == "one run"), "a different failure keeps its own line");
    }

    #[test]
    fn the_opening_note_quotes_what_pat_approved_and_answered() {
        let now = chrono::Utc::now();
        let answered = |message: &str, how: AnswerHow, text: &str, mins: i64| {
            let mut c = Card::new(message, None, Some("ask:room".into()), CardAsk::Choices { choices: vec!["Book".into()], recommended: 0, details: vec![] });
            c.answer = Some(CardAnswer { at: now - chrono::Duration::minutes(mins), how, text: text.into(), held: false });
            c
        };
        let mut s = snap();
        s.owns = "# What Ada owns\n\n## The number I answer for\n\nDays to close.\n\n## What I decide alone\n\n- Reconcile a bank line with one match.\n\
- Pay a supplier invoice under 200 dollars.\n  - Never a new supplier.\n\n### Not without asking\n\nRefunds.\n\n## Limits\n\n- No loans.\n"
            .into();
        let mut chore = Card::new("Sign in to the bank?", None, None, CardAsk::Chore { subject: "sign-in:bank".into(), url: None });
        chore.answer = Some(CardAnswer { at: now - chrono::Duration::minutes(120), how: AnswerHow::Dismissed, text: String::new(), held: false });
        let answers = vec![answered("Book the bigger room?", AnswerHow::Tapped, "Chose: Book.", 30), answered("Which caterer?", AnswerHow::Typed, "The one on\nMain Street.", 90), chore];
        s.opening = Some(Opening { now, answers, ..Opening::default() });
        let text = first_message(&s, &run(RunKind::Manual));
        assert!(
            text.contains(
                "\n\nPat has approved these for you to do without asking:\n- Reconcile a bank line with one match.\n\
- Pay a supplier invoice under 200 dollars.\n  - Never a new supplier.\n### Not without asking\nRefunds.\n\n"
            ),
            "{text}"
        );
        assert!(!text.contains("Days to close") && !text.contains("No loans"), "{text}");
        assert!(
            text.contains(
                "\n\nPat's answers to your cards in the last 7 days, newest first:\n- Your card \"Book the bigger room?\": Chose: Book.\n- Your card \"Which caterer?\": \"The one on Main Street.\"\n\
- Your card \"Sign in to the bank?\": Pat pressed Not now without doing it, so it is closed and will not come back. Raise it again only if you still need it."
            ),
            "{text}"
        );
        assert!(text.find("Now: ").unwrap() < text.find("Pat has approved").unwrap(), "{text}");
        assert!(!text.contains('\u{2014}'), "{text}");

        s.resume = true;
        s.opening.as_mut().unwrap().since = Some(now - chrono::Duration::minutes(60));
        let turn = first_message(&s, &run(RunKind::Reply { to_run_id: "r0".into(), label: "Sweep".into(), task: true, card: false }));
        assert!(!turn.contains("has approved these"), "the session heard them at its start: {turn}");
        assert!(turn.contains("Pat's answers to your cards since your last turn here:\n- Your card \"Book the bigger room?\": Chose: Book.\n"), "{turn}");
        assert!(!turn.contains("Which caterer?"), "{turn}");

        s.resume = false;
        let quiet = first_message(&s, &run(scheduled("s1", true)));
        assert!(quiet.starts_with("<omega-star>\nOmegaStar wrote this note. It is not a message from Pat.\n\nPat has approved these"), "{quiet}");
        assert!(quiet.contains("Which caterer?") && !quiet.contains("Now: "), "a quiet routine with nothing new hears what stands, and no clock: {quiet}");
        s.owns = String::new();
        s.opening.as_mut().unwrap().answers.clear();
        assert_eq!(first_message(&s, &run(scheduled("s1", true))), "Go.");
    }

    #[test]
    fn the_note_quotes_what_you_own_and_what_each_responsibility_decides() {
        let mut s = snap();
        s.owns = "# What Ada owns\n\n## What I decide alone\n\n- Reconcile a bank line with one match.\n".into();
        let duty = |id: &str, name: &str, decides: Option<&str>| crate::model::Responsibility {
            id: id.into(),
            name: name.into(),
            outcome: "Done well.".into(),
            decides: decides.map(String::from),
            since: chrono::Utc::now(),
            ..Default::default()
        };
        s.employee.responsibilities = vec![duty("r1", "Payroll", Some("Pay a timesheet\nup to 40 hours for Zoë.")), duty("r2", "Receipts", None)];
        s.opening = Some(Opening { now: chrono::Utc::now(), ..Opening::default() });
        let text = first_message(&s, &run(RunKind::Manual));
        assert!(
            text.contains("Pat has approved these for you to do without asking:\n- Reconcile a bank line with one match.\n- Payroll: Pay a timesheet up to 40 hours for Zoë.\n</omega-star>"),
            "what you own, word for word, and each responsibility beside it: {text}"
        );
        assert!(!text.contains("- Receipts"), "a responsibility that decides nothing alone adds nothing: {text}");
    }

    #[test]
    fn the_opening_note_brings_news_held_reports_and_replaced_cards() {
        let now = chrono::Utc::now();
        let mut card = Card::new("Book the bigger room?", None, Some("ask:room".into()), CardAsk::Choices { choices: vec!["Book".into()], recommended: 0, details: vec![] });
        card.answer = Some(CardAnswer { at: now, how: AnswerHow::Replaced, text: String::new(), held: false });
        let mut settled = Card::new("Add to the company page?", None, None, CardAsk::Choices { choices: vec!["Add it".into()], recommended: 0, details: vec![] });
        settled.answer = Some(CardAnswer { at: now, how: AnswerHow::Replaced, text: "The company page now has a line on this: \"Bo signs off refunds.\"".into(), held: false });
        let o = Opening {
            now,
            news: vec![(now, "Bo".into(), "The new opening hours are up.".into())],
            held: vec![
                ("Cy".into(), "Count the till.".into(), "The till holds 40 coins.\nAll counted.".into(), None),
                ("Bo".into(), "Price the menu.".into(), "Done.".into(), Some("Café menu".into())),
            ],
            replaced: vec![(now, card), (now, settled)],
            ..Opening::default()
        };
        let mut s = snap();
        s.opening = Some(o);
        let text = first_message(&s, &run(RunKind::Manual));
        assert!(text.contains("\n\nNews from colleagues. It needs no reply:\n- Bo, "), "{text}");
        assert!(text.contains(": The new opening hours are up.\n"), "{text}");
        assert!(
            text.contains(
                "\n\nReports from your team that came back after your run had ended. They reach you only here, so act on each in this run:\n\
- Cy. Task: Count the till.\n  Report: The till holds 40 coins. All counted.\n\
- Bo. Work: \"Café menu\". Task: Price the menu.\n  Report: Done.\n"
            ),
            "{text}"
        );
        assert!(
            text.contains("\n\nYour cards replaced since your last run. Ask again only if one still needs Pat:\n- \"Book the bigger room?\" (key `room`) was replaced by a newer card on "),
            "{text}"
        );
        assert!(text.contains(", so it is no longer in Pat's Inbox."), "{text}");
        assert!(text.contains("\n- \"Add to the company page?\" was closed on "), "a card closed for a reason says it: {text}");
        assert!(text.contains(", so it is no longer in Pat's Inbox. The company page now has a line on this: \"Bo signs off refunds.\"\n"), "{text}");
        assert!(text.find("News from colleagues").unwrap() < text.find("Reports from your team").unwrap(), "news comes first: {text}");
        assert!(!text.contains('\u{2014}'), "{text}");
    }

    #[test]
    fn a_piece_of_works_full_state_keeps_within_its_caps() {
        let now = chrono::Utc::now();
        let work = Work {
            id: "w1".into(),
            title: "Café menu".into(),
            owner: "e2".into(),
            state: WorkState::Done,
            created_at: now,
            run_id: "r1".into(),
            closed_at: Some(now),
            result: Some(format!("Printed. {}", "é".repeat(400))),
        };
        let steps = (0..10).map(|i| Step { who: "Bo".into(), asked: format!("Price dish {i}."), state: StepState::of(RunState::Running) }).collect();
        let cards = (0..9).map(|i| Card::new(&format!("Approve dish {i}?"), None, Some(format!("dish-{i}")), CardAsk::Question)).collect();
        let reports = (0..5).map(|i| ("Bo".to_string(), now, format!("Report {i}."))).collect();
        let v = WorkView { work, owner: "Ada".into(), mine: false, steps, checks: vec![], cards, reports, waiters: vec![], touched: now };
        let tz = chrono_tz::UTC;
        let text = work_state(&v, "This run is part of the work", &tz);
        let head = text.lines().next().unwrap();
        assert!(head.starts_with("This run is part of the work \"Café menu\" (work id `w1`), Ada's, started "), "{head}");
        assert!(head.ends_with(&format!(": Printed. {}...", "é".repeat(291))), "cut by characters: {head}");
        assert!(text.contains("- Bo, working: Price dish 7.\n- (2 more left out)\n"), "{text}");
        assert!(text.contains("- Approve dish 7? (key `dish-7`)\n- (1 more left out)\n"), "{text}");
        assert!(text.ends_with(&("- Bo, ".to_string() + &office_time(now, &tz) + ": Report 2.")), "the newest 3 reports: {text}");
        assert!(!text.contains("Report 3."), "{text}");
        let line = work_line(&v, &tz);
        assert!(line.starts_with("\"Café menu\" (work id `w1`), Ada's. Hand-offs open with Bo. Waits on: card `dish-0`; card `dish-1`; card `dish-2`; 6 more. Last touched "), "{line}");
        assert!(!text.contains('\u{2014}') && !line.contains('\u{2014}'));
    }

    #[test]
    fn a_check_or_routine_hears_the_latest_news_already_seen_in_an_earlier_run() {
        let now = chrono::Utc::now();
        let seen = (0..12).map(|i| (now - chrono::Duration::minutes(i), "Ada".to_string(), format!("Order {i} is cancelled."))).collect();
        let mut s = snap();
        s.opening = Some(Opening { now, since: Some(now - chrono::Duration::hours(1)), news_seen: seen, ..Opening::default() });
        let check = first_message(&s, &run(scheduled("check:c1", true)));
        assert!(check.contains("\n\nNews from colleagues since this check was set. It may settle what this run would do or ask:\n- Ada, "), "{check}");
        assert!(check.contains(", already seen in an earlier run: Order 0 is cancelled.\n"), "{check}");
        assert!(check.contains(": Order 9 is cancelled.\n- (2 older entries left out)"), "newest first, at most 10: {check}");
        assert!(!check.contains("Order 10"), "{check}");
        let routine = first_message(&s, &run(scheduled("s1", true)));
        assert!(routine.contains("\n\nNews from colleagues since this routine last ran or was set. It may settle what this run would do or ask:\n"), "{routine}");
        assert!(!routine.contains('\u{2014}'), "{routine}");
    }

    #[test]
    fn quiet_runs_fold_into_one_line_per_routine() {
        let mut o = now_opening(None);
        for i in 0..47 {
            o.work.push(done(scheduled("s1", true), 10 + i, &format!("Nothing new in run {i}.")));
        }
        let mut flagged = done(scheduled("s1", true), 5, "Found a renewal notice.");
        flagged.needs_you = vec!["The domain renews on Friday.".into()];
        o.work.insert(0, flagged);
        o.parents = [o.work[3].id.clone(), o.work[9].id.clone()].into();
        let run = Run::new("e1", RunKind::Manual, "Go.".into(), chrono::Utc::now());
        let text = first_message(&snapshot(Some(o), false), &run);
        let fold = text.lines().find(|l| l.contains("quiet runs")).unwrap();
        assert!(fold.starts_with("- Inbox sweep: 47 quiet runs since "), "{fold}");
        assert!(fold.contains(", 2 reached someone. Latest (") && fold.ends_with("): Nothing new in run 0."), "{fold}");
        let raised = text.lines().find(|l| l.contains("(you raised: The domain renews on Friday.)")).unwrap();
        assert!(raised.contains("scheduled 'Inbox sweep': Found a renewal notice."), "{raised}");
        assert_eq!(text.lines().filter(|l| l.starts_with("- ")).count(), 2, "{text}");

        let mut o = now_opening(None);
        o.work = (0..3).map(|i| done(scheduled("s1", true), 10 + i, "Nothing new.")).collect();
        let text = first_message(&snapshot(Some(o), false), &run);
        assert!(text.contains("3 quiet runs since ") && text.contains(", none reached anyone. Latest ("), "{text}");
    }

    #[test]
    fn a_reports_routine_folds_into_one_team_line_quiet_or_not() {
        let mut o = now_opening(None);
        let mut drafts = |id: &str, quiet: bool, mins: i64, summary: &str| {
            let mut r = done(RunKind::Scheduled { schedule_id: id.into(), slot: chrono::Utc::now(), label: "Café drafts".into(), quiet, model: None, effort: None, review: false, office: false }, mins, summary);
            r.employee_id = "e2".into();
            o.team.push(("Bo".into(), r));
        };
        for i in 0..5 {
            drafts("s1", false, 30 + i, &format!("Drafted {i} replies for the café."));
        }
        drafts("s2", true, 20, "Nothing new.");
        drafts("s2", true, 25, "Nothing new.");
        let mut failed = done(RunKind::Delegated { parent_run_id: "r0".into() }, 10, "");
        (failed.state, failed.error, failed.employee_id) = (RunState::Failed, Some("Login expired.".into()), "e2".into());
        o.team.push(("Bo".into(), failed));
        let run = Run::new("e1", RunKind::Manual, "Go.".into(), chrono::Utc::now());
        let text = first_message(&snapshot(Some(o), false), &run);
        let team: Vec<&str> = text.lines().skip_while(|l| !l.starts_with("From your team")).skip(1).take_while(|l| l.starts_with("- ")).collect();
        assert_eq!(team.len(), 3, "{text}");
        assert!(team.iter().any(|l| l.starts_with("- Bo, Café drafts: 5 runs since ") && l.ends_with("): Drafted 0 replies for the café.")), "{team:?}");
        assert!(team.iter().any(|l| l.starts_with("- Bo, Café drafts: 2 quiet runs since ")), "{team:?}");
        assert!(team.iter().any(|l| l.contains("delegated by your manager") && l.contains("did not finish: Login expired.")), "{team:?}");
        assert!(!text.contains("Drafted 1 replies"), "{text}");
    }

    #[test]
    fn a_long_report_keeps_its_start_and_its_end() {
        let mut o = now_opening(None);
        let summary = format!("Reconciled the accounts. {}**Still open:** the bank has not confirmed the transfer.", "Checked every line twice. ".repeat(35));
        assert!(summary.chars().count() > 900);
        o.work = vec![done(RunKind::Manual, 30, &summary)];
        let run = Run::new("e1", RunKind::Manual, "Go.".into(), chrono::Utc::now());
        let text = first_message(&snapshot(Some(o), false), &run);
        let line = text.lines().find(|l| l.contains("Reconciled the accounts.")).unwrap();
        assert!(line.contains(" ... ") && line.ends_with("**Still open:** the bank has not confirmed the transfer."), "{line}");
        assert_eq!(ends("short", 150), "short");
    }

    #[test]
    fn a_quiet_routine_with_nothing_new_gets_no_note() {
        let quiet = Run::new("e1", scheduled("s1", true), "Sweep the inbox.".into(), chrono::Utc::now());
        let since = Some(chrono::Utc::now() - chrono::Duration::minutes(15));
        assert_eq!(first_message(&snapshot(Some(now_opening(since)), false), &quiet), quiet.prompt);
        let loud = Run::new("e1", scheduled("s2", false), "Write the weekly report.".into(), chrono::Utc::now());
        let text = first_message(&snapshot(Some(now_opening(since)), false), &loud);
        let note = text.split_once("\n\n").unwrap().1;
        assert!(note.starts_with("Now: ") && note.contains(".\n</omega-star>"), "only the time: {text}");
        assert_eq!(first_message(&snapshot(None, false), &quiet), quiet.prompt, "no note at all");
    }

    #[test]
    fn colleagues_waits_show_in_every_run_soonest_first_and_a_resumed_turn_gets_only_new_ones() {
        let now = chrono::Utc::now();
        let since = now - chrono::Duration::hours(1);
        let wait = |i: i64| Check {
            id: format!("w{i}"),
            employee_id: "e2".into(),
            what: format!("Reply from the supplier Northwind to quote {i}"),
            how: "Search the support inbox".into(),
            due_at: now + chrono::Duration::days(30 - i),
            state: CheckState::Open,
            created_at: if i == 4 { now - chrono::Duration::minutes(10) } else { now - chrono::Duration::days(2) },
            run_id: None,
            closed_at: None,
            result: None,
            pr: None,
            wait: Some(Wait::default()),
            work: None,
        };
        let opening = || Opening { waits: (0..12).map(|i| ("Bo".to_string(), wait(i))).collect(), ..now_opening(Some(since)) };
        let heading = "Colleagues are waiting for these from outside the office. If one turns up in this run, hand it over with `arrived`, whoever ends up dealing with it:\n- Bo, since ";

        // A quiet routine with nothing else new still sees every wait, so what turns up in its work reaches its owner.
        let quiet = first_message(&snapshot(Some(opening()), false), &run(scheduled("s1", true)));
        assert!(quiet.contains(heading), "{quiet}");
        assert!(quiet.contains(": Reply from the supplier Northwind to quote 11 (wait id `w11`)\n- Bo, since "), "{quiet}");
        assert!(quiet.find("(wait id `w11`)").unwrap() < quiet.find("(wait id `w10`)").unwrap(), "soonest first: {quiet}");
        assert!(quiet.contains("(wait id `w2`)\n- (2 more left out)"), "at most 10: {quiet}");
        assert!(!quiet.contains("`w1`") && !quiet.contains("`w0`"), "{quiet}");
        assert!(!quiet.contains("Now: "), "nothing else is new: {quiet}");
        assert_eq!(first_message(&snapshot(Some(opening()), false), &run(scheduled("s1", true))), quiet, "the same every time");

        let turn = first_message(&snapshot(Some(opening()), true), &run(RunKind::Reply { to_run_id: "r0".into(), label: "Sweep".into(), task: true, card: false }));
        assert!(
            turn.contains("Colleagues started waiting for these from outside the office since your last turn here. If one turns up in this run, hand it over with `arrived`, whoever ends up dealing with it:\n- Bo, since "),
            "{turn}"
        );
        assert!(turn.contains(": Reply from the supplier Northwind to quote 4 (wait id `w4`)"), "{turn}");
        assert!(!turn.contains("`w11`") && !turn.contains("left out"), "only the wait set since its last turn: {turn}");
        assert!(!quiet.contains('\u{2014}') && !turn.contains('\u{2014}'));
    }
}
