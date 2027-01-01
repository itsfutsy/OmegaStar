//! The office tools employees call over MCP (dispatched from `mcp.rs`).

use super::*;
use super::handoffs::{day_start, TASKS_PER_DAY};
use super::inbox::{asks_back, Filing};
use crate::cards;
use crate::own_page;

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

/// How the `why` of a card starts when it asks again what you have already answered (`settled_since`).
const CHANGED: &str = "What changed";

impl Office {
    /// The live run a token belongs to, and its employee.
    pub fn caller(&self, token: &str) -> Option<(String, Employee)> {
        let run_id = lock(&self.0.active).iter().find(|(_, a)| a.token == token).map(|(id, _)| id.clone())?;
        let db = self.db();
        let run = db.run(&run_id).ok()??.run;
        let mut e = db.employee(&run.employee_id).ok()??;
        if let Some(config) = db.execution(&run_id).ok()? {
            config.apply(&mut e);
        }
        Some((run_id, e))
    }

    /// Answers Claude Code's `Stop` hook, asked as the live run `token` belongs to is about to end with
    /// `last_assistant_message`: an empty answer lets it end, and a block sends it back with the reason. `stop_hook_active`
    /// says it was sent back already, and once is enough. What it says on a call is no report, so it is never too long.
    pub fn closing(&self, token: &str, closing: claude::Closing, stop: &Value) -> Value {
        let text = stop["last_assistant_message"].as_str().filter(|_| stop["stop_hook_active"] != true && self.caller(token).is_some_and(|(run, _)| !self.on_call(&run)));
        let ceo = ceo_of(&self.db()).unwrap_or_default();
        match text.and_then(|t| closing.too_long(t, &ceo)) {
            Some(reason) => json!({ "decision": "block", "reason": reason }),
            None => json!({}),
        }
    }

    /// The caller's direct reports, with what they own, whether they are free, what they did last and how many tasks
    /// the caller handed them today.
    pub fn team(&self, caller: &Employee) -> Result<Value> {
        let db = self.db();
        let now = now();
        let settings = db.settings()?.unwrap_or_default();
        let today = day_start(now, &settings.zone());
        let reports: Vec<Value> = db
            .employees()?
            .iter()
            .filter(|e| e.reports_to(&caller.id))
            .map(|e| {
                let v = Self::presence(&db, e, now, &settings)?;
                Ok(json!({
                    "id": e.id, "name": e.name, "slug": e.slug, "title": e.title, "description": e.description,
                    "presence": v.presence,
                    "owns": self.owns_names(&e.id),
                    "lastSummary": v.last_run.and_then(|r| r.summary),
                    "tasksToday": db.delegated_since(&caller.id, &e.id, today)?,
                }))
            })
            .collect::<Result<_>>()?;
        Ok(json!({ "reports": reports, "tasksPerDay": TASKS_PER_DAY }))
    }

    /// Every other agent, with what they are for, what they own, who they report to and whether they are free.
    pub fn colleagues(&self, caller: &Employee) -> Result<Value> {
        let db = self.db();
        let now = now();
        let settings = db.settings()?.unwrap_or_default();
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
                let v = Self::presence(&db, e, now, &settings)?;
                Ok(json!({
                    "id": e.id, "name": e.name, "slug": e.slug, "title": e.title,
                    "description": e.description,
                    "reportsTo": manager_name(&e.manager_id),
                    "owns": self.owns_names(&e.id),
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

    /// The store serializes verdicts. Claim the run only after its transaction
    /// commits so a failed save can be retried without duplicating a follow-up.
    pub(super) fn record_verdict<T>(&self, caller_run: &str, save: impl FnOnce(&Store) -> Result<T>) -> Result<T> {
        let db = self.db();
        {
            let active = lock(&self.0.active);
            let a = active.get(caller_run).ok_or_else(|| AppError::invalid("this run has ended"))?;
            if a.verdict {
                return Err(AppError::conflict("you already recorded what you found in this run"));
            }
        }
        let result = db.tx(|| save(&db))?;
        if let Some(a) = lock(&self.0.active).get_mut(caller_run) {
            a.verdict = true;
        }
        Ok(result)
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
        let at = now();
        let (words, note) = (text("response"), text("note"));
        let (applied, r, follow_up) = self.record_verdict(caller_run, |db| {
            let mut r = db.request(&id)?.ok_or_else(|| AppError::not_found("request not found"))?;
            let said = if !words.is_empty() { words.clone() } else if !note.is_empty() { note.clone() } else { text("verdict") };
            let heard = Heard { at, from: Self::person_name(db, &r.person_id)?, text: said.clone(), verdict, note };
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
            let follow_up = if let Applied::Resolve { state, response } = &applied {
                let (resolved, follow_up) = Self::resolve_request_in(db, &id, *state, Some(response.clone()), None)?;
                r = resolved;
                follow_up
            } else {
                None
            };
            Ok((applied, r, follow_up))
        })?;
        let next = match (&applied, verdict) {
            (Applied::Stale, _) => "Nothing changed: the request was already answered or is no longer watched. Send nothing; end now with one line.",
            (Applied::Kept, Verdict::NoReply) if nudging => "Recorded: no reply yet. Send the reminder now, as your instructions say.",
            (Applied::Kept, _) if nudging => "Recorded. Send nothing; end now with one line.",
            (Applied::Kept, _) => "Recorded. OmegaStar keeps watching. End now with one line.",
            (Applied::Resolve { .. }, _) => "Recorded. A follow-up run carries on with their reply. Send nothing; end now with one line.",
        };
        match applied {
            Applied::Resolve { .. } => self.announce_resolution(&r, follow_up),
            Applied::Kept => self.announce(&r),
            Applied::Stale => {}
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
        let mut mine = vec![];
        for s in self.schedules(&caller.id)? {
            let mut shown = super::schedules::for_agent(&s, &tz)?;
            if let Some(manager) = routine_setter(&self.db(), &s)? {
                shown["setBy"] = manager.name.into();
            }
            mine.push(shown);
        }
        let reports: Vec<Employee> = self.db().employees()?.into_iter().filter(|e| e.reports_to(&caller.id)).collect();
        let mut theirs = vec![];
        for r in &reports {
            for s in self.schedules(&r.id)? {
                let mut v = super::schedules::for_agent(&s, &tz)?;
                v["for"] = r.name.clone().into();
                v["setByYou"] = s.set_by_manager.into();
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
                    urgent: false,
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
        if let Some(v) = flag("urgent") {
            d.urgent = v;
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
        // The piece of work it keeps going: the one named, else for a new routine of the caller's own the piece this run is
        // in. None leaves it as it was.
        let work = match text("work").map(str::trim).filter(|w| !w.is_empty()) {
            Some(id) => Some(super::work::named_work(&self.db(), &caller.id, id)?),
            None if before.is_none() && !managed => Some(self.db().default_work(caller_run)?),
            None => None,
        };
        let mut s = self.save_schedule(d)?;
        // A routine set for a report stays its manager's, and one its employee changes is theirs from then on, whoever
        // manages them later. Set or made to fire more with nobody watching, it keeps to the daily limit when it runs
        // (`routine_cap_reached`); any change with you watching is yours to judge.
        let unattended = managed && told.is_some() && (fires_more || s.unattended);
        let work = work.unwrap_or_else(|| s.work.clone());
        if (s.set_by_manager, s.unattended, &s.work) != (managed, unattended, &work) {
            (s.set_by_manager, s.unattended, s.work) = (managed, unattended, work);
            let last = self.db().schedule(&s.id)?.map_or_else(now, |(_, last)| last);
            self.db().save_schedule(&s, last)?;
        }
        let tz = self.settings()?.zone();
        let when = schedule::description(&s.cron);
        if let Some(report) = told {
            let message = match before {
                None => format!("{} set a schedule for {}: '{}'", caller.name, report.name, s.label),
                Some(_) => format!("{} changed {}'s schedule '{}'", caller.name, report.name, s.label),
            };
            let why = claude::clip(&claude::one_line(&format!("{}. {}{}", when.trim_end_matches('.'), if s.urgent { "Urgent: can start when the office is full. " } else { "" }, s.instruction)), 140);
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
        if let Some(tip) = super::schedules::light_model_tip(&s, &tz) {
            out["tip"] = tip.into();
        }
        if let Some(belongs) = super::work::belongs_to(&self.db(), s.work.as_deref(), super::work::ROUTINE_BELONGS)? {
            out["work"] = belongs.into();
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

    /// Check whether a chat is ready for a decision. Return true only for a revision of a decision
    /// paused in this thread: any other key is a decision of its own. A routine cannot revise a decision being
    /// discussed elsewhere.
    fn validate_chat_card(&self, run: &Run, card: &Card) -> Result<bool> {
        if !run.kind.is_conversation() {
            return Ok(false);
        }
        match card.ask {
            CardAsk::Question => return Err(AppError::invalid("Ask this question in your chat reply. Pin it with chat_plan so it stays visible until answered.")),
            CardAsk::Choices { .. } | CardAsk::Items { .. } => {}
            _ => return Ok(false),
        }
        if run.chat_plan.as_ref().is_some_and(|p| p.question.is_some()) {
            return Err(AppError::invalid("The plan still has a question. If it is a fact you need first, wait for the reply before requesting approval. If it is a decision too, call chat_plan without the question and put it on its own card beside this one."));
        }
        if card.brief.is_empty() {
            return Err(AppError::invalid("If the action is ready, include a brief with scope, recommendation, evidence and trade-off. Otherwise continue in chat."));
        }
        let thread = Self::thread_in(&self.db(), &run.id)?;
        let earlier = thread.turns().rev().filter(|r| r.id != run.id && r.state.is_finished());
        if threads::keeps_question(run) && threads::chat_question(earlier).is_some() {
            return Err(AppError::invalid("The chat still has an open question. Wait for the owner to answer in chat."));
        }
        let revises = thread.turns().flat_map(Run::open_cards).any(|c| c.discussing && c.key == card.key);
        Ok(revises)
    }

    /// Puts something in front of you as a card on the calling run: an item in your Inbox with the answer built in, and a
    /// desktop notification (`ask_card`). A question someone already asked you (same key, or the same chore) joins that
    /// item and notifies nobody again, and so does an edit of the caller's own card about the same thing. A list raised
    /// while the caller's list about the same thing is open grows it (`cards::grow`). A question you have settled since the
    /// calling run started is not asked again: the caller hears your answer instead (`settled_since`).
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
        let run = self.run(caller_run)?;
        let ceo = ceo_of(&self.db())?;
        // A turn of an older build's chat: a card there would never reach them.
        if run.kind.lane() == Lane::Chat {
            return Err(AppError::invalid(format!("Ask {ceo} in your reply instead: a card from this run would not reach them.")));
        }
        let paused_here = self.validate_chat_card(&run, &card)?;
        let mine = match card.topic() {
            Some(t) => self.own_cards(caller, &t)?,
            None => vec![],
        };
        let (mine, answered): (Vec<Card>, Vec<Card>) = mine.into_iter().filter(|c| card.shares_entry(c)).partition(Card::waiting);
        if mine.is_empty() {
            if let Some(note) = self.settled_since(run.started_at.unwrap_or(run.created_at), &answered, &card, &ceo)? {
                return Ok(json!({ "notified": false, "note": note }));
            }
        }
        let revising = mine.iter().any(|old| old.discussing);
        if revising {
            if !paused_here {
                return Err(AppError::invalid(format!("{ceo} is talking this decision over in the chat it came from. Leave it there.")));
            }
            if !card.explains_revision() {
                return Err(AppError::invalid("For this revision include a brief row labelled What changed. If still discussing, reply in chat instead."));
            }
            // A revision is the complete new scope. Removed items stay removed, including preselected ones.
            for old in &mine {
                cards::share_edits(old, &mut card);
            }
        }
        let open_lists: Vec<Vec<CardItem>> = mine
            .iter()
            .filter_map(|c| match &c.ask {
                CardAsk::Items { items, .. } => Some(items.clone()),
                _ => None,
            })
            .collect();
        let grown = match &mut card.ask {
            CardAsk::Items { items, .. } if !revising && !open_lists.is_empty() => {
                let raised: HashSet<String> = items.iter().map(|i| i.id.clone()).collect();
                *items = cards::grow(open_lists.into_iter().chain([std::mem::take(items)]))?;
                let kept: Vec<&str> = items.iter().filter(|i| i.edited && raised.contains(&i.id)).map(|i| i.id.as_str()).collect();
                let kept = if kept.is_empty() { String::new() } else { format!(" {ceo} edited {} on the card, so it keeps their words there, not yours.", cards::listed(&kept)) };
                Some((items.len(), kept))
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
            (Some((n, kept)), ..) => format!("Added to your open list about this: the card now holds {n} items, one item in {ceo}'s Inbox, and they were not notified again.{kept} Finish this run now; do not wait for it."),
            (_, true, true) => format!("Recorded. {ceo} has been asked. When they press Done, this conversation carries on with a short message. Carry on without it now, or finish."),
            (_, true, false) => format!("{ceo} has already been asked to do this for another run. When they press Done, this conversation carries on too. Carry on without it now, or finish."),
            _ if news => format!("Recorded in {ceo}'s Updates. No acknowledgement is needed."),
            _ if revising => "Revised the pending decision. Wait for a new explicit answer before acting.".to_string(),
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
        rows.truncate(cards::MAX_BRIEF_ROWS);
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
        let room = cards::MAX_BRIEF_ROWS;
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

    /// Changes the caller's own title or description (`cards::profile_change`): at once in a run you are
    /// watching (`ceo_watching`), where you asked for it, and from any other run on a card that makes the change when
    /// you tap Use it (`carry_out`). One card holds every change still waiting, the newest word on each field winning;
    /// a change made with you withdraws it. Their starters are saved at once from any run: they change only the rows a
    /// new conversation offers.
    pub fn update_profile_tool(&self, caller_run: &str, caller: &Employee, args: &Value) -> Result<Value> {
        let (change, starters) = (cards::profile_change(args)?, cards::starters(args)?);
        let (run, ceo) = {
            let db = self.db();
            (db.run(caller_run)?.ok_or_else(|| AppError::not_found("run not found"))?.run, ceo_of(&db)?)
        };
        let starters_note = if starters.is_some() { "Your starters are saved: a new conversation with you offers them now. " } else { "" };
        if let Some(starters) = starters {
            {
                let db = self.db();
                let e = db.employee(&caller.id)?.ok_or_else(|| AppError::not_found("employee not found"))?;
                Self::save_member(&db, &Employee { starters, ..e })?;
            }
            self.sink().org_changed();
            if change == ProfileChange::default() {
                return Ok(json!({ "updated": true, "note": starters_note.trim_end() }));
            }
        }
        let key = format!("profile:{}", caller.slug);
        let pending = self.own_pending(caller, &key)?;
        if ceo_watching(&run) {
            self.change_profile(&self.db(), &caller.id, &change)?;
            self.sink().org_changed();
            let mut note = format!("{starters_note}Done: your profile reads this now, and your handbook shows it from your next run. Tell {ceo} what changed in your reply.");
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
        let note = format!("{starters_note}Recorded. {ceo} sees your profile change on a card, with any change you proposed before that is still waiting, and OmegaStar changes your profile when they tap Use it. Their answer comes back to you. Finish this run now; do not wait for it.");
        Ok(json!({ "updated": false, "notified": notified, "note": note }))
    }

    /// Every skill name `e` may be given work under: their own skills, then the catalog skills granted to them, each
    /// once, in order.
    pub(super) fn skill_names(&self, e: &Employee) -> Vec<String> {
        let mut own: Vec<String> = own_skills::own_skill_names(&self.skills_dir(&e.id)).into_iter().collect();
        own.sort();
        if e.skills.keys.is_empty() {
            return own;
        }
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
        if e.skills.keys.is_empty() {
            return skills.iter().find(|k| !own.contains(*k));
        }
        let mut granted: Option<Vec<SkillInfo>> = None;
        skills.iter().filter(|k| !own.contains(*k)).find(|k| {
            let granted = granted.get_or_insert_with(|| self.skill_catalog().into_iter().filter(|g| e.skills.keys.contains(&g.id)).collect());
            !granted.iter().any(|g| &g.name == *k || g.skills.iter().flatten().any(|s| s == *k))
        })
    }

    /// Whether run `run_id` is a turn of a chat you sent a message in within LIVE of `at`, where its cards show anyway.
    pub(super) fn in_live_conversation(&self, run_id: &str, at: chrono::DateTime<chrono::Utc>) -> Result<bool> {
        let db = self.db();
        let Some(t) = Self::thread_if_kept(&db, run_id)?.filter(threads::spoke) else { return Ok(false) };
        Ok(t.root.replied_at.into_iter().chain([t.root.created_at]).max().is_some_and(|said| at - said < LIVE))
    }

    /// Raises `card` on `who`'s run `run_id` (`raise_card`) with a desktop notification, unless someone already asked you
    /// the same thing, or it shows quietly: an `edit` of their own open card about the same thing, a card raised again
    /// within QUIET_AFTER_CLOSE of their closing one about the same thing, or a turn of a conversation you sent a message
    /// in within LIVE, where it shows anyway. Returns whether this is the first time you are asked, and whether you were
    /// notified.
    pub(super) fn ask_card(&self, run_id: &str, who: &Employee, mut card: Card, edit: bool) -> Result<(bool, bool)> {
        let at = now();
        card.asked_at = Some(at);
        let topic = card.topic();
        let since = at - QUIET_AFTER_CLOSE;
        let closed = |c: &Card| c.topic() == topic && c.answer.as_ref().is_some_and(|a| a.how == AnswerHow::Withdrawn && a.at > since);
        let reclosed = match &topic {
            Some(t) => self.db().withdrew_since(&who.id, t, since)? || lock(&self.0.active).values().any(|a| a.employee_id == who.id && a.cards.iter().any(closed)),
            None => false,
        };
        let live = self.in_live_conversation(run_id, at)?;
        let update = card.ask == CardAsk::News;
        let message = card.message.clone();
        let first = self.raise_card(run_id, card)?;
        let notified = first && !edit && !reclosed && !live;
        if notified {
            let title = if update { format!("Update from {}", who.name) } else { format!("{} needs you", who.name) };
            self.sink().notify(&title, &message);
        }
        Ok((first, notified))
    }

    /// The caller's own cards about `topic`, answered or not, oldest first: on their runs that finished (or went back to
    /// the queue) and on those still working, this one included.
    fn own_cards(&self, caller: &Employee, topic: &str) -> Result<Vec<Card>> {
        let about = |c: &Card| c.topic().as_deref() == Some(topic);
        let mut out: Vec<Card> = self.db().topic_runs(topic)?.into_iter().filter(|r| r.employee_id == caller.id).flat_map(|r| r.cards).filter(about).collect();
        out.extend(lock(&self.0.active).values().filter(|a| a.employee_id == caller.id).flat_map(|a| a.cards.iter().filter(|c| about(c)).cloned()));
        Ok(out)
    }

    /// The caller's own cards about `topic` still waiting on you (`Card::waiting`), oldest first.
    pub(super) fn own_pending(&self, caller: &Employee, topic: &str) -> Result<Vec<Card>> {
        Ok(self.own_cards(caller, topic)?.into_iter().filter(Card::waiting).collect())
    }

    /// What a run started at `since` hears instead of asking `card`, when you already settled it: your newest answer
    /// since then to the same question (`cards::same_question`) on `answered`, the caller's own cards about the same
    /// thing. `None`, so the card goes up, when it asks anything else, when that
    /// answer asks something back, when the card is a list of items you have not decided, when it asks you nothing to
    /// decide (a chore or news), and when its `why` starts with what changed since (`CHANGED`).
    fn settled_since(&self, since: Ts, answered: &[Card], card: &Card, ceo: &str) -> Result<Option<String>> {
        let decides = |c: &Card| !matches!(c.ask, CardAsk::Chore { .. } | CardAsk::News);
        if !decides(card) || card.why.as_deref().is_some_and(|w| w.to_lowercase().starts_with(&CHANGED.to_lowercase())) {
            return Ok(None);
        }
        let ids = |c: &Card| match &c.ask {
            CardAsk::Items { items, .. } => items.iter().map(|i| i.id.to_lowercase()).collect(),
            _ => vec![],
        };
        let asked = ids(card);
        let mut settled: Vec<(&Card, &CardAnswer)> = answered
            .iter()
            .filter(|c| cards::same_question(c, card))
            .filter_map(|c| Some((c, c.answer.as_ref()?)))
            .filter(|(_, a)| a.at > since && matches!(a.how, AnswerHow::Tapped | AnswerHow::Typed | AnswerHow::Rejected))
            .collect();
        settled.sort_by_key(|(_, a)| a.at);
        if settled.last().is_some_and(|(_, a)| asks_back(a)) {
            return Ok(None);
        }
        // Items you have not decided are a new question, even under the key of a list you answered.
        let again = |c: &Card| ids(c).into_iter().filter(|id| asked.contains(id)).collect::<Vec<_>>();
        let Some((c, a)) = settled.into_iter().rev().find(|(c, _)| asked.is_empty() || !again(c).is_empty()) else { return Ok(None) };
        let at = a.at.with_timezone(&self.settings()?.zone()).format("%A %-d %B at %-I:%M %P");
        let said = if a.how == AnswerHow::Typed { format!("Answered: \"{}\"", a.text) } else { a.text.clone() };
        let edited = cards::edited_text(c, a, ceo).map(|t| format!(" {t}")).unwrap_or_default();
        let new_items = if again(c).is_empty() { String::new() } else { format!(" To ask about new items, leave out {}.", again(c).join(", ")) };
        Ok(Some(format!(
            "{ceo} already answered this on {at}, so no card was raised. {said}{edited} The run that asked hears it too, so check what is already done before you act.{new_items} To ask again, start why with \"{CHANGED}: \" and say it."
        )))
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

    /// Whether run `run_id` may raise a card about `topic` (`raise_card`): one takes the place of its own about the same
    /// thing, and otherwise it needs room.
    pub(super) fn may_raise(&self, run_id: &str, topic: &str) -> Result<()> {
        let live = lock(&self.0.active).get(run_id).map(|a| a.cards.clone());
        let cards = live.map_or_else(|| self.run(run_id).map(|r| r.cards), Ok)?;
        if cards.iter().any(|c| c.waiting() && c.topic().as_deref() == Some(topic)) { Ok(()) } else { room_for_one(&cards) }
    }

    /// Puts `card` on a run: a live run carries it until it ends, a finished one shows it in the Inbox again. A
    /// card about the same thing as one the run already has replaces it. Returns whether nobody else is waiting
    /// on the same thing, so this is the first time you are asked. No desktop notification.
    fn raise_card(&self, run_id: &str, card: Card) -> Result<bool> {
        let topic = card.topic();
        let same = |c: &Card| c.waiting() && card.shares_entry(c);
        let waiting = match &topic {
            Some(t) => self.db().open_topic_runs(t)?.iter().any(|r| r.id != run_id && r.cards.iter().any(&same)),
            None => false,
        };
        let asking = lock(&self.0.active).iter().any(|(id, a)| id != run_id && a.cards.iter().any(&same));
        let first = !waiting && !asking;
        let put = |cards: &mut Vec<Card>, needs_you: &mut Vec<String>| -> Result<()> {
            if let Some(old) = cards.iter_mut().find(|c| same(c)) {
                needs_you.retain(|m| *m != old.message);
                *old = card.clone();
            } else {
                room_for_one(cards)?;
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
                self.keep_cards(run_id, a);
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
    /// settled without you, so they never come back. That takes in their chores, but not a colleague's on the same
    /// subject, and the loose-ends card OmegaStar raised on one of their runs (`cards::close_key`). Rows left with nothing
    /// open leave your Inbox, news you have not seen aside. One already answered or closed has nothing left to do, so only
    /// a key they never used is refused, with the keys they can close.
    pub fn close_ask_tool(&self, caller: &Employee, key: &str, reason: &str) -> Result<Value> {
        let topic = cards::close_key(key)?;
        if reason.trim().is_empty() {
            return Err(AppError::invalid("Give words, what they wrote in this chat that answers the card, or reason, how it was settled without them."));
        }
        let closed = self.withdraw(caller, &topic, AnswerHow::Withdrawn, &claude::clip(&claude::one_line(reason), 300), None)?;
        if closed == 0 && !self.own_cards(caller, &topic)?.is_empty() {
            return Ok(json!({ "closed": 0, "note": "That card was closed already, so there is nothing to do." }));
        }
        if closed == 0 {
            let open: Vec<String> = self.db().open_cards(&caller.id)?.iter().flat_map(|r| r.cards.iter().filter(|c| c.pending()).filter_map(|c| c.key.clone())).collect();
            let open: Vec<&str> = open.iter().map(|k| cards::key_label(k)).collect();
            let list = if open.is_empty() { "none".to_string() } else { open.join(", ") };
            return Err(AppError::invalid(format!("You have no open card about '{key}'. Your open cards: {list}.")));
        }
        Ok(json!({ "closed": closed }))
    }

    /// Records on the caller's card about `key` what you answered in your own words in its chat (`close_ask`), so it stops
    /// asking while they act on it. `words` quote what you wrote in this chat after the card last asked, and the card
    /// shows the whole sentence they came from (`cards::sentences_quoted`). A sentence that asks something, a colleague's answer
    /// and the employee's own wording settle nothing.
    pub fn answer_ask_tool(&self, caller_run: &str, caller: &Employee, key: &str, words: &str) -> Result<Value> {
        let topic = cards::close_key(key)?;
        let (thread, ceo) = {
            let db = self.db();
            (Self::thread_in(&db, caller_run)?, ceo_of(&db)?)
        };
        let turns: Vec<&Run> = thread.turns().collect();
        let asks_it = |(i, r): (usize, &&Run)| {
            let live = lock(&self.0.active).get(&r.id).map(|a| a.cards.clone());
            let card = live.as_ref().unwrap_or(&r.cards).iter().rfind(|c| c.waiting() && c.takes_words() && c.topic().as_ref() == Some(&topic))?;
            (r.employee_id == caller.id).then(|| (i, r.asked_at(card)))
        };
        let Some((asked, at)) = turns.iter().enumerate().rev().find_map(asks_it) else {
            return Err(AppError::invalid(format!("This chat has no open decision under '{key}' that words can settle. One already answered stays answered; a chore, a to-do or a proposal is settled on its card.")));
        };
        let written = |r: &&Run| -> Vec<String> {
            let wrote = r.your_reply_since(at) && !threads::keeps_question(r);
            let typed = harness::typed_since(&fs::read_to_string(self.transcript_path(&r.id)).unwrap_or_default(), "mcp__omega__notify", |input| {
                input["news"] != true && input["key"].as_str().is_some_and(|k| cards::close_key(k).is_ok_and(|k| k == topic))
            });
            // A session that could not be resumed has the thread quoted above your words (`reply_with`).
            let own = |p: &str| p.rsplit_once(&format!("{ceo}'s reply:\n\n")).map_or(p, |(_, own)| own).to_string();
            wrote.then(|| own(&r.prompt)).into_iter().chain(typed).collect()
        };
        let said: Vec<String> = turns[asked..].iter().flat_map(written).filter(|m| !m.starts_with(super::inbox::ABOUT_CARD)).collect();
        let answers = cards::sentences_quoted(words, &said);
        if answers.iter().any(|s| super::inbox::asks(s)) {
            return Err(AppError::invalid(format!("That asks you something, so it settles nothing. Answer it in your reply: the card stays with {ceo}. If another sentence of theirs decides it, quote that one.")));
        }
        let answer = match &answers[..] {
            [answer] => answer,
            [] => return Err(AppError::invalid(format!("Those are not {ceo}'s words in this chat since the card went up. Quote the part of their message that answers it, as they wrote it. If nothing does, leave the card open."))),
            _ => return Err(AppError::invalid(format!("{ceo} wrote that in more than one sentence. Quote the whole sentence that answers this card."))),
        };
        let answered = self.withdraw(caller, &topic, AnswerHow::Typed, answer, None)?;
        Ok(json!({ "answered": answered, "note": format!("The card shows this as {ceo}'s answer and has left their Inbox: \"{answer}\" Do only what it covers, and meet any condition in it first. A further decision is a new card with its own key, once it is ready.") }))
    }

    /// Closes the caller's cards about `topic` still waiting on you (`close_ask_tool`) as `how`, with `reason`, but those
    /// on run `keep`, and as `Typed` only those your words can settle. Returns how many.
    pub(super) fn withdraw(&self, caller: &Employee, topic: &str, how: AnswerHow, reason: &str, keep: Option<&str>) -> Result<usize> {
        let answer = CardAnswer { at: now(), how, text: reason.to_string(), held: false };
        let about = |c: &Card| c.waiting() && c.topic().as_deref() == Some(topic) && (how != AnswerHow::Typed || c.takes_words());
        let close = |c: &mut Card| {
            c.answer = Some(answer.clone());
            (c.back_at, c.parked) = (None, false);
        };
        let mut closed = 0;
        let (runs, said) = {
            let db = self.db();
            let ceo = super::ceo_of(&db)?;
            let mine = |r: &Run| r.employee_id == caller.id && keep != Some(r.id.as_str()) && r.cards.iter().any(about);
            let mut runs: Vec<Run> = db.open_topic_runs(topic)?.into_iter().filter(mine).collect();
            for r in db.parked_runs()? {
                if mine(&r) && !runs.iter().any(|x| x.id == r.id) {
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
        for (id, a) in lock(&self.0.active).iter_mut().filter(|(id, a)| a.employee_id == caller.id && keep != Some(id.as_str())) {
            let before = closed;
            for c in a.cards.iter_mut().filter(|c| about(c)) {
                close(c);
                closed += 1;
            }
            if closed > before {
                self.keep_cards(id, a);
            }
        }
        // A run left with nothing open hears the answers you gave its other cards, as a tap would have sent them.
        let (sends, runs): (Vec<_>, Vec<_>) = runs.into_iter().zip(said).partition(|(_, s)| s.is_some());
        self.send_card_answers(&sends);
        for (r, _) in &runs {
            self.sink().run_updated(r);
            if r.state.is_finished() {
                // As a tap files it, so news nobody has seen keeps its row.
                match self.archive_row(&r.id, Filing::Tap) {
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

    /// A proposed hire starts with their own role and learns their procedures on the job.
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
                    // What they would own, which starts their page once hired. `objective` is the name older skills pass.
                    objective: Some(s("owns")).filter(|o| !o.is_empty()).unwrap_or_else(|| s("objective")),
                    manager_id: Some(manager_id),
                    skills: SkillGrant::default(),
                    clearance: Clearance::Supervised,
                    allow_rules: vec![],
                    model: None,
                    effort: None,
                    harness: None,
                    browser: true,
                    auto_tidy: true,
                    workspaces: vec![],
                    hue,
                    image: None,
                    voice: None,
                    project: None,
                },
                missing_skills: vec![],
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
        if let Some(x) = &proposal.extend {
            let pick = match x.pick {
                HireWay::Extend => "extending their role",
                HireWay::Hire => "the hire",
            };
            note += &format!(
                " {ceo} sees both ways, with {pick} marked as your pick. If they extend the role, OmegaStar writes \"{}\" into what that person owns exactly as proposed and nobody is hired.",
                x.after.name
            );
        }
        Ok(json!({ "proposal": proposal, "note": note }))
    }

    /// The other way a `propose_hire` call offers in `extend`: the section someone already on the team would get in
    /// what they own (`cards::section_change`). A new one needs a name and an outcome; with `replaces` it widens the
    /// section they have under that name, read from their page as it is now. It may name the proposer, since in a
    /// one-person office they are the only one to extend.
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
        let section = v.get("section").filter(|r| r.is_object()).ok_or_else(|| AppError::invalid("extend.section is required: what they would take on."))?;
        let change = cards::section_change(section)?;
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
        self.fold_own(&self.db(), &e.id)?;
        let page = self.own_page(&e.id).unwrap_or_default();
        let theirs = own_page::section_names(&page);
        let before = match &change.replaces {
            Some(name) => Some(own_page::read_section(&page, name).ok_or_else(|| {
                AppError::invalid(if theirs.is_empty() {
                    format!("What {} owns has no sections yet. Leave replaces out to give them a new one.", e.name)
                } else {
                    format!("What {} owns has no section named \"{name}\". Theirs are {}. Leave replaces out to give them a new one.", e.name, theirs.join(", "))
                })
            })?),
            None => None,
        };
        let mut after = before.clone().unwrap_or_else(|| Responsibility { id: uuid::Uuid::new_v4().to_string(), since: now(), ..Default::default() });
        change.apply(&mut after);
        let renamed = before.as_ref().is_none_or(|b| !own_page::same_name(&b.name, &after.name));
        if let Some(taken) = theirs.iter().find(|n| renamed && own_page::same_name(n, &after.name)) {
            return Err(AppError::invalid(format!("What {} owns already has a section named \"{taken}\": pass it as replaces to widen it.", e.name)));
        }
        if before.as_ref() == Some(&after) {
            return Err(AppError::invalid("That is how this section reads now, so there is nothing to extend."));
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

    /// Publish the current stages and next question on this turn, independently of Inbox decisions. A turn that put a
    /// decision on a card asks every other one on a card too, so none is left only in the text.
    pub fn chat_plan_tool(&self, caller_run: &str, args: &Value) -> Result<Value> {
        const USAGE: &str = "Give up to eight short steps and their completed count, six sources and one question. Omit unused fields.";
        let mut plan: ChatPlan = serde_json::from_value(args.clone()).map_err(|_| AppError::invalid("Give steps, completed, evidence and a question if waiting."))?;
        let valid = |line: &str, limit| !line.trim().is_empty() && line.chars().count() <= limit;
        if plan.steps.len() > 8 || plan.completed > plan.steps.len() || plan.steps.iter().any(|s| !valid(s, 120))
            || plan.evidence.len() > 6 || plan.evidence.iter().any(|s| !valid(s, 400)) || plan.question.as_ref().is_some_and(|s| !valid(s, 400))
        {
            return Err(AppError::invalid(USAGE));
        }
        let raised = lock(&self.0.active).get(caller_run).map(|a| a.cards.clone());
        let run = {
            let db = self.db();
            let mut run = db.run(caller_run)?.ok_or_else(|| AppError::not_found("run not found"))?.run;
            if !run.kind.is_conversation() || run.kind.lane() == Lane::Chat {
                return Err(AppError::invalid("Only use chat_plan in a conversation with the owner."));
            }
            let empty = |p: &ChatPlan| p.steps.is_empty() && p.question.is_none() && p.evidence.is_empty();
            if empty(&plan) && run.chat_plan.is_none() {
                return Err(AppError::invalid(USAGE));
            }
            let decision = |c: &&Card| c.is_open() && matches!(c.ask, CardAsk::Choices { .. } | CardAsk::Items { .. });
            if let Some(c) = raised.as_ref().unwrap_or(&run.cards).iter().find(decision).filter(|_| plan.question.is_some()) {
                let key = c.key.as_deref().map_or("no key", cards::key_label);
                return Err(AppError::invalid(format!("This turn already asks a decision on a card ({key}), so a question pinned beside it would be missing from the Inbox. If it is a decision, give it its own card with notify. If it is a fact that could change that card, close the card and ask for the fact first.")));
            }
            if let Some(old) = &run.chat_plan {
                if plan.steps.is_empty() {
                    plan.steps.clone_from(&old.steps);
                    plan.completed = old.completed;
                }
                if plan.evidence.is_empty() {
                    plan.evidence.clone_from(&old.evidence);
                }
            }
            run.chat_plan = Some(plan).filter(|p| !empty(p));
            db.tx(|| {
                db.save_run(&run)?;
                chat_work::plan_started(&db, &run, now())
            })?;
            // It may have joined the piece its plan started.
            db.run(caller_run)?.map_or(run, |r| r.run)
        };
        self.sink().run_updated(&run);
        Ok(json!({ "updated": true }))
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
            // The piece its plan started is called what the chat is.
            if let Some(mut work) = db.default_work(caller_run)?.map(|id| db.work(&id)).transpose()?.flatten().filter(|w| w.from_plan) {
                work.title = chat_work::cut_title(&title);
                db.save_work(&work)?;
            }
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
            let root_id = run.thread_root().to_owned();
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

/// Refuses one more card on a run whose `cards` already hold as many waiting as a run may raise. Pure.
fn room_for_one(cards: &[Card]) -> Result<()> {
    if cards.iter().filter(|c| c.pending()).count() >= CARDS_PER_RUN {
        return Err(AppError::conflict(format!("This run already has {CARDS_PER_RUN} cards waiting. Put the rest in your report.")));
    }
    Ok(())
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
    let company = employee_dir.parent().unwrap_or(employee_dir);
    let outside = "You can open what is in your folder, one of your workspaces or the company page's folder, or an https link.";
    let path = found_in(company, employee_dir, workspaces, raw, outside)?
        .ok_or_else(|| AppError::invalid(format!("Nothing is at '{raw}'. Pass a full path, or an https link.")))?;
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
    found_in(employee_dir, employee_dir, workspaces, raw, "file must be in your folder or one of your workspaces.")?
        .filter(|p| p.is_file())
        .ok_or_else(|| AppError::invalid(format!("No file at '{raw}'. Pass the path of the file you wrote, e.g. 'workspace/drafts/reply.md'.")))
}

/// What is at `raw` (full, or from `employee_dir`) with links followed, or None when nothing is. Refuses, saying
/// `outside`, what is in neither `home` nor a workspace, and one on another computer before anything looks at it
/// (`on_a_share`).
fn found_in(home: &Path, employee_dir: &Path, workspaces: &[String], raw: &str, outside: &str) -> Result<Option<PathBuf>> {
    let folders = std::iter::once(home.to_path_buf()).chain(workspace_dirs(workspaces, employee_dir));
    let folders: Vec<PathBuf> = folders.flat_map(|f| [fs::canonicalize(&f).ok(), Some(f)]).flatten().collect();
    let inside = |p: &Path| folders.iter().any(|f| p.starts_with(f));
    let path = employee_dir.join(raw);
    // A share's names read the same in either letter case, and Windows gives back `\\host` as `\\?\UNC\host`.
    let named = |p: &Path| PathBuf::from(p.to_string_lossy().to_lowercase().replacen(r"\\?\unc\", r"\\", 1));
    if on_a_share(&path) && !folders.iter().any(|f| named(&path).starts_with(named(f))) {
        return Err(AppError::invalid(outside));
    }
    match fs::canonicalize(path) {
        Ok(path) if inside(&path) => Ok(Some(path)),
        Ok(_) => Err(AppError::invalid(outside)),
        Err(_) => Ok(None),
    }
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
    use crate::fixtures::{open_office, saved_run, task, Told};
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

    /// The share is this computer's own, so looking there would find that the file is missing.
    #[cfg(windows)]
    #[test]
    fn a_path_on_another_computer_is_refused_unseen_unless_a_workspace_is_there() {
        let o = office();
        let home = o.dir.join("employees").join("e1");
        let repo = o.dir.join("repo");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&repo).unwrap();
        fs::write(repo.join("notes.txt"), "Notes").unwrap();
        let share = crate::fixtures::as_share(&repo);
        let gone = format!(r"{share}\gone.md");
        for raw in [gone.clone(), gone.replace('\\', "/"), format!(r"\\?\UNC{}", &gone[1..])] {
            assert!(card_file_path(&home, &[], &raw).unwrap_err().message.contains("file must be in your folder"), "{raw}");
            assert!(open_target(&home, &[], &raw).unwrap_err().message.contains("You can open what is in your folder"), "{raw}");
        }
        let there = [share.clone()];
        let long = fs::canonicalize(&share).unwrap().join("notes.txt").to_string_lossy().into_owned();
        for raw in [format!(r"{share}\notes.txt"), format!(r"{share}\notes.txt").to_uppercase(), long] {
            assert!(card_file_path(&home, &there, &raw).is_ok() && open_target(&home, &there, &raw).is_ok(), "{raw}");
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
    async fn a_long_last_message_goes_back_once_while_its_run_is_live() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let office = held_office(&o).await;
        office.working_on(Run::new(&ada.id, RunKind::Manual, "Count the jars.".into(), now()), &[]);
        let long = "Jars. ".repeat(60);
        let ask = |token: &str, text: &str, again: bool| office.closing(token, claude::Closing::Report, &json!({ "last_assistant_message": text, "stop_hook_active": again }));

        let back = ask("t", &long, false);
        assert_eq!(back["decision"], "block");
        assert!(back["reason"].as_str().unwrap().contains("the preview Pat sees has at most 300"), "{back}");
        assert_eq!(ask("t", "Forty jars.", false), json!({}));
        assert_eq!(ask("t", &long, true), json!({}), "once is enough");
        assert_eq!(ask("gone", &long, false), json!({}), "the run is no longer live");
        assert_eq!(office.closing("t", claude::Closing::Report, &json!({})), json!({}), "it ended without a message");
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

        let change = json!({ "description": "Runs the test machines." });
        let v = office.update_profile_tool(&alone.id, &now, &change).unwrap();
        assert_eq!((v["updated"].clone(), v["notified"].clone()), (json!(false), json!(true)), "{v}");
        assert_eq!(profile(), now, "nothing changes until you use it");
        let card = saved(&o.db, &alone.id).cards.remove(0);
        assert_eq!((card.message.as_str(), card.key.as_deref(), card.why.as_deref()), ("Use Ada's update to their profile?", Some("profile:ada"), Some("Changes their description.")));
        let file = fs::read_to_string(card.file.as_deref().unwrap()).unwrap();
        assert!(file.contains("## Description\n\nNow: ") && file.contains("Proposed: Runs the test machines.") && !file.contains("## Title"), "{file}");
        let v = office.update_profile_tool(&alone.id, &now, &change).unwrap();
        assert_eq!(v["notified"], false, "the same update again is the same card");
        assert_eq!(saved(&o.db, &alone.id).cards.len(), 1);

        let replies = office.answer_card(&alone.id, 0, CardReply::Choice { index: 0 }).unwrap();
        let used = profile();
        assert_eq!((used.title.as_str(), used.description.as_str()), ("Member of technical staff", "Runs the test machines."));
        assert!(replies[0].prompt.ends_with("Used: your profile reads your update now, and your handbook shows it from your next run."), "{}", replies[0].prompt);
        assert_eq!(told.0.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn profile_changes_waiting_make_one_card_and_a_change_with_you_withdraws_it() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let one = saved_run(&o.db, &ada, standup("s1"), "Review your week.", RunState::Succeeded, 30, None);
        let two = saved_run(&o.db, &ada, RunKind::Manual, "Watch the farming.", RunState::Succeeded, 20, None);
        let tapped = RunKind::Reply { to_run_id: two.id.clone(), label: "Manual run".into(), task: false, card: true };
        let tap = saved_run(&o.db, &ada, tapped, "Not used.", RunState::Succeeded, 10, None);
        let chat = saved_run(&o.db, &ada, RunKind::Chat, "Your description is this now.", RunState::Succeeded, 5, None);
        let (office, _told) = told_office(&o).await;
        let profile = || office.db().employee(&ada.id).unwrap().unwrap();
        let waiting = |id: &str| saved(&o.db, id).cards.into_iter().filter(|c| c.waiting()).collect::<Vec<_>>();

        office.update_profile_tool(&one.id, &ada, &json!({ "description": "D1" })).unwrap();
        office.update_profile_tool(&two.id, &ada, &json!({ "title": "T2" })).unwrap();
        let v = office.update_profile_tool(&two.id, &ada, &json!({ "description": "D2" })).unwrap();
        assert_eq!(v["notified"], false, "{v}");
        assert!(waiting(&one.id).is_empty(), "the older run's card is withdrawn");
        let cards = waiting(&two.id);
        assert_eq!(cards.len(), 1, "one card, however many calls");
        let all = ProfileChange { title: Some("T2".into()), description: Some("D2".into()), objective: None };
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

        let v = office.update_profile_tool(&chat.id, &ada, &json!({ "description": "Verifies every PR." })).unwrap();
        assert_eq!(v["updated"], true, "{v}");
        assert!(v["note"].as_str().unwrap().contains("withdrawn"), "{v}");
        assert!(waiting(&tap.id).is_empty(), "a change with you replaces the card");
        let now = profile();
        assert_eq!((now.title.as_str(), now.description.as_str()), (ada.title.as_str(), "Verifies every PR."));
    }

    #[test]
    fn a_profile_change_needs_a_field_and_keeps_each_short() {
        assert!(cards::profile_change(&json!({})).unwrap_err().to_string().contains("at least one of title"));
        assert!(cards::profile_change(&json!({ "title": " " })).is_err(), "a blank field is refused, not a clear");
        assert!(cards::profile_change(&json!({ "title": "x".repeat(61) })).is_err());
        assert!(cards::profile_change(&json!({ "description": "x".repeat(1001) })).is_err());
        let moved = cards::profile_change(&json!({ "title": "Lead", "objective": "Every PR verified." })).unwrap_err().message;
        assert!(moved.contains("`what-you-own.md` in your folder"), "an objective is sent to the page that holds it now: {moved}");
        let change = cards::profile_change(&json!({ "title": "Lead", "name": "Someone else", "clearance": "full" })).unwrap();
        assert_eq!(change, ProfileChange { title: Some("Lead".into()), ..Default::default() }, "only title and description");
    }

    #[test]
    fn starters_are_few_and_short_and_an_unfinished_one_waits_for_the_rest() {
        let set = |rows: Value| cards::starters(&json!({ "starters": rows }));
        let row = |label: &str, text: &str| json!({ "label": label, "text": text });
        let texts = |rows: Value| set(rows).unwrap().unwrap().into_iter().map(|s| (s.label, s.text)).collect::<Vec<_>>();
        let two = json!([row(" Fix a\nlabel ", " This label is wrong:  "), row("Count the stock", "What is running low?")]);
        assert_eq!(texts(two), [("Fix a label".to_string(), "This label is wrong: ".to_string()), ("Count the stock".into(), "What is running low?".into())]);
        let quoted = json!([row("Quote it", "What does \"No shows\" mean?"), row("Name it", "Tell them \"We open at nine.\""), row("Send it", "Send them \"the menu\"")]);
        assert_eq!(texts(quoted).into_iter().map(|(_, t)| t.ends_with(' ')).collect::<Vec<_>>(), [false, false, true], "a sentence can end in a quote");
        assert_eq!(set(json!([])).unwrap(), Some(vec![]), "an empty list clears them");
        assert_eq!(cards::starters(&json!({ "title": "Lead" })).unwrap(), None);
        assert_eq!(texts(json!(vec![row(&"é".repeat(40), &"é".repeat(200)); 4])).len(), 4, "counted in characters");
        for bad in [json!("Fix it"), json!([{ "label": "Fix it" }]), json!([row(" ", "Fix: ")]), json!([row("Fix it", "\n")]), json!([row(&"x".repeat(41), "Fix: ")]), json!([row("Fix it", &"x".repeat(201))]), json!(vec![row("Fix it", "Fix: "); 5])] {
            assert!(set(bad.clone()).unwrap_err().to_string().contains("at most 4"), "{bad}");
        }
    }

    #[tokio::test]
    async fn starters_are_saved_at_once_from_any_run_and_a_save_from_the_app_keeps_them() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let alone = saved_run(&o.db, &ada, standup("s1"), "Review your week.", RunState::Succeeded, 5, None);
        let (office, _told) = told_office(&o).await;
        let profile = || office.db().employee(&ada.id).unwrap().unwrap();
        let labels = || profile().starters.into_iter().map(|s| s.label).collect::<Vec<_>>();
        let starters = json!([{ "label": "Fix a label", "text": "This label is wrong:" }]);

        let v = office.update_profile_tool(&alone.id, &ada, &json!({ "starters": starters })).unwrap();
        assert_eq!(v["updated"], true, "{v}");
        assert_eq!(labels(), ["Fix a label"]);
        assert!(saved(&o.db, &alone.id).cards.is_empty(), "nobody is asked");

        let both = json!({ "title": "Lead", "starters": [{ "label": "Count the stock", "text": "What is running low?" }] });
        let v = office.update_profile_tool(&alone.id, &ada, &both).unwrap();
        assert_eq!(v["updated"], false, "{v}");
        assert!(v["note"].as_str().unwrap().starts_with("Your starters are saved"), "{v}");
        assert_eq!((profile().title, labels()), (ada.title.clone(), vec!["Count the stock".to_string()]), "the title waits on its card");
        assert_eq!(saved(&o.db, &alone.id).cards.len(), 1);

        let bad = json!({ "title": "x".repeat(61), "starters": [] });
        assert!(office.update_profile_tool(&alone.id, &ada, &bad).is_err());
        assert!(office.update_profile_tool("gone", &ada, &json!({ "title": "Lead", "starters": [] })).is_err());
        assert_eq!(labels(), ["Count the stock"], "a refused call changes nothing");

        let before = profile().draft();
        let draft = EmployeeDraft { description: "Runs the stock room.".into(), ..before.clone() };
        office.save_profile(&ada.id, before, draft, None).unwrap();
        office.update_employee(Employee { starters: vec![], hue: 90, ..profile() }).unwrap();
        assert_eq!((profile().description.as_str(), profile().hue, labels()), ("Runs the stock room.", 90, vec!["Count the stock".to_string()]));

        office.update_profile_tool(&alone.id, &ada, &json!({ "starters": [] })).unwrap();
        assert!(labels().is_empty());
    }

    #[tokio::test]
    async fn a_chat_plan_pins_a_question_and_discussion_requires_a_new_brief() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let talk = saved_run(&o.db, &ada, task("Plan"), "Plan a release.", RunState::Succeeded, 5, None);
        let (office, _) = told_office(&o).await;
        let id = &talk.id;
        assert!(office.chat_plan_tool(id, &json!({"steps":["Draft"], "completed":2})).is_err());
        office.chat_plan_tool(id, &json!({"steps":["Check","Draft"], "completed":1, "evidence":["Checks passed."]})).unwrap();
        office.chat_plan_tool(id, &json!({"question":"Which audience?"})).unwrap();
        let plan = office.run(id).unwrap().chat_plan.unwrap();
        assert_eq!(plan.steps.len(), 2);
        assert_eq!(plan.question.as_deref(), Some("Which audience?"));
        let question = json!({"question":true, "key":"release", "message":"Which audience?"});
        assert!(office.notify_tool(id, &ada, &question).unwrap_err().message.contains("chat reply"));
        let mut decision = json!({"choices":[{"label":"Publish","recommended":true}], "key":"release", "message":"Publish the release notes?"});
        assert!(office.notify_tool(id, &ada, &decision).unwrap_err().message.contains("question"));
        let reply = RunKind::Reply { to_run_id: id.clone(), label: "Plan".into(), task: true, card: false };
        let note = saved_run(&o.db, &ada, reply, "Shared note (for discussion only)\nCheck the release title.", RunState::Succeeded, 3, None);
        let mut with_brief = decision.clone();
        with_brief["brief"] = json!([{"label":"Scope", "text":"All subscribers."}]);
        assert!(office.notify_tool(&note.id, &ada, &with_brief).unwrap_err().message.contains("open question"));
        office.chat_plan_tool(id, &json!({"steps":["Check","Draft"], "completed":2})).unwrap();
        assert!(office.notify_tool(id, &ada, &decision).unwrap_err().message.contains("brief"));
        decision["brief"] = json!([{"label":"Scope", "text":"All subscribers."}]);
        office.notify_tool(id, &ada, &decision).unwrap();
        office.set_discussion(id, true).unwrap();
        assert!(office.notify_tool(id, &ada, &decision).unwrap_err().message.contains("What changed"));
        decision["brief"] = json!([{"label":"What changed", "text":"Limited to the pilot."}]);
        let other = saved_run(&o.db, &ada, task("Another chat"), "Another project.", RunState::Succeeded, 2, None);
        assert!(office.notify_tool(&other.id, &ada, &decision).unwrap_err().message.contains("the chat it came from"));
        office.notify_tool(id, &ada, &decision).unwrap();
        let cards = office.run(id).unwrap().cards;
        assert_eq!(cards.len(), 1);
        assert!(!cards[0].discussing);
        assert_eq!(cards[0].brief[0].text, "Limited to the pilot.");
    }

    #[tokio::test]
    async fn a_turn_asks_every_decision_on_a_card_whichever_it_raises_first() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let talk = saved_run(&o.db, &ada, task("Tidy the archive"), "Free up the drive.", RunState::Succeeded, 5, None);
        let office = held_office(&o).await;
        let card = |key: &str, message: &str| json!({
            "key": key, "message": message, "choices": [{"label":"Go ahead","recommended":true}], "brief": [{"label":"Scope","text":"The old files."}]
        });
        office.notify_tool(&talk.id, &ada, &card("films", "Move the old films to the Bin?")).unwrap();
        let pin = json!({"steps":["Measure","Clear"], "completed":1, "question":"Shall I back up the photos first?"});
        let refused = office.chat_plan_tool(&talk.id, &pin).unwrap_err().message;
        assert!(refused.contains("films") && refused.contains("its own card"), "{refused}");
        assert!(office.run(&talk.id).unwrap().chat_plan.is_none(), "a refused call changes nothing");
        office.chat_plan_tool(&talk.id, &json!({"steps":["Measure","Clear"], "completed":1})).unwrap();
        office.notify_tool(&talk.id, &ada, &card("photos", "Back up the photos first?")).unwrap();
        let keys: Vec<_> = office.run(&talk.id).unwrap().cards.into_iter().filter_map(|c| c.key).collect();
        assert_eq!(keys, ["ask:films", "ask:photos"]);
    }

    #[tokio::test]
    async fn your_own_words_in_the_chat_answer_a_card_and_nothing_else_does() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let bo = employee(&o.db, "Bo", None);
        let talk = saved_run(&o.db, &ada, task("Tidy the archive"), "Yes, tidy the archive.", RunState::Succeeded, 30, None);
        let office = held_office(&o).await;
        let card = |key: &str, message: &str| json!({
            "key": key, "message": message, "choices": [{"label":"Go ahead","recommended":true}], "brief": [{"label":"Scope","text":"The old files."}]
        });
        for (key, message) in [("films", "Move the old films to the Bin?"), ("photos", "Back up the photos first?"), ("maps", "Scan the maps?")] {
            office.notify_tool(&talk.id, &ada, &card(key, message)).unwrap();
        }
        // The cards went up 25 minutes ago, and the turn that asked took 20 more to finish.
        let mut asking = office.run(&talk.id).unwrap();
        for c in &mut asking.cards {
            assert!(c.asked_at.is_some());
            c.asked_at = Some(now() - chrono::Duration::minutes(25));
        }
        asking.ended_at = Some(now() - chrono::Duration::minutes(5));
        o.db.save_run(&asking).unwrap();
        let turn = |prompt: &str, mins: i64, state: RunState, set: fn(&mut Run)| {
            let mut r = saved_run(&o.db, &ada, RunKind::Reply { to_run_id: talk.id.clone(), label: "Tidy the archive".into(), task: true, card: false }, prompt, state, mins, None);
            set(&mut r);
            o.db.save_run(&r).unwrap();
            r
        };
        turn("About your card \"Scan the maps?\", which stays open until I answer it:\n\nIt needs a big scanner", 20, RunState::Succeeded, |r| r.about_card = true);
        turn("Bo says go ahead with the maps.", 15, RunState::Succeeded, |r| r.omega_wrote = true);
        // Sent before the cards went up, and still waiting its turn.
        turn("Yes to whatever you find.", 28, RunState::Queued, |_| {});
        let inbox = || threads::inbox_entry(&office.thread(&talk.id).unwrap(), false);
        assert!(inbox(), "words from before the cards do not hide them");
        let reply = turn("On point one, yes, please go ahead. Photos: is there room? Don't scan the maps if the big scanner is busy.", 10, RunState::Running, |_| {});
        assert!(!inbox(), "your reply is with them");
        let answer = |who: &Employee, key: &str, words: &str| office.answer_ask_tool(&reply.id, who, key, words);
        let card_at = |i: usize| office.run(&talk.id).unwrap().cards[i].clone();

        // A question, the employee's own wording, someone else's, and words from before the card all settle nothing.
        for (key, words, why) in [
            ("photos", "Photos: is there room?", "settles nothing"),
            ("photos", "there room", "settles nothing"),
            ("photos", "yes to the photos", "Quote the part"),
            ("maps", "It needs a big scanner", "Quote the part"),
            ("maps", "go ahead with the maps", "Quote the part"),
            ("films", "Yes, tidy the archive", "Quote the part"),
            ("films", "yes to whatever you find", "Quote the part"),
            ("films", " ", "Quote the part"),
            ("slides", "yes", "no open decision"),
        ] {
            let refused = answer(&ada, key, words).unwrap_err().message;
            assert!(refused.contains(why), "{key}, {words}: {refused}");
        }
        assert!((0..3).all(|i| card_at(i).is_open()));
        assert!(answer(&bo, "films", "yes, please go ahead").is_err(), "a colleague cannot answer it");

        // Each card takes its own words, and the ones you did not settle stay yours.
        // It shows the whole sentence, so a condition or a "don't" left out of the quote is on the card, and a to-do under
        // the same name in another chat still waits on Done.
        let other = saved_run(&o.db, &ada, RunKind::Manual, "Empty the shelves.", RunState::Succeeded, 25, None);
        office.notify_tool(&other.id, &ada, &json!({ "key": "films", "message": "Unplug the film drive", "task": { "steps": "Pull the plug." } })).unwrap();
        // The turn that asked may be back in the queue, waiting out a usage limit.
        (asking.state, asking.ended_at) = (RunState::Queued, None);
        o.db.save_run(&asking).unwrap();
        let heard = answer(&ada, "films", "please go ahead").unwrap();
        assert!(heard["answered"] == 1 && heard["note"].as_str().unwrap().contains("\"On point one, yes, please go ahead.\""), "{heard}");
        let films = card_at(0).answer.unwrap();
        assert_eq!((films.how, films.text.as_str(), films.held), (AnswerHow::Typed, "On point one, yes, please go ahead.", false));
        assert!(card_at(1).is_open() && card_at(2).is_open() && office.run(&other.id).unwrap().cards[0].is_open());
        assert!(answer(&ada, "films", "yes").is_err(), "answered once");

        // Words typed in as they work count too, but not a tap's text or a question asked on the card.
        let dir = office.run_dir(&reply.id);
        fs::create_dir_all(&dir).unwrap();
        let said = |text: &str| harness::omega_line(&RunEvent::User { text: text.into(), id: None });
        let asked = said("About your card \"Back up the photos first?\", which stays open until I answer it:\n\nonly the large ones");
        let call = |id: &str, input: Value| json!({ "type": "assistant", "message": { "content": [{ "type": "tool_use", "id": id, "name": "mcp__omega__notify", "input": input }] } }).to_string();
        let refused = json!({ "type": "user", "message": { "content": [{ "type": "tool_result", "tool_use_id": "t3", "is_error": true, "content": "Add a brief." }] } }).to_string();
        // An update under the same name, or a card that was refused, does not make your words too old.
        let lines = [
            said("Use the big drive."), call("t1", json!({ "key": "photos" })), asked, said("There is room, back them up."),
            call("t2", json!({ "key": "photos", "news": true })), call("t3", json!({ "key": "photos" })), refused,
        ];
        fs::write(dir.join(TRANSCRIPT), lines.join("\n") + "\n").unwrap();
        assert!(answer(&ada, "photos", "use the big drive").is_err(), "written before the card last asked");
        assert!(answer(&ada, "photos", "only the large ones").is_err());
        answer(&ada, "photos", "back them up").unwrap();
        answer(&ada, "maps", "scan the maps").unwrap();
        assert_eq!(card_at(2).answer.unwrap().text, "Don't scan the maps if the big scanner is busy.");

        // A later stage asks on a card of its own, which the earlier words do not answer.
        let mut ended = office.run(&reply.id).unwrap();
        (ended.state, ended.ended_at) = (RunState::Succeeded, Some(now()));
        o.db.save_run(&ended).unwrap();
        office.notify_tool(&reply.id, &ada, &card("empty-bin", "Empty the Bin?")).unwrap();
        assert!(answer(&ada, "empty-bin", "yes, please go ahead").is_err());
        assert!(office.run(&reply.id).unwrap().cards[0].is_open());
    }

    #[tokio::test]
    async fn an_update_and_a_revision_keep_their_own_scope_on_the_same_topic() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let first = saved_run(&o.db, &ada, RunKind::Manual, "Check the release.", RunState::Succeeded, 15, None);
        let office = held_office(&o).await;
        let list = json!({
            "key": "release", "message": "Publish these notices?",
            "items": [{"id":"Public","text":"Public draft.","recommended":true}, {"id":"Pilot","text":"Pilot draft."}]
        });
        office.notify_tool(&first.id, &ada, &list).unwrap();
        office.set_discussion(&first.id, true).unwrap();
        office.notify_tool(&first.id, &ada, &json!({"key":"release", "message":"Pilot tests passed.", "news":true})).unwrap();
        let cards = office.run(&first.id).unwrap().cards;
        assert_eq!(cards.len(), 2);
        assert!(cards[0].discussing && cards[1].ask == CardAsk::News);
        assert!(office.answer_card(&first.id, 1, CardReply::Seen).unwrap().is_empty());
        let original = office.run(&first.id).unwrap().cards.remove(0);
        assert!(original.discussing && original.is_open());

        let reply = RunKind::Reply { to_run_id: first.id, label: "Release".into(), task: false, card: false };
        let next = saved_run(&o.db, &ada, reply, "Remove the public notice.", RunState::Succeeded, 1, None);
        office.notify_tool(&next.id, &ada, &json!({
            "key":"release", "message":"Publish the pilot notice?",
            "brief":[{"label":"What changed","text":"Removed the public notice."}],
            "items":[{"id":"Pilot","text":"Revised pilot draft."}]
        })).unwrap();
        let revised = office.run(&next.id).unwrap().cards.remove(0);
        assert!(revised.is_open() && !revised.discussing);
        let CardAsk::Items { items, .. } = revised.ask else { panic!("expected revised items") };
        assert_eq!(items.len(), 1, "removed recommendations must stay out");
        assert_eq!(items[0].id, "Pilot");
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
        assert!(!grown["note"].as_str().unwrap().contains("edited"), "{grown}");
        office.save_card_item(&later.id, 0, "pr:1", "Fix the footer.", "Fix the footer links.").unwrap();
        office.save_card_item(&later.id, 0, "pr:3", "Faster search.", "Search in half the time.").unwrap();
        let again = office.notify_tool(&later.id, &ada, &list(&[("pr:2", "New prices."), ("pr:3", "Quicker search.")])).unwrap();
        assert!(again["note"].as_str().unwrap().contains(" Pat edited pr:3 on the card, so it keeps their words there, not yours. Finish"), "only what it raised again: {again}");
        let CardAsk::Items { items, .. } = saved(&o.db, &later.id).cards.remove(0).ask else { panic!("items") };
        let items: Vec<(&str, bool)> = items.iter().map(|i| (i.text.as_str(), i.edited)).collect();
        assert_eq!(items, vec![("Fix the footer links.", true), ("New prices.", false), ("Search in half the time.", true)]);

        // Asking again with the same key edits the card in place, and so does raising it again soon after closing it.
        let venue = |why: &str| json!({ "message": "Book the hall?", "key": "venue", "why": why, "choices": [{ "label": "Book it" }] });
        assert_eq!(office.notify_tool(&later.id, &ada, &venue("Cheapest in May.")).unwrap()["notified"], true);
        assert_eq!(office.notify_tool(&later.id, &ada, &venue("Cheapest in June.")).unwrap()["notified"], false);
        let venues = |r: &Run| saved(&o.db, &r.id).cards.into_iter().filter(|c| c.key.as_deref() == Some("ask:venue")).collect::<Vec<_>>();
        assert_eq!(venues(&later).len(), 1, "changed in place");
        office.close_ask_tool(&ada, "venue", "Asked it wrongly.").unwrap();
        assert_eq!(office.notify_tool(&later.id, &ada, &venue("Cheapest in July.")).unwrap()["notified"], false, "soon after closing it");
        assert_eq!(told.0.lock().unwrap().clone(), vec!["Merge these?".to_string(), "Book the hall?".to_string()]);
    }

    #[tokio::test]
    async fn a_card_you_answered_since_the_run_started_is_not_asked_again_unless_something_changed() {
        let o = office();
        let (ada, bo) = (employee(&o.db, "Ada", None), employee(&o.db, "Bo", None));
        let began = |e: &Employee, ago: i64| {
            let mut r = saved_run(&o.db, e, RunKind::Manual, "Review the pull requests.", RunState::Succeeded, 60, None);
            r.started_at = Some(now() - chrono::Duration::minutes(ago));
            o.db.save_run(&r).unwrap();
            r
        };
        let (asker, beside, bos) = (began(&ada, 60), began(&ada, 30), began(&bo, 60));
        let (office, told) = told_office(&o).await;
        let ask = |key: &str| json!({ "message": format!("Merge {key}?"), "key": key, "choices": [{ "label": "Merge" }] });
        let raise = |r: &Run, args: &Value| office.notify_tool(&r.id, if r.employee_id == bo.id { &bo } else { &ada }, args).unwrap();
        let open = |r: &Run| saved(&o.db, &r.id).cards.iter().filter(|c| c.is_open()).count();
        let answer = |r: &Run, reply: CardReply| {
            let index = saved(&o.db, &r.id).cards.iter().rposition(|c| c.is_open()).unwrap();
            office.answer_card(&r.id, index, reply).unwrap();
        };
        let text = |t: &str| CardReply::Text { text: t.into() };

        // Settled by a tap, by No or in your own words: neither the run that asked nor another of theirs that was
        // working then asks again, and each hears what you said.
        for (key, reply, said) in [("pr:1", CardReply::Choice { index: 0 }, "Chose: Merge."), ("pr:2", CardReply::Reject, "No. Do not do it"), ("pr:3", text("Only on Friday."), "\"Only on Friday.\"")] {
            raise(&asker, &ask(key));
            answer(&asker, reply);
            let before = told.0.lock().unwrap().len();
            for r in [&asker, &beside] {
                let v = raise(r, &ask(key));
                let note = v["note"].as_str().unwrap();
                assert_eq!(v["notified"], false, "{key}: {v}");
                assert!(note.starts_with("Pat already answered this on ") && note.contains(said) && note.contains("What changed"), "{key}: {note}");
                assert_eq!(open(r), 0, "{key}: nothing raised");
            }
            assert_eq!(told.0.lock().unwrap().len(), before, "{key}");
        }
        // A run that starts after your answer asks again under the same key, as a daily card does, and so does a colleague.
        let next = began(&ada, -1);
        raise(&next, &ask("pr:1"));
        raise(&bos, &ask("pr:1"));
        assert_eq!((open(&next), open(&bos)), (1, 1));

        // Saying what changed since asks again. While that card is open, changing it needs no such words.
        let mut changed = ask("pr:2");
        changed["why"] = "The checks pass. What changed: nothing.".into();
        assert_eq!(raise(&beside, &changed)["notified"], false, "it starts with it, or it does not count");
        changed["why"] = "what changed: the checks pass now.".into();
        assert_eq!(raise(&beside, &changed)["notified"], true);
        raise(&beside, &ask("pr:2"));
        assert_eq!(open(&beside), 1);
        assert!(saved(&o.db, &beside.id).cards.last().unwrap().why.is_none(), "changed in place");

        // Another question under the same key is one you have not answered: other words, other choices, or another file.
        let about = |message: &str, choice: &str, link: &str| json!({ "message": message, "key": "launch", "link": link, "choices": [{ "label": choice }] });
        let (draft, pull) = (about("Draft the email to customers?", "Go on", "https://a.test/1"), "https://a.test/1");
        raise(&asker, &draft);
        answer(&asker, CardReply::Choice { index: 0 });
        assert_eq!(raise(&asker, &about("draft the  email to customers?", "Go on", pull))["notified"], false, "the same words, however they are spaced");
        for other in [about("Send the email to all 4,000 customers?", "Go on", pull), about("Draft the email to customers?", "Send it", pull), about("Draft the email to customers?", "Go on", "https://a.test/2")] {
            assert_eq!(raise(&asker, &other)["notified"], true, "{other}");
            answer(&asker, CardReply::Reject);
        }
        raise(&asker, &json!({ "message": "Draft the email to customers?", "key": "launch", "question": true }));
        assert_eq!(open(&asker), 1, "an open question is not the choice you made");
        answer(&asker, text("On Friday."));

        // A question of yours, or Later, settles nothing.
        raise(&asker, &ask("pr:4"));
        answer(&asker, text("What does it cost? I like it."));
        raise(&asker, &ask("pr:4"));
        assert_eq!(open(&asker), 1, "the follow-up to your question");
        answer(&asker, CardReply::Later { until: now() + chrono::Duration::days(1) });
        raise(&asker, &ask("pr:4"));
        assert_eq!(open(&asker), 1, "a card put off is changed in place");
        answer(&asker, CardReply::Choice { index: 0 });

        // A list asks for what you have not decided yet, and news about a settled card still reaches you.
        let list = |ids: &[&str]| json!({ "message": "Merge these?", "key": "merges", "items": ids.iter().map(|id| json!({ "id": id, "text": "Ready." })).collect::<Vec<_>>() });
        raise(&asker, &list(&["pr:7", "pr:8"]));
        answer(&asker, CardReply::Items { picks: vec![ItemPick { id: "pr:7".into(), tick: true, note: None }, ItemPick { id: "pr:8".into(), tick: false, note: None }] });
        assert_eq!(raise(&asker, &list(&["pr:8", "pr:9"]))["notified"], false);
        assert_eq!(open(&asker), 0, "pr:8 is decided");
        raise(&asker, &list(&["pr:9"]));
        assert_eq!(open(&asker), 1);
        let v = raise(&asker, &json!({ "message": "PR 1 is live", "key": "pr:1", "news": true }));
        assert!(v["note"].as_str().unwrap().contains("Updates"), "{v}");
    }

    #[tokio::test]
    async fn an_answer_a_working_run_heard_is_not_asked_for_again_by_it() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let mut asker = saved_run(&o.db, &ada, RunKind::Manual, "Review it.", RunState::Succeeded, 60, None);
        let (office, _) = told_office(&o).await;
        let mut working = saved_run(&o.db, &ada, RunKind::Manual, "Review it.", RunState::Running, 60, None);
        for r in [&mut asker, &mut working] {
            r.started_at = Some(now() - chrono::Duration::minutes(60));
            o.db.save_run(r).unwrap();
        }
        let (input, mut heard) = tokio::sync::mpsc::unbounded_channel();
        lock(&office.0.active).insert(working.id.clone(), Active { token: "t".into(), employee_id: ada.id.clone(), input: Some(input), ..Default::default() });
        let ask = json!({ "message": "Merge PR 1?", "key": "pr:1", "choices": [{ "label": "Merge" }] });
        office.notify_tool(&asker.id, &ada, &ask).unwrap();
        office.notify_tool(&working.id, &ada, &ask).unwrap();
        office.answer_card(&asker.id, 0, CardReply::Choice { index: 0 }).unwrap();
        assert!(heard.try_recv().unwrap().contains("Chose: Merge."));
        // Only the working run has the answer now.
        o.db.save_run(&Run { cards: vec![], ..saved(&o.db, &asker.id) }).unwrap();
        let v = office.notify_tool(&working.id, &ada, &ask).unwrap();
        assert!(v["note"].as_str().unwrap().contains("Chose: Merge."), "{v}");
        assert!(lock(&office.0.active)[&working.id].cards.iter().all(|c| !c.is_open()));
    }

    #[tokio::test]
    async fn close_ask_closes_the_loose_ends_card_omegastar_raised_on_your_run() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let mut run = saved_run(&o.db, &ada, RunKind::Manual, "Make the podcast.", RunState::Succeeded, 30, None);
        run.cards.push(cards::loose_ends_card("Ada", &run.id, vec!["Episode 3".into()]));
        o.db.save_run(&run).unwrap();
        let (office, _) = told_office(&o).await;
        let key = format!("loose-ends:{}", run.id);
        let err = office.close_ask_tool(&ada, "pr:1", "No such card.").unwrap_err().message;
        assert_eq!(err, format!("You have no open card about 'pr:1'. Your open cards: {key}."), "listed under the key that closes it");
        assert_eq!(office.close_ask_tool(&ada, &key, "Every episode went out.").unwrap()["closed"], 1);
        let card = saved(&o.db, &run.id).cards.remove(0);
        assert_eq!(card.answer.map(|a| (a.how, a.text)), Some((AnswerHow::Withdrawn, "Every episode went out.".to_string())));
        let again = office.close_ask_tool(&ada, &key, "Again.").unwrap();
        assert_eq!((again["closed"].as_u64(), again["note"].as_str()), (Some(0), Some("That card was closed already, so there is nothing to do.")));
        assert_eq!(saved(&o.db, &run.id).cards[0].answer.as_ref().unwrap().text, "Every episode went out.", "its answer stays");
    }

    #[tokio::test]
    async fn close_ask_closes_your_own_chore_and_leaves_a_colleagues_on_the_same_site_waiting() {
        let o = office();
        let (ada, bo) = (employee(&o.db, "Ada", None), employee(&o.db, "Bo", None));
        let (office, _) = told_office(&o).await;
        let chore = json!({ "message": "Sign in to Acme.", "chore": "sign-in:acme" });
        let asked = |e: &Employee| {
            let run = saved_run(&o.db, e, RunKind::Manual, "Order the paper.", RunState::Succeeded, 30, None);
            office.notify_tool(&run.id, e, &chore).unwrap();
            run.id
        };
        let (hers, his) = (asked(&ada), asked(&bo));
        let err = office.close_ask_tool(&ada, "pr:1", "No such card.").unwrap_err().message;
        assert_eq!(err, "You have no open card about 'pr:1'. Your open cards: chore:sign-in:acme.", "listed under the key that closes it");
        assert_eq!(office.close_ask_tool(&ada, "chore:sign-in:acme", "It was signed in already.").unwrap()["closed"], 1);
        assert_eq!(saved(&o.db, &hers).cards[0].answer.as_ref().map(|a| a.how), Some(AnswerHow::Withdrawn));
        assert!(saved(&o.db, &his).cards[0].pending(), "a colleague's run still waits on it");
    }

    #[tokio::test]
    async fn a_card_in_a_conversation_you_are_in_shows_there_without_a_notification() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let fresh = saved_run(&o.db, &ada, task("The offsite"), "Plan the offsite.", RunState::Succeeded, 5, None);
        let old = saved_run(&o.db, &ada, task("The rota"), "Plan the rota.", RunState::Succeeded, 60, None);
        let (office, told) = told_office(&o).await;
        let ask = |message: &str, key: &str| json!({
            "message": message, "key": key, "choices": [{ "label": "Go ahead" }],
            "brief": [{ "label": "Evidence", "text": "The team confirmed availability." }]
        });
        assert_eq!(office.notify_tool(&fresh.id, &ada, &ask("Book the hall?", "hall")).unwrap()["notified"], false, "you wrote in it 5 minutes ago");
        assert_eq!(office.notify_tool(&old.id, &ada, &ask("Swap the Friday shift?", "shift")).unwrap()["notified"], true);
        let mut replied = saved(&o.db, &old.id);
        replied.replied_at = Some(now() - chrono::Duration::minutes(1));
        o.db.save_run(&replied).unwrap();
        assert_eq!(office.notify_tool(&old.id, &ada, &ask("Add a Sunday shift?", "sunday")).unwrap()["notified"], false, "your reply a minute ago");
        assert_eq!(told.0.lock().unwrap().len(), 1);
        assert_eq!(saved(&o.db, &fresh.id).cards.len(), 1, "the card is raised all the same");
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
    }

    #[tokio::test]
    async fn proposed_hires_start_with_their_own_skills_browser_and_tidy() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let r = saved_run(&o.db, &ada, standup("s1"), "Sweep the inbox.", RunState::Succeeded, 5, None);
        let (office, _told) = told_office(&o).await;
        let args = json!({ "name": "Bo", "title": "Designer", "reason": "Design work piles up." });
        office.propose_hire_tool(&r.id, &ada, &args).unwrap();
        let proposed = office.my_proposals(&ada).unwrap();
        let draft = &proposed["proposals"][0]["draft"];
        assert_eq!(draft["browser"], true);
        assert_eq!(draft["autoTidy"], true);
        assert_eq!(draft["clearance"], "supervised");
        assert_eq!(draft["skills"], json!({ "builtins": true, "keys": [] }));
        assert_eq!(draft["workspaces"], json!([]));
    }

    /// The arguments of a `propose_hire` that also offers giving `section` to `who`.
    fn hire_or_extend(who: &str, section: Value) -> Value {
        json!({
            "name": "Noor", "title": "Billing Support", "owns": "Every billing question answered within a day.", "reason": "Billing questions wait days.",
            "extend": { "employee": who, "section": section, "why": "Mae already answers support and has the refunds skill.", "hireWhy": "A second person on the same inbox as Mae.", "pick": "extend" }
        })
    }

    /// Mae as an older build stored her: one responsibility on the employee, which opening the office folds onto her page.
    fn mae_with_support(o: &Office0) -> Employee {
        let support = Responsibility { id: "support".into(), name: "Support".into(), outcome: "Answered.".into(), ..Default::default() };
        let mae = Employee { responsibilities: vec![support], ..employee(&o.db, "Mae", None) };
        o.db.save_employee(&mae).unwrap();
        mae
    }

    #[tokio::test]
    async fn extending_a_role_is_offered_beside_the_hire_and_writes_exactly_the_words_on_the_card() {
        let o = office();
        let juniper = employee(&o.db, "Juniper", None);
        let mae = employee(&o.db, "Mae", Some(&juniper.id));
        let r = saved_run(&o.db, &juniper, RunKind::Manual, "Who should answer billing questions?", RunState::Succeeded, 5, None);
        let (office, _told) = told_office(&o).await;
        fs::create_dir_all(office.skills_dir(&mae.id).join("refunds")).unwrap();
        let section = json!({ "name": "Factures à l'étranger", "outcome": "Every billing question gets an answer within a day.", "skills": ["refunds"], "decides": "Refunds up to $50.", "asksFirst": "Any chargeback." });
        let said = office.propose_hire_tool(&r.id, &juniper, &hire_or_extend("Mae", section)).unwrap();
        let note = said["note"].as_str().unwrap();
        assert!(note.ends_with(" sees both ways, with extending their role marked as your pick. If they extend the role, OmegaStar writes \"Factures à l'étranger\" into what that person owns exactly as proposed and nobody is hired."), "{note}");

        // The Inbox card: both ways, each with its line, the pick, and what Mae takes on with decides alone and asks first.
        let card = office.proposals().unwrap().remove(0);
        assert_eq!((card.draft.name.as_str(), card.draft.objective.as_str(), card.state), ("Noor", "Every billing question answered within a day.", ProposalState::Open));
        let x = card.extend.clone().unwrap();
        assert_eq!((x.employee_id.as_str(), x.pick, x.before.as_ref(), x.applied), (mae.id.as_str(), HireWay::Extend, None, false));
        assert_eq!((x.why.as_str(), x.hire_why.as_str()), ("Mae already answers support and has the refunds skill.", "A second person on the same inbox as Mae."));
        assert_eq!((x.after.name.as_str(), x.after.skills.as_slice()), ("Factures à l'étranger", ["refunds".to_string()].as_slice()));
        assert_eq!((x.after.decides.as_deref(), x.after.asks_first.as_deref()), (Some("Refunds up to $50."), Some("Any chargeback.")));
        let shown = serde_json::to_value(&card).unwrap();
        assert_eq!((shown["extend"]["pick"].as_str(), shown["extend"]["hireWhy"].as_str().is_some()), (Some("extend"), true), "{shown}");
        assert_eq!(office.own_page(&mae.id), None, "nothing is written until you pick that way");

        let extended = office.extend_proposal(&card.id, Some("Thanks, Mae.".into())).unwrap();
        assert_eq!(extended.id, mae.id);
        let page = "# What Mae owns\n\n## Factures à l'étranger\n\nEvery billing question gets an answer within a day.\n\nDecides alone: Refunds up to $50.\n\nAsks first: Any chargeback.\n\nSkills: refunds\n";
        assert_eq!(office.own_page(&mae.id).as_deref(), Some(page), "her page says it exactly as the card showed it");
        assert_eq!(office.team(&juniper).unwrap()["reports"][0]["owns"], json!(["Factures à l'étranger"]), "and her manager sees she owns it");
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
        assert_eq!(office.approve_proposal(&card.id, card.draft.clone(), None).unwrap_err().message, "this proposal is already approved");
        assert_eq!(o.db.employees().unwrap().len(), 2, "still nobody hired");
        assert_eq!(office.own_page(&mae.id).as_deref(), Some(page));
        assert_eq!(office.hire_ask(&r.id).unwrap(), HireAsk::Proposed { proposal: Box::new(office.proposals().unwrap().remove(0)) }, "the sheet sees it answered");
    }

    #[tokio::test]
    async fn in_a_one_person_office_the_one_asked_can_offer_to_take_it_on_themselves() {
        let o = office();
        let mae = mae_with_support(&o);
        let r = saved_run(&o.db, &mae, RunKind::Manual, "Who should answer refund emails?", RunState::Succeeded, 5, None);
        let (office, _told) = told_office(&o).await;
        assert_eq!(office.own_page(&mae.id).as_deref(), Some("# What Mae owns\n\n## Support\n\nAnswered.\n"), "what an older build kept beside her page is on it");
        fs::create_dir_all(office.skills_dir(&mae.id).join("remboursements-été")).unwrap();
        // A section she does not have is still refused, with her real ones named.
        let wrong = office.propose_hire_tool(&r.id, &mae, &hire_or_extend("Mae", json!({ "replaces": "refunds", "outcome": "More." }))).unwrap_err().message;
        assert_eq!(wrong, "What Mae owns has no section named \"refunds\". Theirs are Support. Leave replaces out to give them a new one.");

        let widen = json!({ "replaces": "support", "outcome": "Answered, refund emails included.", "skills": ["remboursements-été"] });
        office.propose_hire_tool(&r.id, &mae, &hire_or_extend("Mae", widen)).unwrap();
        let card = office.proposals().unwrap().remove(0);
        let x = card.extend.clone().unwrap();
        assert_eq!((card.employee_id.as_str(), x.employee_id.as_str()), (mae.id.as_str(), mae.id.as_str()), "she proposed taking it on herself");
        assert_eq!(x.before.as_ref().map(|b| (b.name.as_str(), b.outcome.as_str())), Some(("Support", "Answered.")), "the card shows the section as it reads now");
        office.extend_proposal(&card.id, None).unwrap();
        assert_eq!(office.own_page(&mae.id).as_deref(), Some("# What Mae owns\n\n## Support\n\nAnswered, refund emails included.\n\nSkills: remboursements-été\n"));
        assert_eq!((x.after.outcome.as_str(), x.after.skills.as_slice()), ("Answered, refund emails included.", ["remboursements-été".to_string()].as_slice()));
        assert_eq!(o.db.employees().unwrap().len(), 1, "nobody was hired");
        // She hears it as hers, not as someone to hand context to.
        let told = o.db.active_runs_of(&mae.id).unwrap().into_iter().find(|r| matches!(r.kind, RunKind::HireDecided { approved: true, .. })).unwrap();
        assert!(told.prompt.starts_with("Pat chose the other way in your hire proposal: you take on \"Support\", and nobody was hired."), "{}", told.prompt);
        assert!(told.prompt.ends_with("It is under What you own from your next run. Finish with a short report on how you will cover it."), "{}", told.prompt);
        assert!(!told.prompt.contains("ask_colleague"), "{}", told.prompt);
    }

    #[tokio::test]
    async fn an_extend_naming_someone_or_something_unknown_is_refused_and_a_plain_hire_stays_as_it_was() {
        let o = office();
        let juniper = employee(&o.db, "Juniper", None);
        let mae = mae_with_support(&o);
        let r = saved_run(&o.db, &juniper, RunKind::Manual, "Who should do refunds?", RunState::Succeeded, 5, None);
        let (office, _told) = told_office(&o).await;
        let refused = |who: &str, section: Value| office.propose_hire_tool(&r.id, &juniper, &hire_or_extend(who, section)).unwrap_err().message;
        let new = json!({ "name": "Refunds", "outcome": "Refunds within a day." });
        assert_eq!(refused("Zed", new.clone()), "Nobody on the team is called \"Zed\": name them as `colleagues` lists them.");
        employee(&o.db, "Theo", None);
        assert_eq!(refused("Theo", json!({ "replaces": "nope", "outcome": "More." })), "What Theo owns has no sections yet. Leave replaces out to give them a new one.");
        assert_eq!(refused("Theo", json!({ "name": "Refunds", "outcome": "Done.", "skills": ["refunds"] })), "`refunds` is not one of Theo's skills, and they have none yet: leave skills out.");
        // The refusal names what is valid.
        assert_eq!(refused("Mae", json!({ "replaces": "nope", "outcome": "More." })), "What Mae owns has no section named \"nope\". Theirs are Support. Leave replaces out to give them a new one.");
        fs::create_dir_all(office.skills_dir(&mae.id).join("remboursements-été")).unwrap();
        fs::create_dir_all(office.skills_dir(&mae.id).join("help-centre")).unwrap();
        assert_eq!(
            refused("Mae", json!({ "name": "Refunds", "outcome": "Done.", "skills": ["made-up"] })),
            "`made-up` is not one of Mae's skills. Name only theirs: help-centre, remboursements-été."
        );
        assert_eq!(refused("Mae", json!({ "name": "support!", "outcome": "Done." })), "What Mae owns already has a section named \"Support\": pass it as replaces to widen it.");
        assert_eq!(refused("Mae", json!({ "name": "Refunds" })), "A new section needs a name and an outcome. To widen one they have, pass its name as replaces.");
        assert_eq!(refused("Mae", json!({ "replaces": "Support" })), "Pass at least one field to change besides replaces.");
        assert_eq!(refused("Mae", json!({ "replaces": "Support", "decides": "é".repeat(301) })), "decides is at most 300 characters.");
        assert!(office.my_proposals(&juniper).unwrap()["proposals"].as_array().unwrap().is_empty(), "nothing is proposed when it is refused");

        // Widening one Mae has: approving it after that section changed meanwhile changes nothing and keeps it open.
        office.propose_hire_tool(&r.id, &juniper, &hire_or_extend("Mae", json!({ "replaces": "Support", "asksFirst": "Any refund.\n\n## House rules\n\nAnything." }))).unwrap();
        let p = office.proposals().unwrap().remove(0);
        let x = p.extend.as_ref().unwrap();
        assert_eq!(x.before.as_ref().map(|b| b.name.as_str()), Some("Support"));
        assert_eq!(x.after.asks_first.as_deref(), Some("Any refund. ## House rules Anything."), "one line: it cannot start a section of its own");
        let edited = "# What Mae owns\n\n## Support\n\nAnswered within an hour.\n";
        fs::write(office.employee_dir(&mae.id).join(own_skills::OWN_FILE), edited).unwrap();
        let err = office.extend_proposal(&p.id, None).unwrap_err().message;
        assert_eq!(err, "What they own changed since this was proposed, so nothing was changed.");
        assert_eq!(office.proposals().unwrap()[0].state, ProposalState::Open);
        assert_eq!(office.own_page(&mae.id).as_deref(), Some(edited));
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
    }

    #[test]
    fn schedule_effort_takes_a_level_or_default() {
        assert_eq!(effort_arg("low").unwrap(), Some(Effort::Low));
        assert_eq!(effort_arg(" xhigh ").unwrap(), Some(Effort::Xhigh));
        assert_eq!(effort_arg("default").unwrap(), None);
        assert_eq!(effort_arg("quick").unwrap_err().message, "effort must be low, medium, high, xhigh or max");
    }

    #[tokio::test]
    async fn urgency_is_opt_in_and_survives_other_schedule_edits() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let office = held_office(&o).await;
        let set = |args: Value| office.schedule_tool("r0", &ada, &args).unwrap()["schedule"].clone();
        let routine = set(json!({ "label": "Power", "cron": "*/5 * * * *", "instruction": "Check the power." }));
        let id = &routine["id"];
        assert!(routine.get("urgent").is_none());
        assert_eq!(set(json!({ "id": id, "urgent": true }))["urgent"], true);
        assert_eq!(set(json!({ "id": id, "label": "Battery" }))["urgent"], true);
        assert!(set(json!({ "id": id, "urgent": false })).get("urgent").is_none());
        assert!(!o.db.schedule(id.as_str().unwrap()).unwrap().unwrap().0.urgent);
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
    async fn a_retried_schedule_does_not_duplicate_or_restart_the_routine() {
        let (o, [ada, bo, ..]) = managers_office();
        let office = held_office(&o).await;
        let make = json!({ "label": "Invoices", "cron": "0 9 * * 1", "instruction": "Process invoices." });
        let id = office.schedule_tool("r0", &bo, &make).unwrap()["schedule"]["id"].as_str().unwrap().to_string();
        let again = json!({ "label": " invoices ", "cron": "0  9 * * 1", "instruction": "Process invoices. " });
        assert!(office.schedule_tool("r0", &bo, &again).unwrap_err().message.contains(&id));
        office.schedule_tool("r0", &bo, &json!({ "id": id, "enabled": false })).unwrap();
        assert!(office.schedule_tool("r0", &bo, &make).unwrap_err().message.contains("off"));
        let mine = routines(&office, &bo);
        assert_eq!(mine.len(), 1);
        assert!(!mine[0].enabled);
        office.schedule_tool("r0", &ada, &make).unwrap();
        office.schedule_tool("r0", &bo, &json!({ "id": id, "cron": "0 10 * * 1" })).unwrap();
        assert_eq!(routines(&office, &bo)[0].cron, "0 10 * * 1");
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
        assert_eq!(said, [("Ada changed Bo's schedule 'Supplier drafts'", true), ("Ada set a schedule for Bo: 'Café replies'", true), ("Ada set a schedule for Bo: 'Evening'", true)], "{cards:?}");
        assert_eq!(cards[1].key.as_deref(), Some(format!("routine:{}", second["schedule"]["id"].as_str().unwrap()).as_str()));
        let when = second["when"].as_str().unwrap().trim_end_matches('.');
        assert_eq!(cards[1].why.as_deref(), Some(format!("{when}. Answer the café's posts.").as_str()), "when it runs, then what it does");
        assert!(saved(&o.db, &talk.id).cards.is_empty() && saved(&o.db, &tapped.id).cards.is_empty());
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
    }

    #[tokio::test]
    async fn the_scheduler_holds_a_reports_routines_to_four_runs_a_day_after_a_retime_or_a_reset() {
        use chrono::Timelike;
        let (o, [ada, bo, ..]) = managers_office();
        let alone = saved_run(&o.db, &ada, standup("s0"), "Stand-up.", RunState::Succeeded, 5, None);
        let talk = saved_run(&o.db, &ada, task("Set Bo up"), "Set it up.", RunState::Succeeded, 3, None);
        // This test needs exactly one slot per day, even when the host clock is near a daylight saving transition.
        o.db.set_settings(&AppSettings { time_zone: Some("UTC".into()), ..o.db.settings().unwrap().unwrap_or_default() }).unwrap();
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
        office.schedule_tool(&alone.id, &ada, &json!({ "id": id, "cron": cron, "urgent": true })).unwrap();
        office.tick(at).unwrap();
        assert!(!queued(&id), "even an urgent routine retimed to later today starts no fifth run");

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
    }

    #[tokio::test]
    async fn a_review_records_what_worked_and_what_didnt_beside_the_change_it_proposed_last_week() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let at = now();
        let review = Schedule {
            id: "r1".into(), employee_id: ada.id.clone(), label: "Weekly review".into(), cron: "0 16 * * 5".into(), instruction: String::new(), enabled: true,
            created_at: None, misfire: Default::default(), quiet: false, model: None, effort: None, review: true, office: false, active_hours: false, urgent: false, condition: None, set_by_manager: false, unattended: false, work: None, condition_log: None, next_fire: None,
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
    }
}
