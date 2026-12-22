//! The company: you, employees and their drafts, people, their faces, and hire proposals.

use super::*;
use serde::{Deserialize, Serialize};
use std::path::{is_separator, Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Company {
    pub name: String,
    pub ceo_name: String,
    /// Your title, "CEO" unless you set another.
    pub title: String,
    pub email: Option<String>,
    /// The person you report to; `None` = you are the top of the company.
    pub reports_to: Option<String>,
    /// Your display image (see `check_image`).
    #[serde(default)]
    pub image: Option<String>,
}

impl Company {
    const DEFAULT_TITLE: &'static str = "CEO";

    /// Before onboarding: no name, the default title, nobody above you.
    pub fn unset() -> Company {
        Company { name: String::new(), ceo_name: String::new(), title: Self::DEFAULT_TITLE.into(), email: None, reports_to: None, image: None }
    }

    pub fn title_or_default(title: Option<&str>) -> String {
        match title.map(str::trim) {
            Some(t) if !t.is_empty() => t.to_string(),
            _ => Self::DEFAULT_TITLE.to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Clearance {
    Supervised,
    Autonomous,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

impl Effort {
    pub fn as_str(self) -> &'static str {
        match self {
            Effort::Low => "low",
            Effort::Medium => "medium",
            Effort::High => "high",
            Effort::Xhigh => "xhigh",
            Effort::Max => "max",
        }
    }
}

/// The coding agent that runs an employee's work: Claude Code, or OpenAI's Codex.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Harness {
    #[default]
    Claude,
    Codex,
}

/// The harness an employee's runs use: their own choice, or the office default when they have none.
pub fn harness_for(e: &Employee, s: &AppSettings) -> Harness {
    e.harness.unwrap_or(s.harness)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SkillGrant {
    pub builtins: bool,
    pub keys: Vec<String>,
}

/// Claude Code's bundled skills are available to new hires. Personal skills and plugins stay separate.
impl Default for SkillGrant {
    fn default() -> Self {
        Self { builtins: true, keys: vec![] }
    }
}

/// Only present when the person editing Details also changed the employee's responsibilities.
#[derive(Debug, Deserialize)]
pub struct OwnEdit {
    pub base: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EmployeeDraft {
    pub name: String,
    pub title: String,
    pub description: String,
    pub objective: String,
    pub manager_id: Option<String>,
    #[serde(default)]
    pub skills: SkillGrant,
    pub clearance: Clearance,
    pub allow_rules: Vec<String>,
    pub model: Option<String>,
    pub effort: Option<Effort>,
    /// The harness their runs use; `None` = the office default (`AppSettings::harness`).
    #[serde(default)]
    pub harness: Option<Harness>,
    /// Lets them drive your Chrome (Claude in Chrome). On unless you turn it off.
    #[serde(default = "browser_on")]
    pub browser: bool,
    /// Tidies their skills and notes on their own when the health check finds something. On unless you turn it off.
    #[serde(default = "tidy_on")]
    pub auto_tidy: bool,
    /// Extra directories granted in earlier versions.
    #[serde(default)]
    pub workspaces: Vec<String>,
    pub hue: u16,
    /// Their display image (see `check_image`).
    #[serde(default)]
    pub image: Option<String>,
    /// The project their cards are grouped under in the Inbox (see `Employee::project`).
    #[serde(default)]
    pub project: Option<String>,
}

/// Driving your Chrome is on unless you turn it off, including for employees saved before the switch existed.
fn browser_on() -> bool {
    true
}

/// Tidying on their own is on unless you turn it off, including for employees saved before it was.
fn tidy_on() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Employee {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub title: String,
    pub description: String,
    pub objective: String,
    pub manager_id: Option<String>,
    #[serde(default)]
    pub skills: SkillGrant,
    pub clearance: Clearance,
    pub allow_rules: Vec<String>,
    pub model: Option<String>,
    pub effort: Option<Effort>,
    /// The harness their runs use; `None` = the office default (`harness_for`).
    #[serde(default)]
    pub harness: Option<Harness>,
    #[serde(default = "browser_on")]
    pub browser: bool,
    /// On unless you turn it off.
    #[serde(default = "tidy_on")]
    pub auto_tidy: bool,
    /// Extra directories granted in earlier versions.
    #[serde(default)]
    pub workspaces: Vec<String>,
    pub hue: u16,
    /// Their display image, shown in place of their initials (see `check_image`). None: their initials on their colour.
    #[serde(default)]
    pub image: Option<String>,
    /// The project their cards are grouped under in the Inbox, e.g. "Redwood". None: their manager's project.
    #[serde(default)]
    pub project: Option<String>,
    /// The session of the one long chat older builds kept. Nothing reads it now, but a hire still gets one of
    /// its own, so an older build reading this employee never shares a session with another.
    pub chat_session: String,
    pub hired_at: Ts,
    /// Their ongoing duties (`responsibility`), each with what they may decide alone and must ask first. Only the office
    /// tools change them: a save from the app keeps the stored list.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub responsibilities: Vec<Responsibility>,
    /// The jobs a new conversation with them offers, at most `cards::STARTERS_MAX`. Only they change them
    /// (`update_profile`): a save from the app keeps the stored list.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub starters: Vec<Starter>,
}

/// A job a new conversation offers: its row's words, and the message a tap starts. A `text` that ends in a space waits
/// for the rest to be typed; any other can be sent as it is.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Starter {
    pub label: String,
    pub text: String,
}

/// An ongoing duty an employee owns: what it is for, how its success is measured, the skills and routines it uses, and
/// what they may decide alone in it and must ask first. `decides` is approved by you, in a conversation or on its card.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Responsibility {
    pub id: String,
    pub name: String,
    pub outcome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measure: Option<String>,
    /// Names of the skills it uses.
    #[serde(default)]
    pub skills: Vec<String>,
    /// Ids of the employee's own schedules it uses. One that no longer exists is dropped when read.
    #[serde(default)]
    pub routines: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decides: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asks_first: Option<String>,
    pub since: Ts,
}

/// An employee's workspace folders as the full paths their runs use, blanks left out. `~` is this computer's home
/// folder, and a folder that is not a full path is inside their own folder, where their runs start.
pub fn workspace_dirs(workspaces: &[String], employee_dir: &Path) -> Vec<PathBuf> {
    let dir = |w: &str| match (w.strip_prefix('~'), dirs::home_dir()) {
        (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with(is_separator) => home.join(rest.trim_start_matches(is_separator)),
        _ => employee_dir.join(w),
    };
    workspaces.iter().map(|w| w.trim()).filter(|w| !w.is_empty()).map(dir).collect()
}

/// Largest display image, as its data URL. The app makes them a few dozen KB at most.
const MAX_IMAGE_CHARS: usize = 256 * 1024;

/// A display image, which anyone on the chart (you, an employee, a person) may have in place of their initials: a
/// small picture as a `data:image/` URL, so the app never fetches it from anywhere.
pub fn check_image(image: Option<&str>) -> Result<()> {
    match image {
        Some(i) if !i.starts_with("data:image/") || i.len() > MAX_IMAGE_CHARS => {
            Err(AppError::invalid("the display image must be a picture under 256 KB"))
        }
        _ => Ok(()),
    }
}

fn check_face(name: &str, hue: u16, image: Option<&str>) -> Result<()> {
    if name.trim().is_empty() {
        return Err(AppError::invalid("name is required"));
    }
    if hue > 359 {
        return Err(AppError::invalid("hue must be 0-359"));
    }
    check_image(image)
}

impl EmployeeDraft {
    /// Boundary validation shared by hire and update.
    pub fn validate(&self) -> Result<()> {
        check_face(&self.name, self.hue, self.image.as_deref())
    }

    /// The employee this draft describes, with what no draft holds taken as given: their id, slug, chat session, hire
    /// date, and the responsibilities and starters stored for them (none for a hire).
    pub fn into_employee(self, id: String, slug: String, chat_session: String, hired_at: Ts, responsibilities: Vec<Responsibility>, starters: Vec<Starter>) -> Employee {
        Employee {
            id,
            slug,
            name: self.name.trim().to_string(),
            title: self.title,
            description: self.description,
            objective: self.objective,
            manager_id: self.manager_id,
            skills: self.skills,
            clearance: self.clearance,
            allow_rules: self.allow_rules,
            model: self.model.filter(|m| !m.trim().is_empty()),
            effort: self.effort,
            harness: self.harness,
            browser: self.browser,
            auto_tidy: self.auto_tidy,
            workspaces: self.workspaces,
            hue: self.hue,
            image: self.image,
            project: self.project.map(|p| p.trim().to_string()).filter(|p| !p.is_empty()),
            chat_session,
            hired_at,
            responsibilities,
            starters,
        }
    }
}

impl Employee {
    pub fn reports_to(&self, manager_id: &str) -> bool {
        self.manager_id.as_deref() == Some(manager_id)
    }

    pub fn draft(&self) -> EmployeeDraft {
        EmployeeDraft {
            name: self.name.clone(),
            title: self.title.clone(),
            description: self.description.clone(),
            objective: self.objective.clone(),
            manager_id: self.manager_id.clone(),
            skills: self.skills.clone(),
            clearance: self.clearance,
            allow_rules: self.allow_rules.clone(),
            model: self.model.clone(),
            effort: self.effort,
            harness: self.harness,
            browser: self.browser,
            auto_tidy: self.auto_tidy,
            workspaces: self.workspaces.clone(),
            hue: self.hue,
            image: self.image.clone(),
            project: self.project.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Presence {
    Idle,
    Working,
    Queued,
    Attention,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EmployeeView {
    #[serde(flatten)]
    pub employee: Employee,
    pub presence: Presence,
    /// What they are working on: every queued or running run of theirs, running first, oldest first within each.
    pub live: Vec<Run>,
    /// How many runs they have going at once.
    pub working: u32,
    pub next_fire: Option<Ts>,
    /// Their latest work-lane run. `Presence::Attention` is decided from it, so it stays work-only.
    pub last_run: Option<Run>,
    /// When they last finished anything, in either lane: what "last worked" means.
    pub last_worked_at: Option<Ts>,
    pub status: EmployeeStatus,
}

/// How an employee is doing at a glance, for the org chart and their panel.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EmployeeStatus {
    /// Their latest weekly review's number, as "metric value (change)".
    pub number: Option<String>,
    /// That number as the review recorded it, so a responsibility's measure matches its metric exactly. Desktop only.
    pub score: Option<Score>,
    /// The first line of their last finished report, and when it finished.
    pub last_report: Option<Dated>,
    /// What they do next: their next schedule slot's label or their soonest open check, and when.
    pub next: Option<Dated>,
}

/// A line of text and the time it is about.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Dated {
    pub text: String,
    pub at: Ts,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ChannelKind {
    Teams,
    Slack,
    Email,
    Jira,
    Asana,
    AzureDevOps,
    Github,
    Linear,
    Phone,
    Other,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Channel {
    /// Generated server-side when the client leaves it empty.
    #[serde(default)]
    pub id: String,
    pub kind: ChannelKind,
    pub address: String,
    pub when_to_use: String,
}

/// Who a person reports to. Employees need no `Top`: only people can sit above you.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum PersonManager {
    /// You, the user.
    You,
    /// An employee or another person.
    Member { id: String },
    /// Nobody: the top of the company. Only the person at the top of the line above you.
    Top,
}

impl PersonManager {
    pub fn member_id(&self) -> Option<&str> {
        match self {
            PersonManager::Member { id } => Some(id),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PersonDraft {
    pub name: String,
    pub title: String,
    pub description: String,
    pub strengths: String,
    pub responsibilities: String,
    pub channels: Vec<Channel>,
    pub notes: String,
    pub manager: PersonManager,
    pub hue: u16,
    /// Their display image (see `check_image`).
    #[serde(default)]
    pub image: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Person {
    pub id: String,
    pub name: String,
    pub title: String,
    pub description: String,
    pub strengths: String,
    pub responsibilities: String,
    pub channels: Vec<Channel>,
    pub notes: String,
    pub manager: PersonManager,
    pub hue: u16,
    /// Their display image, shown in place of their initials (see `check_image`). None: their initials.
    #[serde(default)]
    pub image: Option<String>,
    pub added_at: Ts,
}

impl PersonDraft {
    pub fn validate(&self) -> Result<()> {
        check_face(&self.name, self.hue, self.image.as_deref())
    }

    pub fn into_person(self, id: String, added_at: Ts) -> Person {
        Person {
            id,
            name: self.name.trim().to_string(),
            title: self.title,
            description: self.description,
            strengths: self.strengths,
            responsibilities: self.responsibilities,
            channels: self.channels.into_iter().map(|mut c| {
                if c.id.trim().is_empty() {
                    c.id = uuid::Uuid::new_v4().to_string();
                }
                c
            }).collect(),
            notes: self.notes,
            manager: self.manager,
            hue: self.hue,
            image: self.image,
            added_at,
        }
    }
}

impl Person {
    pub fn draft(&self) -> PersonDraft {
        PersonDraft {
            name: self.name.clone(),
            title: self.title.clone(),
            description: self.description.clone(),
            strengths: self.strengths.clone(),
            responsibilities: self.responsibilities.clone(),
            channels: self.channels.clone(),
            notes: self.notes.clone(),
            manager: self.manager.clone(),
            hue: self.hue,
            image: self.image.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PersonView {
    #[serde(flatten)]
    pub person: Person,
    pub open_requests: u32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ProposalState {
    Open,
    Approved,
    Declined,
    /// The proposer took it back, or left the company.
    Withdrawn,
}

impl ProposalState {
    pub fn as_str(self) -> &'static str {
        match self {
            ProposalState::Open => "open",
            ProposalState::Approved => "approved",
            ProposalState::Declined => "declined",
            ProposalState::Withdrawn => "withdrawn",
        }
    }
}

/// A hire an employee proposed (`propose_hire`). You decide: approve it, as proposed or changed,
/// which hires the employee, or decline it. Either way the proposer hears back in a new run.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HireProposal {
    pub id: String,
    /// The employee who proposed it.
    pub employee_id: String,
    pub run_id: Option<String>,
    /// The gap the hire fills, in the proposer's words.
    pub reason: String,
    /// The hire as proposed: supervised, reporting to the proposer or one of their direct reports.
    pub draft: EmployeeDraft,
    /// Skills they asked for that are not in your catalog.
    pub missing_skills: Vec<String>,
    pub state: ProposalState,
    /// Your note to the proposer when you decided.
    pub note: Option<String>,
    /// The employee hired when you approved it.
    pub hired_id: Option<String>,
    pub created_at: Ts,
    pub resolved_at: Option<Ts>,
    /// The other way the proposer offers: give the work to someone already on the team instead of hiring. None for a plain hire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extend: Option<HireExtend>,
}

/// Where a question asked from the Hire sheet stands. `Proposed` is the proposal its run made, whatever its state, so
/// an answer given in the Inbox shows in the sheet too. `Answered` is a run that ended well without proposing anything:
/// its last line says why, for example that someone already covers it. `Failed` is a run that errored or was stopped.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "at", rename_all = "camelCase")]
pub enum HireAsk {
    Working,
    Proposed { proposal: Box<HireProposal> },
    Answered { line: Option<String> },
    Failed,
}

/// One of the two ways a hire proposal offers.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum HireWay {
    #[default]
    Extend,
    Hire,
}

/// Adding a responsibility to someone already on the team, offered beside a hire. Approving it (`extend_proposal`)
/// stores `after` on `employee_id` exactly as the card shows it, in place of `before` when it changes one they have.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HireExtend {
    /// Whose role grows.
    pub employee_id: String,
    /// The responsibility as it is now, when the change widens one they already have.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<Responsibility>,
    /// The responsibility as proposed: what they take on.
    pub after: Responsibility,
    /// One line on why this person.
    #[serde(default)]
    pub why: String,
    /// One line on the hire way, said beside this one.
    #[serde(default)]
    pub hire_why: String,
    /// The way the proposer recommends.
    #[serde(default)]
    pub pick: HireWay,
    /// Either way works about as well, so the pick is a close call.
    #[serde(default)]
    pub close: bool,
    /// You chose this way: the responsibility is stored and nobody was hired.
    #[serde(default)]
    pub applied: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgSnapshot {
    pub company: Company,
    pub employees: Vec<EmployeeView>,
    pub people: Vec<PersonView>,
    /// The sidebar's one-time asks that are due, in the order it shows them (see `Store::due_asks`).
    pub asks: Vec<SidebarAsk>,
}

/// A one-time ask in the sidebar, once you have sent enough messages of your own. It shows one at a time, in this
/// order, and once you answer one it never comes back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SidebarAsk {
    /// Get the OmegaStar app for your phone.
    Phone,
    /// Star OmegaStar on GitHub.
    Star,
}

impl SidebarAsk {
    pub const ALL: [SidebarAsk; 2] = [SidebarAsk::Phone, SidebarAsk::Star];

    /// The meta key that keeps where the ask stands.
    pub fn key(self) -> &'static str {
        match self {
            SidebarAsk::Phone => "phone_ask",
            SidebarAsk::Star => "star_ask",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures;

    fn ada_draft() -> EmployeeDraft {
        EmployeeDraft {
            name: "Ada".into(),
            title: "Analyst".into(),
            description: String::new(),
            objective: String::new(),
            manager_id: None,
            skills: SkillGrant { builtins: false, keys: vec![] },
            clearance: Clearance::Supervised,
            allow_rules: vec![],
            model: None,
            effort: None,
            harness: None,
            browser: false,
            auto_tidy: false,
            workspaces: vec![],
            hue: 0,
            image: None,
            project: None,
        }
    }

    #[test]
    fn a_display_image_is_only_ever_a_small_embedded_picture() {
        let with = |image: String| EmployeeDraft { image: Some(image), ..ada_draft() }.validate();
        assert!(with("data:image/webp;base64,UklGR".into()).is_ok());
        assert!(with("https://example.com/face.png".into()).is_err(), "never fetched from the network");
        assert!(with(format!("data:image/png;base64,{}", "A".repeat(300 * 1024))).is_err(), "too large");
    }

    #[test]
    fn a_face_needs_a_name_and_a_hue_under_360() {
        let bo = PersonDraft { name: "Bo".into(), title: String::new(), description: String::new(), strengths: String::new(), responsibilities: String::new(), channels: vec![], notes: String::new(), manager: PersonManager::You, hue: 0, image: None };
        let cases = [
            ("Ada", 359, None, None),
            (" ", 0, None, Some("name is required")),
            (" ", 360, None, Some("name is required")),
            ("Ada", 360, None, Some("hue must be 0-359")),
            ("Ada", 360, Some("https://example.com/face.png"), Some("hue must be 0-359")),
            ("Ada", 0, Some("https://example.com/face.png"), Some("the display image must be a picture under 256 KB")),
        ];
        for (name, hue, image, want) in cases {
            let image = image.map(String::from);
            let employee = EmployeeDraft { name: name.into(), hue, image: image.clone(), ..ada_draft() }.validate();
            let person = PersonDraft { name: name.into(), hue, image, ..bo.clone() }.validate();
            for got in [employee, person] {
                assert_eq!(got.err(), want.map(AppError::invalid), "{name:?} {hue}");
            }
        }
    }

    #[test]
    fn tidy_on_its_own_is_on_unless_turned_off() {
        let draft = ada_draft();
        let employee = draft.clone().into_employee("e1".into(), "ada".into(), "chat-ada".into(), Utc::now(), vec![], vec![]);
        let mut draft = serde_json::to_value(draft).unwrap();
        let mut employee = serde_json::to_value(employee).unwrap();
        assert!(!serde_json::from_value::<EmployeeDraft>(draft.clone()).unwrap().auto_tidy, "an explicit off stays off");
        assert!(!serde_json::from_value::<Employee>(employee.clone()).unwrap().auto_tidy, "an explicit off stays off");
        draft.as_object_mut().unwrap().remove("autoTidy");
        employee.as_object_mut().unwrap().remove("autoTidy");
        assert!(serde_json::from_value::<EmployeeDraft>(draft).unwrap().auto_tidy);
        assert!(serde_json::from_value::<Employee>(employee).unwrap().auto_tidy);
    }

    #[test]
    fn browser_control_is_on_unless_turned_off() {
        let draft = ada_draft();
        let employee = draft.clone().into_employee("e1".into(), "ada".into(), "chat-ada".into(), Utc::now(), vec![], vec![]);
        let mut draft = serde_json::to_value(draft).unwrap();
        let mut employee = serde_json::to_value(employee).unwrap();
        assert!(!serde_json::from_value::<EmployeeDraft>(draft.clone()).unwrap().browser, "an explicit off stays off");
        assert!(!serde_json::from_value::<Employee>(employee.clone()).unwrap().browser, "an explicit off stays off");
        draft.as_object_mut().unwrap().remove("browser");
        employee.as_object_mut().unwrap().remove("browser");
        assert!(serde_json::from_value::<EmployeeDraft>(draft).unwrap().browser, "a new hire's draft");
        assert!(serde_json::from_value::<Employee>(employee).unwrap().browser, "an employee saved before the switch existed");
    }

    #[test]
    fn a_project_is_kept_trimmed_and_a_blank_one_means_their_managers() {
        let hire = |project: &str| EmployeeDraft { project: Some(project.into()), ..ada_draft() }.into_employee("e1".into(), "ada".into(), "chat-ada".into(), Utc::now(), vec![], vec![]).project;
        assert_eq!(hire("  Redwood "), Some("Redwood".into()));
        assert_eq!(hire("   "), None);
        let mut saved = serde_json::to_value(fixtures::employee()).unwrap();
        saved.as_object_mut().unwrap().remove("project");
        assert_eq!(serde_json::from_value::<Employee>(saved).unwrap().project, None, "an employee saved before projects existed");
    }

    #[test]
    fn an_employee_saved_with_their_own_lanes_still_loads() {
        let mut employee = serde_json::to_value(Employee { id: "e1".into(), title: "Analyst".into(), auto_tidy: true, ..fixtures::employee() }).unwrap();
        employee.as_object_mut().unwrap().insert("lanes".into(), 2.into());
        assert_eq!(serde_json::from_value::<Employee>(employee).unwrap().name, "Ada", "older builds kept a lane count per employee");
    }

    #[test]
    fn an_employee_saved_before_starters_existed_has_none() {
        let mut saved = serde_json::to_value(Employee { starters: vec![Starter { label: "Fix it".into(), text: "This is broken: ".into() }], ..fixtures::employee() }).unwrap();
        assert_eq!(saved["starters"], serde_json::json!([{ "label": "Fix it", "text": "This is broken: " }]));
        saved.as_object_mut().unwrap().remove("starters");
        assert!(serde_json::from_value::<Employee>(saved).unwrap().starters.is_empty());
    }
}
