//! What an employee owns, as the one page that says it: `what-you-own.md` in their folder. It holds what they look
//! after, what good looks like, what they decide alone and what they ask first, in plain words anyone may edit.
//! OmegaStar writes to it only to fold in what older builds kept beside it (an objective and a list of
//! responsibilities) and to carry out a proposal you went ahead with, which adds, replaces or removes one `## <name>`
//! section. Pure.

use crate::claude::one_line;
use crate::model::{Employee, Responsibility};

/// The labels of the lines a section says its details on, as `section` writes them and `read_section` reads them.
const MEASURE: &str = "Measure";
pub const DECIDES: &str = "Decides alone";
const ASKS: &str = "Asks first";
const SKILLS: &str = "Skills";
const SCHEDULES: &str = "Schedules";

/// The line that opens a page OmegaStar starts.
pub fn title(owner: &str) -> String {
    format!("# What {} owns", one_line(owner))
}

/// A heading line's depth and words, None for any other line.
pub fn heading(line: &str) -> Option<(usize, &str)> {
    let t = line.trim();
    let depth = t.chars().take_while(|c| *c == '#').count();
    ((1..=6).contains(&depth) && t[depth..].starts_with([' ', '\t'])).then(|| (depth, t[depth..].trim()))
}

/// What follows `label:` on `line` when the line is that label's: after a list mark if it has one, the label in any
/// case. None for any other line.
pub fn labelled<'a>(line: &'a str, label: &str) -> Option<&'a str> {
    let t = line.trim();
    let t = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")).unwrap_or(t).trim_start();
    let said = t.get(..label.len()).filter(|head| head.eq_ignore_ascii_case(label))?;
    t[said.len()..].trim_start().strip_prefix(':').map(str::trim)
}

/// `name` lowercased, its letters and digits kept and each run of anything else made one `-`.
fn slug(name: &str) -> String {
    let mut s = String::new();
    for c in name.to_lowercase().chars() {
        if c.is_alphanumeric() {
            s.push(c);
        } else if !s.is_empty() && !s.ends_with('-') {
            s.push('-');
        }
    }
    s.trim_end_matches('-').to_string()
}

/// Whether two section names are the same one, whatever their case, spacing and punctuation.
pub fn same_name(a: &str, b: &str) -> bool {
    slug(a) == slug(b)
}

/// Whether `name` can head a section: it has a letter or a digit to be told apart by.
pub fn names_a_section(name: &str) -> bool {
    !slug(name).is_empty()
}

fn lf(text: &str) -> String {
    text.replace("\r\n", "\n")
}

/// `text` with the line endings the page had.
fn ended(text: String, crlf: bool) -> String {
    if crlf { text.replace('\n', "\r\n") } else { text }
}

/// Where the section headed `## <name>` sits in `page`: from its heading to the next heading as high, or the end.
fn section_at(page: &str, name: &str) -> Option<std::ops::Range<usize>> {
    let want = slug(name);
    let (mut start, mut at) = (None, 0);
    for line in page.split_inclusive('\n') {
        match (start, heading(line)) {
            (None, Some((2, words))) if !want.is_empty() && slug(words) == want => start = Some(at),
            (Some(from), Some((depth, _))) if depth <= 2 => return Some(from..at),
            _ => {}
        }
        at += line.len();
    }
    start.map(|from| from..page.len())
}

/// Whether `page` has a section headed `## <name>`.
pub fn has_section(page: &str, name: &str) -> bool {
    section_at(page, name).is_some()
}

/// The names of the sections `page` has, in its order: what its owner looks after, as `team` and `colleagues` list it.
pub fn section_names(page: &str) -> Vec<String> {
    page.lines().filter_map(heading).filter(|(depth, _)| *depth == 2).map(|(_, words)| words.to_string()).collect()
}

/// The section of `page` headed `## <name>` as written, its heading first. None when the page has no such section.
pub fn section_text(page: &str, name: &str) -> Option<String> {
    let page = lf(page);
    section_at(&page, name).map(|at| page[at].to_string())
}

/// Whether `page` already says `text`, however either is spaced or wrapped.
pub fn says(page: &str, text: &str) -> bool {
    let text = one_line(text);
    !text.is_empty() && one_line(page).contains(&text)
}

/// A duty as its section of the page: its name as the heading, its outcome as a paragraph, then a line each for its
/// measure, what they decide alone in it and what they ask first, and for its skills and schedules when it has any.
/// `schedule` names a schedule by its id.
pub fn section(r: &Responsibility, schedule: impl Fn(&str) -> String) -> String {
    let mut parts = vec![format!("## {}", one_line(&r.name))];
    if !r.outcome.trim().is_empty() {
        parts.push(r.outcome.trim().to_string());
    }
    for (label, value) in [(MEASURE, &r.measure), (DECIDES, &r.decides), (ASKS, &r.asks_first)] {
        if let Some(v) = value.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
            parts.push(format!("{label}: {v}"));
        }
    }
    if !r.skills.is_empty() {
        parts.push(format!("{SKILLS}: {}", r.skills.join(", ")));
    }
    if !r.routines.is_empty() {
        parts.push(format!("{SCHEDULES}: {}", r.routines.iter().map(|id| schedule(id)).collect::<Vec<_>>().join(", ")));
    }
    parts.join("\n\n")
}

/// The section of `page` headed `## <name>` read back as a duty, so a proposal can show it as it is now: the lines
/// `section` writes go back into their fields, schedules by the names the page gives them, and everything else is its
/// outcome, as written. None when the page has no such section.
pub fn read_section(page: &str, name: &str) -> Option<Responsibility> {
    let page = lf(page);
    let mut lines = page[section_at(&page, name)?].lines();
    let (_, words) = heading(lines.next()?)?;
    let mut r = Responsibility { id: slug(words), name: words.to_string(), ..Default::default() };
    let filled = |v: &str| Some(v.to_string()).filter(|v| !v.is_empty());
    let list = |v: &str| v.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect::<Vec<_>>();
    let mut rest: Vec<&str> = vec![];
    for line in lines {
        if let Some(v) = labelled(line, MEASURE) {
            r.measure = filled(v);
        } else if let Some(v) = labelled(line, DECIDES) {
            r.decides = filled(v);
        } else if let Some(v) = labelled(line, ASKS) {
            r.asks_first = filled(v);
        } else if let Some(v) = labelled(line, SKILLS) {
            r.skills = list(v);
        } else if let Some(v) = labelled(line, SCHEDULES) {
            r.routines = list(v);
        } else if !(line.trim().is_empty() && rest.last().is_none_or(|l| l.trim().is_empty())) {
            // One blank line between paragraphs, however many the lines taken out left.
            rest.push(line);
        }
    }
    r.outcome = rest.join("\n").trim().to_string();
    Some(r)
}

/// Whether two sections say the same thing: the same name, outcome, measure, skills, and what is decided alone and
/// asked first. Their schedules are left out, as one read from a page names them and one stored by an older build
/// lists their ids.
pub fn same_section(a: &Responsibility, b: &Responsibility) -> bool {
    let text = |v: &Option<String>| v.as_deref().map(one_line).filter(|v| !v.is_empty());
    same_name(&a.name, &b.name)
        && one_line(&a.outcome) == one_line(&b.outcome)
        && text(&a.measure) == text(&b.measure)
        && text(&a.decides) == text(&b.decides)
        && text(&a.asks_first) == text(&b.asks_first)
        && a.skills == b.skills
}

/// `page` with `objective` as the paragraph under its title, in place of `replaces` where the page still says that
/// word for word. A page with nothing on it gets `owner`'s title first, and one without a title takes it at the top.
pub fn with_objective(page: &str, owner: &str, objective: &str, replaces: Option<&str>) -> String {
    let (text, objective) = (lf(page), lf(objective.trim()));
    let out = match replaces.map(|r| lf(r.trim())).filter(|r| !r.is_empty() && text.contains(r.as_str())) {
        Some(old) => text.replacen(&old, &objective, 1),
        None => put_objective(&text, owner, &objective),
    };
    ended(out, page.contains("\r\n"))
}

fn put_objective(page: &str, owner: &str, objective: &str) -> String {
    if page.trim().is_empty() {
        return format!("{}\n\n{objective}\n", title(owner));
    }
    let first = page.split_inclusive('\n').find(|l| !l.trim().is_empty()).unwrap_or_default();
    if !matches!(heading(first), Some((1, _))) {
        return format!("{objective}\n\n{}", page.trim_start_matches('\n'));
    }
    let after = page.find(first).map_or(page.len(), |at| at + first.len());
    let (head, rest) = (page[..after].trim_end(), page[after..].trim_start_matches('\n'));
    if rest.trim().is_empty() { format!("{head}\n\n{objective}\n") } else { format!("{head}\n\n{objective}\n\n{rest}") }
}

/// `page` with the section headed `## <was>` replaced by `now` (a section's whole text), `now` added at the end when
/// `was` is None or no longer there, or that section taken out when `now` is None. A page with nothing on it gets
/// `owner`'s title first.
pub fn with_section(page: &str, owner: &str, was: Option<&str>, now: Option<&str>) -> String {
    ended(put_section(&lf(page), owner, was, now.map(lf).as_deref()), page.contains("\r\n"))
}

fn put_section(page: &str, owner: &str, was: Option<&str>, now: Option<&str>) -> String {
    let now = now.map(str::trim).filter(|n| !n.is_empty());
    match (was.and_then(|name| section_at(page, name)), now) {
        (Some(at), now) => {
            let (head, tail) = (page[..at.start].trim_end(), page[at.end..].trim_start_matches('\n'));
            let parts: Vec<&str> = [head, now.unwrap_or_default(), tail.trim_end()].into_iter().filter(|p| !p.is_empty()).collect();
            if parts.is_empty() { String::new() } else { format!("{}\n", parts.join("\n\n")) }
        }
        (None, Some(now)) if page.trim().is_empty() => format!("{}\n\n{now}\n", title(owner)),
        (None, Some(now)) => format!("{}\n\n{now}\n", page.trim_end()),
        (None, None) => page.to_string(),
    }
}

/// `page` (None: no file yet) with what an older build kept on `e` beside it folded in: their objective as the
/// paragraph under the title, then each responsibility as a section of its own (`section`). A piece the page already
/// has, the objective word for word or a section by its name, is left out, so folding again adds nothing. None when
/// there is nothing to add.
pub fn folded(page: Option<&str>, e: &Employee, schedule: impl Fn(&str) -> String) -> Option<String> {
    let was = lf(page.unwrap_or_default());
    let mut text = was.clone();
    if !says(&text, &e.objective) && !e.objective.trim().is_empty() {
        text = put_objective(&text, &e.name, &lf(e.objective.trim()));
    }
    for r in &e.responsibilities {
        if !has_section(&text, &r.name) {
            text = put_section(&text, &e.name, None, Some(&section(r, &schedule)));
        }
    }
    (text != was).then(|| ended(text, page.is_some_and(|p| p.contains("\r\n"))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures;

    fn payroll() -> Responsibility {
        Responsibility {
            id: "r1".into(),
            name: "Payroll for Zoë's café".into(),
            outcome: "Everyone is paid right and on time.".into(),
            measure: Some("Days late per month, target 0".into()),
            skills: vec!["payroll".into(), "timesheets".into()],
            routines: vec!["s1".into(), "gone".into()],
            decides: Some("Pay a timesheet up to 40 hours.".into()),
            asks_first: Some("A new payee.".into()),
            since: chrono::Utc::now(),
        }
    }

    fn label(id: &str) -> String {
        if id == "s1" { "Friday payroll".into() } else { id.to_string() }
    }

    const PAYROLL: &str = "## Payroll for Zoë's café\n\nEveryone is paid right and on time.\n\nMeasure: Days late per month, target 0\n\n\
Decides alone: Pay a timesheet up to 40 hours.\n\nAsks first: A new payee.\n\nSkills: payroll, timesheets\n\nSchedules: Friday payroll, gone";

    #[test]
    fn a_duty_is_a_section_of_plain_lines_and_reads_back_as_it_was_written() {
        assert_eq!(section(&payroll(), label), PAYROLL);
        let bare = Responsibility { name: " Receipts\n".into(), outcome: "Filed weekly.".into(), ..Default::default() };
        assert_eq!(section(&bare, label), "## Receipts\n\nFiled weekly.", "only what it has");

        let page = format!("# What Ada owns\n\nKeep the books right.\n\n{PAYROLL}\n\n## Receipts\n\nFiled weekly.\n");
        let read = read_section(&page, "payroll for  ZOË's café").unwrap();
        assert_eq!((read.id.as_str(), read.name.as_str(), read.outcome.as_str()), ("payroll-for-zoë-s-café", "Payroll for Zoë's café", "Everyone is paid right and on time."));
        assert_eq!((read.measure.as_deref(), read.decides.as_deref(), read.asks_first.as_deref()), (Some("Days late per month, target 0"), Some("Pay a timesheet up to 40 hours."), Some("A new payee.")));
        assert_eq!((read.skills, read.routines), (vec!["payroll".to_string(), "timesheets".into()], vec!["Friday payroll".to_string(), "gone".into()]));
        assert_eq!(section(&read_section(&page, "Payroll for Zoë's café").unwrap(), label), PAYROLL, "written again, it reads the same");
        assert_eq!(read_section(&page, "Stock"), None);

        // A section written by hand keeps every word: what is no labelled line is its outcome.
        let by_hand = "## Stock\n\nThe shelves match the sheet.\n- decides alone: Reorders under $50.\n\n### Suppliers\n\nOnly the two we know.\n";
        let read = read_section(by_hand, "stock").unwrap();
        assert_eq!(read.outcome, "The shelves match the sheet.\n\n### Suppliers\n\nOnly the two we know.");
        assert_eq!(read.decides.as_deref(), Some("Reorders under $50."));
        assert_eq!(labelled("  * Asks first : Any new supplier. ", ASKS), Some("Any new supplier."));
        assert_eq!(labelled("Asks firstly: no", ASKS), None);
        assert_eq!(labelled("Décides", DECIDES), None, "a shorter line with other letters is no label");
    }

    #[test]
    fn folding_puts_the_objective_under_the_title_and_each_responsibility_in_a_section_once() {
        let ada = Employee { objective: " Keep the books right.\n".into(), responsibilities: vec![payroll()], ..fixtures::employee() };
        let page = folded(None, &ada, label).unwrap();
        assert_eq!(page, format!("# What Ada owns\n\nKeep the books right.\n\n{PAYROLL}\n"));
        assert_eq!(folded(Some(&page), &ada, label), None, "folding again adds nothing");

        // Beside what the page already says: the objective right under its title, the sections at the end.
        let written = "# What Ada owns\n\n## The number I answer for\n\nDays to close.\n";
        let both = folded(Some(written), &ada, label).unwrap();
        assert_eq!(both, format!("# What Ada owns\n\nKeep the books right.\n\n## The number I answer for\n\nDays to close.\n\n{PAYROLL}\n"));
        assert_eq!(folded(Some(&both), &ada, label), None);

        // The app stopped between the write and the clear: each piece already there is left out, whatever was added since.
        let half = format!("{both}\n## Receipts\n\nFiled weekly.\n");
        assert_eq!(folded(Some(&half), &ada, label), None);
        let rewrapped = both.replace("Keep the books right.", "Keep the\nbooks  right.");
        assert_eq!(folded(Some(&rewrapped), &ada, label), None, "the same words, wrapped another way");
        let only_duty = Employee { objective: String::new(), ..ada.clone() };
        let untitled = folded(Some("The weekly signups.\r\n"), &only_duty, label).unwrap();
        assert_eq!(untitled, format!("The weekly signups.\n\n{PAYROLL}\n").replace('\n', "\r\n"), "a page keeps its line endings, and gets no title it did not have");
        let only_objective = Employee { responsibilities: vec![], ..ada.clone() };
        assert_eq!(folded(Some("The weekly signups.\n"), &only_objective, label).unwrap(), "Keep the books right.\n\nThe weekly signups.\n");
        assert_eq!(folded(Some("# What Ada owns\n"), &only_objective, label).unwrap(), "# What Ada owns\n\nKeep the books right.\n");
        assert_eq!(folded(Some("\n"), &fixtures::employee(), label), None, "nothing to fold");
    }

    #[test]
    fn a_section_is_added_replaced_or_removed_by_its_name_and_nothing_else_moves() {
        let page = "# What Ada owns\n\nKeep the books right.\n\n## Parts orders\n\nParts arrive in time.\n\n### Suppliers\n\nTwo.\n\n## Receipts\n\nFiled weekly.\n";
        let widened = with_section(page, "Ada", Some("parts  ORDERS"), Some("## Parts and cleaning orders\n\nBoth arrive in time.\n"));
        assert_eq!(widened, "# What Ada owns\n\nKeep the books right.\n\n## Parts and cleaning orders\n\nBoth arrive in time.\n\n## Receipts\n\nFiled weekly.\n");
        assert!(has_section(&widened, "Parts and cleaning orders") && !has_section(&widened, "Parts orders"));
        assert_eq!(with_section(page, "Ada", Some("Receipts"), None), "# What Ada owns\n\nKeep the books right.\n\n## Parts orders\n\nParts arrive in time.\n\n### Suppliers\n\nTwo.\n");
        assert_eq!(with_section(page, "Ada", Some("Parts orders"), None), "# What Ada owns\n\nKeep the books right.\n\n## Receipts\n\nFiled weekly.\n");
        assert_eq!(with_section(page, "Ada", None, Some("## Stock\n\nCounted.")), format!("{page}\n## Stock\n\nCounted.\n"));
        assert_eq!(with_section("", "Ada", None, Some("## Stock\n\nCounted.")), "# What Ada owns\n\n## Stock\n\nCounted.\n");
        assert_eq!(with_section(page, "Ada", Some("Stock"), None), page, "nothing by that name to take out");
        assert_eq!(with_section("## Stock\n\nCounted.\n", "Ada", Some("Stock"), None), "");
        assert!(!has_section(page, "Suppliers"), "a heading inside a section is part of it");
        assert!(!has_section(page, "?!") && !names_a_section("?!") && names_a_section("\u{1D538}"));
        assert!(same_name("Payroll for Zoë's café", "payroll for  ZOË's café") && !same_name("Payroll", "Payrolls"));
    }

    #[test]
    fn an_objective_takes_the_place_of_the_one_it_replaces() {
        let page = "# What Ada owns\n\nKeep the books right.\n\n## Receipts\n\nFiled weekly.\n";
        assert_eq!(with_objective(page, "Ada", "Close the books by the 5th.", Some("Keep the books right.")), page.replace("Keep the books right.", "Close the books by the 5th."));
        let added = "# What Ada owns\n\nClose the books by the 5th.\n\nKeep the books right.\n\n## Receipts\n\nFiled weekly.\n";
        assert_eq!(with_objective(page, "Ada", "Close the books by the 5th.", Some("An older line.")), added, "what it replaces is gone, so it goes under the title");
        assert_eq!(with_objective(page, "Ada", "Close the books by the 5th.", None), added);
        assert_eq!(with_objective("", "Ada", "Close the books by the 5th.", None), "# What Ada owns\n\nClose the books by the 5th.\n");
        assert!(says(page, "Keep the  books\nright.") && !says(page, "Keep the ledgers right.") && !says(page, " "));
    }
}
