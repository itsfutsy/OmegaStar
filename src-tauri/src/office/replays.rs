//! The transcripts opened lately, as read so far, so opening a run again reads only what it wrote since.

use super::lock;
use crate::harness::Replay;
use std::sync::{Arc, Mutex};

/// How many transcripts are kept.
const KEPT: usize = 64;

/// Each run's id and its transcript as read so far, the one opened last at the end.
#[derive(Default)]
pub(super) struct Replays(Mutex<Vec<(String, Arc<Mutex<Replay>>)>>);

impl Replays {
    /// The run's transcript as read so far, empty when it is not kept. Past `KEPT`, the one opened longest ago goes.
    pub(super) fn of(&self, run_id: &str) -> Arc<Mutex<Replay>> {
        let mut kept = lock(&self.0);
        let replay = match kept.iter().position(|(id, _)| id == run_id) {
            Some(at) => kept.remove(at).1,
            None => Arc::default(),
        };
        kept.push((run_id.to_string(), replay.clone()));
        if kept.len() > KEPT {
            kept.remove(0);
        }
        replay
    }

    /// Lets go of the run's transcript, which may have been rewritten, so the next read starts at its beginning.
    pub(super) fn forget(&self, run_id: &str) {
        lock(&self.0).retain(|(id, _)| id != run_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_one_opened_longest_ago_goes_first() {
        let replays = Replays::default();
        let first = replays.of("run-0");
        for n in 1..KEPT {
            replays.of(&format!("run-{n}"));
        }
        assert!(Arc::ptr_eq(&first, &replays.of("run-0")), "kept, and now the latest");
        replays.of("one-more");
        assert!(Arc::ptr_eq(&first, &replays.of("run-0")));
        assert_eq!(lock(&replays.0).len(), KEPT);
        assert!(!lock(&replays.0).iter().any(|(id, _)| id == "run-1"));
        replays.forget("run-0");
        assert!(!Arc::ptr_eq(&first, &replays.of("run-0")));
    }
}
