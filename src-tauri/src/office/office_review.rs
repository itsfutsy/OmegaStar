//! The monthly office review: a routine OmegaStar seeds once on the steward, whose run reads what OmegaStar counted
//! across the whole office and puts at most three recommendations to the CEO.

use super::schedules::{runs_text, usd};
use super::tidying::steward;
use super::*;
use crate::own_page;
use std::collections::{BTreeMap, BTreeSet};

/// The days the office review looks back over.
pub(super) const OFFICE_DAYS: i64 = 30;
/// Most lines one section of the office brief lists: the rest are counted in one more line.
const SECTION_LINES: usize = 12;
/// The shortest line, in characters, that counts as kept word for word by two employees.
const SHARED_LINE_CHARS: usize = 60;
/// The fewest words in such a line, so a table rule or a path alone is not counted.
const SHARED_LINE_WORDS: usize = 6;

/// The office review's instruction, naming `ceo`.
pub(super) fn office_instruction(ceo: &str) -> String {
    format!(
        "Your monthly office review. You look after the whole office, so OmegaStar counts what every employee did over the last {OFFICE_DAYS} days below.
1. Read what OmegaStar counted. Find the few changes that would help the office most: a routine to reshape or stop, a hand-off to cut, a line kept in two places or in a colleague's folder, something an employee owns with no routine, a routine under nothing its owner owns, or work piling up on one employee.
2. A routine that rarely reaches anyone, or that hands most of its runs to one colleague, is first a question to its owner or their manager with ask_colleague (kind question): what it does on those runs. Their answer, never the count alone, is grounds for a recommendation.
3. Put at most three recommendations to {ceo}, each a card of its own with the evidence from the counts and a row labelled Based on: the counts it rests on, the {OFFICE_DAYS} days they cover, and anything you assumed.
4. When {ceo} approves one, hand it to the employee whose work it changes with ask_colleague (kind task), saying what done looks like.
Each recommendation is its card, which already reaches {ceo}, so your report is the usual one or two sentences and never repeats them."
    )
}

/// Keeps the monthly office review on the office's steward (`tidying::steward`): seeds it once per office, on the
/// first of each month at 8 am, and moves it, keeping its times and edits, to whoever is steward now. A review someone
/// deletes never returns, unless everyone leaves: an office nobody is left in seeds it again with its next hire.
pub(super) fn place_office_review(db: &Store) -> Result<()> {
    let everyone = db.employees()?;
    let Some(steward) = steward(&everyone) else { return db.set_office_review_seeded(false) };
    match db.all_schedules()?.into_iter().find(|(s, _)| s.office) {
        Some((mut s, last)) if s.employee_id != steward.id => {
            log!("the office review moves to {}, the office's steward now", steward.id);
            s.employee_id = steward.id.clone();
            db.save_schedule(&s, last)
        }
        Some(_) => Ok(()),
        None if db.office_review_seeded()? => Ok(()),
        None => {
            let s = Schedule {
                id: uuid::Uuid::new_v4().to_string(),
                employee_id: steward.id.clone(),
                label: "Office review".into(),
                cron: "0 8 1 * *".into(),
                instruction: office_instruction(&ceo_of(db)?),
                enabled: true,
                created_at: Some(now()),
                misfire: Misfire::CatchUp,
                quiet: false,
                model: None,
                effort: None,
                review: false,
                active_hours: false,
                condition: None,
                set_by_manager: false,
                unattended: false,
                condition_log: None,
                office: true,
                next_fire: None,
            };
            db.save_schedule(&s, now())?;
            db.set_office_review_seeded(true)
        }
    }
}

/// `items` joined as a list is said: "A", "A and B", "A, B and C". Pure.
fn and_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// `lines` under `title`, at most SECTION_LINES of them and a count of the rest; `None` when there are none.
fn section(title: &str, lines: Vec<String>) -> Option<String> {
    if lines.is_empty() {
        return None;
    }
    let more = lines.len().saturating_sub(SECTION_LINES);
    let mut shown: Vec<String> = lines.into_iter().take(SECTION_LINES).collect();
    if more > 0 {
        shown.push(format!("- and {more} more"));
    }
    Some(format!("{title}\n{}", shown.join("\n")))
}

/// One section of an employee's what-you-own.md, as the office brief reads it: its name, its words in lower case, and
/// whether its Schedules line lists anything.
struct Owned {
    name: String,
    text: String,
    listed: bool,
}

/// What OmegaStar counted across the office over the `days` before `at`, measured with no model: each routine's
/// runs, reach, skill changes, failures and cost; routines that hand a task to the same colleague in 60% or more of
/// their finished runs; hand-offs per pair, with the ones the loop guard paused; skill lines that point into a
/// colleague's folder; lines of 60 or more characters two or more employees keep word for word, leaving out the role
/// skill's own scaffold (`catalog` gives its granted lines); the sections of each employee's what-you-own.md that name
/// no routine and the routines no section of their owner's page names; and each employee's runs, hours and share of
/// tokens. Every section lists at most SECTION_LINES
/// lines, a section with nothing in it is left out, and with nothing at all the brief is empty. `db` reads the whole
/// office, so give it a connection of its own (`Store::reader`).
pub(super) fn office_brief(db: &Store, data_dir: &Path, catalog: &[SkillInfo], at: Ts, days: i64) -> Result<String> {
    let since = at - chrono::Duration::days(days);
    let tz = db.settings()?.unwrap_or_default().zone();
    let everyone = db.employees()?;
    let name = |id: &str| everyone.iter().find(|e| e.id == id).map(|e| e.name.clone());
    let quote = |s: &str| claude::clip(&claude::one_line(s), 120);
    let mut sections = vec![];

    let counts: Vec<RoutineUsage> = db.routine_counts(None, since)?.into_iter().filter(|c| name(&c.employee_id).is_some()).collect();
    let routines = counts
        .iter()
        .filter_map(|c| {
            let cost = usd(c.cost_usd).map(|u| format!(", {u}")).unwrap_or_default();
            Some(format!(
                "- {}'s {}: {}, reached someone in {}, changed a skill in {}, failed {}{cost}",
                name(&c.employee_id)?,
                c.label,
                runs_text(c.runs),
                c.reached,
                c.skill_changed,
                c.failed
            ))
        })
        .collect();
    sections.extend(section("Routines, busiest first. A run reached someone when it raised a card or handed work to a colleague. Costs are at API list price:", routines));

    let tasks = db.routine_tasks(since)?;
    let handing = counts
        .iter()
        .flat_map(|c| tasks.iter().filter(move |(s, _, n)| *s == c.schedule_id && *n * 10 >= c.runs * 6 && c.runs > 0).map(move |(_, to, n)| (c, to, *n)))
        .filter_map(|(c, to, n)| Some(format!("- {}'s {} handed {} a task in {n} of {} finished runs", name(&c.employee_id)?, c.label, name(to)?, c.runs)))
        .collect();
    sections.extend(section("Routines that hand a task to the same colleague in most runs:", handing));

    // Only pairs where both are still here, so the paused count in the title matches the pairs listed.
    let pairs: Vec<(String, String, HandoffCount)> = db.handoff_counts(since)?.into_iter().filter_map(|p| Some((name(&p.from)?, name(&p.to)?, p))).collect();
    let paused: u32 = pairs.iter().map(|(.., p)| p.paused).sum();
    let handoffs = pairs
        .iter()
        .map(|(from, to, p)| {
            let said: Vec<String> = [(p.tasks, "task", "tasks"), (p.questions, "question", "questions"), (p.paused, "of them paused", "of them paused")]
                .into_iter()
                .filter(|(n, ..)| *n > 0)
                .map(|(n, one, many)| format!("{n} {}", if n == 1 { one } else { many }))
                .collect();
            format!("- {from} to {to}: {}", said.join(", "))
        })
        .collect();
    let chains = match paused {
        0 => String::new(),
        1 => " OmegaStar paused 1 hand-off whose chain ran long or went back and forth.".into(),
        n => format!(" OmegaStar paused {n} hand-offs whose chains ran long or went back and forth."),
    };
    sections.extend(section(&format!("Hand-offs between colleagues, busiest first.{chains}"), handoffs));

    // Every employee's skill files, read once for both of the sections that look inside them.
    let files: Vec<(&Employee, own_skills::Snapshot)> =
        everyone.iter().map(|e| (e, own_skills::snapshot(&own_skills::skills_dir(&data_dir.join("employees").join(&e.id))))).collect();
    let mut pointers = vec![];
    for (e, snap) in &files {
        for ((skill, file), text) in snap {
            for line in text.lines() {
                let into: Vec<String> = everyone
                    .iter()
                    .filter(|o| o.id != e.id && (line.contains(&format!("{}/", o.id)) || line.contains(&format!("{}\\", o.id))))
                    .map(|o| format!("{}'s", o.name))
                    .collect();
                let folders = if into.len() == 1 { "folder" } else { "folders" };
                if !into.is_empty() {
                    pointers.push(format!("- {}'s {skill}/{file} points into {} {folders}: \"{}\"", e.name, and_list(&into), quote(line)));
                }
            }
        }
    }
    sections.extend(section("Skill lines that point into a colleague's folder, which is theirs to change:", pointers));

    let scaffold: HashSet<String> = everyone.iter().flat_map(|e| own_skills::role_skill_text(e, catalog).lines().map(|l| l.trim().to_string()).collect::<Vec<_>>()).collect();
    let mut keepers: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (e, snap) in &files {
        for line in snap.values().flat_map(|t| t.lines()).map(str::trim) {
            if line.chars().count() >= SHARED_LINE_CHARS && line.split_whitespace().count() >= SHARED_LINE_WORDS && !scaffold.contains(line) {
                keepers.entry(line).or_default().insert(e.name.as_str());
            }
        }
    }
    let mut shared: Vec<(&str, Vec<&str>)> = keepers.into_iter().filter(|(_, who)| who.len() >= 2).map(|(l, who)| (l, who.into_iter().collect())).collect();
    shared.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.0.cmp(b.0)));
    let shared = shared.into_iter().map(|(line, who)| format!("- \"{}\": kept by {}", quote(line), who.join(", "))).collect();
    sections.extend(section("Lines two or more employees keep word for word in their skills:", shared));

    // What each employee owns is their page. A section names a routine on its Schedules line or anywhere in its words.
    let schedules: Vec<Schedule> = db.all_schedules()?.into_iter().map(|(s, _)| s).collect();
    let names = |part: &Owned, s: &Schedule| {
        let label = claude::one_line(&s.label).to_lowercase();
        !label.is_empty() && part.text.contains(&label)
    };
    let owned: Vec<(&Employee, Vec<Owned>)> = everyone
        .iter()
        .map(|e| {
            let page = fs::read_to_string(data_dir.join("employees").join(&e.id).join(own_skills::OWN_FILE)).unwrap_or_default();
            let part = |name: String| {
                let listed = own_page::read_section(&page, &name).is_some_and(|r| !r.routines.is_empty());
                Some(Owned { text: own_page::section_text(&page, &name)?.to_lowercase(), listed, name })
            };
            (e, own_page::section_names(&page).into_iter().filter_map(part).collect())
        })
        .collect();
    let unrouted = owned
        .iter()
        .flat_map(|(e, parts)| {
            let schedules = &schedules;
            parts
                .iter()
                .filter(move |p| !p.listed && !schedules.iter().any(|s| s.employee_id == e.id && names(p, s)))
                .map(move |p| format!("- {}: {}", e.name, claude::one_line(&p.name)))
        })
        .collect();
    sections.extend(section("What someone owns with no routine:", unrouted));

    let orphans = schedules
        .iter()
        .filter(|s| s.enabled && !s.review && !s.office)
        .filter_map(|s| {
            let (e, parts) = owned.iter().find(|(e, _)| e.id == s.employee_id)?;
            (!parts.iter().any(|p| names(p, s))).then(|| format!("- {}'s {}", e.name, s.label))
        })
        .collect();
    sections.extend(section("Routines under nothing their owner owns:", orphans));

    let mut time: Vec<(String, EmployeeTime)> = db.employee_time(since)?.into_iter().filter_map(|t| Some((name(&t.employee_id)?, t))).collect();
    time.sort_by(|a, b| b.1.tokens.cmp(&a.1.tokens).then(b.1.runs.cmp(&a.1.runs)).then(a.0.cmp(&b.0)));
    let tokens: u64 = time.iter().map(|(_, t)| t.tokens).sum();
    let busy = time
        .iter()
        .map(|(who, t)| {
            let share = if tokens == 0 { "no tokens recorded".to_string() } else { format!("{:.0}% of the tokens", t.tokens as f64 * 100.0 / tokens as f64) };
            format!("- {who}: {}, {:.1} hours, {share}", runs_text(t.runs), t.hours)
        })
        .collect();
    sections.extend(section("Each employee's finished runs, the hours they ran and their share of the office's tokens:", busy));

    if sections.is_empty() {
        return Ok(String::new());
    }
    let day = since.with_timezone(&tz).format("%A %-d %B");
    Ok(format!("## What OmegaStar counted across the office since {day}\n\n{}", sections.join("\n\n")))
}

impl Office {
    /// At startup: seeds the office review once, or moves it to the current steward (`place_office_review`).
    pub(super) fn seed_office_review(&self) -> Result<()> {
        let db = self.db();
        db.tx(|| place_office_review(&db))
    }

    /// The run of the office review `s` for its slot `slot`, created at `at`, with its brief: the brief is read
    /// through a connection of its own, with the office's store free, and the run is inserted after. `None` when the
    /// slot already has its run, or the employee has gone since.
    pub(super) fn office_run(&self, s: &Schedule, slot: Ts, at: Ts) -> Result<Option<Run>> {
        let reader = Store::reader(&self.0.data_dir.join(crate::store::DB_FILE))?;
        let ceo = ceo_of(&reader)?;
        let instruction = if s.instruction.trim().is_empty() { office_instruction(&ceo) } else { s.instruction.clone() };
        let brief = office_brief(&reader, &self.0.data_dir, &self.skill_catalog(), slot, OFFICE_DAYS).unwrap_or_else(|e| {
            log!("counting the office for the office review failed: {e}");
            String::new()
        });
        drop(reader);
        let prompt = if brief.is_empty() { instruction } else { format!("{instruction}\n\n{brief}") };
        let kind = RunKind::Scheduled { schedule_id: s.id.clone(), slot, label: s.label.clone(), quiet: s.quiet, model: s.model.clone(), effort: s.effort, review: false, office: true };
        let run = Run::new(&s.employee_id, kind, prompt, at);
        let db = self.db();
        if db.employee(&s.employee_id)?.is_none() {
            return Ok(None);
        }
        Ok(db.insert_run(&run, &run.id)?.then_some(run))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{acme, employee_named, open_office, person, task, temp_dir};

    /// Ada, who reports to you, then Bo and Cy, who report to her, then Zoë, who reports to you: hired a day apart in
    /// that order, so Ada is the steward.
    fn team(db: &Store) -> [Employee; 4] {
        db.set_company(&acme()).unwrap();
        let first = now() - chrono::Duration::days(10);
        let hire = |name: &str, nth: i64, manager: Option<&Employee>| {
            let e = Employee { manager_id: manager.map(|m| m.id.clone()), hired_at: first + chrono::Duration::days(nth), ..employee_named(name) };
            db.save_employee(&e).unwrap();
            e
        };
        let ada = hire("Ada", 0, None);
        let (bo, cy) = (hire("Bo", 1, Some(&ada)), hire("Cy", 2, Some(&ada)));
        let zoe = hire("Zoë", 3, None);
        [ada, bo, cy, zoe]
    }

    /// A folder with an office database holding `team`.
    fn counted_office(tag: &str) -> (PathBuf, Store, [Employee; 4]) {
        let dir = temp_dir(tag);
        let db = Store::open(&dir.join(crate::store::DB_FILE)).unwrap();
        let team = team(&db);
        (dir, db, team)
    }

    /// A run of `e` of `kind`, created `hours` ago, that succeeded half an hour after it started.
    fn finished(db: &Store, e: &Employee, kind: RunKind, hours: i64, change: impl FnOnce(&mut Run)) -> Run {
        let at = now() - chrono::Duration::hours(hours);
        let mut r = Run::new(&e.id, kind, "Go.".into(), at);
        (r.state, r.started_at, r.ended_at) = (RunState::Succeeded, Some(at), Some(at + chrono::Duration::minutes(30)));
        change(&mut r);
        assert!(db.insert_run(&r, &r.id).unwrap());
        r
    }

    /// The slot of the routine `id` called `label` `hours` ago.
    fn routine(id: &str, label: &str, hours: i64) -> RunKind {
        let slot = now() - chrono::Duration::hours(hours);
        RunKind::Scheduled { schedule_id: id.into(), slot, label: label.into(), quiet: false, model: None, effort: None, review: false, office: false }
    }

    /// A question, or with `task` a task, that `from`'s run handed `to`; `paused` when the loop guard paused it.
    fn handoff(db: &Store, from: &Run, to: &Employee, task: bool, paused: bool) -> Run {
        let kind = RunKind::Asked { parent_run_id: from.id.clone(), asked_by: from.employee_id.clone(), task };
        finished(db, to, kind, 1, |r| {
            r.chain = Some(if paused { r.id.clone() } else { from.id.clone() });
            r.not_before = paused.then(|| r.created_at + chrono::Duration::minutes(10));
        })
    }

    /// The schedule `id` of `e` called `label`.
    fn schedule(e: &Employee, id: &str, label: &str) -> Schedule {
        Schedule {
            id: id.into(),
            employee_id: e.id.clone(),
            label: label.into(),
            cron: "0 9 * * *".into(),
            instruction: "Go.".into(),
            enabled: true,
            created_at: None,
            misfire: Misfire::CatchUp,
            quiet: false,
            model: None,
            effort: None,
            review: false,
            active_hours: false,
            condition: None,
            set_by_manager: false,
            unattended: false,
            condition_log: None,
            office: false,
            next_fire: None,
        }
    }

    /// Writes `text` as `e`'s skill `skill`.
    fn skill(dir: &Path, e: &Employee, skill: &str, text: &str) {
        let folder = own_skills::skills_dir(&dir.join("employees").join(&e.id)).join(skill);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("SKILL.md"), text).unwrap();
    }

    fn brief(dir: &Path, db: &Store) -> String {
        office_brief(db, dir, &[], now(), OFFICE_DAYS).unwrap()
    }

    /// The section of `brief` whose title starts with `title`, or "" when it has none.
    fn section_of(brief: &str, title: &str) -> String {
        brief.split("\n\n").find(|s| s.starts_with(title)).unwrap_or_default().to_string()
    }

    #[test]
    fn an_office_with_nothing_counted_has_no_brief() {
        let (dir, db, _) = counted_office("office-brief-empty");
        assert_eq!(brief(&dir, &db), "");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_brief_counts_each_routine_and_leaves_out_reviews() {
        let (dir, db, [ada, bo, ..]) = counted_office("office-brief-routines");
        finished(&db, &bo, routine("s1", "Daily report", 5), 5, |r| r.needs_you = vec!["Boost the post?".into()]);
        finished(&db, &bo, routine("s1", "Daily report", 29), 29, |r| r.skill_changes = vec![SkillChange { skill: "bo".into(), file: "SKILL.md".into(), change: ChangeKind::Modified }]);
        finished(&db, &bo, routine("s1", "Daily report", 53), 53, |r| (r.state, r.cost_usd) = (RunState::Failed, Some(0.5)));
        finished(&db, &bo, routine("s1", "Daily report", 24 * 40), 24 * 40, |_| {});
        let office = RunKind::Scheduled { schedule_id: "o1".into(), slot: now(), label: "Office review".into(), quiet: false, model: None, effort: None, review: false, office: true };
        finished(&db, &ada, office, 2, |_| {});
        let review = RunKind::Scheduled { schedule_id: "w1".into(), slot: now(), label: "Weekly review".into(), quiet: false, model: None, effort: None, review: true, office: false };
        finished(&db, &ada, review, 2, |_| {});
        let text = brief(&dir, &db);
        assert!(text.starts_with("## What OmegaStar counted across the office since "), "{text}");
        assert_eq!(
            section_of(&text, "Routines, busiest first."),
            "Routines, busiest first. A run reached someone when it raised a card or handed work to a colleague. Costs are at API list price:\n\
- Bo's Daily report: 3 runs, reached someone in 1, changed a skill in 1, failed 1, $0.50"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_brief_names_a_routine_that_hands_a_task_to_one_colleague_in_most_runs() {
        let (dir, db, [ada, bo, cy, zoe]) = counted_office("office-brief-handing");
        for h in 0..5 {
            let run = finished(&db, &bo, routine("s1", "Supplier drafts", 10 + h), 10 + h, |_| {});
            if h < 3 {
                handoff(&db, &run, &cy, true, false);
            }
            let sweep = finished(&db, &zoe, routine("s2", "Inbox sweep", 10 + h), 10 + h, |_| {});
            handoff(&db, &sweep, &ada, h < 2, false);
        }
        assert_eq!(
            section_of(&brief(&dir, &db), "Routines that hand"),
            "Routines that hand a task to the same colleague in most runs:\n- Bo's Supplier drafts handed Cy a task in 3 of 5 finished runs",
            "2 tasks in 5 runs is under 60%, and a question is not a task"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_brief_counts_hand_offs_per_pair_and_the_paused_ones() {
        let (dir, db, [ada, bo, cy, _]) = counted_office("office-brief-pairs");
        let asking = finished(&db, &ada, task("Plan the week"), 3, |_| {});
        handoff(&db, &asking, &bo, true, false);
        handoff(&db, &asking, &bo, true, false);
        handoff(&db, &asking, &bo, false, false);
        let passing = finished(&db, &bo, task("Orders"), 3, |_| {});
        handoff(&db, &passing, &cy, true, true);
        assert_eq!(
            section_of(&brief(&dir, &db), "Hand-offs between colleagues"),
            "Hand-offs between colleagues, busiest first. OmegaStar paused 1 hand-off whose chain ran long or went back and forth.\n\
- Ada to Bo: 2 tasks, 1 question\n- Bo to Cy: 1 task, 1 of them paused"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_paused_count_leaves_out_hand_offs_with_someone_who_has_left() {
        let (dir, db, [ada, bo, cy, zoe]) = counted_office("office-brief-paused-left");
        let passing = finished(&db, &bo, task("Orders"), 3, |_| {});
        handoff(&db, &passing, &cy, true, true);
        let leaving = finished(&db, &zoe, task("Handover"), 3, |_| {});
        handoff(&db, &leaving, &ada, true, true);
        db.depart_employee(&zoe.id, now()).unwrap();
        assert_eq!(
            section_of(&brief(&dir, &db), "Hand-offs between colleagues"),
            "Hand-offs between colleagues, busiest first. OmegaStar paused 1 hand-off whose chain ran long or went back and forth.\n\
- Bo to Cy: 1 task, 1 of them paused",
            "Zoë has left, so her paused hand-off is in neither the list nor the count"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_brief_quotes_skill_lines_that_point_into_a_colleagues_folder() {
        let (dir, db, [ada, bo, cy, zoe]) = counted_office("office-brief-pointers");
        skill(&dir, &bo, "bo-orders", &format!("# Orders\n\nPrices live in /office/employees/{}/workspace/prices.md, read them first.\nMy notes: /office/employees/{}/workspace/notes.md\n", ada.id, bo.id));
        skill(&dir, &cy, "cy", &format!("Café rota: C:\\office\\employees\\{}\\rota.md\nCompare {}/prices.md with {}/prices.md\n", ada.id, zoe.id, bo.id));
        assert_eq!(
            section_of(&brief(&dir, &db), "Skill lines that point"),
            format!(
                "Skill lines that point into a colleague's folder, which is theirs to change:\n\
- Bo's bo-orders/SKILL.md points into Ada's folder: \"Prices live in /office/employees/{0}/workspace/prices.md, read them first.\"\n\
- Cy's cy/SKILL.md points into Ada's folder: \"Café rota: C:\\office\\employees\\{0}\\rota.md\"\n\
- Cy's cy/SKILL.md points into Bo's and Zoë's folders: \"Compare {2}/prices.md with {1}/prices.md\"",
                ada.id,
                bo.id,
                zoe.id
            ),
            "a line into your own folder is yours"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_brief_quotes_long_lines_two_employees_keep_word_for_word() {
        let (dir, db, [ada, bo, _, zoe]) = counted_office("office-brief-shared");
        let shared = "Café orders over 200 dollars go to the shared sheet before noon on Friday.";
        let short = "Send the weekly café summary on Fridays please.";
        for e in [&ada, &zoe] {
            own_skills::scaffold_role_skill(&own_skills::skills_dir(&dir.join("employees").join(&e.id)), e, &[]).unwrap();
            skill(&dir, e, &format!("{}-orders", e.slug), &format!("# Orders\n\n- {shared}\n{short}\n"));
        }
        skill(&dir, &bo, "bo-orders", "Only Bo keeps this line about the supplier invoices that arrive each Monday.\n");
        assert_eq!(
            section_of(&brief(&dir, &db), "Lines two or more"),
            format!("Lines two or more employees keep word for word in their skills:\n- \"- {shared}\": kept by Ada, Zoë"),
            "a short line, one employee's line and the role skill's own scaffold are left out"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// Writes `e`'s what-you-own.md.
    fn owns(dir: &Path, e: &Employee, page: &str) {
        let folder = dir.join("employees").join(&e.id);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(own_skills::OWN_FILE), page).unwrap();
    }

    #[test]
    fn the_brief_lists_what_someone_owns_with_no_routine() {
        let (dir, db, [ada, ..]) = counted_office("office-brief-unrouted");
        db.save_schedule(&schedule(&ada, "s-orders", "Orders run"), now()).unwrap();
        db.save_schedule(&schedule(&ada, "s-rota", "Café rota"), now()).unwrap();
        owns(
            &dir,
            &ada,
            "# What Ada owns\n\nThe shop runs itself.\n\n## Weekly numbers\n\nDone.\n\n## Orders\n\nDone.\n\nSchedules: Orders run\n\n\
## Staffing\n\nThe café rota goes out on Thursdays.\n\n## Suppliers\n\nDone.\n\nSchedules: one since deleted\n",
        );
        assert_eq!(
            section_of(&brief(&dir, &db), "What someone owns with no routine"),
            "What someone owns with no routine:\n- Ada: Weekly numbers",
            "a section is under a routine it lists or names in its words"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_brief_lists_routines_under_nothing_their_owner_owns() {
        let (dir, db, [ada, bo, ..]) = counted_office("office-brief-orphans");
        for s in [
            schedule(&ada, "s-orders", "Orders run"),
            schedule(&ada, "s-tidy", "Inbox tidy"),
            Schedule { enabled: false, ..schedule(&ada, "s-off", "Old sweep") },
            Schedule { review: true, ..schedule(&ada, "s-review", "Weekly review") },
            Schedule { office: true, ..schedule(&ada, "s-office", "Office review") },
            schedule(&bo, "s-bo", "Supplier drafts"),
        ] {
            db.save_schedule(&s, now()).unwrap();
        }
        owns(&dir, &ada, "# What Ada owns\n\n## Orders\n\nDone.\n\nSchedules: Orders run\n");
        assert_eq!(
            section_of(&brief(&dir, &db), "Routines under nothing"),
            "Routines under nothing their owner owns:\n- Ada's Inbox tidy\n- Bo's Supplier drafts",
            "Bo has no page yet, so nothing of his names his routine"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_brief_gives_each_employees_runs_hours_and_share_of_tokens() {
        let (dir, db, [ada, bo, ..]) = counted_office("office-brief-time");
        let tokens = |n: u64| vec![ModelTokens { model: "claude-test".into(), tokens: n }];
        finished(&db, &bo, task("Orders"), 4, |r| r.tokens = tokens(100));
        for h in [2, 3] {
            finished(&db, &ada, task("Plan"), h, |r| (r.ended_at, r.tokens) = (r.started_at.map(|t| t + chrono::Duration::hours(1)), tokens(150)));
        }
        finished(&db, &ada, task("Running"), 1, |r| r.state = RunState::Running);
        assert_eq!(
            section_of(&brief(&dir, &db), "Each employee's"),
            "Each employee's finished runs, the hours they ran and their share of the office's tokens:\n\
- Ada: 2 runs, 2.0 hours, 75% of the tokens\n- Bo: 1 run, 0.5 hours, 25% of the tokens"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_cancelled_run_that_never_started_is_not_a_run_an_employee_did() {
        let (dir, db, [_, bo, ..]) = counted_office("office-brief-cancelled");
        finished(&db, &bo, task("Orders"), 4, |_| {});
        finished(&db, &bo, task("Supplier drafts"), 3, |r| r.state = RunState::Cancelled);
        finished(&db, &bo, task("Invoices"), 2, |r| (r.state, r.started_at) = (RunState::Cancelled, None));
        assert_eq!(
            section_of(&brief(&dir, &db), "Each employee's"),
            "Each employee's finished runs, the hours they ran and their share of the office's tokens:\n- Bo: 2 runs, 1.0 hours, no tokens recorded",
            "a run stopped after it started counts, one stopped before it started does not"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_office_review_is_not_a_routine() {
        let (dir, db, [ada, ..]) = counted_office("office-review-not-routine");
        let since = now() - chrono::Duration::days(7);
        finished(&db, &ada, routine("s1", "Daily report", 3), 3, |_| {});
        let office = RunKind::Scheduled { schedule_id: "o1".into(), slot: now(), label: "Office review".into(), quiet: false, model: None, effort: None, review: false, office: true };
        finished(&db, &ada, office, 2, |r| r.needs_you = vec!["Merge two routines?".into()]);
        let labels: Vec<String> = db.routine_counts(None, since).unwrap().into_iter().map(|c| c.label).collect();
        assert_eq!(labels, vec!["Daily report"]);
        assert_eq!(db.routine_counts(Some(&ada.id), since).unwrap().len(), 1);
        assert!(db.routine_total(&ada.id, "o1").unwrap().is_none() && db.recent_routine_runs(&ada.id, "o1", 10).unwrap().is_empty());
        assert_eq!(db.routine_total(&ada.id, "s1").unwrap().map(|t| t.runs), Some(1));
        assert_eq!(db.routine_runs_since(&ada.id, since).unwrap(), vec!["s1".to_string()], "it takes none of the day's unattended slots");
        let _ = fs::remove_dir_all(&dir);
    }

    /// The office review's schedules, each with its last slot.
    fn office_reviews(office: &Office) -> Vec<(Schedule, Ts)> {
        office.db().all_schedules().unwrap().into_iter().filter(|(s, _)| s.office).collect()
    }

    #[tokio::test]
    async fn the_office_review_is_seeded_once_on_the_steward() {
        let (dir, db, [ada, ..]) = counted_office("office-review-seed");
        drop(db);
        let office = open_office(&dir).await;
        let seeded = office_reviews(&office);
        assert_eq!(seeded.len(), 1);
        let s = &seeded[0].0;
        assert_eq!((s.employee_id.as_str(), s.label.as_str(), s.cron.as_str(), s.enabled, s.review), (ada.id.as_str(), "Office review", "0 8 1 * *", true, false));
        assert_eq!(s.instruction, office_instruction("Pat"));
        office.seed_office_review().unwrap();
        assert_eq!(office_reviews(&office), seeded, "seeding again changes nothing");
        office.delete_schedule(&s.id).unwrap();
        office.seed_office_review().unwrap();
        assert!(office_reviews(&office).is_empty(), "a review you delete never returns");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn the_office_review_moves_to_the_current_steward() {
        let (dir, db, [ada, bo, cy, zoe]) = counted_office("office-review-move");
        // An older steward's review, edited and last run a week ago.
        // The store keeps milliseconds.
        let last = chrono::DateTime::from_timestamp_millis((now() - chrono::Duration::days(7)).timestamp_millis()).unwrap();
        let edited = Schedule { office: true, cron: "0 9 1 * *".into(), instruction: "Look across the café team.".into(), ..schedule(&zoe, "s-office", "Office review") };
        db.save_schedule(&edited, last).unwrap();
        db.set_office_review_seeded(true).unwrap();
        drop(db);
        let office = open_office(&dir).await;
        let moved = |to: &Employee| (Schedule { employee_id: to.id.clone(), ..edited.clone() }, last);
        assert_eq!(office_reviews(&office), vec![moved(&ada)], "at startup it moves, keeping its times and edits");

        office.update_employee(Employee { manager_id: Some(zoe.id.clone()), ..ada.clone() }).unwrap();
        assert_eq!(office_reviews(&office), vec![moved(&zoe)], "Ada now reports to Zoë, who reports to you");
        office.update_employee(ada.clone()).unwrap();
        assert_eq!(office_reviews(&office), vec![moved(&ada)], "and back once Ada reports to you again");

        office.let_go(&ada.id).unwrap();
        assert_eq!(office_reviews(&office), vec![moved(&bo)], "Bo now reports to you and has served longest");
        assert_eq!(office.db().schedules(&bo.id).unwrap().len(), 2, "with his weekly review");
        for e in [&bo, &cy, &zoe] {
            office.let_go(&e.id).unwrap();
        }
        assert!(office_reviews(&office).is_empty(), "nobody is left to hold it");
        let kofi = Employee { hired_at: now(), ..employee_named("Kofi") };
        office.db().save_employee(&kofi).unwrap();
        place_office_review(&office.db()).unwrap();
        assert_eq!(office_reviews(&office).iter().map(|(s, _)| s.employee_id.clone()).collect::<Vec<_>>(), vec![kofi.id.clone()], "the next hire gets it again");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn removing_a_person_moves_the_office_review_to_whoever_reports_to_you_now() {
        let (dir, db, [ada, ..]) = counted_office("office-review-person");
        let lena = Person { name: "Lena".into(), ..person() };
        db.save_person(&lena).unwrap();
        let ed = Employee { manager_id: Some(lena.id.clone()), hired_at: ada.hired_at - chrono::Duration::days(1), ..employee_named("Ed") };
        db.save_employee(&ed).unwrap();
        drop(db);
        let office = open_office(&dir).await;
        let holder = |office: &Office| office_reviews(office).iter().map(|(s, _)| s.employee_id.clone()).collect::<Vec<_>>();
        assert_eq!(holder(&office), vec![ada.id.clone()], "Ed reports to Lena, so Ada is the steward");
        office.remove_person(&lena.id).unwrap();
        assert_eq!(holder(&office), vec![ed.id.clone()], "Ed reports to you now and has served longest");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Holds the queue, so the scheduler's runs wait for a test to look at them.
    fn hold(db: &Store) {
        db.set_held_until(Some(now() + chrono::Duration::hours(1))).unwrap();
    }

    /// Makes the office review due: its last slot was before the first of last month.
    fn make_due(office: &Office) -> Schedule {
        let (s, _) = office_reviews(office).remove(0);
        office.db().save_schedule(&s, now() - chrono::Duration::days(70)).unwrap();
        s
    }

    #[tokio::test]
    async fn the_office_review_runs_once_a_slot_with_the_brief() {
        let (dir, db, [ada, bo, ..]) = counted_office("office-review-tick");
        finished(&db, &bo, routine("s1", "Daily report", 5), 5, |_| {});
        hold(&db);
        drop(db);
        let office = open_office(&dir).await;
        let s = make_due(&office);
        office.tick(now()).unwrap();
        office.tick(now()).unwrap();
        let runs: Vec<Run> = office.db().active_runs_of(&ada.id).unwrap().into_iter().filter(|r| matches!(r.kind, RunKind::Scheduled { office: true, .. })).collect();
        assert_eq!(runs.len(), 1, "{runs:?}");
        let RunKind::Scheduled { schedule_id, label, review, .. } = &runs[0].kind else { unreachable!() };
        assert_eq!((schedule_id, label.as_str(), *review), (&s.id, "Office review", false));
        let (instruction, brief) = runs[0].prompt.split_once("\n\n## What OmegaStar counted across the office since ").unwrap();
        assert_eq!(instruction, office_instruction("Pat"));
        assert!(brief.contains("\n- Bo's Daily report: 1 run, reached someone in 0"), "{brief}");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Unix only: it moves the office's database file aside while the office has it open, so the review's own
    /// connection cannot open it, which Windows does not allow.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_office_review_that_could_not_start_is_tried_again_on_the_next_tick() {
        let (dir, db, [ada, ..]) = counted_office("office-review-retry");
        hold(&db);
        drop(db);
        let office = open_office(&dir).await;
        make_due(&office);
        let last = office_reviews(&office)[0].1;
        let (file, aside) = (dir.join(crate::store::DB_FILE), dir.join("aside.db"));
        let reviews = |office: &Office| office.db().active_runs_of(&ada.id).unwrap().into_iter().filter(|r| matches!(r.kind, RunKind::Scheduled { office: true, .. })).count();

        fs::rename(&file, &aside).unwrap();
        office.tick(now()).unwrap();
        fs::rename(&aside, &file).unwrap();
        assert_eq!(reviews(&office), 0);
        assert_eq!(office_reviews(&office)[0].1, last, "the month is not marked done when its run could not be made");

        office.tick(now()).unwrap();
        office.tick(now()).unwrap();
        assert_eq!(reviews(&office), 1, "the next tick makes it, once");
        assert!(office_reviews(&office)[0].1 > last);
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_instruction_asks_first_and_caps_the_recommendations() {
        let text = office_instruction("Pat");
        assert!(text.contains("is first a question to its owner or their manager with ask_colleague (kind question)"));
        assert!(text.contains("Put at most three recommendations to Pat, each a card of its own with the evidence from the counts and a row labelled Based on"));
        assert!(text.contains("When Pat approves one, hand it to the employee whose work it changes with ask_colleague (kind task)"));
        assert!(text.contains("Each recommendation is its card, which already reaches Pat, so your report is the usual one or two sentences and never repeats them."));
        assert!(!text.contains("one line per"), "the report keeps the format every scheduled run's report has");
        for no in ['\u{2014}', ';'] {
            assert!(!text.contains(no), "{no:?}");
        }
    }

    /// Times the brief and the longest wait for the office's store while the scheduler starts the review, in an
    /// office of 20 employees with 20,000 runs and 60 skill files each. Run it with
    /// `cargo test --release office_review_bench -- --ignored --nocapture`.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn office_review_bench() {
        let dir = temp_dir("office-review-bench");
        let db = Store::open(&dir.join(crate::store::DB_FILE)).unwrap();
        db.set_company(&acme()).unwrap();
        let first = now() - chrono::Duration::days(100);
        let team: Vec<Employee> = (0..20).map(|i| Employee { hired_at: first + chrono::Duration::minutes(i), ..employee_named(&format!("Ada{i}")) }).collect();
        for e in &team {
            db.save_employee(e).unwrap();
            for k in 0..60 {
                let lines: String = (0..80).map(|l| format!("- Rule {l} of skill {k}: send the café orders to the supplier before noon on Friday, {}.\n", e.slug)).collect();
                skill(&dir, e, &format!("{}-s{k}", e.slug), &format!("# Skill {k}\n\nShared by everyone: check the shared sheet for café orders before you write to a supplier.\n{lines}"));
            }
        }
        db.tx(|| {
            for n in 0..20_000i64 {
                let e = &team[(n % 20) as usize];
                let hours = n % (24 * 29);
                let parent = finished(&db, e, routine(&format!("s{}", n % 50), "Daily report", n), hours, |r| r.tokens = vec![ModelTokens { model: "m".into(), tokens: 1000 }]);
                if n % 3 == 0 {
                    handoff(&db, &parent, &team[((n + 1) % 20) as usize], n % 2 == 0, n % 30 == 0);
                }
            }
            Ok(())
        })
        .unwrap();
        hold(&db);
        drop(db);
        let office = open_office(&dir).await;

        let reader = Store::reader(&dir.join(crate::store::DB_FILE)).unwrap();
        let started = std::time::Instant::now();
        let text = office_brief(&reader, &dir, &[], now(), OFFICE_DAYS).unwrap();
        let took = started.elapsed();
        drop(reader);

        make_due(&office);
        let stop = Arc::new(AtomicBool::new(false));
        let watcher = {
            let (office, stop) = (office.clone(), stop.clone());
            std::thread::spawn(move || {
                let mut longest = Duration::ZERO;
                while !stop.load(Ordering::SeqCst) {
                    let asked = std::time::Instant::now();
                    drop(office.db());
                    longest = longest.max(asked.elapsed());
                    std::thread::sleep(Duration::from_millis(1));
                }
                longest
            })
        };
        let ticked = std::time::Instant::now();
        office.tick(now()).unwrap();
        let tick = ticked.elapsed();
        stop.store(true, Ordering::SeqCst);
        let longest = watcher.join().unwrap();
        println!("office brief: {} ms, {} chars; tick with the review: {} ms; longest wait for the store: {} ms", took.as_millis(), text.chars().count(), tick.as_millis(), longest.as_millis());
        assert!(text.contains("Lines two or more employees keep word for word"));
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }
}
