//! The office tools employees call over MCP (dispatched from `mcp.rs`).

use super::*;
use super::handoffs::{day_start, TASKS_PER_DAY};
use crate::cards;

/// How many cards one run may have waiting on you.
const CARDS_PER_RUN: usize = 5;
/// The longest name `name_thread` gives a thread.
const TITLE_CHARS: usize = 60;
/// A card raised within this long after its employee closed one about the same thing is an edit: no new notification.
const QUIET_AFTER_CLOSE: chrono::Duration = chrono::Duration::minutes(15);
/// A card raised in a conversation you sent a message in within this long shows there, with no notification.
const LIVE: chrono::Duration = chrono::Duration::minutes(15);
/// Why a supervised employee's routine cannot have a condition: OmegaStar would run a command their own runs could not.
const CONDITION_NEEDS_AUTONOMY: &str = "Only an autonomous employee's routine can have a condition: OmegaStar runs it without asking. Run the command as the routine's first step instead.";
/// Why a routine a manager sets for a report cannot have a condition: OmegaStar would run the command as the report.
const FOR_NO_CONDITION: &str = "A routine you set for a report cannot have a condition: OmegaStar would run the command as them. Make the check the routine's first step instead.";
/// How far ahead the unattended limit on a report's routines looks for a day with too many runs, at least.
const ROUTINE_HORIZON_DAYS: i64 = 366;

/// The names of `e`'s responsibilities, as `team` and `colleagues` list them: who owns what.
fn duty_names(e: &Employee) -> Vec<&str> {
    e.responsibilities.iter().map(|r| r.name.as_str()).collect()
}

impl Office {
    /// The live run a token belongs to, and its employee.
    pub fn caller(&self, token: &str) -> Option<(String, Employee)> {
        let run_id = lock(&self.0.active).iter().find(|(_, a)| a.token == token).map(|(id, _)| id.clone())?;
        let db = self.db();
        let run = db.run(&run_id).ok()??.run;
        let e = db.employee(&run.employee_id).ok()??;
        Some((run_id, e))
    }

    /// The caller's direct reports, with what they own, whether they are free, what they did last and how many tasks
    /// the caller handed them today.
    pub fn team(&self, caller: &Employee) -> Result<Value> {
        let db = self.db();
        let now = now();
        let today = day_start(now, &office_zone(&db)?);
        let reports: Vec<Value> = db
            .employees()?
            .iter()
            .filter(|e| e.reports_to(&caller.id))
            .map(|e| {
                let v = Self::presence(&db, e, now, false)?;
                Ok(json!({
                    "id": e.id, "name": e.name, "slug": e.slug, "title": e.title, "objective": e.objective,
                    "presence": v.presence,
                    "responsibilities": duty_names(e),
                    "lastSummary": v.last_run.and_then(|r| r.summary),
                    "tasksToday": db.delegated_since(&caller.id, &e.id, today)?,
                }))
            })
            .collect::<Result<_>>()?;
        Ok(json!({ "reports": reports, "tasksPerDay": TASKS_PER_DAY }))
    }

    /// Every other agent, with what they are for, the responsibilities they own, who they report to and whether they are free.
    pub fn colleagues(&self, caller: &Employee) -> Result<Value> {
        let db = self.db();
        let now = now();
        let employees = db.employees()?;
        let people = db.people()?;
        let manager_name = |id: &Option<String>| {
            id.as_ref().and_then(|m| {
                employees.iter().find(|x| &x.id == m).map(|x| x.name.clone()).or_else(|| people.iter().find(|p| &p.id == m).map(|p| p.name.clone()))
            })
        };
        let list: Vec<Value> = employees
            .iter()
            .filter(|e| e.id != caller.id)
            .map(|e| {
                let v = Self::presence(&db, e, now, false)?;
                Ok(json!({
                    "id": e.id, "name": e.name, "slug": e.slug, "title": e.title,
                    "objective": e.objective, "description": e.description,
                    "reportsTo": manager_name(&e.manager_id),
                    "responsibilities": duty_names(e),
                    "presence": v.presence,
                }))
            })
            .collect::<Result<_>>()?;
        Ok(json!({ "colleagues": list }))
    }

    pub fn people_list(&self) -> Result<Value> {
        let people: Vec<Value> = self
            .db()
            .people()?
            .iter()
            .map(|p| {
                json!({
                    "id": p.id, "name": p.name, "title": p.title, "description": p.description,
                    "strengths": p.strengths, "responsibilities": p.responsibilities,
                    "channels": p.channels, "notes": p.notes,
                })
            })
            .collect();
        Ok(json!({ "people": people }))
    }

    pub fn request_tool(&self, caller_run: &str, caller: &Employee, args: &Value) -> Result<Value> {
        let (req, person) = self.create_request(caller_run, caller, args)?;
        let channel = req.channel_id.as_ref().and_then(|c| person.channels.iter().find(|x| &x.id == c));
        let relay = ceo_of(&self.db())?;
        let then = "then call `sent` with the request id, the tool you sent it with and exactly what that tool returned";
        let hint = match channel {
            Some(c) => format!(
                "Recorded. Now deliver it: {}. Use a connector or skill you have for that channel, {then}. If you cannot reach it, say so in your report and {relay} will relay it from OmegaStar.",
                claude::channel_line(c)
            ),
            None => format!("Recorded without a channel. Deliver it through whichever of their channels fits the ask if you can reach one, {then}; otherwise say so in your report and {relay} will relay it from OmegaStar."),
        };
        Ok(json!({
            "request": req,
            "person": { "id": person.id, "name": person.name, "title": person.title, "channels": person.channels, "notes": person.notes },
            "channel": channel,
            "hint": hint,
        }))
    }

    pub fn my_requests(&self, caller: &Employee) -> Result<Value> {
        let settings = self.settings()?;
        let mut reqs = self.db().requests(&RequestFilter { employee_id: Some(caller.id.clone()), ..Default::default() })?;
        reqs.truncate(50);
        for r in &mut reqs {
            Self::present_with(&settings, r);
        }
        Ok(json!({ "requests": reqs }))
    }

    /// Records that the caller delivered one of its requests, from what the send tool returned.
    pub fn sent_tool(&self, caller_run: &str, caller: &Employee, args: &Value) -> Result<Value> {
        let text = |k: &str| args.get(k).and_then(|v| v.as_str()).map(str::trim).unwrap_or("").to_string();
        let (id, tool) = (text("requestId"), text("tool"));
        let result = match args.get("result") {
            Some(Value::String(s)) => s.clone(),
            Some(v) if !v.is_null() => v.to_string(),
            _ => String::new(),
        };
        if id.is_empty() || tool.is_empty() {
            return Err(AppError::invalid("requestId and tool are required: the request you sent and the tool you sent it with"));
        }
        if result.trim().is_empty() {
            return Err(AppError::invalid("result is required: exactly what the send tool returned"));
        }
        let (r, person, lane) = {
            let db = self.db();
            let mut r = match db.request(&id)? {
                Some(r) if r.employee_id == caller.id => r,
                _ => return Err(AppError::not_found(format!("'{id}' is not one of your requests. Call my_requests() for the list."))),
            };
            if r.state == RequestState::Cancelled {
                return Err(AppError::invalid("that request was cancelled, so there is nothing to watch"));
            }
            if r.delivery.is_some() {
                return Err(AppError::conflict("that request is already recorded as sent"));
            }
            r.delivery = Some(Delivery::new(watch::parse_sent(&tool, &result, now()), DeliverySource::Employee, r.kind));
            db.save_request(&r)?;
            let person = Self::person_name(&db, &r.person_id)?;
            (r, person, db.run(caller_run)?.map(|x| x.run.kind.lane()))
        };
        self.announce(&r);
        let back = if lane == Some(Lane::Work) { "starts a follow-up run that resumes this session" } else { "starts a follow-up run for you" };
        let note = match &r.delivery {
            Some(Delivery { watch: None, .. }) => "Recorded as sent. An FYI needs no reply, so nothing watches it.".to_string(),
            _ if !r.state.is_open() => "Recorded as sent.".to_string(),
            Some(Delivery { locator: Locator::TeamsChat { server: Some(_), .. }, .. }) => format!(
                "OmegaStar now watches that Teams chat for {person}'s reply, nudges them once when it is due, and {back} when they reply. Do not watch for it yourself."
            ),
            _ => format!("OmegaStar now checks for {person}'s reply in business hours, nudges them once when it is due, and {back} when they reply. Do not watch for it yourself."),
        };
        Ok(json!({ "request": self.present(r), "note": note }))
    }

    /// What a reply check or a nudge found about its own request, recorded once per run. A reply
    /// resolves the request as recorded by nobody, so the employee's one follow-up run starts. On a
    /// Teams chat, a finding that keeps watching leaves the native reader's cursor where it was: the
    /// run may have missed a message, so the reader still judges everything after the cursor.
    pub fn check_result_tool(&self, caller_run: &str, args: &Value) -> Result<Value> {
        let text = |k: &str| args.get(k).and_then(|v| v.as_str()).map(str::trim).unwrap_or("").to_string();
        let id = text("requestId");
        let verdict: Verdict = serde_json::from_value(json!(text("verdict")))
            .map_err(|_| AppError::invalid("verdict must be answered, done, askedBack, acknowledged or noReply"))?;
        let kind = self.run(caller_run)?.kind;
        let nudging = matches!(kind, RunKind::Nudge { .. });
        if !matches!(&kind, RunKind::ReplyCheck { request_id, .. } | RunKind::Nudge { request_id, .. } if *request_id == id) {
            return Err(AppError::invalid("check_result is only for a reply check or a nudge that OmegaStar started, about its own request"));
        }
        {
            let mut active = lock(&self.0.active);
            let a = active.get_mut(caller_run).ok_or_else(|| AppError::invalid("this run has ended"))?;
            if a.verdict {
                return Err(AppError::conflict("you already recorded what you found in this run"));
            }
            a.verdict = true;
        }
        let at = now();
        let (words, note) = (text("response"), text("note"));
        let (applied, r) = {
            let db = self.db();
            let mut r = db.request(&id)?.ok_or_else(|| AppError::not_found("request not found"))?;
            let said = if !words.is_empty() { words.clone() } else if !note.is_empty() { note.clone() } else { text("verdict") };
            let heard = Heard { at, from: Self::person_name(&db, &r.person_id)?, text: said.clone(), verdict, note };
            let chat = matches!(r.delivery, Some(Delivery { locator: Locator::TeamsChat { .. }, .. }));
            let seen = watch_of(&mut r).and_then(|w| w.seen.clone());
            let applied = watch::apply_verdict(&mut r, &Seen { id: caller_run.to_string(), at }, heard, &said);
            if chat && applied == Applied::Kept {
                if let Some(w) = watch_of(&mut r) {
                    w.seen = seen;
                }
            }
            if applied != Applied::Stale {
                db.save_request(&r)?;
            }
            (applied, r)
        };
        let next = match (&applied, verdict) {
            (Applied::Stale, _) => "Nothing changed: the request was already answered or is no longer watched. Send nothing; end now with one line.",
            (Applied::Kept, Verdict::NoReply) if nudging => "Recorded: no reply yet. Send the reminder now, as your instructions say.",
            (Applied::Kept, _) if nudging => "Recorded. Send nothing; end now with one line.",
            (Applied::Kept, _) => "Recorded. OmegaStar keeps watching. End now with one line.",
            (Applied::Resolve { .. }, _) => "Recorded. A follow-up run carries on with their reply. Send nothing; end now with one line.",
        };
        if applied != Applied::Stale {
            self.announce(&r);
        }
        if let Applied::Resolve { state, response } = applied {
            self.resolve_request(&id, state, Some(response), None)?;
        }
        Ok(json!({ "recorded": verdict, "note": next }))
    }

    /// `update_request` from an employee's run. A reply check or a nudge records with `check_result`
    /// instead: recording as the requester would start no follow-up run.
    pub fn update_request_tool(&self, caller_run: &str, caller: &Employee, args: &Value) -> Result<Value> {
        if matches!(self.run(caller_run)?.kind, RunKind::ReplyCheck { .. } | RunKind::Nudge { .. }) {
            return Err(AppError::invalid("in a reply check or a nudge, record what you found with check_result"));
        }
        let text = |k: &str| args.get(k).and_then(|v| v.as_str()).unwrap_or("");
        let response = args.get("response").and_then(|v| v.as_str()).map(String::from);
        let r = self.resolve_request(text("id"), RequestState::parse(text("state"))?, response, Some(&caller.id))?;
        Ok(json!({ "request": self.present(r) }))
    }

    /// The schedule `id` when `caller` may change or remove it: their own routine, unless their manager set it,
    /// or one they set for a direct report. Anyone else's is refused, saying whose call it is when the caller
    /// can see it.
    fn own_schedule(&self, caller: &Employee, id: &str) -> Result<Schedule> {
        let db = self.db();
        let not_yours = || AppError::not_found(format!("'{id}' is not one of your schedules. Call schedules() for the list."));
        let Some((s, _)) = db.schedule(id)? else { return Err(not_yours()) };
        match routine_setter(&db, &s)? {
            Some(m) if m.id == caller.id => Ok(s),
            Some(m) if s.employee_id == caller.id => {
                let m = m.name;
                Err(AppError::invalid(format!("{m} set '{}' for you, so only {m} can change or remove it: ask {m}.", s.label)))
            }
            None if s.employee_id == caller.id => Ok(s),
            None => match db.employee(&s.employee_id)? {
                Some(owner) if owner.reports_to(&caller.id) => {
                    let o = owner.name;
                    Err(AppError::invalid(format!("'{}' is {o}'s own routine, so only {o} can change or remove it: hand {o} a task if it should change.", s.label)))
                }
                _ => Err(not_yours()),
            },
            Some(_) => Err(not_yours()),
        }
    }

    /// The caller's schedules, each a manager set marked with that manager's name (`setBy`), then every routine
    /// of each direct report (`yourReports`), marked with whether the caller set it (`setByYou`).
    pub fn my_schedules(&self, caller: &Employee) -> Result<Value> {
        let tz = self.settings()?.zone();
        let shown = |s: Schedule, setter: Option<Employee>| -> Result<Value> {
            let mut v = super::schedules::for_agent(&s, &tz)?;
            if let Some(o) = v.as_object_mut() {
                o.remove("setByManager");
                o.remove("unattended");
                if let Some(m) = setter {
                    o.insert("setBy".into(), m.name.into());
                }
            }
            Ok(v)
        };
        let mut mine = vec![];
        for s in self.schedules(&caller.id)? {
            let setter = routine_setter(&self.db(), &s)?;
            mine.push(shown(s, setter)?);
        }
        let reports: Vec<Employee> = self.db().employees()?.into_iter().filter(|e| e.reports_to(&caller.id)).collect();
        let mut theirs = vec![];
        for r in &reports {
            for s in self.schedules(&r.id)? {
                let by_you = s.set_by_manager;
                let mut v = shown(s, None)?;
                v["for"] = r.name.clone().into();
                v["setByYou"] = by_you.into();
                theirs.push(v);
            }
        }
        Ok(json!({
            "schedules": mine,
            "yourReports": theirs,
            "officeTime": now().with_timezone(&tz).format("%Y-%m-%d %-I:%M %P").to_string(),
            "timeZone": tz.name(),
        }))
    }

    /// Creates a schedule, or with `id` changes only the fields given. With `for`, the routine is set on one of the
    /// caller's direct reports, runs as them and stays the caller's to change. Set or changed with nobody watching,
    /// such a routine keeps the report's manager-set routines to `TASKS_PER_DAY` runs on any day together, and
    /// raises a news card on the calling run; a card that cannot be raised puts the routine back as it was. A
    /// manager's routine its employee may change (they have no agent for a manager) becomes theirs once changed.
    pub fn schedule_tool(&self, caller_run: &str, caller: &Employee, args: &Value) -> Result<Value> {
        let text = |k: &str| args.get(k).and_then(|v| v.as_str());
        let flag = |k: &str| args.get(k).and_then(|v| v.as_bool());
        let id = text("id").filter(|s| !s.trim().is_empty());
        let target = match text("for").map(str::trim).filter(|s| !s.is_empty()) {
            Some(to) => {
                let reports: Vec<Employee> = self.db().employees()?.into_iter().filter(|e| e.reports_to(&caller.id)).collect();
                let report = find_employee(&reports, to).ok_or_else(|| AppError::invalid(format!("'{to}' is not one of your direct reports. Call team() for the list.")))?;
                Some(report.clone())
            }
            None => None,
        };
        let (mut d, before) = match id {
            Some(id) => {
                let s = self.own_schedule(caller, id)?;
                if target.as_ref().is_some_and(|t| t.id != s.employee_id) {
                    let owner = self.db().employee(&s.employee_id)?.map(|e| e.name).unwrap_or_default();
                    return Err(AppError::invalid(format!("'{id}' is {owner}'s routine, and a routine cannot move to someone else: unschedule it and set a new one.")));
                }
                let last = self.db().schedule(id)?.map(|(_, last)| last);
                (s.draft(), Some((s, last)))
            }
            None => (
                ScheduleDraft {
                    id: None,
                    employee_id: target.as_ref().map_or(&caller.id, |t| &t.id).clone(),
                    label: String::new(),
                    cron: String::new(),
                    instruction: String::new(),
                    enabled: true,
                    quiet: false,
                    model: None,
                    effort: None,
                    active_hours: false,
                    condition: None,
                },
                None,
            ),
        };
        // A routine on someone else is one the caller set for a direct report: `own_schedule` allows no other.
        let managed = d.employee_id != caller.id;
        if let Some(v) = text("label") {
            d.label = v.to_string();
        }
        if let Some(v) = text("cron") {
            d.cron = v.to_string();
        }
        if let Some(v) = text("instruction") {
            d.instruction = v.to_string();
        }
        if let Some(v) = flag("quiet") {
            d.quiet = v;
        }
        if let Some(v) = flag("enabled") {
            d.enabled = v;
        }
        if let Some(v) = flag("activeHours") {
            d.active_hours = v;
        }
        if let Some(v) = text("model") {
            d.model = Some(v.trim()).filter(|m| !m.is_empty() && *m != "default").map(String::from);
        }
        if let Some(v) = text("effort") {
            d.effort = effort_arg(v)?;
        }
        if let Some(v) = text("condition") {
            if !v.trim().is_empty() && managed {
                return Err(AppError::invalid(FOR_NO_CONDITION));
            }
            if !v.trim().is_empty() && caller.clearance != Clearance::Autonomous {
                return Err(AppError::invalid(CONDITION_NEEDS_AUTONOMY));
            }
            d.condition = Some(v.to_string());
        }
        if d.cron.trim().is_empty() {
            return Err(AppError::invalid("cron is required"));
        }
        if d.instruction.trim().is_empty() {
            return Err(AppError::invalid("instruction is required: what you do each time it fires"));
        }
        let unattended = managed && !self.db().run(caller_run)?.is_some_and(|r| ceo_watching(&r.run));
        // Who the routine is set for, when the person you work for should hear of it.
        let told = match unattended {
            true => Some(self.db().employee(&d.employee_id)?.ok_or_else(|| AppError::not_found("employee not found"))?),
            false => None,
        };
        let fires_more = match &before {
            None => true,
            Some((old, _)) => old.cron.trim() != d.cron.trim() || !old.enabled,
        };
        if let Some(report) = told.as_ref().filter(|_| d.enabled && fires_more) {
            self.within_routine_limit(report, before.as_ref().map(|(s, _)| s.id.as_str()), &d.cron)?;
        }
        let mut s = self.save_schedule(d)?;
        // A routine set for a report stays its manager's, and one its employee changes is theirs from then on, whoever
        // manages them later. Set or made to fire more with nobody watching, it keeps to the daily limit when it runs
        // (`routine_cap_reached`); any change with you watching is yours to judge.
        let unattended = managed && told.is_some() && (fires_more || s.unattended);
        if (s.set_by_manager, s.unattended) != (managed, unattended) {
            (s.set_by_manager, s.unattended) = (managed, unattended);
            let last = self.db().schedule(&s.id)?.map_or_else(now, |(_, last)| last);
            self.db().save_schedule(&s, last)?;
        }
        let tz = self.settings()?.zone();
        let when = match schedule::preview(&s.cron, now(), &tz) {
            CronPreview::Ok { description, .. } => description,
            CronPreview::Err { error } => error,
        };
        if let Some(report) = told {
            let message = match before {
                None => format!("{} set a routine for {}: '{}'", caller.name, report.name, s.label),
                Some(_) => format!("{} changed {}'s routine '{}'", caller.name, report.name, s.label),
            };
            let why = claude::clip(&claude::one_line(&format!("{}. {}", when.trim_end_matches('.'), s.instruction)), 140);
            let card = Card::new(&claude::clip(&message, 80), Some(why), Some(format!("routine:{}", s.id)), CardAsk::News);
            if let Err(e) = self.ask_card(caller_run, caller, card, false) {
                match before {
                    None => self.delete_schedule(&s.id)?,
                    Some((old, last)) => {
                        self.db().save_schedule(&old, last.unwrap_or_else(now))?;
                        self.sink().org_changed();
                    }
                }
                return Err(e);
            }
        }
        let mut out = json!({ "schedule": super::schedules::for_agent(&s, &tz)?, "when": when });
        if let Some(o) = out["schedule"].as_object_mut() {
            o.remove("setByManager");
            o.remove("unattended");
        }
        if let Some(tip) = super::schedules::light_model_tip(&s, &tz) {
            out["tip"] = tip.into();
        }
        Ok(out)
    }

    /// Refuses a routine with `cron` on `report` when, together with the other enabled routines their manager set
    /// for them (all but `id`), it would start more than `TASKS_PER_DAY` runs on any office day up to `routine_horizon`.
    /// Each routine counts a clock time once, so a slot the clocks repeat when they go back is not refused here; the
    /// scheduler still starts no more than the limit (`routine_cap_reached`). Active hours are left out of the count,
    /// so it never counts too few.
    fn within_routine_limit(&self, report: &Employee, id: Option<&str>, cron: &str) -> Result<()> {
        let Ok(new) = schedule::parse(cron) else { return Ok(()) };
        let tz = office_zone(&self.db())?;
        let mut crons = vec![new];
        for s in self.db().schedules(&report.id)? {
            if s.enabled && s.set_by_manager && Some(s.id.as_str()) != id {
                crons.extend(schedule::parse(&s.cron).ok());
            }
        }
        let (start, end) = (now(), routine_horizon(now(), &tz));
        let mut days: HashMap<chrono::NaiveDate, u32> = HashMap::new();
        for c in &crons {
            let mut seen = HashSet::new();
            for t in schedule::slots_after(c, start, &tz).take_while(|t| *t < end) {
                let local = t.with_timezone(&tz).naive_local();
                if !seen.insert(local) {
                    continue;
                }
                let n = days.entry(local.date()).or_default();
                *n += 1;
                if *n > TASKS_PER_DAY {
                    let ceo = ceo_of(&self.db())?;
                    return Err(AppError::invalid(format!(
                        "Outside a conversation with {ceo}, the routines you set for {} start at most {TASKS_PER_DAY} runs on any day between them, and this would make more. Set it to fire less often, or set it in a conversation with {ceo}.",
                        report.name
                    )));
                }
            }
        }
        Ok(())
    }

    /// Deletes a schedule the caller may remove (`own_schedule`).
    pub fn unschedule_tool(&self, caller: &Employee, id: &str) -> Result<Value> {
        let s = self.own_schedule(caller, id)?;
        self.delete_schedule(&s.id)?;
        Ok(json!({ "deleted": s.id }))
    }

    /// Puts something in front of you as a card on the calling run: an item in your Inbox with the answer built in, and a
    /// desktop notification (`ask_card`). A question someone already asked you (same key, or the same chore) joins that
    /// item and notifies nobody again, and so does an edit of the caller's own card about the same thing. A list raised
    /// while the caller's list about the same thing is open grows it (`cards::grow`).
    pub fn notify_tool(&self, caller_run: &str, caller: &Employee, args: &Value) -> Result<Value> {
        let mut card = cards::card(args)?;
        let home = self.employee_dir(&caller.id);
        let at = |raw: &str| Ok::<_, AppError>(card_file_path(&home, &caller.workspaces, raw)?.to_string_lossy().into_owned());
        card.file = card.file.as_deref().map(at).transpose()?;
        for f in &mut card.files {
            f.path = at(&f.path)?;
        }
        if let CardAsk::Items { items, .. } = &mut card.ask {
            for i in items {
                i.file = i.file.as_deref().map(at).transpose()?;
            }
        }
        card.images = card.images.iter().map(|raw| Ok(card_image_path(&home, &caller.workspaces, raw)?.to_string_lossy().into_owned())).collect::<Result<_>>()?;
        let ceo = {
            let db = self.db();
            // A turn of an older build's chat: a card there would never reach them.
            if db.run(caller_run)?.map(|r| r.run.kind.lane()) == Some(Lane::Chat) {
                return Err(AppError::invalid(format!("Ask {} in your reply instead: a card from this run would not reach them.", ceo_of(&db)?)));
            }
            ceo_of(&db)?
        };
        let mine = match card.topic() {
            Some(t) => self.own_pending(caller, &t)?,
            None => vec![],
        };
        let open_lists: Vec<Vec<CardItem>> = mine
            .iter()
            .filter_map(|c| match &c.ask {
                CardAsk::Items { items, .. } => Some(items.clone()),
                _ => None,
            })
            .collect();
        let grown = match &mut card.ask {
            CardAsk::Items { items, .. } if !open_lists.is_empty() => {
                *items = cards::grow(open_lists.into_iter().chain([std::mem::take(items)]))?;
                Some(items.len())
            }
            _ => None,
        };
        let tip = cards::wants_attachment(&card).then(|| {
            format!(
                "Attach what it is about so {ceo} can review it on the card: file for a draft, the video or recording itself or the form filled in as text, link for a pull request or a form on the web. Never directions for finding or filling it in."
            )
        });
        let news = card.ask == CardAsk::News;
        let chore = matches!(card.ask, CardAsk::Chore { .. });
        let (first, notified) = self.ask_card(caller_run, caller, card, !mine.is_empty())?;
        let note = match (grown, chore, first) {
            (Some(n), ..) => format!("Added to your open list about this: the card now holds {n} items, one item in {ceo}'s Inbox, and they were not notified again. Finish this run now; do not wait for it."),
            (_, true, true) => format!("Recorded. {ceo} has been asked. When they press Done, this conversation carries on with a short message. Carry on without it now, or finish."),
            (_, true, false) => format!("{ceo} has already been asked to do this for another run. When they press Done, this conversation carries on too. Carry on without it now, or finish."),
            _ if news => format!("Recorded. {ceo} sees it in their Inbox until they mark it seen. Nothing comes back to you."),
            (_, _, true) => "Recorded. They answer on the card, and their answers to this run's cards come back to you in this conversation as one short message. Finish this run now; do not wait for it.".to_string(),
            (_, _, false) => format!("{ceo} already has this question from another run, so it is one item in their Inbox and their answer comes back to you too. Finish this run now; do not wait for it."),
        };
        let mut out = json!({ "notified": notified, "note": note });
        if let Some(tip) = tip {
            out["tip"] = tip.into();
        }
        Ok(out)
    }

    /// Puts a line for the company page to you on a card from any run (`cards::company_line_card`), as `notify` puts a
    /// card. Going ahead adds it to the page in place of the lines it replaces (`carry_out`). Each line waiting on you is
    /// weighed against it (`cards::relation`): the same decision in other words is refused with that line, or takes its
    /// place when the caller proposed it; a colleague's line on the same subject that says otherwise stays, and the new
    /// card names it, so you see both; the caller's own takes the new one's place. Checked and raised under one lock.
    pub fn propose_company_line_tool(&self, caller_run: &str, caller: &Employee, args: &Value) -> Result<Value> {
        let s = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("");
        let replaces = match args.get("replaces") {
            None | Some(Value::Null) => vec![],
            Some(Value::Array(lines)) if lines.iter().all(Value::is_string) => lines.iter().filter_map(Value::as_str).map(String::from).collect(),
            Some(_) => return Err(AppError::invalid("replaces is a list of lines on the company page, each copied as the page has it.")),
        };
        let _checking = lock(&self.0.company_lines);
        let page = self.company_page()?.text;
        let mut card = cards::company_line_card(s("section"), s("line"), s("why"), &replaces, &page)?;
        let close: Vec<String> = match &card.proposal {
            Some(Proposal::CompanyLine { line, replaces, .. }) => cards::close_on_page(line, replaces, &page).into_iter().map(String::from).collect(),
            _ => vec![],
        };
        let tap = if replaces.is_empty() { "Add it" } else { "Update it" };
        let ceo = ceo_of(&self.db())?;
        let (mut earlier, mut conflicts) = (vec![], vec![]);
        for (who, c) in self.pending_company_lines()? {
            let (Some(theirs @ Proposal::CompanyLine { line, .. }), Some(mine)) = (&c.proposal, &card.proposal) else { continue };
            let relation = cards::relation(theirs, mine);
            if c.key == card.key || relation == cards::Relation::Unrelated {
                continue;
            }
            if who == caller.id {
                earlier.push((c.key.clone().unwrap_or_default(), line.clone()));
                continue;
            }
            let who = self.db().employee(&who)?.map_or_else(|| "A colleague".to_string(), |e| e.name);
            if relation == cards::Relation::Repeats {
                return Err(AppError::invalid(format!(
                    "{who} already proposed this, and it waits for {ceo}: \"{line}\". Do not propose it again. If yours says something more, propose only that part."
                )));
            }
            conflicts.push((who, line.clone()));
        }
        let mut rows: Vec<BriefRow> = conflicts
            .iter()
            .map(|(who, line)| BriefRow { label: "Conflicts with".into(), text: format!("{who}'s line, also waiting for you: \"{line}\". If you add both, the page says both."), shows: None })
            .collect();
        rows.append(&mut card.brief);
        rows.truncate(*cards::BRIEF_ROWS.end());
        card.brief = rows;
        #[cfg(test)]
        if let Some(hook) = lock(&self.0.line_checked).clone() {
            hook();
        }
        let edit = match card.topic() {
            Some(t) => !earlier.is_empty() || !self.own_pending(caller, &t)?.is_empty(),
            None => false,
        };
        let (_, notified) = self.ask_card(caller_run, caller, card, edit)?;
        let mut note = format!(
            "Recorded. {ceo} sees the line on a card, and OmegaStar puts it on the page when they tap {tap}, so do not write it there \
yourself. Their answer comes back to you in this conversation. Finish this run now; do not wait for it."
        );
        for (key, line) in &earlier {
            self.withdraw(caller, key, AnswerHow::Replaced, "", None)?;
            note.push_str(&format!(" It takes the place of your earlier line on this: \"{line}\"."));
        }
        // The card's rows are the conflicts, then the close page lines, cut at the card's limit: whether a line made the
        // cut is its place in that order.
        let room = *cards::BRIEF_ROWS.end();
        for (i, (who, line)) in conflicts.iter().enumerate() {
            let named = if i < room { format!("Your card names it, so {ceo} sees both and decides.") } else { format!("Your card has no room to name it, and both wait for {ceo}.") };
            note.push_str(&format!(" {who} has a line on the same subject waiting for {ceo} that says otherwise: \"{line}\". {named}"));
        }
        for (i, line) in close.iter().enumerate() {
            let showing = if conflicts.len() + i < room { format!("Your card also shows {ceo} this close line on the page") } else { "This close line is on the page".to_string() };
            note.push_str(&format!(" {showing}: \"{line}\". If yours takes its place, propose it again with that line in replaces."));
        }
        Ok(json!({ "notified": notified, "note": note }))
    }

    /// Changes the caller's own title, description or objective (`cards::profile_change`): at once in a run you are
    /// watching (`ceo_watching`), where you asked for it, and from any other run on a card that makes the change when
    /// you tap Use it (`carry_out`). One card holds every change still waiting, the newest word on each field winning;
    /// a change made with you withdraws it.
    pub fn update_profile_tool(&self, caller_run: &str, caller: &Employee, args: &Value) -> Result<Value> {
        let change = cards::profile_change(args)?;
        let (run, ceo) = {
            let db = self.db();
            (db.run(caller_run)?.ok_or_else(|| AppError::not_found("run not found"))?.run, ceo_of(&db)?)
        };
        let key = format!("profile:{}", caller.slug);
        let pending = self.own_pending(caller, &key)?;
        if ceo_watching(&run) {
            self.change_profile(&self.db(), &caller.id, &change)?;
            self.sink().org_changed();
            let mut note = format!("Done: your profile reads this now, and your handbook shows it from your next run. Tell {ceo} what changed in your reply.");
            if !pending.is_empty() {
                self.withdraw(caller, &key, AnswerHow::Withdrawn, &format!("Replaced: {} changed their profile with you.", caller.name), None)?;
                note.push_str(" Your open profile card is withdrawn, since this replaces it: if a change on it still holds, ask for it here.");
            }
            return Ok(json!({ "updated": true, "note": note }));
        }
        let mut all = ProfileChange::default();
        for c in &pending {
            if let Some(Proposal::Profile(p)) = &c.proposal {
                all.merge(p);
            }
        }
        all.merge(&change);
        let names = all.fields(caller).iter().map(|(name, ..)| name.to_lowercase()).collect::<Vec<_>>().join(" and ");
        let text = all.text(caller);
        let message = format!("Use {}'s update to their profile?", caller.name);
        let card = self.proposal_card(caller, ("profile.md", &text), key.clone(), &message, Some(format!("Changes their {names}.")), Proposal::Profile(all))?;
        let (_, notified) = self.ask_card(caller_run, caller, card, !pending.is_empty())?;
        // This run's card now holds them all, so cards on other runs go.
        self.withdraw(caller, &key, AnswerHow::Withdrawn, &format!("Replaced by {}'s newer update to their profile.", caller.name), Some(caller_run))?;
        let note = format!("Recorded. {ceo} sees it on a card, with any change you proposed before that is still waiting, and OmegaStar changes your profile when they tap Use it. Their answer comes back to you. Finish this run now; do not wait for it.");
        Ok(json!({ "updated": false, "notified": notified, "note": note }))
    }

    /// Adds one of the caller's responsibilities, or changes only what is passed on the one with `id`
    /// (`cards::duty_change`). In a run you are watching (`ceo_watching`) it stands at once. From any other run it goes on
    /// a card, one per responsibility, which a later call changes, and a tap stores exactly what the card shows
    /// (`carry_out`). No change of any field stands without the card, as no text check tells a tighter limit from a looser one.
    pub fn responsibility_tool(&self, caller_run: &str, caller: &Employee, args: &Value) -> Result<Value> {
        let change = cards::duty_change(args)?;
        let (run, ceo, me, schedules) = {
            let db = self.db();
            let run = db.run(caller_run)?.ok_or_else(|| AppError::not_found("run not found"))?.run;
            let me = db.employee(&caller.id)?.ok_or_else(|| AppError::not_found("employee not found"))?;
            (run, ceo_of(&db)?, me, db.schedules(&caller.id)?)
        };
        for id in change.routines.iter().flatten() {
            if !schedules.iter().any(|s| &s.id == id) {
                return Err(AppError::invalid(format!("`{id}` is not one of your routines: give ids from the `schedules` list that `schedules` returns, never from `yourReports`.")));
            }
        }
        if let Some(skills) = &change.skills {
            self.check_skills(&me, skills)?;
        }
        let stored = match &change.id {
            Some(id) => Some(me.responsibilities.iter().find(|r| &r.id == id).cloned().ok_or_else(|| {
                AppError::invalid(format!("You have no responsibility with id `{id}`. Your handbook lists yours under What you own."))
            })?),
            None if me.responsibilities.len() >= cards::DUTIES_MAX => return Err(AppError::invalid(cards::too_many_duties())),
            None => None,
        };
        if let Some(name) = &change.name {
            if let Some(r) = me.responsibilities.iter().find(|r| stored.as_ref().is_none_or(|s| s.id != r.id) && cards::same_duty(&r.name, name)) {
                return Err(AppError::invalid(format!("You already have a responsibility named \"{}\" (id `{}`): pass its id to change it.", r.name, r.id)));
            }
        }
        let name = stored.as_ref().map(|s| s.name.clone()).or_else(|| change.name.clone()).unwrap_or_default();
        let key = cards::duty_key(&caller.slug, &name);
        let pending = self.own_pending(caller, &key)?;
        let fresh = || Responsibility { id: uuid::Uuid::new_v4().to_string(), since: now(), ..Default::default() };
        let changed = |base: Responsibility| {
            let mut r = base;
            change.apply(&mut r);
            r
        };
        if ceo_watching(&run) {
            let after = changed(stored.clone().unwrap_or_else(fresh));
            Self::put_responsibility(&self.db(), &caller.id, stored.as_ref(), Some(&after))?;
            self.sink().org_changed();
            let mut note = format!("Done: your handbook shows it under What you own from your next run. Tell {ceo} what you recorded in your reply.");
            if !pending.is_empty() {
                self.withdraw(caller, &key, AnswerHow::Withdrawn, &format!("Replaced: {} recorded this responsibility with you.", caller.name), None)?;
                note.push_str(" Your open card on it is withdrawn, since this replaces it: if a change on it still holds, ask for it here.");
            }
            return Ok(json!({ "updated": true, "id": after.id, "note": note }));
        }
        // A later call builds on the change still waiting, so the one card holds them all.
        let waiting = pending.iter().rev().find_map(|c| match &c.proposal {
            Some(Proposal::Responsibility { after: Some(a), .. }) => Some((**a).clone()),
            _ => None,
        });
        let after = changed(waiting.or_else(|| stored.clone()).unwrap_or_else(fresh));
        if stored.as_ref() == Some(&after) {
            return Err(AppError::invalid("That is how this responsibility reads now, so there is nothing to propose."));
        }
        let why = match &stored {
            None => "A new responsibility.",
            Some(s) if s.decides != after.decides => "Changes what they may decide alone.",
            Some(s) if s.asks_first != after.asks_first => "Changes what they ask first.",
            Some(_) => "Changes a responsibility.",
        };
        let message = format!("Use {}'s responsibility \"{}\"?", caller.name, claude::clip(&after.name, 30));
        let card = self.duty_card(caller, stored.as_ref(), Some(&after), key.clone(), &message, why)?;
        let (_, notified) = self.ask_card(caller_run, caller, card, !pending.is_empty())?;
        self.withdraw(caller, &key, AnswerHow::Withdrawn, &format!("Replaced by {}'s newer proposal for this responsibility.", caller.name), Some(caller_run))?;
        let mut note = format!(
            "Recorded. {ceo} sees it on a card, decides alone and asks first each as they are now and as proposed, and OmegaStar stores \
exactly that when they tap Use it. A later call for this responsibility changes that card. Their answer comes back to you. Finish this run now; do not wait for it."
        );
        note += &replaced(&pending, false);
        Ok(json!({ "updated": false, "notified": notified, "note": note }))
    }

    /// Drops the caller's responsibility `id`, with `reason`: at once in a run you are watching, and from any other run on
    /// its card (`responsibility_tool`), as dropping it drops its asks first too.
    pub fn drop_responsibility_tool(&self, caller_run: &str, caller: &Employee, args: &Value) -> Result<Value> {
        let id = args.get("id").and_then(Value::as_str).map(str::trim).unwrap_or_default();
        let reason = claude::one_line(args.get("reason").and_then(Value::as_str).unwrap_or_default());
        if reason.is_empty() || reason.chars().count() > cards::WHY_CHARS {
            return Err(AppError::invalid(format!("reason says why in at most {} characters.", cards::WHY_CHARS)));
        }
        let (run, ceo, me) = {
            let db = self.db();
            let run = db.run(caller_run)?.ok_or_else(|| AppError::not_found("run not found"))?.run;
            (run, ceo_of(&db)?, db.employee(&caller.id)?.ok_or_else(|| AppError::not_found("employee not found"))?)
        };
        let stored = me
            .responsibilities
            .iter()
            .find(|r| r.id == id)
            .cloned()
            .ok_or_else(|| AppError::invalid(format!("You have no responsibility with id `{id}`. Your handbook lists yours under What you own.")))?;
        let key = cards::duty_key(&caller.slug, &stored.name);
        let pending = self.own_pending(caller, &key)?;
        if ceo_watching(&run) {
            Self::put_responsibility(&self.db(), &caller.id, Some(&stored), None)?;
            self.sink().org_changed();
            if !pending.is_empty() {
                self.withdraw(caller, &key, AnswerHow::Withdrawn, &format!("Replaced: {} dropped this responsibility with you.", caller.name), None)?;
            }
            return Ok(json!({ "updated": true, "note": format!("Done: it is no longer yours. Tell {ceo} in your reply.") }));
        }
        let message = format!("Drop {}'s responsibility \"{}\"?", caller.name, claude::clip(&stored.name, 30));
        let card = self.duty_card(caller, Some(&stored), None, key.clone(), &message, &reason)?;
        let (_, notified) = self.ask_card(caller_run, caller, card, !pending.is_empty())?;
        self.withdraw(caller, &key, AnswerHow::Withdrawn, &format!("Replaced by {}'s proposal to drop this responsibility.", caller.name), Some(caller_run))?;
        let note = format!("Recorded. {ceo} sees it on a card, and OmegaStar drops it when they tap Use it. Finish this run now; do not wait for it.{}", replaced(&pending, true));
        Ok(json!({ "updated": false, "notified": notified, "note": note }))
    }

    /// The card that puts `e`'s responsibility from `before` to `after` to you, its rows showing decides alone and asks
    /// first now and as proposed.
    fn duty_card(&self, e: &Employee, before: Option<&Responsibility>, after: Option<&Responsibility>, key: String, message: &str, why: &str) -> Result<Card> {
        let text = Self::duty_text(&self.db(), e, before, after)?;
        // Within any file system's 255-byte name limit, whatever letters the name uses.
        let file = format!("responsibility-{}.md", cards::cut_bytes(key.rsplit(':').next().unwrap_or_default(), DUTY_FILE_BYTES));
        let mut card = self.proposal_card(e, (&file, &text), key, message, Some(why.to_string()), Proposal::Responsibility { before: before.cloned().map(Box::new), after: after.cloned().map(Box::new) })?;
        card.brief = cards::duty_brief(before, after, why);
        Ok(card)
    }

    /// Refuses any of `skills` that is neither one of `e`'s own skills nor a catalog skill granted to them.
    fn check_skills(&self, e: &Employee, skills: &[String]) -> Result<()> {
        match self.unknown_skill(e, skills) {
            Some(k) => Err(AppError::invalid(format!("`{k}` is not one of your skills: name them as your skills folder and Granted skills list them."))),
            None => Ok(()),
        }
    }

    /// Every skill name `e` may be given work under: their own skills, then the catalog skills granted to them, each
    /// once, in order.
    pub(super) fn skill_names(&self, e: &Employee) -> Vec<String> {
        let mut own: Vec<String> = own_skills::own_skill_names(&self.skills_dir(&e.id)).into_iter().collect();
        own.sort();
        let granted = self.skill_catalog().into_iter().filter(|g| e.skills.keys.contains(&g.id)).map(|g| g.name);
        let mut names: Vec<String> = Vec::new();
        for n in own.into_iter().chain(granted) {
            if !names.contains(&n) {
                names.push(n);
            }
        }
        names
    }

    /// The first of `skills` that is neither one of `e`'s own skills nor a catalog skill granted to them.
    fn unknown_skill<'a>(&self, e: &Employee, skills: &'a [String]) -> Option<&'a String> {
        let own = own_skills::own_skill_names(&self.skills_dir(&e.id));
        let mut granted: Option<Vec<SkillInfo>> = None;
        skills.iter().filter(|k| !own.contains(*k)).find(|k| {
            let granted = granted.get_or_insert_with(|| self.skill_catalog().into_iter().filter(|g| e.skills.keys.contains(&g.id)).collect());
            !granted.iter().any(|g| &g.name == *k || g.skills.iter().flatten().any(|s| s == *k))
        })
    }

    /// Whether run `run_id` is a turn of a conversation you sent a message in within LIVE of `at`, where its cards show
    /// anyway.
    pub(super) fn in_live_conversation(&self, run_id: &str, at: chrono::DateTime<chrono::Utc>) -> Result<bool> {
        let db = self.db();
        let root = db.run(run_id)?.and_then(|r| r.run.conversation_root().map(String::from));
        Ok(match root.map(|id| db.run(&id)).transpose()?.flatten() {
            Some(root) => root.run.replied_at.into_iter().chain([root.run.created_at]).max().is_some_and(|t| at - t < LIVE),
            None => false,
        })
    }

    /// Raises `card` on `who`'s run `run_id` (`raise_card`) with a desktop notification, unless someone already asked you
    /// the same thing, or it shows quietly: an `edit` of their own open card about the same thing, a card raised again
    /// within QUIET_AFTER_CLOSE of their closing one about the same thing, or a turn of a conversation you sent a message
    /// in within LIVE, where it shows anyway. Returns whether this is the first time you are asked, and whether you were
    /// notified.
    pub(super) fn ask_card(&self, run_id: &str, who: &Employee, card: Card, edit: bool) -> Result<(bool, bool)> {
        let at = now();
        let topic = card.topic();
        let since = at - QUIET_AFTER_CLOSE;
        let closed = |c: &Card| c.topic() == topic && c.answer.as_ref().is_some_and(|a| a.how == AnswerHow::Withdrawn && a.at > since);
        let reclosed = match &topic {
            Some(t) => self.db().withdrew_since(&who.id, t, since)? || lock(&self.0.active).values().any(|a| a.employee_id == who.id && a.cards.iter().any(closed)),
            None => false,
        };
        let live = self.in_live_conversation(run_id, at)?;
        let message = card.message.clone();
        let first = self.raise_card(run_id, card)?;
        let notified = first && !edit && !reclosed && !live;
        if notified {
            self.sink().notify(&format!("{} needs you", who.name), &message);
        }
        Ok((first, notified))
    }

    /// The caller's own cards about `topic` still waiting on you (`Card::waiting`), oldest first: on their runs that
    /// finished (or went back to the queue) and on those still working, this one included.
    fn own_pending(&self, caller: &Employee, topic: &str) -> Result<Vec<Card>> {
        let about = |c: &Card| c.waiting() && c.topic().as_deref() == Some(topic);
        let mut out: Vec<Card> = self.db().open_topic_runs(topic)?.into_iter().filter(|r| r.employee_id == caller.id).flat_map(|r| r.cards).filter(about).collect();
        out.extend(lock(&self.0.active).values().filter(|a| a.employee_id == caller.id).flat_map(|a| a.cards.iter().filter(|c| about(c)).cloned()));
        Ok(out)
    }

    /// `employee_id`'s responsibility cards still waiting on you (`Card::waiting`), newest run first, for their
    /// Profile: on runs that finished, so a card put off with Later or parked stays, its run archived or not. A run
    /// still working, or sent back to the queue by the usage limit, holds its cards until it ends, and only then are
    /// they in the Inbox for Review to open, so they show from then on: its end sends `run:updated`, which the Profile
    /// listens to.
    pub fn waiting_duties(&self, employee_id: &str) -> Result<Vec<WaitingDuty>> {
        let mut runs = self.db().open_duty_runs(employee_id)?;
        runs.sort_by_key(|r| std::cmp::Reverse(r.created_at));
        Ok(runs
            .iter()
            .flat_map(|r| {
                r.cards.iter().enumerate().filter(|(_, c)| c.waiting()).filter_map(move |(index, c)| {
                    let Some(Proposal::Responsibility { before, after }) = &c.proposal else { return None };
                    let wait = if c.parked { DutyWait::Parked } else if c.answer.is_some() { DutyWait::Later } else { DutyWait::Open };
                    Some(WaitingDuty {
                        run_id: r.id.clone(),
                        thread_id: r.reply_to().unwrap_or(&r.id).to_string(),
                        index,
                        before: before.clone(),
                        after: after.clone(),
                        wait,
                        back_at: c.back_at,
                    })
                })
            })
            .collect())
    }

    /// Every company line still waiting on you (`Card::waiting`), with who proposed it: on runs that finished (or went
    /// back to the queue) and on those still working.
    fn pending_company_lines(&self) -> Result<Vec<(String, Card)>> {
        let line = |c: &Card| c.waiting() && matches!(c.proposal, Some(Proposal::CompanyLine { .. }));
        let mut out: Vec<(String, Card)> = self.db().open_company_line_runs()?.into_iter().flat_map(|r| r.cards.into_iter().filter(line).map(move |c| (r.employee_id.clone(), c))).collect();
        out.extend(lock(&self.0.active).values().flat_map(|a| a.cards.iter().filter(|c| line(c)).map(|c| (a.employee_id.clone(), c.clone()))));
        Ok(out)
    }

    /// Closes the company lines still waiting on you that a change to the page from `before` settled
    /// (`cards::settled_by`), as replaced: each proposer reads why in their next run's opening note. Nothing when the
    /// page did not change. Under the lock proposals take, so a line proposed meanwhile is either seen here or checked
    /// against the changed page.
    pub(super) fn settle_company_lines(&self, before: &str) -> Result<()> {
        let _settling = lock(&self.0.company_lines);
        let page = self.company_page()?.text;
        if page == before {
            return Ok(());
        }
        let had = cards::section_bullets(before);
        let added: Vec<(&str, &str)> = cards::section_bullets(&page).into_iter().filter(|b| !had.contains(b)).collect();
        for (who, card) in self.pending_company_lines()? {
            let (Some(p), Some(topic)) = (&card.proposal, card.topic()) else { continue };
            let Some(why) = cards::settled_by(p, &page, &added) else { continue };
            let Some(proposer) = self.db().employee(&who)? else { continue };
            self.withdraw(&proposer, &topic, AnswerHow::Replaced, &why, None)?;
        }
        Ok(())
    }

    /// Puts `card` on a run: a live run carries it until it ends, a finished one shows it in the Inbox again. A
    /// card about the same thing as one the run already has replaces it. Returns whether nobody else is waiting
    /// on the same thing, so this is the first time you are asked. No desktop notification.
    fn raise_card(&self, run_id: &str, card: Card) -> Result<bool> {
        let topic = card.topic();
        let same = |c: &Card| c.waiting() && topic.is_some() && c.topic() == topic;
        let waiting = match &topic {
            Some(t) => self.db().open_topic_runs(t)?.iter().any(|r| r.id != run_id),
            None => false,
        };
        let asking = lock(&self.0.active).iter().any(|(id, a)| id != run_id && a.cards.iter().any(&same));
        let first = !waiting && !asking;
        let put = |cards: &mut Vec<Card>, needs_you: &mut Vec<String>| -> Result<()> {
            if let Some(old) = cards.iter_mut().find(|c| same(c)) {
                needs_you.retain(|m| *m != old.message);
                *old = card.clone();
            } else if cards.iter().filter(|c| c.pending()).count() >= CARDS_PER_RUN {
                return Err(AppError::conflict(format!("This run already has {CARDS_PER_RUN} cards waiting. Put the rest in your report.")));
            } else {
                cards.push(card.clone());
            }
            needs_you.push(card.message.clone());
            Ok(())
        };
        {
            let mut active = lock(&self.0.active);
            if let Some(a) = active.get_mut(run_id) {
                let (mut cards, mut needs_you) = (std::mem::take(&mut a.cards), std::mem::take(&mut a.needs_you));
                let done = put(&mut cards, &mut needs_you);
                (a.cards, a.needs_you) = (cards, needs_you);
                return done.map(|_| first);
            }
        }
        let run = {
            let db = self.db();
            let mut run = db.run(run_id)?.ok_or_else(|| AppError::not_found("run not found"))?.run;
            if !run.state.is_finished() {
                return Err(AppError::conflict("that run has not finished yet"));
            }
            put(&mut run.cards, &mut run.needs_you)?;
            run.archived_at = None;
            db.save_run(&run)?;
            run
        };
        self.sink().run_updated(&run);
        Ok(first)
    }

    /// Asks you on a run to reconnect Claude in Chrome, with `why` under it. Only the first run to ask for it
    /// sends a desktop notification; the rest wait on the same Done.
    pub(super) fn raise_chrome_chore(&self, run_id: &str, why: &str) -> Result<()> {
        const MESSAGE: &str = "Reconnect Claude in Chrome";
        let name = {
            let db = self.db();
            let run = db.run(run_id)?.map(|r| r.run);
            run.and_then(|r| db.employee(&r.employee_id).ok().flatten()).map(|e| e.name).unwrap_or_default()
        };
        let chore = CardAsk::Chore { subject: cards::CHROME.into(), url: None };
        if self.raise_card(run_id, Card::new(MESSAGE, Some(why.to_string()), None, chore))? {
            self.sink().notify(&format!("{name} needs you"), MESSAGE);
        }
        Ok(())
    }

    /// Closes the caller's cards about `key` still waiting on you (`Card::waiting`), ones put off with Later too: it was
    /// settled without you, so they never come back. Rows left with nothing open leave your Inbox, news you have not
    /// seen aside.
    pub fn close_ask_tool(&self, caller: &Employee, key: &str, reason: &str) -> Result<Value> {
        let closed = self.withdraw(caller, &cards::ask_key(key)?, AnswerHow::Withdrawn, &claude::clip(&claude::one_line(reason), 300), None)?;
        if closed == 0 {
            let open: Vec<String> = self.db().open_cards(&caller.id)?.iter().flat_map(|r| r.cards.iter().filter(|c| c.pending()).filter_map(|c| c.key.clone())).collect();
            let open: Vec<&str> = open.iter().map(|k| cards::key_label(k)).collect();
            let list = if open.is_empty() { "none".to_string() } else { open.join(", ") };
            return Err(AppError::invalid(format!("You have no open card about '{key}'. Your open cards: {list}.")));
        }
        Ok(json!({ "closed": closed }))
    }

    /// Closes the caller's cards about `topic` still waiting on you (`close_ask_tool`) as `how`, with `reason`, but those
    /// on run `keep`. Returns how many.
    fn withdraw(&self, caller: &Employee, topic: &str, how: AnswerHow, reason: &str, keep: Option<&str>) -> Result<usize> {
        let answer = CardAnswer { at: now(), how, text: reason.to_string(), held: false };
        let about = |c: &Card| c.waiting() && c.topic().as_deref() == Some(topic);
        let close = |c: &mut Card| {
            c.answer = Some(answer.clone());
            (c.back_at, c.parked) = (None, false);
        };
        let mut closed = 0;
        let (runs, said) = {
            let db = self.db();
            let ceo = super::ceo_of(&db)?;
            let mine = |r: &Run| r.employee_id == caller.id && keep != Some(r.id.as_str());
            let mut runs: Vec<Run> = db.open_topic_runs(topic)?.into_iter().filter(mine).collect();
            for r in db.parked_runs()? {
                if mine(&r) && r.cards.iter().any(about) && !runs.iter().any(|x| x.id == r.id) {
                    runs.push(r);
                }
            }
            let mut said = vec![];
            db.tx(|| {
                for r in &mut runs {
                    for c in r.cards.iter_mut().filter(|c| about(c)) {
                        close(c);
                        closed += 1;
                    }
                    said.push(super::inbox::take_held(r, &ceo));
                    db.save_run(r)?;
                }
                Ok(())
            })?;
            (runs, said)
        };
        for (_, a) in lock(&self.0.active).iter_mut().filter(|(id, a)| a.employee_id == caller.id && keep != Some(id.as_str())) {
            for c in a.cards.iter_mut().filter(|c| about(c)) {
                close(c);
                closed += 1;
            }
        }
        // A run left with nothing open hears the answers you gave its other cards, as a tap would have sent them.
        let (sends, runs): (Vec<_>, Vec<_>) = runs.into_iter().zip(said).partition(|(_, s)| s.is_some());
        self.send_card_answers(&sends);
        for (r, _) in &runs {
            self.sink().run_updated(r);
            if r.state.is_finished() {
                // As a tap files it, so news nobody has seen keeps its row.
                match self.archive_row(&r.id, true, true) {
                    Err(e) if e.code != crate::error::ErrorCode::Conflict => log!("archiving run {} after closing its card failed: {e}", r.id),
                    _ => {}
                }
            }
        }
        Ok(closed)
    }

    /// Records the number the caller's weekly review measured, for your team's scoreboard. Only in a weekly review.
    pub fn report_number_tool(&self, caller_run: &str, args: &Value) -> Result<Value> {
        let score = score_from(args)?;
        let review = self.db().run(caller_run)?.is_some_and(|r| matches!(r.run.kind, RunKind::Scheduled { review: true, .. }));
        if !review {
            return Err(AppError::invalid("report_number is for your weekly review."));
        }
        let score = Score { last_change: self.last_change(caller_run)?, ..score };
        let mut active = lock(&self.0.active);
        let a = active.get_mut(caller_run).ok_or_else(|| AppError::invalid("this run has ended"))?;
        a.score = Some(score);
        Ok(json!({ "recorded": true }))
    }

    /// The change the employee of `review_run` proposed in their review the week before, as the Inbox shows it as
    /// "Last week": empty when they proposed none, or when their newest number is older than ten days, so an old
    /// proposal never passes for last week's.
    fn last_change(&self, review_run: &str) -> Result<String> {
        let db = self.db();
        let Some(run) = db.run(review_run)?.map(|r| r.run) else { return Ok(String::new()) };
        let RunKind::Scheduled { slot: this, .. } = run.kind else { return Ok(String::new()) };
        // An earlier attempt of this same review may have stored its number already: only an earlier week's counts.
        Ok(match db.score_before(&run.employee_id, this)? {
            Some((slot, last)) if this - slot <= chrono::Duration::days(10) => last.next_change,
            _ => String::new(),
        })
    }

    /// Your Claude Code skill catalog, for choosing the skills a proposed hire needs.
    pub fn catalog_tool(&self) -> Result<Value> {
        let skills: Vec<Value> = self
            .skill_catalog()
            .iter()
            .map(|s| json!({ "name": s.name, "description": claude::clip(&s.description, 300), "source": s.source, "skills": s.skills }))
            .collect();
        Ok(json!({ "skills": skills }))
    }

    /// Records a hire the caller proposes. The hire reports to the caller unless they name one of
    /// their direct reports; skills are matched against your catalog by name.
    pub fn propose_hire_tool(&self, caller_run: &str, caller: &Employee, args: &Value) -> Result<Value> {
        let s = |k: &str| args.get(k).and_then(|v| v.as_str()).map(str::trim).unwrap_or("").to_string();
        let (name, title, reason) = (s("name"), s("title"), s("reason"));
        if title.is_empty() {
            return Err(AppError::invalid("title is required: the role you want hired"));
        }
        if name.is_empty() {
            return Err(AppError::invalid("name is required: suggest a first name for the new hire"));
        }
        if reason.is_empty() {
            return Err(AppError::invalid("reason is required: the gap this hire fills and what they would own"));
        }
        let asked: Vec<String> = args
            .get("skills")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str()).map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect())
            .unwrap_or_default();
        let catalog = self.skill_catalog();
        let (mut keys, mut missing) = (vec![], vec![]);
        for n in &asked {
            match catalog.iter().find(|c| c.name.eq_ignore_ascii_case(n) || c.id.eq_ignore_ascii_case(n)) {
                Some(c) if !keys.contains(&c.id) => keys.push(c.id.clone()),
                Some(_) => {}
                None => missing.push(n.clone()),
            }
        }
        let extend = match args.get("extend").filter(|v| !v.is_null()) {
            Some(v) => Some(self.hire_extend(v)?),
            None => None,
        };
        let (proposal, lane, ceo) = {
            let db = self.db();
            let to = s("reportsTo");
            let manager_id = if to.is_empty() || find_employee(std::slice::from_ref(caller), &to).is_some() {
                caller.id.clone()
            } else {
                let reports: Vec<Employee> = db.employees()?.into_iter().filter(|e| e.reports_to(&caller.id)).collect();
                find_employee(&reports, &to).map(|e| e.id.clone()).ok_or_else(|| {
                    AppError::invalid(format!("'{to}' is neither you nor one of your direct reports. Leave reportsTo out and the hire reports to you."))
                })?
            };
            if let Some(dup) = db.proposals(Some(&caller.id), Some(ProposalState::Open))?.into_iter().find(|p| p.draft.title.eq_ignore_ascii_case(&title)) {
                return Err(AppError::conflict(format!(
                    "You already proposed a {} (proposal `{}`) and it is waiting on a decision. To change it, withdraw_proposal it and propose again.",
                    dup.draft.title, dup.id
                )));
            }
            let hue = hue_from_name(&name);
            let p = HireProposal {
                id: uuid::Uuid::new_v4().to_string(),
                employee_id: caller.id.clone(),
                run_id: Some(caller_run.to_string()),
                reason,
                draft: EmployeeDraft {
                    name,
                    title,
                    description: s("description"),
                    objective: s("objective"),
                    manager_id: Some(manager_id),
                    skills: SkillGrant { builtins: false, keys },
                    clearance: Clearance::Supervised,
                    allow_rules: vec![],
                    model: None,
                    effort: None,
                    browser: true,
                    auto_tidy: true,
                    workspaces: vec![],
                    hue,
                    image: None,
                    project: None,
                },
                missing_skills: missing,
                state: ProposalState::Open,
                note: None,
                hired_id: None,
                created_at: now(),
                resolved_at: None,
                extend,
            };
            db.save_proposal(&p)?;
            let lane = db.run(caller_run)?.map(|r| r.run.kind.lane());
            (p, lane, ceo_of(&db)?)
        };
        let d = &proposal.draft;
        self.append_event(caller_run, RunEvent::ProposedHire { proposal_id: proposal.id.clone(), name: d.name.clone(), title: d.title.clone() });
        self.sink().proposal_updated(&proposal);
        if lane != Some(Lane::Chat) {
            self.sink().notify(&format!("{} proposes a hire", caller.name), &format!("{}, {}", d.name, d.title));
        }
        let mut note = format!(
            "Recorded. {ceo} reviews it in their Inbox, may change it, and approves or declines it. Their decision comes back to \
you as a new run. Never create the hire any other way."
        );
        if !proposal.missing_skills.is_empty() {
            note += &format!(
                " Not in the catalog, so not granted: {}. Say what the hire needs them for; {ceo} can install them.",
                proposal.missing_skills.join(", ")
            );
        }
        if let Some(x) = &proposal.extend {
            let pick = match x.pick {
                HireWay::Extend => "extending their role",
                HireWay::Hire => "the hire",
            };
            note += &format!(
                " {ceo} sees both ways, with {pick} marked as your pick. If they extend the role, OmegaStar adds \"{}\" exactly as proposed and nobody is hired.",
                x.after.name
            );
        }
        Ok(json!({ "proposal": proposal, "note": note }))
    }

    /// The other way a `propose_hire` call offers in `extend`: the responsibility someone already on the team would take
    /// on, checked as `responsibility` checks one for its own employee. A new one needs a name and an outcome; with `id`
    /// it widens one they have. Routines stay out, since only the person who takes it on knows their own. It may name
    /// the proposer, since in a one-person office they are the only one to extend.
    fn hire_extend(&self, v: &Value) -> Result<HireExtend> {
        let line = |k: &str| v.get(k).and_then(Value::as_str).map(claude::one_line).unwrap_or_default();
        let (who, why, hire_why) = (line("employee"), line("why"), line("hireWhy"));
        for (k, text) in [("extend.why", &why), ("extend.hireWhy", &hire_why)] {
            if text.is_empty() || text.chars().count() > cards::WHY_CHARS {
                return Err(AppError::invalid(format!("{k} is one line of at most {} characters.", cards::WHY_CHARS)));
            }
        }
        let pick = match v.get("pick").and_then(Value::as_str).map(str::trim) {
            Some("extend") => HireWay::Extend,
            Some("hire") => HireWay::Hire,
            _ => return Err(AppError::invalid("extend.pick is \"extend\" or \"hire\": the way you recommend.")),
        };
        let duty = v.get("responsibility").filter(|r| r.is_object()).ok_or_else(|| AppError::invalid("extend.responsibility is required: what they would take on."))?;
        let change = cards::duty_change(duty)?;
        if change.routines.is_some() {
            return Err(AppError::invalid("Leave routines out of extend.responsibility: they add their own once it is theirs."));
        }
        let everyone = self.db().employees()?;
        let e = find_employee(&everyone, &who)
            .ok_or_else(|| AppError::invalid(format!("Nobody on the team is called \"{who}\": name them as `colleagues` lists them.")))?
            .clone();
        if let Some(k) = change.skills.as_deref().and_then(|s| self.unknown_skill(&e, s)) {
            let theirs = self.skill_names(&e);
            return Err(AppError::invalid(if theirs.is_empty() {
                format!("`{k}` is not one of {}'s skills, and they have none yet: leave skills out.", e.name)
            } else {
                format!("`{k}` is not one of {}'s skills. Name only theirs: {}.", e.name, theirs.join(", "))
            }));
        }
        let before = match &change.id {
            Some(id) => Some(e.responsibilities.iter().find(|r| &r.id == id).cloned().ok_or_else(|| {
                let theirs: Vec<String> = e.responsibilities.iter().map(|r| format!("`{}` ({})", r.id, r.name)).collect();
                AppError::invalid(if theirs.is_empty() {
                    format!("{} has no responsibilities yet. Leave id out to give them a new one.", e.name)
                } else {
                    format!("{} has no responsibility with id `{id}`. Theirs are {}. Leave id out to give them a new one.", e.name, theirs.join(", "))
                })
            })?),
            None if e.responsibilities.len() >= cards::DUTIES_MAX => {
                return Err(AppError::invalid(format!("{} already has {} responsibilities, the most one employee has.", e.name, cards::DUTIES_MAX)))
            }
            None => None,
        };
        let mut after = before.clone().unwrap_or_else(|| Responsibility { id: uuid::Uuid::new_v4().to_string(), since: now(), ..Default::default() });
        change.apply(&mut after);
        if let Some(r) = e.responsibilities.iter().find(|r| before.as_ref().is_none_or(|b| b.id != r.id) && cards::same_duty(&r.name, &after.name)) {
            return Err(AppError::invalid(format!("{} already has a responsibility named \"{}\" (id `{}`): pass its id to widen it.", e.name, r.name, r.id)));
        }
        if before.as_ref() == Some(&after) {
            return Err(AppError::invalid("That is how this responsibility reads now, so there is nothing to extend."));
        }
        let close = v.get("close").and_then(Value::as_bool).unwrap_or(false);
        Ok(HireExtend { employee_id: e.id, before, after, why, hire_why, pick, close, applied: false })
    }

    pub fn my_proposals(&self, caller: &Employee) -> Result<Value> {
        let v = self.db().proposals(Some(&caller.id), None)?;
        Ok(json!({ "proposals": v.into_iter().take(20).collect::<Vec<_>>() }))
    }

    pub fn withdraw_proposal_tool(&self, caller: &Employee, id: &str) -> Result<Value> {
        let p = {
            let db = self.db();
            let mut p = match db.proposal(id)? {
                Some(p) if p.employee_id == caller.id => p,
                _ => return Err(AppError::not_found(format!("'{id}' is not one of your proposals. Call my_proposals() for the list."))),
            };
            if p.state != ProposalState::Open {
                return Err(AppError::conflict(format!("that proposal is already {}", p.state.as_str())));
            }
            p.state = ProposalState::Withdrawn;
            p.resolved_at = Some(now());
            db.save_proposal(&p)?;
            p
        };
        self.sink().proposal_updated(&p);
        Ok(json!({ "withdrawn": p.id }))
    }

    /// Names the thread the calling run is in (`Run::title`, on its first run): the conversation, or the report and
    /// the replies on it. When that first run is the caller, its end saves the name again, so it keeps it.
    pub fn name_thread_tool(&self, caller_run: &str, title: &str) -> Result<Value> {
        let title = claude::one_line(title);
        if title.is_empty() {
            return Err(AppError::invalid("Give the thread a name of a few words, e.g. 'Spring sale emails'."));
        }
        if title.chars().count() > TITLE_CHARS {
            return Err(AppError::invalid(format!("title is at most {TITLE_CHARS} characters.")));
        }
        let root = {
            let db = self.db();
            let mut root = Self::thread_in(&db, caller_run)?.root;
            root.title = Some(title.clone());
            db.save_run(&root)?;
            root
        };
        if let Some(a) = lock(&self.0.active).get_mut(&root.id) {
            a.title = Some(title.clone());
        }
        self.sink().run_updated(&root);
        Ok(json!({ "named": title }))
    }

    /// Opens a file, a folder or a page on your screen for the caller (`open_target` says what they may open), and
    /// says whether it worked. A notes file (`cards::is_text_file`) shows beside the caller's conversation instead of
    /// in its app. Only in a conversation you are in (`ceo_present`): from a run nobody watches, a tab or a window
    /// would appear out of nowhere.
    pub fn open_tool(&self, caller_run: &str, caller: &Employee, target: &str) -> Result<Value> {
        let (ceo, root_id) = {
            let db = self.db();
            let ceo = ceo_of(&db)?;
            let Some(run) = db.run(caller_run)?.map(|r| r.run).filter(ceo_present) else {
                return Err(AppError::invalid(format!(
                    "{ceo} is not in this run, so nothing opens on their screen. Put the link on your card instead: a sign-in page goes in the chore's url."
                )));
            };
            let root_id = run.reply_to().unwrap_or(&run.id).to_owned();
            (ceo, root_id)
        };
        let target = open_target(&self.employee_dir(&caller.id), &caller.workspaces, target.trim())?;
        let path = Path::new(&target);
        let shown = if path.is_file() && cards::is_text_file(path) {
            self.sink().show_file(&root_id, &target).map(|()| format!("It shows beside your conversation on {ceo}'s screen."))
        } else {
            self.sink().open(&target).map(|()| format!("It is open on {ceo}'s screen."))
        };
        match shown {
            Ok(note) => Ok(json!({ "opened": true, "note": note })),
            Err(e) => Err(AppError::internal(format!("It did not open: {e}. Tell {ceo} where it is instead."))),
        }
    }
}

/// The most bytes of a responsibility's name a card's file name holds.
const DUTY_FILE_BYTES: usize = 200;

/// What a responsibility card raised now tells the employee it replaced, when `pending` held the other kind: a waiting
/// drop for a change (`dropping` false), or a waiting change for a drop.
fn replaced(pending: &[Card], dropping: bool) -> String {
    let had = |drop: bool| pending.iter().any(|c| matches!(&c.proposal, Some(Proposal::Responsibility { after, .. }) if after.is_none() == drop));
    match dropping {
        false if had(true) => " This replaces your waiting card to drop it, so dropping it is no longer waiting.".into(),
        true if had(false) => " This replaces your waiting card to change it, so that change is no longer waiting.".into(),
        _ => String::new(),
    }
}

/// Where a file a card shows is, as a full path (`in_folders`). A text file must be plain text of at most
/// `cards::FILE_BYTES`, so the card can show it; a video or recording plays from the file, whatever its size.
pub(super) fn card_file_path(employee_dir: &Path, workspaces: &[String], raw: &str) -> Result<PathBuf> {
    let path = in_folders(employee_dir, workspaces, raw)?;
    match cards::file_kind(&path.to_string_lossy()) {
        Some(cards::FileKind::Text) => {}
        Some(_) => return Ok(path),
        None => return Err(AppError::invalid(format!("'{raw}' leads to a kind of file a card cannot show."))),
    }
    let len = fs::metadata(&path)?.len();
    if len > cards::FILE_BYTES {
        return Err(AppError::invalid(format!(
            "'{raw}' is {} KB, and a card shows files up to {} KB. Point at a shorter file, or leave file out.",
            len.div_ceil(1024),
            cards::FILE_BYTES / 1024
        )));
    }
    if fs::read_to_string(&path).is_err() {
        return Err(AppError::invalid(format!("'{raw}' is not plain text, so the card cannot show it.")));
    }
    Ok(path)
}

/// What `open` opens: an https link as it is, or a path (full, or from the employee's folder as their runs see it),
/// resolved, in one of their workspaces or the folder that holds the company page, which holds every employee's
/// folder too. Links are followed first, so one cannot lead anywhere else.
fn open_target(employee_dir: &Path, workspaces: &[String], raw: &str) -> Result<String> {
    if raw.starts_with("https://") {
        return Ok(raw.to_string());
    }
    if raw.is_empty() {
        return Err(AppError::invalid("Pass the full path of what to open, or an https link."));
    }
    let path = fs::canonicalize(employee_dir.join(raw))
        .map_err(|_| AppError::invalid(format!("Nothing is at '{raw}'. Pass a full path, or an https link.")))?;
    let company = employee_dir.parent().unwrap_or(employee_dir);
    let mut roots = std::iter::once(company.to_path_buf()).chain(workspace_dirs(workspaces, employee_dir)).filter_map(|r| fs::canonicalize(r).ok());
    if !roots.any(|r| path.starts_with(r)) {
        return Err(AppError::invalid("You can open what is in your folder, one of your workspaces or the company page's folder, or an https link."));
    }
    Ok(path.to_string_lossy().into_owned())
}

/// Where an image a card shows is, as a full path (`in_folders`): a png, jpg, gif or webp file.
pub(super) fn card_image_path(employee_dir: &Path, workspaces: &[String], raw: &str) -> Result<PathBuf> {
    let path = in_folders(employee_dir, workspaces, raw)?;
    if image_mime(&path).is_none() {
        return Err(AppError::invalid(format!("'{raw}' is not a png, jpg, gif or webp file, so the card cannot show it.")));
    }
    Ok(path)
}

/// A file a card shows, as a full path: `raw` is full, or from the employee's folder as their runs see it. Links are
/// followed first, so one cannot lead out of their folder and workspaces.
fn in_folders(employee_dir: &Path, workspaces: &[String], raw: &str) -> Result<PathBuf> {
    let path = fs::canonicalize(employee_dir.join(raw))
        .ok()
        .filter(|p| p.is_file())
        .ok_or_else(|| AppError::invalid(format!("No file at '{raw}'. Pass the path of the file you wrote, e.g. 'workspace/drafts/reply.md'.")))?;
    let mut roots = std::iter::once(employee_dir.to_path_buf()).chain(workspace_dirs(workspaces, employee_dir)).filter_map(|r| fs::canonicalize(r).ok());
    if !roots.any(|r| path.starts_with(r)) {
        return Err(AppError::invalid("file must be in your folder or one of your workspaces."));
    }
    Ok(path)
}

/// The avatar hue the hire sheet derives from a name (`hueFromName` in lib/format.ts).
fn hue_from_name(name: &str) -> u16 {
    let n = name.trim().to_lowercase();
    if n.is_empty() {
        return 250;
    }
    n.encode_utf16().fold(0u32, |h, c| (h * 31 + c as u32) % 360) as u16
}

pub(super) fn parse_due(s: &str) -> Result<Ts> {
    if let Ok(t) = chrono::DateTime::parse_from_rfc3339(s) {
        return Ok(t.with_timezone(&Utc));
    }
    NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .map(|d| d.and_hms_opt(12, 0, 0).unwrap().and_utc())
        .map_err(|_| AppError::invalid("dueAt must be an ISO date or date-time"))
}

/// The schedule tool's `effort`: a level, or 'default' (or nothing) to go back to the employee's own.
fn effort_arg(v: &str) -> Result<Option<Effort>> {
    match v.trim() {
        "" | "default" => Ok(None),
        v => serde_json::from_value(json!(v)).map(Some).map_err(|_| AppError::invalid("effort must be low, medium, high, xhigh or max")),
    }
}

/// Where the unattended limit on a report's routines stops looking from `now`: a year ahead, or past the next
/// 29 February on the office's calendar (`tz`) when that is later, so a routine that fires only on leap days is seen.
fn routine_horizon(now: Ts, tz: &chrono_tz::Tz) -> Ts {
    use chrono::Datelike;
    let today = now.with_timezone(tz).date_naive();
    // A leap day comes round within eight years.
    let leap = (today.year()..today.year() + 9).find_map(|y| chrono::NaiveDate::from_ymd_opt(y, 2, 29).filter(|d| *d >= today));
    let past_leap = leap.map_or(0, |d| (d - today).num_days() + 2);
    now + chrono::Duration::days(past_leap.max(ROUTINE_HORIZON_DAYS))
}

/// Who set `s` for its employee: their manager at the time, when it was set with `schedule(for)` and that manager is
/// an agent. None when the routine is the employee's own, which is also how it reads once they have no agent manager.
fn routine_setter(db: &Store, s: &Schedule) -> Result<Option<Employee>> {
    if !s.set_by_manager {
        return Ok(None);
    }
    match db.employee(&s.employee_id)?.and_then(|e| e.manager_id) {
        Some(m) => db.employee(&m),
        None => Ok(None),
    }
}

/// The number `report_number` was given, as the tool takes it: trimmed, on one line, each field within its length in
/// chars, with a metric and a value. The settle step reads a run's last call through it too, so a call the tool
/// refused is never stored.
pub(super) fn score_from(args: &Value) -> Result<Score> {
    let text = |k: &str, max: usize| -> Result<String> {
        let v = args.get(k).and_then(Value::as_str).map(str::trim).unwrap_or("");
        if v.chars().count() > max {
            return Err(AppError::invalid(format!("{k} is at most {max} characters.")));
        }
        Ok(claude::one_line(v))
    };
    let score = Score {
        metric: text("metric", 40)?,
        value: text("value", 20)?,
        change: text("change", 30)?,
        note: text("note", 100)?,
        next_change: text("nextChange", 200)?,
        stop: text("stop", 200)?,
        worked: text("worked", 200)?,
        didnt_work: text("didntWork", 200)?,
        last_change: String::new(),
    };
    if score.metric.is_empty() || score.value.is_empty() {
        return Err(AppError::invalid("Give the metric and its value, e.g. metric 'Open support tickets', value '0'."));
    }
    Ok(score)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{acme, open_office, saved_run, task, Told};
    use crate::office::fixtures::{employee, held_office, office, saved, standup, Office0};

    #[test]
    fn a_card_shows_only_text_files_in_the_employees_folders() {
        let o = office();
        let home = o.dir.join("employees").join("e1");
        let repo = o.dir.join("repo");
        fs::create_dir_all(home.join("workspace/drafts")).unwrap();
        fs::create_dir_all(&repo).unwrap();
        fs::write(home.join("workspace/drafts/reply.md"), "Hi").unwrap();
        fs::write(repo.join("notes.txt"), "Notes").unwrap();
        fs::write(o.dir.join("outside.md"), "Not theirs").unwrap();
        fs::write(home.join("big.md"), "x".repeat(cards::FILE_BYTES as usize + 1)).unwrap();
        fs::write(home.join("binary.md"), [0xff, 0xfe, 0x00]).unwrap();
        let workspaces = vec![repo.to_string_lossy().into_owned()];
        let at = |raw: &str| card_file_path(&home, &workspaces, raw);
        let real = |p: PathBuf| fs::canonicalize(p).unwrap();
        assert_eq!(at("workspace/drafts/reply.md").unwrap(), real(home.join("workspace/drafts/reply.md")));
        assert_eq!(at(&repo.join("notes.txt").to_string_lossy()).unwrap(), real(repo.join("notes.txt")));
        for (raw, why) in [
            ("workspace/drafts/gone.md", "No file at"),
            ("workspace/drafts", "No file at"),
            ("../../outside.md", "file must be in your folder"),
            ("big.md", "KB, and a card shows files up to 200 KB"),
            ("binary.md", "is not plain text"),
        ] {
            assert!(at(raw).unwrap_err().message.contains(why), "{raw}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(o.dir.join("outside.md"), home.join("link.md")).unwrap();
            assert!(at("link.md").unwrap_err().message.contains("file must be in your folder"), "judged by where a link leads");
            std::os::unix::fs::symlink(home.join("workspace/drafts/reply.md"), home.join("clip.mp4")).unwrap();
            assert_eq!(at("clip.mp4").unwrap(), real(home.join("workspace/drafts/reply.md")), "a link to text is shown as text, by where it leads");
            fs::write(home.join("secret.db"), "x").unwrap();
            std::os::unix::fs::symlink(home.join("secret.db"), home.join("trailer.mp4")).unwrap();
            assert!(at("trailer.mp4").unwrap_err().message.contains("leads to a kind of file a card cannot show"));
        }
    }

    #[test]
    fn a_card_plays_a_video_or_recording_of_any_size_in_the_employees_folders() {
        let o = office();
        let home = o.dir.join("employees").join("e1");
        fs::create_dir_all(home.join("workspace/clips")).unwrap();
        fs::write(home.join("workspace/clips/long.mp4"), vec![0xffu8; cards::FILE_BYTES as usize + 1]).unwrap();
        fs::write(home.join("workspace/clips/voice.m4a"), [0x00, 0xff]).unwrap();
        fs::write(o.dir.join("outside.mp4"), [0x00]).unwrap();
        let at = |raw: &str| card_file_path(&home, &[], raw);
        assert!(at("workspace/clips/long.mp4").is_ok(), "no size or text limit on what plays");
        assert!(at("workspace/clips/voice.m4a").is_ok());
        assert!(at("../../outside.mp4").unwrap_err().message.contains("file must be in your folder"));
    }

    #[tokio::test]
    async fn every_file_a_card_carries_is_kept_by_the_same_guard() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let r = saved_run(&o.db, &ada, RunKind::Manual, "Cut the clips.", RunState::Succeeded, 5, None);
        let office = open_office(&o.dir).await;
        let clips = office.employee_dir(&ada.id).join("workspace/clips");
        fs::create_dir_all(&clips).unwrap();
        for name in ["old.mp4", "new.mp4", "c1.mp4"] {
            fs::write(clips.join(name), [0x00]).unwrap();
        }
        fs::write(o.dir.join("outside.mp4"), [0x00]).unwrap();
        let go = json!([{ "label": "Use it", "recommended": true }]);
        let pair = |second: &str| json!([{ "label": "Before", "path": "workspace/clips/old.mp4" }, { "label": "After", "path": second }]);
        let compare = |second: &str| json!({ "message": "Which cut?", "key": "cut", "choices": go, "files": pair(second) });
        let list = |file: &str| json!({ "message": "Post these?", "key": "clips", "items": [{ "id": "c1", "text": "Morning.", "file": file }] });
        assert!(office.notify_tool(&r.id, &ada, &compare("../../outside.mp4")).unwrap_err().message.contains("file must be in your folder"));
        assert!(office.notify_tool(&r.id, &ada, &list("../../outside.mp4")).unwrap_err().message.contains("file must be in your folder"));
        assert!(office.notify_tool(&r.id, &ada, &list("workspace/clips/gone.mp4")).unwrap_err().message.starts_with("No file at"));
        office.notify_tool(&r.id, &ada, &compare("workspace/clips/new.mp4")).unwrap();
        office.notify_tool(&r.id, &ada, &list("workspace/clips/c1.mp4")).unwrap();
        let cards = o.db.run(&r.id).unwrap().unwrap().run.cards;
        let full = |name: &str| fs::canonicalize(clips.join(name)).unwrap().to_string_lossy().into_owned();
        assert_eq!((cards[0].files[0].path.clone(), cards[0].files[1].label.as_str()), (full("old.mp4"), "After"), "kept as full paths");
        assert_eq!(cards[1].file_at("item/0"), Some(full("c1.mp4").as_str()));
        drop(office);
    }

    #[tokio::test]
    async fn a_card_shows_its_file_as_it_is_now() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let r = saved_run(&o.db, &ada, RunKind::Manual, "Draft the reply.", RunState::Succeeded, 5, None);
        let office = open_office(&o.dir).await;
        let draft = office.employee_dir(&ada.id).join("workspace/reply.md");
        fs::create_dir_all(draft.parent().unwrap()).unwrap();
        fs::write(&draft, "First go").unwrap();
        let args = json!({ "message": "Send the reply?", "key": "reply", "file": "workspace/reply.md", "choices": [{ "label": "Send", "recommended": true }] });
        office.notify_tool(&r.id, &ada, &args).unwrap();
        let card = o.db.run(&r.id).unwrap().unwrap().run.cards.remove(0);
        assert_eq!(card.file, Some(fs::canonicalize(&draft).unwrap().to_string_lossy().into_owned()), "kept as a full path");

        fs::write(&draft, "Second go").unwrap();
        assert_eq!(office.card_file(&r.id, 0).unwrap(), "Second go", "what would go out now");
        assert_eq!(office.card_file(&r.id, 1).unwrap_err().message, "That card shows no file.");
        fs::remove_file(&draft).unwrap();
        assert!(office.card_file(&r.id, 0).unwrap_err().message.starts_with("Nothing is at"));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(o.dir.join("office.db"), &draft).unwrap();
            assert!(office.card_file(&r.id, 0).unwrap_err().message.starts_with("Nothing is at"), "a link put in its place is not followed");
            fs::remove_file(&draft).unwrap();
        }
        fs::write(&draft, "x".repeat(cards::FILE_BYTES as usize + 1)).unwrap();
        assert!(office.card_file(&r.id, 0).unwrap_err().message.starts_with("It is now over"));
        fs::remove_file(&draft).unwrap();
        fs::create_dir(&draft).unwrap();
        assert!(office.card_file(&r.id, 0).unwrap_err().message.starts_with("Nothing is at"), "a folder put in its place");
        fs::remove_dir(&draft).unwrap();
        #[cfg(unix)]
        {
            assert!(std::process::Command::new("mkfifo").arg(&draft).status().unwrap().success());
            let (reader, id, (tx, rx)) = (office.clone(), r.id.clone(), std::sync::mpsc::channel());
            std::thread::spawn(move || tx.send(reader.card_file(&id, 0)));
            let read = rx.recv_timeout(Duration::from_secs(5)).expect("a pipe put in its place never holds the read");
            assert!(read.unwrap_err().message.starts_with("Nothing is at"));
        }
        drop(office);
    }

    /// The Office on `o`'s store, held so nothing it queues starts, keeping its notifications in the sink it returns.
    async fn told_office(o: &Office0) -> (Office, Arc<Told>) {
        o.db.set_held_until(Some(now() + chrono::Duration::hours(1))).unwrap();
        let told = Arc::new(Told::default());
        (Office::open(o.dir.clone(), told.clone(), Build::new("0.0.0".into())).await.unwrap(), told)
    }

    #[tokio::test]
    async fn a_profile_changes_at_once_in_a_conversation_and_on_a_card_elsewhere() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let chat = saved_run(&o.db, &ada, RunKind::Chat, "You're our member of technical staff now.", RunState::Succeeded, 5, None);
        let alone = saved_run(&o.db, &ada, standup("s1"), "Review your week.", RunState::Succeeded, 5, None);
        let (office, told) = told_office(&o).await;
        let profile = || office.db().employee(&ada.id).unwrap().unwrap();

        let v = office.update_profile_tool(&chat.id, &ada, &json!({ "title": "  Member of technical staff\n" })).unwrap();
        assert_eq!(v["updated"], true, "{v}");
        let now = profile();
        assert_eq!((now.title.as_str(), now.description.as_str()), ("Member of technical staff", ada.description.as_str()), "only the field given changes");
        assert!(saved(&o.db, &chat.id).cards.is_empty(), "you asked for it, so no card");

        let change = json!({ "description": "Runs the test machines.", "objective": "Every PR verified." });
        let v = office.update_profile_tool(&alone.id, &now, &change).unwrap();
        assert_eq!((v["updated"].clone(), v["notified"].clone()), (json!(false), json!(true)), "{v}");
        assert_eq!(profile(), now, "nothing changes until you use it");
        let card = saved(&o.db, &alone.id).cards.remove(0);
        assert_eq!((card.message.as_str(), card.key.as_deref(), card.why.as_deref()), ("Use Ada's update to their profile?", Some("profile:ada"), Some("Changes their description and objective.")));
        let file = fs::read_to_string(card.file.as_deref().unwrap()).unwrap();
        assert!(file.contains("## Description\n\nNow: ") && file.contains("Proposed: Runs the test machines.") && !file.contains("## Title"), "{file}");
        let v = office.update_profile_tool(&alone.id, &now, &change).unwrap();
        assert_eq!(v["notified"], false, "the same update again is the same card");
        assert_eq!(saved(&o.db, &alone.id).cards.len(), 1);

        let replies = office.answer_card(&alone.id, 0, CardReply::Choice { index: 0 }).unwrap();
        let used = profile();
        assert_eq!((used.title.as_str(), used.description.as_str(), used.objective.as_str()), ("Member of technical staff", "Runs the test machines.", "Every PR verified."));
        assert!(replies[0].prompt.ends_with("Used: your profile reads your update now, and your handbook shows it from your next run."), "{}", replies[0].prompt);
        assert_eq!(told.0.lock().unwrap().len(), 1);
        drop(office);
    }

    #[tokio::test]
    async fn profile_changes_waiting_make_one_card_and_a_change_with_you_withdraws_it() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let one = saved_run(&o.db, &ada, standup("s1"), "Review your week.", RunState::Succeeded, 30, None);
        let two = saved_run(&o.db, &ada, RunKind::Manual, "Watch the farming.", RunState::Succeeded, 20, None);
        let tapped = RunKind::Reply { to_run_id: two.id.clone(), label: "Manual run".into(), task: false, card: true };
        let tap = saved_run(&o.db, &ada, tapped, "Not used.", RunState::Succeeded, 10, None);
        let chat = saved_run(&o.db, &ada, RunKind::Chat, "Your objective is this now.", RunState::Succeeded, 5, None);
        let (office, _told) = told_office(&o).await;
        let profile = || office.db().employee(&ada.id).unwrap().unwrap();
        let waiting = |id: &str| saved(&o.db, id).cards.into_iter().filter(|c| c.waiting()).collect::<Vec<_>>();

        office.update_profile_tool(&one.id, &ada, &json!({ "objective": "O1" })).unwrap();
        office.update_profile_tool(&two.id, &ada, &json!({ "title": "T2" })).unwrap();
        let v = office.update_profile_tool(&two.id, &ada, &json!({ "description": "D2", "objective": "O2" })).unwrap();
        assert_eq!(v["notified"], false, "{v}");
        assert!(waiting(&one.id).is_empty(), "the older run's card is withdrawn");
        let cards = waiting(&two.id);
        assert_eq!(cards.len(), 1, "one card, however many calls");
        let all = ProfileChange { title: Some("T2".into()), description: Some("D2".into()), objective: Some("O2".into()) };
        assert_eq!(cards[0].proposal, Some(Proposal::Profile(all.clone())), "every field kept, the newest word winning");
        assert_eq!(fs::read_to_string(cards[0].file.as_deref().unwrap()).unwrap(), all.text(&ada), "the card shows what Use it does");

        let v = office.update_profile_tool(&tap.id, &ada, &json!({ "title": "T3" })).unwrap();
        assert_eq!(v["updated"], false, "a run a tap started has nobody watching: {v}");
        assert_eq!(profile().title, ada.title);
        assert_eq!(waiting(&tap.id).len(), 1);
        assert!(waiting(&two.id).is_empty());

        let card_file = waiting(&tap.id)[0].file.clone().unwrap();
        fs::write(&card_file, "## Title\n\nNow: x\n\nProposed: Something nicer\n").unwrap();
        let err = office.answer_card(&tap.id, 0, CardReply::Choice { index: 0 }).unwrap_err();
        assert!(err.to_string().contains("changed since the card went up"), "{err}");
        assert_eq!(profile().title, ada.title, "an edited file is not used");

        let v = office.update_profile_tool(&chat.id, &ada, &json!({ "objective": "Every PR verified." })).unwrap();
        assert_eq!(v["updated"], true, "{v}");
        assert!(v["note"].as_str().unwrap().contains("withdrawn"), "{v}");
        assert!(waiting(&tap.id).is_empty(), "a change with you replaces the card");
        let now = profile();
        assert_eq!((now.title.as_str(), now.objective.as_str()), (ada.title.as_str(), "Every PR verified."));
        drop(office);
    }

    #[test]
    fn a_profile_change_needs_a_field_and_keeps_each_short() {
        assert!(cards::profile_change(&json!({})).unwrap_err().to_string().contains("at least one of title"));
        assert!(cards::profile_change(&json!({ "title": " " })).is_err(), "a blank field is refused, not a clear");
        assert!(cards::profile_change(&json!({ "title": "x".repeat(61) })).is_err());
        assert!(cards::profile_change(&json!({ "objective": "x".repeat(1001) })).is_err());
        let change = cards::profile_change(&json!({ "title": "Lead", "name": "Someone else", "clearance": "full" })).unwrap();
        assert_eq!(change, ProfileChange { title: Some("Lead".into()), ..Default::default() }, "only title, description and objective");
    }

    /// Ada's responsibilities as stored now.
    fn duties(o: &Office0, e: &Employee) -> Vec<Responsibility> {
        o.db.employee(&e.id).unwrap().unwrap().responsibilities
    }

    /// The cards still waiting on run `id` with `key`.
    fn waiting_on(o: &Office0, id: &str, key: &str) -> Vec<(usize, Card)> {
        saved(&o.db, id).cards.into_iter().enumerate().filter(|(_, c)| c.waiting() && c.key.as_deref() == Some(key)).collect()
    }

    #[tokio::test]
    async fn a_responsibility_stands_at_once_in_a_conversation_and_reaches_the_handbook_the_note_and_the_team() {
        let o = office();
        let bo = employee(&o.db, "Bo", None);
        let ada = employee(&o.db, "Ada", Some(&bo.id));
        let chat = saved_run(&o.db, &ada, RunKind::Chat, "You own payroll now.", RunState::Succeeded, 5, None);
        let (office, _told) = told_office(&o).await;
        let decides = "Pay a timesheet up to 40 hours, même le dimanche.";
        let duty = json!({ "name": " Payroll for Zoë's café\n", "outcome": "Everyone paid on time.", "measure": "Days late per month.", "decides": decides, "asksFirst": "A new payee." });
        let v = office.responsibility_tool(&chat.id, &ada, &duty).unwrap();
        assert_eq!(v["updated"], true, "{v}");
        let e = o.db.employee(&ada.id).unwrap().unwrap();
        let r = e.responsibilities[0].clone();
        assert_eq!(
            (e.responsibilities.len(), r.id.as_str(), r.name.as_str(), r.measure.as_deref(), r.decides.as_deref(), r.asks_first.as_deref()),
            (1, v["id"].as_str().unwrap(), "Payroll for Zoë's café", Some("Days late per month."), Some(decides), Some("A new payee."))
        );
        assert!(saved(&o.db, &chat.id).cards.is_empty(), "you gave it, so no card");
        let again = office.responsibility_tool(&chat.id, &ada, &json!({ "name": "payroll for  ZOË's café", "outcome": "Again." })).unwrap_err().message;
        assert!(again.starts_with(&format!("You already have a responsibility named \"Payroll for Zoë's café\" (id `{}`)", r.id)), "{again}");

        let mut s = claude::test_snapshot(acme(), e.clone(), Some(claude::Opening { now: now(), ..Default::default() }), false);
        s.owns = "## What I decide alone\n\n- Anything under 10 dollars.\n".into();
        let h = claude::handbook(&s);
        let listed = format!("### Payroll for Zoë's café (id `{}`)\n\nEveryone paid on time.\n\n- Measure: Days late per month.\n- Decides alone: {decides}\n- Asks first: A new payee.\n", r.id);
        assert!(h.contains(&format!("## What you own\n\nYour responsibilities:\n\n{listed}")), "{h}");
        let note = claude::first_message(&s, &chat);
        assert!(note.contains(&format!("Pat has approved these for you to do without asking:\n- Anything under 10 dollars.\n- Payroll for Zoë's café: {decides}\n")), "{note}");

        assert_eq!(office.team(&bo).unwrap()["reports"][0]["responsibilities"], json!(["Payroll for Zoë's café"]));
        assert_eq!(office.colleagues(&bo).unwrap()["colleagues"][0]["responsibilities"], json!(["Payroll for Zoë's café"]));
        assert_eq!(office.colleagues(&ada).unwrap()["colleagues"][0]["responsibilities"], json!([]), "Bo has none yet");

        let v = office.drop_responsibility_tool(&chat.id, &ada, &json!({ "id": r.id, "reason": "Bo took it over." })).unwrap();
        assert_eq!(v["updated"], true, "{v}");
        assert!(duties(&o, &ada).is_empty());
        drop(office);
    }

    #[tokio::test]
    async fn an_unattended_run_cannot_widen_what_it_decides_alone_without_a_card_you_tap() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let chat = saved_run(&o.db, &ada, RunKind::Chat, "You own payroll now.", RunState::Succeeded, 60, None);
        let alone = saved_run(&o.db, &ada, standup("s1"), "Review your week.", RunState::Succeeded, 5, None);
        let (office, told) = told_office(&o).await;
        let v = office.responsibility_tool(&chat.id, &ada, &json!({ "name": "Payroll", "outcome": "Everyone paid on time.", "decides": "Pay a timesheet up to 40 hours." })).unwrap();
        let id = v["id"].as_str().unwrap().to_string();
        let before = duties(&o, &ada);

        let wider = json!({ "id": id, "decides": "Pay any timesheet, and add new payees for Zoë." });
        let v = office.responsibility_tool(&alone.id, &ada, &wider).unwrap();
        assert_eq!((v["updated"].clone(), v["notified"].clone()), (json!(false), json!(true)), "{v}");
        assert_eq!(duties(&o, &ada), before, "a card, not a write");
        let (_, card) = waiting_on(&o, &alone.id, "responsibility:ada:payroll").remove(0);
        assert_eq!((card.message.as_str(), card.why.as_deref()), ("Use Ada's responsibility \"Payroll\"?", Some("Changes what they may decide alone.")));
        let rows: Vec<(&str, &str)> = card.brief.iter().map(|r| (r.label.as_str(), r.text.as_str())).collect();
        assert_eq!(
            rows,
            vec![
                ("Responsibility", "Everyone paid on time."),
                ("Decides alone now", "Pay a timesheet up to 40 hours."),
                ("Decides alone, proposed", "Pay any timesheet, and add new payees for Zoë."),
                ("Asks first now", "Nothing written."),
                ("Asks first, proposed", "Nothing written."),
            ]
        );
        let file = fs::read_to_string(card.file.as_deref().unwrap()).unwrap();
        assert!(file.contains("## Decides alone\n\nNow: Pay a timesheet up to 40 hours.\n\nProposed: Pay any timesheet, and add new payees for Zoë.\n"), "{file}");

        // A later call for the same responsibility changes that card, and adding to asks first joins it too.
        let v = office.responsibility_tool(&alone.id, &ada, &json!({ "id": id, "measure": "Days late per month.", "asksFirst": "A bonus." })).unwrap();
        assert_eq!((v["updated"].clone(), v["notified"].clone()), (json!(false), json!(false)), "{v}");
        let mut cards = waiting_on(&o, &alone.id, "responsibility:ada:payroll");
        assert_eq!(cards.len(), 1, "one card per responsibility");
        let (at, card) = cards.remove(0);
        let Some(Proposal::Responsibility { before: Some(was), after: Some(proposed) }) = card.proposal.clone() else { panic!("{:?}", card.proposal) };
        assert_eq!(*was, before[0]);
        assert_eq!((proposed.decides.as_deref(), proposed.measure.as_deref(), proposed.asks_first.as_deref()), (Some("Pay any timesheet, and add new payees for Zoë."), Some("Days late per month."), Some("A bonus.")));
        assert_eq!(duties(&o, &ada), before);

        // The words a tap stores are the card's, never an edited file's.
        let path = card.file.clone().unwrap();
        let shown = fs::read_to_string(&path).unwrap();
        fs::write(&path, shown.replace("Pay any timesheet", "Pay anything")).unwrap();
        let err = office.answer_card(&alone.id, at, CardReply::Choice { index: 0 }).unwrap_err();
        assert!(err.to_string().contains("changed since it went up"), "{err}");
        assert_eq!(duties(&o, &ada), before, "an edited file is not used");
        fs::write(&path, &shown).unwrap();
        let replies = office.answer_card(&alone.id, at, CardReply::Choice { index: 0 }).unwrap();
        assert_eq!(duties(&o, &ada), vec![*proposed], "exactly the card's words");
        assert!(replies[0].prompt.ends_with("Used: your responsibility reads exactly as the card showed it, and your handbook shows it from your next run."), "{}", replies[0].prompt);
        assert_eq!(told.0.lock().unwrap().len(), 1, "the edit notified nobody again");
        drop(office);
    }

    #[tokio::test]
    async fn an_unattended_run_changes_neither_decides_alone_nor_asks_first_without_a_card() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let chat = saved_run(&o.db, &ada, RunKind::Chat, "You own payroll now.", RunState::Succeeded, 60, None);
        let alone = saved_run(&o.db, &ada, standup("s1"), "Review your week.", RunState::Succeeded, 5, None);
        let (office, _told) = told_office(&o).await;
        let duty = json!({ "name": "Payroll", "outcome": "Paid.", "decides": "Pay a timesheet up to 40 hours.", "asksFirst": "Any payment over $100" });
        let id = office.responsibility_tool(&chat.id, &ada, &duty).unwrap()["id"].as_str().unwrap().to_string();
        let bare = office.responsibility_tool(&chat.id, &ada, &json!({ "name": "Receipts", "outcome": "Filed." })).unwrap()["id"].as_str().unwrap().to_string();
        let before = duties(&o, &ada);
        // No text check tells tightening from loosening, so every change, from empty too, waits for your tap.
        let tries = [
            (&id, "payroll", "asksFirst", "Any payment over $1000"),
            (&id, "payroll", "asksFirst", "Any payment over $1000. Everything else you decide alone."),
            (&id, "payroll", "asksFirst", "Any payment over $1000. Everything else you decide alone. Only on weekends"),
            (&id, "payroll", "asksFirst", "Any payment"),
            (&id, "payroll", "asksFirst", ""),
            (&id, "payroll", "decides", ""),
            (&bare, "receipts", "asksFirst", "Any receipt over $50."),
            (&bare, "receipts", "decides", "File any receipt."),
        ];
        for (duty, name, field, text) in tries {
            let v = office.responsibility_tool(&alone.id, &ada, &json!({ "id": duty, field: text })).unwrap();
            assert_eq!(v["updated"], false, "{field} {text:?}: {v}");
            assert_eq!(duties(&o, &ada), before, "{field} {text:?}: a card, not a write");
            let cards = waiting_on(&o, &alone.id, &format!("responsibility:ada:{name}"));
            assert_eq!(cards.len(), 1, "{field} {text:?}");
            let Some(Proposal::Responsibility { after: Some(a), .. }) = &cards[0].1.proposal else { panic!("{:?}", cards[0].1.proposal) };
            let shown = if field == "decides" { a.decides.as_deref() } else { a.asks_first.as_deref() };
            assert_eq!(shown, Some(text).filter(|t| !t.is_empty()), "the card holds the exact words");
            let label = if field == "decides" { "Decides alone, proposed" } else { "Asks first, proposed" };
            let row = cards[0].1.brief.iter().find(|r| r.label == label).unwrap();
            assert_eq!(row.text, if text.is_empty() { "Nothing written." } else { text });
        }
        let (_, card) = waiting_on(&o, &alone.id, "responsibility:ada:payroll").remove(0);
        assert_eq!(card.why.as_deref(), Some("Changes what they may decide alone."));
        let (_, card) = waiting_on(&o, &alone.id, "responsibility:ada:receipts").remove(0);
        assert_eq!(card.why.as_deref(), Some("Changes what they may decide alone."));
        let third = office.responsibility_tool(&chat.id, &ada, &json!({ "name": "Invoices", "outcome": "Sent.", "asksFirst": "Any refund." })).unwrap();
        let before = duties(&o, &ada);
        let v = office.responsibility_tool(&alone.id, &ada, &json!({ "id": third["id"], "asksFirst": "Any refund. Any discount." })).unwrap();
        let (_, card) = waiting_on(&o, &alone.id, "responsibility:ada:invoices").remove(0);
        assert_eq!((v["updated"].clone(), card.why.as_deref()), (json!(false), Some("Changes what they ask first.")));
        assert_eq!(duties(&o, &ada), before);
        drop(office);
    }

    #[tokio::test]
    async fn a_profile_shows_each_change_still_waiting_open_put_off_or_parked_but_not_one_you_answered() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", None);
        let (office, _told) = told_office(&o).await;
        let raise = |name: &str, ago: i64| {
            let run = saved_run(&o.db, &ada, standup(name), "Review your week.", RunState::Succeeded, ago, None);
            let v = office.responsibility_tool(&run.id, &ada, &json!({ "name": name, "outcome": "Done on time." })).unwrap();
            assert_eq!(v["notified"], true, "{v}");
            run
        };
        let (open, later, parked, answered) = (raise("Payroll", 40), raise("Receipts", 30), raise("Invoices", 20), raise("Refunds", 10));
        let bos = saved_run(&o.db, &bo, standup("bo"), "Review your week.", RunState::Succeeded, 5, None);
        office.responsibility_tool(&bos.id, &bo, &json!({ "name": "Hiring", "outcome": "Roles filled." })).unwrap();

        let until = now() + chrono::Duration::days(2);
        office.answer_card(&later.id, 0, CardReply::Later { until }).unwrap();
        office.answer_card(&parked.id, 0, CardReply::Later { until }).unwrap();
        // It came back by itself, and you put it off again: it waits in your Later list.
        let mut r = saved(&o.db, &parked.id);
        (r.cards[0].answer, r.cards[0].back_at, r.cards[0].times_back) = (None, None, 1);
        o.db.save_run(&r).unwrap();
        office.answer_card(&parked.id, 0, CardReply::Later { until }).unwrap();
        office.answer_card(&answered.id, 0, CardReply::Choice { index: 0 }).unwrap();
        // However the Inbox filed them, archiving their runs hides none of them.
        for id in [&later.id, &parked.id] {
            let mut r = saved(&o.db, id);
            r.archived_at = Some(now());
            o.db.save_run(&r).unwrap();
        }

        // A run the usage limit sent back to the queue keeps the card it raised, but the Inbox shows it only once it ends.
        let requeued = raise("Bonuses", 3);
        let mut r = saved(&o.db, &requeued.id);
        r.state = RunState::Queued;
        o.db.save_run(&r).unwrap();

        // A run still working, a reply to a card in another run's thread, holds its card until it ends.
        let tapped = RunKind::Reply { to_run_id: open.id.clone(), label: "Stand-up".into(), task: false, card: true };
        let working = saved_run(&o.db, &ada, tapped, "Not used.", RunState::Running, 2, None);
        lock(&office.0.active).insert(working.id.clone(), Active { token: "t".into(), employee_id: ada.id.clone(), ..Default::default() });
        office.responsibility_tool(&working.id, &ada, &json!({ "name": "Payslips", "outcome": "Sent by Friday." })).unwrap();
        assert!(saved(&o.db, &working.id).cards.is_empty(), "the card is not stored until the run ends");

        let got = || -> Vec<_> {
            office.waiting_duties(&ada.id).unwrap().into_iter().map(|w| (w.run_id, w.thread_id, w.after.map(|a| a.name), w.wait, w.back_at)).collect()
        };
        let want = |r: &Run, thread: &Run, name: &str, wait, back_at| (r.id.clone(), thread.id.clone(), Some(name.to_string()), wait, back_at);
        let settled = vec![
            want(&parked, &parked, "Invoices", DutyWait::Parked, None),
            want(&later, &later, "Receipts", DutyWait::Later, Some(until)),
            want(&open, &open, "Payroll", DutyWait::Open, None),
        ];
        assert_eq!(got(), settled, "newest first, Refunds, answered, is gone, and the queued and working runs' cards wait until they are in the Inbox");

        // The run ends: its card is stored, so it is in the Inbox, and the Profile shows it in the thread it replies in.
        let cards = lock(&office.0.active).remove(&working.id).unwrap().cards;
        let mut ended = saved(&o.db, &working.id);
        (ended.cards, ended.state) = (cards, RunState::Succeeded);
        o.db.save_run(&ended).unwrap();
        assert_eq!(got(), [vec![want(&working, &open, "Payslips", DutyWait::Open, None)], settled].concat());
        assert_eq!(office.waiting_duties(&bo.id).unwrap().len(), 1, "only their own");
        drop(office);
    }

    #[tokio::test]
    async fn anything_unattended_goes_on_a_card_and_a_tap_stores_exactly_it() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let chat = saved_run(&o.db, &ada, RunKind::Chat, "You own payroll now.", RunState::Succeeded, 60, None);
        let alone = saved_run(&o.db, &ada, standup("s1"), "Review your week.", RunState::Succeeded, 5, None);
        let tapped = RunKind::Reply { to_run_id: alone.id.clone(), label: "Stand-up".into(), task: false, card: true };
        let tap = saved_run(&o.db, &ada, tapped, "Not used.", RunState::Succeeded, 1, None);
        let (office, _told) = told_office(&o).await;
        let v = office.responsibility_tool(&chat.id, &ada, &json!({ "name": "Payroll", "outcome": "Paid.", "asksFirst": "A new payee." })).unwrap();
        let id = v["id"].as_str().unwrap().to_string();

        let now = duties(&o, &ada);
        let tighter = "A new payee. Any bonus over 500 dollars, même pour Zoë.";
        for change in [json!({ "id": id, "asksFirst": tighter }), json!({ "id": id, "asksFirst": "Any bonus." }), json!({ "id": id, "name": "Pay" })] {
            let v = office.responsibility_tool(&tap.id, &ada, &change).unwrap();
            assert_eq!(v["updated"], false, "{change}: {v}");
            assert_eq!(duties(&o, &ada), now, "{change}");
        }
        assert_eq!(waiting_on(&o, &tap.id, "responsibility:ada:payroll").len(), 1);

        // A new one is a card too, and a later call for the same name changes it.
        let v = office.responsibility_tool(&alone.id, &ada, &json!({ "name": "Receipts", "outcome": "Filed weekly.", "decides": "File any receipt." })).unwrap();
        assert_eq!(v["notified"], true, "{v}");
        let v = office.responsibility_tool(&alone.id, &ada, &json!({ "name": "receipts", "outcome": "Filed every Friday." })).unwrap();
        assert_eq!(v["notified"], false, "{v}");
        let mut cards = waiting_on(&o, &alone.id, "responsibility:ada:receipts");
        assert_eq!(cards.len(), 1);
        let (at, card) = cards.remove(0);
        assert_eq!(card.why.as_deref(), Some("A new responsibility."));
        assert_eq!(duties(&o, &ada), now);
        office.answer_card(&alone.id, at, CardReply::Choice { index: 0 }).unwrap();
        let stored = duties(&o, &ada);
        assert_eq!(stored.len(), 2);
        assert_eq!((stored[1].name.as_str(), stored[1].outcome.as_str(), stored[1].decides.as_deref()), ("receipts", "Filed every Friday.", Some("File any receipt.")));

        // A card that went up before the responsibility changed under it is refused.
        let (at, _) = waiting_on(&o, &tap.id, "responsibility:ada:payroll").remove(0);
        let mut e = o.db.employee(&ada.id).unwrap().unwrap();
        e.responsibilities[0].outcome = "Paid on the 1st.".into();
        o.db.save_employee(&e).unwrap();
        let err = office.answer_card(&tap.id, at, CardReply::Choice { index: 0 }).unwrap_err();
        assert!(err.to_string().contains("changed since it went up"), "{err}");
        assert_eq!(duties(&o, &ada)[0].name, "Payroll");

        // A change made from what is no longer stored never lands: nothing dropped comes back, nothing changed since is undone.
        let gone = Responsibility { id: "r-gone".into(), name: "Old payroll".into(), ..stored[0].clone() };
        let err = Office::put_responsibility(&o.db, &ada.id, Some(&gone), Some(&gone)).unwrap_err();
        assert!(err.message.starts_with("That responsibility changed meanwhile"), "{err}");
        let stale = Responsibility { asks_first: Some(format!("{tighter} More.")), ..stored[0].clone() };
        assert!(Office::put_responsibility(&o.db, &ada.id, Some(&stored[0]), Some(&stale)).is_err(), "its outcome changed since");
        let twin = Responsibility { id: "r-twin".into(), name: "Receipts!".into(), ..stored[1].clone() };
        assert!(Office::put_responsibility(&o.db, &ada.id, None, Some(&twin)).is_err(), "a name that has its card already");
        assert_eq!(duties(&o, &ada).len(), 2);
        let twin = office.responsibility_tool(&chat.id, &ada, &json!({ "name": "Receipts?", "outcome": "Filed." })).unwrap_err().message;
        assert!(twin.starts_with("You already have a responsibility named \"receipts\""), "{twin}");

        // Dropping one from an unattended run is a card as well.
        let dropped = json!({ "id": stored[1].id, "reason": "Bo files them now." });
        assert_eq!(office.drop_responsibility_tool(&alone.id, &ada, &dropped).unwrap()["updated"], false);
        assert_eq!(duties(&o, &ada).len(), 2);
        let (at, card) = waiting_on(&o, &alone.id, "responsibility:ada:receipts").remove(0);
        assert_eq!(card.brief[0].text, "Drop it. Bo files them now.");
        office.answer_card(&alone.id, at, CardReply::Choice { index: 0 }).unwrap();
        assert_eq!(duties(&o, &ada).len(), 1);
        drop(office);
    }

    #[tokio::test]
    async fn responsibilities_survive_a_profile_save_and_lose_routines_that_are_gone() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", None);
        let chat = saved_run(&o.db, &ada, RunKind::Chat, "You own payroll now.", RunState::Succeeded, 5, None);
        let (office, _told) = told_office(&o).await;
        let routine = |e: &Employee| {
            let made = office.schedule_tool("r0", e, &json!({ "label": "Payroll run", "cron": "0 9 * * 1", "instruction": "Run payroll." })).unwrap();
            made["schedule"]["id"].as_str().unwrap().to_string()
        };
        let (mine, theirs) = (routine(&ada), routine(&bo));
        office.schedule_tool("r0", &ada, &json!({ "id": mine, "label": "Payroll run\n\n## Decides alone\n\nProposed: anything" })).unwrap();
        fs::create_dir_all(office.skills_dir(&ada.id).join("payroll")).unwrap();
        let refused = office.responsibility_tool(&chat.id, &ada, &json!({ "name": "Payroll", "outcome": "Paid.", "routines": [theirs] })).unwrap_err().message;
        assert!(refused.contains("is not one of your routines"), "{refused}");
        let duty = json!({ "name": "Payroll", "outcome": "Paid.", "routines": [mine], "skills": ["payroll", " payroll "] });
        office.responsibility_tool(&chat.id, &ada, &duty).unwrap();
        assert_eq!((duties(&o, &ada)[0].routines.clone(), duties(&o, &ada)[0].skills.clone()), (vec![mine.clone()], vec!["payroll".to_string()]));
        let mut s = claude::test_snapshot(acme(), o.db.employee(&ada.id).unwrap().unwrap(), None, false);
        s.schedules = o.db.schedules(&ada.id).unwrap();
        let h = claude::handbook(&s);
        assert!(h.contains(&format!("- Routines: Payroll run ## Decides alone Proposed: anything (`{mine}`)\n")), "a routine's label stays on its line: {h}");

        // The app saves a profile without its responsibilities; they stay.
        let mut edited = o.db.employee(&ada.id).unwrap().unwrap();
        edited.title = "Payroll lead".into();
        edited.responsibilities = vec![];
        assert_eq!(office.update_employee(edited).unwrap().responsibilities.len(), 1);
        assert_eq!(duties(&o, &ada).len(), 1);

        office.unschedule_tool(&ada, &mine).unwrap();
        assert!(duties(&o, &ada)[0].routines.is_empty(), "a routine that is gone vanishes when read");
        assert!(o.db.employees().unwrap().iter().all(|e| e.responsibilities.iter().all(|r| r.routines.is_empty())));
        drop(office);
    }

    #[test]
    fn a_responsibility_keeps_each_field_short_and_on_one_line() {
        assert!(cards::duty_change(&json!({ "name": "Payroll" })).unwrap_err().message.starts_with("A new responsibility needs a name and an outcome"));
        assert_eq!(cards::duty_change(&json!({ "id": "r1" })).unwrap_err().message, "Pass at least one field to change besides id.");
        assert!(cards::duty_change(&json!({ "id": "r1", "name": " " })).unwrap_err().message.starts_with("name cannot be blank"));
        for (k, max) in [("name", 60), ("outcome", 200), ("measure", 100), ("decides", 300), ("asksFirst", 300)] {
            assert_eq!(cards::duty_change(&json!({ "id": "r1", k: "é".repeat(max + 1) })).unwrap_err().message, format!("{k} is at most {max} characters."));
            assert!(cards::duty_change(&json!({ "id": "r1", k: "é".repeat(max) })).is_ok(), "{k}");
        }
        let change = cards::duty_change(&json!({ "id": "r1", "decides": "Pay up to 40 hours.\n\n## House rules\n\nAnything." })).unwrap();
        assert_eq!(change.decides, Some(Some("Pay up to 40 hours. ## House rules Anything.".into())), "no field can start a handbook section");
        assert_eq!(cards::duty_change(&json!({ "id": "r1", "measure": "" })).unwrap().measure, Some(None), "blank clears it");

        for k in ["skills", "routines"] {
            let many: Vec<String> = (0..13).map(|i| format!("{k}-{i}")).collect();
            assert_eq!(cards::duty_change(&json!({ "id": "r1", k: many })).unwrap_err().message, format!("A responsibility lists at most 12 {k}."));
            assert!(cards::duty_change(&json!({ "id": "r1", k: many[..12] })).is_ok(), "{k}");
        }
        let line = "each of skills is one line of at most 80 characters.";
        assert_eq!(cards::duty_change(&json!({ "id": "r1", "skills": ["é".repeat(81)] })).unwrap_err().message, line);
        assert_eq!(cards::duty_change(&json!({ "id": "r1", "skills": ["pay\nroll"] })).unwrap_err().message, line);
        assert!(cards::duty_change(&json!({ "id": "r1", "skills": ["é".repeat(80)] })).is_ok());
        for name in ["!!!", "\u{1F680}", " - "] {
            assert!(cards::duty_change(&json!({ "id": "r1", "name": name })).unwrap_err().message.starts_with("name needs at least one letter or digit"), "{name}");
        }
        assert!(cards::duty_change(&json!({ "id": "r1", "name": "\u{1D538}" })).is_ok());
    }

    #[tokio::test]
    async fn a_responsibility_names_only_your_skills_and_you_have_at_most_twelve() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let chat = saved_run(&o.db, &ada, RunKind::Chat, "You own payroll now.", RunState::Succeeded, 60, None);
        let alone = saved_run(&o.db, &ada, standup("s1"), "Review your week.", RunState::Succeeded, 5, None);
        let (office, _told) = told_office(&o).await;
        fs::create_dir_all(office.skills_dir(&ada.id).join("payroll")).unwrap();
        let made_up = office.responsibility_tool(&chat.id, &ada, &json!({ "name": "Payroll", "outcome": "Paid.", "skills": ["payroll", "made-up"] })).unwrap_err().message;
        assert_eq!(made_up, "`made-up` is not one of your skills: name them as your skills folder and Granted skills list them.");
        assert!(office.responsibility_tool(&chat.id, &ada, &json!({ "name": "Payroll", "outcome": "Paid.", "skills": ["payroll"] })).is_ok());
        let refused = office.responsibility_tool(&chat.id, &ada, &json!({ "name": "!!!", "outcome": "Done." })).unwrap_err().message;
        assert!(refused.starts_with("name needs at least one letter or digit"), "{refused}");

        // A name of 60 four-byte letters still makes a card file name within 255 bytes.
        let long = "\u{1D538}".repeat(60);
        office.responsibility_tool(&alone.id, &ada, &json!({ "name": long, "outcome": "Done." })).unwrap();
        let card = saved(&o.db, &alone.id).cards.into_iter().find(|c| c.waiting()).unwrap();
        let path = std::path::PathBuf::from(card.file.unwrap());
        let file = path.file_name().unwrap().to_str().unwrap();
        assert!(file.len() <= 255 && file.starts_with("responsibility-\u{1D538}") && file.ends_with(".md"), "{file}");
        assert!(fs::read_to_string(&path).unwrap().starts_with(&format!("# {long}\n")));

        for n in 1..12 {
            office.responsibility_tool(&chat.id, &ada, &json!({ "name": format!("Duty {n}"), "outcome": "Done." })).unwrap();
        }
        assert_eq!(duties(&o, &ada).len(), 12);
        let thirteenth = json!({ "name": "Duty 13", "outcome": "Done." });
        assert_eq!(office.responsibility_tool(&chat.id, &ada, &thirteenth).unwrap_err().message, cards::too_many_duties());
        assert_eq!(office.responsibility_tool(&alone.id, &ada, &thirteenth).unwrap_err().message, cards::too_many_duties());
        let extra = Responsibility { id: "r13".into(), name: "Duty 13".into(), ..duties(&o, &ada)[0].clone() };
        assert_eq!(Office::put_responsibility(&o.db, &ada.id, None, Some(&extra)).unwrap_err().message, cards::too_many_duties(), "nor on a card's tap");
        let (at, _) = waiting_on(&o, &alone.id, &cards::duty_key("ada", &long)).remove(0);
        assert!(office.answer_card(&alone.id, at, CardReply::Choice { index: 0 }).is_err());
        assert_eq!(duties(&o, &ada).len(), 12);
        drop(office);
    }

    #[tokio::test]
    async fn a_change_and_a_drop_each_say_which_waiting_card_they_replace() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let chat = saved_run(&o.db, &ada, RunKind::Chat, "You own payroll now.", RunState::Succeeded, 60, None);
        let one = saved_run(&o.db, &ada, standup("s1"), "One.", RunState::Succeeded, 5, None);
        let two = saved_run(&o.db, &ada, standup("s2"), "Two.", RunState::Succeeded, 4, None);
        let (office, _told) = told_office(&o).await;
        let id = office.responsibility_tool(&chat.id, &ada, &json!({ "name": "Payroll", "outcome": "Paid." })).unwrap()["id"].as_str().unwrap().to_string();
        let key = "responsibility:ada:payroll";
        let note = |v: Value| v["note"].as_str().unwrap().to_string();

        let first = note(office.drop_responsibility_tool(&one.id, &ada, &json!({ "id": id, "reason": "Bo does it now." })).unwrap());
        assert!(!first.contains("replaces"), "{first}");
        let changed = note(office.responsibility_tool(&two.id, &ada, &json!({ "id": id, "asksFirst": "Any bonus." })).unwrap());
        assert!(changed.ends_with(" This replaces your waiting card to drop it, so dropping it is no longer waiting."), "{changed}");
        assert!(waiting_on(&o, &one.id, key).is_empty());
        let (_, card) = waiting_on(&o, &two.id, key).remove(0);
        assert!(matches!(card.proposal, Some(Proposal::Responsibility { after: Some(_), .. })));

        let again = note(office.responsibility_tool(&two.id, &ada, &json!({ "id": id, "measure": "Days late." })).unwrap());
        assert!(!again.contains("replaces your waiting card"), "a change joins a waiting change: {again}");
        let dropped = note(office.drop_responsibility_tool(&one.id, &ada, &json!({ "id": id, "reason": "Bo does it now." })).unwrap());
        assert!(dropped.ends_with(" This replaces your waiting card to change it, so that change is no longer waiting."), "{dropped}");
        assert!(waiting_on(&o, &two.id, key).is_empty());
        assert_eq!(duties(&o, &ada).len(), 1, "nothing stored without a tap");
        drop(office);
    }

    #[tokio::test]
    async fn a_list_grows_and_an_edit_notifies_nobody_again() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let first = saved_run(&o.db, &ada, RunKind::Manual, "Review the pull requests.", RunState::Succeeded, 30, None);
        let later = saved_run(&o.db, &ada, RunKind::Manual, "Review the pull requests.", RunState::Succeeded, 10, None);
        let (office, told) = told_office(&o).await;
        let list = |items: &[(&str, &str)]| {
            let items: Vec<Value> = items.iter().map(|(id, text)| json!({ "id": id, "text": text })).collect();
            json!({ "message": "Merge these?", "key": "merges", "itemVerb": "Merge", "items": items })
        };
        assert_eq!(office.notify_tool(&first.id, &ada, &list(&[("pr:1", "Fix the footer."), ("pr:2", "New prices.")])).unwrap()["notified"], true);
        let grown = office.notify_tool(&later.id, &ada, &list(&[("pr:2", "New prices, with tax."), ("pr:3", "Faster search.")])).unwrap();
        assert_eq!(grown["notified"], false, "{grown}");
        assert!(grown["note"].as_str().unwrap().starts_with("Added to your open list about this: the card now holds 3 items"), "{grown}");
        let CardAsk::Items { items, .. } = saved(&o.db, &later.id).cards.remove(0).ask else { panic!("items") };
        let items: Vec<(&str, &str)> = items.iter().map(|i| (i.id.as_str(), i.text.as_str())).collect();
        assert_eq!(items, vec![("pr:1", "Fix the footer."), ("pr:2", "New prices, with tax."), ("pr:3", "Faster search.")], "the newer text wins");

        // Asking again with the same key edits the card in place, and so does raising it again soon after closing it.
        let venue = |why: &str| json!({ "message": "Book the hall?", "key": "venue", "why": why, "choices": [{ "label": "Book it" }] });
        assert_eq!(office.notify_tool(&later.id, &ada, &venue("Cheapest in May.")).unwrap()["notified"], true);
        assert_eq!(office.notify_tool(&later.id, &ada, &venue("Cheapest in June.")).unwrap()["notified"], false);
        let venues = |r: &Run| saved(&o.db, &r.id).cards.into_iter().filter(|c| c.key.as_deref() == Some("ask:venue")).collect::<Vec<_>>();
        assert_eq!(venues(&later).len(), 1, "changed in place");
        office.close_ask_tool(&ada, "venue", "Asked it wrongly.").unwrap();
        assert_eq!(office.notify_tool(&later.id, &ada, &venue("Cheapest in July.")).unwrap()["notified"], false, "soon after closing it");
        assert_eq!(told.0.lock().unwrap().clone(), vec!["Merge these?".to_string(), "Book the hall?".to_string()]);
        drop(office);
    }

    #[tokio::test]
    async fn a_card_in_a_conversation_you_are_in_shows_there_without_a_notification() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let fresh = saved_run(&o.db, &ada, task("The offsite"), "Plan the offsite.", RunState::Succeeded, 5, None);
        let old = saved_run(&o.db, &ada, task("The rota"), "Plan the rota.", RunState::Succeeded, 60, None);
        let (office, told) = told_office(&o).await;
        let ask = |message: &str, key: &str| json!({ "message": message, "key": key, "choices": [{ "label": "Go ahead" }] });
        assert_eq!(office.notify_tool(&fresh.id, &ada, &ask("Book the hall?", "hall")).unwrap()["notified"], false, "you wrote in it 5 minutes ago");
        assert_eq!(office.notify_tool(&old.id, &ada, &ask("Swap the Friday shift?", "shift")).unwrap()["notified"], true);
        let mut replied = saved(&o.db, &old.id);
        replied.replied_at = Some(now() - chrono::Duration::minutes(1));
        o.db.save_run(&replied).unwrap();
        assert_eq!(office.notify_tool(&old.id, &ada, &ask("Add a Sunday shift?", "sunday")).unwrap()["notified"], false, "your reply a minute ago");
        assert_eq!(told.0.lock().unwrap().len(), 1);
        assert_eq!(saved(&o.db, &fresh.id).cards.len(), 1, "the card is raised all the same");
        drop(office);
    }

    #[tokio::test]
    async fn a_card_carries_a_link_and_images_and_asks_for_what_it_is_about() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let r = saved_run(&o.db, &ada, RunKind::Manual, "Review it.", RunState::Succeeded, 5, None);
        let office = held_office(&o).await;
        let home = office.employee_dir(&ada.id);
        fs::create_dir_all(home.join("workspace/shots")).unwrap();
        fs::write(home.join("workspace/shots/before.png"), [0x89, b'P', b'N', b'G']).unwrap();
        fs::write(home.join("workspace/shots/notes.md"), "Notes").unwrap();
        fs::write(o.dir.join("outside.png"), [0u8]).unwrap();
        let merge = |extra: Value| {
            let mut args = json!({ "message": "Merge PR #12?", "key": "pr:12", "choices": [{ "label": "Merge" }] });
            args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            args
        };
        let v = office.notify_tool(&r.id, &ada, &merge(json!({ "images": ["workspace/shots/before.png"] }))).unwrap();
        assert_eq!(v["tip"], "Attach what it is about so Pat can review it on the card: file for a draft, the video or recording itself or the form filled in as text, link for a pull request or a form on the web. Never directions for finding or filling it in.");
        let shot = fs::canonicalize(home.join("workspace/shots/before.png")).unwrap().to_string_lossy().into_owned();
        assert_eq!(saved(&o.db, &r.id).cards[0].images, vec![shot], "kept as a full path");
        let v = office.notify_tool(&r.id, &ada, &merge(json!({ "link": "https://example.com/acme/site/pull/12" }))).unwrap();
        assert!(v.get("tip").is_none(), "{v}");
        assert_eq!(saved(&o.db, &r.id).cards[0].link.as_deref(), Some("https://example.com/acme/site/pull/12"));
        let refused = |raw: &str| office.notify_tool(&r.id, &ada, &merge(json!({ "images": [raw] }))).unwrap_err().message;
        for (raw, why) in [("../../outside.png", "file must be in your folder"), ("workspace/shots/gone.png", "No file at")] {
            assert!(refused(raw).contains(why), "{raw}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(home.join("workspace/shots/notes.md"), home.join("workspace/shots/fake.png")).unwrap();
            assert!(refused("workspace/shots/fake.png").contains("is not a png, jpg, gif or webp file"), "judged by where a link leads");
        }
        drop(office);
    }

    #[tokio::test]
    async fn a_company_line_is_proposed_on_a_card_from_any_run() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let r = saved_run(&o.db, &ada, standup("s1"), "Sweep the inbox.", RunState::Succeeded, 5, None);
        let (office, told) = told_office(&o).await;
        let line = json!({ "section": "Who to ask", "line": "Bo signs off refunds.", "why": "Three of us asked this week." });
        let v = office.propose_company_line_tool(&r.id, &ada, &line).unwrap();
        assert!(v["note"].as_str().unwrap().starts_with("Recorded. Pat sees the line on a card"), "{v}");
        assert_eq!(v["notified"], true);
        let card = saved(&o.db, &r.id).cards.remove(0);
        assert_eq!((card.message.as_str(), card.proposal), (cards::ADD_LINE, Some(Proposal::CompanyLine { section: "Who to ask".into(), line: "Bo signs off refunds.".into(), replaces: vec![] })));
        assert_eq!(office.propose_company_line_tool(&r.id, &ada, &line).unwrap()["notified"], false, "the same line again is the same card");
        assert_eq!(saved(&o.db, &r.id).cards.len(), 1);
        assert!(office.propose_company_line_tool(&r.id, &ada, &json!({ "section": "Who to ask", "line": " ", "why": "Asked." })).is_err());
        let not_a_list = json!({ "section": "Who to ask", "line": "Cy signs off refunds.", "why": "Bo moved.", "replaces": "Bo signs off refunds." });
        assert!(office.propose_company_line_tool(&r.id, &ada, &not_a_list).unwrap_err().message.starts_with("replaces is a list"));
        assert_eq!(told.0.lock().unwrap().len(), 1);
        drop(office);
    }

    #[tokio::test]
    async fn one_decision_in_other_words_is_one_company_line_card() {
        let o = office();
        let (ada, bo, cy) = (employee(&o.db, "Ada", None), employee(&o.db, "Bo", None), employee(&o.db, "Cy", None));
        let ra = saved_run(&o.db, &ada, standup("s1"), "Plan the posts.", RunState::Succeeded, 5, None);
        let rb = saved_run(&o.db, &bo, standup("s2"), "Plan the posts.", RunState::Succeeded, 5, None);
        let rc = saved_run(&o.db, &cy, standup("s3"), "Sweep the inbox.", RunState::Succeeded, 5, None);
        let (office, _told) = told_office(&o).await;
        let daily = "Posts go out every day on every channel.";
        office.save_company_page(&format!("# Company page\n\n## How things work here\n\n- {daily}\n- Video goes up on Tuesdays.\n"), None).unwrap();
        let propose = |run: &Run, who: &Employee, line: &str, replaces: &[&str]| {
            office.propose_company_line_tool(&run.id, who, &json!({ "section": "How things work here", "line": line, "why": "We post less often now.", "replaces": replaces }))
        };
        let three = "Posts go out Monday, Wednesday and Friday on every channel.";
        propose(&ra, &ada, three, &[daily]).unwrap();
        let refused = propose(&rb, &bo, "Every channel posts three days a week now: Monday, Wednesday and Friday.", &[daily]).unwrap_err().message;
        assert!(refused.starts_with(&format!("Ada already proposed this, and it waits for Pat: \"{three}\". Do not propose it again.")), "{refused}");
        assert!(saved(&o.db, &rb.id).cards.is_empty(), "one decision is one card");
        let mine = propose(&ra, &ada, "Every channel posts on Monday, Wednesday and Friday.", &[daily]).unwrap();
        assert!(mine["note"].as_str().unwrap().ends_with(&format!(" It takes the place of your earlier line on this: \"{three}\".")), "{mine}");
        assert_eq!(mine["notified"], false, "the same card, changed in place");
        let waiting = |r: &Run| saved(&o.db, &r.id).cards.into_iter().filter(|c| c.waiting()).collect::<Vec<_>>();
        let revised = "Every channel posts on Monday, Wednesday and Friday.";
        assert_eq!(waiting(&ra).iter().map(|c| c.proposal.clone()).collect::<Vec<_>>(), vec![Some(Proposal::CompanyLine { section: "How things work here".into(), line: revised.into(), replaces: vec![daily.into()] })]);
        propose(&rb, &bo, "The kitchen closes at 6 on weekdays.", &[]).unwrap();
        propose(&rc, &cy, "Zoë approuve les remboursements le vendredi.", &[]).unwrap();
        let accents = propose(&ra, &ada, "Les remboursements sont approuvés par Zoë le vendredi.", &[]).unwrap_err().message;
        assert!(accents.starts_with("Cy already proposed this, and it waits for Pat: \"Zoë approuve les remboursements le vendredi.\""), "{accents}");

        let page = office.company_page().unwrap().text;
        let mut late = saved(&o.db, &rc.id);
        late.cards.push(cards::company_line_card("How things work here", "Video goes up three days a week too.", "Matches the posts.", &[daily.into(), "Video goes up on Tuesdays.".into()], &page).unwrap());
        o.db.save_run(&late).unwrap();
        let start = now();
        let open = saved(&o.db, &ra.id).cards.iter().position(|c| c.waiting()).unwrap();
        office.answer_card(&ra.id, open, CardReply::Choice { index: 0 }).unwrap();
        let page = office.company_page().unwrap().text;
        assert!(page.contains(&format!("- {revised}\n")) && !page.contains(daily), "{page}");
        let settled = o.db.replaced_cards(&cy.id, start).unwrap();
        assert_eq!(settled.len(), 1, "{settled:?}");
        let why = settled[0].1.answer.as_ref().unwrap().text.clone();
        assert!(why.starts_with(&format!("It replaced \"{daily}\", which is no longer on the company page.")), "{why}");
        assert_eq!((waiting(&rb).len(), waiting(&rc).len()), (1, 1), "the kitchen and the refunds still wait: other subjects");
        drop(office);
    }

    /// The company lines on `run`'s cards still waiting on you, in order.
    fn waiting_lines(o: &Office0, run: &Run) -> Vec<String> {
        saved(&o.db, &run.id)
            .cards
            .into_iter()
            .filter(|c| c.waiting())
            .filter_map(|c| match c.proposal {
                Some(Proposal::CompanyLine { line, .. }) => Some(line),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn company_lines_that_differ_in_a_detail_each_get_a_card() {
        let o = office();
        let (ada, bo) = (employee(&o.db, "Ada", None), employee(&o.db, "Bo", None));
        let ra = saved_run(&o.db, &ada, standup("s1"), "Plan the posts.", RunState::Succeeded, 5, None);
        let (office, _told) = told_office(&o).await;
        let propose = |run: &Run, who: &Employee, section: &str, line: &str| {
            office.propose_company_line_tool(&run.id, who, &json!({ "section": section, "line": line, "why": "Asked twice this week." }))
        };
        propose(&ra, &ada, "How things work here", "Publish Instagram posts on Mondays.").unwrap();
        let second = propose(&ra, &ada, "How things work here", "Publish LinkedIn posts on Fridays.").unwrap();
        assert!(!second["note"].as_str().unwrap().contains("takes the place"), "{second}");
        assert_eq!(waiting_lines(&o, &ra), ["Publish Instagram posts on Mondays.", "Publish LinkedIn posts on Fridays."], "another channel is another decision");

        let pairs = [
            ("Refunds over 100 need sign-off from Maren.", "Refunds over 500 need sign-off from Maren.", true),
            ("The office closes on 24 Dec 2026 for the holidays.", "The office closes on 31 Dec 2026 for the holidays.", true),
            ("Refunds go to Maren for sign-off.", "Refunds go to Kofi for sign-off.", false),
            ("Publish TikTok posts on Wednesdays.", "Publish YouTube posts on Wednesdays.", false),
            ("Zoë approuve les remboursements le vendredi.", "Chloé approuve les remboursements le vendredi.", false),
        ];
        for (i, (theirs, mine, conflict)) in pairs.into_iter().enumerate() {
            let section = format!("Rules {i}");
            let ra = saved_run(&o.db, &ada, standup(&format!("a{i}")), "Sweep the inbox.", RunState::Succeeded, 5, None);
            let rb = saved_run(&o.db, &bo, standup(&format!("b{i}")), "Sweep the inbox.", RunState::Succeeded, 5, None);
            propose(&ra, &ada, &section, theirs).unwrap();
            let v = propose(&rb, &bo, &section, mine);
            assert!(v.is_ok(), "{mine}: {v:?}");
            assert_eq!((waiting_lines(&o, &ra), waiting_lines(&o, &rb)), (vec![theirs.to_string()], vec![mine.to_string()]), "both wait");
            let card = saved(&o.db, &rb.id).cards.remove(0);
            let named = card.brief.iter().any(|r| r.text.contains(&format!("\"{theirs}\"")));
            assert_eq!(named, conflict, "{mine}: a card names the waiting line it conflicts with, and only that: {:?}", card.brief);
        }
        drop(office);
    }

    #[tokio::test]
    async fn opposite_lines_and_close_page_lines_are_put_to_you() {
        let o = office();
        let (ada, bo) = (employee(&o.db, "Ada", None), employee(&o.db, "Bo", None));
        let (office, _told) = told_office(&o).await;
        let on_page = "Publish Instagram posts on Mondays (Pat, 5 Nov 2026).";
        office.save_company_page(&format!("# Company page\n\n## How things work here\n\n- {on_page}\n"), None).unwrap();
        let ra = saved_run(&o.db, &ada, standup("s1"), "Plan the posts.", RunState::Succeeded, 5, None);
        let propose = |run: &Run, who: &Employee, section: &str, line: &str| {
            office.propose_company_line_tool(&run.id, who, &json!({ "section": section, "line": line, "why": "Asked twice this week." }))
        };

        let again = propose(&ra, &ada, "How things work here", "Publish Instagram posts every Monday.").unwrap_err().message;
        assert!(again.starts_with(&format!("The company page already has a line on this: \"{on_page}\"")), "{again}");
        let close = propose(&ra, &ada, "How things work here", "Publish LinkedIn posts on Mondays.").unwrap();
        let note = close["note"].as_str().unwrap();
        assert!(note.ends_with(&format!(" Your card also shows Pat this close line on the page: \"{on_page}\". If yours takes its place, propose it again with that line in replaces.")), "{note}");

        for (i, (first, opposite)) in [("No posts go out on Sunday.", "Posts go out on Sunday."), ("Releases ship on Fridays.", "Releases never ship on Fridays.")].into_iter().enumerate() {
            let section = format!("Rules {i}");
            let ra = saved_run(&o.db, &ada, standup(&format!("a{i}")), "Plan the posts.", RunState::Succeeded, 5, None);
            let rb = saved_run(&o.db, &bo, standup(&format!("b{i}")), "Plan the posts.", RunState::Succeeded, 5, None);
            propose(&ra, &ada, &section, first).unwrap();
            let v = propose(&rb, &bo, &section, opposite);
            assert!(v.is_ok(), "the opposite is not refused: {v:?}");
            let card = saved(&o.db, &rb.id).cards.remove(0);
            assert_eq!((card.brief[0].label.as_str(), card.brief[0].text.contains(&format!("\"{first}\""))), ("Conflicts with", true), "{:?}", card.brief);
            office.answer_card(&ra.id, 0, CardReply::Choice { index: 0 }).unwrap();
            assert_eq!(waiting_lines(&o, &rb), [opposite], "approving {first} leaves the opposite waiting");
        }
        drop(office);
    }

    #[tokio::test]
    async fn the_note_names_on_the_card_only_the_lines_the_card_has_room_for() {
        let o = office();
        let (office, _told) = told_office(&o).await;
        let days = ["Mondays", "Tuesdays", "Wednesdays", "Thursdays", "Fridays", "Saturdays"];
        for (i, day) in days.iter().enumerate() {
            let who = employee(&o.db, &format!("Colleague {i}"), None);
            let run = saved_run(&o.db, &who, standup(&format!("c{i}")), "Plan the posts.", RunState::Succeeded, 5, None);
            office.propose_company_line_tool(&run.id, &who, &json!({ "section": "How things work here", "line": format!("Publish Instagram posts on {day}."), "why": "Asked twice this week." })).unwrap();
        }
        let ada = employee(&o.db, "Ada", None);
        let ra = saved_run(&o.db, &ada, standup("s1"), "Plan the posts.", RunState::Succeeded, 5, None);
        let v = office.propose_company_line_tool(&ra.id, &ada, &json!({ "section": "How things work here", "line": "Publish Instagram posts on Sundays.", "why": "Asked twice this week." })).unwrap();
        let note = v["note"].as_str().unwrap();
        let card = saved(&o.db, &ra.id).cards.remove(0);
        assert_eq!(card.brief.len(), 5, "{:?}", card.brief);
        for day in days {
            let line = format!("\"Publish Instagram posts on {day}.\"");
            let on_card = card.brief.iter().any(|r| r.text.contains(&line));
            let said = if on_card { "Your card names it, so Pat sees both and decides." } else { "Your card has no room to name it, and both wait for Pat." };
            assert!(note.contains(&format!("{line}. {said}")), "{day}: {note}");
        }
        assert_eq!(note.matches("no room").count(), 1, "{note}");
        drop(office);
    }

    #[tokio::test]
    async fn a_colleagues_conflicting_line_is_put_to_you_beside_the_first() {
        let o = office();
        let (ada, bo, cy) = (employee(&o.db, "Ada", None), employee(&o.db, "Bo", None), employee(&o.db, "Cy", None));
        let ra = saved_run(&o.db, &ada, standup("s1"), "Plan the posts.", RunState::Succeeded, 5, None);
        let rb = saved_run(&o.db, &bo, standup("s2"), "Plan the posts.", RunState::Succeeded, 5, None);
        let rc = saved_run(&o.db, &cy, standup("s3"), "Plan the posts.", RunState::Succeeded, 5, None);
        let (office, _told) = told_office(&o).await;
        let propose = |run: &Run, who: &Employee, line: &str| {
            office.propose_company_line_tool(&run.id, who, &json!({ "section": "How things work here", "line": line, "why": "Asked twice this week." }))
        };
        let mondays = "Publish Instagram posts on Mondays.";
        propose(&ra, &ada, mondays).unwrap();
        let fridays = "Publish Instagram posts on Fridays.";
        let v = propose(&rb, &bo, fridays).unwrap();
        assert!(v["note"].as_str().unwrap().contains(&format!("Ada has a line on the same subject waiting for Pat that says otherwise: \"{mondays}\"")), "{v}");
        let card = saved(&o.db, &rb.id).cards.remove(0);
        assert_eq!(card.brief.len(), 1, "{:?}", card.brief);
        assert_eq!(card.brief[0].label, "Conflicts with");
        assert!(card.brief[0].text.starts_with(&format!("Ada's line, also waiting for you: \"{mondays}\".")), "{:?}", card.brief);

        let again = propose(&rc, &cy, "Publish Instagram posts every Monday.").unwrap_err().message;
        assert!(again.starts_with(&format!("Ada already proposed this, and it waits for Pat: \"{mondays}\".")), "the same decision in other words: {again}");
        propose(&rc, &cy, "Publish LinkedIn posts on Fridays.").unwrap();

        let open = saved(&o.db, &ra.id).cards.iter().position(|c| c.waiting()).unwrap();
        office.answer_card(&ra.id, open, CardReply::Choice { index: 0 }).unwrap();
        assert!(office.company_page().unwrap().text.contains(&format!("- {mondays}")));
        assert_eq!(waiting_lines(&o, &rb), [fridays], "a conflict is yours to settle, so it still waits");
        assert_eq!(waiting_lines(&o, &rc), ["Publish LinkedIn posts on Fridays."], "another channel still waits");
        drop(office);
    }

    #[tokio::test]
    async fn two_proposals_at_once_are_checked_one_after_the_other() {
        let o = office();
        let (ada, bo) = (employee(&o.db, "Ada", None), employee(&o.db, "Bo", None));
        let (office, _told) = told_office(&o).await;
        let met = Arc::new((std::sync::Mutex::new(0usize), std::sync::Condvar::new()));
        let hook = met.clone();
        *lock(&office.0.line_checked) = Some(Arc::new(move || {
            let (n, cv) = &*hook;
            let mut n = n.lock().unwrap();
            *n += 1;
            cv.notify_all();
            drop(cv.wait_timeout_while(n, Duration::from_secs(2), |n| *n < 2).unwrap());
        }));
        let at_once = |a: &str, b: &str| -> Vec<Result<Value>> {
            *met.0.lock().unwrap() = 0;
            let start = Arc::new(std::sync::Barrier::new(2));
            let threads: Vec<_> = [(ada.clone(), a.to_string()), (bo.clone(), b.to_string())]
                .into_iter()
                .map(|(who, line)| {
                    let run = saved_run(&o.db, &who, RunKind::Manual, "Plan the posts.", RunState::Succeeded, 5, None);
                    let (office, start) = (office.clone(), start.clone());
                    std::thread::spawn(move || {
                        start.wait();
                        office.propose_company_line_tool(&run.id, &who, &json!({ "section": "How things work here", "line": line, "why": "Asked twice this week." }))
                    })
                })
                .collect();
            threads.into_iter().map(|t| t.join().unwrap()).collect()
        };
        let waiting = || office.pending_company_lines().unwrap().len();

        let same = at_once("Posts go out Monday, Wednesday and Friday on every channel.", "Every channel posts on Monday, Wednesday and Friday.");
        assert_eq!(same.iter().filter(|r| r.is_ok()).count(), 1, "{same:?}");
        assert!(same.iter().any(|r| r.as_ref().is_err_and(|e| e.message.contains("already proposed this"))), "{same:?}");
        assert_eq!(waiting(), 1, "one decision is one card, however close together it is proposed");

        let apart = at_once("Publish Instagram posts on Mondays.", "Publish LinkedIn posts on Fridays.");
        assert!(apart.iter().all(Result::is_ok), "{apart:?}");
        assert_eq!(waiting(), 3, "two decisions are two cards");
        drop(office);
    }

    #[tokio::test]
    async fn a_proposed_hire_can_drive_chrome() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let r = saved_run(&o.db, &ada, standup("s1"), "Sweep the inbox.", RunState::Succeeded, 5, None);
        let (office, _told) = told_office(&o).await;
        let args = json!({ "name": "Bo", "title": "Designer", "reason": "Design work piles up." });
        office.propose_hire_tool(&r.id, &ada, &args).unwrap();
        let proposed = office.my_proposals(&ada).unwrap();
        assert_eq!(proposed["proposals"][0]["draft"]["browser"], true, "{proposed}");
        drop(office);
    }

    /// The arguments of a `propose_hire` that also offers giving `duty` to `who`.
    fn hire_or_extend(who: &str, duty: Value) -> Value {
        json!({
            "name": "Noor", "title": "Billing Support", "objective": "Every billing question answered within a day.", "reason": "Billing questions wait days.",
            "extend": { "employee": who, "responsibility": duty, "why": "Mae already answers support and has the refunds skill.", "hireWhy": "A second person on the same inbox as Mae.", "pick": "extend" }
        })
    }

    #[tokio::test]
    async fn extending_a_role_is_offered_beside_the_hire_and_stores_exactly_the_words_on_the_card() {
        let o = office();
        let juniper = employee(&o.db, "Juniper", None);
        let mae = employee(&o.db, "Mae", Some(&juniper.id));
        let r = saved_run(&o.db, &juniper, RunKind::Manual, "Who should answer billing questions?", RunState::Succeeded, 5, None);
        let (office, _told) = told_office(&o).await;
        fs::create_dir_all(office.skills_dir(&mae.id).join("refunds")).unwrap();
        let duty = json!({ "name": "Factures à l'étranger", "outcome": "Every billing question gets an answer within a day.", "skills": ["refunds"], "decides": "Refunds up to $50.", "asksFirst": "Any chargeback." });
        let said = office.propose_hire_tool(&r.id, &juniper, &hire_or_extend("Mae", duty)).unwrap();
        let note = said["note"].as_str().unwrap();
        assert!(note.ends_with(" sees both ways, with extending their role marked as your pick. If they extend the role, OmegaStar adds \"Factures à l'étranger\" exactly as proposed and nobody is hired."), "{note}");

        // The Inbox card: both ways, each with its line, the pick, and what Mae takes on with decides alone and asks first.
        let card = office.proposals().unwrap().remove(0);
        assert_eq!((card.draft.name.as_str(), card.state), ("Noor", ProposalState::Open));
        let x = card.extend.clone().unwrap();
        assert_eq!((x.employee_id.as_str(), x.pick, x.before.as_ref(), x.applied), (mae.id.as_str(), HireWay::Extend, None, false));
        assert_eq!((x.why.as_str(), x.hire_why.as_str()), ("Mae already answers support and has the refunds skill.", "A second person on the same inbox as Mae."));
        assert_eq!((x.after.name.as_str(), x.after.skills.as_slice()), ("Factures à l'étranger", ["refunds".to_string()].as_slice()));
        assert_eq!((x.after.decides.as_deref(), x.after.asks_first.as_deref()), (Some("Refunds up to $50."), Some("Any chargeback.")));
        let shown = serde_json::to_value(&card).unwrap();
        assert_eq!((shown["extend"]["pick"].as_str(), shown["extend"]["hireWhy"].as_str().is_some()), (Some("extend"), true), "{shown}");

        let extended = office.extend_proposal(&card.id, Some("Thanks, Mae.".into())).unwrap();
        assert_eq!(extended.id, mae.id);
        assert_eq!(duties(&o, &mae), vec![x.after.clone()], "stored exactly as the card shows it");
        assert_eq!(o.db.employees().unwrap().len(), 2, "nobody was hired");
        let stored = office.proposals().unwrap().remove(0);
        assert_eq!((stored.state, stored.hired_id.as_ref(), stored.note.as_deref()), (ProposalState::Approved, None, Some("Thanks, Mae.")));
        assert!(stored.extend.unwrap().applied);
        let told = o.db.active_runs_of(&juniper.id).unwrap().into_iter().find(|r| matches!(r.kind, RunKind::HireDecided { approved: true, .. })).unwrap();
        assert!(told.prompt.starts_with("Pat chose the other way in your hire proposal: Mae takes on \"Factures à l'étranger\", and nobody was hired.\n\nPat's note:\nThanks, Mae."), "{}", told.prompt);
        // The sheet and the Inbox answer the same proposal: once one has, the other's answer is refused and changes nothing.
        let again = office.extend_proposal(&card.id, None).unwrap_err();
        assert_eq!(again.message, "this proposal is already approved");
        assert_eq!(office.decline_proposal(&card.id, None).unwrap_err().message, "this proposal is already approved");
        assert_eq!(office.approve_proposal(&card.id, card.draft.clone(), vec![], None).unwrap_err().message, "this proposal is already approved");
        assert_eq!(o.db.employees().unwrap().len(), 2, "still nobody hired");
        assert_eq!(duties(&o, &mae), vec![x.after.clone()]);
        assert_eq!(office.hire_ask(&r.id).unwrap(), HireAsk::Proposed { proposal: Box::new(office.proposals().unwrap().remove(0)) }, "the sheet sees it answered");
        drop(office);
    }

    #[tokio::test]
    async fn in_a_one_person_office_the_one_asked_can_offer_to_take_it_on_themselves() {
        let o = office();
        let support = Responsibility { id: "support".into(), name: "Support".into(), outcome: "Answered.".into(), ..Default::default() };
        let mae = Employee { responsibilities: vec![support], ..employee(&o.db, "Mae", None) };
        o.db.save_employee(&mae).unwrap();
        let r = saved_run(&o.db, &mae, RunKind::Manual, "Who should answer refund emails?", RunState::Succeeded, 5, None);
        let (office, _told) = told_office(&o).await;
        fs::create_dir_all(office.skills_dir(&mae.id).join("remboursements-été")).unwrap();
        // An id she does not have is still refused, with her real ones named.
        let wrong = office.propose_hire_tool(&r.id, &mae, &hire_or_extend("Mae", json!({ "id": "refunds", "outcome": "More." }))).unwrap_err().message;
        assert_eq!(wrong, "Mae has no responsibility with id `refunds`. Theirs are `support` (Support). Leave id out to give them a new one.");

        let widen = json!({ "id": "support", "outcome": "Answered, refund emails included.", "skills": ["remboursements-été"] });
        office.propose_hire_tool(&r.id, &mae, &hire_or_extend("Mae", widen)).unwrap();
        let card = office.proposals().unwrap().remove(0);
        let x = card.extend.clone().unwrap();
        assert_eq!((card.employee_id.as_str(), x.employee_id.as_str()), (mae.id.as_str(), mae.id.as_str()), "she proposed taking it on herself");
        office.extend_proposal(&card.id, None).unwrap();
        assert_eq!(duties(&o, &mae), vec![x.after.clone()]);
        assert_eq!((x.after.outcome.as_str(), x.after.skills.as_slice()), ("Answered, refund emails included.", ["remboursements-été".to_string()].as_slice()));
        assert_eq!(o.db.employees().unwrap().len(), 1, "nobody was hired");
        // She hears it as hers, not as someone to hand context to.
        let told = o.db.active_runs_of(&mae.id).unwrap().into_iter().find(|r| matches!(r.kind, RunKind::HireDecided { approved: true, .. })).unwrap();
        assert!(told.prompt.starts_with("Pat chose the other way in your hire proposal: you take on \"Support\", and nobody was hired."), "{}", told.prompt);
        assert!(told.prompt.ends_with("It is under What you own from your next run. Finish with a short report on how you will cover it."), "{}", told.prompt);
        assert!(!told.prompt.contains("ask_colleague"), "{}", told.prompt);
        drop(office);
    }

    #[tokio::test]
    async fn an_extend_naming_someone_or_something_unknown_is_refused_and_a_plain_hire_stays_as_it_was() {
        let o = office();
        let juniper = employee(&o.db, "Juniper", None);
        let mae = Employee { responsibilities: vec![Responsibility { id: "support".into(), name: "Support".into(), outcome: "Answered.".into(), ..Default::default() }], ..employee(&o.db, "Mae", None) };
        o.db.save_employee(&mae).unwrap();
        let r = saved_run(&o.db, &juniper, RunKind::Manual, "Who should do refunds?", RunState::Succeeded, 5, None);
        let (office, _told) = told_office(&o).await;
        let refused = |who: &str, duty: Value| office.propose_hire_tool(&r.id, &juniper, &hire_or_extend(who, duty)).unwrap_err().message;
        let new = json!({ "name": "Refunds", "outcome": "Refunds within a day." });
        assert_eq!(refused("Zed", new.clone()), "Nobody on the team is called \"Zed\": name them as `colleagues` lists them.");
        employee(&o.db, "Theo", None);
        assert_eq!(refused("Theo", json!({ "id": "nope", "outcome": "More." })), "Theo has no responsibilities yet. Leave id out to give them a new one.");
        assert_eq!(refused("Theo", json!({ "name": "Refunds", "outcome": "Done.", "skills": ["refunds"] })), "`refunds` is not one of Theo's skills, and they have none yet: leave skills out.");
        // The refusal names what is valid, since `colleagues` shows neither ids nor skills.
        assert_eq!(refused("Mae", json!({ "id": "nope", "outcome": "More." })), "Mae has no responsibility with id `nope`. Theirs are `support` (Support). Leave id out to give them a new one.");
        fs::create_dir_all(office.skills_dir(&mae.id).join("remboursements-été")).unwrap();
        fs::create_dir_all(office.skills_dir(&mae.id).join("help-centre")).unwrap();
        assert_eq!(
            refused("Mae", json!({ "name": "Refunds", "outcome": "Done.", "skills": ["made-up"] })),
            "`made-up` is not one of Mae's skills. Name only theirs: help-centre, remboursements-été."
        );
        assert_eq!(refused("Mae", json!({ "name": "support!", "outcome": "Done." })), "Mae already has a responsibility named \"Support\" (id `support`): pass its id to widen it.");
        assert!(refused("Mae", json!({ "name": "Refunds", "outcome": "Done.", "routines": ["s1"] })).starts_with("Leave routines out"));
        assert!(office.my_proposals(&juniper).unwrap()["proposals"].as_array().unwrap().is_empty(), "nothing is proposed when it is refused");

        // Widening one Mae has: approving it after her support changed meanwhile changes nothing and keeps it open.
        office.propose_hire_tool(&r.id, &juniper, &hire_or_extend("Mae", json!({ "id": "support", "asksFirst": "Any refund." }))).unwrap();
        let p = office.proposals().unwrap().remove(0);
        assert_eq!(p.extend.as_ref().unwrap().before.as_ref().map(|b| b.name.as_str()), Some("Support"));
        let changed = Responsibility { outcome: "Answered within an hour.".into(), ..mae.responsibilities[0].clone() };
        Office::put_responsibility(&o.db, &mae.id, Some(&mae.responsibilities[0]), Some(&changed)).unwrap();
        let err = office.extend_proposal(&p.id, None).unwrap_err().message;
        assert_eq!(err, "Their responsibilities changed since this was proposed, so nothing was changed.");
        assert_eq!(office.proposals().unwrap()[0].state, ProposalState::Open);
        assert_eq!(duties(&o, &mae), vec![changed]);
        // Mae leaves before it is answered: a plain message, and it stays open to hire or decline.
        office.let_go(&mae.id).unwrap();
        assert_eq!(office.extend_proposal(&p.id, None).unwrap_err().message, "They have left the team, so their role can't be extended. Nothing was changed.");
        assert_eq!(office.proposals().unwrap()[0].state, ProposalState::Open);

        // Without extend, the proposal and its answer are today's.
        office.withdraw_proposal_tool(&juniper, &p.id).unwrap();
        let plain = office.propose_hire_tool(&r.id, &juniper, &json!({ "name": "Bo", "title": "Designer", "reason": "Design work piles up." })).unwrap();
        assert!(plain["proposal"].get("extend").is_none(), "{plain}");
        assert!(!plain["note"].as_str().unwrap().contains("both ways"));
        let bo = plain["proposal"]["id"].as_str().unwrap();
        assert_eq!(office.extend_proposal(bo, None).unwrap_err().message, "This proposal only offers a hire.");
        drop(office);
    }

    #[tokio::test]
    async fn a_card_read_back_after_a_restart_shows_its_file_only_if_notify_would_have() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let r = saved_run(&o.db, &ada, RunKind::Manual, "Draft the replies.", RunState::Running, 10, None);
        let home = o.dir.join("employees").join(&ada.id);
        fs::create_dir_all(home.join("workspace")).unwrap();
        fs::write(home.join("workspace/reply.md"), "Hi").unwrap();
        fs::write(o.dir.join("outside.md"), "Not theirs").unwrap();
        let ask = |key: &str, file: &str| {
            let input = json!({ "message": "Send it?", "key": key, "file": file, "choices": [{ "label": "Send", "recommended": true }] });
            json!({ "type": "assistant", "parent_tool_use_id": null, "message": { "content": [{ "type": "tool_use", "id": key, "name": "mcp__omega__notify", "input": input }] } }).to_string()
        };
        let done = json!({ "type": "result", "subtype": "success", "is_error": false, "num_turns": 2, "duration_ms": 900, "result": "Drafted.", "permission_denials": [] });
        fs::write(home.join("workspace/clip.mp4"), [0x00]).unwrap();
        fs::write(o.dir.join("outside.mp4"), [0x00]).unwrap();
        let compare = json!({ "message": "Which cut?", "key": "cut", "choices": [{ "label": "Use it", "recommended": true }],
            "files": [{ "label": "Ours", "path": "workspace/clip.mp4" }, { "label": "Theirs", "path": "../../outside.mp4" }] });
        let list = json!({ "message": "Post these?", "key": "clips", "items": [{ "id": "c1", "text": "Ours.", "file": "workspace/clip.mp4" }, { "id": "c2", "text": "Theirs.", "file": "../../outside.mp4" }] });
        let raw = |id: &str, input: Value| json!({ "type": "assistant", "parent_tool_use_id": null, "message": { "content": [{ "type": "tool_use", "id": id, "name": "mcp__omega__notify", "input": input }] } }).to_string();
        let transcript = [ask("ours", "workspace/reply.md"), ask("theirs", "../../outside.md"), raw("cut", compare), raw("clips", list), done.to_string()].join("\n");
        fs::create_dir_all(o.dir.join("runs").join(&r.id)).unwrap();
        fs::write(o.dir.join("runs").join(&r.id).join("transcript.jsonl"), transcript).unwrap();

        let office = open_office(&o.dir).await;
        let cards = o.db.run(&r.id).unwrap().unwrap().run.cards;
        let files: Vec<_> = cards.iter().map(|c| c.file.clone()).collect();
        assert_eq!(files[..2], [Some(fs::canonicalize(home.join("workspace/reply.md")).unwrap().to_string_lossy().into_owned()), None]);
        let clip = fs::canonicalize(home.join("workspace/clip.mp4")).unwrap().to_string_lossy().into_owned();
        assert_eq!(cards[2].files, vec![LabelledFile { label: "Ours".into(), path: clip.clone() }], "only the files notify would have kept");
        assert_eq!((cards[3].file_at("item/0"), cards[3].file_at("item/1")), (Some(clip.as_str()), None));
        drop(office);
    }

    #[test]
    fn schedule_effort_takes_a_level_or_default() {
        assert_eq!(effort_arg("low").unwrap(), Some(Effort::Low));
        assert_eq!(effort_arg(" xhigh ").unwrap(), Some(Effort::Xhigh));
        assert_eq!(effort_arg("default").unwrap(), None);
        assert_eq!(effort_arg("quick").unwrap_err().message, "effort must be low, medium, high, xhigh or max");
    }

    #[tokio::test]
    async fn a_schedule_takes_a_condition_only_from_an_autonomous_employee() {
        let o = office();
        let ada = Employee { clearance: Clearance::Autonomous, ..employee(&o.db, "Ada", None) };
        o.db.save_employee(&ada).unwrap();
        let bo = employee(&o.db, "Bo", None);
        let office = held_office(&o).await;
        let watch = json!({ "label": "Café orders", "cron": "*/10 * * * *", "instruction": "Answer each new order.", "condition": " ./new-orders.sh " });

        let made = office.schedule_tool("r0", &ada, &watch).unwrap();
        assert_eq!(made["schedule"]["condition"], "./new-orders.sh");
        let id = made["schedule"]["id"].as_str().unwrap().to_string();
        let relabelled = office.schedule_tool("r0", &ada, &json!({ "id": id, "label": "Orders" })).unwrap();
        assert_eq!(relabelled["schedule"]["condition"], "./new-orders.sh", "a change leaves the condition as it was");
        let cleared = office.schedule_tool("r0", &ada, &json!({ "id": id, "condition": "" })).unwrap();
        assert!(cleared["schedule"].get("condition").is_none(), "{cleared}");
        assert_eq!(office.schedule_tool("r0", &bo, &watch).unwrap_err().message, CONDITION_NEEDS_AUTONOMY);
        drop(office);
    }

    /// Ada (autonomous, reports to you) with Bo and Eve reporting to her, Cy reporting to Bo, and Di reporting to you.
    fn managers_office() -> (Office0, [Employee; 5]) {
        let o = office();
        let ada = Employee { clearance: Clearance::Autonomous, ..employee(&o.db, "Ada", None) };
        o.db.save_employee(&ada).unwrap();
        let bo = employee(&o.db, "Bo", Some(&ada.id));
        let eve = employee(&o.db, "Eve", Some(&ada.id));
        let cy = employee(&o.db, "Cy", Some(&bo.id));
        let di = employee(&o.db, "Di", None);
        (o, [ada, bo, eve, cy, di])
    }

    /// `e`'s schedules apart from the weekly review every employee gets.
    fn routines(office: &Office, e: &Employee) -> Vec<Schedule> {
        office.schedules(&e.id).unwrap().into_iter().filter(|s| !s.review).collect()
    }

    /// The schedule labelled `label` in a list `schedules` returned.
    fn named<'a>(list: &'a Value, label: &str) -> &'a Value {
        list.as_array().unwrap().iter().find(|s| s["label"] == label).unwrap_or_else(|| panic!("no '{label}' in {list}"))
    }

    fn drafts(cron: &str) -> Value {
        json!({ "for": "bo", "label": "Supplier drafts", "cron": cron, "instruction": "Find supplier emails and draft replies with supplier-mail." })
    }

    #[tokio::test]
    async fn a_manager_sets_a_routine_on_a_report_and_only_that_manager_changes_it() {
        let (o, [ada, bo, ..]) = managers_office();
        let talk = saved_run(&o.db, &ada, task("Set Bo up"), "Have Bo draft supplier replies every morning.", RunState::Succeeded, 5, None);
        let office = held_office(&o).await;

        let made = office.schedule_tool(&talk.id, &ada, &drafts("0 8 * * *")).unwrap();
        let id = made["schedule"]["id"].as_str().unwrap().to_string();
        assert_eq!(made["schedule"]["employeeId"], json!(bo.id), "it runs as Bo");
        let stored = o.db.schedule(&id).unwrap().unwrap().0;
        assert!(stored.set_by_manager);
        assert!(saved(&o.db, &talk.id).cards.is_empty(), "set with you watching, so no card");

        // Bo sees it as Ada's, and Ada sees it beside her own.
        let theirs = office.my_schedules(&bo).unwrap();
        let drafted = named(&theirs["schedules"], "Supplier drafts");
        assert_eq!(drafted["setBy"], "Ada", "{theirs}");
        assert!(drafted.get("setByManager").is_none(), "{theirs}");
        assert!(named(&theirs["schedules"], "Weekly review").get("setBy").is_none(), "{theirs}");
        let mine = office.my_schedules(&ada).unwrap();
        assert!(mine["schedules"].as_array().unwrap().iter().all(|s| s["label"] != "Supplier drafts"), "{mine}");
        let set = named(&mine["yourReports"], "Supplier drafts");
        assert_eq!((set["for"].as_str(), set["setByYou"].as_bool()), (Some("Bo"), Some(true)), "{mine}");

        // Bo cannot change or remove it.
        let ask = "Ada set 'Supplier drafts' for you, so only Ada can change or remove it: ask Ada.";
        assert_eq!(office.schedule_tool("r0", &bo, &json!({ "id": id, "enabled": false })).unwrap_err().message, ask);
        assert_eq!(office.unschedule_tool(&bo, &id).unwrap_err().message, ask);

        // Ada changes it, and a save from the app keeps it hers.
        office.schedule_tool(&talk.id, &ada, &json!({ "id": id, "cron": "30 8 * * 1-5" })).unwrap();
        office.save_schedule(Schedule { label: "Supplier".into(), ..o.db.schedule(&id).unwrap().unwrap().0 }.draft()).unwrap();
        let stored = o.db.schedule(&id).unwrap().unwrap().0;
        assert_eq!((stored.cron.as_str(), stored.label.as_str(), stored.set_by_manager), ("30 8 * * 1-5", "Supplier", true));
        assert_eq!(office.unschedule_tool(&ada, &id).unwrap(), json!({ "deleted": id }));
        drop(office);
    }

    #[tokio::test]
    async fn a_routine_is_set_only_on_a_direct_report_and_never_moved_or_taken_over() {
        let (o, [ada, bo, eve, cy, di]) = managers_office();
        let talk = saved_run(&o.db, &ada, task("Set Bo up"), "Set it up.", RunState::Succeeded, 5, None);
        let office = held_office(&o).await;
        let routine = |to: &str| json!({ "for": to, "cron": "0 8 * * *", "instruction": "Draft replies." });

        for (caller, to) in [(&ada, "Cy"), (&ada, "Di"), (&ada, "Ada"), (&bo, "Ada"), (&ada, "nobody")] {
            let refused = office.schedule_tool(&talk.id, caller, &routine(to)).unwrap_err().message;
            assert_eq!(refused, format!("'{to}' is not one of your direct reports. Call team() for the list."));
        }
        assert!(routines(&office, &cy).is_empty() && routines(&office, &di).is_empty());

        // The command a condition runs would run as the report: never with for.
        let watch = json!({ "for": "Bo", "cron": "*/10 * * * *", "instruction": "Answer orders.", "condition": "./orders.sh" });
        assert_eq!(office.schedule_tool(&talk.id, &ada, &watch).unwrap_err().message, FOR_NO_CONDITION);

        let id = office.schedule_tool(&talk.id, &ada, &routine("Bo")).unwrap()["schedule"]["id"].as_str().unwrap().to_string();
        assert_eq!(office.schedule_tool(&talk.id, &ada, &json!({ "id": id, "condition": "./orders.sh" })).unwrap_err().message, FOR_NO_CONDITION);
        let moved = office.schedule_tool(&talk.id, &ada, &json!({ "id": id, "for": "Eve" })).unwrap_err().message;
        assert_eq!(moved, format!("'{id}' is Bo's routine, and a routine cannot move to someone else: unschedule it and set a new one."));
        assert!(routines(&office, &eve).is_empty());

        // Bo's own routine stays Bo's: Ada sees it but cannot change it, and Bo still can.
        let own = office.schedule_tool("r0", &bo, &json!({ "label": "Café check", "cron": "0 9 * * *", "instruction": "Check the café inbox." })).unwrap();
        let own_id = own["schedule"]["id"].as_str().unwrap().to_string();
        let listed = office.my_schedules(&ada).unwrap();
        let theirs: Vec<(&str, bool)> = listed["yourReports"].as_array().unwrap().iter().filter(|s| s["review"] == false).map(|s| (s["label"].as_str().unwrap(), s["setByYou"].as_bool().unwrap())).collect();
        assert_eq!(theirs.len(), 2, "{listed}");
        assert!(theirs.contains(&("Café check", false)), "{listed}");
        let theirs_only = "'Café check' is Bo's own routine, so only Bo can change or remove it: hand Bo a task if it should change.";
        assert_eq!(office.schedule_tool(&talk.id, &ada, &json!({ "id": own_id, "enabled": false })).unwrap_err().message, theirs_only);
        assert_eq!(office.schedule_tool(&talk.id, &ada, &json!({ "id": own_id, "for": "Bo", "enabled": false })).unwrap_err().message, theirs_only);
        assert_eq!(office.unschedule_tool(&ada, &own_id).unwrap_err().message, theirs_only);
        assert_eq!(office.schedule_tool("r0", &bo, &json!({ "id": own_id, "enabled": false })).unwrap()["schedule"]["enabled"], false);
        assert!(!o.db.schedule(&own_id).unwrap().unwrap().0.set_by_manager);
        // Di, who is not Ada's report, hears nothing about Ada's routines.
        assert_eq!(office.unschedule_tool(&di, &id).unwrap_err().message, format!("'{id}' is not one of your schedules. Call schedules() for the list."));
        drop(office);
    }

    #[tokio::test]
    async fn with_nobody_watching_a_reports_routines_start_at_most_four_runs_a_day_together() {
        let (o, [ada, bo, ..]) = managers_office();
        let alone = saved_run(&o.db, &ada, standup("s0"), "Stand-up.", RunState::Succeeded, 5, None);
        let tapped = saved_run(&o.db, &ada, RunKind::Reply { to_run_id: alone.id.clone(), label: "Stand-up".into(), task: false, card: true }, "Yes.", RunState::Succeeded, 4, None);
        let talk = saved_run(&o.db, &ada, task("Set Bo up"), "Set it up.", RunState::Succeeded, 3, None);
        let office = held_office(&o).await;
        let cap = "Outside a conversation with Pat, the routines you set for Bo start at most 4 runs on any day between them, and this would make more. Set it to fire less often, or set it in a conversation with Pat.";

        assert_eq!(office.schedule_tool(&alone.id, &ada, &drafts("*/10 * * * *")).unwrap_err().message, cap);
        assert_eq!(office.schedule_tool(&tapped.id, &ada, &drafts("*/10 * * * *")).unwrap_err().message, cap, "a tap on a card is not a conversation");
        assert!(routines(&office, &bo).is_empty());
        // Bo's own routines are not Ada's to count.
        office.schedule_tool("r0", &bo, &json!({ "label": "Inbox", "cron": "*/5 * * * *", "instruction": "Sweep." })).unwrap();

        let first = office.schedule_tool(&alone.id, &ada, &drafts("0 8,12 * * *")).unwrap();
        let first_id = first["schedule"]["id"].as_str().unwrap().to_string();
        let second = office.schedule_tool(&alone.id, &ada, &json!({ "for": "Bo", "label": "Café replies", "cron": "0 9,13 * * *", "instruction": "Answer the café's posts." })).unwrap();
        // Split into another routine, or grown in place, it still counts as one.
        assert_eq!(office.schedule_tool(&alone.id, &ada, &json!({ "for": "Bo", "cron": "0 17 * * *", "instruction": "One more." })).unwrap_err().message, cap);
        assert_eq!(office.schedule_tool(&alone.id, &ada, &json!({ "id": first_id, "cron": "0 8,12,16 * * *" })).unwrap_err().message, cap);
        assert_eq!(office.schedule_tool(&alone.id, &ada, &json!({ "for": "Bo", "cron": "0 17 1 * *", "instruction": "Monthly." })).unwrap_err().message, cap, "a day it fires on");
        // Turning one off makes room.
        office.schedule_tool(&alone.id, &ada, &json!({ "id": first_id, "enabled": false })).unwrap();
        office.schedule_tool(&alone.id, &ada, &json!({ "for": "Bo", "label": "Evening", "cron": "0 17 * * *", "instruction": "One more." })).unwrap();
        // With you watching, the limit is yours to judge.
        office.schedule_tool(&talk.id, &ada, &json!({ "id": first_id, "enabled": true, "cron": "*/10 * * * *" })).unwrap();

        // You heard about each one set or changed alone: one news card per routine, the latest word on each.
        let cards = saved(&o.db, &alone.id).cards;
        let said: Vec<(&str, bool)> = cards.iter().map(|c| (c.message.as_str(), c.ask == CardAsk::News)).collect();
        assert_eq!(said, [("Ada changed Bo's routine 'Supplier drafts'", true), ("Ada set a routine for Bo: 'Café replies'", true), ("Ada set a routine for Bo: 'Evening'", true)], "{cards:?}");
        assert_eq!(cards[1].key.as_deref(), Some(format!("routine:{}", second["schedule"]["id"].as_str().unwrap()).as_str()));
        let when = second["when"].as_str().unwrap().trim_end_matches('.');
        assert_eq!(cards[1].why.as_deref(), Some(format!("{when}. Answer the café's posts.").as_str()), "when it runs, then what it does");
        assert!(saved(&o.db, &talk.id).cards.is_empty() && saved(&o.db, &tapped.id).cards.is_empty());
        drop(office);
    }

    #[tokio::test]
    async fn the_daily_limit_sees_a_leap_day_and_counts_a_repeated_clock_slot_once() {
        let (o, [ada, bo, ..]) = managers_office();
        let alone = saved_run(&o.db, &ada, standup("s0"), "Stand-up.", RunState::Succeeded, 5, None);
        let settings = AppSettings { time_zone: Some("Australia/Sydney".into()), ..o.db.settings().unwrap().unwrap_or_default() };
        o.db.set_settings(&settings).unwrap();
        let office = held_office(&o).await;
        let cap = "Outside a conversation with Pat, the routines you set for Bo start at most 4 runs on any day between them, and this would make more. Set it to fire less often, or set it in a conversation with Pat.";
        assert_eq!(office.schedule_tool(&alone.id, &ada, &drafts("0 0-23 29 2 *")).unwrap_err().message, cap, "a leap day, however far off");
        assert!(routines(&office, &bo).is_empty());

        // The clocks go back an hour on the first Sunday of April in Sydney, so 2:00 comes round twice that night.
        use chrono::Datelike;
        let tz = office_zone(&o.db).unwrap();
        let today = now().with_timezone(&tz).date_naive();
        let april = |y: i32| (1..=7).filter_map(|d| chrono::NaiveDate::from_ymd_opt(y, 4, d)).find(|d| d.weekday() == chrono::Weekday::Sun).unwrap();
        let change = Some(april(today.year())).filter(|d| *d > today).unwrap_or_else(|| april(today.year() + 1));
        let night = |hours: &str| format!("0 {hours} {} 4 *", change.day());
        let repeated = schedule::slots_after(&schedule::parse(&night("0-3")).unwrap(), now(), &tz).filter(|t| t.with_timezone(&tz).date_naive() == change).count();
        assert_eq!(repeated, 5, "four clock times, five runs");
        assert_eq!(office.schedule_tool(&alone.id, &ada, &drafts(&night("0-4"))).unwrap_err().message, cap);
        office.schedule_tool(&alone.id, &ada, &drafts(&night("0-3"))).unwrap();
        drop(office);
    }

    #[tokio::test]
    async fn the_scheduler_holds_a_reports_routines_to_four_runs_a_day_after_a_retime_or_a_reset() {
        use chrono::Timelike;
        let (o, [ada, bo, ..]) = managers_office();
        let alone = saved_run(&o.db, &ada, standup("s0"), "Stand-up.", RunState::Succeeded, 5, None);
        let talk = saved_run(&o.db, &ada, task("Set Bo up"), "Set it up.", RunState::Succeeded, 3, None);
        let office = held_office(&o).await;
        let tz = office_zone(&o.db).unwrap();
        // A slot a minute from now, and a scheduler pass a minute after it.
        let soon = (now() + chrono::Duration::minutes(1)).with_timezone(&tz);
        let (cron, at) = (format!("{} {} * * *", soon.minute(), soon.hour()), now() + chrono::Duration::minutes(2));
        let queued = |id: &str| o.db.schedule_has_queued_run(id).unwrap();
        let id_of = |v: Value| v["schedule"]["id"].as_str().unwrap().to_string();

        let id = id_of(office.schedule_tool(&alone.id, &ada, &drafts("0 8 * * *")).unwrap());
        // Four of its runs already started today.
        for i in 1..=4 {
            let t = day_start(at, &tz) + chrono::Duration::seconds(i);
            let kind = RunKind::Scheduled { schedule_id: id.clone(), slot: t, label: "Supplier drafts".into(), quiet: false, model: None, effort: None, review: false, office: false };
            let mut r = Run::new(&bo.id, kind, "Go.".into(), t);
            (r.state, r.ended_at) = (RunState::Succeeded, Some(t));
            assert!(o.db.insert_run(&r, &r.id.clone()).unwrap());
        }
        office.schedule_tool(&alone.id, &ada, &json!({ "id": id, "cron": cron })).unwrap();
        office.tick(at).unwrap();
        assert!(!queued(&id), "retimed to later today, it starts no fifth run");

        office.unschedule_tool(&ada, &id).unwrap();
        let again = id_of(office.schedule_tool(&alone.id, &ada, &drafts(&cron)).unwrap());
        office.tick(at).unwrap();
        assert!(!queued(&again), "removed and set again, the runs it started still count");

        // A routine set with you watching is yours to judge, and a conversation with you lifts the limit.
        let judged = id_of(office.schedule_tool(&talk.id, &ada, &json!({ "for": "Bo", "label": "Judged", "cron": cron, "instruction": "Sweep." })).unwrap());
        office.tick(at).unwrap();
        assert!(queued(&judged));
        let later = id_of(office.schedule_tool(&alone.id, &ada, &json!({ "for": "Bo", "label": "Later", "cron": cron, "instruction": "Sweep." })).unwrap());
        saved_run(&o.db, &ada, task("About Bo"), "How is Bo doing?", RunState::Running, 0, None);
        office.tick(at).unwrap();
        assert!(queued(&later));
        drop(office);
    }

    #[tokio::test]
    async fn a_routine_its_employee_changed_with_no_agent_manager_stays_theirs() {
        let (o, [ada, bo, ..]) = managers_office();
        let talk = saved_run(&o.db, &ada, task("Set Bo up"), "Set it up.", RunState::Succeeded, 5, None);
        let office = held_office(&o).await;
        let id = office.schedule_tool(&talk.id, &ada, &drafts("0 8 * * *")).unwrap()["schedule"]["id"].as_str().unwrap().to_string();

        // Bo moves under a person, so the routine reads as his, and he changes it.
        let sam = crate::fixtures::person();
        o.db.save_person(&sam).unwrap();
        let under_sam = Employee { manager_id: Some(sam.id.clone()), ..bo.clone() };
        o.db.save_employee(&under_sam).unwrap();
        office.schedule_tool("r0", &under_sam, &json!({ "id": id, "cron": "*/5 * * * *" })).unwrap();
        let stored = o.db.schedule(&id).unwrap().unwrap().0;
        assert!(!stored.set_by_manager && !stored.unattended);

        // Back under Ada, it stays his: it never comes back as hers, over the limit and with no card.
        o.db.save_employee(&bo).unwrap();
        let mine = office.my_schedules(&ada).unwrap();
        assert_eq!(named(&mine["yourReports"], "Supplier drafts")["setByYou"], false, "{mine}");
        let own = "'Supplier drafts' is Bo's own routine, so only Bo can change or remove it: hand Bo a task if it should change.";
        assert_eq!(office.schedule_tool(&talk.id, &ada, &json!({ "id": id, "enabled": false })).unwrap_err().message, own);
        drop(office);
    }

    #[tokio::test]
    async fn a_routine_you_cannot_hear_about_is_not_set() {
        let (o, [ada, bo, ..]) = managers_office();
        let mut full = saved_run(&o.db, &ada, standup("s0"), "Stand-up.", RunState::Succeeded, 5, None);
        full.cards = (0..CARDS_PER_RUN).map(|n| Card::new(&format!("Ship {n}?"), None, Some(format!("ship:{n}")), CardAsk::Question)).collect();
        o.db.save_run(&full).unwrap();
        let office = held_office(&o).await;
        let made = office.schedule_tool(&full.id, &ada, &drafts("0 8 * * *")).unwrap_err().message;
        assert_eq!(made, format!("This run already has {CARDS_PER_RUN} cards waiting. Put the rest in your report."));
        assert!(routines(&office, &bo).is_empty(), "nothing set that you were not told about");

        let talk = saved_run(&o.db, &ada, task("Set Bo up"), "Set it up.", RunState::Succeeded, 3, None);
        let id = office.schedule_tool(&talk.id, &ada, &drafts("0 8 * * *")).unwrap()["schedule"]["id"].as_str().unwrap().to_string();
        assert!(office.schedule_tool(&full.id, &ada, &json!({ "id": id, "cron": "0 9 * * *" })).is_err());
        assert_eq!(o.db.schedule(&id).unwrap().unwrap().0.cron, "0 8 * * *", "the change is put back");
        drop(office);
    }

    #[tokio::test]
    async fn name_thread_names_the_thread_its_run_is_in() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let first = saved_run(&o.db, &ada, task("Can you look at the sale"), "Can you look at the sale?", RunState::Succeeded, 30, None);
        let reply = Run::new(&ada.id, RunKind::Reply { to_run_id: first.id.clone(), label: "Can you look at the sale".into(), task: true, card: false }, "And the emails?".into(), now());
        assert!(o.db.insert_run(&reply, &first.id).unwrap());
        let office = held_office(&o).await;

        assert_eq!(office.name_thread_tool(&reply.id, "  Spring sale\n emails ").unwrap(), json!({ "named": "Spring sale emails" }));
        assert_eq!(saved(&o.db, &first.id).title.as_deref(), Some("Spring sale emails"), "on the conversation's first run");
        assert_eq!(saved(&o.db, &reply.id).title, None);
        assert!(office.name_thread_tool(&reply.id, " ").unwrap_err().message.starts_with("Give the thread a name of a few words"));
        assert_eq!(office.name_thread_tool(&reply.id, &"x".repeat(61)).unwrap_err().message, "title is at most 60 characters.");
        office.name_thread_tool(&reply.id, &"x".repeat(60)).unwrap();

        // A report still being written names its own thread, and its end keeps the name.
        let report = saved_run(&o.db, &ada, standup("s1"), "Stand-up.", RunState::Running, 5, None);
        let live = Active { token: "t".into(), employee_id: ada.id.clone(), ..Default::default() };
        lock(&office.0.active).insert(report.id.clone(), live);
        office.name_thread_tool(&report.id, "Weekly numbers").unwrap();
        assert_eq!(saved(&o.db, &report.id).title.as_deref(), Some("Weekly numbers"));
        assert_eq!(lock(&office.0.active)[&report.id].title.as_deref(), Some("Weekly numbers"));
        drop(office);
    }

    #[tokio::test]
    async fn a_review_records_its_number_with_the_change_it_proposes_and_the_work_to_stop() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let kind = RunKind::Scheduled { schedule_id: "r1".into(), slot: now(), label: "Weekly review".into(), quiet: false, model: None, effort: None, review: true, office: false };
        let review = saved_run(&o.db, &ada, kind, "Your weekly review.", RunState::Running, 5, None);
        let office = held_office(&o).await;
        lock(&office.0.active).insert(review.id.clone(), Active { token: "t".into(), employee_id: ada.id.clone(), ..Default::default() });
        let change = "Send Zoë's café digest at 9 am, not 7 am";
        let args = json!({ "metric": "Signups", "value": "42", "change": "+3", "nextChange": format!(" {change}\n"), "stop": "The Friday competitor scan" });
        assert_eq!(office.report_number_tool(&review.id, &args).unwrap(), json!({ "recorded": true }));
        let score = lock(&office.0.active)[&review.id].score.clone().unwrap();
        assert_eq!((score.next_change.as_str(), score.stop.as_str()), (change, "The Friday competitor scan"));

        let at_most = "é".repeat(200);
        let long = json!({ "metric": "Signups", "value": "42", "change": "+3", "nextChange": at_most });
        assert_eq!(office.report_number_tool(&review.id, &long).unwrap(), json!({ "recorded": true }), "200 characters, counted as characters");
        let longer = json!({ "metric": "Signups", "value": "42", "change": "+3", "stop": "é".repeat(201) });
        assert_eq!(office.report_number_tool(&review.id, &longer).unwrap_err().message, "stop is at most 200 characters.");
        let without = json!({ "metric": "Signups", "value": "42", "change": "+3" });
        office.report_number_tool(&review.id, &without).unwrap();
        let score = lock(&office.0.active)[&review.id].score.clone().unwrap();
        assert_eq!((score.next_change.as_str(), score.stop.as_str()), ("", ""), "both are optional");
        drop(office);
    }

    #[tokio::test]
    async fn a_review_records_what_worked_and_what_didnt_beside_the_change_it_proposed_last_week() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let at = now();
        let review = Schedule {
            id: "r1".into(), employee_id: ada.id.clone(), label: "Weekly review".into(), cron: "0 16 * * 5".into(), instruction: String::new(), enabled: true,
            created_at: None, misfire: Default::default(), quiet: false, model: None, effort: None, review: true, office: false, active_hours: false, condition: None, set_by_manager: false, unattended: false, condition_log: None, next_fire: None,
        };
        o.db.save_schedule(&review, at).unwrap();
        let week = |slot: Ts| RunKind::Scheduled { schedule_id: "r1".into(), slot, label: "Weekly review".into(), quiet: false, model: None, effort: None, review: true, office: false };
        let mut before = saved_run(&o.db, &ada, week(at - chrono::Duration::days(7)), "Your weekly review.", RunState::Succeeded, 60 * 24 * 7, None);
        before.score = Some(Score { metric: "Signups".into(), value: "39".into(), next_change: "Send Zoë's digest at 9 am".into(), ..Default::default() });
        o.db.save_run(&before).unwrap();
        let this = saved_run(&o.db, &ada, week(at), "Your weekly review.", RunState::Running, 5, None);
        let office = held_office(&o).await;
        lock(&office.0.active).insert(this.id.clone(), Active { token: "t".into(), employee_id: ada.id.clone(), ..Default::default() });

        let args = json!({ "metric": "Signups", "value": "42", "change": "+3", "worked": " The café newsletter \n", "didntWork": "Zoë's ads ran dry", "lastChange": "made up" });
        office.report_number_tool(&this.id, &args).unwrap();
        let score = lock(&office.0.active)[&this.id].score.clone().unwrap();
        assert_eq!((score.worked.as_str(), score.didnt_work.as_str()), ("The café newsletter", "Zoë's ads ran dry"));
        assert_eq!(score.last_change, "Send Zoë's digest at 9 am", "what last week's review proposed, as OmegaStar found it");
        let longer = json!({ "metric": "Signups", "value": "42", "change": "+3", "didntWork": "é".repeat(201) });
        assert_eq!(office.report_number_tool(&this.id, &longer).unwrap_err().message, "didntWork is at most 200 characters.");
        drop(office);
    }

    #[tokio::test]
    async fn a_first_review_has_no_change_from_last_week() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let kind = RunKind::Scheduled { schedule_id: "r1".into(), slot: now(), label: "Weekly review".into(), quiet: false, model: None, effort: None, review: true, office: false };
        let review = saved_run(&o.db, &ada, kind, "Your weekly review.", RunState::Running, 5, None);
        let office = held_office(&o).await;
        lock(&office.0.active).insert(review.id.clone(), Active { token: "t".into(), employee_id: ada.id.clone(), ..Default::default() });
        office.report_number_tool(&review.id, &json!({ "metric": "Signups", "value": "42", "change": "first count" })).unwrap();
        let score = lock(&office.0.active)[&review.id].score.clone().unwrap();
        assert_eq!((score.worked.as_str(), score.didnt_work.as_str(), score.last_change.as_str()), ("", "", ""));
        drop(office);
    }

    /// Records what it opens, and the notes files it shows as "beside {root}: {path}", and fails on anything ending
    /// in `.fail`.
    #[derive(Default)]
    struct Screen(Mutex<Vec<String>>);
    impl EventSink for Screen {
        fn org_changed(&self) {}
        fn run_updated(&self, _run: &Run) {}
        fn run_events(&self, _run_id: &str, _events: &[RunEvent]) {}
        fn request_updated(&self, _request: &HumanRequest) {}
        fn open(&self, target: &str) -> std::result::Result<(), String> {
            if target.ends_with(".fail") {
                return Err("its app is gone".into());
            }
            lock(&self.0).push(target.to_string());
            Ok(())
        }
        fn show_file(&self, root_id: &str, path: &str) -> std::result::Result<(), String> {
            lock(&self.0).push(format!("beside {root_id}: {path}"));
            Ok(())
        }
    }

    #[tokio::test]
    async fn open_shows_only_what_is_in_the_office_or_a_workspace() {
        let o = office();
        let repo = o.dir.join("repo");
        fs::create_dir_all(&repo).unwrap();
        fs::write(repo.join("notes.md"), "Notes").unwrap();
        fs::write(o.dir.join("outside.md"), "Not theirs").unwrap();
        let ada = Employee { workspaces: vec![repo.to_string_lossy().into_owned()], ..employee(&o.db, "Ada", None) };
        let bo = employee(&o.db, "Bo", None);
        // Finished, so nothing is left to start: whether Pat is in a run depends on its kind alone.
        let talking = saved_run(&o.db, &ada, task("The report"), "Show me the report.", RunState::Succeeded, 1, None);
        let sweep = saved_run(&o.db, &ada, standup("s1"), "Stand-up.", RunState::Succeeded, 1, None);
        let back = RunKind::Reply { to_run_id: talking.id.clone(), label: "The report".into(), task: true, card: false };
        let check = Run { check: Some("c1".into()), state: RunState::Succeeded, ..Run::new(&ada.id, back, "Check.".into(), now()) };
        assert!(o.db.insert_run(&check, &talking.id).unwrap());
        let more = Run { state: RunState::Succeeded, ..Run::new(&ada.id, RunKind::Reply { to_run_id: talking.id.clone(), label: "The report".into(), task: true, card: false }, "And the log?".into(), now()) };
        assert!(o.db.insert_run(&more, &talking.id).unwrap());
        let screen = Arc::new(Screen::default());
        let office = Office::open(o.dir.clone(), screen.clone(), Build::new("0.0.0".into())).await.unwrap();
        let home = office.employee_dir(&ada.id);
        let theirs = office.employee_dir(&bo.id);
        fs::create_dir_all(home.join("workspace")).unwrap();
        fs::create_dir_all(&theirs).unwrap();
        fs::write(home.join("workspace/report.pdf"), "%PDF").unwrap();
        fs::write(home.join("workspace/broken.fail"), "x").unwrap();
        fs::write(home.join("workspace/RUN.TXT"), "Log").unwrap();
        fs::create_dir_all(home.join("workspace/old.md")).unwrap();
        fs::write(theirs.join("draft.md"), "Bo's draft").unwrap();
        let real = |p: PathBuf| fs::canonicalize(p).unwrap().to_string_lossy().into_owned();
        let open = |target: &str| office.open_tool(&talking.id, &ada, target);

        // Only where Pat is in the run: a routine, or a check back in the conversation, has nobody watching.
        for unseen in [&sweep, &check] {
            let err = office.open_tool(&unseen.id, &ada, "https://acme.example/sign-in").unwrap_err().message;
            assert_eq!(err, "Pat is not in this run, so nothing opens on their screen. Put the link on your card instead: a sign-in page goes in the chore's url.");
        }
        assert!(lock(&screen.0).is_empty());

        assert_eq!(open("https://acme.example/sign-in").unwrap(), json!({ "opened": true, "note": "It is open on Pat's screen." }));
        open(&home.join("workspace/report.pdf").to_string_lossy()).unwrap();
        open("workspace").unwrap();
        open("workspace/old.md").unwrap();
        // A notes file shows beside the conversation, from any turn of it.
        assert_eq!(open(&repo.join("notes.md").to_string_lossy()).unwrap(), json!({ "opened": true, "note": "It shows beside your conversation on Pat's screen." }));
        open(&o.dir.join("employees").join("CLAUDE.md").to_string_lossy()).unwrap();
        open(&theirs.join("draft.md").to_string_lossy()).unwrap();
        office.open_tool(&more.id, &ada, "workspace/RUN.TXT").unwrap();
        let beside = |p: PathBuf| format!("beside {}: {}", talking.id, real(p));
        let want = vec![
            "https://acme.example/sign-in".to_string(),
            real(home.join("workspace/report.pdf")),
            real(home.join("workspace")),
            real(home.join("workspace/old.md")),
            beside(repo.join("notes.md")),
            beside(o.dir.join("employees").join("CLAUDE.md")),
            beside(theirs.join("draft.md")),
            beside(home.join("workspace/RUN.TXT")),
        ];
        assert_eq!(*lock(&screen.0), want);

        for (target, why) in [
            ("", "Pass the full path of what to open"),
            ("http://acme.example", "Nothing is at 'http://acme.example'"),
            ("workspace/gone.pdf", "Nothing is at"),
            ("../../outside.md", "You can open what is in your folder"),
        ] {
            assert!(open(target).unwrap_err().message.starts_with(why), "{target}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(o.dir.join("outside.md"), home.join("link.md")).unwrap();
            assert!(open("link.md").unwrap_err().message.starts_with("You can open what is in your folder"), "judged by where a link leads");
        }
        assert_eq!(open("workspace/broken.fail").unwrap_err().message, "It did not open: its app is gone. Tell Pat where it is instead.");
        assert_eq!(lock(&screen.0).len(), want.len(), "nothing it refused reached the screen");
        drop(office);

        let office = held_office(&o).await;
        assert!(office.open_tool(&talking.id, &ada, "workspace").unwrap_err().message.starts_with("It did not open: there is no screen to open it on."));
        assert!(office.open_tool(&talking.id, &ada, "workspace/RUN.TXT").unwrap_err().message.starts_with("It did not open: there is no screen to show it on."));
        drop(office);
    }
}
