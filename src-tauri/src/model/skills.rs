//! Skills: the catalog, imports, changes, health findings and revisions, and the company page.

use super::*;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SkillSource {
    User,
    Synced,
    Plugin,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SkillInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    pub source: SkillSource,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skills: Option<Vec<String>>,
}

/// Where the skill catalog is read from, and what the scan could not read.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ImportableSkills {
    pub skills_dir: String,
    pub catalog: Vec<SkillInfo>,
    pub unreadable: usize,
    /// The first I/O error, with its path.
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum TidyReason {
    /// OmegaStar saw something to tidy.
    Auto,
    /// You asked for one.
    Manual,
    /// You approved the bigger changes an earlier tidy proposed; this one may make them.
    Approved,
}

/// Something you told an employee, which a tidy confirms was taught into their skills: the run it came in, when, and
/// your words.
#[derive(Debug, Clone, PartialEq)]
pub struct Teaching {
    pub id: String,
    pub at: Ts,
    pub text: String,
}

/// How far finished tidies got through what you told an employee, in the order you said it (time, then run id).
/// With an `id`, everything said before `at`, and at `at` up to and including that run, was in front of one. With
/// none (a marker an older build saved, or the time of an older build's tidy), everything said at `at` counts too.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaughtCursor {
    pub at: Ts,
    #[serde(default)]
    pub id: Option<String>,
}

impl Teaching {
    /// Whether it is something to teach: blank messages and the note an approval leaves are not.
    pub fn counts(&self) -> bool {
        !self.text.trim().is_empty() && !self.text.contains("approved what was blocked")
    }
}

impl TaughtCursor {
    /// The cursor just past `s`: the next tidy starts after it.
    pub fn after(s: &Teaching) -> Self {
        Self { at: s.at, id: Some(s.id.clone()) }
    }

    /// Whether this point is further on than `other`, so saving it moves progress forward. With no `id`, a cursor
    /// covers everything said at its time, so it is further on than any with one at the same time.
    pub fn is_past(&self, other: &TaughtCursor) -> bool {
        match (&self.id, &other.id) {
            _ if self.at != other.at => self.at > other.at,
            (_, None) => false,
            (None, Some(_)) => true,
            (Some(mine), Some(theirs)) => mine > theirs,
        }
    }

    /// Whether `s` is at or before this point, so a finished tidy already counts it as handed.
    pub fn covers(&self, s: &Teaching) -> bool {
        s.at < self.at || (s.at == self.at && self.id.as_ref().is_none_or(|id| s.id <= *id))
    }
}

/// What a tidy was handed of what you said, recorded once it succeeds: how far through your newer words it got, and the
/// runs of older words it was handed again by the one-time recovery.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Handed {
    pub through: Option<TaughtCursor>,
    pub recovered: Vec<String>,
}

/// A catalog skill copied into an employee's `imports/` folder: `id` is its catalog id, `name`
/// the folder it was copied into.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ImportedSkill {
    pub id: String,
    pub name: String,
}

/// An imported skill waiting in `imports/` to be organized.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StagedImport {
    pub name: String,
    pub description: String,
    pub files: Vec<String>,
}

/// One original behind an Organize run, as offered for removal from your Claude Code skills.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct OriginalSkill {
    pub id: String,
    pub name: String,
    pub source: SkillSource,
    /// Still in your Claude Code skills.
    pub present: bool,
    /// OmegaStar can move it to the Recycle Bin (user skills only).
    pub removable: bool,
    /// Why removing it could hurt ("Also granted to Leo", "Called by `recurring-weekly`").
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ChangeKind {
    Added,
    Modified,
    Removed,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SkillChange {
    pub skill: String,
    pub file: String,
    pub change: ChangeKind,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct OwnSkill {
    pub name: String,
    pub description: String,
    pub role: bool,
    pub managed: bool,
    pub files: Vec<String>,
    pub updated_at: Ts,
}

/// What a health check can notice about an employee's skills and notes without a model. Ordered by
/// how much it matters: broken structure first, housekeeping last.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase")]
pub enum HealthKind {
    /// A check the employee set for themselves is past its date and still open.
    OverdueCheck,
    /// A skill names another skill that does not exist.
    Dangling,
    /// No path from the role skill leads to this skill, so nobody will reach for it.
    Unreachable,
    /// Lines that read like an unfinished note ("TODO", "not yet verified", "revisit").
    LooseNotes,
    /// Two rules the person taught, in different places, say nearly the same thing.
    SaidTwice,
    /// A line carries several dates or marks, so it reads as a log of changes instead of how things are now.
    History,
    /// The same file was edited again and again within a day.
    Churn,
    /// A notes file repeats the same entry over and over.
    RepeatedEntries,
    /// A skill or reference file is long enough that it may be several things at once.
    TooLong,
    /// No run has used the skill for a month.
    Unused,
    /// Dated lines sit in a procedure, where they age unnoticed.
    DatedLines,
    /// All descriptions together are heavy, and every turn loads them all.
    DescriptionsHeavy,
    /// A description is missing or too long.
    Description,
    /// Generated or leftover files (`__pycache__`, `.bak`) inside a skill folder.
    Junk,
    /// Files in `workspace/` nobody has changed for weeks add up to a lot, and every backup copies them.
    OldFiles,
    /// The frontmatter name is not the folder name.
    NameMismatch,
}

/// What a tidy did about a skill file it left getting long.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeOutcome {
    /// It proposed splitting the skill.
    Split,
    /// It cut the file down, though not below the size the health check flags.
    Reduced,
    /// It proposed shorter wording for rules you taught in the file, or that they go.
    Reworded,
    /// It proposed the page rewritten as its principles, and the card waits for you (`rewrite_skill`).
    Rewritten,
    /// It kept the file as it is.
    Kept,
}

impl SizeOutcome {
    /// How the outcome is stored.
    pub fn as_str(self) -> &'static str {
        match self {
            SizeOutcome::Split => "split",
            SizeOutcome::Reduced => "reduced",
            SizeOutcome::Reworded => "reworded",
            SizeOutcome::Rewritten => "rewritten",
            SizeOutcome::Kept => "kept",
        }
    }

    /// The outcome stored as `s`; an unknown one reads as kept.
    pub fn parse(s: &str) -> Self {
        match s {
            "split" => SizeOutcome::Split,
            "reduced" => SizeOutcome::Reduced,
            "reworded" => SizeOutcome::Reworded,
            "rewritten" => SizeOutcome::Rewritten,
            _ => SizeOutcome::Kept,
        }
    }
}

/// The record a tidy left of a skill file it left getting long: the health check does not flag that file again
/// until it grows by more than half past `size`.
#[derive(Debug, Clone, PartialEq)]
pub struct SizeDecision {
    pub skill: String,
    pub file: String,
    /// Its length in characters when the tidy ended.
    pub size: usize,
    pub outcome: SizeOutcome,
    /// The tidy's own words on why: the line of its report, or of its proposal, that names the skill.
    pub reason: String,
    pub run_id: String,
    pub at: Ts,
}

impl HealthKind {
    /// How the finding is named to the employee in a tidy.
    pub fn label(self) -> &'static str {
        match self {
            HealthKind::OverdueCheck => "Check overdue",
            HealthKind::Dangling => "Broken pointer",
            HealthKind::Unreachable => "Not reachable",
            HealthKind::LooseNotes => "Unfinished notes",
            HealthKind::SaidTwice => "Said twice",
            HealthKind::History => "Reads as history",
            HealthKind::Churn => "Rewritten repeatedly",
            HealthKind::RepeatedEntries => "Diary building up",
            HealthKind::TooLong => "Getting long",
            HealthKind::Unused => "Not used lately",
            HealthKind::DatedLines => "Dated lines in a procedure",
            HealthKind::DescriptionsHeavy => "Descriptions are heavy",
            HealthKind::Description => "Description",
            HealthKind::Junk => "Leftover files",
            HealthKind::OldFiles => "Old files taking space",
            HealthKind::NameMismatch => "Name mismatch",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HealthFinding {
    pub kind: HealthKind,
    /// The skill it is about; none for the family as a whole or a notes file.
    pub skill: Option<String>,
    /// The file within the skill, or a notes file such as `workspace/state.md`.
    pub file: Option<String>,
    /// One sentence a person can act on.
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SkillHealth {
    pub findings: Vec<HealthFinding>,
}

/// The page every employee reads at the start of every run, with what is worth a look on it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompanyPage {
    pub text: String,
    pub findings: Vec<HealthFinding>,
}

/// What undoing a run did: how many files it put back, and the files it left as they are because the place the run
/// changed, in them or in a file changed together with them, has changed again since, so putting it back would lose
/// that newer change.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RunUndone {
    pub undone: u32,
    pub kept: Vec<SkillFileRef>,
}

/// One recorded file, by skill (or recorded folder such as `@own`) and path inside it.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SkillFileRef {
    pub skill: String,
    pub file: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SkillRevision {
    #[serde(flatten)]
    pub change: SkillChange,
    pub id: String,
    pub run_id: Option<String>,
    pub at: Ts,
    pub before: Option<String>,
    pub after: Option<String>,
}
