//! The reads only the phone uses (`remote::api`): the Inbox rows, the team without its pictures, one picture at a
//! time, and the images of a card and of a reply. Plus hiring a proposal exactly as proposed, since the phone has no
//! hire sheet.

use super::*;
use base64::Engine;
use serde::Serialize;

/// You, as a member of the team: the id the interface uses for you (`YOU_ID` in `lib/org.ts`).
pub const YOU_ID: &str = "you";
/// The largest image the phone is sent, so a sealed frame stays under the relay's 4 MiB.
const PHONE_IMAGE_BYTES: u64 = 2_500_000;

/// One member of the team, as the phone lists them: everything but the picture, which it fetches once
/// (`member_image`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamMember {
    pub id: String,
    pub name: String,
    pub title: String,
    pub hue: u16,
    pub has_image: bool,
    pub activity: Option<Activity>,
    /// The project an employee's cards come under (`project_of`). None for you, the people you added, and an employee
    /// nobody up the chain gave a project, which the phone lists under No project.
    pub project: Option<String>,
    /// The jobs a new conversation with an employee offers. Empty for you and the people you added.
    pub starters: Vec<Starter>,
}

/// The project `e`'s cards come under, as the Inbox works it out (`projectOf` in `lib/projects.ts`): their own, else
/// the nearest manager's up the chain.
fn project_of(e: &Employee, employees: &[EmployeeView]) -> Option<String> {
    let mut at = Some(e);
    // A chain longer than the team has gone round in a circle of managers.
    for _ in 0..employees.len() {
        let e = at?;
        if e.project.is_some() {
            return e.project.clone();
        }
        at = e.manager_id.as_deref().and_then(|m| employees.iter().map(|v| &v.employee).find(|x| x.id == m));
    }
    None
}

/// The longest `what` the phone is sent, so `team` stays small whatever anyone typed.
const WHAT_CHARS: usize = 120;

/// The image at `path` as a data URL, if it is small enough for the phone. A link in its place is refused, not followed.
fn phone_image(path: &Path) -> Result<String> {
    let mime = image_mime(path).ok_or_else(|| AppError::invalid(format!("{} is not a local image", path.display())))?;
    let bytes = read_file(path, PHONE_IMAGE_BYTES)?
        .ok_or_else(|| AppError::invalid("That image is too large to send to the phone. Open it on the computer."))?;
    Ok(format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes)))
}

/// What an employee is doing, as the org chart's status line says it (`employeeState` in `lib/memberState.ts`), with
/// the run it is about, which the phone opens with `thread`.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Activity {
    Working { run_id: String, what: String },
    Queued { run_id: String, what: String },
    Attention { run_id: String, reason: Attention },
    Idle { next_run: Option<Ts> },
}

/// Why an employee's last run needs you.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Attention {
    NeedsYourOk,
    Interrupted,
    Failed,
}

impl From<&EmployeeView> for Activity {
    fn from(v: &EmployeeView) -> Activity {
        let live = |state| v.live.iter().find(|r| r.state == state);
        if let Some(run) = live(RunState::Running) {
            Activity::Working { run_id: run.id.clone(), what: what(run) }
        } else if let Some(run) = live(RunState::Queued) {
            Activity::Queued { run_id: run.id.clone(), what: what(run) }
        } else if let (Presence::Attention, Some(run)) = (v.presence, &v.last_run) {
            let reason = if !run.denials.is_empty() {
                Attention::NeedsYourOk
            } else if run.state == RunState::Lost {
                Attention::Interrupted
            } else {
                Attention::Failed
            };
            Activity::Attention { run_id: run.id.clone(), reason }
        } else {
            Activity::Idle { next_run: v.next_fire }
        }
    }
}

/// A short name for what a run is about, on one line of at most `WHAT_CHARS` characters, a long one ending in `…`: its
/// name, else a conversation's or a reply's label, else what was asked in its first sentence, else what kind of run
/// it is. Close to the org chart's `workTitle` (`lib/workTitle.ts`) but not word for word: it names no person or
/// colleague, drops more openers from what was asked ("ok", "hey, can you"), says "New task" for a blank one, names
/// other kinds in the words written for the employee ("A colleague's answer"), keeps up to 120, and capitalises.
fn what(run: &Run) -> String {
    let what = match (&run.title, &run.kind) {
        (Some(title), _) => title.clone(),
        (None, RunKind::Reply { label, .. } | RunKind::Task { label, .. }) => label.clone(),
        (None, RunKind::Manual) if run.prompt == DEFAULT_PROMPT => threads::report_label(&run.kind),
        (None, RunKind::Manual | RunKind::Delegated { .. } | RunKind::Asked { .. }) => threads::task_label(&run.prompt, &run.attachments),
        // The org chart's words: `claude::kind_label` is written to the employee, so its "your skills" would read as yours.
        (None, RunKind::Tidy { reason: TidyReason::Approved, .. }) => "Tidy: approved changes".into(),
        (None, RunKind::Tidy { .. }) => "Tidy".into(),
        (None, kind) => threads::report_label(kind),
    };
    let what = claude::one_line(&what);
    let mut chars = what.chars();
    let what: String = chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default();
    if what.chars().count() <= WHAT_CHARS {
        return what;
    }
    let cut: String = what.chars().take(WHAT_CHARS - 1).collect();
    format!("{}…", cut.trim_end_matches(|c: char| c == '…' || c.is_whitespace()))
}

/// The Inbox, as the phone shows it.
#[derive(Debug, Clone, Serialize)]
pub struct InboxView {
    pub threads: Vec<Thread>,
    /// What OmegaStar itself needs you for (`Office::alerts`), listed before the threads.
    pub alerts: Vec<Alert>,
    /// The routine each weekly review's open card names (`threads::review_routines`), so the phone can say whose
    /// routine a yes is about. Left out when there is none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub routines: Vec<threads::CardRoutine>,
}

impl Office {
    /// The threads the Inbox on the computer lists, most recently active first: each that leads an Inbox row, and each
    /// conversation or replied thread its employee has answered or that holds a card you have not answered
    /// (`threads::waits_for_you`), until you mark it done. Later on
    /// a single card is saved on the card, so it holds here too. Any other Later is a mark the computer keeps in its
    /// own window (`lib/marks.ts`), so that row is listed all the same.
    pub fn inbox(&self) -> Result<InboxView> {
        let Conversations { threads, inbox, mut routines } = self.conversations()?;
        let filed: HashSet<String> = inbox.into_iter().collect();
        let threads: Vec<Thread> = threads.into_iter().filter(|t| filed.contains(&t.root.id) || threads::waits_for_you(t)).collect();
        let sent: HashSet<&str> = threads.iter().flat_map(|t| std::iter::once(t).chain(&t.related)).flat_map(|t| std::iter::once(&t.root).chain(&t.replies)).map(|r| r.id.as_str()).collect();
        routines.retain(|r| sent.contains(r.run_id.as_str()));
        Ok(InboxView { threads, alerts: self.alerts()?, routines })
    }

    /// The company's name, as pairing tells the phone.
    pub fn company_name(&self) -> Result<String> {
        Ok(self.db().company()?.unwrap_or_else(Company::unset).name)
    }

    /// You, your employees with what each is doing, and the people you added, without their pictures.
    pub fn members(&self) -> Result<Vec<TeamMember>> {
        let OrgSnapshot { company, employees, people, .. } = self.org()?;
        let you = TeamMember { id: YOU_ID.into(), name: company.ceo_name, title: company.title, hue: 0, has_image: company.image.is_some(), activity: None, project: None, starters: vec![] };
        let projects: Vec<_> = employees.iter().map(|v| project_of(&v.employee, &employees)).collect();
        let employees = employees.into_iter().zip(projects).map(|(v, project)| {
            let activity = Some(Activity::from(&v));
            let e = v.employee;
            TeamMember { id: e.id, name: e.name, title: e.title, hue: e.hue, has_image: e.image.is_some(), activity, project, starters: e.starters }
        });
        let people = people.into_iter().map(|p| p.person).map(|p| TeamMember { id: p.id, name: p.name, title: p.title, hue: p.hue, has_image: p.image.is_some(), activity: None, project: None, starters: vec![] });
        Ok(std::iter::once(you).chain(employees).chain(people).collect())
    }

    /// The picture of member `id` (`YOU_ID` for you), as the data URL it is kept as.
    pub fn member_image(&self, id: &str) -> Result<String> {
        let db = self.db();
        let image = if id == YOU_ID {
            db.company()?.and_then(|c| c.image)
        } else if let Some(e) = db.employee(id)? {
            e.image
        } else {
            db.person(id)?.ok_or_else(|| AppError::not_found("No one on the team has that id."))?.image
        };
        image.ok_or_else(|| AppError::not_found("They have no picture."))
    }

    /// Image `index` of card `card` on a run, as a data URL. The path comes from the card itself, never from the asker.
    pub fn card_image(&self, run_id: &str, card: usize, index: usize) -> Result<String> {
        let run = self.db().run(run_id)?.ok_or_else(|| AppError::not_found("run not found"))?.run;
        let path = run.cards.get(card).and_then(|c| c.images.get(index).cloned()).ok_or_else(|| AppError::invalid("That card has no such image."))?;
        // Still the file the card was given, not a link put in its place since.
        if fs::canonicalize(&path).ok().as_deref() != Some(Path::new(&path)) {
            return Err(AppError::not_found(format!("Nothing is at {path} any more.")));
        }
        phone_image(Path::new(&path))
    }

    /// An image a run's reply or its proposal shows, as a data URL. `path` is as written there: the phone can ask only
    /// for an image its employee already put in front of you.
    pub fn reply_image(&self, run_id: &str, path: &str) -> Result<String> {
        let run = self.db().run(run_id)?.ok_or_else(|| AppError::not_found("run not found"))?.run;
        if ![run.summary, run.proposed].iter().flatten().any(|text| text.contains(path)) {
            return Err(AppError::invalid("That reply has no such image."));
        }
        phone_image(&report_path(path)?)
    }

    /// Hires from proposal `proposal_id` exactly as proposed, as the hire sheet does when you change nothing.
    pub fn approve_proposal_as_proposed(&self, proposal_id: &str, note: Option<String>) -> Result<Employee> {
        let p = self.db().proposal(proposal_id)?.ok_or_else(|| AppError::not_found("proposal not found"))?;
        self.approve_proposal(proposal_id, p.draft, note)
    }
}
