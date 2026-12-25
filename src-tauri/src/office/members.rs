//! The org: employees, the real people next to them, and hire proposals.

use super::*;

impl Office {
    /// Applies `change` to the whole org in memory and validates the result, writing nothing.
    fn plan_org<T>(db: &Store, change: impl FnOnce(&mut Org) -> Result<T>) -> Result<(Org, Org, T)> {
        let before = Org { company: db.company()?.unwrap_or_else(Company::unset), employees: db.employees()?, people: db.people()? };
        let mut after = before.clone();
        let out = change(&mut after)?;
        after.validate()?;
        Ok((before, after, out))
    }

    /// Saves every company, employee and person row a plan changed or added, and keeps the office review on whoever
    /// is steward after the change. Members the plan removed are left to the caller, which keeps their rows for
    /// history and places the review again once a departing employee's row is marked.
    fn save_org(db: &Store, before: &Org, after: &Org) -> Result<()> {
        db.tx(|| {
            if after.company != before.company {
                db.set_company(&after.company)?;
            }
            for e in after.employees.iter().filter(|e| !before.employees.contains(e)) {
                db.save_employee(e)?;
            }
            for p in after.people.iter().filter(|p| !before.people.contains(p)) {
                db.save_person(p)?;
            }
            office_review::place_office_review(db)
        })
    }

    /// The one path for org mutations: plan, validate, save.
    pub(super) fn edit_org<T>(db: &Store, change: impl FnOnce(&mut Org) -> Result<T>) -> Result<T> {
        let (before, after, out) = Self::plan_org(db, change)?;
        Self::save_org(db, &before, &after)?;
        Ok(out)
    }

    pub(super) fn presence(db: &Store, e: &Employee, now: Ts, settings: &AppSettings) -> Result<EmployeeView> {
        // Talking to them is how you usually start work, so a conversation in flight counts as working just like
        // background work does. Running first; the sort is stable, so each keeps the oldest first.
        let mut live = db.active_runs_of(&e.id)?;
        live.sort_by_key(|r| r.state != RunState::Running);
        let working = live.iter().filter(|r| r.state == RunState::Running).count() as u32;
        let waiting = live.len() as u32 - working;
        let recent = db.work_runs(&e.id, 10)?;
        // A reply check or a look that failed is OmegaStar's to retry; it is not the employee's problem.
        let last_finished = recent.iter().filter(|r| !matches!(r.kind, RunKind::ReplyCheck { .. } | RunKind::WaitLook { .. })).find(|r| r.state.is_finished());
        let last_worked_at = db
            .recent_runs(Some(&e.id), 10)?
            .iter()
            .filter(|r| r.state.is_finished())
            .map(|r| r.ended_at.unwrap_or(r.created_at))
            .max();
        let presence = if working > 0 {
            Presence::Working
        } else if waiting > 0 {
            Presence::Queued
        } else if last_finished.map(|r| matches!(r.state, RunState::Failed | RunState::Lost) || !r.denials.is_empty()).unwrap_or(false) {
            Presence::Attention
        } else {
            Presence::Idle
        };
        let (slots, checks) = Self::coming_up(db, e, now, settings)?;
        let next_fire = slots.iter().map(|d| d.at).min();
        let report = db.last_report(&e.id, now - chrono::Duration::days(REPORT_DAYS))?;
        let score = db.latest_score(&e.id)?.map(|(_, s)| s);
        let status = EmployeeStatus {
            number: score.as_ref().map(number),
            score,
            last_report: report.and_then(|r| Some(Dated { text: headline(r.summary.as_deref()?)?, at: r.ended_at.unwrap_or(r.created_at) })),
            next: slots.into_iter().chain(checks).min_by_key(|d| d.at),
        };
        Ok(EmployeeView {
            employee: e.clone(),
            presence,
            live,
            working,
            next_fire,
            last_run: recent.first().cloned(),
            last_worked_at,
            status,
        })
    }

    /// What `e` has coming up: the next slot of each routine that is on, then their checks still to run, soonest first.
    /// Both are empty while schedules are paused, as nothing runs then.
    pub(super) fn coming_up(db: &Store, e: &Employee, now: Ts, settings: &AppSettings) -> Result<(Vec<Dated>, Vec<Dated>)> {
        if settings.paused {
            return Ok((vec![], vec![]));
        }
        let (tz, hours) = (settings.zone(), &settings.watch.hours);
        let slot = |s: &Schedule| Some(Dated { at: schedules::next_slot(s, hours, now, &tz)?, text: s.label.clone() });
        let slots = db.schedules(&e.id)?.iter().filter(|s| s.enabled).filter_map(slot).collect();
        let check = |c: Check| {
            let kind = if c.wait.is_some() { "Waiting for" } else { "Check" };
            Dated { text: format!("{kind}: {}", claude::clip(&claude::one_line(&c.what), 60)), at: c.due_at }
        };
        let checks = db.checks_ahead(&e.id)?.into_iter().map(check).collect();
        Ok((slots, checks))
    }

    pub fn org(&self) -> Result<OrgSnapshot> {
        self.read_snapshot(Self::org_in)
    }

    pub(super) fn org_in(db: &Store) -> Result<OrgSnapshot> {
        let settings = db.settings()?.unwrap_or_default();
        let company = db.company()?.unwrap_or_else(Company::unset);
        let now = now();
        let employees = db.employees()?.iter().map(|e| Self::presence(db, e, now, &settings)).collect::<Result<_>>()?;
        let open = db.requests(&RequestFilter { state: Some(RequestState::Open), ..Default::default() })?;
        let mut counts = HashMap::new();
        for request in &open {
            *counts.entry(&request.person_id).or_insert(0u32) += 1;
        }
        let people = db
            .people()?
            .into_iter()
            .map(|p| PersonView { open_requests: counts.get(&p.id).copied().unwrap_or_default(), person: p })
            .collect();
        Ok(OrgSnapshot { company, employees, people, asks: db.due_asks()? })
    }

    /// You took the sidebar's `ask` up or said no thanks: it goes for good.
    pub fn answer_ask(&self, ask: SidebarAsk) -> Result<()> {
        self.db().answer_ask(ask)?;
        self.sink().org_changed();
        Ok(())
    }

    pub fn hire(&self, mut draft: EmployeeDraft) -> Result<Employee> {
        draft.validate()?;
        // Older proposals could name personal grants. A new employee always starts in their own folder
        // with bundled skills, whether the hire came from the chart, Inbox or phone.
        draft.skills = SkillGrant::default();
        draft.workspaces.clear();
        let catalog = catalog::names(&catalog::config_dir());
        let e = {
            let db = self.db();
            let mut taken: HashSet<String> = db.slugs()?.into_iter().collect();
            taken.extend(catalog.iter().map(|s| s.name.clone()));
            let slug = own_skills::slugify(&draft.name, &taken);
            let e = draft.into_employee(uuid::Uuid::new_v4().to_string(), slug, uuid::Uuid::new_v4().to_string(), now(), vec![], vec![]);
            let (before, after, ()) = Self::plan_org(&db, |org| {
                org.employees.push(e.clone());
                Ok(())
            })?;
            let dir = self.employee_dir(&e.id);
            fs::create_dir_all(dir.join("workspace"))?;
            own_skills::ensure_skill_link(&dir)?;
            let skills_dir = own_skills::skills_dir(&dir);
            own_skills::scaffold_role_skill(&skills_dir, &e, &[])?;
            own_skills::install_craft(&skills_dir)?;
            Self::save_org(&db, &before, &after)?;
            Self::seed_review(&db, &e, &ceo_of(&db)?, db.employees()?.len().saturating_sub(1))?;
            // What you wrote they own starts their page, the one place that says it.
            self.fold_own(&db, &e.id)?;
            db.employee(&e.id)?.unwrap_or(e)
        };
        self.sink().org_changed();
        Ok(e)
    }

    pub(super) fn save_member(db: &Store, e: &Employee) -> Result<()> {
        Self::edit_org(db, |org| {
            let row = org.employees.iter_mut().find(|x| x.id == e.id).ok_or_else(|| AppError::not_found("employee not found"))?;
            *row = e.clone();
            Ok(())
        })
    }

    pub fn update_employee(&self, employee: Employee) -> Result<Employee> {
        let draft = employee.draft();
        draft.validate()?;
        let e = {
            let db = self.db();
            let old = db.employee(&employee.id)?.ok_or_else(|| AppError::not_found("employee not found"))?;
            let e = draft.into_employee(old.id, old.slug, old.chat_session, old.hired_at, old.responsibilities, old.starters);
            Self::save_member(&db, &e)?;
            // An objective sent by a build that still has one goes onto their page.
            self.fold_own(&db, &e.id)?;
            db.employee(&e.id)?.unwrap_or(e)
        };
        self.sink().org_changed();
        Ok(e)
    }

    fn cancel_open_requests(&self, f: RequestFilter) -> Result<()> {
        let cancelled = {
            let db = self.db();
            let mut v = vec![];
            for mut r in db.requests(&RequestFilter { state: Some(RequestState::Open), ..f })? {
                r.state = RequestState::Cancelled;
                r.resolved_at = Some(now());
                db.save_request(&r)?;
                v.push(r);
            }
            v
        };
        for r in &cancelled {
            self.announce(r);
        }
        Ok(())
    }

    /// Lets `employee_id` go: they leave the org and their schedules, runs, requests, checks and proposals end. Each
    /// piece of work they still owned is dropped in the same write that lets them go, and its waiters are told.
    pub fn let_go(&self, employee_id: &str) -> Result<()> {
        let active = {
            let db = self.db();
            let e = db.employee(employee_id)?.ok_or_else(|| AppError::not_found("employee not found"))?;
            db.tx(|| {
                Self::edit_org(&db, |org| {
                    org.remove_member(&e.id);
                    Ok(())
                })?;
                let at = now();
                db.depart_employee(&e.id, at)?;
                // A steward who leaves hands the office review to the next one before their schedules go.
                office_review::place_office_review(&db)?;
                db.delete_schedules_of(&e.id)?;
                for mut w in db.open_work_of(&e.id)? {
                    work::close(&db, &mut w, WorkState::Dropped, work::OWNER_LEFT.into(), &e.id, at)?;
                }
                Ok(())
            })?;
            db.active_runs_of(&e.id)?
        };
        for r in active {
            self.cancel_run(&r.id)?;
        }
        self.cancel_open_requests(RequestFilter { employee_id: Some(employee_id.into()), ..Default::default() })?;
        let withdrawn = {
            let db = self.db();
            db.tx(|| {
                for mut c in db.checks(employee_id, Some(CheckState::Open))? {
                    c.state = CheckState::Dropped;
                    c.closed_at = Some(now());
                    db.save_check(&c)?;
                }
                let mut v = vec![];
                for mut p in db.proposals(Some(employee_id), Some(ProposalState::Open))? {
                    p.state = ProposalState::Withdrawn;
                    p.resolved_at = Some(now());
                    db.save_proposal(&p)?;
                    v.push(p);
                }
                Ok(v)
            })?
        };
        for p in &withdrawn {
            self.sink().proposal_updated(p);
        }
        self.sink().org_changed();
        Ok(())
    }

    pub(super) fn allow_rule(&self, employee_id: &str, rule: &str) -> Result<()> {
        {
            let db = self.db();
            let mut e = db.employee(employee_id)?.ok_or_else(|| AppError::not_found("employee not found"))?;
            if !e.allow_rules.iter().any(|r| r == rule) {
                e.allow_rules.push(rule.to_string());
                db.save_employee(&e)?;
            }
        }
        self.sink().org_changed();
        Ok(())
    }

    // ------------------------------------------------------------------ people

    pub fn add_person(&self, draft: PersonDraft) -> Result<Person> {
        draft.validate()?;
        let p = {
            let db = self.db();
            let p = draft.into_person(uuid::Uuid::new_v4().to_string(), now());
            Self::edit_org(&db, |org| {
                org.people.push(p.clone());
                Ok(())
            })?;
            p
        };
        self.sink().org_changed();
        Ok(p)
    }

    pub fn update_person(&self, person: Person) -> Result<Person> {
        let draft = person.draft();
        draft.validate()?;
        let p = {
            let db = self.db();
            let old = db.person(&person.id)?.ok_or_else(|| AppError::not_found("person not found"))?;
            let p = draft.into_person(old.id, old.added_at);
            Self::edit_org(&db, |org| {
                org.people.retain(|x| x.id != p.id);
                org.people.push(p.clone());
                Ok(())
            })?;
            p
        };
        self.sink().org_changed();
        Ok(p)
    }

    /// Removes a person from the org, and starts a run for each employee whose skills, notes or what they own still
    /// name them (`names_in_files`), to take them out.
    pub fn remove_person(&self, person_id: &str) -> Result<()> {
        let (p, employees, ceo) = {
            let db = self.db();
            let p = db.person(person_id)?.ok_or_else(|| AppError::not_found("person not found"))?;
            Self::edit_org(&db, |org| {
                org.remove_member(&p.id);
                Ok(())
            })?;
            db.remove_person(&p.id, now())?;
            (p, db.employees()?, ceo_of(&db)?)
        };
        self.cancel_open_requests(RequestFilter { person_id: Some(person_id.into()), ..Default::default() })?;
        for e in employees.iter().filter(|e| names_in_files(&self.employee_dir(&e.id), &p.name)) {
            if let Err(err) = self.run_now(&e.id, Some(left_instruction(&p.name, &ceo))) {
                log!("starting {}'s clean-up after a person left failed: {err}", e.slug);
            }
        }
        self.sink().org_changed();
        Ok(())
    }

    // ------------------------------------------------------------------ hire proposals

    pub fn proposals(&self) -> Result<Vec<HireProposal>> {
        self.db().proposals(None, None)
    }

    /// Takes an open proposal out of the queue, so a second approve or decline is refused.
    fn claim_proposal(&self, proposal_id: &str, to: ProposalState, note: Option<String>) -> Result<HireProposal> {
        let db = self.db();
        let mut p = db.proposal(proposal_id)?.ok_or_else(|| AppError::not_found("proposal not found"))?;
        if p.state != ProposalState::Open {
            return Err(AppError::conflict(format!("this proposal is already {}", p.state.as_str())));
        }
        p.state = to;
        p.note = note.map(|n| n.trim().to_string()).filter(|n| !n.is_empty());
        p.resolved_at = Some(now());
        db.save_proposal(&p)?;
        Ok(p)
    }

    /// Hires from a proposal, with your changes in `draft`, and tells the proposer.
    pub fn approve_proposal(&self, proposal_id: &str, draft: EmployeeDraft, note: Option<String>) -> Result<Employee> {
        let mut p = self.claim_proposal(proposal_id, ProposalState::Approved, note)?;
        let e = match self.hire(draft) {
            Ok(e) => e,
            Err(err) => {
                p.state = ProposalState::Open;
                p.note = None;
                p.resolved_at = None;
                self.db().save_proposal(&p)?;
                return Err(err);
            }
        };
        p.hired_id = Some(e.id.clone());
        self.db().save_proposal(&p)?;
        self.sink().proposal_updated(&p);
        self.enqueue_decision(&p, Some(&e))?;
        Ok(e)
    }

    /// Takes the proposal's other way: writes what it proposes into what the person it names owns, as a section of
    /// their page exactly as the card shows it (`put_own_section`), and tells the proposer nobody was hired. Refused
    /// for a proposal without that way, and, leaving it open, when that part of their page changed meanwhile.
    pub fn extend_proposal(&self, proposal_id: &str, note: Option<String>) -> Result<Employee> {
        let open = self.db().proposal(proposal_id)?.ok_or_else(|| AppError::not_found("proposal not found"))?;
        let Some(x) = open.extend.clone() else {
            return Err(AppError::invalid("This proposal only offers a hire."));
        };
        let mut p = self.claim_proposal(proposal_id, ProposalState::Approved, note)?;
        let stored = self.put_own_section(&self.db(), &x.employee_id, x.before.as_ref(), Some(&x.after));
        let e = match stored.and_then(|()| self.db().employee(&x.employee_id)?.ok_or_else(|| AppError::not_found("employee not found"))) {
            Ok(e) => e,
            Err(err) => {
                p.state = ProposalState::Open;
                p.note = None;
                p.resolved_at = None;
                self.db().save_proposal(&p)?;
                return Err(match err.code {
                    crate::error::ErrorCode::NotFound => AppError::not_found("They have left the team, so their role can't be extended. Nothing was changed."),
                    _ => err,
                });
            }
        };
        if let Some(stored) = p.extend.as_mut() {
            stored.applied = true;
        }
        self.db().save_proposal(&p)?;
        self.sink().proposal_updated(&p);
        self.sink().org_changed();
        self.enqueue_decision(&p, None)?;
        Ok(e)
    }

    /// Starts the steward's run that answers the Hire sheet's "What do you want done?": they look at who does what and
    /// propose one hire, with the way to extend someone's role beside it when someone already does something close.
    /// None when nobody is on the team yet, so the sheet shows the hire form.
    pub fn ask_hire(&self, want: &str) -> Result<Option<Run>> {
        let want = claude::one_line(want);
        if want.is_empty() {
            return Err(AppError::invalid("Say what you want done."));
        }
        if want.chars().count() > ASK_HIRE_CHARS {
            return Err(AppError::invalid(format!("Say it in at most {ASK_HIRE_CHARS} characters.")));
        }
        let Some(steward) = self.steward()? else { return Ok(None) };
        let ceo = ceo_of(&self.db())?;
        let instruction = ask_hire_instruction(&want, &ceo, &self.owns_names(&steward.id), &self.skill_names(&steward));
        self.run_now(&steward.id, Some(instruction)).map(Some)
    }

    /// Where the Hire sheet's question, asked as run `run_id`, stands now.
    pub fn hire_ask(&self, run_id: &str) -> Result<HireAsk> {
        let db = self.db();
        let run = db.run(run_id)?.ok_or_else(|| AppError::not_found("run not found"))?.run;
        let proposals = db.proposals(Some(&run.employee_id), None)?;
        Ok(hire_ask_outcome(&run, proposals))
    }

    /// Who looks after the company as a whole (`tidying::steward`). None when nobody is on the team.
    pub(super) fn steward(&self) -> Result<Option<Employee>> {
        Ok(super::tidying::steward(&self.db().employees()?).cloned())
    }

    pub fn decline_proposal(&self, proposal_id: &str, note: Option<String>) -> Result<HireProposal> {
        let p = self.claim_proposal(proposal_id, ProposalState::Declined, note)?;
        self.sink().proposal_updated(&p);
        self.enqueue_decision(&p, None)?;
        self.sink().org_changed();
        Ok(p)
    }

    /// The proposer's run that hears your decision. It resumes the work run the proposal came
    /// from, which still holds the context; a proposal made in an older build's chat gets a fresh session.
    fn enqueue_decision(&self, p: &HireProposal, hired: Option<&Employee>) -> Result<()> {
        let (run, session) = {
            let db = self.db();
            if db.employee(&p.employee_id)?.is_none() {
                return Ok(());
            }
            let ceo = ceo_of(&db)?;
            let d = &p.draft;
            let note = p.note.as_deref().map(|n| format!("\n\n{ceo}'s note:\n{n}"));
            let extended = p.extend.as_ref().filter(|x| x.applied);
            let prompt = match (hired, extended) {
                (_, Some(x)) if x.employee_id == p.employee_id => format!(
                    "{ceo} chose the other way in your hire proposal: you take on \"{}\", and nobody was hired.{}\n\nWhy you proposed it:\n{}\n\n\
It is under What you own from your next run. Finish with a short report on how you will cover it.",
                    x.after.name,
                    note.unwrap_or_default(),
                    p.reason
                ),
                (_, Some(x)) => {
                    let who = db.employee(&x.employee_id)?.map(|e| e.name).unwrap_or_else(|| "they".into());
                    format!(
                        "{ceo} chose the other way in your hire proposal: {who} takes on \"{}\", and nobody was hired.{}\n\nWhy you proposed it:\n{}\n\n\
{who} sees it under What you own from their next run. If they need context from you, hand it over with `ask_colleague` (kind task) and \
finish with a short report. Do not wait for their answer, which comes back to you as a new run.",
                        x.after.name,
                        note.unwrap_or_default(),
                        p.reason
                    )
                }
                (Some(e), None) => {
                    // None: the new hire reports to the proposer.
                    let manager = match e.manager_id.as_deref() {
                        Some(m) if m == p.employee_id => None,
                        Some(m) => Some(db.employee(m)?.map(|x| x.name).or(db.person(m)?.map(|x| x.name)).unwrap_or_else(|| "someone else".into())),
                        None => Some(ceo.clone()),
                    };
                    let changed = if e.name != d.name || e.title != d.title { format!(" (you proposed {}, {})", d.name, d.title) } else { String::new() };
                    let next = match &manager {
                        None => format!(
                            "{} reports to you. They start with only their role skill and know nothing of your work. Brief them now: \
`delegate` them a first task that gives them the context they need from you (what your area does, what you expect of them, \
where things live). Do not wait for their report: finish with a short report of what you handed over. Their report comes back \
to you as a new run when they are done.",
                            e.name
                        ),
                        Some(m) => format!(
                            "{} reports to {m}. If they need context from you, hand it over with `ask_colleague` (kind task) and finish with a \
short report; do not wait for their answer, which comes back to you as a new run.",
                            e.name
                        ),
                    };
                    format!(
                        "{ceo} approved your hire proposal: {} joined as {}{changed}.{}\n\nWhy you proposed it:\n{}\n\n{next}",
                        e.name,
                        e.title,
                        note.unwrap_or_default(),
                        p.reason
                    )
                }
                (None, None) => format!(
                    "{ceo} declined your proposal to hire {} as {}.{}\n\nWhy you proposed it:\n{}\n\nDo not propose this role again unless \
something changes. Adjust your plan for the gap, and say in a line or two how you will cover it.",
                    d.name,
                    d.title,
                    note.unwrap_or_else(|| " No reason given.".into()),
                    p.reason
                ),
            };
            let run = Run::new(&p.employee_id, RunKind::HireDecided { proposal_id: p.id.clone(), approved: hired.is_some() || extended.is_some() }, prompt, now());
            let (session, _) = Self::origin_session(&db, p.run_id.as_deref(), &run.id)?;
            (run, session)
        };
        self.enqueue(run, session)?;
        Ok(())
    }
}

/// The longest ask the Hire sheet takes: a few sentences.
pub const ASK_HIRE_CHARS: usize = 600;

/// Where a Hire sheet question stands, from its run and the proposals of whoever ran it. The proposal the run made
/// wins, even before the run ends. Pure.
fn hire_ask_outcome(run: &Run, proposals: Vec<HireProposal>) -> HireAsk {
    if let Some(proposal) = proposals.into_iter().find(|p| p.run_id.as_deref() == Some(run.id.as_str())) {
        return HireAsk::Proposed { proposal: Box::new(proposal) };
    }
    match run.state {
        RunState::Queued | RunState::Running => HireAsk::Working,
        RunState::Succeeded => HireAsk::Answered {
            line: run.summary.as_deref().and_then(|t| t.lines().rev().map(plain_line).find(|l| l.chars().any(char::is_alphanumeric))),
        },
        RunState::Failed | RunState::Cancelled | RunState::Lost => HireAsk::Failed,
    }
}

/// A line of markdown as plain words: without its heading, quote or list marks, emphasis or code marks, and each
/// `[words](link)` as its words. A mark counts only with a space after it, so "-5 refunds" keeps its minus, and
/// brackets that are not a link stay as they are. Pure.
fn plain_line(line: &str) -> String {
    let spaced = |r: &str| r.starts_with(char::is_whitespace);
    let mut rest = line.trim();
    loop {
        let hashes = rest.len() - rest.trim_start_matches('#').len();
        let next = if (1..=6).contains(&hashes) && spaced(&rest[hashes..]) {
            &rest[hashes..]
        } else if let Some(r) = rest.strip_prefix('>') {
            r
        } else if let Some(r) = rest.strip_prefix(['-', '*', '+']).filter(|r| spaced(r)) {
            r
        } else {
            break;
        };
        rest = next.trim_start();
    }
    let mut out = String::with_capacity(rest.len());
    while let Some(open) = rest.find('[') {
        out.push_str(&rest[..open]);
        let inside = &rest[open + 1..];
        let link = inside.split_once(']').filter(|(words, _)| !words.contains('[')).and_then(|(words, tail)| {
            let target = tail.strip_prefix('(')?;
            Some((words, &target[link_end(target)? + 1..]))
        });
        match link {
            Some((words, after)) => {
                out.push_str(words);
                rest = after;
            }
            None => {
                out.push('[');
                rest = inside;
            }
        }
    }
    out.push_str(rest);
    threads::unmark(&out).trim().to_string()
}

/// The byte index of the `)` that closes a link whose target starts `target`, past any brackets inside it, as in
/// `https://en.wikipedia.org/wiki/A_(b))`. None when it never closes. Pure.
fn link_end(target: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (i, c) in target.char_indices() {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => return Some(i),
            ')' => depth -= 1,
            _ => {}
        }
    }
    None
}

/// What the steward is told when you ask from the Hire sheet. `owns` are the sections of what they own themselves and
/// `skills` their skill names, since `colleagues` leaves them out and `extend` may name them. Pure.
fn ask_hire_instruction(want: &str, ceo: &str, owns: &[String], skills: &[String]) -> String {
    let list = |items: &[String]| if items.is_empty() { "none yet".to_string() } else { items.join(", ") };
    format!(
        "{ceo} asked from the Hire sheet: \"{want}\"\n\n\
Work out who should do this. `colleagues` lists everyone else and what they own. `extend` names one of them, or you by your own name. \
The sections of what you own are {}, and your skills are {}. \
When someone already covers it as their role reads now, propose nothing and finish with one line that says who covers it. \
Otherwise call `propose_hire` once, now, with the hire you would make. When someone already does something close, \
add `extend` with that person and what they would take on, and set its pick to the way you recommend. \
{ceo} sees your answer in the Hire sheet and picks one way there. \
Raise no cards and ask no colleague. Finish with one line on the way you picked and why.",
        list(owns),
        list(skills)
    )
}

/// What a run of an employee who still names someone who left is told.
fn left_instruction(name: &str, ceo: &str) -> String {
    format!(
        "{name} has left. Remove them from your skills and notes. If your what-you-own.md names them, write the change there: \
OmegaStar shows it to {ceo} to approve."
    )
}

/// The employee's skills, notes (top-level markdown in `workspace/`) or what they own name the person called `name`.
fn names_in_files(employee_dir: &Path, name: &str) -> bool {
    let skills = own_skills::snapshot(&own_skills::skills_dir(employee_dir));
    let notes = own_skills::notes_snapshot(&employee_dir.join("workspace"));
    let own = fs::read_to_string(employee_dir.join(own_skills::OWN_FILE)).unwrap_or_default();
    skills.values().chain(notes.values()).chain(std::iter::once(&own)).any(|text| mentions(text, name))
}

/// `text` names the person called `name`: their first name, which their full name starts with too, as a word of its
/// own with its capitals. Pure.
fn mentions(text: &str, name: &str) -> bool {
    let Some(first) = name.split_whitespace().next() else { return false };
    text.match_indices(first).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + first.len()..].chars().next();
        !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
    })
}

/// How far back an employee's status looks for their last report: an older one says little about how they are doing.
const REPORT_DAYS: i64 = 30;

/// A weekly review's number as a status line shows it: "Open tickets 12 (down 3)". Pure.
fn number(s: &Score) -> String {
    let (metric, value, change) = (s.metric.trim(), s.value.trim(), s.change.trim());
    if change.is_empty() { format!("{metric} {value}") } else { format!("{metric} {value} ({change})") }
}

/// The first line of a report that has words in it, without markdown marks, short enough for a status line. Pure.
fn headline(report: &str) -> Option<String> {
    let marks: &[char] = &['#', '>', '-', '*', '|', ' '];
    report
        .lines()
        .map(|l| threads::unmark(l.trim().trim_start_matches(marks)))
        .find(|l| l.chars().any(char::is_alphanumeric))
        .map(|l| claude::clip(&l, 160))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{self, acme, employee_named, open_office, saved_run, task, temp_dir};

    #[test]
    fn presence_lists_live_work_running_first_then_oldest_first() {
        let dir = temp_dir("presence");
        let db = Store::open(&dir.join("office.db")).unwrap();
        let ada = employee_named("Ada");
        let bo = employee_named("Bo");
        db.save_employee(&ada).unwrap();
        db.save_employee(&bo).unwrap();

        let task = task("Draft the plan");
        let queued_old = saved_run(&db, &ada, RunKind::Manual, "go", RunState::Queued, 30, None);
        let running_new = saved_run(&db, &ada, RunKind::Manual, "go", RunState::Running, 5, None);
        let running_old = saved_run(&db, &ada, task, "go", RunState::Running, 20, None);
        let queued_new = saved_run(&db, &ada, RunKind::Manual, "go", RunState::Queued, 1, None);
        saved_run(&db, &ada, RunKind::Manual, "go", RunState::Succeeded, 60, None);
        saved_run(&db, &bo, RunKind::Manual, "go", RunState::Succeeded, 10, None);

        let v = Office::presence(&db, &ada, now(), &AppSettings::default()).unwrap();
        let ids: Vec<&str> = v.live.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, [&running_old.id, &running_new.id, &queued_old.id, &queued_new.id]);
        assert_eq!((v.presence, v.working), (Presence::Working, 2));

        let idle = Office::presence(&db, &bo, now(), &AppSettings::default()).unwrap();
        assert!(idle.live.is_empty());
        assert_eq!(idle.presence, Presence::Idle);
        saved_run(&db, &bo, RunKind::Manual, "go", RunState::Queued, 1, None);
        assert_eq!(Office::presence(&db, &bo, now(), &AppSettings::default()).unwrap().presence, Presence::Queued);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_name_counts_as_a_word_of_its_own_with_its_capitals() {
        for (text, named) in [
            ("Ask Sam before a launch.", true),
            ("Sam Lee signs off posts.", true),
            ("(Sam's list)", true),
            ("Samples go to Samantha.", false),
            ("ask sam first", false),
            ("BigSam", false),
            ("", false),
        ] {
            assert_eq!(mentions(text, "Sam Lee"), named, "{text}");
        }
        assert!(!mentions("Ask Sam.", " "), "no name, no mention");
    }

    #[tokio::test]
    async fn someone_who_leaves_is_cleaned_out_of_whoever_still_names_them() {
        let dir = temp_dir("left");
        let (ada, bo, cy, dee) = (employee_named("Ada"), employee_named("Bo"), employee_named("Cy"), employee_named("Dee"));
        let sam = Person { name: "Sam Lee".into(), title: "Designer".into(), ..fixtures::person() };
        {
            let db = Store::open(&dir.join("office.db")).unwrap();
            db.set_company(&acme()).unwrap();
            for e in [&ada, &bo, &cy, &dee] {
                db.save_employee(e).unwrap();
            }
            db.save_person(&sam).unwrap();
            // Held, so the runs it starts wait.
            db.set_held_until(Some(now() + chrono::Duration::days(1))).unwrap();
        }
        let office = open_office(&dir).await;
        let write = |e: &Employee, file: &str, text: &str| {
            let path = office.employee_dir(&e.id).join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        write(&ada, "skills/ada-launch/SKILL.md", "Sam signs off every launch.\n");
        write(&bo, "workspace/logo.md", "Waiting on Sam Lee for the new logo.\n");
        write(&cy, own_skills::OWN_FILE, "Spend over 100 goes to Sam first.\n");
        write(&dee, "skills/dee-ops/SKILL.md", "Samples go to the shared drive.\n");

        office.remove_person(&sam.id).unwrap();
        let told = left_instruction("Sam Lee", "Pat");
        assert_eq!(told, "Sam Lee has left. Remove them from your skills and notes. If your what-you-own.md names them, write the change there: OmegaStar shows it to Pat to approve.");
        let cleanup = |e: &Employee| office.db().active_runs_of(&e.id).unwrap().into_iter().map(|r| (r.kind, r.prompt)).collect::<Vec<_>>();
        for e in [&ada, &bo, &cy] {
            assert_eq!(cleanup(e), vec![(RunKind::Manual, told.clone())], "{}", e.name);
        }
        assert!(cleanup(&dee).is_empty());
        assert!(office.org().unwrap().people.is_empty());
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn asking_from_the_hire_sheet_starts_a_run_of_whoever_reports_to_you_longest() {
        let dir = temp_dir("ask-hire");
        {
            let db = Store::open(&dir.join("office.db")).unwrap();
            db.set_company(&acme()).unwrap();
            db.set_held_until(Some(now() + chrono::Duration::days(1))).unwrap();
        }
        let office = open_office(&dir).await;
        assert_eq!(office.ask_hire("Send invoices.").unwrap(), None, "nobody to ask yet, so the sheet shows the form");
        let bo = employee_named("Bo");
        let juniper = Employee { hired_at: bo.hired_at + chrono::Duration::seconds(1), ..employee_named("Juniper") };
        let bo = Employee { manager_id: Some(juniper.id.clone()), ..bo };
        office.db().save_employee(&bo).unwrap();
        office.db().save_employee(&juniper).unwrap();
        fs::create_dir_all(office.skills_dir(&juniper.id).join("remboursements-été")).unwrap();
        fs::write(office.employee_dir(&juniper.id).join(own_skills::OWN_FILE), "# What Juniper owns\n\n## Facturation été\n\nInvoices out.\n").unwrap();
        assert_eq!(office.ask_hire("  ").unwrap_err().message, "Say what you want done.");
        assert!(office.ask_hire(&"é".repeat(ASK_HIRE_CHARS + 1)).is_err());

        let run = office.ask_hire("Answer billing questions\nwithin a day, même le weekend.").unwrap().unwrap();
        assert_eq!((run.employee_id.as_str(), &run.kind), (juniper.id.as_str(), &RunKind::Manual), "Bo was hired first but reports to Juniper");
        let owns = ["Facturation été".to_string()];
        assert_eq!(run.prompt, ask_hire_instruction("Answer billing questions within a day, même le weekend.", "Pat", &owns, &["remboursements-été".into()]));
        assert!(run.prompt.starts_with("Pat asked from the Hire sheet: \"Answer billing questions within a day, même le weekend.\"\n\nWork out who should do this."), "{}", run.prompt);
        assert!(run.prompt.contains("call `propose_hire` once, now") && run.prompt.contains("add `extend`"));
        assert!(run.prompt.contains("propose nothing and finish with one line that says who covers it"));
        // `colleagues` leaves the steward out, so the prompt names their own sections and skills for an extend that names them.
        assert!(run.prompt.contains("`colleagues` lists everyone else and what they own. `extend` names one of them, or you by your own name."), "{}", run.prompt);
        assert!(run.prompt.contains("The sections of what you own are Facturation été, and your skills are remboursements-été."), "{}", run.prompt);
        assert!(ask_hire_instruction("Refunds.", "Pat", &[], &[]).contains("The sections of what you own are none yet, and your skills are none yet."));
        assert!(!run.prompt.contains("`team`") && !run.prompt.contains("room"), "team lists only the steward's own reports: {}", run.prompt);
        assert_eq!(office.hire_ask(&run.id).unwrap(), HireAsk::Working, "held, so still waiting");
        // A run that ends at once (no Claude Code, a spawn error) can end before the sheet listens: asked then, it says failed.
        let mut ended = office.db().run(&run.id).unwrap().unwrap().run;
        (ended.state, ended.ended_at) = (RunState::Failed, Some(now()));
        office.db().save_run(&ended).unwrap();
        assert_eq!(office.hire_ask(&run.id).unwrap(), HireAsk::Failed);
        assert_eq!(office.hire_ask("nope").unwrap_err().message, "run not found");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_answered_line_drops_markdown_marks_but_keeps_words_that_only_look_like_them() {
        for (raw, plain) in [
            ("## Mae covers it", "Mae covers it"),
            ("> - **Mae** covers it", "Mae covers it"),
            ("+ Ines, in [Invoices](https://example.com/a) and [Facturation](https://example.com/b)", "Ines, in Invoices and Facturation"),
            ("[a] then [b](https://example.com/u)", "[a] then b"),
            ("See [Mae] for [Refunds (été)](https://example.com/r)", "See [Mae] for Refunds (été)"),
            ("[half open", "[half open"),
            ("See [Ines](https://en.wikipedia.org/wiki/A_(b)) about it", "See Ines about it"),
            ("[Été](https://example.com/été_(2026)) then [Mae](u)", "Été then Mae"),
            ("-5 refunds a week, so Mae keeps them", "-5 refunds a week, so Mae keeps them"),
            ("#3 on her list", "#3 on her list"),
            ("*Mae* reads mcp__notes__read and help_centre", "Mae reads mcp__notes__read and help_centre"),
            ("Théo répond déjà à l'équipe_été", "Théo répond déjà à l'équipe_été"),
        ] {
            assert_eq!(plain_line(raw), plain, "{raw}");
        }
    }

    #[test]
    fn a_hire_sheet_question_is_answered_by_its_proposal_or_its_last_line_and_fails_only_when_the_run_did() {
        let juniper = employee_named("Juniper");
        let run = |state: RunState, summary: Option<&str>| Run { state, summary: summary.map(String::from), ..Run::new(&juniper.id, RunKind::Manual, "Who?".into(), now()) };
        let proposal = |from: &Run, state: ProposalState| HireProposal {
            id: "p1".into(), employee_id: juniper.id.clone(), run_id: Some(from.id.clone()), reason: "Gap.".into(), draft: employee_named("Cy").draft(),
            missing_skills: vec![], state, note: None, hired_id: None, created_at: now(), resolved_at: None, extend: None,
        };

        // No proposal: a run that ended well answers with its last line, one that errored or was stopped fails.
        let covered = run(RunState::Succeeded, Some("Checked the team.\n\nMae already answers billing questions, so nobody new is needed.\n\n"));
        assert_eq!(hire_ask_outcome(&covered, vec![]), HireAsk::Answered { line: Some("Mae already answers billing questions, so nobody new is needed.".into()) });
        assert_eq!(hire_ask_outcome(&run(RunState::Succeeded, None), vec![]), HireAsk::Answered { line: None });
        let marked = run(RunState::Succeeded, Some("Checked.\n\n- **Mae** already covers `billing` in [Facturation à l'étranger](https://example.com/duty), so nobody new is needed.\n"));
        assert_eq!(
            hire_ask_outcome(&marked, vec![]),
            HireAsk::Answered { line: Some("Mae already covers billing in Facturation à l'étranger, so nobody new is needed.".into()) },
            "plain words, as the sheet shows them"
        );
        // A rule under the answer is no line of its own.
        assert_eq!(hire_ask_outcome(&run(RunState::Succeeded, Some("Ines covers it.\n\n---\n")), vec![]), HireAsk::Answered { line: Some("Ines covers it.".into()) });
        for state in [RunState::Failed, RunState::Cancelled, RunState::Lost] {
            assert_eq!(hire_ask_outcome(&run(state, None), vec![]), HireAsk::Failed, "{state:?}");
        }
        for state in [RunState::Queued, RunState::Running] {
            assert_eq!(hire_ask_outcome(&run(state, None), vec![]), HireAsk::Working, "{state:?}");
        }

        // The run's proposal wins, while it still runs and after it fails, and once it is answered in the Inbox.
        let running = run(RunState::Running, None);
        let other = run(RunState::Running, None);
        let mine = proposal(&running, ProposalState::Open);
        assert_eq!(hire_ask_outcome(&running, vec![proposal(&other, ProposalState::Open), mine.clone()]), HireAsk::Proposed { proposal: Box::new(mine) });
        let failed = run(RunState::Failed, None);
        let left = proposal(&failed, ProposalState::Open);
        assert_eq!(hire_ask_outcome(&failed, vec![left.clone()]), HireAsk::Proposed { proposal: Box::new(left) });
        let answered = proposal(&covered, ProposalState::Approved);
        assert_eq!(hire_ask_outcome(&covered, vec![answered.clone()]), HireAsk::Proposed { proposal: Box::new(answered) });
        let shown = serde_json::to_value(HireAsk::Answered { line: Some("Mae covers it.".into()) }).unwrap();
        assert_eq!(shown, serde_json::json!({ "at": "answered", "line": "Mae covers it." }));
    }

    #[tokio::test]
    async fn a_hire_decision_resumes_the_started_work_session_it_was_proposed_in_and_starts_fresh_otherwise() {
        let dir = temp_dir("decision");
        let ada = employee_named("Ada");
        let (started, unstarted, chat) = {
            let db = Store::open(&dir.join("office.db")).unwrap();
            db.save_employee(&ada).unwrap();
            db.set_held_until(Some(now() + chrono::Duration::days(1))).unwrap();
            let started = saved_run(&db, &ada, RunKind::Manual, "go", RunState::Succeeded, 30, None);
            db.mark_inited(&started.id, Harness::Claude).unwrap();
            let unstarted = saved_run(&db, &ada, RunKind::Manual, "go", RunState::Failed, 20, None);
            let mut chat = Run::new(&ada.id, RunKind::Chat, "Find us a designer.".into(), now() - chrono::Duration::minutes(10));
            chat.state = RunState::Succeeded;
            chat.ended_at = Some(chat.created_at);
            assert!(db.insert_run(&chat, &ada.chat_session).unwrap());
            db.mark_inited(&chat.id, Harness::Claude).unwrap();
            (started, unstarted, chat)
        };
        let office = open_office(&dir).await;
        let decided = |from: Option<&Run>| {
            let p = HireProposal {
                id: uuid::Uuid::new_v4().to_string(),
                employee_id: ada.id.clone(),
                run_id: from.map(|r| r.id.clone()),
                reason: "Design work piles up.".into(),
                draft: employee_named("Cy").draft(),
                missing_skills: vec![],
                state: ProposalState::Open,
                note: None,
                hired_id: None,
                created_at: now(),
                resolved_at: None,
                extend: None,
            };
            office.db().save_proposal(&p).unwrap();
            office.decline_proposal(&p.id, None).unwrap();
            let db = office.db();
            let told = db.active_runs_of(&ada.id).unwrap().into_iter().find(|r| matches!(&r.kind, RunKind::HireDecided { proposal_id, .. } if *proposal_id == p.id)).unwrap();
            let session = db.run(&told.id).unwrap().unwrap().session;
            (told.id, session)
        };
        let (_, session) = decided(Some(&started));
        assert_eq!(session, started.id, "a started work session carries on");
        for from in [Some(&unstarted), Some(&chat), None] {
            let (id, session) = decided(from);
            assert_eq!(session, id, "starts fresh: {:?}", from.map(|r| &r.kind));
        }
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_status_says_their_number_their_last_report_and_what_is_next() {
        let dir = temp_dir("status");
        let db = Store::open(&dir.join("office.db")).unwrap();
        let ada = employee_named("Ada");
        db.save_employee(&ada).unwrap();
        use chrono::TimeZone;
        // On the office's clock (UTC until set), away from Monday's weekly review. 4 November 2026 is a Wednesday.
        let t = Utc.with_ymd_and_hms(2026, 11, 4, 10, 15, 0).unwrap();
        assert_eq!(Office::presence(&db, &ada, t, &AppSettings::default()).unwrap().status, EmployeeStatus::default());

        let schedule = |id: &str, label: &str, cron: &str, review: bool| Schedule {
            id: id.into(),
            employee_id: ada.id.clone(),
            label: label.into(),
            cron: cron.into(),
            instruction: "Go.".into(),
            enabled: true,
            created_at: None,
            misfire: Misfire::CatchUp,
            quiet: !review,
            model: None,
            effort: None,
            review,
            active_hours: false,
            condition: None,
            set_by_manager: false,
            unattended: false,
            office: false,
            next_fire: None,
            condition_log: None,
        };
        db.save_schedule(&schedule("r1", "Weekly review", "30 7 * * 1", true), t).unwrap();
        db.save_schedule(&schedule("s1", "Inbox sweep", "0 * * * *", false), t).unwrap();
        let day = chrono::Duration::days(1);
        let kind = RunKind::Scheduled { schedule_id: "r1".into(), slot: t - day, label: "Weekly review".into(), quiet: false, model: None, effort: None, review: true, office: false };
        let mut review = Run::new(&ada.id, kind, "go".into(), t - day);
        (review.state, review.ended_at) = (RunState::Succeeded, Some(t - day));
        review.score = Some(Score { metric: "Signups".into(), value: "42".into(), change: "+3".into(), ..Default::default() });
        assert!(db.insert_run(&review, &review.id).unwrap());
        let mut report = Run::new(&ada.id, RunKind::Manual, "go".into(), t - chrono::Duration::hours(2));
        (report.state, report.ended_at) = (RunState::Succeeded, Some(t - chrono::Duration::hours(1)));
        report.summary = Some("\n**Paused** both `campaigns`.\n- More below.".into());
        assert!(db.insert_run(&report, &report.id).unwrap());

        let v = Office::presence(&db, &ada, t, &AppSettings::default()).unwrap();
        let hour = schedules::next_slot(&schedule("s1", "Inbox sweep", "0 * * * *", false), &BusinessHours::default(), t, &Utc).unwrap();
        assert_eq!(v.status.number.as_deref(), Some("Signups 42 (+3)"));
        assert_eq!(v.status.score.as_ref().map(|s| (s.metric.as_str(), s.value.as_str(), s.change.as_str())), Some(("Signups", "42", "+3")));
        assert_eq!(v.status.last_report, Some(Dated { text: "Paused both campaigns.".into(), at: t - chrono::Duration::hours(1) }));
        assert_eq!((v.next_fire, v.status.next), (Some(hour), Some(Dated { text: "Inbox sweep".into(), at: hour })), "the next whole hour");

        let due = t - chrono::Duration::hours(1);
        let c = Check { id: "c1".into(), employee_id: ada.id.clone(), what: "Did the\nfix hold?".into(), how: "Rerun it".into(), due_at: due, state: CheckState::Open, created_at: due - day, run_id: None, closed_at: None, result: None, pr: None, wait: None, work: None };
        db.save_check(&c).unwrap();
        assert_eq!(Office::presence(&db, &ada, t, &AppSettings::default()).unwrap().status.next, Some(Dated { text: "Check: Did the fix hold?".into(), at: due }), "a check due sooner");
        let chase = due - chrono::Duration::hours(1);
        let w = Check { id: "w1".into(), what: "Reply from Northwind".into(), due_at: chase, wait: Some(Wait::default()), ..c.clone() };
        db.save_check(&w).unwrap();
        let v = Office::presence(&db, &ada, t, &AppSettings::default()).unwrap();
        assert_eq!(v.status.next, Some(Dated { text: "Waiting for: Reply from Northwind".into(), at: chase }), "a wait at its chase date");
        assert_eq!(v.next_fire, Some(hour), "which is no routine's slot");
        for past in [&c, &w] {
            let kind = RunKind::Scheduled { schedule_id: format!("{CHECK_PREFIX}{}", past.id), slot: past.due_at, label: "Check".into(), quiet: true, model: None, effort: None, review: false, office: false };
            let run = Run::new(&ada.id, kind, "Look".into(), t);
            assert!(db.insert_run(&run, &run.id).unwrap());
        }
        let v = Office::presence(&db, &ada, t, &AppSettings::default()).unwrap();
        assert_eq!(v.status.next, Some(Dated { text: "Inbox sweep".into(), at: hour }), "a check left open after its run is not coming up");

        let paused = Office::presence(&db, &ada, t, &AppSettings { paused: true, ..Default::default() }).unwrap();
        assert_eq!((paused.next_fire, paused.status.next), (None, None), "nothing runs while schedules are paused");
        assert_eq!(paused.status.number.as_deref(), Some("Signups 42 (+3)"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_status_line_reads_as_plain_text() {
        let score = Score { metric: " Open tickets ".into(), value: "12".into(), change: " ".into(), note: "Down from 15.".into(), ..Default::default() };
        assert_eq!(number(&score), "Open tickets 12");
        assert_eq!(headline("# Weekly report\nAll quiet."), Some("Weekly report".into()));
        assert_eq!(headline("```\n---\n| **Spend** | 40 |"), Some("Spend | 40 |".into()));
        assert_eq!(headline("  \n---\n"), None);
        assert_eq!(headline(&"word ".repeat(60)).map(|l| l.chars().count()), Some(162), "clipped at a word, with an ellipsis");
    }
}
