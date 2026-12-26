//! Rewriting a page of a skill as the principles behind it (`rewrite_skill`): what a rewrite must keep before it may
//! replace the page, and the test that puts both versions through the same situations. All pure but `test`, which asks
//! a model through `Asks`.

use crate::catalog;
use crate::claude::{clip, one_line};
use crate::health::mentions;
use crate::model::{AppError, Result};
use crate::tidy;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::Path;

/// The file beside a skill's page that keeps the person's words, and the past cases worth keeping.
pub const EXAMPLES: &str = "examples.md";
/// The heading in `EXAMPLES` over the rules as they were first written. `tidy` protects the lines under it.
pub const WORDS_HEADING: &str = "## Rules word for word";
/// How many situations a test asks for, and the fewest it can judge a page by.
const CASES: usize = 20;
const FEWEST_CASES: usize = 8;
/// How many missing details or lost situations one refusal names.
const NAMED: usize = 40;

// ---------------------------------------------------------------- what a rewrite must keep

/// A page as its employee would rewrite it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Rewrite {
    /// The skill's folder name.
    pub skill: String,
    /// The page it rewrites, as a path inside the skill.
    pub page: String,
    /// The whole page as it should read.
    pub text: String,
    /// What it puts beside the page, by file: a new file's whole text, or what to add at the end of one that is there.
    pub beside: BTreeMap<String, String>,
    /// The exact details of the old page it leaves out on purpose.
    pub left_out: Vec<String>,
}

/// A rewrite that keeps what it must, ready to test: each file it writes, whole.
#[derive(Debug, Clone, PartialEq)]
pub struct Draft {
    pub files: BTreeMap<String, String>,
    /// How many rules of the old page OmegaStar copied word for word into `EXAMPLES`.
    pub kept: usize,
    /// The exact details the page no longer holds itself (`moved`).
    pub moved: Vec<String>,
}

/// The files `r` writes, made from `now`, the skill's text files as they are, for a page of at most `limit`
/// characters. The rules the old page holds under a rules heading or with a `(taught ...)` mark are copied word for
/// word into `EXAMPLES`, unless a file still holds them as taught. Err says what to change: a page that is not there, no shorter
/// or over its limit, a lost name or description, an exact detail that is gone and not in `left_out`, or a file beside
/// it that the page never says when to open. Pure.
pub fn draft(now: &BTreeMap<String, String>, limit: usize, r: &Rewrite) -> std::result::Result<Draft, String> {
    let Some(was) = now.get(&r.page) else { return Err(format!("{} has no {}.", r.skill, r.page)) };
    let text = format!("{}\n", r.text.trim());
    let (size, old) = (text.chars().count(), was.chars().count());
    if size >= old {
        return Err(format!("That is {size} characters and the page is {old} now, so it is no shorter. Find the principles behind its rules: do not trim words."));
    }
    if size > limit {
        return Err(format!(
            "That is {size} characters and this page holds {limit}. Find the broader principle behind two of its rules, or move detail only some runs need whole into a file beside it. Never blur an exact value to fit."
        ));
    }
    if r.page == "SKILL.md" {
        let front = catalog::frontmatter(&text);
        if front.get("name") != Some(&r.skill) || front.get("description").is_none_or(|d| d.trim().is_empty()) {
            return Err(format!("Keep the page's frontmatter: `name: {}`, and a description with its triggers.", r.skill));
        }
    }
    let mut files = BTreeMap::from([(r.page.clone(), text)]);
    for (file, add) in &r.beside {
        if *file == r.page || file == "SKILL.md" || !file.to_lowercase().ends_with(".md") {
            return Err(format!("{file} cannot go beside the page: `beside` takes markdown files other than the page and SKILL.md."));
        }
        let add = add.trim();
        let whole = match now.get(file) {
            Some(there) if there.contains(add) => continue,
            Some(there) => format!("{}\n\n{add}\n", there.trim_end()),
            None => format!("{add}\n"),
        };
        files.insert(file.clone(), whole);
    }
    let after = |files: &BTreeMap<String, String>| -> Vec<String> { files.values().chain(now.iter().filter(|(f, _)| !files.contains_key(*f)).map(|(_, t)| t)).cloned().collect() };
    let words = rules_lost(was, &after(&files));
    if !words.is_empty() {
        let there = files.get(EXAMPLES).or(now.get(EXAMPLES)).map(String::as_str);
        files.insert(EXAMPLES.into(), with_words(there, &words));
    }
    let names = || now.keys().chain(files.keys());
    if let Some((a, b)) = files.keys().find_map(|a| names().find(|b| *b != a && b.to_lowercase() == a.to_lowercase()).map(|b| (a, b))) {
        return Err(format!("`{a}` and `{b}` differ only in capitals, and most computers keep those as one file. Put both under one name."));
    }
    let hay: Vec<String> = after(&files).iter().map(|t| plain(t)).collect();
    let left: BTreeSet<String> = r.left_out.iter().map(|d| plain(d.trim().trim_matches('`'))).collect();
    let missing: Vec<String> = exact_details(was).into_iter().filter(|d| !left.contains(&plain(d)) && !hay.iter().any(|t| holds(t, &plain(d)))).collect();
    if !missing.is_empty() {
        let more = if missing.len() > NAMED { format!("\n({} more)", missing.len() - NAMED) } else { String::new() };
        let list: Vec<String> = missing.iter().take(NAMED).map(|d| format!("- {}", clip(d, 200))).collect();
        return Err(format!("These exact details of the page are in none of the skill's files after this:\n{}{more}\nPut each back where it is needed, or list it in `leftOut` when no run needs it.", list.join("\n")));
    }
    let page = &files[&r.page];
    let unopened: Vec<&str> = files.keys().filter(|f| **f != r.page).map(|f| f.rsplit('/').next().unwrap_or(f)).filter(|f| !mentions(page, f)).collect();
    if let Some(file) = unopened.first() {
        let why = if *file == EXAMPLES { " OmegaStar keeps the rules' own words there, for when a principle leaves a run unsure what was meant." } else { "" };
        return Err(format!("The page never says when to open `{file}`.{why} Add that to the step or principle that needs it."));
    }
    let moved = moved(was, page, &r.left_out);
    Ok(Draft { files, kept: words.len(), moved })
}

/// The rules of the page `was` that none of `texts` holds as taught, each with all that belongs to it. A page that says
/// a rule without its mark no longer protects it, so it does not count. Pure.
pub fn rules_lost(was: &str, texts: &[String]) -> Vec<String> {
    let taught: BTreeSet<Vec<String>> = texts.iter().flat_map(|t| taught_rules(t)).map(|r| in_order(&r)).collect();
    taught_rules(was).into_iter().filter(|r| !taught.contains(&in_order(r))).collect()
}

/// The words of a taught rule in order, what follows its mark too, but not the mark or how its lines are laid out. Pure.
fn in_order(rule: &str) -> Vec<String> {
    let parts = rule.lines().map(tidy::without_marker).flat_map(|line| {
        let said = tidy::body(line);
        [said, line[said.len()..].split_once(')').map_or("", |(_, after)| after)]
    });
    parts.flat_map(|s| s.split(|c: char| !c.is_alphanumeric())).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
}

/// The exact details of the page `was` that the page `now` does not hold, but for those in `left_out`: a run finds them
/// only by opening another file, so they are what a test asks about first. Pure.
pub fn moved(was: &str, now: &str, left_out: &[String]) -> Vec<String> {
    let (now, left) = (plain(now), left_out.iter().map(|d| plain(d.trim().trim_matches('`'))).collect::<BTreeSet<_>>());
    exact_details(was).into_iter().filter(|d| !left.contains(&plain(d)) && !holds(&now, &plain(d))).collect()
}

/// `EXAMPLES` as it reads with `rules` first under `WORDS_HEADING`, each a bullet: `there`, or a new file. Pure.
fn with_words(there: Option<&str>, rules: &[String]) -> String {
    let bullets = rules.iter().map(|r| bullet(r));
    let mut out: Vec<String> = there.map_or_else(|| vec!["# Rules and cases behind this skill".into()], |t| t.trim_end().lines().map(String::from).collect());
    match out.iter().position(|l| l.trim() == WORDS_HEADING) {
        // Right under the heading, since a `#` in a code block looks like the end of the section.
        Some(h) => {
            let gap = out.get(h + 1).filter(|l| !l.trim().is_empty()).map(|_| String::new());
            out.splice(h + 1..h + 1, std::iter::once(String::new()).chain(bullets).chain(gap));
        }
        None => {
            out.extend([String::new(), WORDS_HEADING.into(), String::new()]);
            out.extend(bullets);
        }
    }
    out.join("\n") + "\n"
}

/// `rule` as a bullet, with what belongs to it laid out as it was, further in than its first line. Pure.
fn bullet(rule: &str) -> String {
    let (first, rest) = rule.split_once('\n').unwrap_or((rule, ""));
    let words = tidy::without_marker(first);
    let margin = rest.lines().filter(|l| !l.trim().is_empty()).map(indent).fold(first.len() - words.len(), usize::min);
    let rest = rest.lines().map(|l| if l.trim().is_empty() { "\n".into() } else { format!("\n  {}", l.get(margin..).unwrap_or(l.trim_start())) });
    format!("- {}{}", words[level(words)..].trim_start(), rest.collect::<String>())
}

/// How far in `line` starts. Pure.
fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// What a line of a page is.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Blank,
    /// With its level.
    Heading(usize),
    /// A line across the page, or an edge of the frontmatter.
    Break,
    Text,
    /// With what its marker ends in, which tells one list from the next: `-`, `*`, `+`, `.` or `)`.
    Item(char),
    Table,
    Quote,
    /// A line of a code block, or the fence around one.
    Code,
}

/// A line of a page as it is read.
#[derive(Debug)]
struct Line {
    kind: Kind,
    /// How far in it starts. A line between fences starts where its fence does.
    depth: usize,
    text: String,
}

/// How many `#` make `words` a heading, 0 when it is none: `#41 is paid` is not. Pure.
fn level(words: &str) -> usize {
    let title = words.trim_start_matches('#');
    if title.is_empty() || title.starts_with(char::is_whitespace) { words.len() - title.len() } else { 0 }
}

/// Whether `words` open a code block, or could close one. Pure.
fn is_fence(words: &str) -> bool {
    words.starts_with("~~~") || (words.starts_with("```") && !words.trim_start_matches('`').contains('`'))
}

/// The lines of `text`, a paragraph or list item that runs over several joined into one, so a rule is read whole. Pure.
fn whole_lines(text: &str) -> Vec<Line> {
    let mut out: Vec<Line> = vec![];
    for line in lines(text) {
        match out.last_mut().filter(|l| line.kind == Kind::Text && matches!(l.kind, Kind::Text | Kind::Item(_))) {
            Some(open) => open.text += &format!(" {}", line.text.trim()),
            None => out.push(line),
        }
    }
    out
}

/// For each line of `text`, whether it only works as it stands: code, a fence around it, or a row of a table. Pure.
pub(crate) fn verbatim(text: &str) -> Vec<bool> {
    lines(text).iter().map(|l| matches!(l.kind, Kind::Code | Kind::Table) || is_fence(tidy::without_marker(&l.text))).collect()
}

/// Each line of `text`, a tab at the start of one read as four spaces. Pure.
fn lines(text: &str) -> Vec<Line> {
    let mut out: Vec<Line> = vec![];
    // How far in the open fence starts and its mark, and the words of each list item still open, the outermost first.
    let (mut fence, mut items): (Option<(usize, String)>, _) = (None, vec![]);
    for line in text.lines() {
        let (space, t) = line.split_at(indent(line));
        let line = space.replace('\t', "    ") + t.trim_end();
        let (t, depth, words) = (line.trim(), indent(&line), tidy::without_marker(&line));
        let before = out.last().map(|l| l.kind);
        if fence.is_none() && !t.is_empty() {
            items.retain(|words| *words <= depth);
        }
        let kind = match t.chars().next() {
            _ if fence.is_some() || is_fence(t) => Kind::Code,
            None => Kind::Blank,
            // Four spaces further in than the text around it, after a gap, is code without a fence.
            _ if depth >= items.last().unwrap_or(&0) + 4 && matches!(before, None | Some(Kind::Blank | Kind::Code)) => Kind::Code,
            Some('#') if level(t) > 0 => Kind::Heading(level(t)),
            Some('|') => Kind::Table,
            Some('>') => Kind::Quote,
            _ if t.starts_with("---") => Kind::Break,
            _ => t[..t.len() - words.len()].trim_end().chars().last().map_or(Kind::Text, Kind::Item),
        };
        if matches!(kind, Kind::Item(_)) {
            items.push(line.len() - words.len());
        }
        out.push(Line { kind, depth: fence.as_ref().map_or(depth, |(depth, _)| *depth), text: line.clone() });
        match &fence {
            // Only its own mark, as long or longer and less than four spaces further in, closes a block: one can show
            // another's fences. Brackets may follow it, as v0.6.10 to v0.7.0 put a name there.
            Some((start, mark)) if depth < start + 4 && t.starts_with(mark) => {
                let after = t.trim_start_matches(|c| mark.starts_with(c));
                if after.is_empty() || after.starts_with(" (") {
                    fence = None;
                }
            }
            // An item can open a code block of its own: "- ```".
            None if is_fence(words) => fence = Some((line.len() - words.len(), words.chars().take_while(|c| words.starts_with(*c)).collect())),
            _ => {}
        }
    }
    out
}

/// A part of a page that is kept whole or not at all.
#[derive(Debug)]
struct Block {
    /// What it starts with, and how far in.
    first: Kind,
    depth: usize,
    /// What its last line that is no further in than its first is.
    last: Kind,
    /// Whether its last line ends in a colon.
    leads: bool,
    /// Whether the person taught any of it.
    taught: bool,
    text: String,
}

impl Block {
    /// Whether `line` belongs to it, `gap` when a blank line stands between them: what starts further in than it does,
    /// what is right under it, the whole block its colon leads to, and a mark on a line of its own. A list item starts a
    /// block of its own beside the one before it, and a heading holds its section only when it is taught itself. Pure.
    fn takes(&self, line: &Line, gap: bool) -> bool {
        match (self.first, line.kind) {
            (Kind::Break, _) => false,
            _ if tidy::marked(&line.text) && in_order(&line.text).is_empty() => true,
            (Kind::Heading(above), kind) => self.taught && !matches!(kind, Kind::Heading(level) if level <= above),
            _ if line.depth > self.depth => true,
            (_, Kind::Heading(_) | Kind::Break) => false,
            (Kind::Item(_), kind @ Kind::Item(_)) if self.last == kind => self.first != kind,
            (Kind::Item(_), Kind::Item(_)) => self.leads,
            (_, kind) => self.leads || !gap || (kind != Kind::Text && self.last == kind),
        }
    }
}

/// What the person taught in `text`: each block of it that holds a rule (`tidy::is_rule`), whole. A rule means little
/// without the item it sits in or the list it leads to. Pure.
fn taught_rules(text: &str) -> Vec<String> {
    let mut blocks: Vec<Block> = vec![];
    let (mut heading, mut gap) = (String::new(), false);
    for line in whole_lines(text) {
        let (kind, t) = (line.kind, line.text.trim());
        if kind == Kind::Blank {
            gap = true;
            continue;
        }
        if matches!(kind, Kind::Heading(_)) {
            heading = t.into();
        }
        let taught = kind != Kind::Code && tidy::is_rule(&heading, t);
        let leads = kind != Kind::Code && [t, tidy::body(t)].iter().any(|t| t.trim_end_matches([' ', '*', '_']).ends_with([':', '：']));
        match blocks.last_mut().filter(|b| b.takes(&line, gap)) {
            Some(b) => {
                b.text += &format!("{}\n{}", if gap { "\n" } else { "" }, line.text);
                (b.taught, b.leads) = (b.taught || taught, leads);
                if line.depth <= b.depth {
                    b.last = kind;
                    // A paragraph ends the list the block started in, so an item after it is no neighbour of its first.
                    b.first = if kind == Kind::Text && matches!(b.first, Kind::Item(_)) { kind } else { b.first };
                }
            }
            None => blocks.push(Block { first: kind, depth: line.depth, last: kind, leads, taught, text: line.text }),
        }
        gap = false;
    }
    blocks.into_iter().filter(|b| b.taught && !in_order(&b.text).is_empty()).map(|b| b.text).collect()
}

/// `text` as details are compared: every stretch of white space one space. Case stays, since `-d` is not `-D`. Pure.
fn plain(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether `text` holds `detail` whole: `10` is not in `100`, `10.5` or `10-14`, and `--live` is not in `--live-test`.
/// Both are `plain`. Pure.
fn holds(text: &str, detail: &str) -> bool {
    let figure = !detail.contains(char::is_alphabetic);
    let joins = |c: Option<char>, next: Option<char>| match c {
        Some('.' | ',') => next.is_some_and(|n| n.is_ascii_digit()),
        Some('-' | '–' | '_') => next.is_some_and(|n| if figure { n.is_ascii_digit() } else { n.is_alphanumeric() }),
        _ => c.is_some_and(char::is_alphanumeric),
    };
    let (starts, ends) = (detail.starts_with(char::is_alphanumeric), detail.ends_with(char::is_alphanumeric));
    !detail.is_empty()
        && text.match_indices(detail).any(|(i, _)| {
            let (mut before, mut after) = (text[..i].chars().rev(), text[i + detail.len()..].chars());
            !(starts && joins(before.next(), before.next())) && !(ends && joins(after.next(), after.next()))
        })
}

/// `prose` without the addresses its markdown links open, and those addresses, but for a heading of the same page. Pure.
fn links(prose: &str) -> (String, Vec<&str>) {
    let mut parts = prose.split("](");
    let (mut text, mut found) = (parts.next().unwrap_or_default().to_string(), vec![]);
    for part in parts {
        let (address, rest) = part.split_once(')').unwrap_or(("", part));
        found.extend(address.split_whitespace().next().filter(|a| !a.starts_with('#')));
        text = format!("{text} {rest}");
    }
    (text, found)
}

/// The details of `text` where nearly right is wrong, each once in the order its line stands: what is in backticks or a
/// code block, where a link goes, a day of a month, and a figure of two digits or more or with a currency or percent
/// sign. Provenance marks, full dates, bare years (2010 to 2039), list numbers and `#12` are left out: they say when, or
/// which case. Pure.
fn exact_details(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut add = |d: &str| {
        let d = d.trim();
        if d.chars().count() >= 2 && !out.iter().any(|o| o == d) {
            out.push(d.to_string());
        }
    };
    let day = |w: &str| {
        let n = w.trim_end_matches(char::is_alphabetic);
        n.len() <= 2 && matches!(&w[n.len()..], "" | "st" | "nd" | "rd" | "th") && n.parse::<u32>().is_ok_and(|d| (1..=31).contains(&d))
    };
    let year = |w: &str| w.len() == 4 && w.parse::<u32>().is_ok_and(|y| (2010..2040).contains(&y));
    let mut front = false;
    for (i, line) in whole_lines(text.trim_start_matches('\u{feff}')).iter().enumerate() {
        let t = line.text.trim();
        if front || (i == 0 && t == "---") {
            front = i == 0 || t != "---";
            continue;
        }
        let words = tidy::without_marker(t);
        if line.kind == Kind::Code || is_fence(words) {
            if !is_fence(words) {
                add(t);
            }
            continue;
        }
        let prose: String = words.split('`').enumerate().map(|(n, part)| if n % 2 == 1 { add(part); " " } else { part }).collect();
        let (prose, addresses) = links(&prose);
        addresses.into_iter().for_each(&mut add);
        let raw: Vec<&str> = prose.split_whitespace().collect();
        let words: Vec<&str> = raw.iter().map(|w| w.trim_matches(|c: char| !c.is_alphanumeric() && !"#$€£¥%".contains(c))).collect();
        // Whether word `i` and the next have only a space between them: "Oct: 13 posts" names no day.
        let joined = |i: usize| raw[i].ends_with(words[i]) && raw[i + 1].starts_with(words[i + 1]);
        for (n, w) in words.iter().enumerate() {
            if w.contains("://") {
                add(w);
                continue;
            }
            let digits = w.chars().filter(char::is_ascii_digit).count();
            if digits == 0 || w.starts_with('#') || year(w) || chrono::NaiveDate::parse_from_str(w, "%Y-%m-%d").is_ok() {
                continue;
            }
            // Where the month beside a day is: "28 February" or "February 28".
            let month = [Some(n + 1), n.checked_sub(1)].into_iter().flatten().find(|m| day(w) && words.get(*m).is_some_and(|m| tidy::month(m).is_some()) && joined(n.min(*m)));
            if let Some(m) = month {
                // "5 Nov 2026" says when something happened; "28 February" is a day something is due.
                if !words.get(n.max(m) + 1).is_some_and(|y| year(y)) {
                    add(&words[n.min(m)..=n.max(m)].join(" "));
                }
            } else if digits >= 2 || w.contains(['$', '€', '£', '¥', '%']) {
                add(w);
            }
        }
    }
    out
}

// ---------------------------------------------------------------- the test

/// A situation the employee could meet, and what the page as it was has them do.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Case {
    pub situation: String,
    pub right: String,
}

/// The situations a page is tested on and which of them the page as it was got right, kept so a second try at the
/// same page costs only its own answers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Past {
    pub cases: Vec<Case>,
    pub right: Vec<bool>,
    /// The details the situations were asked to turn on.
    pub about: Vec<String>,
}

/// A situation the page as it was got right and the rewrite got wrong twice, with what the rewrite led to.
#[derive(Debug, Clone, PartialEq)]
pub struct Lost {
    pub case: Case,
    pub did: String,
}

/// How a rewrite did against the page as it was.
#[derive(Debug, Clone, PartialEq)]
pub struct Tested {
    pub cases: usize,
    pub was: usize,
    pub now: usize,
    pub lost: Vec<Lost>,
}

/// Something that answers a prompt with an object `schema` describes, able to read the files in `dir` and no others.
pub trait Asks: Send + Sync {
    fn ask(&self, dir: &Path, prompt: &str, schema: &str) -> impl Future<Output = Result<Value>> + Send;
}

const CASES_SCHEMA: &str = r#"{"type":"object","properties":{"cases":{"type":"array","items":{"type":"object","properties":{"situation":{"type":"string"},"right":{"type":"string"}},"required":["situation","right"],"additionalProperties":false}}},"required":["cases"],"additionalProperties":false}"#;
const ANSWERS_SCHEMA: &str = r#"{"type":"object","properties":{"answers":{"type":"array","items":{"type":"object","properties":{"n":{"type":"integer"},"does":{"type":"string"}},"required":["n","does"],"additionalProperties":false}}},"required":["answers"],"additionalProperties":false}"#;
const MARKS_SCHEMA: &str = r#"{"type":"object","properties":{"marks":{"type":"array","items":{"type":"object","properties":{"n":{"type":"integer"},"correct":{"type":"boolean"}},"required":["n","correct"],"additionalProperties":false}}},"required":["marks"],"additionalProperties":false}"#;

/// Asks for the situations to test `page` on, written from the page as it was, the ones that turn on `about` first. Pure.
fn cases_prompt(page: &str, about: &[String]) -> String {
    let first = if about.is_empty() {
        String::new()
    } else {
        let list: Vec<String> = about.iter().take(NAMED).map(|d| format!("- {}", clip(&one_line(d), 120))).collect();
        format!(
            "\n\nStart with these exact details of `{page}`. For each one that decides what the employee does, write a situation that \
only comes out right with it. Skip one that only tells what happened once.\n{}",
            list.join("\n")
        )
    };
    format!(
        "An employee works from the guide in this folder. `{page}` is the page they read first, and they open another file here \
only when a page says to. Read `{page}`, then the files it points to that hold rules or past cases.\n\n\
Write {CASES} situations they could really meet, to check later whether someone working from a guide does the right thing. When \
the page holds less than that, write fewer, but at least {FEWEST_CASES}. Cover the whole page: its steps, its rules, its limits \
and exact values, and past cases, with some situations that no line names but a rule settles.\n\n\
- `situation`: the facts in front of them, in one to three sentences, with a decision to make. Never hint at the rule, and \
never mention a guide.\n\
- `right`: what the guide has them do, in one sentence, with the exact amount, name, path or command where there is one. Only \
write a situation the guide gives a clear answer to.{first}"
    )
}

/// Asks what `who` does in each of `cases`, working from `page`. Pure.
fn answers_prompt(who: &str, page: &str, cases: &[&Case]) -> String {
    let list: Vec<String> = cases.iter().enumerate().map(|(i, c)| format!("{}. {}", i + 1, one_line(&c.situation))).collect();
    format!(
        "You are {who}. The guide for this work is in this folder. Read `{page}` first, and open another file here only when a \
page you have read says to for a situation below. Read nothing outside this folder.\n\n\
For each situation, say what you do, in one or two sentences, with the exact amount, name, path or command where one matters. \
Decide as the guide would have you, and use your own judgement where it says nothing. Do not mention the guide.\n\n{}",
        list.join("\n")
    )
}

/// Asks whether each answer in `did` does what its case calls for. It never says which guide the answers came from. Pure.
fn marks_prompt(cases: &[&Case], did: &[String]) -> String {
    let list: Vec<String> = cases
        .iter()
        .zip(did)
        .enumerate()
        .map(|(i, (c, d))| format!("{}. Situation: {}\n   Should: {}\n   Did: {}", i + 1, one_line(&c.situation), one_line(&c.right), if d.is_empty() { "(no answer)".into() } else { one_line(d) }))
        .collect();
    format!(
        "Mark an employee's answers. An answer is correct when it does what `Should` says, in any words, with every exact \
amount, name, path or command that decides the outcome. It is wrong when it does something else, misses the deciding point or \
goes against it. Extra care or detail does not make it wrong. The folder is empty: there is nothing to read.\n\n{}",
        list.join("\n\n")
    )
}

/// The situations in a model's answer, without any left blank. Err when they are too few to judge a page by. Pure.
fn cases_of(v: &Value) -> Result<Vec<Case>> {
    let mut cases: Vec<Case> = serde_json::from_value(v["cases"].clone()).unwrap_or_default();
    cases.retain(|c| !c.situation.trim().is_empty() && !c.right.trim().is_empty());
    cases.truncate(CASES + CASES / 2);
    if cases.len() < FEWEST_CASES {
        return Err(AppError::internal(format!("the test found only {} situations to try", cases.len())));
    }
    Ok(cases)
}

/// What `v` says about each of `count` numbered things in its list `list`: `read` of the item numbered so, or `None`
/// when it has none. Pure.
fn numbered<T>(v: &Value, list: &str, count: usize, read: impl Fn(&Value) -> Option<T>) -> Vec<Option<T>> {
    let items = v[list].as_array().map(Vec::as_slice).unwrap_or_default();
    (1..=count as u64).map(|n| items.iter().find(|i| i["n"].as_u64() == Some(n)).and_then(&read)).collect()
}

/// What `who` does in each of `cases` working from the guide in `dir`, and whether it is right.
async fn answer(asks: &impl Asks, who: &str, page: &str, dir: &Path, empty: &Path, cases: &[&Case]) -> Result<Vec<(bool, String)>> {
    let v = asks.ask(dir, &answers_prompt(who, page, cases), ANSWERS_SCHEMA).await?;
    let did: Vec<String> = numbered(&v, "answers", cases.len(), |i| i["does"].as_str().map(String::from)).into_iter().map(Option::unwrap_or_default).collect();
    let v = asks.ask(empty, &marks_prompt(cases, &did), MARKS_SCHEMA).await?;
    let marks: Vec<bool> = numbered(&v, "marks", cases.len(), |i| i["correct"].as_bool()).into_iter().collect::<Option<_>>().ok_or_else(|| AppError::internal("the test left some answers unmarked"))?;
    Ok(marks.into_iter().zip(did).collect())
}

/// The three folders a test works in: the skill as it was, as it would be, and an empty one to mark answers in.
pub struct Folders<'a> {
    pub was: &'a Path,
    pub now: &'a Path,
    pub empty: &'a Path,
}

/// Puts the skill as it was and as it would be through the same situations, written from the page as it was (or those
/// of `past`, from an earlier try whose situations turned on everything in `moved` too). A situation only the page as it was got right is put to the rewrite once more, and
/// is lost when that is wrong too, so one stray answer costs nothing.
pub async fn test(asks: &impl Asks, who: &str, page: &str, at: Folders<'_>, moved: &[String], past: Option<Past>) -> Result<(Past, Tested)> {
    let (past, mut now) = match past.filter(|p| moved.iter().all(|d| p.about.contains(d))) {
        Some(p) => {
            let now = answer(asks, who, page, at.now, at.empty, &p.cases.iter().collect::<Vec<_>>()).await?;
            (p, now)
        }
        None => {
            let cases = cases_of(&asks.ask(at.was, &cases_prompt(page, moved), CASES_SCHEMA).await?)?;
            let all: Vec<&Case> = cases.iter().collect();
            let (was, now) = tokio::join!(answer(asks, who, page, at.was, at.empty, &all), answer(asks, who, page, at.now, at.empty, &all));
            let right = was?.into_iter().map(|(right, _)| right).collect();
            (Past { cases, right, about: moved.to_vec() }, now?)
        }
    };
    let worse: Vec<usize> = (0..past.cases.len()).filter(|i| past.right[*i] && !now[*i].0).collect();
    if !worse.is_empty() {
        let again: Vec<&Case> = worse.iter().map(|i| &past.cases[*i]).collect();
        for (i, second) in worse.iter().zip(answer(asks, who, page, at.now, at.empty, &again).await?) {
            now[*i] = second;
        }
    }
    let lost = worse.into_iter().filter(|i| !now[*i].0).map(|i| Lost { case: past.cases[i].clone(), did: now[i].1.clone() }).collect();
    let tested = Tested { cases: past.cases.len(), was: past.right.iter().filter(|r| **r).count(), now: now.iter().filter(|(r, _)| *r).count(), lost };
    Ok((past, tested))
}

/// What the employee hears when a rewrite came out worse: each situation it lost, what should happen and what it led
/// to. Pure.
pub fn lost_text(t: &Tested) -> String {
    let list: Vec<String> = t
        .lost
        .iter()
        .take(NAMED)
        .map(|l| format!("- {}\n  The page as it is: {}\n  Your rewrite: {}", clip(&one_line(&l.case.situation), 500), clip(&one_line(&l.case.right), 400), clip(&one_line(&l.did), 400)))
        .collect();
    format!(
        "Nothing was changed. OmegaStar tried {} situations with the page as it is and with your rewrite, and these came out worse:\n{}\n\
Put back what decides each: a broader principle, an exact detail, or a pointer that says when to open the file that holds it. Do not add the situation itself. Then call rewrite_skill again.",
        t.cases,
        list.join("\n")
    )
}

/// A model for tests: what it answers depends only on the files in the folder it is given.
#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use std::sync::Mutex;

    /// Asks about each of `words`, and knows what to do about one only when a file in its folder holds it.
    #[derive(Default)]
    pub(crate) struct Fake {
        pub words: Vec<&'static str>,
        /// Words it gets wrong the first time it is asked about them, whatever the folder holds.
        pub stumbles: Mutex<Vec<&'static str>>,
        /// The folder and the first line of each prompt it was asked, oldest first.
        pub asked: Mutex<Vec<(String, String)>>,
    }

    impl Asks for Fake {
        async fn ask(&self, dir: &Path, prompt: &str, schema: &str) -> Result<Value> {
            // A real model takes minutes, so whatever else is at work gets its turn.
            tokio::task::yield_now().await;
            let folder = dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
            self.asked.lock().unwrap().push((folder.clone(), prompt.lines().next().unwrap_or_default().to_string()));
            let text: String = std::fs::read_dir(dir)?.flatten().filter_map(|f| std::fs::read_to_string(f.path()).ok()).collect();
            let list = prompt.rsplit("\n\n").next().unwrap_or_default();
            Ok(match schema {
                CASES_SCHEMA => serde_json::json!({ "cases": self.words.iter().map(|w| serde_json::json!({ "situation": format!("A customer brings up {w}"), "right": w })).collect::<Vec<_>>() }),
                ANSWERS_SCHEMA => {
                    let answers = list.lines().filter_map(|l| Some((l.split_once('.')?.0.parse::<u32>().ok()?, l.rsplit(' ').next()?)));
                    let mut stumbles = self.stumbles.lock().unwrap();
                    let answers: Vec<Value> = answers
                        .map(|(n, w)| {
                            let trips = folder == "b" && stumbles.iter().position(|s| *s == w).map(|i| stumbles.remove(i)).is_some();
                            serde_json::json!({ "n": n, "does": if text.contains(w) && !trips { w } else { "asks" } })
                        })
                        .collect();
                    serde_json::json!({ "answers": answers })
                }
                _ => {
                    let said = |k: &str| prompt.lines().filter_map(|l| l.trim().strip_prefix(k).map(str::to_string)).collect::<Vec<_>>();
                    let marks: Vec<Value> = said("Should: ").iter().zip(said("Did: ")).enumerate().map(|(i, (s, d))| serde_json::json!({ "n": i + 1, "correct": *s == d })).collect();
                    serde_json::json!({ "marks": marks })
                }
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::Fake;
    use super::*;
    use crate::fixtures::temp_dir;

    const PAGE: &str = "---\nname: ada-billing\ndescription: Use when you bill a customer.\n---\n\n# Billing\n\n## Rules\n\n\
- Bill the café on the 28 February run, never later (taught 2026-02-01)\n\
- Round every invoice to 0.05 because the café pays in coins (taught 2026-03-01)\n\
- Ask Zoë before you bill more than $1,200 (taught 2026-04-01)\n\n\
## Steps\n\n1. Run `./ledger.sh --café` and check each line.\n2. Send the invoice, then wait 14 days.\n";
    const SHORT: &str = "---\nname: ada-billing\ndescription: Use when you bill a customer.\n---\n\n# Billing\n\n\
- Bill on time, in the way that suits how they pay. Unsure what Pat meant? Open `examples.md`.\n\
- Above $1,200, Zoë decides.\n\n\
1. Run `./ledger.sh --café`. Done when each line matches.\n2. Send it. Chase after 14 days.\n";

    fn skill(files: &[(&str, &str)]) -> BTreeMap<String, String> {
        files.iter().map(|(f, t)| (f.to_string(), t.to_string())).collect()
    }

    fn rewrite(text: &str) -> Rewrite {
        Rewrite { skill: "ada-billing".into(), page: "SKILL.md".into(), text: text.into(), ..Default::default() }
    }

    #[test]
    fn a_rewrite_keeps_what_you_taught_word_for_word_beside_the_page() {
        let d = draft(&skill(&[("SKILL.md", PAGE)]), 6_000, &rewrite(SHORT)).unwrap();
        assert_eq!(d.kept, 3, "each rule");
        assert_eq!(d.moved, vec!["28 February", "0.05"], "what only that file says now, which the test asks about first");
        assert!(cases_prompt("SKILL.md", &d.moved).contains("- 28 February\n- 0.05") && !cases_prompt("SKILL.md", &[]).contains("Start with these"));
        let words = &d.files[EXAMPLES];
        for line in tidy::taught_lines(PAGE).into_iter().map(|(_, l)| l) {
            assert!(words.contains(&line), "{line} is in {words}");
        }
        let snap = |files: &BTreeMap<String, String>| files.iter().map(|(f, t)| (("ada-billing".to_string(), f.clone()), t.clone())).collect();
        let gone = tidy::dropped(&snap(&skill(&[("SKILL.md", PAGE)])), &snap(&d.files), &[], &[]);
        assert!(gone.is_empty(), "so the tidy's safety net has nothing to put back: {gone:?}");
        assert!(crate::health::page_limit("ada", "ada-billing", EXAMPLES, words).is_none(), "and that file is no page");

        let same_words = SHORT.replace("- Above $1,200, Zoë decides.", "- Ask Zoë before you bill more than $1,200");
        assert_eq!(draft(&skill(&[("SKILL.md", PAGE)]), 6_000, &rewrite(&same_words)).unwrap().kept, 3, "one the page repeats without its mark would lose its protection");
        let marked = SHORT.replace("- Above $1,200, Zoë decides.", "- Ask Zoë before you bill more than $1,200 (taught 2026-04-01)");
        assert_eq!(draft(&skill(&[("SKILL.md", PAGE)]), 6_000, &rewrite(&marked)).unwrap().kept, 2, "one that stays taught on the page has a home");

        // A second rewrite adds under the same heading, above what it holds.
        let there = format!("# Cases\n\n{WORDS_HEADING}\n\n- Bill in euros (taught 2026-01-01)\n\n## Cases\n\n- The café paid twice.\n");
        let d = draft(&skill(&[("SKILL.md", PAGE), (EXAMPLES, &there)]), 6_000, &rewrite(SHORT)).unwrap();
        let words = &d.files[EXAMPLES];
        assert_eq!(words.matches(WORDS_HEADING).count(), 1, "{words}");
        assert!(words.contains(&format!("{WORDS_HEADING}\n\n- Bill the café")) && words.ends_with("(taught 2026-04-01)\n\n- Bill in euros (taught 2026-01-01)\n\n## Cases\n\n- The café paid twice.\n"), "{words}");
        assert_eq!(draft(&skill(&[("SKILL.md", PAGE), (EXAMPLES, words)]), 6_000, &rewrite(SHORT)).unwrap().kept, 0, "a rule already there is not copied twice");
    }

    #[test]
    fn a_rule_that_runs_over_several_lines_is_kept_whole() {
        let wrapped = PAGE.replace("the 28 February run, never", "the 28\n  February run,\n  never").replace("`./ledger.sh --café` and check", "`./ledger.sh\n   --café` and check");
        let d = draft(&skill(&[("SKILL.md", &wrapped)]), 6_000, &rewrite(SHORT)).unwrap();
        assert!(d.files[EXAMPLES].contains("\n- Bill the café on the 28 February run, never later (taught 2026-02-01)\n- Round every"), "{}", d.files[EXAMPLES]);
        assert_eq!((d.kept, d.moved), (3, vec!["28 February".to_string(), "0.05".to_string()]), "and its details are the ones it has on one line");
    }

    #[test]
    fn a_rule_is_kept_with_all_that_belongs_to_it() {
        let kept = |block: &str, beside: &[(&str, &str)]| {
            let page = PAGE.replace("## Steps\n\n", &format!("## Customers\n\n{block}\n\n## Steps\n\n"));
            let d = draft(&skill(&[&[("SKILL.md", page.as_str())], beside].concat()), 6_000, &rewrite(SHORT)).unwrap();
            let again = draft(&skill(&[&[("SKILL.md", page.as_str()), (EXAMPLES, &d.files[EXAMPLES])], beside].concat()), 6_000, &rewrite(SHORT)).unwrap();
            assert_eq!(again.kept, 0, "what was copied is found again: {}", d.files[EXAMPLES]);
            d.files[EXAMPLES].split_once("(taught 2026-04-01)\n").unwrap().1.to_string()
        };
        let list = "- Never remind these (taught 2026-03-01):\n  - Olive Bakery\n  - Café Zoë";
        for (block, words) in [
            (list, None),
            ("- Never remind these (taught 2026-03-01)\n  + Olive Bakery\n    - not in May\n  + Café Zoë", None),
            ("- Never remind the bakery (taught 2026-03-01)\n\n  They asked by letter.", None),
            ("- Bill early (taught 2026-03-01), except the bakery", None),
            ("- オリーブ店に催促しない (taught 2026-03-01)", None),
            ("1. Never remind (taught 2026-03-01)\n   1) Olive Bakery\n   2) Café Zoë", Some("- Never remind (taught 2026-03-01)\n  1) Olive Bakery\n  2) Café Zoë")),
            ("- Never remind (taught 2026-03-01)\n  - Olive Bakery\n\u{3000}- Café Zoë", Some("- Never remind (taught 2026-03-01)\n  - Olive Bakery\n  - Café Zoë")),
            ("Never remind these: (taught 2026-03-01)\n\n- Olive Bakery\n\n  Asked by letter.\n- Café Zoë", Some("- Never remind these: (taught 2026-03-01)\n\n  - Olive Bakery\n\n    Asked by letter.\n  - Café Zoë")),
            ("Never remind these (taught 2026-03-01):\n\n| Who | Why |\n|---|---|\n| Olive | letter |", Some("- Never remind these (taught 2026-03-01):\n\n  | Who | Why |\n  |---|---|\n  | Olive | letter |")),
            ("Write just this (taught 2026-03-01):\n\n> Dear Olive, pay when ready.", Some("- Write just this (taught 2026-03-01):\n\n  > Dear Olive, pay when ready.")),
            ("**Write just this (taught 2026-03-01):**\n\nDear Olive, pay when ready.", Some("- **Write just this (taught 2026-03-01):**\n\n  Dear Olive, pay when ready.")),
            ("Run this (taught 2026-03-01):\n\n    ./ledger.sh --café", Some("- Run this (taught 2026-03-01):\n\n      ./ledger.sh --café")),
            ("1. Never remind these (taught 2026-03-01):\n- Olive Bakery\n- Café Zoë", Some("- Never remind these (taught 2026-03-01):\n  - Olive Bakery\n  - Café Zoë")),
            ("- Never remind these\n  - Olive Bakery\n  - Café Zoë (taught 2026-03-01)", None),
            ("- Never remind these:\n  - Olive Bakery\n\n  (taught 2026-03-01)", None),
            ("Never remind these:\n\n- Olive Bakery\n- Café Zoë\n\n(taught 2026-03-01)", Some("- Never remind these:\n\n  - Olive Bakery\n  - Café Zoë\n\n  (taught 2026-03-01)")),
            ("| Never remind | Why |\n|---|---|\n| Olive | letter (taught 2026-03-01) |", Some("- | Never remind | Why |\n  |---|---|\n  | Olive | letter (taught 2026-03-01) |")),
            ("### Never remind (taught 2026-03-01)\n\nOlive Bakery.\n\n- Café Zoë", Some("- Never remind (taught 2026-03-01)\n\n  Olive Bakery.\n\n  - Café Zoë")),
            ("### Never remind\n(taught 2026-03-01)\n\n- Olive Bakery", Some("- Never remind\n  (taught 2026-03-01)\n\n  - Olive Bakery")),
            ("Never remind these two,\n#41 and\n#42 (taught 2026-03-01)\n\nBill the others.", Some("- Never remind these two, #41 and #42 (taught 2026-03-01)")),
            ("- #41 is never reminded (taught 2026-03-01)", None),
            ("- Never remind\n  - these\n    - Olive Bakery\n\n    - Café Zoë (taught 2026-03-01)", None),
            ("1. Bill these:\n\nNever remind these:\n1. Olive Bakery\n2. Café Zoë (taught 2026-03-01)", Some("- Bill these:\n\n  Never remind these:\n  1. Olive Bakery\n  2. Café Zoë (taught 2026-03-01)")),
            ("- ```\n  # remind\n  ```\n\n  Never run it (taught 2026-03-01)", None),
            ("- Never remind these (taught 2026-03-01)\n  - Olive Bakery\n\t- Café Zoë", Some("- Never remind these (taught 2026-03-01)\n  - Olive Bakery\n    - Café Zoë")),
        ] {
            assert_eq!(kept(block, &[]), format!("{}\n", words.unwrap_or(block)));
        }
        assert_eq!(kept(&format!("{list}\n- Bill them all the same"), &[]), format!("{list}\n"), "the item after it is another");
        assert_eq!(kept("Never remind the bakery (taught 2026-03-01)\n\n- Bill them all the same", &[]), "- Never remind the bakery (taught 2026-03-01)\n", "nor is a list it does not lead to");
        let cases = "# Cases\n\n## Rules word for word\n\n```\n# the café's own script\n```\n";
        assert!(draft(&skill(&[("SKILL.md", PAGE), (EXAMPLES, cases)]), 6_000, &rewrite(SHORT)).unwrap().files[EXAMPLES].ends_with("(taught 2026-04-01)\n\n```\n# the café's own script\n```\n"), "a `#` in a code block there ends nothing");
        assert!(draft(&skill(&[("SKILL.md", PAGE), (EXAMPLES, "## Rules word for word\nAs they were said.\n")]), 6_000, &rewrite(SHORT)).unwrap().files[EXAMPLES].ends_with("(taught 2026-04-01)\n\nAs they were said.\n"), "what is right under the heading is no part of a rule");
        assert_eq!(kept(list, &[("quiet.md", list)]), "", "a file that holds the rule and its list keeps it");
        assert_eq!(kept(list, &[("quiet.md", &list.replace("\n  - Café Zoë", ""))]), format!("{list}\n"), "one that lacks a customer does not");
    }

    #[test]
    fn names_that_differ_only_in_capitals_are_refused_because_they_can_be_one_file() {
        let page = skill(&[("SKILL.md", PAGE)]);
        for file in ["Examples.md", "skill.md"] {
            let r = Rewrite { beside: skill(&[(file, "- The café paid twice.")]), ..rewrite(&SHORT.replace("`examples.md`", &format!("`examples.md` or `{file}`"))) };
            let why = draft(&page, 6_000, &r).unwrap_err();
            assert!(why.contains(&format!("`{file}`")) && why.contains("differ only in capitals"), "{why}");
        }
    }

    #[test]
    fn a_rewrite_that_loses_an_exact_detail_names_it() {
        let page = skill(&[("SKILL.md", PAGE)]);
        let less = SHORT.replace("`./ledger.sh --café`", "the ledger check").replace("Chase after 14 days", "Chase later");
        let why = draft(&page, 6_000, &rewrite(&less)).unwrap_err();
        assert!(why.contains("- ./ledger.sh --café\n- 14\n") && !why.contains("1,200") && !why.contains("28 February"), "only what is nowhere: {why}");
        let flag = PAGE.replace("--café", "-D");
        let why = draft(&skill(&[("SKILL.md", &flag)]), 6_000, &rewrite(&SHORT.replace("--café", "-d"))).unwrap_err();
        assert!(why.contains("- ./ledger.sh -D\n"), "another case is another command: {why}");
        let said = Rewrite { left_out: vec!["`./ledger.sh --café`".into(), "14".into()], ..rewrite(&less) };
        assert!(draft(&page, 6_000, &said).is_ok(), "what no run needs is left out on purpose");
        let beside = Rewrite { beside: skill(&[("ledger.md", "Run `./ledger.sh --café`, then wait 14 days.")]), ..rewrite(&less) };
        let why = draft(&page, 6_000, &beside).unwrap_err();
        assert!(why.contains("never says when to open `ledger.md`"), "{why}");
        let other = SHORT.replace("`examples.md`", "`worked-examples.md`");
        assert!(draft(&page, 6_000, &rewrite(&other)).unwrap_err().contains("never says when to open `examples.md`"), "another file is not this one");
        let pointed = Rewrite { text: less.replace("the ledger check", "the check in `ledger.md`"), ..beside };
        assert_eq!(draft(&page, 6_000, &pointed).unwrap().files["ledger.md"], "Run `./ledger.sh --café`, then wait 14 days.\n");
    }

    #[test]
    fn a_rewrite_is_shorter_within_its_limit_and_still_the_same_skill() {
        let page = skill(&[("SKILL.md", PAGE), ("rates.md", "- Hourly rate\n")]);
        let refused = |r: Rewrite, limit: usize, why: &str| {
            let said = draft(&page, limit, &r).unwrap_err();
            assert!(said.contains(why), "{said}");
        };
        refused(rewrite(PAGE), 6_000, "it is no shorter");
        refused(rewrite(SHORT), 200, "this page holds 200");
        refused(rewrite(&SHORT.replace("name: ada-billing", "name: ada")), 6_000, "Keep the page's frontmatter: `name: ada-billing`");
        refused(rewrite(&SHORT.replace("description: Use when you bill a customer.", "description:")), 6_000, "Keep the page's frontmatter");
        refused(rewrite(&SHORT.replace(" Open `examples.md`.", "")), 6_000, "OmegaStar keeps the rules' own words there");
        refused(Rewrite { page: "old.md".into(), ..rewrite(SHORT) }, 6_000, "ada-billing has no old.md");
        refused(Rewrite { beside: skill(&[("SKILL.md", "Hi")]), ..rewrite(SHORT) }, 6_000, "cannot go beside the page");
        refused(Rewrite { beside: skill(&[("run.sh", "ls")]), ..rewrite(SHORT) }, 6_000, "cannot go beside the page");
        let adds = Rewrite { beside: skill(&[("rates.md", "- Night rate")]), ..rewrite(&SHORT.replace("Send it.", "Send it at the rate in `rates.md`.")) };
        assert_eq!(draft(&page, 6_000, &adds).unwrap().files["rates.md"], "- Hourly rate\n\n- Night rate\n", "a file that is there keeps what it holds");
    }

    #[test]
    fn exact_details_are_the_ones_where_nearly_right_is_wrong() {
        let text = "---\nname: ada\ndescription: Use for 99 things.\n---\n# Ada\n\n12. Pay `zoë@café.example` $5 or 7.5% by 5 Nov, not 6 Nov 2026 (taught 2026-11-05)\n\
- Three tries, 2 at most, see #41, since 2024: 1,200 kg.\n- Ask Zoë first (taught 2026-11-05). Then run `./late.sh`.\n\n```sh\n./go.sh 8\n```\n";
        assert_eq!(exact_details(text), vec!["zoë@café.example", "$5", "7.5%", "5 Nov", "1,200", "./late.sh", "./go.sh 8"]);
        let text = "- Close by March 5 or 5th April, not May 6, 2026.\n- At most 2000 euros at [the café's rates](rates.md#night) since 2024, as [above](#rules).\n- Sent in Oct: 13 letters, and by Sep, 5.\n- Forms are on https://café.example/forms.\n";
        assert_eq!(exact_details(text), vec!["March 5", "5th April", "rates.md#night", "2000", "13", "https://café.example/forms"]);
        let text = "Send it with:\n\n    ./send.sh --café now\n    ./send.sh --all\n\n- Then wait:\n\n    a day or so, and\n\n      ./chase.sh --café\n";
        assert_eq!(exact_details(text), vec!["./send.sh --café now", "./send.sh --all", "./chase.sh --café"], "code without a fence, and no paragraph of an item");
        for (hay, detail, is) in [("pay 10 today", "10", true), ("pay 100", "10", false), ("pay 10.5", "10", false), ("pay 10.", "10", true), ("pay 2,10", "10", false), ("say café10", "10", false), ("$5 each", "$5", true), ("$50", "$5", false), ("since 2026-03-14", "14", false), ("10-14 days", "14", false), ("a 14-day wait", "14", true), ("./café --live-test", "./café --live", false), ("./café --live.", "./café --live", true), ("MAX_LEN_2", "MAX_LEN", false), ("_14_ days", "14", true), ("", "10", false)] {
            assert_eq!(holds(hay, detail), is, "{detail} in {hay}");
        }
    }

    /// A folder with the skill as it was, as it would be, and an empty one.
    fn folders(tag: &str, was: &str, now: &str) -> std::path::PathBuf {
        let dir = temp_dir(tag);
        for (name, text) in [("a", was), ("b", now)] {
            std::fs::create_dir_all(dir.join(name)).unwrap();
            std::fs::write(dir.join(name).join("SKILL.md"), text).unwrap();
        }
        std::fs::create_dir_all(dir.join("c")).unwrap();
        dir
    }

    #[tokio::test]
    async fn a_situation_only_the_old_page_gets_right_is_lost_once_it_is_wrong_twice() {
        let words = vec!["cash", "cards", "coins", "tips", "tax", "rent", "beans", "milk"];
        let dir = folders("rewrite-test", "cash cards coins tips tax rent beans", "cash cards coins tax rent beans milk");
        let (a, b, c) = (dir.join("a"), dir.join("b"), dir.join("c"));
        let at = || Folders { was: &a, now: &b, empty: &c };
        let model = Fake { words: words.clone(), stumbles: vec!["cash"].into(), ..Default::default() };
        let (past, t) = test(&model, "Ada, bookkeeper", "SKILL.md", at(), &["9:30".into()], None).await.unwrap();
        assert_eq!((t.cases, t.was, t.now), (8, 7, 7), "cash was a stray, tips is lost, milk is new");
        assert_eq!(t.lost.iter().map(|l| (l.case.right.as_str(), l.did.as_str())).collect::<Vec<_>>(), vec![("tips", "asks")]);
        let said = lost_text(&t);
        assert!(said.contains("8 situations") && said.contains("- A customer brings up tips\n  The page as it is: tips\n  Your rewrite: asks") && !said.contains("cash"), "{said}");
        let asked = std::mem::take(&mut *model.asked.lock().unwrap());
        assert_eq!(asked.len(), 7, "the situations, two answers, two marks, and the doubtful ones once more: {asked:?}");
        assert!(asked.iter().all(|(dir, p)| !p.starts_with("Mark") || dir == "c"), "marked where there is nothing to read: {asked:?}");

        // A second try at the same page is put to the same situations, and the old page is not asked again.
        std::fs::write(b.join("SKILL.md"), words.join(" ")).unwrap();
        let (again, t) = test(&model, "Ada, bookkeeper", "SKILL.md", at(), &[], Some(past.clone())).await.unwrap();
        assert_eq!((t.was, t.now, t.lost.len()), (7, 8, 0));
        assert_eq!((again, model.asked.lock().unwrap().len()), (past.clone(), 2));

        let (other, _) = test(&model, "Ada, bookkeeper", "SKILL.md", at(), &["€60".into()], Some(past.clone())).await.unwrap();
        assert_eq!(other.about, vec!["€60"], "one that moves another detail gets situations about that one");

        let few = Fake { words: vec!["cash"], ..Default::default() };
        assert!(test(&few, "Ada", "SKILL.md", at(), &[], None).await.is_err(), "too few situations judge nothing");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
