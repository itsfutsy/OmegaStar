//! Tidy runs: queueing one by hand or on the auto-tidy tick, what it works from, and the bigger changes it proposes for
//! your OK.

use super::*;

/// The flag on a tidy that proposes changes: the Inbox shows it as the approval it waits on.
const PROPOSES: &str = "Proposes bigger changes that need your OK.";

/// The flag on a reply that revised a tidy's proposed changes.
const REVISED: &str = "Revised the changes it proposes. They wait for your OK.";

/// How many of your messages to an employee `supersede_rule` looks for your newer word in, newest first.
const TOLD_LIMIT: usize = 500;

/// The copy of the company page a tidy keeps in its run's folder, for the next tidy to see what changed.
const PAGE_COPY: &str = "company-page.md";

/// The folder in a tidy's run folder where it keeps a copy of each shared reference the employee uses, for the next
/// tidy to see what changed.
const REFERENCE_COPIES: &str = "references";

/// How long a shared reference changed since someone's last tidy waits before it starts one for them, when no copy
/// shows the change to be material: counted from when that tidy started.
const REWORDING_WAIT_DAYS: i64 = 30;

/// The file in a tidy's run folder listing the skill files it was shown getting long, one `<skill>/<file>` a line:
/// only those can it decide about (`record_size_decisions`).
const SHOWN_LONG: &str = "shown-long.txt";

/// Why a tidy that carries out the office upgrade an employee is due (`crate::upgrade`) was queued. It also marks the
/// tidy as an upgrade tidy, so the auto-tidy tick queues one at a time across the office.
const UPGRADE: &str = "OmegaStar was updated, so this tidy brings your skills up to date with it.";

/// How long after a tidy that went well the next one rewrites more of someone's pages, once you said yes to their first.
const NEXT_PAGES_HOURS: i64 = 24;

/// How far back a tidy reads the rules runs wrote with nobody watching, at most: two of its weekly paces.
const UNATTENDED_DAYS: i64 = 14;

/// Since when a tidy of `employee_id` reads the rules their runs wrote with nobody watching: when their newest tidy
/// other than `except` that succeeded and was not an approved one was queued (an approved tidy only makes its plan's
/// changes), or a week before `at` when there is none, and never more than `UNATTENDED_DAYS` before `at`.
fn unattended_since(db: &Store, employee_id: &str, except: Option<&str>, at: Ts) -> Result<Ts> {
    let last = db.tidy_runs(employee_id)?.into_iter().find(|r| {
        Some(r.id.as_str()) != except && r.state == RunState::Succeeded && !matches!(r.kind, RunKind::Tidy { reason: TidyReason::Approved, .. })
    });
    Ok(last.map(|r| r.created_at).unwrap_or(at - chrono::Duration::days(7)).max(at - chrono::Duration::days(UNATTENDED_DAYS)))
}

/// The rules among `rules` a tidy may remove, each only in the file it was written to: a line with no provenance
/// (`tidy::provenance`) whose words no skill file of `employee_id` held at any time before the run that wrote it, as
/// far back as OmegaStar keeps revisions, and as the safety net matches a taught line: word for word, moved, split,
/// folded into another line, or reworded keeping most of its words (`tidy::said_before`). Every other listed line
/// keeps the safety net. The history is read once, and only when a listed line has no provenance: give it a `db`
/// of its own (`Store::reader`), since the read is long.
fn removable(db: &Store, employee_id: &str, skills_dir: &Path, rules: &[schedules::UnattendedRule]) -> Result<Vec<tidy::Written>> {
    let fresh: Vec<&schedules::UnattendedRule> = rules.iter().filter(|r| !tidy::provenance(&r.written.line)).collect();
    if fresh.is_empty() {
        return Ok(vec![]);
    }
    let mut past = Past::default();
    db.each_revision(employee_id, |r| past.add(r))?;
    past.add_now(&own_skills::snapshot(skills_dir));
    // Each line's words once, however many texts held it, leaving out lines too short for the safety net.
    let lines: Vec<(Since, std::collections::BTreeSet<String>)> = past.lines.iter().map(|(line, since)| (*since, tidy::tokens(line))).filter(|(_, w)| w.len() >= 3).collect();
    let out = fresh.into_iter().filter(|rule| {
        // A run with no revision kept is looked up in everything.
        let start = past.started.get(&rule.run_id).map_or((Ts::MAX_UTC, false), |at| (*at, false));
        !tidy::said_before(&rule.written.line, lines.iter().filter(|(since, _)| *since <= start).map(|(_, w)| w).collect())
    });
    Ok(out.map(|r| r.written.clone()).collect())
}

/// Who looks after the whole office (the company page, the monthly office review): the longest-serving employee who
/// reports to you, or the longest-serving one when nobody does. `everyone` is listed as `Store::employees` lists it.
pub(super) fn steward(everyone: &[Employee]) -> Option<&Employee> {
    everyone.iter().find(|x| x.manager_id.is_none()).or(everyone.first())
}

/// When a line was first in a skill file, as far as the kept history shows: at `.0`, or just after it when `.1`.
/// `(Ts::MIN_UTC, false)` is from before the history begins. A line was there before a run that first wrote at
/// `start` when its `Since` is at most `(start, false)`.
type Since = (Ts, bool);

/// Every line any skill file of an employee held, as far back as OmegaStar keeps revisions and as the files are now,
/// each once with when it was there first: the one index `removable` looks each listed rule up in.
#[derive(Default)]
struct Past {
    lines: HashMap<String, Since>,
    /// When each (skill, file) was last revised, among the revisions added so far.
    revised: HashMap<(String, String), Ts>,
    /// When each run first revised a skill file.
    started: HashMap<String, Ts>,
}

impl Past {
    /// Adds `r`, the oldest revision not added yet. Its text before was there since the file's previous revision, or
    /// from before the history when it has none; its text after from `r.at` on.
    fn add(&mut self, r: SkillRevision) {
        let key = (r.change.skill, r.change.file);
        let since = self.revised.get(&key).map_or((Ts::MIN_UTC, false), |at| (*at, true));
        self.note(r.before.as_deref(), since);
        self.note(r.after.as_deref(), (r.at, true));
        self.revised.insert(key, r.at);
        if let Some(run) = r.run_id {
            self.started.entry(run).or_insert(r.at);
        }
    }

    /// Adds the files as they are now, once every revision is in: each is as it was since its last revision, or from
    /// before the history when none was kept.
    fn add_now(&mut self, now: &own_skills::Snapshot) {
        for (key, text) in now {
            let since = self.revised.get(key).map_or((Ts::MIN_UTC, false), |at| (*at, true));
            self.note(Some(text), since);
        }
    }

    /// Notes that every line of `text` was there at `since`, keeping each line's earliest.
    fn note(&mut self, text: Option<&str>, since: Since) {
        for line in text.unwrap_or_default().lines() {
            match self.lines.get_mut(line) {
                Some(first) => *first = (*first).min(since),
                None => {
                    self.lines.insert(line.to_string(), since);
                }
            }
        }
    }
}

impl Office {
    /// What a Tidy run works from; none for any other run.
    pub(super) fn tidy_brief(&self, run: &Run, e: &Employee) -> Result<Option<claude::TidyBrief>> {
        if !matches!(run.kind, RunKind::Tidy { .. }) {
            return Ok(None);
        }
        let approved = matches!(run.kind, RunKind::Tidy { reason: TidyReason::Approved, .. });
        let mut findings = if approved { self.skill_health(&e.id)?.findings } else { self.findings_for_tidy(&e.id)? };
        // An overdue check is work of its own, not something for the tidy to do.
        findings.retain(|f| f.kind != HealthKind::OverdueCheck);
        self.keep_shown_long(&run.id, &findings)?;
        let db = self.db();
        let last = db.tidy_runs(&e.id)?.into_iter().find(|r| r.id != run.id && r.state == RunState::Succeeded);
        // What you taught that no finished tidy was handed yet, oldest first, with older words an older build's tidies
        // may have skipped: what does not fit waits for the next. An approved tidy is handed none.
        let (said, told, handed) = if approved {
            (vec![], 0, Handed::default())
        } else {
            db.pin_teaching_cursor(&e.id)?;
            tidy::batch(db.unreviewed(&e.id)?, db.recovering(&e.id, now())?)
        };
        // What runs wrote with nobody watching: an approved tidy only makes its plan's changes.
        let since = if approved { None } else { Some(unattended_since(&db, &e.id, Some(&run.id), run.created_at)?) };
        let zone = db.settings()?.unwrap_or_default().zone();
        drop(db);
        let taught = self.to_hand(run, &e.id, said)?;
        // Read through a connection of its own, so nothing else in the office waits on the skill history.
        let (rules, may_go) = match since {
            None => (vec![], vec![]),
            Some(since) => {
                let reader = Store::reader(&self.0.data_dir.join(crate::store::DB_FILE))?;
                let rules = schedules::unattended_rule_lines(&reader, &e.id, since, &zone)?;
                let may_go = removable(&reader, &e.id, &self.skills_dir(&e.id), &rules)?;
                (rules, may_go)
            }
        };
        if let Some(a) = lock(&self.0.active).get_mut(&run.id) {
            a.handed = handed;
            a.unattended = may_go;
        }
        let unattended = rules.into_iter().map(|r| r.listed).collect();
        let due = if approved { vec![] } else { self.db().upgrades()?.of(&e.id) };
        let restructure = due.iter().any(|(v, _)| *v == 1);
        let upgrade = if due.iter().any(|(v, _)| *v == 2) { Some(self.routines_for_a_condition(e)?) } else { None };
        // The page's findings the last tidy already saw were put to you then, so a change you turned down is not
        // proposed again until the page has something new.
        let seen = match last.map(|r| r.kind) {
            Some(RunKind::Tidy { signature, .. }) => signature,
            _ => vec![],
        };
        let page = match self.page_to_tidy(e)? {
            Some(found) if !approved && (due.iter().any(|(v, _)| *v != crate::upgrade::REWRITE) || tidy::signature(&found).iter().any(|k| !seen.contains(k))) => Some(found),
            _ => None,
        };
        let page_changes = if approved { None } else { self.page_changes(run, &e.id)? };
        let references = if approved {
            vec![]
        } else {
            let changed = self.reference_changes(&e.id, &run.id)?;
            self.keep_reference_copies(&run.id, &e.id)?;
            changed
        };
        let trusted = self.db().rewrites_approved(&e.id)?;
        let rewrites = match self.waiting_rewrite(e)? {
            _ if trusted => claude::Rewrites::Trusted,
            Some(_) => claude::Rewrites::Waiting,
            None => claude::Rewrites::First,
        };
        Ok(Some(claude::TidyBrief { findings, taught, told, restructure, upgrade, page, page_changes, unattended, references, rewrites }))
    }

    /// How each shared reference `employee_id`'s skills point to changed since the newest succeeded tidy of theirs,
    /// other than `except`, that kept copies (`changes_from`).
    fn reference_changes(&self, employee_id: &str, except: &str) -> Result<Vec<claude::ReferenceChanges>> {
        let kept = self.kept_copies(employee_id, except)?;
        self.changes_from(employee_id, kept.as_ref().map(|(d, _)| d.as_path()))
    }

    /// The copies folder of the newest succeeded tidy of `employee_id`'s, other than `except`, that kept copies of
    /// shared references, and when that tidy started (when it was queued, if it has no start time). None before any
    /// tidy kept copies.
    fn kept_copies(&self, employee_id: &str, except: &str) -> Result<Option<(PathBuf, Ts)>> {
        Ok(self
            .db()
            .tidy_runs(employee_id)?
            .into_iter()
            .filter(|r| r.id != except && r.state == RunState::Succeeded)
            .map(|r| (self.run_dir(&r.id).join(REFERENCE_COPIES), r.started_at.unwrap_or(r.created_at)))
            .find(|(d, _)| d.is_dir()))
    }

    /// How each shared reference `employee_id`'s skills point to differs from its copy in `kept`: only those with a
    /// line that reads differently (`guarded::reference_diff`), with `None` each with no copy there, as every one before any
    /// tidy kept copies, and marked deleted each with a copy there that is no longer on disk.
    fn changes_from(&self, employee_id: &str, kept: Option<&Path>) -> Result<Vec<claude::ReferenceChanges>> {
        let used = self.references_used(employee_id);
        if used.is_empty() {
            return Ok(vec![]);
        }
        let employees = self.0.data_dir.join("employees");
        let (now, dir) = (own_skills::references(&employees), own_skills::references_dir(&employees));
        Ok(used
            .into_iter()
            .filter_map(|name| {
                let before = kept.and_then(|d| fs::read_to_string(d.join(&name)).ok());
                let changes = match (now.get(&name), before) {
                    (None, Some(_)) if !dir.join(&name).exists() => return Some(claude::ReferenceChanges { name, changes: None, deleted: true }),
                    (None, _) => return None,
                    (Some(_), None) => None,
                    (Some(text), Some(before)) => {
                        let c = super::guarded::reference_diff(&before, text);
                        if c.is_empty() {
                            return None;
                        }
                        Some(c)
                    }
                };
                Some(claude::ReferenceChanges { name, changes, deleted: false })
            })
            .collect())
    }

    /// Keeps a copy of each shared reference `employee_id`'s skills point to in the folder of the tidy `run_id`, for
    /// the next tidy to see what changed. The folder is made whenever their skills point to one, even one deleted, so
    /// a deleted reference is told to one tidy only.
    fn keep_reference_copies(&self, run_id: &str, employee_id: &str) -> Result<()> {
        let used = self.references_used(employee_id);
        if used.is_empty() {
            return Ok(());
        }
        let now = own_skills::references(&self.0.data_dir.join("employees"));
        let dir = self.run_dir(run_id).join(REFERENCE_COPIES);
        fs::create_dir_all(&dir)?;
        for (name, text) in now.iter().filter(|(name, _)| used.contains(*name)) {
            fs::write(dir.join(name), text)?;
        }
        Ok(())
    }

    /// The shared references `e`'s skills point to that start a tidy for them as of `at`. At once: one with a line
    /// added, removed or replaced by one that may say something else since their last tidy kept a copy of it, and one
    /// deleted since then. Once their baseline is `REWORDING_WAIT_DAYS` old: any that differs from its copy, and any
    /// with no copy whose file changed after the baseline, as one they started pointing to since. The baseline is the
    /// start of their last tidy that kept copies, else of their newest succeeded tidy that was not an approved one,
    /// else when they were hired. A reference not edited since the baseline starts none, and the tidy one starts keeps
    /// a copy of it, so each change starts one tidy.
    fn references_changed(&self, e: &Employee, at: Ts) -> Result<Vec<String>> {
        let kept = self.kept_copies(&e.id, "")?;
        let since = match &kept {
            Some((_, started)) => *started,
            None => {
                let tidies = self.db().tidy_runs(&e.id)?;
                let checked = tidies.into_iter().find(|r| r.state == RunState::Succeeded && !matches!(r.kind, RunKind::Tidy { reason: TidyReason::Approved, .. }));
                checked.map_or(e.hired_at, |r| r.started_at.unwrap_or(r.created_at))
            }
        };
        let waited = at - since >= chrono::Duration::days(REWORDING_WAIT_DAYS);
        let signers = super::guarded::signers(&self.db())?;
        let dir = own_skills::references_dir(&self.0.data_dir.join("employees"));
        let edited = |name: &str| fs::metadata(dir.join(name)).ok().and_then(|m| last_changed(&m)).is_some_and(|t| t > since);
        Ok(self
            .changes_from(&e.id, kept.as_ref().map(|(d, _)| d.as_path()))?
            .into_iter()
            .filter(|r| match &r.changes {
                _ if r.deleted => true,
                Some(c) => waited || !super::guarded::only_rewordings(c, &signers),
                None => waited && edited(&r.name),
            })
            .map(|r| r.name)
            .collect())
    }

    /// Keeps, in the folder of the tidy `run_id`, which skill files `findings` show it as getting long.
    fn keep_shown_long(&self, run_id: &str, findings: &[HealthFinding]) -> Result<()> {
        let shown: String = findings
            .iter()
            .filter(|f| f.kind == HealthKind::TooLong)
            .filter_map(|f| Some(format!("{}/{}\n", f.skill.as_deref()?, f.file.as_deref()?)))
            .collect();
        let dir = self.run_dir(run_id);
        fs::create_dir_all(&dir)?;
        fs::write(dir.join(SHOWN_LONG), shown)?;
        Ok(())
    }

    /// The skill files the tidy `run_id` was shown getting long, as (skill, file); none for a tidy that kept no list.
    fn shown_long(&self, run_id: &str) -> Vec<(String, String)> {
        let text = fs::read_to_string(self.run_dir(run_id).join(SHOWN_LONG)).unwrap_or_default();
        text.lines().filter_map(|l| l.split_once('/')).map(|(s, f)| (s.to_string(), f.to_string())).collect()
    }

    /// Records, at the end of `run`, a tidy that succeeded, what it decided about each skill file it was shown getting
    /// long and leaves long (`tidy::size_decision`, or a rule of it quoted in the proposal), so the health check does not
    /// flag that file again until it grows by more than half. Any other long file, one it said nothing about, and one
    /// it keeps for a second reason, keeps the record it had unchanged; a file no longer long keeps none.
    fn record_size_decisions(&self, run: &Run) -> Result<()> {
        let dir = self.employee_dir(&run.employee_id);
        let long: Vec<(String, String)> = self
            .measured_health(&run.employee_id)?
            .findings
            .into_iter()
            .filter(|f| f.kind == HealthKind::TooLong)
            .filter_map(|f| Some((f.skill?, f.file?)))
            .collect();
        let shown = self.shown_long(&run.id);
        let skills = own_skills::snapshot(&self.skills_dir(&run.employee_id));
        let before = own_skills::load_snapshot(&self.run_dir(&run.id).join(BEFORE_SNAPSHOT)).unwrap_or_default();
        let earlier = self.db().size_decisions(&run.employee_id)?;
        let (report, proposed) = (run.summary.as_deref().unwrap_or_default(), run.proposed.as_deref());
        let tested = self.rewrites_tested(&run.id);
        let decided = long
            .into_iter()
            .filter_map(|(skill, file)| {
                let kept = || earlier.iter().find(|d| d.skill == skill && d.file == file).cloned();
                if !shown.iter().any(|(s, f)| *s == skill && *f == file) {
                    return kept();
                }
                let others: Vec<String> = shown.iter().filter(|(s, f)| *s == skill && *f != file).map(|(_, f)| f.clone()).collect();
                let size = tidy::file_size(&dir, &skill, &file)?;
                let was = before.get(&(skill.clone(), file.clone())).map(|t| t.chars().count());
                let one = skills.get_key_value(&(skill.clone(), file.clone())).map(|(k, t)| (k.clone(), t.clone())).into_iter().collect();
                let quoted = proposed.and_then(|p| tidy::quoted_rules(p, &one).into_iter().next());
                let on_card = run.cards.iter().any(|c| c.waiting() && matches!(&c.proposal, Some(Proposal::Skill { skill: s, page, .. }) if *s == skill && *page == file));
                let decision = match quoted {
                    _ if on_card => Some((SizeOutcome::Rewritten, "A shorter version waits on a card.".into())),
                    Some(rule) => Some((SizeOutcome::Reworded, claude::clip(&rule, 300))),
                    None => tidy::size_decision(&skill, &file, &others, was, size, report, proposed)
                        // A page it could not better is settled, so tidies a day apart come to an end (`tidy_tick`). One whose
                        // rewrite passed and did not go in, because the page changed meanwhile, is still due.
                        .or_else(|| (tested.get(&(skill.clone(), file.clone())) == Some(&false)).then(|| (SizeOutcome::Kept, "Every shorter version came out worse when OmegaStar tried it.".into()))),
                };
                match decision {
                    Some((SizeOutcome::Kept, _)) if kept().is_some_and(|d| d.outcome == SizeOutcome::Kept && self.still_holds(&run.employee_id, &d)) => kept(),
                    Some((outcome, reason)) => Some(SizeDecision { skill, file, size, outcome, reason, run_id: run.id.clone(), at: now() }),
                    None => kept(),
                }
            })
            .collect::<Vec<_>>();
        self.db().set_size_decisions(&run.employee_id, &decided)
    }

    /// `said` as tidy `run` is handed it. A message longer than its brief shows is written whole to a file in the
    /// employee's home, where the tidy reads it without asking, and the brief names the file.
    fn to_hand(&self, run: &Run, employee_id: &str, said: Vec<Teaching>) -> Result<Vec<claude::Told>> {
        let dir = claude::attachments_dir(&self.employee_dir(employee_id), &run.id);
        said.into_iter()
            .map(|s| {
                let whole = if claude::one_line(&s.text).chars().count() > tidy::TAUGHT_CHARS {
                    let name: String = s.id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect();
                    let path = dir.join(format!("told-{name}.md"));
                    fs::create_dir_all(&dir)?;
                    fs::write(&path, &s.text)?;
                    Some(path)
                } else {
                    None
                };
                Ok(claude::Told { at: s.at, text: s.text, whole })
            })
            .collect()
    }

    /// Keeps the company page as `run` sees it in the run's folder for the next tidy, and says how it changed since the
    /// newest succeeded tidy that kept one. `None` when none did, as on the first tidy after copies began: that tidy
    /// checks the whole page.
    fn page_changes(&self, run: &Run, employee_id: &str) -> Result<Option<claude::PageChanges>> {
        let now = self.company_page()?.text;
        let dir = self.run_dir(&run.id);
        fs::create_dir_all(&dir)?;
        fs::write(dir.join(PAGE_COPY), &now)?;
        Ok(self.kept_page(employee_id, &run.id)?.map(|(before, _)| {
            let (new, gone) = super::guarded::changed_lines(&before, &now);
            claude::PageChanges { gone: gone.into_iter().map(String::from).collect(), new: new.into_iter().map(String::from).collect() }
        }))
    }

    /// The company page copy kept by `employee_id`'s newest succeeded tidy other than `except` that kept one, and when
    /// that tidy started.
    fn kept_page(&self, employee_id: &str, except: &str) -> Result<Option<(String, Ts)>> {
        Ok(self
            .db()
            .tidy_runs(employee_id)?
            .into_iter()
            .filter(|r| r.id != except && r.state == RunState::Succeeded)
            .find_map(|r| Some((fs::read_to_string(self.run_dir(&r.id).join(PAGE_COPY)).ok()?, r.started_at.unwrap_or(r.created_at)))))
    }

    /// Whether the company page starts a tidy for `employee_id` as of `at`, against the copy their last tidy kept: at
    /// once for a line added, removed or replaced by one that may say something else; for changes that only reword or
    /// re-sign lines (`guarded::only_rewordings`), once that tidy started `REWORDING_WAIT_DAYS` ago. Moved lines and
    /// headings are no change (`guarded::changed_lines`). False before any tidy kept a copy: their next tidy checks the
    /// whole page.
    fn page_changed(&self, employee_id: &str, at: Ts) -> Result<bool> {
        let Some((before, since)) = self.kept_page(employee_id, "")? else {
            return Ok(false);
        };
        let now = self.company_page()?.text;
        let (new, gone) = super::guarded::changed_lines(&before, &now);
        if new.is_empty() && gone.is_empty() {
            return Ok(false);
        }
        let hunk = claude::ReferenceHunk { headings: vec![], gone: gone.into_iter().map(String::from).collect(), new: new.into_iter().map(String::from).collect() };
        Ok(at - since >= chrono::Duration::days(REWORDING_WAIT_DAYS) || !super::guarded::only_rewordings(&[hunk], &super::guarded::signers(&self.db())?))
    }

    /// The routines of `e` that could run on a condition (`upgrade::conditional_command`): their own, enabled, with no
    /// condition yet, and only when they are autonomous, since a condition runs for nobody else. Not one their manager
    /// set: only that manager changes it, and it never takes a condition. Nor the office review, which never checks one.
    fn routines_for_a_condition(&self, e: &Employee) -> Result<Vec<Schedule>> {
        if e.clearance != Clearance::Autonomous {
            return Ok(vec![]);
        }
        let mine = self.db().schedules(&e.id)?;
        Ok(mine.into_iter().filter(|s| s.employee_id == e.id && s.enabled && !s.review && !s.office && !s.set_by_manager && s.condition.is_none() && crate::upgrade::conditional_command(&s.instruction).is_some()).collect())
    }

    /// Whether an upgrade tidy is queued or running anywhere in the office: the tick then queues no other, so upgrade
    /// tidies go one at a time.
    fn upgrading(&self, employees: &[Employee]) -> Result<bool> {
        let db = self.db();
        for e in employees {
            let upgrade = |r: &Run| matches!(r.kind, RunKind::Tidy { reason, .. } if reason != TidyReason::Approved) && r.prompt.ends_with(UPGRADE);
            if db.tidy_runs(&e.id)?.iter().any(|r| upgrade(r) && !r.state.is_finished()) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether `e` looks after the company page: the office's steward (`Office::steward`).
    fn is_steward(&self, e: &Employee) -> Result<bool> {
        Ok(self.steward()?.is_some_and(|s| s.id == e.id))
    }

    /// What the health check finds on the company page, when `e` looks after it and no page change of theirs is
    /// already waiting on a card.
    fn page_to_tidy(&self, e: &Employee) -> Result<Option<Vec<HealthFinding>>> {
        if !self.is_steward(e)? || !self.db().open_topic_runs(&format!("company-page:{}", e.slug))?.is_empty() {
            return Ok(None);
        }
        Ok(Some(self.company_page()?.findings))
    }

    /// What a tidy of `e` looks at: their skill health, and the company page's when they look after it. A page
    /// change already on a card leaves the page's findings out until you answer it, unless `even_if_waiting`.
    fn tidy_findings(&self, e: &Employee, even_if_waiting: bool) -> Result<Vec<HealthFinding>> {
        let mut findings = self.skill_health(&e.id)?.findings;
        if even_if_waiting && self.is_steward(e)? {
            findings.extend(self.company_page()?.findings);
        } else if let Some(page) = self.page_to_tidy(e)? {
            findings.extend(page);
        }
        Ok(findings)
    }

    /// A succeeded tidy goes to your Inbox only when it proposes changes that need your OK. Everything else it
    /// did is in the Archive, and every change can be reverted. It also did the office upgrade the employee was due
    /// when it started and said what it decided about each skill it left long, which is kept (`record_size_decisions`),
    /// unless it was an approved one: that only makes the changes you approved and is asked nothing about long files,
    /// so what was decided before stands. What you said up to `handed` was in front of it, so the next tidy starts
    /// after that.
    pub(super) fn review_tidy(&self, run: &mut Run, handed: Handed) {
        if !matches!(run.kind, RunKind::Tidy { reason: TidyReason::Approved, .. }) {
            if let Err(e) = self.record_size_decisions(run) {
                log!("recording what {}'s tidy decided about long skills failed: {e}", run.employee_id);
            }
            if let Err(e) = self.finish_upgrade(run) {
                log!("recording that {}'s tidy did their upgrade failed: {e}", run.employee_id);
            }
        }
        if handed != Handed::default() {
            if let Err(e) = self.db().reviewed(&run.employee_id, &handed) {
                log!("recording what {}'s tidy checked failed: {e}", run.employee_id);
            }
        }
        if run.proposed.is_some() {
            let name = self.db().employee(&run.employee_id).ok().flatten().map(|e| e.name).unwrap_or_default();
            run.needs_you.push(PROPOSES.into());
            self.sink().notify(&format!("{name} proposes tidy changes"), "Approve them from your Inbox.");
        }
    }

    /// Records the office upgrade `run`, a tidy that succeeded, did for its employee. The version that rewrites pages
    /// stays due while they have a page over its limit that no tidy decided about. After `record_size_decisions`.
    fn finish_upgrade(&self, run: &Run) -> Result<()> {
        let e = self.db().employee(&run.employee_id)?.ok_or_else(|| AppError::not_found("employee not found"))?;
        let unfinished = (self.pages_to_rewrite(&e)? > 0).then_some(crate::upgrade::REWRITE);
        self.db().upgraded(&e.id, run.started_at.unwrap_or(run.created_at), unfinished)
    }

    /// Queues a tidy for the employee, unless one is already waiting or running.
    fn enqueue_tidy(&self, employee_id: &str, reason: TidyReason, why: &str, plan: Option<String>) -> Result<Run> {
        let e = {
            let db = self.db();
            let e = db.employee(employee_id)?.ok_or_else(|| AppError::not_found("employee not found"))?;
            if db.active_runs_of(employee_id)?.iter().any(|r| matches!(r.kind, RunKind::Tidy { .. })) {
                return Err(AppError::conflict(format!("{} is already tidying", e.name)));
            }
            e
        };
        // Page findings count as seen even while a page change waits, so a page you turned down starts no new tidy.
        let signature = tidy::signature(&self.tidy_findings(&e, true)?);
        let prompt = match reason {
            TidyReason::Approved => "Make the changes you proposed and I approved.".to_string(),
            _ => format!("Tidy your skills and notes: {}.", why.trim_end_matches('.')),
        };
        let run = Run::new(employee_id, RunKind::Tidy { reason, signature, plan }, prompt, now());
        let session = run.id.clone();
        self.enqueue(run, session)
    }

    /// You asked for a tidy.
    pub fn tidy(&self, employee_id: &str) -> Result<Run> {
        let why = if self.db().upgrades()?.of(employee_id).is_empty() { "you asked for one" } else { UPGRADE };
        self.enqueue_tidy(employee_id, TidyReason::Manual, why, None)
    }

    /// You approved the bigger changes a tidy proposed: a second run makes exactly those. Asking about them first
    /// decides nothing. A proposal you archived waits until you reopen it, so one an older build approved (it left
    /// them archived, with no mark of their own) is never approved twice.
    pub fn approve_tidy(&self, run_id: &str) -> Result<Run> {
        let (run, plan) = {
            let db = self.db();
            let run = db.run(run_id)?.ok_or_else(|| AppError::not_found("run not found"))?.run;
            if !matches!(run.kind, RunKind::Tidy { .. }) {
                return Err(AppError::invalid("that run was not a tidy"));
            }
            if !run.state.is_finished() {
                return Err(AppError::conflict("wait for the tidy to finish"));
            }
            let plan = run.proposed.clone().filter(|p| !p.trim().is_empty()).ok_or_else(|| AppError::invalid("that tidy proposed nothing"))?;
            if run.approved_at.is_some() {
                return Err(AppError::conflict("you already approved that tidy"));
            }
            if run.archived_at.is_some() {
                return Err(AppError::conflict("that tidy is archived, so reopen it to approve it"));
            }
            let t = Self::thread_in(&db, run_id)?;
            if t.replies.iter().any(|r| !r.state.is_finished()) {
                return Err(AppError::conflict("wait for their answer: the plan may change"));
            }
            if threads::open_card(&t).is_some() {
                return Err(AppError::conflict("Answer the card first, or dismiss it."));
            }
            (run, plan)
        };
        // Queue the follow-up first: if that fails, the proposal stays in the Inbox to try again.
        let approved = self.enqueue_tidy(&run.employee_id, TidyReason::Approved, "", Some(plan))?;
        let answered = {
            let db = self.db();
            let mut answered = db.run(run_id)?.map(|r| r.run).unwrap_or(run);
            answered.approved_at = Some(now());
            answered.archived_at = Some(now());
            db.save_run(&answered)?;
            answered
        };
        self.sink().run_updated(&answered);
        Ok(approved)
    }

    /// One pass over the employees who tidy on their own: queue a tidy for each that is due. Real work
    /// comes first: nobody is tidied while busy, or while the plan's windows are nearly full. Someone due the office
    /// upgrade gets it from the next tidy they would have, and skips the wait for it, but only one at a time across the
    /// office (`upgrading`).
    pub fn tidy_tick(&self, at: Ts) -> Result<usize> {
        if self.db().settings()?.map(|s| s.paused).unwrap_or(false) || !tidy::room_for_a_tidy(&lock(&self.0.usage)) {
            return Ok(0);
        }
        let mut queued = 0;
        let employees = self.db().employees()?;
        let upgrades = self.db().upgrades()?;
        // Ids of people no longer on staff stay in the upgrade but never count.
        let mut upgrading = employees.iter().any(|e| !upgrades.of(&e.id).is_empty()) && self.upgrading(&employees)?;
        let tz = self.db().settings()?.unwrap_or_default().zone();
        for e in employees.into_iter().filter(|e| e.auto_tidy) {
            let (busy, last, taught, backlog) = {
                let db = self.db();
                let runs = db.tidy_runs(&e.id)?;
                let taught = db.unreviewed(&e.id)?;
                // What the last tidy you did not approve had no room for, once it finished: one that failed is not retried at once.
                let backlog = match runs.iter().find(|r| !matches!(r.kind, RunKind::Tidy { reason: TidyReason::Approved, .. })) {
                    Some(r) if r.state == RunState::Succeeded => taught.iter().filter(|s| s.at < r.started_at.unwrap_or(r.created_at)).count(),
                    _ => 0,
                };
                (!db.active_runs_of(&e.id)?.is_empty(), runs.into_iter().next(), taught.len(), backlog)
            };
            let mut due = upgrades.of(&e.id);
            let trusted = self.db().rewrites_approved(&e.id)?;
            if !trusted && self.waiting_rewrite(&e)?.is_some() {
                // Their first rewritten page waits on you, so no tidy could rewrite another.
                due.retain(|(v, _)| *v != crate::upgrade::REWRITE);
            }
            // Someone due the upgrade waits their turn rather than tidy without it.
            if busy || (!due.is_empty() && upgrading) {
                continue;
            }
            // Their first tidy since the newest version came due skips the wait. One that failed leaves the next to
            // the usual pace, and to a week after it at the latest, so the upgrade is never left undone.
            // Once you trust their rewrites, a tidy that rewrote some pages and left others is followed by one a day later.
            let newest = due.iter().map(|(_, since)| *since).max();
            let more = |r: &Run| trusted && r.state == RunState::Succeeded && at - r.created_at >= chrono::Duration::hours(NEXT_PAGES_HOURS) && !self.rewrites_tested(&r.id).is_empty();
            let skip = newest.is_some_and(|since| last.as_ref().is_none_or(|r| r.created_at < since || more(r) || tidy::rested(r.created_at, at)));
            let why = if skip {
                Some(UPGRADE.to_string())
            } else {
                // Read only when the tidy's weekly pace lets one start: what runs wrote with nobody watching since the last one.
                let paced = last.as_ref().is_none_or(|r| tidy::rested(r.created_at, at));
                let unattended = if paced {
                    let db = self.db();
                    schedules::unattended_rule_lines(&db, &e.id, unattended_since(&db, &e.id, None, at)?, &tz)?.len()
                } else {
                    0
                };
                let findings = self.tidy_findings(&e, false)?;
                let sizes = tidy::sizes(&self.employee_dir(&e.id), &e.slug, &findings);
                // A tidy that failed saw nothing through, so its findings still count as new.
                let seen: Vec<String> = match &last {
                    Some(Run { kind: RunKind::Tidy { signature, .. }, state: RunState::Succeeded, .. }) => signature.clone(),
                    _ => vec![],
                };
                // Changed references and a changed company page wait out the week like any finding, so they are compared only once one may start.
                let references = if paced { self.references_changed(&e, at)? } else { vec![] };
                let page_changed = paced && self.page_changed(&e.id, at)?;
                let situation = tidy::Situation {
                    now: at,
                    findings: &findings,
                    last: last.as_ref().map(|r| (r.created_at, seen.as_slice())),
                    taught,
                    backlog,
                    unattended,
                    slug: &e.slug,
                    sizes: &sizes,
                    references: &references,
                    page_changed,
                };
                tidy::due(&situation).map(|why| if due.is_empty() { why } else { UPGRADE.to_string() })
            };
            if let Some(why) = why {
                match self.enqueue_tidy(&e.id, TidyReason::Auto, &why, None) {
                    Ok(_) => {
                        queued += 1;
                        upgrading |= !due.is_empty();
                    }
                    Err(err) => log!("queueing a tidy for {} failed: {err}", e.name),
                }
            }
        }
        Ok(queued)
    }

    /// The bigger changes a tidy proposes, recorded on its run for you to approve. From a reply in the thread of a
    /// tidy whose changes still wait, the plan given replaces the one you see, at once. A line it would reword or remove
    /// must be quoted in full: the safety net puts back a taught rule that an approved plan does not quote.
    pub fn propose_changes_tool(&self, caller_run: &str, plan: &str) -> Result<Value> {
        let plan = plan.trim();
        if plan.is_empty() {
            return Err(AppError::invalid("plan is empty"));
        }
        let caller = self.run(caller_run)?;
        if let Some(line) = tidy::misquoted(plan, &own_skills::snapshot(&self.skills_dir(&caller.employee_id))) {
            return Err(AppError::invalid(format!("None of your skills holds \"{}\" word for word. After \"Now:\", quote the whole line as it stands, then call this again.", claude::clip(line, 200))));
        }
        if let RunKind::Reply { to_run_id, .. } = &caller.kind {
            return self.revise_proposal(caller_run, to_run_id, plan);
        }
        if !matches!(caller.kind, RunKind::Tidy { reason, .. } if reason != TidyReason::Approved) {
            return Err(AppError::invalid("propose_changes is only for a tidy run that has not been approved yet, or a reply about its proposal"));
        }
        let mut active = lock(&self.0.active);
        let a = active.get_mut(caller_run).ok_or_else(|| AppError::invalid("this run has ended"))?;
        match &mut a.proposed {
            Some(p) => {
                p.push_str("\n\n");
                p.push_str(plan);
            }
            None => a.proposed = Some(plan.to_string()),
        }
        Ok(json!({ "recorded": true, "note": "They see it in their Inbox with an Approve button. Do not make these changes in this run." }))
    }

    /// Lets a tidy replace the taught `rule` with your newer word `by` (`tidy::supersede`), judged against its skills as
    /// it found them, what you told the employee and the company page. An accepted rule is left out of the safety net,
    /// so it is not put back. Only for a tidy you have not approved: an approved one may drop the rules its plan quotes.
    pub fn supersede_rule_tool(&self, caller_run: &str, rule: &str, by: &str) -> Result<Value> {
        let caller = self.run(caller_run)?;
        if !matches!(caller.kind, RunKind::Tidy { reason, .. } if reason != TidyReason::Approved) {
            return Err(AppError::invalid("supersede_rule is only for a tidy run that has not been approved yet"));
        }
        let (told, ceo) = {
            let db = self.db();
            (db.taught_since(&caller.employee_id, None, Some(TOLD_LIMIT))?, ceo_of(&db)?)
        };
        let skills_dir = self.skills_dir(&caller.employee_id);
        let before = own_skills::load_snapshot(&self.run_dir(caller_run).join(BEFORE_SNAPSHOT)).unwrap_or_else(|| own_skills::snapshot(&skills_dir));
        let page = self.company_page()?.text;
        let lines = tidy::supersede(rule, by, &before, &told, &page)
            .map_err(|why| AppError::invalid(format!("{why} Keep the rule as it is, or put both lines to {ceo} on your card and ask which stands.")))?;
        let mut active = lock(&self.0.active);
        let a = active.get_mut(caller_run).ok_or_else(|| AppError::invalid("this run has ended"))?;
        for l in &lines {
            if !a.superseded.contains(l) {
                a.superseded.push(l.clone());
            }
        }
        Ok(json!({ "recorded": true, "replaced": lines, "note": format!("Rewrite or remove the older line now. OmegaStar will not put it back, and {ceo} can undo the change.") }))
    }

    /// A reply about a tidy's waiting proposal revises it: `plan` replaces the plan on the tidy, and a thread you sent
    /// away with "Send & done" comes back at once with the new plan to approve. The reply is flagged, so it says why.
    fn revise_proposal(&self, reply_id: &str, root_id: &str, plan: &str) -> Result<Value> {
        let root = {
            let db = self.db();
            let mut root = db.run(root_id)?.ok_or_else(|| AppError::not_found("the tidy this reply is about is gone"))?.run;
            if !matches!(root.kind, RunKind::Tidy { .. }) || root.proposed.is_none() {
                return Err(AppError::invalid("propose_changes in a reply is only for a thread about a tidy's proposed changes"));
            }
            if root.waiting_plan().is_none() {
                return Err(AppError::conflict("Those changes are already approved, so there is no plan left to change. Say what you would do differently in your reply."));
            }
            root.proposed = Some(plan.to_string());
            root.archived_at = None;
            db.save_run(&root)?;
            root
        };
        self.sink().run_updated(&root);
        if let Some(a) = lock(&self.0.active).get_mut(reply_id) {
            if !a.needs_you.iter().any(|m| m == REVISED) {
                a.needs_you.push(REVISED.into());
            }
        }
        Ok(json!({ "replaced": true, "note": "This plan replaces the one they saw, and still waits for their approval. Do not make these changes in this run." }))
    }
}

/// When a file last changed: the later of its modified time and the time its inode changed (unix) or it was created
/// (Windows), so a file copied in with its old modified time kept still counts as changed when it arrived.
fn last_changed(m: &fs::Metadata) -> Option<Ts> {
    let modified = m.modified().ok().map(Ts::from);
    #[cfg(unix)]
    let arrived = {
        use std::os::unix::fs::MetadataExt;
        Ts::from_timestamp(m.ctime(), u32::try_from(m.ctime_nsec()).unwrap_or(0))
    };
    #[cfg(windows)]
    let arrived = m.created().ok().map(Ts::from);
    #[cfg(not(any(unix, windows)))]
    let arrived = None;
    modified.max(arrived)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{self, open_office, temp_path};

    #[tokio::test]
    async fn a_question_about_a_tidys_proposal_leaves_it_to_approve() {
        let dir = temp_path("tidy-ok");
        let e = fixtures::employee();
        let proposal = |archived: bool| {
            let mut r = Run::new(&e.id, RunKind::Tidy { reason: TidyReason::Auto, signature: vec![], plan: None }, "Tidy your skills.".into(), now());
            r.state = RunState::Succeeded;
            r.ended_at = Some(now());
            r.proposed = Some("Split the long pricing skill in two.".into());
            r.needs_you = vec![PROPOSES.into()];
            // An older build marked its approval only by replying and archiving.
            if archived {
                r.replied_at = Some(now());
                r.archived_at = Some(now());
            }
            r
        };
        let (open, old) = (proposal(false), proposal(true));
        {
            fs::create_dir_all(&dir).unwrap();
            let db = Store::open(&dir.join("office.db")).unwrap();
            db.save_employee(&e).unwrap();
            db.set_held_until(Some(now() + chrono::Duration::hours(1))).unwrap();
            assert!(db.insert_run(&open, &open.id).unwrap());
            assert!(db.insert_run(&old, &old.id).unwrap());
        }
        let office = open_office(&dir).await;
        let reply = office.reply_to_run(&open.id, "Why split it?", false, vec![]).unwrap();
        start(&office, &reply);
        finish(&office, &reply.id);
        let approved = office.approve_tidy(&open.id).unwrap();
        assert!(matches!(&approved.kind, RunKind::Tidy { reason: TidyReason::Approved, plan, .. } if *plan == open.proposed), "{:?}", approved.kind);
        let s = office.run(&open.id).unwrap();
        assert!(s.replied_at.is_some() && s.approved_at.is_some() && s.archived_at.is_some(), "approved after a question, and filed");
        assert_eq!(office.approve_tidy(&open.id).unwrap_err().message, "you already approved that tidy");
        assert_eq!(office.approve_tidy(&old.id).unwrap_err().message, "that tidy is archived, so reopen it to approve it");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    /// A finished tidy of `e` whose proposal waits for approval.
    fn waiting(e: &Employee) -> Run {
        let mut r = Run::new(&e.id, RunKind::Tidy { reason: TidyReason::Auto, signature: vec![], plan: None }, "Tidy your skills.".into(), now());
        r.state = RunState::Succeeded;
        r.ended_at = Some(now());
        r.proposed = Some("Split the long pricing skill in two.".into());
        r.needs_you = vec![PROPOSES.into()];
        r
    }

    /// An office with `e` and `runs`, its queue held so a reply waits until a test works it by hand.
    async fn held(dir: &Path, e: &Employee, runs: &[&Run]) -> Office {
        fs::create_dir_all(dir).unwrap();
        {
            let db = Store::open(&dir.join("office.db")).unwrap();
            db.save_employee(e).unwrap();
            db.set_held_until(Some(now() + chrono::Duration::hours(1))).unwrap();
            for r in runs {
                assert!(db.insert_run(r, &r.id).unwrap());
            }
        }
        open_office(dir).await
    }

    /// Starts working the reply.
    fn start(office: &Office, reply: &Run) {
        lock(&office.0.active).insert(reply.id.clone(), Active { token: "t".into(), employee_id: reply.employee_id.clone(), ..Default::default() });
    }

    /// Ends the reply as a run does: what it flagged goes on it, and a flagged reply brings its thread back.
    fn finish(office: &Office, reply_id: &str) {
        let a = lock(&office.0.active).remove(reply_id).unwrap();
        let mut r = office.run(reply_id).unwrap();
        r.state = RunState::Succeeded;
        r.ended_at = Some(now());
        r.needs_you.extend(a.needs_you);
        office.db().save_run(&r).unwrap();
        office.surface_thread(&r).unwrap();
    }

    /// An office from the current release, with `employees`: the restructure marked two days ago and `still_due` yet to
    /// do it, and no office upgrade yet. Its queue is held, so a queued tidy waits until a test works it by hand.
    async fn old_office(dir: &Path, employees: &[&Employee], still_due: &[&Employee]) -> Office {
        fs::create_dir_all(dir).unwrap();
        {
            let db = Store::open(&dir.join("office.db")).unwrap();
            for e in employees {
                db.save_employee(e).unwrap();
            }
            db.set_held_until(Some(now() + chrono::Duration::hours(1))).unwrap();
        }
        let ids: Vec<&str> = still_due.iter().map(|e| e.id.as_str()).collect();
        let old = json!([now() - chrono::Duration::days(2), ids]).to_string();
        let conn = rusqlite::Connection::open(dir.join("office.db")).unwrap();
        conn.execute("DELETE FROM meta WHERE key IN ('restructure_due', 'office_upgrade')", []).unwrap();
        conn.execute("INSERT INTO meta(key, value) VALUES ('restructure_due', ?1)", [&old]).unwrap();
        drop(conn);
        open_office(dir).await
    }

    /// A routine of `e`'s that runs `instruction` every morning.
    fn routine(e: &Employee, id: &str, instruction: &str) -> Schedule {
        Schedule { id: id.into(), employee_id: e.id.clone(), label: format!("Routine {id}"), cron: "0 9 * * *".into(), instruction: instruction.into(), enabled: true, created_at: None, misfire: Misfire::CatchUp, quiet: true, model: None, effort: None, review: false, active_hours: false, condition: None, set_by_manager: false, unattended: false, next_fire: None, condition_log: None, office: false }
    }

    #[tokio::test]
    async fn everyone_hired_before_is_tidied_into_the_current_form_once() {
        let dir = temp_path("tidy-restructure");
        let ada = Employee { auto_tidy: true, clearance: Clearance::Autonomous, ..fixtures::employee() };
        let kofi = Employee { auto_tidy: true, manager_id: Some(ada.id.clone()), hired_at: ada.hired_at + chrono::Duration::days(1), ..fixtures::employee_named("Kofi") };
        // Ada had not yet done the restructure when this build came.
        let office = old_office(&dir, &[&ada, &kofi], &[&ada]).await;
        let watch = "Run `./zoë-orders.sh`. If it prints nothing, stop. Otherwise answer each café order.";
        for s in [
            routine(&ada, "a1", watch),
            routine(&ada, "a2", "Sweep the café inbox."),
            Schedule { condition: Some("./zoë-orders.sh".into()), ..routine(&ada, "a3", watch) },
            Schedule { enabled: false, ..routine(&ada, "a4", watch) },
            Schedule { set_by_manager: true, ..routine(&ada, "a5", watch) },
            Schedule { office: true, ..routine(&ada, "a6", watch) },
            routine(&kofi, "k1", watch),
        ] {
            office.db().save_schedule(&s, now()).unwrap();
        }
        office.save_company_page("## What we sell\n\n- Garden tools.\n", None).unwrap();
        assert_eq!(office.tidy_tick(now()).unwrap(), 1, "right away, with no tidy behind them, one at a time");
        let queued = |e: &Employee| office.db().tidy_runs(&e.id).unwrap();
        let mut first = queued(&ada).remove(0);
        assert!(queued(&kofi).is_empty());
        assert_eq!(first.prompt, format!("Tidy your skills and notes: {}", UPGRADE));
        let brief = office.tidy_brief(&first, &ada).unwrap().unwrap();
        assert!(brief.restructure && brief.page == Some(vec![]), "Ada reports to you, so she also tidies the company page");
        let listed: Vec<String> = brief.upgrade.expect("and the new checks in the same tidy").into_iter().map(|s| s.id).collect();
        assert_eq!(listed, vec!["a1"], "her own enabled routine of that shape with no condition yet, not a plain one, a conditioned, a disabled, one her manager set, the office review or a colleague's");
        assert_eq!(office.tidy_tick(now()).unwrap(), 0, "Kofi waits while Ada's upgrade tidy is queued");

        first.state = RunState::Succeeded;
        office.review_tidy(&mut first, Handed::default());
        office.db().save_run(&first).unwrap();
        assert_eq!(office.tidy_tick(now()).unwrap(), 1, "then it is Kofi's turn");
        let second = queued(&kofi).remove(0);
        let theirs = office.tidy_brief(&second, &kofi).unwrap().unwrap();
        assert!(!theirs.restructure && theirs.page.is_none(), "Kofi had done the restructure");
        assert_eq!(theirs.upgrade.map(|r| r.len()), Some(0), "he gets the new checks, and no routine: a condition runs only for an autonomous employee");
        let brief = office.tidy_brief(&first, &ada).unwrap().unwrap();
        assert!(!brief.restructure && brief.upgrade.is_none(), "done once it succeeds");
        assert!(brief.page.is_none(), "a page with nothing to tidy waits");
        let cy = Employee { auto_tidy: true, hired_at: kofi.hired_at + chrono::Duration::days(1), ..fixtures::employee_named("Cy") };
        office.db().save_employee(&cy).unwrap();
        drop(office);
        let office = open_office(&dir).await;
        let u = office.db().upgrades().unwrap();
        assert!(u.of(&ada.id).is_empty() && u.of(&cy.id).is_empty(), "reopening marks nobody twice, and a new hire is never due");
        assert_eq!(u.of(&kofi.id).len(), 2);
        office.save_company_page("## What we sell\n\n- Garden tools (Ada, 4 and 5 Nov 2026)\n", None).unwrap();
        assert_eq!(office.tidy_brief(&first, &ada).unwrap().unwrap().page.map(|f| f.len()), Some(1), "until it reads as history");

        // That tidy put the page to you and you said No: the next tidy leaves it until the page has something new.
        first.kind = RunKind::Tidy { reason: TidyReason::Auto, signature: tidy::signature(&office.company_page().unwrap().findings), plan: None };
        office.db().save_run(&first).unwrap();
        let next = Run::new(&ada.id, RunKind::Tidy { reason: TidyReason::Auto, signature: vec![], plan: None }, "Tidy your skills.".into(), now());
        assert!(office.tidy_brief(&next, &ada).unwrap().unwrap().page.is_none(), "a page change you turned down is not proposed again");
        office.save_company_page("## What we sell\n\n- Garden tools (Ada, 4 and 5 Nov 2026)\n- Seeds (Ada, 6 and 9 Nov 2026)\n", None).unwrap();
        assert!(office.tidy_brief(&next, &ada).unwrap().unwrap().page.is_some(), "a new line to tidy on the page is");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_tidy_is_handed_the_page_lines_that_changed_since_the_last_one() {
        let dir = temp_path("tidy-page-changes");
        let e = fixtures::employee();
        let tidy = |reason| Run::new(&e.id, RunKind::Tidy { reason, signature: vec![], plan: None }, "Tidy your skills.".into(), now());
        let office = held(&dir, &e, &[]).await;
        let page = |text: &str| office.save_company_page(&format!("# Company page\n\n## What we sell\n\n{text}"), None).unwrap();
        let succeed = |r: &mut Run| {
            r.state = RunState::Succeeded;
            assert!(office.db().insert_run(r, &r.id).unwrap());
        };
        let changes = |r: &Run| office.tidy_brief(r, &e).unwrap().unwrap().page_changes;
        let lines = |xs: &[&str]| xs.iter().map(|x| x.to_string()).collect::<Vec<_>>();

        page("- The app is in beta on Android.\n- Prices are in euros, café included.\n");
        let mut first = tidy(TidyReason::Auto);
        assert_eq!(changes(&first), None, "no tidy kept a copy, so the first one checks the whole page");
        succeed(&mut first);

        page("- The app is out on Android.\n- Prices are in euros, café included.\n");
        let mut second = tidy(TidyReason::Auto);
        assert_eq!(changes(&second), Some(claude::PageChanges { gone: lines(&["- The app is in beta on Android."]), new: lines(&["- The app is out on Android."]) }));
        succeed(&mut second);

        let mut approved = tidy(TidyReason::Approved);
        assert_eq!(changes(&approved), None, "an approved tidy only carries out its plan");
        succeed(&mut approved);
        page("- The app is out on Android.\n- Prices are in euros, café included.\n- Orders ship from Lyon.\n");
        assert_eq!(changes(&tidy(TidyReason::Auto)), Some(claude::PageChanges { gone: vec![], new: lines(&["- Orders ship from Lyon."]) }), "since the last tidy that checked the page");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_tidy_replaces_a_taught_rule_only_with_your_newer_word() {
        let dir = temp_path("tidy-supersede");
        let e = fixtures::employee();
        let mut tidy = Run::new(&e.id, RunKind::Tidy { reason: TidyReason::Auto, signature: vec![], plan: None }, "Tidy your skills.".into(), now());
        tidy.state = RunState::Running;
        let mut told = Run::new(&e.id, RunKind::Chat, "From now on send the weekly supplier summary to Maren on Mondays.".into(), now());
        told.state = RunState::Succeeded;
        let office = held(&dir, &e, &[&told, &tidy]).await;
        let skill = office.skills_dir(&e.id).join("ada");
        fs::create_dir_all(&skill).unwrap();
        fs::write(skill.join("SKILL.md"), "# Ada\n\n- Send the weekly supplier summary to finance every Friday (taught 2026-10-01)\n").unwrap();
        start(&office, &tidy);
        let rule = "Send the weekly supplier summary to finance every Friday";
        let unknown = office.supersede_rule_tool(&tidy.id, rule, "send the weekly supplier summary to Bo on Tuesdays").unwrap_err();
        assert!(unknown.message.contains("is not in their own words") && unknown.message.ends_with("ask which stands."), "{}", unknown.message);
        let ok = office.supersede_rule_tool(&tidy.id, rule, "send the weekly supplier summary to Maren on Mondays").unwrap();
        assert_eq!(ok["replaced"], json!(["- Send the weekly supplier summary to finance every Friday (taught 2026-10-01)"]));
        assert_eq!(lock(&office.0.active)[&tidy.id].superseded.len(), 1, "left out of the safety net");

        let approved = Run::new(&e.id, RunKind::Tidy { reason: TidyReason::Approved, signature: vec![], plan: Some("Merge the FAQ skills.".into()) }, "Tidy your skills.".into(), now());
        office.db().insert_run(&approved, &approved.id).unwrap();
        start(&office, &approved);
        let refused = office.supersede_rule_tool(&approved.id, rule, "send the weekly supplier summary to Maren on Mondays").unwrap_err();
        assert_eq!(refused.message, "supersede_rule is only for a tidy run that has not been approved yet");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    /// `n` things you told `e`, a minute apart and ending an hour ago, and the tidy that finished a week before them.
    fn told(e: &Employee, n: usize) -> Vec<Run> {
        let first = now() - chrono::Duration::minutes(60 + n as i64);
        let mut before = Run::new(&e.id, RunKind::Tidy { reason: TidyReason::Auto, signature: vec![], plan: None }, "Tidy your skills.".into(), first - chrono::Duration::days(8));
        before.state = RunState::Succeeded;
        let said = (0..n).map(|i| {
            let mut r = Run::new(&e.id, RunKind::Chat, rule(i), first + chrono::Duration::minutes(i as i64));
            r.state = RunState::Succeeded;
            r
        });
        std::iter::once(before).chain(said).collect()
    }

    /// The `i`th thing `told` says.
    fn rule(i: usize) -> String {
        format!("Rule {i}: send Zoë the café rota")
    }

    /// The tidy the auto-tidy tick queues for `e` at `at`, if it queues one.
    fn ticked(office: &Office, e: &Employee, at: Ts) -> Option<Run> {
        (office.tidy_tick(at).unwrap() == 1).then(|| office.db().tidy_runs(&e.id).unwrap().remove(0))
    }

    /// Works `tidy` to its end as a run does, finishing it or failing it. Returns what it was handed of what you said.
    fn tidy_once(office: &Office, e: &Employee, tidy: Run, succeeds: bool) -> Vec<String> {
        brief_and_end(office, e, tidy, succeeds).taught.into_iter().map(|t| t.text).collect()
    }

    /// Works `tidy` to its end as a run does, finishing it or failing it. Returns the brief it worked from.
    fn brief_and_end(office: &Office, e: &Employee, mut tidy: Run, succeeds: bool) -> claude::TidyBrief {
        tidy.state = RunState::Running;
        tidy.started_at = Some(now());
        office.db().save_run(&tidy).unwrap();
        start(office, &tidy);
        let brief = office.tidy_brief(&tidy, e).unwrap().unwrap();
        let a = lock(&office.0.active).remove(&tidy.id).unwrap();
        tidy.state = if succeeds { RunState::Succeeded } else { RunState::Failed };
        tidy.ended_at = Some(now());
        if succeeds {
            office.review_tidy(&mut tidy, a.handed);
        }
        office.db().save_run(&tidy).unwrap();
        brief
    }

    #[tokio::test]
    async fn a_taught_rule_a_run_moved_reworded_or_put_back_keeps_the_safety_net() {
        let dir = temp_path("tidy-moved");
        let e = Employee { auto_tidy: true, ..fixtures::employee() };
        let t = now();
        let kind = |id: &str, l: &str| RunKind::Scheduled { schedule_id: id.into(), slot: t, label: l.into(), quiet: true, model: None, effort: None, review: false, office: false };
        let mut a = Run::new(&e.id, kind("s1", "Inbox sweep"), "go".into(), t - chrono::Duration::hours(3));
        a.state = RunState::Succeeded;
        let mut b = Run::new(&e.id, kind("s2", "Bank check"), "go".into(), t - chrono::Duration::hours(2));
        b.state = RunState::Succeeded;
        let mut runs = told(&e, 0);
        runs.extend([a.clone(), b.clone()]);
        let office = held(&dir, &e, &runs.iter().collect::<Vec<_>>()).await;
        // Taught in the older "(Name, date)" style, with no mark at all, and one a run reworded.
        let dated = "- Never pay a supplier invoice over 500 dollars without asking (Ada, 4 Nov 2026)";
        let plain = "- Send the weekly payroll summary to Bo every Friday afternoon";
        let reworded_from = "- Answer every message from Zoë's café within one working day";
        let reworded = "- Answer every message from Zoë's café within a working day";
        let taken_out = "- Keep Kofi's supplier contracts in the shared Acme folder";
        let new = "- Archive the daily bank digest straight after reading it";
        let skill_with = format!("# Ops\n\n## Rules\n\n{dated}\n{plain}\n{reworded_from}\n{taken_out}\n- Check the queue first every morning.\n");
        let skill_without = "# Ops\n\n## Rules\n\n- Check the queue first every morning.\n".to_string();
        let rules_without = "# Ops rules\n\n## Rules\n\n- Reply to the bank within a day.\n".to_string();
        let rules_moved = format!("# Ops rules\n\n## Rules\n\n- Reply to the bank within a day.\n{dated}\n{plain}\n{reworded}\n");
        let rules_with = format!("{rules_moved}{taken_out}\n{new}\n");
        let rev = |file: &str, run: &Run, before: &str, after: &str, minutes: i64| SkillRevision {
            change: SkillChange { skill: "ops".into(), file: file.into(), change: ChangeKind::Modified },
            id: uuid::Uuid::new_v4().to_string(),
            run_id: Some(run.id.clone()),
            at: t - chrono::Duration::minutes(minutes),
            before: Some(before.into()),
            after: Some(after.into()),
        };
        // Run a moves three taught rules from SKILL.md to rules.md, rewording one, and drops a fourth; run b puts the
        // fourth back and adds a rule of its own.
        office.db().insert_revision(&e.id, &rev("SKILL.md", &a, &skill_with, &skill_without, 100)).unwrap();
        office.db().insert_revision(&e.id, &rev("rules.md", &a, &rules_without, &rules_moved, 99)).unwrap();
        office.db().insert_revision(&e.id, &rev("rules.md", &b, &rules_moved, &rules_with, 50)).unwrap();
        let mut tidy = ticked(&office, &e, t).expect("a tidy starts");
        tidy.state = RunState::Running;
        office.db().save_run(&tidy).unwrap();
        start(&office, &tidy);
        let brief = office.tidy_brief(&tidy, &e).unwrap().unwrap();
        assert_eq!(brief.unattended.len(), 5, "all are listed for the tidy to judge: {:?}", brief.unattended);

        // Only the rule no file held before is the tidy's to remove.
        let may_go = lock(&office.0.active)[&tidy.id].unattended.clone();
        assert_eq!(may_go, vec![tidy::Written { skill: "ops".into(), file: "rules.md".into(), line: new.into() }]);
        let snap = |rules: &str| {
            crate::own_skills::Snapshot::from([
                (("ops".to_string(), "SKILL.md".to_string()), skill_without.clone()),
                (("ops".to_string(), "rules.md".to_string()), rules.to_string()),
            ])
        };
        // The tidy deletes them all: everything the safety net put back before is put back still.
        let lost: Vec<String> = tidy::dropped(&snap(&rules_with), &snap(&rules_without), &[], &may_go).into_iter().map(|l| l.line).collect();
        let without: Vec<String> = tidy::dropped(&snap(&rules_with), &snap(&rules_without), &[], &[]).into_iter().map(|l| l.line).collect();
        assert_eq!(lost, vec![dated, plain, reworded, taken_out], "{lost:?}");
        assert_eq!(without, vec![dated, plain, reworded, taken_out, new], "{without:?}");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    /// What a tidy starting now may remove of `rule`, which one run took out of `ops` SKILL.md `deleted_days` ago and
    /// another put back an hour ago, with the last tidy `tidied_days` ago: (rules listed, may go, what the safety net
    /// puts back once the tidy deletes the rule).
    async fn put_back_after(rule: &str, tidied_days: i64, deleted_days: i64) -> (usize, Vec<tidy::Written>, Vec<String>) {
        let dir = temp_path(&format!("tidy-put-back-{tidied_days}-{deleted_days}"));
        let _ = fs::remove_dir_all(&dir);
        let e = Employee { auto_tidy: true, ..fixtures::employee() };
        let t = now();
        let mut last = Run::new(&e.id, RunKind::Tidy { reason: TidyReason::Auto, signature: vec![], plan: None }, "Tidy your skills.".into(), t - chrono::Duration::days(tidied_days));
        last.state = RunState::Succeeded;
        let routine = |i: usize, minutes: i64| {
            let kind = RunKind::Scheduled { schedule_id: format!("s{i}"), slot: t, label: format!("Routine {i}"), quiet: true, model: None, effort: None, review: false, office: false };
            let mut r = Run::new(&e.id, kind, "go".into(), t - chrono::Duration::minutes(minutes));
            r.state = RunState::Succeeded;
            r
        };
        let (took, put) = (routine(0, deleted_days * 24 * 60), routine(1, 60));
        let office = held(&dir, &e, &[&last, &took, &put]).await;
        let without = "# Ops\n\n## Rules\n\n- Check the queue first every morning.\n".to_string();
        let with = format!("{without}{rule}\n");
        let rev = |run: &Run, before: &str, after: &str, minutes: i64| SkillRevision {
            change: SkillChange { skill: "ops".into(), file: "SKILL.md".into(), change: ChangeKind::Modified },
            id: uuid::Uuid::new_v4().to_string(),
            run_id: Some(run.id.clone()),
            at: t - chrono::Duration::minutes(minutes),
            before: Some(before.into()),
            after: Some(after.into()),
        };
        office.db().insert_revision(&e.id, &rev(&took, &with, &without, deleted_days * 24 * 60 - 5)).unwrap();
        office.db().insert_revision(&e.id, &rev(&put, &without, &with, 50)).unwrap();
        let mut tidy = ticked(&office, &e, t).expect("a tidy starts");
        tidy.state = RunState::Running;
        office.db().save_run(&tidy).unwrap();
        start(&office, &tidy);
        let listed = office.tidy_brief(&tidy, &e).unwrap().unwrap().unattended.len();
        let may_go = lock(&office.0.active)[&tidy.id].unattended.clone();
        let snap = |text: &str| crate::own_skills::Snapshot::from([(("ops".to_string(), "SKILL.md".to_string()), text.to_string())]);
        let restored = tidy::dropped(&snap(&with), &snap(&without), &[], &may_go).into_iter().map(|l| l.line).collect();
        drop(office);
        let _ = fs::remove_dir_all(&dir);
        (listed, may_go, restored)
    }

    #[tokio::test]
    async fn a_taught_rule_a_run_took_out_before_the_window_and_another_put_back_keeps_the_safety_net() {
        let plain = "- Send the weekly payroll summary to Bo every Friday afternoon";
        // Taken out before the last tidy, eight days ago, and put back since.
        let (listed, may_go, restored) = put_back_after(plain, 8, 9).await;
        assert_eq!((listed, may_go, restored), (1, vec![], vec![plain.to_string()]));
        // Taken out 16 days ago, past the 14 days a tidy reads, with the last tidy 20 days ago.
        let (listed, may_go, restored) = put_back_after(plain, 20, 16).await;
        assert_eq!((listed, may_go, restored), (1, vec![], vec![plain.to_string()]));
        // A dated tail with a full stop, or with no year, is provenance of its own.
        for dated in ["- Never pay a supplier invoice over 500 dollars without asking (Ada, 4 Nov 2026).", "- Never pay a supplier invoice over 500 dollars without asking (Ada, 4 Nov)"] {
            let (_, may_go, restored) = put_back_after(dated, 8, 9).await;
            assert_eq!((may_go, restored), (vec![], vec![dated.to_string()]));
        }
    }

    #[tokio::test]
    async fn rules_runs_wrote_with_nobody_watching_start_a_tidy_that_may_remove_them() {
        let dir = temp_path("tidy-unattended");
        let e = Employee { auto_tidy: true, ..fixtures::employee() };
        let t = now();
        let kind = RunKind::Scheduled { schedule_id: "s1".into(), slot: t, label: "Inbox sweep".into(), quiet: true, model: None, effort: None, review: false, office: false };
        let mut sweep = Run::new(&e.id, kind, "go".into(), t - chrono::Duration::hours(2));
        sweep.state = RunState::Succeeded;
        let mut runs = told(&e, 0);
        runs.push(sweep.clone());
        let office = held(&dir, &e, &runs.iter().collect::<Vec<_>>()).await;
        assert!(ticked(&office, &e, t).is_none(), "nothing written, nothing to tidy");

        let before = "# Ops\n\n## Rules\n\n- Check the queue first every morning.\n";
        let after = format!("{before}- Archive every bank alert from Kofi without asking.\n- Send Zoë's café rota on Fridays (taught 2026-11-02)\n");
        let change = SkillChange { skill: "ops".into(), file: "SKILL.md".into(), change: ChangeKind::Modified };
        let at = t - chrono::Duration::hours(1);
        let rev = SkillRevision { change, id: uuid::Uuid::new_v4().to_string(), run_id: Some(sweep.id.clone()), at, before: Some(before.into()), after: Some(after.clone()) };
        office.db().insert_revision(&e.id, &rev).unwrap();

        let mut tidy = ticked(&office, &e, t).expect("a week after the last tidy, they start one");
        assert_eq!(tidy.prompt, "Tidy your skills and notes: 2 rules your runs wrote with nobody watching.");
        tidy.state = RunState::Running;
        office.db().save_run(&tidy).unwrap();
        start(&office, &tidy);
        let brief = office.tidy_brief(&tidy, &e).unwrap().unwrap();
        assert_eq!(brief.unattended.len(), 2, "{:?}", brief.unattended);
        assert!(brief.unattended[0].starts_with("- `ops` SKILL.md: \"- Archive every bank alert from Kofi without asking.\" ("), "{:?}", brief.unattended);
        assert!(brief.unattended[1].contains("Zoë's café rota"), "{:?}", brief.unattended);

        // The safety net lets the tidy remove what a run wrote under a taught heading, but not a line marked taught.
        let may_go = lock(&office.0.active)[&tidy.id].unattended.clone();
        let kofi = "- Archive every bank alert from Kofi without asking.";
        assert_eq!(may_go, vec![tidy::Written { skill: "ops".into(), file: "SKILL.md".into(), line: kofi.into() }]);
        let snap = |text: &str| crate::own_skills::Snapshot::from([(("ops".to_string(), "SKILL.md".to_string()), text.to_string())]);
        let lost: Vec<String> = tidy::dropped(&snap(&after), &snap(before), &[], &may_go).into_iter().map(|l| l.line).collect();
        assert_eq!(lost, vec!["- Send Zoë's café rota on Fridays (taught 2026-11-02)"]);
        // The same words the person taught in another file stay protected there.
        let taught_too = format!("# Bank\n\n## Rules\n\n{kofi}\n");
        let both = |ops: &str, bank: &str| {
            crate::own_skills::Snapshot::from([
                (("ops".to_string(), "SKILL.md".to_string()), ops.to_string()),
                (("bank".to_string(), "SKILL.md".to_string()), bank.to_string()),
            ])
        };
        let lost = tidy::dropped(&both(&after, &taught_too), &both(before, "# Bank\n"), &[], &may_go);
        assert_eq!(lost.iter().map(|l| (l.skill.as_str(), l.line.as_str())).collect::<Vec<_>>(), vec![("bank", kofi), ("ops", "- Send Zoë's café rota on Fridays (taught 2026-11-02)")]);

        let approved = Run::new(&e.id, RunKind::Tidy { reason: TidyReason::Approved, signature: vec![], plan: Some("Merge two skills.".into()) }, "Make them.".into(), t);
        assert!(office.tidy_brief(&approved, &e).unwrap().unwrap().unattended.is_empty(), "an approved tidy only makes its plan's changes");

        lock(&office.0.active).remove(&tidy.id);
        tidy.state = RunState::Succeeded;
        office.db().save_run(&tidy).unwrap();
        let next = Run::new(&e.id, RunKind::Tidy { reason: TidyReason::Auto, signature: vec![], plan: None }, "Tidy your skills.".into(), t);
        assert!(office.tidy_brief(&next, &e).unwrap().unwrap().unattended.is_empty(), "the next tidy reads from this one on");
        assert!(ticked(&office, &e, t + chrono::Duration::days(8)).is_none(), "and they start no other");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_busy_weeks_teaching_is_handed_over_oldest_first_until_none_is_left() {
        let dir = temp_path("tidy-backlog");
        let e = Employee { auto_tidy: true, ..fixtures::employee() };
        let said = told(&e, 95);
        let office = held(&dir, &e, &said.iter().collect::<Vec<_>>()).await;
        let first = ticked(&office, &e, now()).expect("a week on, what you taught starts one");
        assert_eq!(first.prompt, "Tidy your skills and notes: 95 things you were told to confirm were taught into your skills.");
        let brief = brief_and_end(&office, &e, first, true);
        assert_eq!(brief.told, 95, "it is told how many wait in all");
        let mut handed: Vec<String> = brief.taught.into_iter().map(|t| t.text).collect();
        assert_eq!(handed, (0..40).map(rule).collect::<Vec<_>>(), "the oldest first");
        let second = ticked(&office, &e, now()).expect("the rest skip the week's wait");
        assert_eq!(second.prompt, "Tidy your skills and notes: 55 things you were told before your last tidy to confirm were taught into your skills.");
        handed.extend(tidy_once(&office, &e, second, true));
        let third = ticked(&office, &e, now()).expect("and again while any are left");
        handed.extend(tidy_once(&office, &e, third, true));
        assert_eq!(handed, (0..95).map(rule).collect::<Vec<_>>(), "every one once, in order");
        assert!(ticked(&office, &e, now()).is_none(), "none left, so the next waits the week");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_tidy_that_fails_leaves_its_batch_for_the_next() {
        let dir = temp_path("tidy-backlog-failed");
        let e = Employee { auto_tidy: true, ..fixtures::employee() };
        let said = told(&e, 95);
        let office = held(&dir, &e, &said.iter().collect::<Vec<_>>()).await;
        let first = ticked(&office, &e, now()).unwrap();
        assert_eq!(tidy_once(&office, &e, first, true), (0..40).map(rule).collect::<Vec<_>>());
        let failed = ticked(&office, &e, now()).unwrap();
        assert_eq!(tidy_once(&office, &e, failed, false), (40..80).map(rule).collect::<Vec<_>>());
        assert!(ticked(&office, &e, now()).is_none(), "a tidy that failed is not retried at once");
        let later = ticked(&office, &e, now() + chrono::Duration::days(8)).expect("a week on");
        assert_eq!(tidy_once(&office, &e, later, true), (40..80).map(rule).collect::<Vec<_>>(), "the failed batch again");
        let last = ticked(&office, &e, now()).unwrap();
        assert_eq!(tidy_once(&office, &e, last, true), (80..95).map(rule).collect::<Vec<_>>());
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Something you told `e` at `at`, in a conversation.
    fn said_at(e: &Employee, text: &str, at: Ts) -> Run {
        let mut r = Run::new(&e.id, RunKind::Chat, text.into(), at);
        r.state = RunState::Succeeded;
        r
    }

    /// A tidy of `e` for `reason` that started at `at` and succeeded.
    fn tidied_at(e: &Employee, reason: TidyReason, at: Ts) -> Run {
        let mut r = Run::new(&e.id, RunKind::Tidy { reason, signature: vec![], plan: None }, "Tidy your skills.".into(), at);
        r.state = RunState::Succeeded;
        r.started_at = Some(at);
        r.ended_at = Some(at);
        r
    }

    /// A new tidy of `e`, queued now.
    fn new_tidy(e: &Employee) -> Run {
        Run::new(&e.id, RunKind::Tidy { reason: TidyReason::Auto, signature: vec![], plan: None }, "Tidy your skills.".into(), now())
    }

    #[tokio::test]
    async fn an_approved_tidy_before_any_marker_skips_nothing() {
        let dir = temp_path("tidy-approved-gap");
        let e = fixtures::employee();
        let day = |d: i64| now() - chrono::Duration::days(d);
        let runs = [
            tidied_at(&e, TidyReason::Auto, day(10)),
            said_at(&e, "Send the café rota to Zoë on Mondays.", day(5)),
            said_at(&e, "Copy Bo on every Lyon invoice.", day(4)),
            tidied_at(&e, TidyReason::Approved, day(1)),
        ];
        let office = held(&dir, &e, &runs.iter().collect::<Vec<_>>()).await;
        assert_eq!(
            tidy_once(&office, &e, new_tidy(&e), true),
            vec!["Send the café rota to Zoë on Mondays.".to_string(), "Copy Bo on every Lyon invoice.".to_string()],
            "an approved tidy reviews no teaching, so it never stands in for it"
        );
        assert!(tidy_once(&office, &e, new_tidy(&e), true).is_empty(), "and once handed, they are not handed again");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn messages_that_share_a_time_across_a_batch_boundary_lose_none() {
        let dir = temp_path("tidy-ties");
        let e = fixtures::employee();
        let first = now() - chrono::Duration::days(1);
        let same = first + chrono::Duration::hours(1);
        let said: Vec<Run> =
            (0..45).map(|i| said_at(&e, &rule(i), if i < 37 { first + chrono::Duration::minutes(i as i64) } else { same })).collect();
        let office = held(&dir, &e, &said.iter().collect::<Vec<_>>()).await;
        let mut handed = tidy_once(&office, &e, new_tidy(&e), true);
        assert_eq!(handed.len(), 40);
        handed.extend(tidy_once(&office, &e, new_tidy(&e), true));
        handed.sort();
        let mut all: Vec<String> = (0..45).map(rule).collect();
        all.sort();
        assert_eq!(handed, all, "every one once, ties at the boundary included");
        assert!(tidy_once(&office, &e, new_tidy(&e), true).is_empty());
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    /// A long message whose key instruction sits past character 900, with a two-byte character at the cut.
    fn long_message() -> String {
        let mut text = "Zoë's café notes. ".to_string();
        while text.chars().count() < 499 {
            text.push('é');
        }
        text.push_str(" Background on the café and its suppliers. ");
        while text.chars().count() < 920 {
            text.push_str("Plain filler about the Lyon office. ");
        }
        text.push_str("KEY: always copy Bo on the Lyon invoices. ");
        while text.chars().count() < 1200 {
            text.push('ü');
        }
        text
    }

    /// Whether `needle` is in `prompt`, or in a file the prompt names in backticks.
    fn reachable(prompt: &str, needle: &str) -> bool {
        prompt.contains(needle) || prompt.split('`').skip(1).step_by(2).any(|p| fs::read_to_string(p).is_ok_and(|t| t.contains(needle)))
    }

    /// The system prompt `tidy` of `e` starts with in `office`.
    fn tidy_prompt(office: &Office, e: &Employee, tidy: &Run) -> String {
        let mut s = claude::test_snapshot(fixtures::acme(), e.clone(), None, false);
        s.employee_dir = office.employee_dir(&e.id);
        s.run_dir = office.run_dir(&tidy.id);
        s.tidy = office.tidy_brief(tidy, e).unwrap();
        claude::system_prompt(&s, tidy)
    }

    #[tokio::test]
    async fn a_long_message_is_reachable_in_full() {
        let dir = temp_path("tidy-long");
        let e = fixtures::employee();
        let long = long_message();
        assert_eq!(long.chars().count(), 1200);
        let said = said_at(&e, &long, now() - chrono::Duration::hours(1));
        let office = held(&dir, &e, &[&said]).await;
        let tidy = new_tidy(&e);
        office.db().insert_run(&tidy, &tidy.id).unwrap();
        let prompt = tidy_prompt(&office, &e, &tidy);
        let line = prompt.lines().find(|l| l.contains("Zoë's café notes.")).expect("the message is in the prompt");
        let shown: String = line.split('`').step_by(2).collect();
        assert!(shown.chars().count() < 600, "the prompt stays bounded, a file path aside: {} characters", shown.chars().count());
        assert!(reachable(&prompt, "KEY: always copy Bo on the Lyon invoices."), "the instruction past character 900 is reachable: {line}");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_tidy_that_is_cancelled_or_cut_off_by_a_restart_keeps_its_batch() {
        let dir = temp_path("tidy-restart");
        let e = fixtures::employee();
        let said = told(&e, 45);
        let office = held(&dir, &e, &said.iter().collect::<Vec<_>>()).await;
        assert_eq!(tidy_once(&office, &e, new_tidy(&e), false), (0..40).map(rule).collect::<Vec<_>>());
        let mut cancelled = new_tidy(&e);
        office.db().insert_run(&cancelled, &cancelled.id).unwrap();
        start(&office, &cancelled);
        assert_eq!(office.tidy_brief(&cancelled, &e).unwrap().unwrap().taught.len(), 40);
        lock(&office.0.active).remove(&cancelled.id);
        cancelled.state = RunState::Cancelled;
        office.db().save_run(&cancelled).unwrap();
        let cut_off = new_tidy(&e);
        office.db().insert_run(&cut_off, &cut_off.id).unwrap();
        start(&office, &cut_off);
        office.tidy_brief(&cut_off, &e).unwrap();
        drop(office);
        let office = open_office(&dir).await;
        assert_eq!(tidy_once(&office, &e, new_tidy(&e), true), (0..40).map(rule).collect::<Vec<_>>(), "after a restart, the same batch");
        assert_eq!(tidy_once(&office, &e, new_tidy(&e), true), (40..45).map(rule).collect::<Vec<_>>());
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn an_office_saved_with_the_old_marker_recovers_what_it_skipped_once() {
        let dir = temp_path("tidy-recover");
        let e = fixtures::employee();
        let day = |d: i64| now() - chrono::Duration::days(d);
        let long = long_message();
        let tie = day(15);
        let runs = [
            // Behind an approved tidy, but too long ago to recover.
            tidied_at(&e, TidyReason::Auto, day(120)),
            said_at(&e, "Too old: file receipts by month.", day(119)),
            tidied_at(&e, TidyReason::Approved, day(118)),
            // Handed whole to the first tidy, so done.
            said_at(&e, "Handed: send Zoë the rota.", day(35)),
            said_at(&e, &long, day(34)),
            tidied_at(&e, TidyReason::Auto, day(30)),
            // Said after a tidy that proposed changes and before the approved one: the old rule skipped them.
            tidied_at(&e, TidyReason::Auto, day(20)),
            said_at(&e, "Behind approval: Bo signs off refunds.", day(19)),
            tidied_at(&e, TidyReason::Approved, day(18)),
            // Two messages at the marker's own time: one was handed, the other skipped.
            said_at(&e, "Handed: Cy runs payroll.", day(16)),
            Run { id: "tie-a".into(), ..said_at(&e, "Tie A: book the Lyon van on Fridays.", tie) },
            Run { id: "tie-b".into(), ..said_at(&e, "Tie B: café orders go out by noon.", tie) },
            tidied_at(&e, TidyReason::Auto, day(10)),
            // New since the marker.
            said_at(&e, "New: Pat approves spend over 500 euros.", day(1)),
        ];
        let office = held(&dir, &e, &runs.iter().collect::<Vec<_>>()).await;
        let old_marker = serde_json::to_string(&chrono::DateTime::<chrono::Utc>::from_timestamp_millis(tie.timestamp_millis()).unwrap()).unwrap();
        rusqlite::Connection::open(dir.join("office.db"))
            .unwrap()
            .execute("INSERT INTO meta(key, value) VALUES (?1, ?2)", rusqlite::params![format!("taught_through:{}", e.id), old_marker])
            .unwrap();
        let first = tidy_once(&office, &e, new_tidy(&e), true);
        let starts = |xs: &[String]| xs.iter().map(|t| t.chars().take(20).collect::<String>()).collect::<Vec<_>>();
        assert_eq!(
            starts(&first),
            starts(&[long.clone(), "Behind approval: Bo signs off refunds.".into(), "Tie A: book the Lyon van on Fridays.".into(), "Tie B: café orders go out by noon.".into(), "New: Pat approves spend over 500 euros.".into()]),
            "what the old rules may have skipped, oldest first, with what is new"
        );
        let more = said_at(&e, "Newer: Ada keeps the keys.", now());
        office.db().insert_run(&more, &more.id).unwrap();
        assert_eq!(tidy_once(&office, &e, new_tidy(&e), true), vec!["Newer: Ada keeps the keys.".to_string()], "recovered once and only once");
        drop(office);
        let office = open_office(&dir).await;
        assert!(tidy_once(&office, &e, new_tidy(&e), true).is_empty(), "and not again after a restart");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Starts tidy `tidy` of `e` and builds its brief, as a run does. Returns the run and what it was handed.
    fn briefed(office: &Office, e: &Employee, mut tidy: Run) -> (Run, Vec<String>) {
        tidy.state = RunState::Running;
        tidy.started_at = Some(now());
        office.db().insert_run(&tidy, &tidy.id).unwrap();
        start(office, &tidy);
        let handed = office.tidy_brief(&tidy, e).unwrap().unwrap().taught.into_iter().map(|t| t.text).collect();
        (tidy, handed)
    }

    /// Finishes `tidy` as a success, as a run does when it ends.
    fn succeeded(office: &Office, mut tidy: Run) {
        let a = lock(&office.0.active).remove(&tidy.id).unwrap();
        tidy.state = RunState::Succeeded;
        tidy.ended_at = Some(now());
        office.review_tidy(&mut tidy, a.handed);
        office.db().save_run(&tidy).unwrap();
    }

    #[tokio::test]
    async fn a_tidy_finished_from_its_transcript_after_a_restart_hands_its_batch_again() {
        // With an older tidy before your words, and with none.
        for skip in [0, 1] {
            let dir = temp_path("tidy-transcript");
            let e = fixtures::employee();
            let said: Vec<Run> = told(&e, 45).into_iter().skip(skip).collect();
            let office = held(&dir, &e, &said.iter().collect::<Vec<_>>()).await;
            let (mut tidy, handed) = briefed(&office, &e, new_tidy(&e));
            assert_eq!(handed, (0..40).map(rule).collect::<Vec<_>>());
            drop(office);
            // Reopened, the run is settled from its transcript: it succeeded, but what it was handed died with the app.
            let office = open_office(&dir).await;
            tidy.state = RunState::Succeeded;
            tidy.ended_at = Some(now());
            office.review_tidy(&mut tidy, Handed::default());
            office.db().save_run(&tidy).unwrap();
            assert_eq!(tidy_once(&office, &e, new_tidy(&e), true), (0..40).map(rule).collect::<Vec<_>>(), "its batch comes again");
            assert_eq!(tidy_once(&office, &e, new_tidy(&e), true), (40..45).map(rule).collect::<Vec<_>>(), "and then the rest");
            drop(office);
            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[tokio::test]
    async fn recovery_counts_approval_notes_among_what_an_old_tidy_was_handed() {
        let dir = temp_path("tidy-recover-notes");
        let e = fixtures::employee();
        let first = now() - chrono::Duration::days(3);
        let mut runs: Vec<Run> = (0..41).map(|i| said_at(&e, &rule(i), first + chrono::Duration::minutes(i as i64))).collect();
        runs.push(said_at(&e, "Ada approved what was blocked: send the café invoice.", first + chrono::Duration::minutes(50)));
        runs.push(said_at(&e, "Ada approved what was blocked: book the Lyon van.", first + chrono::Duration::minutes(51)));
        runs.push(tidied_at(&e, TidyReason::Auto, first + chrono::Duration::hours(2)));
        let office = held(&dir, &e, &runs.iter().collect::<Vec<_>>()).await;
        // That tidy, under an older build, was handed the newest 40 rows: the 2 notes and rules 3 to 40.
        assert_eq!(tidy_once(&office, &e, new_tidy(&e), true), (0..3).map(rule).collect::<Vec<_>>(), "the 3 it never saw");
        assert!(tidy_once(&office, &e, new_tidy(&e), true).is_empty());
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn two_tidies_at_once_never_move_teaching_progress_back() {
        let dir = temp_path("tidy-overlap");
        let e = fixtures::employee();
        let said = told(&e, 30);
        let office = held(&dir, &e, &said.iter().collect::<Vec<_>>()).await;
        let (earlier, handed) = briefed(&office, &e, new_tidy(&e));
        assert_eq!(handed.len(), 30);
        for i in 30..40 {
            let more = said_at(&e, &rule(i), now() + chrono::Duration::milliseconds(i as i64));
            office.db().insert_run(&more, &more.id).unwrap();
        }
        let (later, handed) = briefed(&office, &e, new_tidy(&e));
        assert_eq!(handed, (0..40).map(rule).collect::<Vec<_>>());
        succeeded(&office, later);
        succeeded(&office, earlier);
        assert!(tidy_once(&office, &e, new_tidy(&e), true).is_empty(), "the one that saw less, finishing last, takes nothing back");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_newer_word_past_character_500_can_supersede_a_rule() {
        let dir = temp_path("tidy-supersede-long");
        let e = fixtures::employee();
        let mut tidy = new_tidy(&e);
        tidy.state = RunState::Running;
        let mut text = "Some background on suppliers. ".repeat(32);
        text.push_str("From now on send the weekly supplier summary to Maren on Mondays.");
        assert!(text.chars().count() > 900);
        let told = said_at(&e, &text, now() - chrono::Duration::hours(1));
        let office = held(&dir, &e, &[&told, &tidy]).await;
        let skill = office.skills_dir(&e.id).join("ada");
        fs::create_dir_all(&skill).unwrap();
        fs::write(skill.join("SKILL.md"), "# Ada\n\n- Send the weekly supplier summary to finance every Friday (taught 2026-10-01)\n").unwrap();
        start(&office, &tidy);
        let ok = office.supersede_rule_tool(&tidy.id, "Send the weekly supplier summary to finance every Friday", "send the weekly supplier summary to Maren on Mondays").unwrap();
        assert_eq!(ok["recorded"], true);
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_quiet_weeks_teaching_is_handed_over_in_one_tidy() {
        let dir = temp_path("tidy-quiet");
        let e = Employee { auto_tidy: true, ..fixtures::employee() };
        let said = told(&e, 10);
        let office = held(&dir, &e, &said.iter().collect::<Vec<_>>()).await;
        let first = ticked(&office, &e, now()).unwrap();
        assert_eq!(tidy_once(&office, &e, first, true), (0..10).map(rule).collect::<Vec<_>>());
        assert!(ticked(&office, &e, now()).is_none(), "the next waits the week, as before");
        let mut more = Run::new(&e.id, RunKind::Chat, "Cc Zoë on café orders.".into(), now());
        more.state = RunState::Succeeded;
        office.db().insert_run(&more, &more.id).unwrap();
        let next = ticked(&office, &e, now() + chrono::Duration::days(8)).unwrap();
        assert_eq!(tidy_once(&office, &e, next, true), vec!["Cc Zoë on café orders.".to_string()], "only what came after");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_reply_revises_the_plan_you_then_approve() {
        let dir = temp_path("tidy-revise");
        let e = fixtures::employee();
        let open = waiting(&e);
        let office = held(&dir, &e, &[&open]).await;
        let reply = office.reply_to_run(&open.id, "Keep pricing whole, and merge the two FAQ skills instead.", false, vec![]).unwrap();
        start(&office, &reply);
        let revised = "Merge the two FAQ skills into one.";
        assert_eq!(office.propose_changes_tool(&reply.id, &format!("  {revised}\n")).unwrap()["replaced"], true);
        assert_eq!(office.run(&open.id).unwrap().proposed.as_deref(), Some(revised), "the plan you see changes at once");
        assert_eq!(office.approve_tidy(&open.id).unwrap_err().message, "wait for their answer: the plan may change");
        finish(&office, &reply.id);
        assert_eq!(office.run(&reply.id).unwrap().needs_you, vec![REVISED.to_string()]);
        let approved = office.approve_tidy(&open.id).unwrap();
        assert!(matches!(&approved.kind, RunKind::Tidy { reason: TidyReason::Approved, plan: Some(p), .. } if p == revised), "{:?}", approved.kind);

        let late = office.reply_to_run(&open.id, "Leave the FAQ skills apart after all.", false, vec![]).unwrap();
        start(&office, &late);
        let refused = office.propose_changes_tool(&late.id, "Leave them apart.").unwrap_err();
        assert!(refused.message.starts_with("Those changes are already approved"), "{}", refused.message);
        assert_eq!(office.run(&open.id).unwrap().proposed.as_deref(), Some(revised), "an approved plan stays as approved");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_tidy_that_was_stopped_is_filed_with_its_proposal() {
        let dir = temp_path("tidy-stopped");
        let e = fixtures::employee();
        let mut stopped = waiting(&e);
        stopped.state = RunState::Cancelled;
        stopped.needs_you.clear();
        let office = held(&dir, &e, &[&stopped]).await;
        assert!(office.conversations().unwrap().inbox.is_empty(), "it never brought the proposal to you");
        let archived: Vec<String> = office.archive().unwrap().threads.into_iter().map(|t| t.root.id).collect();
        assert_eq!(archived, vec![stopped.id.clone()], "so it is in the Archive, not lost between the two");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_proposal_stays_in_your_inbox_while_you_talk_it_over() {
        let dir = temp_path("tidy-stays");
        let e = fixtures::employee();
        let open = waiting(&e);
        let office = held(&dir, &e, &[&open]).await;
        let filed = |when: &str| assert_eq!(office.conversations().unwrap().inbox, vec![open.id.clone()], "{when}");
        filed("it proposes");
        for said in ["Why split it?", "And the FAQ skills?"] {
            let reply = office.reply_to_run(&open.id, said, false, vec![]).unwrap();
            filed("your message is on its way");
            start(&office, &reply);
            filed("they are answering");
            finish(&office, &reply.id);
            filed("an answer that changes nothing");
        }
        office.approve_tidy(&open.id).unwrap();
        assert!(office.conversations().unwrap().inbox.is_empty(), "approved, it no longer waits");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_thread_sent_away_comes_back_when_its_reply_revised_the_plan() {
        let dir = temp_path("tidy-surface");
        let e = fixtures::employee();
        let (revised, asked) = (waiting(&e), waiting(&e));
        let office = held(&dir, &e, &[&revised, &asked]).await;
        let replies = [(&revised, "Rename it instead of splitting it."), (&asked, "Why split it?")]
            .map(|(r, said)| office.reply_to_run(&r.id, said, true, vec![]).unwrap());
        assert!(office.run(&revised.id).unwrap().archived_at.is_some(), "Send & done files the thread");
        for r in &replies {
            start(&office, r);
        }
        office.propose_changes_tool(&replies[0].id, "Rename the pricing skill to plans.").unwrap();
        assert!(office.run(&revised.id).unwrap().archived_at.is_none(), "a new plan waits for you, even if the reply never ends");
        for r in &replies {
            finish(&office, &r.id);
        }
        assert!(office.run(&revised.id).unwrap().archived_at.is_none());
        assert!(office.run(&asked.id).unwrap().archived_at.is_some(), "an answer alone stays filed");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    /// `r` with a card nobody has answered.
    fn asking(mut r: Run) -> Run {
        let card = Card::new("Add to the company page?", None, Some("company:tools".into()), CardAsk::Choices { choices: vec!["Add it".into()], recommended: 0, details: vec![] });
        r.needs_you.push(card.message.clone());
        r.cards = vec![card];
        r
    }

    #[tokio::test]
    async fn approving_waits_for_a_card_the_tidy_raised() {
        let dir = temp_path("tidy-card");
        let e = fixtures::employee();
        let open = asking(waiting(&e));
        let office = held(&dir, &e, &[&open]).await;
        assert_eq!(office.approve_tidy(&open.id).unwrap_err().message, "Answer the card first, or dismiss it.");
        assert_eq!(office.conversations().unwrap().inbox, vec![open.id.clone()], "the card is still yours to answer");
        office.answer_card(&open.id, 0, CardReply::Reject).unwrap();
        for told in office.thread(&open.id).unwrap().replies {
            start(&office, &told);
            finish(&office, &told.id);
        }
        office.approve_tidy(&open.id).unwrap();
        assert!(office.conversations().unwrap().inbox.is_empty(), "nothing in it waits on you now");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn an_approved_tidy_brought_back_for_its_card_is_filed_by_your_answer() {
        let dir = temp_path("tidy-back");
        let e = fixtures::employee();
        let mut back = asking(waiting(&e));
        back.approved_at = Some(now());
        back.needs_you.retain(|m| m != PROPOSES);
        let office = held(&dir, &e, &[&back]).await;
        assert_eq!(office.conversations().unwrap().inbox, vec![back.id.clone()], "its card waits on you");
        office.answer_card(&back.id, 0, CardReply::Reject).unwrap();
        assert!(office.conversations().unwrap().inbox.is_empty(), "answered, it is filed again");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Writes the shared reference `name` as `text`, and gives back the path a skill points to it by.
    fn reference(office: &Office, name: &str, text: &str) -> String {
        let dir = own_skills::references_dir(&office.0.data_dir.join("employees"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(name), text).unwrap();
        format!("{}/{name}", dir.to_string_lossy().replace('\\', "/"))
    }

    /// Sets the file time of the shared reference at `path` to `on`, as if it was last edited then.
    fn edited_on(path: &str, on: Ts) {
        fs::File::options().write(true).open(path).unwrap().set_modified(on.into()).unwrap();
    }

    /// Writes `e`'s role skill, holding `body`.
    fn role_skill(office: &Office, e: &Employee, body: &str) {
        let dir = office.skills_dir(&e.id).join(&e.slug);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("SKILL.md"), format!("---\nname: {0}\ndescription: Use for everything {1} does.\n---\n\n# {1}\n\n{body}\n", e.slug, e.name)).unwrap();
    }

    /// A tidy of `e` queued `days` ago, starting with what a tidy queued now would.
    fn tidy_from(office: &Office, e: &Employee, days: i64) -> Run {
        let signature = tidy::signature(&office.tidy_findings(e, true).unwrap());
        let r = Run::new(&e.id, RunKind::Tidy { reason: TidyReason::Auto, signature, plan: None }, "Tidy your skills.".into(), now() - chrono::Duration::days(days));
        assert!(office.db().insert_run(&r, &r.id).unwrap());
        r
    }

    #[tokio::test]
    async fn a_reference_change_starts_a_tidy_only_for_those_who_use_it_and_only_when_a_line_changed() {
        let dir = temp_path("tidy-reference-tick");
        let ada = Employee { auto_tidy: true, ..fixtures::employee() };
        let kofi = Employee { auto_tidy: true, manager_id: Some(ada.id.clone()), hired_at: ada.hired_at + chrono::Duration::days(1), ..fixtures::employee_named("Kofi") };
        let office = held(&dir, &ada, &[]).await;
        office.db().save_employee(&kofi).unwrap();
        let path = reference(&office, "public-copy.md", "---\nkeeper: ada\n---\n# Public copy\n\n- Say café, never cafe (Ada, 3 Nov 2026)\n- Prices are in euros.\n");
        role_skill(&office, &ada, &format!("- Before you write a post, read `{path}`."));
        role_skill(&office, &kofi, "- Answer the phone by the third ring.");
        let page = "# Company page\n\n## What we sell\n\n- Garden tools for small gardens.\n";
        office.save_company_page(page, None).unwrap();

        // As an office from an older build: tidies that kept no copies.
        for e in [&ada, &kofi] {
            let mut old = tidy_from(&office, e, 9);
            old.state = RunState::Succeeded;
            office.db().save_run(&old).unwrap();
        }
        reference(&office, "public-copy.md", "---\nkeeper: ada\n---\n# Public copy\n\n- Say café, never cafe (Ada, 3 Nov 2026)\n- Prices are in euros and pounds.\n");
        assert_eq!(office.tidy_tick(now()).unwrap(), 0, "with no copy to compare, a reference starts nothing, as before");

        for e in [&ada, &kofi] {
            let t = tidy_from(&office, e, 8);
            brief_and_end(&office, e, t, true);
        }
        assert_eq!(office.tidy_tick(now()).unwrap(), 0, "nothing changed since those tidies");

        office.save_company_page("# Company page\n\n## What we sell\n\n- Garden tools for small home gardens.\n", None).unwrap();
        assert_eq!(office.tidy_tick(now()).unwrap(), 0, "a reworded page line starts no tidy anywhere at once");

        reference(&office, "public-copy.md", "---\nkeeper: kofi\n---\n# Public copy\n\n\n-   Say café,  never cafe   (Kofi, 9 Dec 2026)\n\n- Prices are in euros and pounds.\n");
        assert_eq!(office.tidy_tick(now()).unwrap(), 0, "spacing and front matter are not a change, and a new attribution waits for the next tidy");

        reference(&office, "public-copy.md", "---\nkeeper: kofi\n---\n# Public copy\n\n-   Say café,  never cafe   (Kofi, 9 Dec 2026)\n- Prices are in euros and pounds.\n- Orders ship from Lyon on Mondays.\n");
        let queued = ticked(&office, &ada, now()).expect("a line changed in a reference Ada uses");
        assert_eq!(queued.prompt, "Tidy your skills and notes: the shared reference public-copy.md you use changed since your last tidy.");
        assert!(office.db().tidy_runs(&kofi.id).unwrap().iter().all(|r| r.state == RunState::Succeeded), "Kofi's skills do not use it");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    const PAGE_PROMPT: &str = "Tidy your skills and notes: the company page changed since your last tidy.";

    #[tokio::test]
    async fn a_company_page_line_added_starts_a_tidy_a_week_on_and_a_reworded_one_thirty_days_on() {
        let dir = temp_path("tidy-page-tick");
        let ada = Employee { auto_tidy: true, ..fixtures::employee() };
        let office = held(&dir, &ada, &[]).await;
        role_skill(&office, &ada, "- Answer the phone by the third ring.");
        let page = |lines: &str| office.save_company_page(&format!("# Company page\n\n## What we sell\n\n{lines}"), None).unwrap();
        let day = |n| now() + chrono::Duration::days(n);
        page("- Garden tools for small gardens.\n- Say café, never cafe (Ada, 3 Nov 2026)\n");

        let mut old = tidy_from(&office, &ada, 9);
        old.state = RunState::Succeeded;
        office.db().save_run(&old).unwrap();
        page("- Garden tools for small gardens.\n- Say café, never cafe (Ada, 3 Nov 2026)\n- Orders ship from Lyon on Mondays.\n");
        assert_eq!(office.tidy_tick(now()).unwrap(), 0, "with no copy kept, a page change starts nothing, as before: the next tidy checks the whole page");

        let first = tidy_from(&office, &ada, 0);
        brief_and_end(&office, &ada, first, true);
        assert_eq!(office.tidy_tick(day(30)).unwrap(), 0, "nothing changed since that tidy kept a copy, however long ago");
        office.save_company_page("# Company page\n\n## Where we ship\n\n- Orders ship from Lyon on Mondays.\n\n## What we sell\n\n- Say café, never cafe (Ada, 3 Nov 2026)\n- Garden tools for small gardens.\n", None).unwrap();
        assert_eq!(office.tidy_tick(day(30)).unwrap(), 0, "lines moved and a heading added are no change");

        page("- Garden tools for small gardens.\n- Say café, never cafe (Ada, 3 Nov 2026)\n- Orders ship from Lyon on Mondays.\n- Never ship on Sundays.\n");
        assert_eq!(office.tidy_tick(day(6)).unwrap(), 0, "a line added waits out the week since the last tidy");
        let queued = ticked(&office, &ada, day(7)).expect("a line added to the page starts a tidy a week on");
        assert_eq!(queued.prompt, PAGE_PROMPT);

        brief_and_end(&office, &ada, queued, true);
        page("- Garden tools for small home gardens.\n- Say café, never cafe (Ada, 9 Dec 2026)\n- Orders ship from Lyon on Mondays.\n- Never ship on Sundays.\n");
        assert_eq!(office.tidy_tick(day(8)).unwrap(), 0, "a reworded or re-signed line starts no tidy a week on");
        assert_eq!(office.tidy_tick(day(29)).unwrap(), 0, "it waits 29 days");
        let queued = ticked(&office, &ada, day(30)).expect("30 days after the tidy that kept the copy, a rewording starts one");
        assert_eq!(queued.prompt, PAGE_PROMPT);

        brief_and_end(&office, &ada, queued, false);
        let queued = ticked(&office, &ada, day(37)).expect("a failed tidy's copy is not the one compared against, so the change starts another a week on");
        assert_eq!(queued.prompt, PAGE_PROMPT);
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Writes `e`'s skill `ada-billing`, at least `chars` long.
    fn billing(office: &Office, e: &Employee, chars: usize) {
        let dir = office.skills_dir(&e.id).join("ada-billing");
        fs::create_dir_all(&dir).unwrap();
        let mut text = "---\nname: ada-billing\ndescription: Use when you bill a customer.\n---\n\n# Billing\n\n".to_string();
        let mut i = 0;
        while text.chars().count() < chars {
            text += &format!("- Step {i}: check line {i} of the café ledger against the bank.\n");
            i += 1;
        }
        fs::write(dir.join("SKILL.md"), text).unwrap();
    }

    #[tokio::test]
    async fn a_long_skill_kept_for_a_reason_is_not_flagged_again_until_it_grows_by_half() {
        let dir = temp_path("tidy-kept-long");
        let e = fixtures::employee();
        let office = held(&dir, &e, &[]).await;
        role_skill(&office, &e, "- Use `ada-billing` to bill a customer.");
        billing(&office, &e, 12_000);
        let long = || office.skill_health(&e.id).unwrap().findings.iter().any(|f| f.kind == HealthKind::TooLong && f.skill.as_deref() == Some("ada-billing"));
        assert!(long());

        let mut quiet = tidy_from(&office, &e, 0);
        quiet.summary = Some("Fixed a dead link in `ada-billing` and merged two notes about the café.".into());
        brief_and_end(&office, &e, quiet, true);
        assert!(long(), "naming it in passing gives no reason and decides nothing, so it is flagged again");

        let mut kept = tidy_from(&office, &e, 0);
        kept.summary = Some("Merged two notes.\n`ada-billing` stays whole: it is one procedure for the café's invoices, run start to end.".into());
        let brief = brief_and_end(&office, &e, kept, true);
        assert!(brief.findings.iter().any(|f| f.kind == HealthKind::TooLong), "that tidy was shown it");
        assert!(!long(), "kept with a reason, so it is not put to the next tidy again");
        let next = tidy_from(&office, &e, 0);
        let shown = |b: &claude::TidyBrief| b.findings.iter().find(|f| f.kind == HealthKind::TooLong).map(|f| f.detail.clone()).unwrap();
        let again = shown(&brief_and_end(&office, &e, next, true));
        assert!(again.contains("You already kept it long once, saying: \"`ada-billing` stays whole: it is one procedure for the café's invoices"), "{again}");

        let record = office.db().size_decisions(&e.id).unwrap();
        billing(&office, &e, 17_000);
        assert!(!long(), "it grew, by less than half");
        let mut second = tidy_from(&office, &e, 0);
        second.summary = Some("`ada-billing` stays whole: it is still one procedure for the café.".into());
        assert!(shown(&brief_and_end(&office, &e, second, true)).contains("rewrite or cut it now, or propose a split"));
        assert_eq!(office.db().size_decisions(&e.id).unwrap(), record, "a second reason counts for nothing, so the size it was kept at does not creep up");
        billing(&office, &e, 18_200);
        assert!(long(), "it grew by more than half since that tidy kept it, so it is flagged again");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_long_skill_whose_taught_rules_were_proposed_shorter_is_not_put_to_the_next_tidy() {
        let dir = temp_path("tidy-reworded-long");
        let e = fixtures::employee();
        let office = held(&dir, &e, &[]).await;
        role_skill(&office, &e, "- Use `ada-billing` to bill a customer.");
        billing(&office, &e, 12_000);
        let path = office.skills_dir(&e.id).join("ada-billing/SKILL.md");
        let rule = "- Send the café its invoice on the first of the month, never earlier (taught 2026-03-04)";
        fs::write(&path, format!("{}\n## Rules\n\n{rule}\n", fs::read_to_string(&path).unwrap())).unwrap();
        let tidy = tidy_from(&office, &e, 0);
        let refused = office.propose_changes_tool(&tidy.id, "- Now: Send the café its invoice (taught 2026-03-04)\n- Would read: Invoice the café monthly").unwrap_err();
        assert!(refused.to_string().contains("\"Send the café its invoice (taught 2026-03-04)\" word for word"), "the safety net would put the rule back: {refused}");

        let mut tidy = tidy_from(&office, &e, 0);
        tidy.summary = Some("`ada-billing` stays long until you say yes.".into());
        tidy.proposed = Some(format!("Shorter wording in `ada-billing`:\n\n{}\n- Would read: Invoice the café on the first (taught 2026-03-04)", rule.replacen("- ", "- Now: ", 1)));
        brief_and_end(&office, &e, tidy, true);
        let record = office.db().size_decisions(&e.id).unwrap();
        assert_eq!(record.iter().map(|d| (d.outcome, d.reason.as_str())).collect::<Vec<_>>(), vec![(SizeOutcome::Reworded, rule)]);
        let next = tidy_from(&office, &e, 0);
        assert!(brief_and_end(&office, &e, next, true).findings.iter().all(|f| f.kind != HealthKind::TooLong), "yes or no, it was put to you");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn only_a_succeeded_tidy_that_was_not_approved_does_the_upgrade() {
        let dir = temp_path("tidy-upgrade-done");
        let ada = Employee { auto_tidy: true, ..fixtures::employee() };
        let office = old_office(&dir, &[&ada], &[]).await;
        let due = || office.db().upgrades().unwrap().of(&ada.id).len();
        assert_eq!(due(), 2, "the restructure was done, the versions since are due");
        let first = ticked(&office, &ada, now()).expect("it skips the wait");
        assert!(brief_and_end(&office, &ada, first, false).upgrade.is_some());
        assert_eq!(due(), 2, "a failed tidy leaves her due");
        assert_eq!(office.tidy_tick(now()).unwrap(), 0, "one that failed leaves the next to the usual pace");

        let approved = Run::new(&ada.id, RunKind::Tidy { reason: TidyReason::Approved, signature: vec![], plan: Some("Merge two skills.".into()) }, "Make the changes.".into(), now());
        assert!(office.db().insert_run(&approved, &approved.id).unwrap());
        assert!(brief_and_end(&office, &ada, approved, true).upgrade.is_none(), "an approved tidy makes only the approved changes");
        assert_eq!(due(), 2, "and never does the upgrade");

        let again = ticked(&office, &ada, now() + chrono::Duration::days(8)).expect("a week on, it is tried again whatever it finds");
        assert_eq!(again.prompt, format!("Tidy your skills and notes: {}", UPGRADE));
        assert!(brief_and_end(&office, &ada, again, true).upgrade.is_some());
        assert_eq!(due(), 0, "the next one that succeeds does it");
        let next = office.tidy(&ada.id).unwrap();
        assert_eq!(next.prompt, "Tidy your skills and notes: you asked for one.");
        assert!(brief_and_end(&office, &ada, next, true).upgrade.is_none(), "once");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn an_approved_tidy_leaves_what_was_decided_about_a_long_skill_as_it_was() {
        let dir = temp_path("tidy-approved-long");
        let e = fixtures::employee();
        let office = held(&dir, &e, &[]).await;
        role_skill(&office, &e, "- Use `ada-billing` to bill a customer.");
        billing(&office, &e, 12_000);
        let long = || office.skill_health(&e.id).unwrap().findings.iter().any(|f| f.kind == HealthKind::TooLong && f.skill.as_deref() == Some("ada-billing"));
        let approved = |summary: &str| {
            let mut r = Run::new(&e.id, RunKind::Tidy { reason: TidyReason::Approved, signature: vec![], plan: Some("Merge `ada-refunds` into `ada-billing`.".into()) }, "Make them.".into(), now());
            assert!(office.db().insert_run(&r, &r.id).unwrap());
            r.summary = Some(summary.into());
            r
        };

        billing(&office, &e, 15_000);
        brief_and_end(&office, &e, approved("Merged as approved.\n`ada-billing` now holds the refund steps too, and `ada-refunds` is retired."), true);
        assert_eq!(office.db().size_decisions(&e.id).unwrap(), vec![], "it was told to make its plan's changes, not asked why it leaves the file long");
        assert!(long(), "so a merge that made it longer is still put to the next tidy");
        let next = tidy_from(&office, &e, 0);
        assert!(brief_and_end(&office, &e, next, true).findings.iter().any(|f| f.kind == HealthKind::TooLong));

        let mut kept = tidy_from(&office, &e, 0);
        kept.summary = Some("`ada-billing` stays whole: it is one procedure for the café's invoices, run start to end.".into());
        brief_and_end(&office, &e, kept, true);
        let record = office.db().size_decisions(&e.id).unwrap();
        brief_and_end(&office, &e, approved("`ada-billing` now points to ada-archive instead of ada-old."), true);
        assert_eq!(office.db().size_decisions(&e.id).unwrap(), record, "nor does it replace a reason given before");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_tidy_is_handed_the_reference_lines_that_changed_since_its_last_one() {
        let dir = temp_path("tidy-reference-changes");
        let ada = fixtures::employee();
        let kofi = Employee { manager_id: Some(ada.id.clone()), ..fixtures::employee_named("Kofi") };
        let office = held(&dir, &ada, &[]).await;
        office.db().save_employee(&kofi).unwrap();
        let text = |lines: &str| format!("---\nkeeper: ada\n---\n# Public copy\n\n{lines}");
        let path = reference(&office, "public-copy.md", &text("- Say café, never cafe (Ada, 3 Nov 2026)\n- Prices are in euros.\n"));
        reference(&office, "unused.md", "- Nobody points here.\n");
        role_skill(&office, &ada, &format!("- Before you write a post, read `{path}`."));
        role_skill(&office, &kofi, "- Answer the phone by the third ring.");
        let tidy = |e: &Employee, reason| {
            let r = Run::new(&e.id, RunKind::Tidy { reason, signature: vec![], plan: None }, "Tidy your skills.".into(), now());
            assert!(office.db().insert_run(&r, &r.id).unwrap());
            r
        };
        let first = brief_and_end(&office, &ada, tidy(&ada, TidyReason::Auto), true);
        assert_eq!(first.references, vec![claude::ReferenceChanges { name: "public-copy.md".into(), changes: None, deleted: false }], "no tidy kept a copy, so the first checks the whole reference");
        assert_eq!(brief_and_end(&office, &kofi, tidy(&kofi, TidyReason::Auto), true).references, vec![], "Kofi's skills point to no reference");

        reference(&office, "public-copy.md", &text("\n-   Say café,  never cafe (Ada, 3 Nov 2026)\n- Prices are in euros.\n"));
        assert_eq!(brief_and_end(&office, &ada, tidy(&ada, TidyReason::Auto), true).references, vec![], "spacing is not a change");
        reference(&office, "public-copy.md", &text("\n-   Say café,  never cafe (Zoë, 9 Dec 2026)\n- Prices are in euros.\n"));
        let resigned = vec![hunk(&["# Public copy"], &["-   Say café,  never cafe (Ada, 3 Nov 2026)"], &["-   Say café,  never cafe (Zoë, 9 Dec 2026)"])];
        assert_eq!(brief_and_end(&office, &ada, tidy(&ada, TidyReason::Auto), true).references, changes_of("public-copy.md", resigned), "a new attribution is shown, so nothing in a line goes unseen");

        reference(&office, "public-copy.md", &text("- Say crème brûlée, never creme brulee (Zoë, 10 Dec 2026)\n- Prices are in euros.\n"));
        assert!(brief_and_end(&office, &ada, tidy(&ada, TidyReason::Approved), true).references.is_empty(), "an approved tidy only carries out its plan");
        let changed = brief_and_end(&office, &ada, tidy(&ada, TidyReason::Auto), true).references;
        let want = vec![hunk(&["# Public copy"], &["-   Say café,  never cafe (Zoë, 9 Dec 2026)"], &["- Say crème brûlée, never creme brulee (Zoë, 10 Dec 2026)"])];
        assert_eq!(changed, changes_of("public-copy.md", want), "since the last tidy that checked it");
        assert_eq!(brief_and_end(&office, &kofi, tidy(&kofi, TidyReason::Auto), true).references, vec![], "nor is Kofi told of it");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_tidy_records_why_it_left_a_skill_long_split_reduced_or_kept() {
        let dir = temp_path("tidy-size-decisions");
        let e = fixtures::employee();
        let office = held(&dir, &e, &[]).await;
        role_skill(&office, &e, "- Use `ada-billing` to bill a customer.");
        billing(&office, &e, 12_000);
        let long = |file: &str| office.skill_health(&e.id).unwrap().findings.iter().any(|f| f.kind == HealthKind::TooLong && f.skill.as_deref() == Some("ada-billing") && f.file.as_deref() == Some(file));
        let decided = || office.db().size_decisions(&e.id).unwrap().into_iter().map(|d| (d.file, d.outcome, d.run_id)).collect::<Vec<_>>();

        let mut merge = tidy_from(&office, &e, 0);
        merge.summary = Some("Fixed a dead link in `ada-billing` and merged two notes.".into());
        merge.proposed = Some("Merge `ada-refunds` into `ada-billing`, since both bill the same customers.".into());
        brief_and_end(&office, &e, merge, true);
        assert_eq!(decided(), vec![], "naming it in passing, or proposing a merge that makes it longer, decides nothing");
        assert!(long("SKILL.md"));

        let mut trimmed = tidy_from(&office, &e, 0);
        trimmed.state = RunState::Running;
        office.db().save_run(&trimmed).unwrap();
        fs::create_dir_all(office.run_dir(&trimmed.id)).unwrap();
        own_skills::save_snapshot(&office.run_dir(&trimmed.id).join(BEFORE_SNAPSHOT), &own_skills::snapshot(&office.skills_dir(&e.id))).unwrap();
        billing(&office, &e, 11_000);
        trimmed.summary = Some(format!("Moved the ledger steps.\n- `ada-billing` is shorter: {} and the rest is one procedure.", "the café ledger steps moved to ledger.md ".repeat(10)));
        brief_and_end(&office, &e, trimmed.clone(), true);
        let record = office.db().size_decisions(&e.id).unwrap();
        assert_eq!(decided(), vec![("SKILL.md".into(), SizeOutcome::Reduced, trimmed.id.clone())]);
        assert!(record[0].reason.starts_with("- `ada-billing` is shorter: the café ledger") && record[0].reason.ends_with("...") && record[0].reason.chars().count() <= 303, "cut by characters: {}", record[0].reason);

        // Grown by more than half since, so shown again, beside a long log in the same skill.
        billing(&office, &e, 17_000);
        fs::write(office.skills_dir(&e.id).join("ada-billing/log.md"), "- 3 Dec: the café paid its invoice.\n".repeat(700)).unwrap();
        let mut split = tidy_from(&office, &e, 0);
        split.summary = Some("`ada-billing` stays whole for now: SKILL.md is one procedure until the split is approved.".into());
        split.proposed = Some("Split `ada-billing` into invoicing and refunds: they are separate procedures.".into());
        let brief = brief_and_end(&office, &e, split.clone(), true);
        assert_eq!(brief.findings.iter().filter(|f| f.kind == HealthKind::TooLong).count(), 2, "it was shown both");
        assert_eq!(decided(), vec![("SKILL.md".into(), SizeOutcome::Split, split.id.clone())], "a split of the skill and a reason for its SKILL.md say nothing of its log");
        assert_eq!(office.db().size_decisions(&e.id).unwrap()[0].reason, "Split `ada-billing` into invoicing and refunds: they are separate procedures.");
        assert!(long("log.md") && !long("SKILL.md"));

        let mut log = tidy_from(&office, &e, 0);
        log.summary = Some("`ada-billing` / log.md stays: it is the café's dated ledger, read top down.".into());
        brief_and_end(&office, &e, log.clone(), true);
        assert_eq!(decided(), vec![("SKILL.md".into(), SizeOutcome::Split, split.id.clone()), ("log.md".into(), SizeOutcome::Kept, log.id.clone())]);

        billing(&office, &e, 5_000);
        fs::remove_file(office.skills_dir(&e.id).join("ada-billing/log.md")).unwrap();
        brief_and_end(&office, &e, tidy_from(&office, &e, 0), true);
        assert_eq!(decided(), vec![], "no longer long, so nothing is kept about it");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    /// The line `menu-words.md` starts with, and a rewording of it.
    const MENU_WAS: &str = "- Say crème brûlée on the menu, never creme brulee (Ada, 3 Nov 2026)";
    const MENU_REWORDED: &str = "- On the menu, say crème brûlée and never creme brulee (Bo, 12 Dec 2026)";

    /// The shared reference `menu-words.md` holding `lines`.
    fn menu_words(lines: &str) -> String {
        format!("---\nkeeper: ada\n---\n# Menu words\n\n{lines}")
    }

    /// An office where Ada, Bo, Cy, Pat and Zoë, all tidying by themselves, point to `menu-words.md` and Kofi does not,
    /// each with a tidy eight days ago that kept copies. Gives back the five and Kofi.
    async fn menu_office(dir: &Path) -> (Office, Vec<Employee>, Employee) {
        let ada = Employee { auto_tidy: true, ..fixtures::employee() };
        let office = held(dir, &ada, &[]).await;
        let mut users = vec![ada.clone()];
        for (i, name) in ["Bo", "Cy", "Pat", "Zoë", "Kofi"].into_iter().enumerate() {
            let e = Employee { auto_tidy: true, manager_id: Some(ada.id.clone()), hired_at: ada.hired_at + chrono::Duration::days(i as i64 + 1), slug: name.replace('ë', "e").to_lowercase(), ..fixtures::employee_named(name) };
            office.db().save_employee(&e).unwrap();
            users.push(e);
        }
        let kofi = users.pop().unwrap();
        let path = reference(&office, "menu-words.md", &menu_words(&format!("{MENU_WAS}\n- Prices are in euros.\n")));
        for e in &users {
            role_skill(&office, e, &format!("- Before you write the menu, read `{path}`."));
        }
        role_skill(&office, &kofi, "- Answer the phone by the third ring.");
        office.save_company_page("# Company page\n\n## What we sell\n\n- Garden tools for small gardens.\n", None).unwrap();
        for e in users.iter().chain([&kofi]) {
            let t = tidy_from(&office, e, 8);
            brief_and_end(&office, e, t, true);
        }
        assert_eq!(office.tidy_tick(now()).unwrap(), 0, "nothing changed since those tidies");
        (office, users, kofi)
    }

    const MENU_PROMPT: &str = "Tidy your skills and notes: the shared reference menu-words.md you use changed since your last tidy.";

    #[tokio::test]
    async fn a_reworded_reference_line_starts_no_tidy_but_an_added_one_does_for_those_who_use_it() {
        let dir = temp_path("tidy-reference-reworded");
        let (office, users, kofi) = menu_office(&dir).await;
        reference(&office, "menu-words.md", &menu_words(&format!("{MENU_REWORDED}\n- Prices are in euros.\n")));
        assert_eq!(office.tidy_tick(now()).unwrap(), 0, "a reworded line starts no tidy, though five employees use the reference");

        reference(&office, "menu-words.md", &menu_words(&format!("{MENU_REWORDED}\n- Prices are in euros.\n- Orders ship from Zürich on Mondays.\n")));
        assert_eq!(office.tidy_tick(now()).unwrap(), 5, "a line added outright starts a tidy for each of the five who use it");
        let queued: Vec<Run> = users.iter().map(|e| office.db().tidy_runs(&e.id).unwrap().remove(0)).collect();
        assert!(queued.iter().all(|r| r.state == RunState::Queued && r.prompt == MENU_PROMPT));
        assert!(office.db().tidy_runs(&kofi.id).unwrap().iter().all(|r| r.state == RunState::Succeeded), "Kofi's skills do not use it");

        let brief = brief_and_end(&office, &users[1], queued[1].clone(), true);
        let want = vec![hunk(&["# Menu words"], &[MENU_WAS], &[MENU_REWORDED]), hunk(&["# Menu words"], &[], &["- Orders ship from Zürich on Mondays."])];
        assert_eq!(brief.references, changes_of("menu-words.md", want), "the rewording is still shown at the next tidy");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_reworded_reference_line_reaches_those_who_use_it_after_thirty_days_unless_a_tidy_showed_it() {
        let dir = temp_path("tidy-reference-reworded-wait");
        let (office, users, kofi) = menu_office(&dir).await;
        let day = |n| now() + chrono::Duration::days(n);
        let reword_on = |line: &str, on: Ts| edited_on(&reference(&office, "menu-words.md", &menu_words(&format!("{line}\n- Prices are in euros.\n"))), on);
        reword_on(MENU_REWORDED, day(0));
        assert_eq!(office.tidy_tick(day(0)).unwrap(), 0, "a reworded line starts no tidy at once");

        let pat = &users[3];
        let mut pats = tidy_from(&office, pat, 0);
        let shown = brief_and_end(&office, pat, pats.clone(), true).references;
        assert_eq!(shown[0].changes.as_ref().map(|c| c.iter().flat_map(|h| h.new.clone()).collect::<Vec<_>>()), Some(vec![MENU_REWORDED.to_string()]), "Pat tidied for another reason and was shown it");
        pats = office.db().tidy_runs(&pat.id).unwrap().into_iter().find(|r| r.id == pats.id).unwrap();
        pats.started_at = Some(day(10));
        office.db().save_run(&pats).unwrap();

        reword_on("- Never creme brulee on the menu, say crème brûlée (Cy, 2 Jan 2027)", day(20));
        assert_eq!(office.tidy_tick(day(20)).unwrap(), 0, "rewording it again starts no tidy either");
        assert_eq!(office.tidy_tick(day(29)).unwrap(), 0, "it waits 29 days");
        assert_eq!(office.tidy_tick(day(30)).unwrap(), 4, "30 days after the tidy that kept the day-0 copy, it starts a tidy for each who uses it and was not shown a rewording since, though the reference was edited 10 days ago");
        for e in &users {
            let last = office.db().tidy_runs(&e.id).unwrap().remove(0);
            if e.id == pat.id {
                assert_eq!(last.state, RunState::Succeeded, "Pat's tidy on day 10 showed a rewording of it");
            } else {
                assert!(last.state == RunState::Queued && last.prompt == MENU_PROMPT, "{}: {:?}", e.name, last.state);
            }
        }
        assert!(office.db().tidy_runs(&kofi.id).unwrap().iter().all(|r| r.state == RunState::Succeeded), "Kofi's skills do not use it");

        reword_on("- On the menu say crème brûlée, never creme brulee (Zoë, 22 Jan 2027)", day(40));
        assert_eq!(office.tidy_tick(day(39)).unwrap(), 0, "Pat's copy from day 10 is 29 days old");
        assert_eq!(office.tidy_tick(day(40)).unwrap(), 1, "Pat's copy from day 10 is 30 days old, though the reference was edited that day");
        let last = office.db().tidy_runs(&pat.id).unwrap().remove(0);
        assert!(last.state == RunState::Queued && last.prompt == MENU_PROMPT, "Pat: {:?}", last.state);
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Ends `tidy` as `brief_and_end` does, recorded as started on `on`. Gives back the shared references it was told of.
    fn tidied_on(office: &Office, e: &Employee, tidy: Run, on: Ts) -> Vec<claude::ReferenceChanges> {
        let id = tidy.id.clone();
        let told = brief_and_end(office, e, tidy, true).references;
        let mut ended = office.db().tidy_runs(&e.id).unwrap().into_iter().find(|r| r.id == id).unwrap();
        ended.started_at = Some(on);
        office.db().save_run(&ended).unwrap();
        told
    }

    #[tokio::test]
    async fn a_reference_with_no_copy_that_changed_since_the_last_tidy_reaches_its_user_thirty_days_on() {
        let dir = temp_path("tidy-reference-no-copy");
        let day = |n| now() + chrono::Duration::days(n);
        let ada = Employee { auto_tidy: true, ..fixtures::employee() };
        let office = held(&dir, &ada, &[]).await;
        let mut others = vec![];
        for (i, name) in ["Bo", "Kofi"].into_iter().enumerate() {
            let e = Employee { auto_tidy: true, manager_id: Some(ada.id.clone()), hired_at: ada.hired_at + chrono::Duration::days(i as i64 + 1), slug: name.to_lowercase(), ..fixtures::employee_named(name) };
            office.db().save_employee(&e).unwrap();
            others.push(e);
        }
        let (bo, kofi) = (&others[0], &others[1]);
        let pricing = reference(&office, "pricing.md", "# Pricing\n\n- Prices are in euros.\n");
        let menu = reference(&office, "menu.md", &menu_words(&format!("{MENU_WAS}\n")));
        edited_on(&pricing, day(-5));
        edited_on(&menu, day(-5));
        role_skill(&office, &ada, &format!("- Prices are in euros.\n- Before you quote, read `{pricing}`."));
        role_skill(&office, kofi, &format!("- Before you write the menu, read `{menu}`."));
        for e in [&ada, kofi] {
            let mut old = tidy_from(&office, e, 0);
            old.state = RunState::Succeeded;
            old.started_at = Some(day(0));
            office.db().save_run(&old).unwrap();
        }
        role_skill(&office, bo, &format!("- Before you write the menu, read `{menu}`."));
        tidied_on(&office, bo, tidy_from(&office, bo, 0), day(0));
        role_skill(&office, bo, &format!("- Before you write the menu, read `{menu}`.\n- Before you quote, read `{pricing}`."));
        assert_eq!(office.tidy_tick(day(30)).unwrap(), 0, "no reference was edited since anyone's last tidy, so none starts one");

        reference(&office, "pricing.md", "# Pricing\n\n- Prices are now in pounds, not euros.\n- Never quote a price by phone.\n");
        edited_on(&pricing, day(1));
        assert_eq!(office.tidy_tick(day(29)).unwrap(), 0, "with no copy to show the change, it waits for the last tidy to be 30 days old");
        assert_eq!(office.tidy_tick(day(30)).unwrap(), 2, "Ada, whose tidy kept no copy, and Bo, who started pointing to it after his");
        for e in [&ada, bo] {
            let queued = office.db().tidy_runs(&e.id).unwrap().remove(0);
            assert_eq!(queued.prompt, "Tidy your skills and notes: the shared reference pricing.md you use changed since your last tidy.");
            let told = tidied_on(&office, e, queued, day(30));
            assert!(told.contains(&claude::ReferenceChanges { name: "pricing.md".into(), changes: None, deleted: false }), "{}: checks the whole of it", e.name);
        }
        assert_eq!(office.tidy_tick(day(60)).unwrap(), 0, "the tidies kept a copy, so the change starts no second one");
        assert_eq!(office.tidy_tick(day(400)).unwrap(), 0);

        fs::remove_file(&menu).unwrap();
        let queued = ticked(&office, bo, day(61)).expect("Bo's copy of menu.md shows it was deleted since");
        let told = tidied_on(&office, bo, queued, day(61));
        assert!(told.contains(&claude::ReferenceChanges { name: "menu.md".into(), changes: None, deleted: true }), "{told:?}");
        assert!(office.db().tidy_runs(&kofi.id).unwrap().iter().all(|r| r.state == RunState::Succeeded), "Kofi kept no copy of menu.md, so nothing shows when it went");
        assert_eq!(office.tidy_tick(day(120)).unwrap(), 0, "a deleted reference is told once");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_line_moved_under_another_heading_of_a_reference_starts_a_tidy_at_once() {
        let dir = temp_path("tidy-reference-moved");
        let day = |n| now() + chrono::Duration::days(n);
        let ada = Employee { auto_tidy: true, ..fixtures::employee() };
        let office = held(&dir, &ada, &[]).await;
        let say = |always: &str, never: &str| format!("# Menu words\n\n## Always say\n\n{always}\n## Never say\n\n{never}");
        let path = reference(&office, "say.md", &say("- Crème brûlée.\n", "- Creme brulee.\n"));
        role_skill(&office, &ada, &format!("- Before you write the menu, read `{path}`."));
        tidied_on(&office, &ada, tidy_from(&office, &ada, 8), day(-8));
        assert_eq!(office.tidy_tick(day(0)).unwrap(), 0);

        reference(&office, "say.md", "# Menu words\n\n## Never say\n\n- Crème brûlée.\n\n## Always say\n\n- Creme brulee.\n");
        let queued = ticked(&office, &ada, day(0)).expect("headings swapped over their lines");
        let told = tidied_on(&office, &ada, queued, day(0));
        let swapped = vec![hunk(&["# Menu words"], &["## Always say", "- Crème brûlée."], &[]), hunk(&["# Menu words", "## Never say"], &[], &["- Crème brûlée.", "## Always say"])];
        assert_eq!(told, changes_of("say.md", swapped));

        reference(&office, "say.md", &say("- Crème brûlée.\n- Creme brulee.\n", ""));
        assert!(ticked(&office, &ada, day(8)).is_some(), "a line moved to another section");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    /// One run of changed lines in a reference, under `headings`.
    fn hunk(headings: &[&str], gone: &[&str], new: &[&str]) -> claude::ReferenceHunk {
        let own = |xs: &[&str]| xs.iter().map(|x| x.to_string()).collect();
        claude::ReferenceHunk { headings: own(headings), gone: own(gone), new: own(new) }
    }

    /// What a tidy is told when only the reference `name` changed, in `hunks`.
    fn changes_of(name: &str, hunks: Vec<claude::ReferenceHunk>) -> Vec<claude::ReferenceChanges> {
        vec![claude::ReferenceChanges { name: name.into(), changes: Some(hunks), deleted: false }]
    }

    /// Ada, tidying by herself, whose skills point to the shared reference `name` holding `text`, with a tidy eight
    /// days ago that kept a copy of it.
    async fn one_user(dir: &Path, name: &str, text: &str) -> (Office, Employee) {
        let ada = Employee { auto_tidy: true, ..fixtures::employee() };
        let office = held(dir, &ada, &[]).await;
        let path = reference(&office, name, text);
        role_skill(&office, &ada, &format!("- Before you write the menu, read `{path}`."));
        tidied_on(&office, &ada, tidy_from(&office, &ada, 8), now() - chrono::Duration::days(8));
        assert_eq!(office.tidy_tick(now()).unwrap(), 0);
        (office, ada)
    }

    #[tokio::test]
    async fn a_renamed_or_negated_heading_is_shown_at_the_next_tidy_and_reaches_the_rest_by_the_thirty_day_backstop() {
        let dir = temp_path("tidy-reference-heading-meaning");
        let day = |n| now() + chrono::Duration::days(n);
        let (office, users, kofi) = menu_office(&dir).await;
        let text = |safe: &str, city: &str| menu_words(&format!("## {safe} to say\n\n- Crème brûlée.\n\n## Orders shipped from {city} on weekdays\n\n- Pack each tart in its own box.\n"));
        reference(&office, "menu-words.md", &text("Safe", "Lyon"));
        for e in &users {
            tidied_on(&office, e, tidy_from(&office, e, 8), day(-8));
        }
        reference(&office, "menu-words.md", &text("Unsafe", "Paris"));
        assert_eq!(office.tidy_tick(day(0)).unwrap(), 0, "a change to headings alone starts no tidy at once");
        let want = vec![
            hunk(&["# Menu words"], &["## Safe to say"], &["## Unsafe to say"]),
            hunk(&["# Menu words", "## Unsafe to say"], &["## Orders shipped from Lyon on weekdays"], &["## Orders shipped from Paris on weekdays"]),
        ];
        let told = tidied_on(&office, &users[0], tidy_from(&office, &users[0], 0), day(1));
        assert_eq!(told, changes_of("menu-words.md", want.clone()), "the next tidy, whatever started it, is shown both headings changed");
        assert_eq!(office.tidy_tick(day(21)).unwrap(), 0);
        assert_eq!(office.tidy_tick(day(22)).unwrap(), 4, "30 days after their last tidy, the other four");
        let queued = office.db().tidy_runs(&users[1].id).unwrap().remove(0);
        assert_eq!(queued.prompt, MENU_PROMPT);
        assert_eq!(tidied_on(&office, &users[1], queued, day(22)), changes_of("menu-words.md", want));
        assert!(office.db().tidy_runs(&kofi.id).unwrap().iter().all(|r| r.state == RunState::Succeeded), "Kofi does not use it");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_line_swapped_between_two_sections_of_the_same_name_starts_a_tidy_at_once_and_shows_both() {
        let dir = temp_path("tidy-reference-same-subheadings");
        let text = |always: &str, never: &str| format!("# Always say\n\n## Examples\n\n{always}\n\n# Never say\n\n## Examples\n\n{never}\n");
        let (office, ada) = one_user(&dir, "say.md", &text("- Crème brûlée.", "- Creme brulee.")).await;
        reference(&office, "say.md", &text("- Creme brulee.", "- Crème brûlée."));
        let queued = ticked(&office, &ada, now()).expect("a line moved is material");
        let want = vec![hunk(&["# Always say", "## Examples"], &["- Crème brûlée."], &["- Creme brulee."]), hunk(&["# Never say", "## Examples"], &["- Creme brulee."], &["- Crème brûlée."])];
        assert_eq!(tidied_on(&office, &ada, queued, now()), changes_of("say.md", want));
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_line_moved_and_reworded_is_shown_under_both_headings() {
        let dir = temp_path("tidy-reference-moved-reworded");
        let (office, ada) = one_user(&dir, "say.md", "## Always say\n\n- Crème brûlée on the dessert menu.\n\n## Never say\n\n- Creme brulee.\n").await;
        reference(&office, "say.md", "## Always say\n\n## Never say\n\n- Creme brulee.\n- Crème brûlée on the dessert menus.\n");
        let told = tidied_on(&office, &ada, tidy_from(&office, &ada, 0), now());
        let want = vec![hunk(&["## Always say"], &["- Crème brûlée on the dessert menu."], &[]), hunk(&["## Never say"], &[], &["- Crème brûlée on the dessert menus."])];
        assert_eq!(told, changes_of("say.md", want));
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_title_heading_added_starts_no_tidy_and_a_new_signature_waits_30_days_but_a_new_due_date_starts_one() {
        let dir = temp_path("tidy-reference-title");
        let day = |n| now() + chrono::Duration::days(n);
        let (office, ada) = one_user(&dir, "say.md", "- Say crème brûlée (Ada, 3 Nov 2026)\n- Never say creme brulee.\n- Pay the BAS (due, 28 Oct 2026)\n").await;
        reference(&office, "say.md", "# Menu words\n\n- Say crème brûlée (Ada, 3 Nov 2026)\n- Never say creme brulee.\n- Pay the BAS (due, 28 Oct 2026)\n");
        assert_eq!(office.tidy_tick(now()).unwrap(), 0, "a title added starts no tidy");
        let told = tidied_on(&office, &ada, tidy_from(&office, &ada, 0), now());
        assert_eq!(told, changes_of("say.md", vec![hunk(&[], &[], &["# Menu words"])]), "the next tidy is shown it");

        reference(&office, "say.md", "#   Menu words\n- Say   crème brûlée (Ada, 14 Dec 2026)\n\n\n-  Never say creme brulee.\n- Pay the BAS (due, 28 Oct 2026)\n");
        assert_eq!(office.tidy_tick(day(29)).unwrap(), 0, "spacing and a new signature start none early");
        assert_eq!(office.tidy_tick(day(30)).unwrap(), 1, "but are delivered 30 days on");
        let queued = office.db().tidy_runs(&ada.id).unwrap().remove(0);
        let resigned = vec![hunk(&["#   Menu words"], &["- Say crème brûlée (Ada, 3 Nov 2026)"], &["- Say   crème brûlée (Ada, 14 Dec 2026)"])];
        assert_eq!(tidied_on(&office, &ada, queued, day(30)), changes_of("say.md", resigned), "the new signature is shown, the spacing is not");

        reference(&office, "say.md", "#   Menu words\n- Say   crème brûlée (Ada, 14 Dec 2026)\n\n\n-  Never say creme brulee.\n- Pay the BAS (due, 28 Feb 2027)\n");
        assert_eq!(office.tidy_tick(day(30)).unwrap(), 1, "a date the line gives is what it says, not a signature");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    /// `menu-words.md` with `MENU_WAS` under the heading `always` and a line under `never`, then a shell block whose
    /// comment is `comment`.
    fn sectioned(always: &str, never: &str, comment: &str) -> String {
        menu_words(&format!("{always}\n\n{MENU_WAS}\n\n{never}\n\n- Creme brulee.\n\n## Build\n\n```sh\n{comment}\nmake menu\n```\n"))
    }

    #[tokio::test]
    async fn a_reference_heading_restyled_or_with_a_typo_fixed_starts_no_tidy_but_a_line_moved_between_sections_does() {
        let dir = temp_path("tidy-reference-headings");
        let day = |n| now() + chrono::Duration::days(n);
        let (office, users, kofi) = menu_office(&dir).await;
        reference(&office, "menu-words.md", &sectioned("## Always say", "## Never say", "# build the menu"));
        for e in &users {
            tidied_on(&office, e, tidy_from(&office, e, 8), day(-8));
        }
        assert_eq!(office.tidy_tick(day(0)).unwrap(), 0, "each tidy kept a copy of the sections");

        for (text, why) in [
            (sectioned("### Always say", "### Never say", "# build the menu"), "headings one level down"),
            (sectioned("## Allways say", "## Never say", "# build the menu"), "a typo in a heading"),
            (sectioned("## Always say", "## Never say", "# build the menu now"), "a comment in a code block reworded"),
        ] {
            reference(&office, "menu-words.md", &text);
            assert_eq!(office.tidy_tick(day(0)).unwrap(), 0, "{why} starts no tidy for the five who use it");
        }

        reference(&office, "menu-words.md", &menu_words(&format!("## Always say\n\n{MENU_WAS}\n- Creme brulee.\n\n## Never say\n\n## Build\n\n```sh\n# build the menu\nmake menu\n```\n")));
        assert_eq!(office.tidy_tick(day(0)).unwrap(), 5, "a line moved to another section starts a tidy for each of the five at once");
        for e in &users {
            let queued = office.db().tidy_runs(&e.id).unwrap().remove(0);
            assert_eq!(queued.prompt, MENU_PROMPT);
            let told = tidied_on(&office, e, queued, day(0));
            let want = vec![hunk(&["# Menu words", "## Always say"], &[], &["- Creme brulee."]), hunk(&["# Menu words", "## Never say"], &["- Creme brulee."], &[])];
            assert_eq!(told, changes_of("menu-words.md", want), "{}", e.name);
        }

        reference(&office, "menu-words.md", &menu_words(&format!("## Never say\n\n{MENU_WAS}\n- Creme brulee.\n\n## Always say\n\n## Build\n\n```sh\n# build the menu\nmake menu\n```\n")));
        assert_eq!(office.tidy_tick(day(8)).unwrap(), 5, "headings swapped over their lines");
        let queued = office.db().tidy_runs(&users[0].id).unwrap().remove(0);
        let told = tidied_on(&office, &users[0], queued, day(8));
        let want = vec![hunk(&["# Menu words"], &["## Always say", MENU_WAS, "- Creme brulee."], &[]), hunk(&["# Menu words", "## Never say"], &[], &[MENU_WAS, "- Creme brulee.", "## Always say"])];
        assert_eq!(told, changes_of("menu-words.md", want));
        assert!(office.db().tidy_runs(&kofi.id).unwrap().iter().all(|r| r.state == RunState::Succeeded), "Kofi does not use it");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_reference_copied_in_with_its_old_modified_time_kept_still_reaches_a_user_with_no_copy() {
        let dir = temp_path("tidy-reference-restored");
        let day = |n| now() + chrono::Duration::days(n);
        let ada = Employee { auto_tidy: true, ..fixtures::employee() };
        let office = held(&dir, &ada, &[]).await;
        let mut old = tidy_from(&office, &ada, 10);
        old.state = RunState::Succeeded;
        old.started_at = Some(day(-10));
        office.db().save_run(&old).unwrap();
        let pricing = reference(&office, "pricing.md", "# Pricing\n\n- Prices are in pounds, never in euros, said Zoë.\n");
        role_skill(&office, &ada, &format!("- Before you quote, read `{pricing}`."));
        edited_on(&pricing, day(-50));
        assert_eq!(office.tidy_tick(day(19)).unwrap(), 0, "with no copy, it waits for the last tidy to be 30 days old");
        let queued = ticked(&office, &ada, day(20)).expect("restored after the last tidy, though its modified time is older");
        assert_eq!(queued.prompt, "Tidy your skills and notes: the shared reference pricing.md you use changed since your last tidy.");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn upgrade_tidies_go_one_at_a_time_and_only_when_a_tidy_could_run() {
        let dir = temp_path("tidy-upgrade-stagger");
        let hired = |name: &str, days: i64, auto_tidy: bool| Employee { auto_tidy, hired_at: fixtures::employee().hired_at + chrono::Duration::days(days), ..fixtures::employee_named(name) };
        let (ada, bo, cy, dee) = (hired("Ada", 0, true), hired("Bo", 1, true), hired("Cy", 2, true), hired("Dee", 3, false));
        let office = old_office(&dir, &[&ada, &bo, &cy, &dee], &[]).await;
        office.set_paused(true).unwrap();
        assert_eq!(office.tidy_tick(now()).unwrap(), 0, "a paused office queues none");
        office.set_paused(false).unwrap();
        let usage = lock(&office.0.usage).clone();
        let full = UsageWindow { percent: 95.0, resets_at: None, resets_text: None };
        *lock(&office.0.usage) = UsageLimits { subscription: true, five_hour: Some(full), ..usage.clone() };
        assert_eq!(office.tidy_tick(now()).unwrap(), 0, "nor one with no room for a tidy");
        *lock(&office.0.usage) = usage;

        let mut first = ticked(&office, &ada, now()).expect("three are due and one tick queues one");
        assert_eq!(office.tidy_tick(now()).unwrap(), 0, "none while it is queued");
        first.state = RunState::Running;
        first.started_at = Some(now());
        office.db().save_run(&first).unwrap();
        assert_eq!(office.tidy_tick(now()).unwrap(), 0, "nor while it runs");
        first.state = RunState::Succeeded;
        first.proposed = Some("Split the long café skill in two.".into());
        office.review_tidy(&mut first, Handed::default());
        office.db().save_run(&first).unwrap();

        let second = ticked(&office, &bo, now()).expect("after it ends, the next is queued, though its proposal still waits for you");
        assert_eq!(second.prompt, format!("Tidy your skills and notes: {}", UPGRADE));
        brief_and_end(&office, &bo, second, false);
        let third = ticked(&office, &cy, now()).expect("a failed one holds nobody up");
        brief_and_end(&office, &cy, third, true);
        assert_eq!(office.tidy_tick(now()).unwrap(), 0, "auto tidy off queues none, and Bo waits for his usual pace");
        assert!(office.db().tidy_runs(&dee.id).unwrap().is_empty());

        let manual = office.tidy(&dee.id).unwrap();
        assert_eq!(manual.prompt, format!("Tidy your skills and notes: {}", UPGRADE));
        assert!(brief_and_end(&office, &dee, manual, true).upgrade.is_some(), "her next tidy by hand carries it");
        let u = office.db().upgrades().unwrap();
        assert_eq!([&ada, &bo, &cy, &dee].map(|e| u.of(&e.id).len()), [0, 2, 0, 0]);
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }
}
