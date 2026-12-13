//! The office upgrade: one-time work an update brings for everyone already hired, done by each one's next tidy. Pure:
//! the store keeps `Upgrades` and the Office decides when a tidy carries it out.

use crate::model::Ts;
use serde::{Deserialize, Serialize};

/// The upgrade this build brings an office to. Each version is one tidy section (`claude::TidyBrief`):
/// 1. skills rewritten as how things are now (the restructure);
/// 2. skills checked against shared knowledge, oversized skills, routines that could use a condition, and hand-offs.
pub const UPGRADE_VERSION: u32 = 2;

/// Where an office stands with its upgrade: the version it was brought to, and who is still due each version.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Upgrades {
    /// The newest version everyone hired by then was marked due.
    #[serde(default)]
    pub version: u32,
    /// The versions someone is still due, oldest first.
    #[serde(default)]
    pub due: Vec<Due>,
}

/// One version of the upgrade, and who is still due it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Due {
    pub version: u32,
    /// When it was marked due.
    pub since: Ts,
    /// The employees who still have it to do.
    #[serde(default)]
    pub ids: Vec<String>,
}

impl Upgrades {
    /// An office from before upgrades had versions: one that kept the restructure's `(since, ids)` is at version 1
    /// with those still due it, and one with neither is at version 0.
    pub fn from_restructure(restructure: Option<(Ts, Vec<String>)>) -> Upgrades {
        match restructure {
            Some((since, ids)) => Upgrades { version: 1, due: vec![Due { version: 1, since, ids }].into_iter().filter(|d| !d.ids.is_empty()).collect() },
            None => Upgrades::default(),
        }
    }

    /// Brings the office to `UPGRADE_VERSION`: everyone in `hired` is due each version above the office's, from `now`.
    /// Anyone still due an older one stays due it. False when the office was already there, so nothing changed.
    pub fn bring_up(&mut self, hired: &[String], now: Ts) -> bool {
        if self.version >= UPGRADE_VERSION {
            return false;
        }
        for version in self.version + 1..=UPGRADE_VERSION {
            if !hired.is_empty() {
                self.due.push(Due { version, since: now, ids: hired.to_vec() });
            }
        }
        self.version = UPGRADE_VERSION;
        true
    }

    /// The versions `employee_id` is still due that this build knows, oldest first, with when each came due.
    pub fn of(&self, employee_id: &str) -> Vec<(u32, Ts)> {
        self.due.iter().filter(|d| d.version <= UPGRADE_VERSION && d.ids.iter().any(|id| id == employee_id)).map(|d| (d.version, d.since)).collect()
    }

    /// `employee_id` did every version that was due by `through`, when the tidy that did them started. A version
    /// marked after that was not in front of it, so it stays due. False when nothing changed.
    pub fn done(&mut self, employee_id: &str, through: Ts) -> bool {
        let mut changed = false;
        for d in self.due.iter_mut().filter(|d| d.version <= UPGRADE_VERSION && d.since <= through) {
            let before = d.ids.len();
            d.ids.retain(|id| id != employee_id);
            changed |= d.ids.len() != before;
        }
        self.due.retain(|d| !d.ids.is_empty());
        changed
    }
}

/// The command a routine's instruction starts by running, when it then stops on nothing printed or on a fixed line,
/// as in "Run `./new-orders.sh`. If it prints nothing, stop." Such a routine could have that command as its condition.
/// Narrow on purpose: a routine left out costs nothing, one listed wrongly costs a proposal.
pub fn conditional_command(instruction: &str) -> Option<&str> {
    let t = instruction.trim_start();
    let head: String = t.chars().take(5).collect();
    if !head.eq_ignore_ascii_case("run `") {
        return None;
    }
    let rest = &t[head.len()..];
    let end = rest.find('`')?;
    let command = rest[..end].trim();
    if command.is_empty() || command.contains('\n') {
        return None;
    }
    let next = rest[end + 1..].trim_start_matches(|c: char| matches!(c, '.' | ',' | ';' | ':') || c.is_whitespace()).to_lowercase();
    let clause = next.strip_prefix("if ")?;
    let stop = [" stop", ",stop"].iter().filter_map(|w| clause.find(w)).min()?;
    let after = clause[stop..].trim_start_matches([' ', ',']).trim_start_matches("stop");
    if after.starts_with(|c: char| c.is_alphanumeric()) {
        return None;
    }
    let when = &clause[..stop];
    if when.chars().count() > 80 || when.contains(". ") || when.contains('\n') {
        return None;
    }
    let prints = ["print", "output", "line", "says"].iter().any(|w| when.contains(w));
    let nothing = ["nothing", "no output", "empty"].iter().any(|w| when.contains(w));
    (prints && (nothing || quotes(when))).then_some(command)
}

/// Whether `s` quotes something: text between a pair of `"`, `` ` `` or curly quotes.
fn quotes(s: &str) -> bool {
    [('"', '"'), ('`', '`'), ('“', '”')].iter().any(|&(open, close)| s.split_once(open).and_then(|(_, rest)| rest.split_once(close)).is_some_and(|(inside, _)| !inside.trim().is_empty()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_routine_that_runs_one_command_and_stops_on_its_output_has_one() {
        let listed = [
            ("Run `./new-orders.sh`. If it prints nothing, stop.", "./new-orders.sh"),
            ("Run `cd ~/watch && python3 -I watch.py`. If every line starts with \"same:\", stop there. Otherwise act on each line.", "cd ~/watch && python3 -I watch.py"),
            ("run `./café-orders.sh`, if the output is empty, stop", "./café-orders.sh"),
            ("Run `./zoë.sh`. If it prints only `nichts Neues`, stop.", "./zoë.sh"),
            ("Run `./orders.sh`. If it prints “keine Bestellungen”, stop here. Sonst bearbeite jede Zeile.", "./orders.sh"),
        ];
        for (instruction, command) in listed {
            assert_eq!(conditional_command(instruction), Some(command), "{instruction}");
        }
        let left_out = [
            "Sweep the inbox.",
            "Answer each new order from Zoë.",
            "Run `./sync.sh > /tmp/out 2>&1` as a background call. Then wait for it to finish.",
            "Run `./orders.sh`. If nothing is new, stop.",
            "Run `npm test`. If the output has no failures, stop.",
            "Run `./orders.sh`. If it prints nothing, do nothing.",
            "Run `./orders.sh`. Read each line, and if it prints nothing, stop.",
            "Run `./orders.sh`. If it prints nothing, stopwatch the café.",
            "Run ```./orders.sh```. If it prints nothing, stop.",
            "Run `./orders.sh. If it prints nothing, stop.",
            "Run ``. If it prints nothing, stop.",
            "Check the orders and run `./orders.sh`. If it prints nothing, stop.",
            "Rün `./orders.sh`. If it prints nothing, stop.",
        ];
        for instruction in left_out {
            assert_eq!(conditional_command(instruction), None, "{instruction}");
        }
    }

    #[test]
    fn an_office_is_brought_up_once_and_each_version_is_done_by_a_tidy_that_saw_it() {
        let base = chrono::Utc::now();
        let t = |m: i64| base + chrono::Duration::minutes(m);
        let (ada, bo) = ("ada".to_string(), "bo".to_string());
        let mut u = Upgrades::from_restructure(Some((t(-60), vec![ada.clone()])));
        assert!(u.bring_up(&[ada.clone(), bo.clone()], t(0)));
        assert_eq!(u.of(&ada), vec![(1, t(-60)), (2, t(0))], "still due the restructure, and due version 2");
        assert_eq!(u.of(&bo), vec![(2, t(0))]);
        assert!(!u.bring_up(&[ada.clone(), bo.clone(), "cy".into()], t(5)), "brought up once");
        assert!(u.of("cy").is_empty(), "a later hire is never due");
        assert!(u.done(&ada, t(-30)));
        assert_eq!(u.of(&ada), vec![(2, t(0))], "a tidy that started before version 2 came due did only the restructure");
        assert!(u.done(&ada, t(1)) && u.of(&ada).is_empty());
        assert_eq!(u.of(&bo), vec![(2, t(0))], "nobody else's");
        assert!(!u.done(&ada, t(2)), "done once");
        assert!(Upgrades::from_restructure(None).bring_up(&[], t(0)), "a new office starts at the current version");
        let mut new = Upgrades::default();
        new.bring_up(&[], t(0));
        assert_eq!(new, Upgrades { version: UPGRADE_VERSION, due: vec![] }, "with nobody due");
    }
}
