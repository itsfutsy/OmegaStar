//! The rules of tidying: when an employee is due one, and how a tidy is kept from losing what the
//! person taught. Pure functions over findings and text; the Office runs them.

use crate::model::*;
use crate::own_skills::{self, Snapshot};
use std::borrow::Borrow;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::Path;

/// No automatic tidy starts within this long of the last one, whatever the reason, so a busy week is one tidy.
const COOLDOWN_DAYS: i64 = 7;
/// Automatic tidies wait while the plan's windows are this full: real work comes first.
const HOLD_FIVE_HOUR_PERCENT: f64 = 70.0;
const HOLD_SEVEN_DAY_PERCENT: f64 = 85.0;
/// How many of your words a tidy is handed to check against, oldest first: the rest wait for the next.
pub const TAUGHT_LIMIT: usize = 40;
/// How many characters of each of your words a tidy's brief shows: a longer message is kept whole in a file it names.
pub const TAUGHT_CHARS: usize = 500;
/// How far back the one-time recovery looks for words of yours an older build's tidies may have skipped (`skipped`).
const RECOVER_DAYS: i64 = 90;

/// What identifies a finding from one check to the next. A company page finding is the whole page, so it is
/// told apart by what it found: a page you turned down waits until it has more lines to tidy or grows.
fn key(f: &HealthFinding) -> String {
    let what = if f.file.as_deref() == Some(crate::health::PAGE) { without_line_numbers(&f.detail) } else { String::new() };
    format!("{:?}|{}|{}{what}", f.kind, f.skill.as_deref().unwrap_or(""), f.file.as_deref().unwrap_or(""))
}

/// `detail` without the "line 12: " it cites: a line added above moves those, not what was found.
fn without_line_numbers(detail: &str) -> String {
    let mut parts = detail.split("line ");
    let mut out = parts.next().unwrap_or_default().to_string();
    for part in parts {
        let digits = part.chars().take_while(char::is_ascii_digit).count();
        match part[digits..].strip_prefix(": ") {
            Some(rest) if digits > 0 => out += rest,
            _ => out = format!("{out}line {part}"),
        }
    }
    out
}

pub fn signature(findings: &[HealthFinding]) -> Vec<String> {
    findings.iter().map(key).collect::<BTreeSet<_>>().into_iter().collect()
}

/// How a signature records the size a tidy left a place at: `size|<skill>|<file>|<size>`, as `size` measures it.
const SIZE: &str = "size|";

/// The file a finding points to, as `<skill>|<file>` (no skill for a notes file).
fn place(f: &HealthFinding) -> Option<String> {
    Some(format!("{}|{}", f.skill.as_deref().unwrap_or(""), f.file.as_deref()?))
}

/// How big the thing at `place` is: the characters a file holds, or for a folder (a place ending in `/`) the bytes
/// of its old files (`health::old_files`). `None` when it is gone.
fn size(employee_dir: &Path, place: &str) -> Option<usize> {
    let (skill, file) = place.split_once('|')?;
    let path = if skill.is_empty() { employee_dir.join(file) } else { own_skills::skills_dir(employee_dir).join(skill).join(file) };
    if file.ends_with('/') {
        let old: u64 = path.is_dir().then(|| crate::health::old_files(&path, chrono::Utc::now()).values().sum())?;
        return Some(usize::try_from(old).unwrap_or(usize::MAX));
    }
    fs::read_to_string(path).ok().map(|t| t.chars().count())
}

/// How many characters the skill file `skill`/`file` holds now; `None` when it is gone.
pub fn file_size(employee_dir: &Path, skill: &str, file: &str) -> Option<usize> {
    size(employee_dir, &format!("{skill}|{file}"))
}

/// Whether something `then` big grew by more than half to `now`: what makes a file a tidy already looked at worth
/// looking at again.
pub fn grew_by_half(then: usize, now: usize) -> bool {
    now * 2 > then * 3
}

/// Words in a proposal line that propose splitting a skill.
const SPLIT_WORDS: [&str; 5] = ["split", "break up", "break it up", "breaking up", "into two"];

/// Whether the word `w`, case folded, says no: "not", "never", "without", "don't" and the like. Pure.
pub(crate) fn is_negation(w: &str) -> bool {
    let w = w.replace('’', "'");
    matches!(w.as_str(), "no" | "not" | "never" | "without" | "cannot" | "nor" | "none" | "nothing" | "nobody" | "dont" | "doesnt" | "cant" | "wont" | "isnt" | "arent" | "didnt" | "shouldnt" | "mustnt")
        || w.ends_with("n't")
}

/// The words of `text` in order, as they are written: letters and digits, with an apostrophe inside a word kept
/// ("don't"). Pure.
pub(crate) fn words(text: &str) -> Vec<&str> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '\'' || c == '’')).map(|w| w.trim_matches(['\'', '’'])).filter(|w| !w.is_empty()).collect()
}

/// Whether the proposal line `line` proposes splitting the skill `skill`: after one of `SPLIT_WORDS` the first skill it
/// names (in backticks, or bare right after the word) is `skill`, and no word before it says no ("Do not split").
/// Pure.
fn proposes_split(line: &str, skill: &str) -> bool {
    line.char_indices().any(|(i, _)| {
        let Some(word) = SPLIT_WORDS.iter().find(|w| line[i..].get(..w.len()).is_some_and(|s| s.eq_ignore_ascii_case(w))) else { return false };
        let starts_word = !line[..i].chars().next_back().is_some_and(char::is_alphanumeric);
        if !starts_word || words(&line[..i]).iter().any(|w| is_negation(&w.to_lowercase())) {
            return false;
        }
        let rest = &line[i + word.len()..];
        match rest.split('`').nth(1) {
            Some(named) => named.trim() == skill,
            None => rest.split_whitespace().next().is_some_and(|w| w.trim_matches(|c: char| !crate::health::is_name_char(c)) == skill),
        }
    })
}

/// Whether `line` starts with the skill name `skill`, bare, in backticks or in bold, after an optional list marker
/// ("- ", "* ", "2. "): the form a tidy is asked to give its reason in. A longer name is not it. Pure.
fn starts_with_name(line: &str, skill: &str) -> bool {
    let l = line.trim_start();
    let digits = l.chars().take_while(char::is_ascii_digit).count();
    let l = match (l.strip_prefix(['-', '+']), l[digits..].strip_prefix(['.', ')'])) {
        (Some(rest), _) => rest,
        (None, Some(rest)) if digits > 0 => rest,
        _ => l.strip_prefix("* ").unwrap_or(l),
    };
    let l = l.trim_start().trim_start_matches(['`', '*']);
    l.strip_prefix(skill).is_some_and(|rest| !rest.chars().next().is_some_and(crate::health::is_name_char))
}

/// Whether `line`, already about the skill, is about its file `file`: a file other than SKILL.md only when the line
/// names it, and SKILL.md when the line names it or names none of `others`, the skill's other files the tidy was shown
/// getting long. Pure.
fn about_file(line: &str, file: &str, others: &[String]) -> bool {
    let mentions = crate::health::mentions;
    if file == "SKILL.md" {
        mentions(line, file) || !others.iter().any(|o| mentions(line, o))
    } else {
        mentions(line, file)
    }
}

/// What a tidy decided about the file `file` of the skill `skill`, which it was shown getting long, and in whose words:
/// split when a line of its proposal proposes splitting it (`proposes_split`, that line), and otherwise, with the
/// last line of its report that starts with the skill's name as the reason, reduced when the file is shorter than the
/// `before` the tidy started from, or kept. A file other than SKILL.md must be named in the line too, and a line that
/// names only `others`, the skill's other long files, is not about SKILL.md. `None` when it said nothing about the
/// file in those forms, so the file keeps whatever was decided before. A reason is cut to 300 characters. Pure.
pub fn size_decision(skill: &str, file: &str, others: &[String], before: Option<usize>, now: usize, report: &str, proposed: Option<&str>) -> Option<(SizeOutcome, String)> {
    let reason = |line: &str| crate::claude::clip(line.trim(), 300);
    if let Some(line) = proposed.into_iter().flat_map(str::lines).find(|l| proposes_split(l, skill) && about_file(l, file, others)) {
        return Some((SizeOutcome::Split, reason(line)));
    }
    let line = report.lines().rfind(|l| starts_with_name(l, skill) && about_file(l, file, others))?;
    let outcome = if before.is_some_and(|b| now < b) { SizeOutcome::Reduced } else { SizeOutcome::Kept };
    Some((outcome, reason(line)))
}

fn role_place(slug: &str) -> String {
    format!("{slug}|SKILL.md")
}

/// How big each place a finding points to is now (`size`), and the role skill `slug`, by place.
pub fn sizes(employee_dir: &Path, slug: &str, findings: &[HealthFinding]) -> BTreeMap<String, usize> {
    findings.iter().filter_map(place).chain([role_place(slug)]).filter_map(|p| Some((p.clone(), size(employee_dir, &p)?))).collect()
}

/// Adds to a finished tidy's signature how big it left each place it was shown (`size`), and the role skill, so a
/// later look can tell whether one grew back.
pub fn note_sizes(signature: &mut Vec<String>, employee_dir: &Path, slug: &str) {
    signature.retain(|s| !s.starts_with(SIZE));
    let places: BTreeSet<String> =
        signature.iter().filter_map(|k| k.split_once('|').map(|(_, p)| p.to_string())).filter(|p| !p.ends_with('|')).chain([role_place(slug)]).collect();
    for p in places {
        if let Some(n) = size(employee_dir, &p) {
            signature.push(format!("{SIZE}{p}|{n}"));
        }
    }
}

/// The sizes a tidy's signature recorded, by place.
fn left(signature: &[String]) -> BTreeMap<&str, usize> {
    signature.iter().filter_map(|s| s.strip_prefix(SIZE)?.rsplit_once('|').and_then(|(p, n)| Some((p, n.parse().ok()?)))).collect()
}

/// A place as a tidy's reason names it: "`ada`", "`ada-invoices` / reference.md" or "`workspace/state.md`".
fn named(place: &str) -> String {
    match place.split_once('|') {
        Some(("", file)) => format!("`{file}`"),
        Some((skill, "SKILL.md")) => format!("`{skill}`"),
        Some((skill, file)) => format!("`{skill}` / {file}"),
        None => place.to_string(),
    }
}

pub struct Situation<'a> {
    pub now: Ts,
    pub findings: &'a [HealthFinding],
    /// When the last tidy was queued, and which findings it started with and file sizes it left, if it succeeded.
    pub last: Option<(Ts, &'a [String])>,
    /// Things the person taught that no finished tidy was handed yet.
    pub taught: usize,
    /// Of those, the ones from before the last tidy, which finished without room for them.
    pub backlog: usize,
    /// Rule lines the employee's runs wrote with nobody watching since their last tidy that was not an approved one.
    pub unattended: usize,
    /// The role skill's name.
    pub slug: &'a str,
    /// How long each flagged file and the role skill are now (`sizes`).
    pub sizes: &'a BTreeMap<String, usize>,
    /// The shared references their skills point to in which a line changed since their last tidy kept a copy.
    pub references: &'a [String],
    /// Whether the company page changed since their last tidy kept a copy, in a way that starts a tidy now.
    pub page_changed: bool,
}

/// Why a tidy should start whatever the cooldown: a flagged file, or a workspace's old files, grew by more than
/// half since the last tidy left it, or the role skill went past 2.5 times its comfortable size since then. A size the last tidy did not
/// record starts nothing, so a tidy that failed is not retried at once.
fn outgrown(s: &Situation) -> Option<String> {
    let left = left(s.last?.1);
    let grown: BTreeSet<String> = s
        .findings
        .iter()
        .filter_map(place)
        .filter(|p| matches!((left.get(p.as_str()), s.sizes.get(p)), (Some(then), Some(now)) if grew_by_half(*then, *now)))
        .collect();
    if !grown.is_empty() {
        let names: Vec<String> = grown.iter().map(|p| named(p)).collect();
        return Some(format!("{} grew by more than half since your last tidy", names.join(", ")));
    }
    let role = role_place(s.slug);
    let huge = |n: usize| n * 2 > crate::health::ROLE_CHARS * 5;
    match (left.get(role.as_str()), s.sizes.get(&role)) {
        (Some(then), Some(now)) if huge(*now) && !huge(*then) => Some("your role skill grew past 2.5 times its comfortable size".into()),
        _ => None,
    }
}

/// Why an automatic tidy should start now, if it should. A finding a tidy has already seen does not
/// start another: a long runbook the employee rightly kept whole is not a reason to tidy every day,
/// unless it grew a lot since (`outgrown`). An overdue check never starts one either: a due check is
/// work of its own, not something to tidy. A line changed in a shared reference starts one only for those whose
/// skills point to it, a line changed on the company page for anyone, and both wait out the week like any finding.
pub fn due(s: &Situation) -> Option<String> {
    if let Some(why) = outgrown(s) {
        return Some(why);
    }
    // The last tidy had no room for them all, so the rest come next rather than a week late.
    if s.backlog > 0 {
        return Some(format!("{} before your last tidy to confirm were taught into your skills", if s.backlog == 1 { "1 thing you were told".to_string() } else { format!("{} things you were told", s.backlog) }));
    }
    if let Some((at, _)) = s.last {
        if s.now - at < chrono::Duration::days(COOLDOWN_DAYS) {
            return None;
        }
    }
    let known: HashSet<&str> = s.last.map(|(_, sig)| sig.iter().map(String::as_str).collect()).unwrap_or_default();
    let fresh = s.findings.iter().filter(|f| f.kind != HealthKind::OverdueCheck && !known.contains(key(f).as_str())).count();
    if fresh > 0 {
        return Some(format!("{fresh} {} to tidy since the last look", if fresh == 1 { "thing" } else { "things" }));
    }
    if let Some((last, rest)) = s.references.split_last() {
        let names = if rest.is_empty() { format!("reference {last}") } else { format!("references {} and {last}", rest.join(", ")) };
        return Some(format!("the shared {names} you use changed since your last tidy"));
    }
    if s.page_changed {
        return Some("the company page changed since your last tidy".into());
    }
    if s.taught > 0 {
        return Some(format!("{} to confirm were taught into your skills", if s.taught == 1 { "1 thing you were told".to_string() } else { format!("{} things you were told", s.taught) }));
    }
    if s.unattended > 0 {
        return Some(format!("{} your runs wrote with nobody watching", if s.unattended == 1 { "1 rule".to_string() } else { format!("{} rules", s.unattended) }));
    }
    None
}

/// Whether the cooldown since a tidy queued at `last` is over by `now`, so another may start whatever it finds.
pub fn rested(last: Ts, now: Ts) -> bool {
    now - last >= chrono::Duration::days(COOLDOWN_DAYS)
}

/// Whether the plan's windows leave room for an automatic tidy. Unknown usage does not hold one.
pub fn room_for_a_tidy(usage: &UsageLimits) -> bool {
    let under = |w: &Option<UsageWindow>, limit: f64| w.as_ref().map(|w| w.percent < limit).unwrap_or(true);
    !usage.subscription || (under(&usage.five_hour, HOLD_FIVE_HOUR_PERCENT) && under(&usage.seven_day, HOLD_SEVEN_DAY_PERCENT))
}

// ---------------------------------------------------------------- what a tidy is handed of what you said

/// A tidy's share of your words: the oldest `TAUGHT_LIMIT` of `fresh` (said since tidies last got through), then as many
/// of `recovered` (`skipped`) as there is room for, together in the order you said them. Returns them, how many wait
/// in all, these included, and what to record once the tidy succeeds.
pub fn batch(mut fresh: Vec<Teaching>, mut recovered: Vec<Teaching>) -> (Vec<Teaching>, usize, Handed) {
    let told = fresh.len() + recovered.len();
    fresh.truncate(TAUGHT_LIMIT);
    recovered.truncate(TAUGHT_LIMIT - fresh.len());
    let handed = Handed { through: fresh.last().map(TaughtCursor::after), recovered: recovered.iter().map(|s| s.id.clone()).collect() };
    fresh.append(&mut recovered);
    fresh.sort_by(|a, b| (a.at, &a.id).cmp(&(b.at, &b.id)));
    (fresh, told, handed)
}

/// The runs of your words, up to `upto` and from the last `RECOVER_DAYS` before `now`, that tidies under an older build
/// may have skipped, so they are handed to a tidy once more. Those builds handed each tidy the newest `TAUGHT_LIMIT`
/// rows said since the last finished tidy of any kind, an approved one included though it is handed none, and only
/// then dropped blank messages and approval notes from them. They cut each message at `TAUGHT_CHARS`, and later kept
/// only the time of the last one handed, which loses any said at that same time. So it is what no tidy in `tidies`
/// (finished, oldest first) was handed under that rule, what was longer than a tidy saw, and what shares its time
/// with another message or with `upto`. `rows` is every message you sent them, in order, as `Teaching::counts` sees
/// them before it filters.
pub fn skipped(rows: &[Teaching], tidies: &[Run], upto: &TaughtCursor, now: Ts) -> Vec<String> {
    let approved = |r: &Run| matches!(r.kind, RunKind::Tidy { reason: TidyReason::Approved, .. });
    let mut handed: HashSet<&str> = HashSet::new();
    for (i, t) in tidies.iter().enumerate().filter(|(_, t)| !approved(t)) {
        let since = tidies[..i].iter().rev().map(|r| r.created_at).find(|at| *at < t.created_at);
        let until = t.started_at.unwrap_or(t.created_at);
        let range = rows.iter().filter(|s| since.is_none_or(|since| s.at > since) && s.at <= until);
        handed.extend(range.rev().take(TAUGHT_LIMIT).map(|s| s.id.as_str()));
    }
    let said: Vec<&Teaching> = rows.iter().filter(|s| s.counts()).collect();
    let mut at_once: BTreeMap<Ts, usize> = BTreeMap::new();
    for s in &said {
        *at_once.entry(s.at).or_default() += 1;
    }
    let shared = |s: &Teaching| (upto.id.is_none() && s.at == upto.at) || at_once[&s.at] > 1;
    let from = now - chrono::Duration::days(RECOVER_DAYS);
    said.into_iter()
        .filter(|s| upto.covers(s) && s.at >= from)
        .filter(|s| !handed.contains(s.id.as_str()) || s.text.chars().count() > TAUGHT_CHARS || shared(s))
        .map(|s| s.id.clone())
        .collect()
}

// ---------------------------------------------------------------- what was taught is protected

/// A bullet or line that holds something the person taught, and the heading it sits under.
#[derive(Debug, Clone, PartialEq)]
pub struct Taught {
    pub skill: String,
    pub file: String,
    pub heading: String,
    pub line: String,
}

/// Headings whose bullets are taught rules and preferences. A tidy may move them, never drop them.
fn is_taught_heading(heading: &str) -> bool {
    let h = heading.trim_start_matches('#').trim().to_lowercase();
    h.contains("standing preference") || h == "rules" || h.starts_with("rules ") || h.contains("taught") || h.contains("correction")
}

fn is_bullet(line: &str) -> bool {
    without_marker(line) != line.trim_start()
}

/// `line` without its list marker: "- ", "* ", "+ ", "3. " or "3) ". Pure.
pub(crate) fn without_marker(line: &str) -> &str {
    let t = line.trim_start();
    let after = t.strip_prefix(['-', '*', '+']).or_else(|| t.trim_start_matches(|c: char| c.is_ascii_digit()).strip_prefix(['.', ')']).filter(|_| t.starts_with(|c: char| c.is_ascii_digit())));
    after.and_then(|rest| rest.strip_prefix(' ')).unwrap_or(t)
}

/// Whether `line`, under `heading`, is a rule the person taught: a bullet under a taught heading, or any line that
/// carries a `(taught ...)` or `(confirmed by ...)` provenance mark. Pure.
pub(crate) fn is_rule(heading: &str, line: &str) -> bool {
    marked(line) || (is_bullet(line) && is_taught_heading(heading))
}

/// Where a line's provenance starts: "(taught 2026-09-20)" or "(confirmed by Ada 2026-09-20)".
fn mark_at(lower: &str) -> Option<usize> {
    ["(taught", "(confirmed by"].into_iter().filter_map(|m| lower.find(m)).min()
}

/// A line without its provenance: a "(taught 2026-09-20)" mark, or an older closing "(Ada, 5 Nov 2026)". The mark
/// is found in any case, and ASCII lowercasing keeps every byte where it was, so the cut falls on the same place.
pub(crate) fn body(line: &str) -> &str {
    without_dated_tail(&line[..mark_at(&line.to_ascii_lowercase()).unwrap_or(line.len())])
}

/// The words of a line, without its provenance: that is bookkeeping, and a rule folded into another line, or
/// given a new mark, keeps its meaning without it.
pub(crate) fn tokens(s: &str) -> BTreeSet<String> {
    let lower = s.to_lowercase();
    body(&lower).split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() >= 2).map(String::from).collect()
}

/// Whether `line` carries a `(taught ...)` or `(confirmed by ...)` provenance mark, in any case. Pure.
pub(crate) fn marked(line: &str) -> bool {
    let lower = line.to_lowercase();
    lower.contains("(taught ") || lower.contains("(confirmed by ")
}

/// Whether `line` carries any provenance: a `(taught ...)` or `(confirmed by ...)` mark, or an older closing
/// parenthetical with a date, such as "(Ada, 5 Nov 2026)", "(Ada, 5 Nov 2026)." or "(Ada, 5 Nov)". Pure.
pub(crate) fn provenance(line: &str) -> bool {
    let lower = line.to_lowercase();
    if mark_at(&lower).is_some() {
        return true;
    }
    let t = lower.trim_end().trim_end_matches(['.', ',', ';', ':']).trim_end();
    let Some(open) = t.ends_with(')').then(|| t.rfind('(')).flatten() else { return false };
    let tail = &t[open..];
    !dates(tail).is_empty() || day_and_month(tail)
}

/// Whether `s` names a day of a month with no year, as "4 Nov" or "Nov 4" do. Pure.
fn day_and_month(s: &str) -> bool {
    let words: Vec<&str> = s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let day = |w: &str| w.len() <= 2 && w.parse::<u32>().is_ok_and(|d| (1..=31).contains(&d));
    words.windows(2).any(|p| (day(p[0]) && month(p[1]).is_some()) || (month(p[0]).is_some() && day(p[1])))
}

/// Whether `line`'s words were already in `earlier`, the words (`tokens`) of each line a family held: there word for
/// word, moved, split, folded into another line or reworded, as the safety net finds a taught line. Leave lines of
/// fewer than three words out of `earlier`, as the safety net leaves them out. Pure.
pub fn said_before(line: &str, earlier: Vec<&BTreeSet<String>>) -> bool {
    let family = Family { lines: earlier };
    family.near(line) || family.keeps(line)
}

/// (heading, line) of every taught line in `text` (`is_rule`) with words enough to look for.
pub(crate) fn taught_lines(text: &str) -> Vec<(String, String)> {
    let mut out = vec![];
    let (mut heading, mut fence) = (String::new(), false);
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with("```") || t.starts_with("~~~") {
            fence = !fence;
            continue;
        }
        if fence {
            continue;
        }
        if t.starts_with('#') {
            heading = t.to_string();
            continue;
        }
        if is_rule(&heading, t) && tokens(t).len() >= 3 {
            out.push((heading.clone(), t.to_string()));
        }
    }
    out
}

/// Most of a clause's words must sit in one line of the family, or in a few pieces of the taught line, for the
/// clause to count as still there. A piece is a line this much of whose words are the taught line's.
const CLAUSE_MATCH_PERCENT: usize = 75;
/// A tidy may split a long rule into a few shorter lines; a clause spread wider than this is not found.
const CLAUSE_LINES: usize = 3;
/// A line this much of whose words sit in one line of the family was reworded, not dropped.
pub(crate) const NEAR_DUPLICATE_PERCENT: usize = 60;

/// The line without a closing parenthetical that holds a date, such as "(Ada, 5 Nov 2026)", before or after the
/// line's last full stop: it says when, not what, so two lines taught on the same day do not look alike for it.
fn without_dated_tail(line: &str) -> &str {
    let t = line.trim_end();
    let closed = t.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '.' | '!' | '?' | ';' | ','));
    match closed.ends_with(')').then(|| closed.rfind('(')).flatten() {
        Some(open) if !dates(&t[open..]).is_empty() => t[..open].trim_end(),
        _ => t,
    }
}

/// Whether two lines say nearly the same thing: most of the shorter one's words sit in the other. Lines of
/// fewer than three words say too little to compare.
pub(crate) fn near_duplicate(a: &str, b: &str) -> bool {
    let (a, b) = (tokens(a), tokens(b));
    let shorter = a.len().min(b.len());
    shorter >= 3 && a.intersection(&b).count() * 100 >= shorter * NEAR_DUPLICATE_PERCENT
}

/// The month a word names, in full or cut to three letters or more ("Nov", "Sept", "November").
pub(crate) fn month(word: &str) -> Option<u32> {
    const MONTHS: [&str; 12] = ["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december"];
    let w = word.to_lowercase();
    MONTHS.iter().position(|m| w.len() >= 3 && m.starts_with(&w)).map(|i| i as u32 + 1)
}

/// Every date written in `s` as `2026-11-05` or `5 Nov 2026`, in order. Days that share a month and year,
/// as in "4 and 5 Nov 2026", are each a date.
pub(crate) fn dates(s: &str) -> Vec<chrono::NaiveDate> {
    let words: Vec<&str> = s.split(|c: char| !(c.is_alphanumeric() || c == '-')).filter(|w| !w.is_empty()).collect();
    let mut out = vec![];
    for (i, w) in words.iter().enumerate() {
        if let Ok(d) = chrono::NaiveDate::parse_from_str(w, "%Y-%m-%d") {
            out.push(d);
            continue;
        }
        let year = words.get(i + 1).filter(|y| y.len() == 4).and_then(|y| y.parse::<i32>().ok());
        let (Some(month), Some(year)) = (month(w), year) else { continue };
        let mut days = vec![];
        for w in words[..i].iter().rev() {
            match w.parse::<u32>() {
                Ok(d) if w.len() <= 2 => days.push(d),
                _ if w.eq_ignore_ascii_case("and") && !days.is_empty() => {}
                _ => break,
            }
        }
        out.extend(days.into_iter().rev().filter_map(|d| chrono::NaiveDate::from_ymd_opt(year, month, d)));
    }
    out
}

/// The words of every line of the family after a run, for asking whether a line from before is still there. Each
/// line's words are owned, or borrowed from an index built once (`said_before`).
struct Family<L = BTreeSet<String>> {
    lines: Vec<L>,
}

impl Family {
    /// Leaves notes out: a rule moved into a notes file is out of reach of the skills.
    fn new(after: &Snapshot) -> Family {
        let lines = after.iter().filter(|((skill, _), _)| skill != own_skills::NOTES);
        Family { lines: lines.flat_map(|(_, t)| t.lines().map(tokens)).filter(|t| t.len() >= 3).collect() }
    }
}

impl<L: Borrow<BTreeSet<String>>> Family<L> {
    /// The words of each line.
    fn words(&self) -> impl Iterator<Item = &BTreeSet<String>> {
        self.lines.iter().map(Borrow::borrow)
    }

    /// Whether `line` is still in the family. A line is a few clauses (a rule, then the details behind it)
    /// and each must be found on its own, so a bullet split into a rule and a facts file, moved, folded
    /// into a longer bullet, split into a few shorter ones or lightly reworded is kept. A clause that was
    /// cut, or rewritten past recognition, is not.
    fn keeps(&self, line: &str) -> bool {
        let whole = tokens(line);
        let pieces: Vec<&BTreeSet<String>> = self.words().filter(|have| have.intersection(&whole).count() * 100 >= have.len() * CLAUSE_MATCH_PERCENT).collect();
        let wanted = clauses(line);
        let wanted = if wanted.is_empty() { vec![whole] } else { wanted };
        wanted.iter().all(|want| want.len() < 3 || self.words().any(|have| want.intersection(have).count() * 100 >= want.len() * CLAUSE_MATCH_PERCENT) || covers(want, &pieces))
    }

    /// Whether one line of the family is a near-duplicate of `line`: reworded in place, so putting
    /// the old wording back would say the same thing twice.
    fn near(&self, line: &str) -> bool {
        let want = tokens(line);
        want.len() >= 3 && self.words().any(|have| want.intersection(have).count() * 100 >= want.len() * NEAR_DUPLICATE_PERCENT)
    }
}

/// Whether most of a clause's words sit in at most `CLAUSE_LINES` of `pieces`, the lines made mostly of the
/// taught line's own words, each picked for holding the most words the ones before it missed. Any other
/// line is left out: in a big family, common words scattered over a few long lines would cover any clause.
fn covers(want: &BTreeSet<String>, pieces: &[&BTreeSet<String>]) -> bool {
    let mut missing = want.clone();
    for _ in 0..CLAUSE_LINES {
        let Some(best) = pieces.iter().max_by_key(|have| missing.intersection(have).count()) else { return false };
        missing.retain(|w| !best.contains(w));
        if (want.len() - missing.len()) * 100 >= want.len() * CLAUSE_MATCH_PERCENT {
            return true;
        }
    }
    false
}

/// The sentences of a line, without its provenance mark, as sets of words. A full stop only ends a
/// sentence when a space follows, so `brief.md` stays whole. Clauses of fewer than three words say
/// too little to look for and are left out.
fn clauses(line: &str) -> Vec<BTreeSet<String>> {
    let lower = line.to_lowercase();
    body(&lower).split(". ").flat_map(|s| s.split([';', '!', '?'])).map(tokens).filter(|w| w.len() >= 3).collect()
}

/// The words of a line in order, without its provenance, for finding a quote in it.
fn in_order(s: &str) -> Vec<String> {
    let lower = s.to_lowercase();
    body(&lower).split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect()
}

/// The latest date `s` carries, if any.
fn latest(s: &str) -> Option<chrono::NaiveDate> {
    dates(s).into_iter().max()
}

/// The texts of `snap` that hold an employee's rules, leaving out notes and files that are not markdown.
fn rule_texts(snap: &Snapshot) -> impl Iterator<Item = &String> {
    snap.iter().filter(|((skill, file), _)| skill != own_skills::NOTES && file.ends_with(".md")).map(|(_, text)| text)
}

/// The taught lines of the family in `snap`.
fn taught_in(snap: &Snapshot) -> Vec<String> {
    rule_texts(snap).flat_map(|t| taught_lines(t)).map(|(_, l)| l).collect()
}

/// Whether the person's newer word `by` lets a tidy replace the taught `rule`. `before` is the family as the tidy
/// found it, `told` what the person said to the employee, as (when, words), and `page` the company page. Every word
/// of `by` must be found in one of them, in order, or in another taught line, from no earlier a day than the rule when
/// both carry a date, and `by` must share a word with the rule. Ok holds the taught lines `rule` names, word for word; Err says why not.
pub fn supersede(rule: &str, by: &str, before: &Snapshot, told: &[(Ts, String)], page: &str) -> std::result::Result<Vec<String>, String> {
    let clip = |s: &str| crate::claude::clip(s, 200);
    let named = Family { lines: vec![tokens(rule)] };
    let taught = taught_in(before);
    // The closest taught line is the one meant: another rule on the same subject stays protected.
    let share = |t: &str| {
        let w = tokens(t);
        w.intersection(&named.lines[0]).count() * 100 / w.len().max(1)
    };
    let best = taught.iter().filter(|t| named.keeps(t) || named.near(t)).map(|t| share(t)).max();
    let (rules, others): (Vec<String>, Vec<String>) = taught.into_iter().partition(|t| (named.keeps(t) || named.near(t)) && Some(share(t)) == best);
    if rules.is_empty() {
        return Err(format!("\"{}\" is not a rule you were taught, in your skills as this tidy found them.", clip(rule)));
    }
    let words = tokens(by);
    if words.len() < 3 {
        return Err("by quotes their newer word as they put it, in three words or more.".into());
    }
    if rules.iter().any(|r| words.is_subset(&tokens(r))) {
        return Err(format!("\"{}\" says what the rule already says, so it replaces nothing.", clip(by)));
    }
    // About the same subject: a longer word of the rule is in the newer word too.
    const FILLER: [&str; 16] = ["every", "with", "from", "that", "this", "when", "then", "your", "their", "have", "into", "only", "each", "also", "just", "after"];
    if !words.iter().any(|w| w.chars().count() >= 4 && !FILLER.contains(&w.as_str()) && rules.iter().any(|r| tokens(r).contains(w))) {
        return Err(format!("\"{}\" is about something else than the rule. Quote their words on the same subject.", clip(by)));
    }
    let run = in_order(by);
    let said = |source: &str| in_order(source).windows(run.len()).any(|w| w == run.as_slice());
    let told = told.iter().filter(|(_, words)| said(words)).map(|(at, _)| Some(at.with_timezone(&chrono::Local).date_naive()));
    let bullets = page.lines().filter_map(crate::cards::page_bullet).filter(|b| said(b)).map(latest);
    let lines = others.iter().filter(|l| said(l)).map(|l| latest(l));
    let sources: Vec<Option<chrono::NaiveDate>> = told.chain(bullets).chain(lines).collect();
    if sources.is_empty() {
        return Err(format!("\"{}\" is not in their own words: not in what they told you, on the company page, or in another rule you were taught.", clip(by)));
    }
    let since = rules.iter().filter_map(|r| latest(r)).max();
    let not_older = |at: &Option<chrono::NaiveDate>| !matches!((at, since), (Some(at), Some(since)) if *at < since);
    if !sources.iter().any(not_older) {
        return Err(format!("Where they said \"{}\" is older than the rule, so it does not replace it.", clip(by)));
    }
    Ok(rules)
}

/// The lines of a proposed `plan` after a label ending in `label`, such as `Now:`, each with where it is. Pure.
fn labelled<'a>(plan: &'a str, label: &'a str) -> impl Iterator<Item = (usize, &'a str)> {
    let at = plan.lines().enumerate().filter_map(|(n, l)| Some((n, l.split_once(':')?)));
    at.filter(move |(_, (head, _))| words(head).last() == Some(&label)).map(|(n, (_, line))| (n, line.trim_matches([' ', '*'])))
}

/// The lines `plan` would reword or remove, as it quotes them after `Now:`. Pure.
fn quoted(plan: &str) -> impl Iterator<Item = &str> {
    labelled(plan, "Now").map(|(_, line)| line)
}

/// The taught lines of `snap` that `plan` quotes in full to reword or remove. Pure.
pub fn quoted_rules(plan: &str, snap: &Snapshot) -> Vec<String> {
    taught_in(snap).into_iter().filter(|rule| quoted(plan).any(|q| in_order(q) == in_order(rule))).collect()
}

/// Whether a line of `texts` says `line`, word for word in order. Never for a line with no words. Pure.
fn say<'a>(texts: impl Iterator<Item = &'a String>, line: &str) -> bool {
    let want = in_order(line);
    !want.is_empty() && texts.flat_map(|t| t.lines()).any(|l| in_order(l) == want)
}

/// The taught lines of `before` that your yes to `plan` lets go: it quotes them in full, and the line it gives after the
/// next `Would read:` is among the rules in `after` word for word, or says the rule goes. Pure.
pub fn let_go(plan: &str, before: &Snapshot, after: &Snapshot) -> Vec<String> {
    let done = |new: &str| in_order(new).join(" ").starts_with("nothing it goes") || say(rule_texts(after), new);
    let made: Vec<&str> = labelled(plan, "Now").filter(|(n, _)| labelled(plan, "read").find(|(m, _)| m > n).is_some_and(|(_, new)| done(new))).map(|(_, q)| q).collect();
    taught_in(before).into_iter().filter(|rule| made.iter().any(|q| in_order(q) == in_order(rule))).collect()
}

/// The first line `plan` quotes that no skill in `snap` holds, so approving it could not let that line go. Pure.
pub fn misquoted<'a>(plan: &'a str, snap: &Snapshot) -> Option<&'a str> {
    quoted(plan).find(|q| !say(snap.values(), q))
}

/// A rule line as a run wrote it, in the skill and file it wrote it to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    pub skill: String,
    pub file: String,
    pub line: String,
}

/// Taught lines of `before` that no longer appear in `after`, anywhere in the family, leaving out the lines the tidy
/// may remove: the ones the person's newer word replaced or a plan they approved quotes (`replaced`, word for word,
/// wherever they are), and unmarked rules runs wrote with nobody watching that it was handed (`unattended`), only in
/// the file the run wrote them to, so a copy a run made never lets the person's own line go.
pub fn dropped(before: &Snapshot, after: &Snapshot, replaced: &[String], unattended: &[Written]) -> Vec<Taught> {
    let family = Family::new(after);
    let mut out = vec![];
    for ((skill, file), text) in before {
        if after.get(&(skill.clone(), file.clone())) == Some(text) || !file.ends_with(".md") || skill == own_skills::NOTES {
            continue;
        }
        for (heading, line) in taught_lines(text) {
            let written_here = unattended.iter().any(|w| w.skill == *skill && w.file == *file && w.line == line);
            if !family.keeps(&line) && !family.near(&line) && !replaced.contains(&line) && !written_here {
                out.push(Taught { skill: skill.clone(), file: file.clone(), heading, line });
            }
        }
    }
    out
}

/// Whether `line` is still in the family in `snap` word for word.
pub fn still_there(snap: &Snapshot, line: &str) -> bool {
    snap.iter().filter(|((skill, _), _)| skill != own_skills::NOTES).any(|(_, t)| t.lines().any(|l| l.trim() == line))
}

/// Puts dropped taught lines back where they were: at the end of the same section of the same file,
/// or when the file is gone, in the role skill's standing preferences. Each file is read and written while `hold`'s
/// lock on it lasts, so no other writer of it comes in between. Returns what it restored.
pub fn restore<L>(skills_dir: &Path, slug: &str, lost: &[Taught], hold: impl Fn(&Path) -> L) -> std::io::Result<Vec<Taught>> {
    let mut by_file: BTreeMap<(String, String), Vec<&Taught>> = BTreeMap::new();
    for t in lost {
        let exists = skills_dir.join(&t.skill).join(&t.file).is_file();
        let key = if exists { (t.skill.clone(), t.file.clone()) } else { (slug.to_string(), "SKILL.md".to_string()) };
        by_file.entry(key).or_default().push(t);
    }
    let mut restored = vec![];
    for ((skill, file), items) in by_file {
        let path = skills_dir.join(&skill).join(&file);
        let _held = hold(&path);
        let Ok(text) = fs::read_to_string(&path) else { continue };
        let mut lines: Vec<String> = text.lines().map(String::from).collect();
        let mut sections: BTreeMap<String, Vec<&Taught>> = BTreeMap::new();
        for t in items {
            let heading = if skill == t.skill && file == t.file && !t.heading.is_empty() { t.heading.clone() } else { "## Standing preferences".to_string() };
            sections.entry(heading).or_default().push(t);
        }
        for (heading, items) in sections {
            let at = match lines.iter().position(|l| l.trim() == heading) {
                Some(h) => {
                    let end = lines[h + 1..].iter().position(|l| l.trim_start().starts_with('#')).map(|i| h + 1 + i).unwrap_or(lines.len());
                    let mut e = end;
                    while e > h + 1 && lines[e - 1].trim().is_empty() {
                        e -= 1;
                    }
                    e
                }
                None => {
                    if lines.last().map(|l| !l.trim().is_empty()).unwrap_or(false) {
                        lines.push(String::new());
                    }
                    lines.push(heading.clone());
                    lines.len()
                }
            };
            for (i, t) in items.iter().enumerate() {
                lines.insert(at + i, t.line.clone());
            }
            restored.extend(items.into_iter().cloned());
        }
        let mut out = lines.join("\n");
        out.push('\n');
        fs::write(&path, out)?;
    }
    Ok(restored)
}

/// Removes files a skill's own scripts regenerate (`__pycache__`), so they stop counting as clutter.
pub fn clean_generated(dir: &Path) {
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if !p.is_dir() {
            continue;
        }
        if e.file_name() == "__pycache__" {
            let _ = fs::remove_dir_all(&p);
        } else {
            clean_generated(&p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROLE: &str = "# Ada\n\n## Standing preferences\n\n- Send the weekly supplier summary to finance every Friday morning (taught 2026-10-01)\n\
        - Route receipts to Bo (confirmed by Ada 2026-10-03)\n- Keep every reply to a customer under five sentences\n";

    fn snap(files: &[(&str, &str, &str)]) -> Snapshot {
        files.iter().map(|(skill, file, text)| ((skill.to_string(), file.to_string()), text.to_string())).collect()
    }

    fn lines(lost: &[Taught]) -> Vec<&str> {
        lost.iter().map(|t| t.line.as_str()).collect()
    }

    #[test]
    fn a_plan_lets_go_only_the_taught_lines_it_quotes_whole() {
        let (long, near) = ("- Say café, never cafe, on every menu (taught 2026-03-04)", "- Say café on every menu (taught 2026-03-04)");
        let s = snap(&[("ada", "SKILL.md", &format!("## Rules\n\n{long}\n{near}\n"))]);
        for plan in [format!("- Now: {long}\n- Would read: nothing, it goes"), "1. **Now:** Say café, never cafe, on every menu (taught 2026-03-04)".to_string(), "- `ada`, now: x\n- Line now: x\n- Now: `Say café, never cafe, on every menu`".to_string()] {
            assert_eq!((quoted_rules(&plan, &s), misquoted(&plan, &s)), (vec![long.to_string()], None), "{plan}");
        }
        for (plan, wrong) in [("- Now: Say café, never cafe", "Say café, never cafe"), ("- Now:", ""), ("- Now: Say café, never cafe, on every menu, please", "Say café, never cafe, on every menu, please")] {
            assert_eq!((quoted_rules(plan, &s), misquoted(plan, &s)), (vec![], Some(wrong)), "{plan}");
        }
        assert_eq!(misquoted("Merge `ada` into `bo`. Drop the café rule.", &s), None);
        let after = snap(&[("ada", "SKILL.md", &format!("## Rules\n\n{near}\n- Spell it café everywhere (taught 2026-03-04)\n"))]);
        for would in ["- Would read: Spell it café everywhere (taught 2026-03-04)", "- Would read: nothing, it goes"] {
            assert_eq!(let_go(&format!("- Now: {long}\n{would}"), &s, &after), [long], "{would}");
        }
        // Its new line never came: not written at all, blank, too short to say much, or only like a line that was there.
        for would in ["", "- Would read:", "- Would read:\n  Spell it café everywhere", "- Would read: Café, always", "- Would read: Spell it café everywhere, on signs too"] {
            assert!(let_go(&format!("- Now: {long}\n{would}"), &s, &after).is_empty(), "{would}");
        }
        // Nor is it kept anywhere the employee reads its rules.
        for (skill, file) in [(own_skills::NOTES, "state.md"), ("ada", "scripts/menu.py")] {
            let elsewhere = snap(&[("ada", "SKILL.md", near), (skill, file, "Spell it café everywhere")]);
            assert!(let_go(&format!("- Now: {long}\n- Would read: Spell it café everywhere"), &s, &elsewhere).is_empty(), "{file}");
        }
    }

    #[test]
    fn reworded_and_moved_lines_are_kept() {
        let before = snap(&[("ada", "SKILL.md", ROLE)]);
        // Seven of the ten words stay: under a clause's bar, over a near-duplicate's.
        let reworded = ROLE.replace("Send the weekly supplier summary to finance every Friday morning", "Send the weekly supplier summary to finance each Monday afternoon");
        assert!(dropped(&before, &snap(&[("ada", "SKILL.md", &reworded)]), &[], &[]).is_empty());

        let moved = ROLE.replace("- Send the weekly supplier summary to finance every Friday morning (taught 2026-10-01)\n", "");
        let facts = "# Facts\n\n- Send the weekly supplier summary to finance every Friday morning (taught 2026-10-01)\n";
        assert!(dropped(&before, &snap(&[("ada", "SKILL.md", &moved), ("ada", "facts.md", facts)]), &[], &[]).is_empty(), "a line moved into facts.md stays put");

        let old = snap(&[("ada", "SKILL.md", "# Ada\n\n## Rules\n\n- Ship on Fridays only (Ada, 4 and 5 Nov 2026)\n")]);
        let marked = snap(&[("ada", "SKILL.md", "# Ada\n\n## Rules\n\n- Ship on Fridays only (taught 2026-11-05)\n")]);
        assert!(dropped(&old, &marked, &[], &[]).is_empty(), "an old mark rewritten as one taught date keeps the rule");
    }

    #[test]
    fn a_long_rule_split_into_shorter_lines_is_kept() {
        let long = "- Weekly café newsletter: write it on Monday with the three newest recipes, have Zoë check the photos and prices, then send it to subscribers on Tuesday morning from the shop account (taught 2026-10-01)";
        let before = snap(&[("ada", "SKILL.md", &format!("# Ada\n\n## Rules\n\n{long}\n"))]);
        let parts = ["- The weekly café newsletter is written on Monday with the three newest recipes.", "- Have Zoë check the photos and prices.", "- Send it to subscribers on Tuesday morning from the shop account (taught 2026-10-01)"];
        let split = |parts: &[&str]| snap(&[("ada", "SKILL.md", &format!("# Ada\n\n## Rules\n\n{}\n", parts.join("\n")))]);
        assert!(dropped(&before, &split(&parts), &[], &[]).is_empty(), "a rule split into three lines is still there");
        for gone in 0..parts.len() {
            let fewer: Vec<&str> = parts.iter().enumerate().filter(|(i, _)| *i != gone).map(|(_, p)| *p).collect();
            assert_eq!(lines(&dropped(&before, &split(&fewer), &[], &[])), vec![long], "without {}", parts[gone]);
        }
    }

    #[test]
    fn a_deleted_rule_is_dropped_though_other_lines_share_its_words() {
        let rule = "- Pack the éclair orders in the blue boxes before noon (taught 2026-10-02)";
        let others = "- Orders that come in before noon go out the same day in the van\n- The blue crates hold the éclair trays and the spare boxes for the market\n";
        let before = snap(&[("ada", "SKILL.md", &format!("# Ada\n\n## Rules\n\n{rule}\n{others}"))]);
        let after = snap(&[("ada", "SKILL.md", &format!("# Ada\n\n## Rules\n\n{others}"))]);
        assert_eq!(lines(&dropped(&before, &after, &[], &[])), vec![rule]);
    }

    #[test]
    fn deleted_taught_lines_are_restored() {
        let before = snap(&[("ada", "SKILL.md", ROLE)]);
        let without_confirmed = ROLE.replace("- Route receipts to Bo (confirmed by Ada 2026-10-03)\n", "");
        assert_eq!(lines(&dropped(&before, &snap(&[("ada", "SKILL.md", &without_confirmed)]), &[], &[])), vec!["- Route receipts to Bo (confirmed by Ada 2026-10-03)"]);

        let marked = "# Ada\n\n## Notes\n\nRoute receipts to Bo on the first of each month (confirmed by Ada 2026-10-03)\n";
        assert_eq!(dropped(&snap(&[("ada", "SKILL.md", marked)]), &snap(&[("ada", "SKILL.md", "# Ada\n\n## Notes\n")]), &[], &[]).len(), 1, "a confirmed mark protects a line under any heading");

        let gone = ROLE.replace("- Send the weekly supplier summary to finance every Friday morning (taught 2026-10-01)\n", "");
        let lost = dropped(&before, &snap(&[("ada", "SKILL.md", &gone)]), &[], &[]);
        assert_eq!(lines(&lost), vec!["- Send the weekly supplier summary to finance every Friday morning (taught 2026-10-01)"]);

        let dir = std::env::temp_dir().join(format!("omegastar-tidy-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(dir.join("ada")).unwrap();
        fs::write(dir.join("ada/SKILL.md"), &gone).unwrap();
        assert_eq!(restore(&dir, "ada", &lost, |_| ()).unwrap().len(), 1);
        let back = fs::read_to_string(dir.join("ada/SKILL.md")).unwrap();
        assert!(back.contains("## Standing preferences\n\n- Route receipts to Bo (confirmed by Ada 2026-10-03)\n- Keep every reply to a customer under five sentences\n- Send the weekly supplier"), "{back}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_newer_word_replaces_a_taught_rule_and_an_older_or_unknown_one_does_not() {
        let kofi = "- Send the weekly supplier summary to Kofi every Monday (taught 2026-10-05)\n";
        let before = snap(&[("ada", "SKILL.md", ROLE), ("ada", "suppliers.md", kofi), (own_skills::NOTES, "state.md", "- Send the weekly supplier summary to Bo on Tuesdays (taught 2026-10-06)\n")]);
        let rule = "Send the weekly supplier summary to finance every Friday morning";
        let at = |day: &str| format!("{day}T09:00:00Z").parse::<Ts>().unwrap();
        let told = [(at("2026-09-20"), "Send the weekly supplier summary to finance every Friday morning.".to_string()), (at("2026-11-02"), "From now on send the weekly supplier summary to Maren on Mondays.".to_string())];
        let newer = "send the weekly supplier summary to Maren on Mondays";
        assert_eq!(supersede(rule, newer, &before, &told, ""), Ok(vec!["- Send the weekly supplier summary to finance every Friday morning (taught 2026-10-01)".to_string()]));

        let page = "## How things work here\n\n- Supplier summaries go to Maren on Mondays (Ada, 3 Nov 2026)\n- Supplier summaries go to Kofi (Ada, 1 Sep 2026)\n";
        assert!(supersede(rule, "Supplier summaries go to Maren on Mondays", &before, &[], page).is_ok(), "a company page line backs it");
        let older = supersede(rule, "Supplier summaries go to Kofi", &before, &[], page).unwrap_err();
        assert!(older.contains("older than the rule"), "{older}");
        let unknown = supersede(rule, "send the weekly supplier summary to Bo on Tuesdays", &before, &told, page).unwrap_err();
        assert!(unknown.contains("is not in their own words"), "{unknown}");
        assert!(supersede(rule, "Send the weekly supplier summary to Kofi every Monday", &before, &[], "").is_ok(), "another taught line backs it");
        assert!(supersede(rule, "Send the weekly supplier summary to Bo on Tuesdays", &before, &[], "").is_err(), "notes are not their words");
        assert!(supersede(rule, "Send the weekly supplier summary to finance", &before, &told, "").unwrap_err().contains("says what the rule already says"));
        assert!(supersede("Water the plants on Thursdays", newer, &before, &told, "").unwrap_err().contains("is not a rule you were taught"));
        let printer = [(at("2026-11-03"), "Please check the printer every day before the order goes out.".to_string())];
        assert!(supersede(rule, "check the printer every day", &before, &printer, "").unwrap_err().contains("about something else"), "a newer word on another subject");
        let jumbled = supersede(rule, "send the supplier summary weekly to Maren on Mondays", &before, &told, "").unwrap_err();
        assert!(jumbled.contains("is not in their own words"), "their words, but not as they said them: {jumbled}");

        let after = snap(&[("ada", "SKILL.md", &ROLE.replace("finance every Friday morning (taught 2026-10-01)", "Maren on Mondays (taught 2026-11-02)").replace("- Route receipts to Bo (confirmed by Ada 2026-10-03)\n", ""))]);
        let replaced = supersede(rule, newer, &before, &told, "").unwrap();
        assert_eq!(lines(&dropped(&before, &after, &replaced, &[])), vec!["- Route receipts to Bo (confirmed by Ada 2026-10-03)"], "only what nothing newer replaced is put back");
        assert!(!still_there(&after, &replaced[0]) && still_there(&before, &replaced[0]));
    }

    #[test]
    fn a_page_finding_is_the_same_when_a_line_above_it_moves() {
        let page = |detail: &str| key(&HealthFinding { kind: HealthKind::History, skill: None, file: Some(crate::health::PAGE.into()), detail: detail.into() });
        assert_eq!(page("1 line(s) read as a log (line 4: \"Seeds (Ada, 2 and 9 Nov 2026)\")."), page("1 line(s) read as a log (line 9: \"Seeds (Ada, 2 and 9 Nov 2026)\")."));
        assert_ne!(page("1 line(s) read as a log (line 4: \"Seeds\")."), page("2 line(s) read as a log (line 4: \"Seeds\")."), "one more to tidy is new");
        assert_ne!(page("(line 4: \"Seeds\")"), page("(line 4: \"Garden tools\")"));
        assert_eq!(without_line_numbers("Ask the line manager. line 7: \"x\""), "Ask the line manager. \"x\"");
    }

    #[test]
    fn dates_are_read_in_both_forms() {
        let day = |y, m, d| chrono::NaiveDate::from_ymd_opt(y, m, d).unwrap();
        assert_eq!(dates("- Ship on Fridays (taught 2026-11-05)"), [day(2026, 11, 5)]);
        assert_eq!(dates("- Ship on Fridays (Ada, 5 Nov 2026)"), [day(2026, 11, 5)]);
        assert_eq!(dates("(Ada, 4 and 5 November 2026; Bo, 2026-12-01)"), [day(2026, 11, 4), day(2026, 11, 5), day(2026, 12, 1)]);
        assert!(dates("- Ship 20 boxes in May to Fernbrook and 3 more after 2026 starts").is_empty());
    }

    #[test]
    fn provenance_is_any_mark_or_dated_tail_however_it_ends() {
        let rule = "- Never pay a supplier invoice over 500 dollars without asking";
        for marked in [
            format!("{rule} (taught 2026-11-04)"),
            format!("{rule} (confirmed by Ada 2026-11-04)"),
            format!("{rule} (Ada, 4 Nov 2026)"),
            format!("{rule} (Ada, 4 Nov 2026)."),
            format!("{rule} (Ada, 4 Nov)"),
            format!("{rule} (Zoë, Nov 4)."),
        ] {
            assert!(provenance(&marked), "{marked}");
        }
        for plain in [rule.to_string(), format!("{rule} (over 500 dollars)."), format!("{rule} (see the Acme folder)")] {
            assert!(!provenance(&plain), "{plain}");
        }
    }

    #[test]
    fn near_duplicates_ignore_when_they_were_said() {
        let a = "- Opening hours: Monday to Friday, and Saturdays by booking only (Ada, 3 Oct 2026)";
        assert!(near_duplicate(a, "- Opening hours: Monday to Saturday, no booking needed (Ada, 21 Oct 2026)"));
        assert!(!near_duplicate("- Invoices go to Bo by Friday (Ada, 5 Nov 2026)", "- Refunds need a receipt first (Ada, 5 Nov 2026)"), "a shared date is not a shared subject");
        assert!(!near_duplicate("- Bo", "- Bo"), "too few words to compare");
    }

    #[test]
    fn a_file_name_is_not_a_sentence_break() {
        assert_eq!(clauses("- Post the weekly brief.md summary to the team channel (taught 2026-10-01)").len(), 1);
        assert_eq!(clauses("- Post the weekly summary to the team. Then file the receipts by vendor name").len(), 2);
    }

    fn finding(kind: HealthKind, skill: &str) -> HealthFinding {
        HealthFinding { kind, skill: Some(skill.into()), file: Some("SKILL.md".into()), detail: String::new() }
    }

    #[test]
    fn tidies_wait_a_week_and_skip_overdue_checks() {
        let now = chrono::Utc::now();
        let ago = |days: i64| now - chrono::Duration::days(days);
        let fresh = [finding(HealthKind::TooLong, "ada-invoices")];
        let none: &[String] = &[];
        let sizes = BTreeMap::new();
        let at = |days, findings: &[HealthFinding], taught| due(&Situation { now, findings, last: Some((ago(days), none)), taught, backlog: 0, unattended: 0, slug: "ada", sizes: &sizes, references: &[], page_changed: false });

        assert_eq!(at(6, &fresh, 3), None, "no tidy within a week of the last, whatever the findings");
        assert!(at(8, &fresh, 0).is_some(), "a fresh finding a week on starts one");
        assert_eq!(at(8, &[finding(HealthKind::OverdueCheck, "ada")], 0), None, "an overdue check starts nothing");
        assert!(at(8, &[], 2).is_some(), "what you taught starts one a week on");
        assert!(due(&Situation { now, findings: &fresh, last: None, taught: 0, backlog: 0, unattended: 0, slug: "ada", sizes: &sizes, references: &[], page_changed: false }).is_some(), "the first tidy needs no wait");
    }

    #[test]
    fn teaching_the_last_tidy_had_no_room_for_comes_next_without_the_wait() {
        let now = chrono::Utc::now();
        let yesterday = now - chrono::Duration::days(1);
        let none: &[String] = &[];
        let sizes = BTreeMap::new();
        let at = |taught, backlog| due(&Situation { now, findings: &[], last: Some((yesterday, none)), taught, backlog, unattended: 0, slug: "ada", sizes: &sizes, references: &[], page_changed: false });

        assert_eq!(at(55, 55).as_deref(), Some("55 things you were told before your last tidy to confirm were taught into your skills"));
        assert_eq!(at(3, 1).as_deref(), Some("1 thing you were told before your last tidy to confirm were taught into your skills"));
        assert_eq!(at(10, 0), None, "what you taught since the last tidy waits the week as before");
    }

    #[test]
    fn rules_written_with_nobody_watching_start_a_tidy_a_week_on() {
        let now = chrono::Utc::now();
        let none: &[String] = &[];
        let sizes = BTreeMap::new();
        let at = |days: i64, taught, unattended| {
            due(&Situation { now, findings: &[], last: Some((now - chrono::Duration::days(days), none)), taught, backlog: 0, unattended, slug: "ada", sizes: &sizes, references: &[], page_changed: false })
        };

        assert_eq!(at(8, 0, 1).as_deref(), Some("1 rule your runs wrote with nobody watching"));
        assert_eq!(at(8, 0, 3).as_deref(), Some("3 rules your runs wrote with nobody watching"));
        assert_eq!(at(6, 0, 3), None, "they wait the week like anything else");
        assert_eq!(at(8, 2, 3).as_deref(), Some("2 things you were told to confirm were taught into your skills"), "what you taught is said first");
        assert_eq!(at(8, 0, 0), None);
        assert!(marked("- Send Zoë the rota on Fridays (taught 2026-11-02)") && marked("- Ship from Lyon (Confirmed by Ada 2026-11-02)"));
        assert!(!marked("- Archive every bank alert from Kofi without asking."));
    }

    #[test]
    fn a_changed_company_page_starts_a_tidy_a_week_on() {
        let now = chrono::Utc::now();
        let none: &[String] = &[];
        let sizes = BTreeMap::new();
        let used = ["menu-words.md".to_string()];
        let at = |days: i64, taught, references: &[String], page_changed| {
            due(&Situation { now, findings: &[], last: Some((now - chrono::Duration::days(days), none)), taught, backlog: 0, unattended: 0, slug: "ada", sizes: &sizes, references, page_changed })
        };

        assert_eq!(at(8, 0, &[], true).as_deref(), Some("the company page changed since your last tidy"));
        assert_eq!(at(6, 0, &[], true), None, "it waits the week like anything else");
        assert_eq!(at(8, 0, &[], false), None);
        assert_eq!(at(8, 2, &[], true).as_deref(), Some("the company page changed since your last tidy"), "said before what you taught");
        assert_eq!(at(8, 0, &used, true).as_deref(), Some("the shared reference menu-words.md you use changed since your last tidy"), "a changed reference is said first");
    }

    /// An employee folder holding `files` as (path inside it, characters). Returns the folder, which the caller removes.
    fn folder(files: &[(&str, usize)]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("omegastar-sizes-{}", uuid::Uuid::new_v4()));
        for (rel, n) in files {
            fs::create_dir_all(dir.join(rel).parent().unwrap()).unwrap();
            fs::write(dir.join(rel), "x".repeat(*n)).unwrap();
        }
        dir
    }

    #[test]
    fn a_tidy_records_what_it_left_and_a_file_that_outgrows_it_starts_one_early() {
        let now = chrono::Utc::now();
        let yesterday = now - chrono::Duration::days(1);
        let long = [finding(HealthKind::TooLong, "ada-invoices"), HealthFinding { kind: HealthKind::Unreachable, skill: Some("ada-old".into()), file: None, detail: String::new() }];
        let dir = folder(&[("skills/ada/SKILL.md", 3_000), ("skills/ada-invoices/SKILL.md", 12_000)]);
        let mut seen = signature(&long);
        note_sizes(&mut seen, &dir, "ada");
        note_sizes(&mut seen, &dir, "ada");
        assert_eq!(seen, ["TooLong|ada-invoices|SKILL.md", "Unreachable|ada-old|", "size|ada-invoices|SKILL.md|12000", "size|ada|SKILL.md|3000"], "once each, files only");

        let at = |findings: &[HealthFinding], measured: &BTreeMap<String, usize>| {
            due(&Situation { now, findings, last: Some((yesterday, seen.as_slice())), taught: 1, backlog: 0, unattended: 0, slug: "ada", sizes: measured, references: &[], page_changed: false })
        };
        assert_eq!(at(&long, &sizes(&dir, "ada", &long)), None, "the same files a day on wait out the week");
        fs::write(dir.join("skills/ada-invoices/SKILL.md"), "x".repeat(18_001)).unwrap();
        assert_eq!(at(&long, &sizes(&dir, "ada", &long)).as_deref(), Some("`ada-invoices` grew by more than half since your last tidy"));
        assert_eq!(at(&[], &sizes(&dir, "ada", &[])), None, "a file nothing flags is left alone");

        let role = [finding(HealthKind::TooLong, "ada")];
        fs::write(dir.join("skills/ada/SKILL.md"), "x".repeat(4_400)).unwrap();
        assert_eq!(at(&role, &sizes(&dir, "ada", &role)), None, "a role skill a little longer waits");
        fs::write(dir.join("skills/ada/SKILL.md"), "x".repeat(10_001)).unwrap();
        let measured = sizes(&dir, "ada", &role);
        let left_at = |n: usize| {
            let seen = [format!("size|ada|SKILL.md|{n}")];
            due(&Situation { now, findings: &role, last: Some((yesterday, &seen[..])), taught: 0, backlog: 0, unattended: 0, slug: "ada", sizes: &measured, references: &[], page_changed: false })
        };
        assert_eq!(left_at(9_800).as_deref(), Some("your role skill grew past 2.5 times its comfortable size"));
        assert_eq!(left_at(4_200).as_deref(), Some("`ada` grew by more than half since your last tidy"));
        assert_eq!(left_at(10_500), None, "the last tidy left it this long");
        let unrecorded = ["TooLong|ada|SKILL.md".to_string()];
        let early = due(&Situation { now, findings: &role, last: Some((yesterday, &unrecorded[..])), taught: 0, backlog: 0, unattended: 0, slug: "ada", sizes: &measured, references: &[], page_changed: false });
        assert_eq!(early, None, "a tidy that recorded no sizes, or failed, starts nothing early");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn old_files_start_a_tidy_once_and_again_only_when_they_grow_by_half() {
        let now = chrono::Utc::now();
        let dir = folder(&[("skills/ada/SKILL.md", 100)]);
        let old = |rel: &str, len: u64| {
            let path = dir.join("workspace").join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let f = fs::File::create(path).unwrap();
            f.set_len(len).unwrap();
            f.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(20 * 24 * 60 * 60)).unwrap();
        };
        old("builds/site/out.bin", 1000);
        let found = [HealthFinding { kind: HealthKind::OldFiles, skill: None, file: Some(crate::health::WORKSPACE.into()), detail: String::new() }];
        let first = due(&Situation { now, findings: &found, last: None, taught: 0, backlog: 0, unattended: 0, slug: "ada", sizes: &sizes(&dir, "ada", &found), references: &[], page_changed: false });
        assert_eq!(first.as_deref(), Some("1 thing to tidy since the last look"));

        let mut seen = signature(&found);
        note_sizes(&mut seen, &dir, "ada");
        assert!(seen.contains(&"size||workspace/|1000".to_string()), "{seen:?}");
        let last = now - chrono::Duration::days(30);
        let at = || due(&Situation { now, findings: &found, last: Some((last, seen.as_slice())), taught: 0, backlog: 0, unattended: 0, slug: "ada", sizes: &sizes(&dir, "ada", &found), references: &[], page_changed: false });
        assert_eq!(at(), None, "the same old files weeks later start nothing");
        old("downloads/report.zip", 500);
        assert_eq!(at(), None, "half as much again is not more than half");
        old("downloads/notes.zip", 1);
        assert_eq!(at().as_deref(), Some("`workspace/` grew by more than half since your last tidy"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn snapshots_leave_out_dependencies_and_data() {
        let dir = std::env::temp_dir().join(format!("omegastar-snapshot-{}", uuid::Uuid::new_v4()));
        let skill = dir.join("ada-reports");
        for (rel, text) in [("SKILL.md", "# Reports"), ("node_modules/x.js", "x"), ("data/pull.json", "{}"), ("log.jsonl", "{}"), ("out.csv", "a,b"), ("Rates.CSV", "a,b")] {
            fs::create_dir_all(skill.join(rel).parent().unwrap()).unwrap();
            fs::write(skill.join(rel), text).unwrap();
        }
        let files: Vec<String> = own_skills::snapshot(&dir).into_keys().map(|(_, f)| f).collect();
        assert_eq!(files, vec!["SKILL.md"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_long_skill_is_decided_about_only_by_a_line_that_starts_with_its_name() {
        let none: &[String] = &[];
        let report = "Moved the ledger steps out of `ada-billing`.\n`ada` stays long: every run reads it whole, café rota included.\n- **ada-billing** is shorter: the café ledger moved to ledger.md.";
        assert_eq!(size_decision("ada", "SKILL.md", none, Some(5_000), 5_000, report, None), Some((SizeOutcome::Kept, "`ada` stays long: every run reads it whole, café rota included.".into())));
        assert_eq!(size_decision("ada-billing", "SKILL.md", none, Some(14_000), 12_000, report, None), Some((SizeOutcome::Reduced, "- **ada-billing** is shorter: the café ledger moved to ledger.md.".into())));
        assert_eq!(size_decision("ada-bill", "SKILL.md", none, Some(14_000), 12_000, report, None), None, "a longer name is not its name");
        let passing = "Fixed a dead link in `ada-billing` and merged two notes.";
        assert_eq!(size_decision("ada-billing", "SKILL.md", none, None, 12_000, passing, None), None, "naming it in passing is not a reason");

        let plan = "1. Split `ada-billing` into invoices and refunds.\n2. Retire `ada-old`.";
        assert_eq!(size_decision("ada-billing", "SKILL.md", none, None, 12_000, passing, Some(plan)), Some((SizeOutcome::Split, "1. Split `ada-billing` into invoices and refunds.".into())));
        assert_eq!(size_decision("ada-payroll", "SKILL.md", none, None, 12_000, "Tidied.", Some(plan)), None, "said nothing about it");
        let merge = "Merge `ada-refunds` into `ada-billing`, since both bill the same customers.";
        assert_eq!(size_decision("ada-billing", "SKILL.md", none, None, 12_000, passing, Some(merge)), None, "a merge makes it longer, not split");
        for (plan, why) in [
            ("Merge `ada-refunds` into `ada-billing`, then split `ada-payroll` into two.", "the split is of another skill"),
            ("Merge `ada-refunds` and `ada-invoices` into separate sections of `ada-billing`.", "a merge into sections is not a split"),
            ("Do not split `ada-billing`; keep it whole.", "a split it says no to"),
            ("Don’t split ada-billing: the café runs it start to end.", "a split it says no to, bare"),
            ("No need to split `ada-billing`.", "a split it says no to"),
        ] {
            assert_eq!(size_decision("ada-billing", "SKILL.md", none, None, 12_000, "Tidied.", Some(plan)), None, "{why}: {plan}");
        }
        for plan in ["Merge `ada-refunds` into `ada-old`, then split `ada-billing` into invoices and refunds.", "- Break up ada-billing: invoices and refunds are two procedures."] {
            assert_eq!(size_decision("ada-billing", "SKILL.md", none, None, 12_000, "Tidied.", Some(plan)).map(|d| d.0), Some(SizeOutcome::Split), "{plan}");
        }

        let log = vec!["log.md".to_string()];
        let whole = "`ada-billing` stays whole: SKILL.md is one procedure, run start to end.";
        assert_eq!(size_decision("ada-billing", "SKILL.md", &log, None, 12_000, whole, None).map(|d| d.0), Some(SizeOutcome::Kept));
        assert_eq!(size_decision("ada-billing", "log.md", &["SKILL.md".to_string()], None, 25_000, whole, None), None, "a reason for SKILL.md is not one for its log");
        let both = "`ada-billing` / log.md stays: it is the café's dated ledger, read top down.";
        assert_eq!(size_decision("ada-billing", "log.md", &["SKILL.md".to_string()], None, 25_000, both, None).map(|d| d.0), Some(SizeOutcome::Kept));
        assert_eq!(size_decision("ada-billing", "SKILL.md", &log, None, 12_000, both, None), None, "a reason for the log is not one for SKILL.md");
    }

    #[test]
    fn recovered_words_ride_only_the_room_a_batch_has_left() {
        let at = |m: i64| "2026-12-01T09:00:00Z".parse::<Ts>().unwrap() + chrono::Duration::minutes(m);
        let said = |i: i64| Teaching { id: format!("r{i:03}"), at: at(i), text: format!("Rule {i}: Zoë signs off the café rota") };
        let (handed, told, record) = batch((100..138).map(said).collect(), (0..5).map(said).collect());
        assert_eq!((handed.len(), told), (TAUGHT_LIMIT, 43), "one batch of 40, of 43 waiting");
        assert_eq!(handed[0].id, "r000", "in the order you said them");
        assert_eq!(record.through, Some(TaughtCursor { at: at(137), id: Some("r137".into()) }), "newer words first");
        assert_eq!(record.recovered, vec!["r000", "r001"], "older ones fill what is left");
        let (handed, _, record) = batch((100..150).map(said).collect(), (0..5).map(said).collect());
        assert!(handed.iter().all(|s| s.id.as_str() >= "r100") && record.recovered.is_empty(), "no room, none recovered");
    }
}
