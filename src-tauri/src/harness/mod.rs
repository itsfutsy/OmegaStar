//! OmegaStar's provider boundary. The office runs an assignment through its
//! selected adapter and consumes the same updates from either provider.
mod config;
mod event;
mod journal;
pub mod launch;
mod lifecycle;
pub mod skills;
mod wire;

pub use config::{selection, Execution};
pub use event::*;
pub use journal::*;
pub use lifecycle::*;
pub use wire::Frame;

use crate::{claude, codex, model::*};
use std::path::Path;

impl Harness {
    pub fn prepare(self, snapshot: &launch::Snapshot, run: &Run) -> Result<launch::Invocation> {
        match self {
            Self::Claude => {
                let (_, role) = skills::role(&snapshot.employee_dir, &snapshot.employee.slug)?;
                Ok(claude::prepare_with_role(snapshot, run, &role))
            }
            Self::Codex => Ok(codex::prepare(snapshot, run)),
        }
    }

    pub fn decode(self, line: &str, home: &Path) -> Update {
        match self {
            Self::Claude => claude::parse_line(line, home),
            Self::Codex => serde_json::from_str::<Frame>(line).map(|f| f.update(home)).unwrap_or_default(),
        }
    }

    pub fn message(self, text: &str, id: Option<&str>) -> String {
        match self {
            Self::Claude => match id {
                Some(id) => claude::steer_line(text, id),
                None => claude::user_line(text),
            },
            Self::Codex => format!("{}\n", serde_json::json!({"type":"message","text":text,"id":id})),
        }
    }
}

/// Older transcripts from both providers and office-authored events remain readable.
pub fn read_record(line: &str, home: &Path) -> Update {
    if line.contains("\"omega_frame\"") {
        if let Ok(frame) = serde_json::from_str::<Frame>(line) {
            return frame.update(home);
        }
    }
    Harness::Claude.decode(line, home)
}

#[cfg(test)]
mod tests;
