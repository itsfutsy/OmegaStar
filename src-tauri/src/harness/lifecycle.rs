//! The same parent turn boundaries govern live runs and crash recovery.
use super::{Helper, Outcome, Update};
use crate::model::*;
use std::{
    collections::{HashMap, HashSet},
    io::{Read, Seek, SeekFrom},
    path::Path,
};

#[derive(Default, PartialEq)]
enum Phase {
    #[default]
    Starting,
    Working,
    BetweenTurns,
}

#[derive(Default)]
pub struct Attempt {
    phase: Phase,
    outcome: Option<Outcome>,
    pub spent: Vec<super::Spend>,
    pub tokens: Vec<ModelTokens>,
    pub context: Option<u64>,
    pub limited: Option<Ts>,
    tasks: TaskWatch,
    orphans: Orphans,
    rewrite: Rewrite,
}

impl Attempt {
    pub fn observe(&mut self, update: &mut Update) {
        self.orphans.observe(update);
        self.rewrite.settle(update);
        self.context = update.context.or(self.context);
        self.limited = update.limited.or(self.limited);
        self.spent.extend(update.spend);
        add_tokens(&mut self.tokens, &update.tokens);
        update.events.retain(|event| self.tasks.keep(event));
        if update.active || update.replayed.is_some() || update.events.iter().any(|e| matches!(e, RunEvent::Heard { .. } | RunEvent::Attempt { .. })) {
            self.phase = Phase::Working;
        }
        if let Some(next) = update.outcome.take() {
            self.phase = Phase::BetweenTurns;
            self.outcome = Some(match self.outcome.take() {
                Some(prev) => merge_outcome(prev, next),
                None => next,
            });
        }
    }

    pub fn between_turns(&self) -> bool {
        self.phase == Phase::BetweenTurns
    }

    /// The sub-agents that finished while helpers they started were still working, by name (`Orphans`), each only
    /// the first time it is taken.
    pub fn take_unfinished(&mut self) -> Vec<String> {
        let o = &mut self.orphans;
        let new = o.left[o.taken..].to_vec();
        o.taken = o.left.len();
        new
    }

    /// The helpers still working at its last line, as the live run waits for them.
    pub fn helpers(&self) -> &[Helper] {
        &self.orphans.working
    }

    /// A restart cannot recover an exit code. Only a completed parent
    /// segment with no later work is eligible for settlement.
    pub fn recovered_outcome(self) -> Option<Outcome> {
        self.outcome.filter(|_| self.phase == Phase::BetweenTurns)
    }

    pub fn finish(&mut self, exit: Option<i32>, pending: bool) -> Option<Outcome> {
        let mut outcome = self.outcome.take()?;
        if outcome.ok && (!self.between_turns() || pending || exit != Some(0) && !self.rewrite.stood) {
            outcome.ok = false;
            outcome.text = "The employee stopped before finishing all messages.".into();
        }
        Some(outcome)
    }
}

/// A message held back (`HeldBack`), until the employee has written it again. When nothing comes of that (an error, a
/// limit, no words at all), the message goes out after all and the run ends well, as it would have had it not been held
/// back. Once the employee has taken in a newer message of yours, it is that one the turn answers, so nothing is kept.
#[derive(Default)]
struct Rewrite {
    /// The last message written.
    last: String,
    held: Option<String>,
    /// The last turn ended on a message that went out after all.
    stood: bool,
}

impl Rewrite {
    fn settle(&mut self, update: &mut Update) {
        if update.replayed.is_some() {
            self.held = None;
        }
        for at in 0..update.events.len() {
            match &mut update.events[at] {
                RunEvent::Attempt { .. } => *self = Self::default(),
                RunEvent::Text { text } => self.last.clone_from(text),
                RunEvent::HeldBack => self.held = Some(self.last.clone()),
                RunEvent::Heard { .. } => self.held = None,
                RunEvent::Result { ok, text, .. } => {
                    let unsaid = !*ok || text.trim().is_empty();
                    let held = self.held.take().filter(|_| unsaid);
                    self.stood = held.is_some();
                    let Some(held) = held else { continue };
                    (*ok, *text) = (true, held.clone());
                    if let Some(o) = &mut update.outcome {
                        (o.ok, o.limit, o.text) = (true, None, held.clone());
                    }
                    update.events.insert(at, RunEvent::Text { text: held });
                    return;
                }
                _ => {}
            }
        }
    }
}

/// Sorts the task events `parse_line` cannot judge from one line: a task's progress and end name only
/// its id, so whether it is a sub-agent is known from having seen it start.
#[derive(Default)]
pub struct TaskWatch {
    agents: HashSet<String>,
    ended: HashSet<String>,
}

impl TaskWatch {
    pub fn keep(&mut self, ev: &RunEvent) -> bool {
        match ev {
            RunEvent::Attempt { .. } => {
                self.agents.clear();
                self.ended.clear();
                true
            }
            RunEvent::TaskStarted { task_id, .. } => !self.ended.contains(task_id) && self.agents.insert(task_id.clone()),
            RunEvent::TaskProgress { task_id, .. } => self.agents.contains(task_id),
            RunEvent::TaskEnded { task_id, .. } => self.agents.remove(task_id) && self.ended.insert(task_id.clone()),
            _ => true,
        }
    }
}

/// Sub-agents that finished while helpers they started were still working. A sub-agent is done once it answers, and
/// nothing wakes it when those helpers finish: their notices go to the employee, so what they found is left unless
/// the employee finishes the sub-agent's work itself, which the run then sends it back to do. A sub-agent never
/// named is left out.
#[derive(Default)]
pub struct Orphans {
    /// Each sub-agent's and helper's name, by task id.
    names: HashMap<String, String>,
    /// The helpers still working, as the latest list had them.
    working: Vec<Helper>,
    ended: HashSet<String>,
    /// The sub-agents that finished first, by name, each once.
    left: Vec<String>,
    /// How many of `left` were taken (`Attempt::take_unfinished`).
    taken: usize,
}

impl Orphans {
    pub fn observe(&mut self, update: &Update) {
        for ev in &update.events {
            match ev {
                RunEvent::Attempt { .. } => *self = Self::default(),
                RunEvent::TaskStarted { task_id, name, .. } => {
                    self.names.entry(task_id.clone()).or_insert_with(|| name.clone());
                }
                RunEvent::TaskEnded { task_id, .. } => {
                    self.ended.insert(task_id.clone());
                }
                _ => {}
            }
        }
        if let Some(helpers) = &update.helpers {
            // One that leaves the list has ended, whether or not its end was reported.
            let gone: Vec<String> = self.working.iter().filter(|h| !helpers.iter().any(|n| n.task_id == h.task_id)).map(|h| h.task_id.clone()).collect();
            self.ended.extend(gone);
            // The list's name, as the helpers Claude Code or OmegaStar stops are named.
            for h in helpers {
                self.names.insert(h.task_id.clone(), h.name.clone());
            }
            self.working = helpers.clone();
        }
        for h in &self.working {
            let Some(name) = h.parent.as_ref().filter(|p| self.ended.contains(*p)).and_then(|p| self.names.get(p)) else { continue };
            if !self.left.contains(name) {
                self.left.push(name.clone());
            }
        }
    }
}

/// Keeps only the newest `TaskProgress` of each task: they arrive many times a second and each one
/// replaces the last.
pub fn coalesce_progress(events: &mut Vec<RunEvent>) {
    let mut seen = HashSet::new();
    events.reverse();
    events.retain(|ev| match ev {
        RunEvent::Attempt { .. } => {
            seen.clear();
            true
        }
        RunEvent::TaskProgress { task_id, .. } => seen.insert(task_id.clone()),
        _ => true,
    });
    events.reverse();
}

/// The bytes from which a text is worth more than one core.
const LONG: usize = 256 << 10;

/// How much of a transcript is read at a time. From 4 MB up, the app is left holding several times more memory than
/// the events it keeps.
const PIECE: u64 = 1 << 20;

/// A transcript as read so far. Reading on takes in only the lines written since.
#[derive(Default)]
pub struct Replay {
    watch: TaskWatch,
    rewrite: Rewrite,
    events: Vec<RunEvent>,
    /// How many bytes of the transcript `events` covers.
    read: u64,
}

impl Replay {
    /// Reads on in the file at `path`, as `read_on` does.
    pub fn read_file(&mut self, path: &Path, home: &Path) -> std::io::Result<&[RunEvent]> {
        self.read_on(std::fs::File::open(path)?, home)
    }

    /// Reads on to the end of `transcript`, and gives everything in it. One shorter than what was read is another
    /// file, so it is read from its start. A last line still being written is left for the next read.
    pub(super) fn read_on(&mut self, mut transcript: impl Read + Seek, home: &Path) -> std::io::Result<&[RunEvent]> {
        if transcript.seek(SeekFrom::End(0))? < self.read {
            *self = Self::default();
        }
        transcript.seek(SeekFrom::Start(self.read))?;
        let mut text = vec![];
        while transcript.by_ref().take(PIECE).read_to_end(&mut text)? > 0 {
            let whole = text.iter().rposition(|b| *b == b'\n').map_or(0, |at| at + 1);
            self.take_in(&text[..whole], home)?;
            text.drain(..whole);
        }
        if serde_json::from_slice::<serde::de::IgnoredAny>(&text).is_ok() {
            self.take_in(&text, home)?;
        }
        coalesce_progress(&mut self.events);
        Ok(&self.events)
    }

    fn take_in(&mut self, lines: &[u8], home: &Path) -> std::io::Result<()> {
        let text = std::str::from_utf8(lines).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        for mut record in read_records(text, home) {
            self.rewrite.settle(&mut record);
            let watch = &mut self.watch;
            self.events.extend(record.events.into_iter().filter(|e| !matches!(e, RunEvent::TextDelta { .. }) && watch.keep(e)));
        }
        self.read += lines.len() as u64;
        Ok(())
    }
}

#[cfg(test)]
pub fn replay(transcript: &str, home: &Path) -> Vec<RunEvent> {
    Replay::default().read_on(std::io::Cursor::new(transcript), home).unwrap().to_vec()
}

/// Every line of `text` read, in order. A long text, such as a big job's whole log, is shared out over the cores.
fn read_records(text: &str, home: &Path) -> Vec<Update> {
    let read = |lines: &[&str]| lines.iter().map(|line| super::read_record(line, home)).collect::<Vec<_>>();
    let lines: Vec<&str> = text.lines().collect();
    if text.len() < LONG {
        return read(&lines);
    }
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    std::thread::scope(|s| {
        let shares: Vec<_> = lines.chunks(lines.len().div_ceil(cores)).map(|share| s.spawn(move || read(share))).collect();
        shares.into_iter().flat_map(|share| share.join().unwrap()).collect()
    })
}

/// One line of at most 200 characters.
fn one_liner(text: &str) -> bool {
    let t = text.trim();
    !t.contains('\n') && t.chars().count() <= 200
}

/// Joins two result segments of one run: a message steered into a working turn ends it with a result
/// of its own, and so does a background task's notice the run answers after its turn. A trailing one-liner
/// is added to a real report instead of replacing it, and so is what answered a notice: the report that
/// answered you stays first. The answer to a later notice takes the place of the answer to an earlier one, which
/// was progress ("two of five are done"): the report ends with the latest word. A notice that failed after the
/// report succeeded, a limit included, leaves the run as the report left it: its work was done.
///
/// A segment that failed stays the run's failure through a later one with nothing to say, such as a notice Claude
/// Code closes unanswered: that is no report. And what it said is its error, never the start of a later report.
pub fn merge_outcome(prev: Outcome, next: Outcome) -> Outcome {
    let mut denials = prev.denials;
    denials.extend(next.denials);
    let turns = prev.turns + next.turns;
    if next.notice && !next.ok && prev.ok {
        return Outcome { turns, denials, limit: None, ..prev };
    }
    let recovered = next.ok && !prev.ok;
    if recovered && next.text.trim().is_empty() {
        return Outcome { turns, denials, ..prev };
    }
    let (said, before) = if recovered { (String::new(), None) } else { (prev.text, prev.before_notice) };
    let (text, before_notice) = if next.text.trim().is_empty() {
        (said, before)
    } else if next.notice {
        let report = before.unwrap_or(said);
        let text = if report.trim().is_empty() { next.text } else { format!("{report}\n\n{}", next.text) };
        (text, Some(report))
    } else if one_liner(&next.text) && !one_liner(&said) {
        (format!("{said}\n\n{}", next.text), None)
    } else {
        (next.text, None)
    };
    Outcome { ok: next.ok, text, subtype: next.subtype, turns, duration_ms: next.duration_ms, denials, limit: next.limit, notice: next.notice, before_notice }
}

/// Rebuild the current attempt from its journal slice. Completed segments
/// still contribute usage when later work was interrupted.
pub fn recover_attempt(transcript: &str, home: &Path) -> Attempt {
    let mut attempt = Attempt::default();
    for line in transcript.lines() {
        let mut update = super::read_record(line, home);
        attempt.observe(&mut update);
    }
    attempt
}

#[cfg(test)]
pub fn transcript_outcome(transcript: &str, home: &Path) -> Option<Outcome> {
    recover_attempt(transcript, home).recovered_outcome()
}
