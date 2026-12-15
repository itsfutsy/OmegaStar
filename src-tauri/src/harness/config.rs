//! Captured in the same SQLite transaction that changes Queued to Running.
//! Never copy credentials or a whole employee record into a run or the UI.
use crate::model::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
pub struct Execution {
    pub harness: Harness,
    pub executable: Option<String>,
    pub model: Option<String>,
    pub effort: Option<Effort>,
    browser: bool,
    clearance: Clearance,
    skills: SkillGrant,
    rules: Vec<String>,
    workspaces: Vec<String>,
}

impl Execution {
    pub fn capture(e: &Employee, settings: &AppSettings, kind: &RunKind) -> Self {
        let harness = harness_for(e, settings);
        let executable = match harness {
            Harness::Claude => settings.claude_path.clone(),
            Harness::Codex => settings.codex_path.clone(),
        };
        let (model, effort) = selection(harness, kind, e);
        Self {
            harness,
            executable,
            model,
            effort,
            browser: e.browser,
            clearance: e.clearance,
            skills: e.skills.clone(),
            rules: e.allow_rules.clone(),
            workspaces: e.workspaces.clone(),
        }
    }

    /// Never restore a permission the owner revoked during an interruption,
    /// or inherit a newly granted permission halfway through an assignment.
    pub fn apply(&self, e: &mut Employee) {
        e.harness = Some(self.harness);
        e.model.clone_from(&self.model);
        e.effort = self.effort;
        e.browser &= self.browser;
        if self.clearance == Clearance::Supervised {
            e.clearance = Clearance::Supervised;
        }
        e.skills.builtins &= self.skills.builtins;
        e.skills.keys.retain(|key| self.skills.keys.contains(key));
        e.allow_rules.retain(|rule| self.rules.contains(rule));
        e.workspaces.retain(|dir| self.workspaces.contains(dir));
    }
}

/// Schedule overrides are part of the assignment. An incompatible saved model
/// falls back to this employee's selection, then to the provider default.
pub fn selection(harness: Harness, kind: &RunKind, e: &Employee) -> (Option<String>, Option<Effort>) {
    let compatible = |model: &Option<String>| {
        model.clone().filter(|m| {
            !m.trim().is_empty()
                && match harness {
                    Harness::Claude => !crate::codex::is_codex_model(m),
                    Harness::Codex => !crate::codex::is_claude_model(m),
                }
        })
    };
    match kind {
        RunKind::ReplyCheck { .. } | RunKind::WaitLook { .. } => ((harness == Harness::Claude).then(|| "haiku".into()), Some(Effort::Low)),
        RunKind::Scheduled { model, effort, .. } => (compatible(model).or_else(|| compatible(&e.model)), effort.or(e.effort)),
        _ => (compatible(&e.model), e.effort),
    }
}
