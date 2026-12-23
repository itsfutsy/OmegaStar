//! The office upgrade: one-time work an update brings for everyone already hired, done by each one's next tidy. Pure:
//! the store keeps `Upgrades` and the Office decides when a tidy carries it out.

use crate::model::Ts;
use serde::{Deserialize, Serialize};

/// The upgrade this build brings an office to. Each version is one tidy section (`claude::TidyBrief`):
/// 1. skills rewritten as how things are now (the restructure);
/// 2. skills checked against shared knowledge, oversized skills, routines that could use a condition, and hand-offs;
/// 3. every page over its limit rewritten as the principles behind it (`REWRITE`). It has no section of its own: every
///    tidy does that work, and someone stays due it until none of their pages is left to rewrite.
pub const UPGRADE_VERSION: u32 = 3;
/// The version that rewrites pages, which takes an employee as many tidies as it needs.
pub const REWRITE: u32 = 3;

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

    /// `employee_id` did every version that was due by `through`, when the tidy that did them started, but `unfinished`,
    /// which stays due. A version marked after that was not in front of it, so it stays due too. False when nothing
    /// changed.
    pub fn done(&mut self, employee_id: &str, through: Ts, unfinished: Option<u32>) -> bool {
        let mut changed = false;
        for d in self.due.iter_mut().filter(|d| d.version <= UPGRADE_VERSION && d.since <= through && Some(d.version) != unfinished) {
            let before = d.ids.len();
            d.ids.retain(|id| id != employee_id);
            changed |= d.ids.len() != before;
        }
        self.due.retain(|d| !d.ids.is_empty());
        changed
    }

    /// `employee_id`, if still due `version`, is due it from `now`: what the rest of it waited for has come, so their
    /// next tidy need not wait out the week (`Office::tidy_tick`). False when they are not due it.
    pub fn again(&mut self, employee_id: &str, version: u32, now: Ts) -> bool {
        let mut was_due = false;
        for d in self.due.iter_mut().filter(|d| d.version == version) {
            was_due |= d.ids.iter().any(|id| id == employee_id);
            d.ids.retain(|id| id != employee_id);
        }
        self.due.retain(|d| !d.ids.is_empty());
        if was_due {
            self.due.push(Due { version, since: now, ids: vec![employee_id.to_string()] });
        }
        was_due
    }
}

/// The command a routine's instruction starts by running, when its next sentence stops the routine on nothing printed
/// and says nothing else: "Run `./new-orders.sh`. If it prints nothing, stop." Such a routine could have that command
/// as its condition, which starts the run only when the command prints something. The only shapes, case-folded, after
/// "Run `cmd`.": "If it prints nothing", "If there is no output" or "If the output is empty", then ", stop" ending
/// that sentence, with "here" or "there" at most. Narrow on purpose: a routine left out costs nothing, one listed
/// wrongly costs a proposal that could skip runs the routine needs.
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
    let next = rest[end + 1..].strip_prefix('.')?.trim_start().to_lowercase();
    let when = next.strip_prefix("if ")?;
    let after = ["it prints nothing", "there is no output", "the output is empty"].iter().find_map(|w| when.strip_prefix(w))?;
    let after = after.strip_prefix(',').unwrap_or(after).strip_prefix(" stop")?;
    let after = after.strip_prefix(" here").or_else(|| after.strip_prefix(" there")).unwrap_or(after);
    (after.is_empty() || after.starts_with('.')).then_some(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_routine_that_runs_one_command_and_stops_on_its_output_has_one() {
        let listed = [
            ("Run `./new-orders.sh`. If it prints nothing, stop.", "./new-orders.sh"),
            ("Run `cd ~/watch && python3 -I watch.py`. If there is no output, stop there. Otherwise act on each line.", "cd ~/watch && python3 -I watch.py"),
            ("run `./café-orders.sh`. if the output is empty, stop", "./café-orders.sh"),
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
            "Run `cd ~/watch && python3 -I watch.py`. If every line starts with \"same:\", stop there.",
            "Run `./café-orders.sh`, if the output is empty, stop.",
            "Run `./errors.sh`. If the output is not empty, stop and alert Pat.",
            "Run `./orders.sh`. If it prints nothing, carry on; if it prints anything, stop.",
            "Run `./orders.sh`. If it prints nothing, don't stop: tell Pat all is quiet.",
            "Run `./orders.sh`. If it prints nothing, do not stop.",
            "Run `./orders.sh`. If it prints nothing, stop and tell Pat it was quiet.",
            "Run `./errors.sh`. If it prints \"ERROR\", stop.",
            "Run `./orders.sh`. If it prints only \"\", stop.",
            "Run `./zoë.sh`. If it prints only `nichts Neues`, stop.",
            "Run `./orders.sh`. If it prints only “keine Bestellungen”, stop here. Sonst bearbeite jede Zeile.",
            "Run `./orders.sh`. If it prints only \"same\" stop.",
            "Run `./orders.sh`. If it never prints anything, stop.",
            "Run `./orders.sh`. If it prints nothing, stop; otherwise tell Zoë.",
            "Run `./orders.sh`. If it prints nothing, stop, then tell Zoë.",
        ];
        let wrongly: Vec<&str> = left_out.into_iter().filter(|i| conditional_command(i).is_some()).collect();
        assert!(wrongly.is_empty(), "listed though they do not stop on nothing printed: {wrongly:#?}");
    }

    #[test]
    fn an_office_is_brought_up_once_and_each_version_is_done_by_a_tidy_that_saw_it() {
        let base = chrono::Utc::now();
        let t = |m: i64| base + chrono::Duration::minutes(m);
        let (ada, bo) = ("ada".to_string(), "bo".to_string());
        let mut u = Upgrades::from_restructure(Some((t(-60), vec![ada.clone()])));
        assert!(u.bring_up(&[ada.clone(), bo.clone()], t(0)));
        assert_eq!(u.of(&ada), vec![(1, t(-60)), (2, t(0)), (3, t(0))], "still due the restructure, and due the versions since");
        assert_eq!(u.of(&bo), vec![(2, t(0)), (3, t(0))]);
        assert!(!u.bring_up(&[ada.clone(), bo.clone(), "cy".into()], t(5)), "brought up once");
        assert!(u.of("cy").is_empty(), "a later hire is never due");
        assert!(u.done(&ada, t(-30), None));
        assert_eq!(u.of(&ada), vec![(2, t(0)), (3, t(0))], "a tidy that started before version 2 came due did only the restructure");
        assert!(u.done(&ada, t(1), None) && u.of(&ada).is_empty());
        assert_eq!(u.of(&bo), vec![(2, t(0)), (3, t(0))], "nobody else's");
        assert!(!u.done(&ada, t(2), None), "done once");
        assert!(Upgrades::from_restructure(None).bring_up(&[], t(0)), "a new office starts at the current version");
        let mut new = Upgrades::default();
        new.bring_up(&[], t(0));
        assert_eq!(new, Upgrades { version: UPGRADE_VERSION, due: vec![] }, "with nobody due");
    }

    #[test]
    fn someone_stays_due_the_rewrites_until_none_of_their_pages_is_left() {
        let base = chrono::Utc::now();
        let t = |m: i64| base + chrono::Duration::minutes(m);
        let (ada, bo) = ("ada".to_string(), "bo".to_string());
        let mut u = Upgrades::from_restructure(None);
        u.bring_up(&[ada.clone(), bo.clone()], t(0));
        assert!(u.done(&ada, t(1), Some(REWRITE)));
        assert_eq!(u.of(&ada), vec![(REWRITE, t(0))], "the tidy did the rest, and left pages to rewrite");
        assert!(!u.done(&ada, t(2), Some(REWRITE)), "and the next one that leaves some changes nothing");
        assert!(u.again(&ada, REWRITE, t(9)), "your yes makes it due from then");
        assert_eq!((u.of(&ada), u.of(&bo)), (vec![(REWRITE, t(9))], vec![(1, t(0)), (2, t(0)), (REWRITE, t(0))]), "for them alone");
        assert!(u.done(&ada, t(10), None) && u.of(&ada).is_empty());
        assert!(!u.again(&ada, REWRITE, t(11)) && u.of(&ada).is_empty(), "nobody who is done is due it again");
    }
}
