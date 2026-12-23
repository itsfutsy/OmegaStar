//! What an employee owns, as the Office keeps it: one page, what-you-own.md in their folder. Folds into it what older
//! builds kept beside it (an objective and a list of responsibilities on the employee), and carries out the proposals
//! that change one part of it. Every write goes through `record`, so the page's history keeps it and it can be undone.

use super::skills::record;
use super::*;
use crate::own_page;

/// What a proposal that can no longer be carried out answers: the part of the page it was made from is not there.
pub(super) const OWNS_CHANGED: &str = "What they own changed since this was proposed, so nothing was changed.";

impl Office {
    /// `employee_id`'s what-you-own.md, None while they have none.
    pub(super) fn own_page(&self, employee_id: &str) -> Option<String> {
        fs::read_to_string(self.employee_dir(employee_id).join(own_skills::OWN_FILE)).ok()
    }

    /// One save for their details. A live run may have changed the profile or written to the page while the editor
    /// was open. Keep unrelated page edits, and validate the whole org before writing the file and its history.
    pub fn save_profile(&self, id: &str, before: EmployeeDraft, draft: EmployeeDraft, owns: Option<OwnEdit>) -> Result<Employee> {
        let saved = {
            let db = self.db();
            let old = db.employee(id)?.ok_or_else(|| AppError::not_found("employee not found"))?;
            let changed = draft != before;
            let e = if !changed {
                old
            } else {
                if old.draft() != before {
                    return Err(AppError::conflict("These details changed while you were editing. Copy your changes, then open their profile again to see the latest version."));
                }
                if draft.objective != before.objective {
                    return Err(AppError::invalid("Edit responsibilities on the employee's page."));
                }
                draft.validate()?;
                draft.into_employee(old.id, old.slug, old.chat_session, old.hired_at, old.responsibilities, old.starters)
            };
            let path = self.employee_dir(id).join(own_skills::OWN_FILE);
            let mut restore = None;
            let result = db.tx(|| {
                if changed {
                    Self::save_member(&db, &e)?;
                }
                if let Some(edit) = owns {
                    let current = match fs::read_to_string(&path) {
                        Ok(text) => Some(text),
                        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
                        Err(err) => return Err(err.into()),
                    };
                    let merged = skills::merge(edit.base.as_deref(), current.as_deref(), Some(&edit.text))
                        .ok_or_else(|| AppError::conflict("Responsibilities changed in the same place. Copy your changes, then open their profile again to see the latest version."))?;
                    if merged != current {
                        restore = Some(current);
                        self.write_own(&db, id, merged.as_deref().unwrap_or_default())?;
                    }
                }
                Ok(e)
            });
            // The page lives outside SQLite. Undo its write too if recording the revision or committing failed.
            if result.is_err() {
                if let Some(prior) = restore {
                    own_skills::write_recorded(&path, own_skills::OWN, prior.as_deref())?;
                }
            }
            result?
        };
        self.sink().org_changed();
        Ok(saved)
    }

    /// The names of the sections of `employee_id`'s page: what they look after, as `team` and `colleagues` list it.
    pub(super) fn owns_names(&self, employee_id: &str) -> Vec<String> {
        self.own_page(employee_id).map(|page| own_page::section_names(&page)).unwrap_or_default()
    }

    /// Writes `text` as `employee_id`'s what-you-own.md, recorded as a change nobody's run made.
    fn write_own(&self, db: &Store, employee_id: &str, text: &str) -> Result<()> {
        let dir = self.employee_dir(employee_id);
        fs::create_dir_all(&dir)?;
        record(db, &dir, employee_id, own_skills::OWN, own_skills::OWN_FILE, Some(text), None)?;
        Ok(())
    }

    /// Names a schedule of `employee_id`'s by its id, for the page: its label, or what it was given when it is none of
    /// theirs.
    fn schedule_names(db: &Store, employee_id: &str) -> Result<impl Fn(&str) -> String> {
        let schedules = db.schedules(employee_id)?;
        Ok(move |id: &str| schedules.iter().find(|s| s.id == id).map_or_else(|| id.to_string(), |s| claude::one_line(&s.label)))
    }

    /// Folds everyone's objective and responsibilities into their page (`fold_own`), at startup. One that fails is
    /// logged and tried again at the next start: nothing of theirs is cleared before it is on their page.
    pub(super) fn fold_owns(&self) -> Result<()> {
        let db = self.db();
        for e in db.employees()? {
            if let Err(err) = self.fold_own(&db, &e.id) {
                log!("folding what {} owns into their page failed: {err}", e.slug);
            }
        }
        Ok(())
    }

    /// Moves what an older build kept on the employee beside their page onto it: their objective under the title, each
    /// responsibility as a section (`own_page::folded`), with a schedule that is gone left out. Then clears both on
    /// the employee, so the page is the one place that says it. Written before it is cleared, and a piece the page
    /// already has is not written again: stopped in between, the next call only clears. A proposal to what they own
    /// still waiting on you gets the same pieces, so using it later takes nothing folded back out. Whether there was
    /// anything to fold. The caller tells the app (`org_changed`) once it lets go of `db`.
    pub(super) fn fold_own(&self, db: &Store, employee_id: &str) -> Result<bool> {
        let Some(mut e) = db.employee(employee_id)? else { return Ok(false) };
        if e.objective.is_empty() && e.responsibilities.is_empty() {
            return Ok(false);
        }
        let schedules = db.schedules(&e.id)?;
        for r in &mut e.responsibilities {
            r.routines.retain(|id| schedules.iter().any(|s| s.id == *id));
        }
        let label = |id: &str| schedules.iter().find(|s| s.id == id).map_or_else(|| id.to_string(), |s| claude::one_line(&s.label));
        if let Some(text) = own_page::folded(self.own_page(&e.id).as_deref(), &e, label) {
            self.write_own(db, &e.id, &text)?;
        }
        for run in db.waiting_proposal_runs(&e.id, "owns")? {
            for card in run.cards.iter().filter(|c| c.waiting() && c.proposal == Some(Proposal::Owns)) {
                let Some(path) = card.file.as_deref() else { continue };
                let Some(text) = fs::read_to_string(path).ok().and_then(|saved| own_page::folded(Some(&saved), &e, label)) else { continue };
                if let Err(err) = own_skills::write_recorded(Path::new(path), own_skills::NOTES, Some(&text)) {
                    log!("run {}: folding what {} owns into their waiting proposal failed: {err}", run.id, e.slug);
                }
            }
        }
        e.objective.clear();
        e.responsibilities.clear();
        db.save_employee(&e)?;
        Ok(true)
    }

    /// Puts one section of `employee_id`'s page from `before` (None: a new one) to `after` (None: taken out), each by
    /// its name as the section's heading: what going ahead with a proposal to widen someone's role does, and an older
    /// card about one responsibility. A conflict when `before`'s section is no longer on the page as it read then, or
    /// another section has `after`'s name already: nothing is written then.
    pub(super) fn put_own_section(&self, db: &Store, employee_id: &str, before: Option<&Responsibility>, after: Option<&Responsibility>) -> Result<()> {
        self.fold_own(db, employee_id)?;
        let e = db.employee(employee_id)?.ok_or_else(|| AppError::not_found("employee not found"))?;
        let page = self.own_page(employee_id).unwrap_or_default();
        // Only over the section as the proposal was made from it: never over what was written into it since.
        let gone = before.is_some_and(|b| own_page::read_section(&page, &b.name).is_none_or(|now| !own_page::same_section(&now, b)));
        let renamed = |a: &Responsibility| before.is_none_or(|b| !own_page::same_name(&b.name, &a.name));
        let taken = after.is_some_and(|a| renamed(a) && own_page::has_section(&page, &a.name));
        if gone || taken || after.is_some_and(|a| !own_page::names_a_section(&a.name)) {
            return Err(AppError::conflict(OWNS_CHANGED));
        }
        let label = Self::schedule_names(db, employee_id)?;
        let now = after.map(|a| own_page::section(a, &label));
        self.write_own(db, employee_id, &own_page::with_section(&page, &e.name, before.map(|b| b.name.as_str()), now.as_deref()))
    }

    /// Puts `objective` on `employee_id`'s page as the paragraph under its title, in place of `replaces` where the
    /// page still says that: what an older profile card that changes an objective does now. Nothing when the page
    /// says it already.
    pub(super) fn put_own_objective(&self, db: &Store, employee_id: &str, objective: &str, replaces: Option<&str>) -> Result<()> {
        self.fold_own(db, employee_id)?;
        let e = db.employee(employee_id)?.ok_or_else(|| AppError::not_found("employee not found"))?;
        let page = self.own_page(employee_id).unwrap_or_default();
        if objective.trim().is_empty() || own_page::says(&page, objective) {
            return Ok(());
        }
        self.write_own(db, employee_id, &own_page::with_objective(&page, &e.name, objective, replaces))
    }
}

/// What an older profile card said the objective was when it went up: the words after `Now:` in the Objective part
/// its saved text ends with, after `plain` (the parts for the title and description, as they read now). None when the
/// text is not what such a card shows for a change to `to`, as after an edit.
pub(super) fn objective_was(saved: &str, plain: &str, to: &str) -> Option<String> {
    let rest = saved.strip_prefix(plain)?;
    let rest = if plain.is_empty() { rest } else { rest.strip_prefix('\n')? };
    let was = rest.strip_prefix("## Objective\n\nNow: ")?.strip_suffix(&format!("\n\nProposed: {to}\n"))?;
    Some(was.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::saved_run;
    use crate::office::fixtures::{employee, held_office, office, Office0};

    fn duty(name: &str, outcome: &str) -> Responsibility {
        Responsibility { id: uuid::Uuid::new_v4().to_string(), name: name.into(), outcome: outcome.into(), since: now(), ..Default::default() }
    }

    /// Ada as an older build stored her, saved once the office is open so nothing has folded her yet: an objective and
    /// two responsibilities on the employee, the first with a schedule of hers and one that is gone.
    fn stored(o: &Office0) -> Employee {
        let mut ada = employee(&o.db, "Ada", None);
        let friday: Schedule = serde_json::from_value(json!({ "id": "s1", "employeeId": ada.id, "label": "Friday payroll", "cron": "0 9 * * 5", "instruction": "Run payroll.", "enabled": true })).unwrap();
        ada.objective = "Keep the books right.".into();
        ada.responsibilities = vec![
            Responsibility { decides: Some("Pay a timesheet up to 40 hours.".into()), routines: vec!["s1".into(), "gone".into()], ..duty("Payroll", "Everyone is paid on time.") },
            duty("Receipts", "Filed weekly."),
        ];
        o.db.save_employee(&ada).unwrap();
        o.db.save_schedule(&friday, now()).unwrap();
        ada
    }

    const FOLDED: &str = "# What Ada owns\n\nKeep the books right.\n\n## Payroll\n\nEveryone is paid on time.\n\nDecides alone: Pay a timesheet up to 40 hours.\n\nSchedules: Friday payroll\n\n## Receipts\n\nFiled weekly.\n";

    /// The (skill, file, before, after) of each change kept for `id`, newest first.
    fn kept(o: &Office0, id: &str) -> Vec<(String, String, Option<String>, Option<String>)> {
        o.db.revisions(id).unwrap().into_iter().map(|r| (r.change.skill, r.change.file, r.before, r.after)).collect()
    }

    #[tokio::test]
    async fn details_and_responsibilities_save_together_and_the_page_keeps_its_history() {
        let o = office();
        let office = held_office(&o).await;
        let ada = employee(&o.db, "Ada", None);
        let draft = EmployeeDraft { title: "Operations".into(), ..ada.draft() };
        let edit = OwnEdit { base: None, text: FOLDED.into() };
        let saved = office.save_profile(&ada.id, ada.draft(), draft.clone(), Some(edit)).unwrap();
        assert_eq!(saved.draft(), draft);
        assert_eq!(o.db.employee(&ada.id).unwrap(), Some(saved));
        assert_eq!(office.own_page(&ada.id).as_deref(), Some(FOLDED));
        let rev = &o.db.revisions(&ada.id).unwrap()[0];
        assert_eq!(rev.run_id, None);
        office.revert_revision(&rev.id).unwrap();
        assert_eq!(office.own_page(&ada.id), None);
        assert_eq!(o.db.employee(&ada.id).unwrap().unwrap().title, "Operations");
    }

    #[tokio::test]
    async fn a_conflict_or_invalid_manager_saves_neither_half_of_details() {
        let o = office();
        let office = held_office(&o).await;
        let ada = employee(&o.db, "Ada", None);
        let edit = || Some(OwnEdit { base: None, text: "Look after payroll.".into() });
        let cycle = EmployeeDraft { manager_id: Some(ada.id.clone()), ..ada.draft() };
        assert!(office.save_profile(&ada.id, ada.draft(), cycle, edit()).is_err());
        let stale = EmployeeDraft { title: "Previous title".into(), ..ada.draft() };
        assert!(office.save_profile(&ada.id, stale, ada.draft(), edit()).is_err());
        assert!(kept(&o, &ada.id).is_empty());
        assert_eq!(office.own_page(&ada.id), None);

        office.write_own(&o.db, &ada.id, FOLDED).unwrap();
        let draft = EmployeeDraft { title: "Manager".into(), ..ada.draft() };
        assert!(office.save_profile(&ada.id, ada.draft(), draft, edit()).is_err());
        assert_eq!(o.db.employee(&ada.id).unwrap().as_ref(), Some(&ada));
        assert_eq!(office.own_page(&ada.id).as_deref(), Some(FOLDED));
        assert_eq!(kept(&o, &ada.id).len(), 1);
    }

    #[tokio::test]
    async fn a_failed_revision_rolls_back_both_the_profile_and_the_file() {
        let o = office();
        let office = held_office(&o).await;
        let ada = employee(&o.db, "Ada", None);
        office.write_own(&o.db, &ada.id, FOLDED).unwrap();
        rusqlite::Connection::open(o.dir.join("office.db")).unwrap().execute_batch(
            "CREATE TRIGGER fail_record BEFORE INSERT ON skill_revisions BEGIN SELECT RAISE(ABORT, 'history unavailable'); END;"
        ).unwrap();
        let draft = EmployeeDraft { title: "Manager".into(), ..ada.draft() };
        let edit = OwnEdit { base: Some(FOLDED.into()), text: "New duties".into() };
        let err = office.save_profile(&ada.id, ada.draft(), draft, Some(edit)).unwrap_err();
        assert!(err.message.contains("history unavailable"), "{err}");
        assert_eq!(o.db.employee(&ada.id).unwrap().as_ref(), Some(&ada));
        assert_eq!(office.own_page(&ada.id).as_deref(), Some(FOLDED));
        assert_eq!(kept(&o, &ada.id).len(), 1);
    }

    #[tokio::test]
    async fn editing_responsibilities_keeps_an_unrelated_conversation_edit() {
        let o = office();
        let office = held_office(&o).await;
        let ada = employee(&o.db, "Ada", None);
        let latest = FOLDED.replace("Filed weekly", "Filed daily");
        office.write_own(&o.db, &ada.id, &latest).unwrap();
        let change = |t: &str| t.replace("40 hours", "35 hours");
        let edit = OwnEdit { base: Some(FOLDED.into()), text: change(FOLDED) };
        office.save_profile(&ada.id, ada.draft(), ada.draft(), Some(edit)).unwrap();
        assert_eq!(office.own_page(&ada.id), Some(change(&latest)));
        assert_eq!(kept(&o, &ada.id)[0].2.as_ref(), Some(&latest));
    }

    #[tokio::test]
    async fn the_fold_writes_the_page_once_records_it_and_clears_what_it_folded() {
        let o = office();
        let office = held_office(&o).await;
        let ada = stored(&o);
        assert!(office.fold_own(&o.db, &ada.id).unwrap());
        assert_eq!(office.own_page(&ada.id).as_deref(), Some(FOLDED), "a schedule that is gone is left out");
        let after = o.db.employee(&ada.id).unwrap().unwrap();
        assert_eq!((after.objective.as_str(), after.responsibilities.len()), ("", 0), "the page is the one place now");
        assert_eq!(kept(&o, &ada.id), vec![(own_skills::OWN.to_string(), own_skills::OWN_FILE.to_string(), None, Some(FOLDED.to_string()))], "one change, yours to undo");
        assert_eq!(o.db.revisions(&ada.id).unwrap()[0].run_id, None);

        assert!(!office.fold_own(&o.db, &ada.id).unwrap(), "nothing left to fold");
        office.fold_owns().unwrap();
        assert_eq!(office.own_page(&ada.id).as_deref(), Some(FOLDED));
        assert_eq!(o.db.revisions(&ada.id).unwrap().len(), 1);
        assert_eq!(office.owns_names(&ada.id), ["Payroll", "Receipts"], "what `team` and `colleagues` list for her");
        drop(office);
    }

    #[tokio::test]
    async fn opening_the_office_folds_everyone_before_a_run_starts() {
        let o = office();
        let ada = stored(&o);
        let office = held_office(&o).await;
        assert_eq!(office.own_page(&ada.id).as_deref(), Some(FOLDED));
        assert!(o.db.employee(&ada.id).unwrap().unwrap().responsibilities.is_empty());
        drop(office);
    }

    #[tokio::test]
    async fn a_fold_stopped_between_the_write_and_the_clear_only_clears_the_next_time() {
        let o = office();
        let office = held_office(&o).await;
        let ada = stored(&o);
        office.fold_own(&o.db, &ada.id).unwrap();
        // You wrote more on the page, and the employee is as the app left it when it died: still holding what it folded.
        let edited = format!("{FOLDED}\n## Stock\n\nCounted monthly.\n");
        fs::write(office.employee_dir(&ada.id).join(own_skills::OWN_FILE), &edited).unwrap();
        o.db.save_employee(&ada).unwrap();
        office.fold_owns().unwrap();
        assert_eq!(office.own_page(&ada.id).as_deref(), Some(edited.as_str()), "not a word written twice");
        assert_eq!(o.db.revisions(&ada.id).unwrap().len(), 1);
        assert!(o.db.employee(&ada.id).unwrap().unwrap().responsibilities.is_empty());
        drop(office);
    }

    #[tokio::test]
    async fn the_fold_keeps_what_the_page_says_and_reaches_a_proposal_still_waiting_on_you() {
        let o = office();
        let office = held_office(&o).await;
        let ada = stored(&o);
        let dir = office.employee_dir(&ada.id);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(own_skills::OWN_FILE), "# What Ada owns\n\n## The number I answer for\n\nDays to close.\n").unwrap();
        // Ada proposed her own rewrite before the upgrade, and you have not answered it.
        let mut run = saved_run(&o.db, &ada, RunKind::Manual, "Close the month.", RunState::Succeeded, 5, None);
        let card = office
            .proposal_card(&ada, ("what-you-own.md", "# What Ada owns\n\n## The number I answer for\n\nDays to close, under 5.\n"), "owns:ada".into(), "Use Ada's update to what they own?", None, Proposal::Owns)
            .unwrap();
        let saved = card.file.clone().unwrap();
        run.cards = vec![card.clone()];
        o.db.save_run(&run).unwrap();

        office.fold_own(&o.db, &ada.id).unwrap();
        let page = office.own_page(&ada.id).unwrap();
        assert!(page.starts_with("# What Ada owns\n\nKeep the books right.\n\n## The number I answer for\n\nDays to close.\n\n## Payroll\n"), "{page}");
        let proposed = fs::read_to_string(&saved).unwrap();
        assert_eq!(proposed, page.replace("Days to close.", "Days to close, under 5."), "her proposal changes only what she changed");
        // Using it writes her version, with everything folded still there.
        assert!(matches!(office.carry_out(&o.db, &run, &card).unwrap(), guarded::Carried::AsShown));
        assert_eq!(office.own_page(&ada.id).unwrap(), proposed);
        drop(office);
    }

    #[tokio::test]
    async fn a_section_is_put_only_over_the_one_it_was_proposed_from() {
        let o = office();
        let office = held_office(&o).await;
        let ada = stored(&o);
        // Nothing folded yet: putting a section folds first, so it lands beside what she had.
        let stock = duty("Stock count", "The shelves match the sheet.");
        office.put_own_section(&o.db, &ada.id, None, Some(&stock)).unwrap();
        assert_eq!(office.own_page(&ada.id).unwrap(), format!("{FOLDED}\n## Stock count\n\nThe shelves match the sheet.\n"));
        assert!(o.db.employee(&ada.id).unwrap().unwrap().objective.is_empty());

        let wider = Responsibility { asks_first: Some("A new supplier.".into()), ..duty("Stock and orders", "Counted, and ordered in time.") };
        office.put_own_section(&o.db, &ada.id, Some(&stock), Some(&wider)).unwrap();
        let page = office.own_page(&ada.id).unwrap();
        assert_eq!(page, format!("{FOLDED}\n## Stock and orders\n\nCounted, and ordered in time.\n\nAsks first: A new supplier.\n"));
        assert_eq!(o.db.revisions(&ada.id).unwrap().len(), 3, "each one a change you can undo");

        let err = office.put_own_section(&o.db, &ada.id, Some(&stock), Some(&wider)).unwrap_err();
        assert_eq!(err, AppError::conflict(OWNS_CHANGED), "the section it was made from is gone");
        let conflict = crate::error::ErrorCode::Conflict;
        assert_eq!(office.put_own_section(&o.db, &ada.id, None, Some(&duty("receipts", "Filed daily."))).unwrap_err().code, conflict, "another section has that name");
        assert_eq!(office.put_own_section(&o.db, &ada.id, Some(&wider), Some(&duty("Payroll", "x"))).unwrap_err().code, conflict);
        let reworded = Responsibility { outcome: "Counted.".into(), ..wider.clone() };
        assert_eq!(office.put_own_section(&o.db, &ada.id, Some(&reworded), None).unwrap_err().code, conflict, "the section reads otherwise than the proposal saw it");
        assert_eq!(office.own_page(&ada.id).unwrap(), page, "nothing written on a conflict");

        office.put_own_section(&o.db, &ada.id, Some(&wider), None).unwrap();
        assert_eq!(office.own_page(&ada.id).unwrap(), FOLDED);
        drop(office);
    }

    #[tokio::test]
    async fn an_objective_from_an_older_card_goes_onto_the_page() {
        let o = office();
        let office = held_office(&o).await;
        let ada = stored(&o);
        office.put_own_objective(&o.db, &ada.id, "Close the books by the 5th.", Some("Keep the books right.")).unwrap();
        assert_eq!(office.own_page(&ada.id).unwrap(), FOLDED.replace("Keep the books right.", "Close the books by the 5th."));
        office.put_own_objective(&o.db, &ada.id, "Close the books by the 5th.", None).unwrap();
        assert_eq!(o.db.revisions(&ada.id).unwrap().len(), 2, "said already: nothing written");

        let shown = "## Title\n\nNow: Analyst\n\nProposed: Lead\n\n## Objective\n\nNow: Keep the books right.\n\nProposed: Close by the 5th.\n";
        let plain = "## Title\n\nNow: Analyst\n\nProposed: Lead\n";
        assert_eq!(objective_was(shown, plain, "Close by the 5th.").as_deref(), Some("Keep the books right."));
        assert_eq!(objective_was("## Objective\n\nNow: not set\n\nProposed: Close by the 5th.\n", "", "Close by the 5th.").as_deref(), Some("not set"));
        assert_eq!(objective_was(shown, plain, "Close by the 6th."), None, "edited since");
        assert_eq!(objective_was(shown, "## Title\n\nNow: Lead\n\nProposed: Lead\n", "Close by the 5th."), None, "the title changed under it");
        drop(office);
    }

    #[tokio::test]
    async fn cards_an_older_build_raised_are_carried_out_on_the_page() {
        let o = office();
        let office = held_office(&o).await;
        let ada = stored(&o);
        let before = ada.responsibilities[1].clone();
        let run = saved_run(&o.db, &ada, RunKind::Manual, "Close the month.", RunState::Succeeded, 5, None);

        // A responsibility card: Receipts gets a measure. Its file is what the older build showed.
        let after = Responsibility { measure: Some("Unfiled at month end, target 0".into()), ..before.clone() };
        let text = Office::duty_text(&o.db, &ada, Some(&before), Some(&after)).unwrap();
        let proposal = Proposal::Responsibility { before: Some(Box::new(before.clone())), after: Some(Box::new(after.clone())) };
        let card = office.proposal_card(&ada, ("responsibility-receipts.md", &text), "responsibility:ada:receipts".into(), "Use Ada's responsibility \"Receipts\"?", None, proposal).unwrap();
        assert!(matches!(office.carry_out(&o.db, &run, &card).unwrap(), guarded::Carried::AsShown));
        let page = office.own_page(&ada.id).unwrap();
        assert_eq!(page, FOLDED.replace("Filed weekly.\n", "Filed weekly.\n\nMeasure: Unfiled at month end, target 0\n"), "the section, exactly as the card showed it");
        let again = office.carry_out(&o.db, &run, &card).unwrap_err();
        assert!(again.message.starts_with("What Ada owns or this card changed since it went up, so nothing was changed."), "{}", again.message);
        fs::write(card.file.as_deref().unwrap(), "Something else.").unwrap();
        assert!(office.carry_out(&o.db, &run, &card).is_err(), "nor a card whose file was edited");
        assert_eq!(office.own_page(&ada.id).unwrap(), page);

        // A profile card that changed her title and her objective: the title on her profile, the objective on her page.
        let was = Employee { objective: "Keep the books right.".into(), ..o.db.employee(&ada.id).unwrap().unwrap() };
        let change = ProfileChange { title: Some("Lead".into()), description: None, objective: Some("Close the books by the 5th.".into()) };
        let card = office.proposal_card(&ada, ("profile.md", &change.text(&was)), "profile:ada".into(), "Use Ada's update to their profile?", None, Proposal::Profile(change)).unwrap();
        assert!(matches!(office.carry_out(&o.db, &run, &card).unwrap(), guarded::Carried::AsShown));
        let now = o.db.employee(&ada.id).unwrap().unwrap();
        assert_eq!((now.title.as_str(), now.objective.as_str()), ("Lead", ""), "no objective is kept beside the page");
        assert_eq!(office.own_page(&ada.id).unwrap(), page.replace("Keep the books right.", "Close the books by the 5th."));
        drop(office);
    }

    #[tokio::test]
    async fn a_hire_starts_their_page_from_what_you_wrote_they_own() {
        let o = office();
        let office = held_office(&o).await;
        let draft = EmployeeDraft { objective: "Every invoice out within a day.".into(), ..employee(&o.db, "Bo", None).draft() };
        let noor = office.hire(EmployeeDraft {
            name: "Noor".into(),
            skills: SkillGrant { builtins: false, keys: vec!["user:private".into()] },
            workspaces: vec!["old-project".into()],
            ..draft.clone()
        }).unwrap();
        assert!(noor.skills.builtins && noor.skills.keys.is_empty() && noor.workspaces.is_empty());
        assert_eq!(noor.objective, "", "the page is the one place that says it");
        assert_eq!(office.own_page(&noor.id).as_deref(), Some("# What Noor owns\n\nEvery invoice out within a day.\n"));
        let role = fs::read_to_string(office.skills_dir(&noor.id).join(&noor.slug).join("SKILL.md")).unwrap();
        assert!(role.contains("## What you own\n\n`what-you-own.md` in your folder") && !role.contains("## Objective") && !role.contains("## Granted skills"), "{role}");
        // An older build's save still carries an objective: it goes onto the page, and nothing is said twice.
        let saved = office.update_employee(Employee { objective: "Every invoice out within a day.".into(), title: "Billing lead".into(), ..noor.clone() }).unwrap();
        assert_eq!((saved.title.as_str(), saved.objective.as_str()), ("Billing lead", ""));
        assert_eq!(o.db.revisions(&noor.id).unwrap().len(), 1);
        let plain = office.hire(EmployeeDraft { name: "Cy".into(), objective: String::new(), ..draft }).unwrap();
        assert_eq!(office.own_page(&plain.id), None, "nothing written for them yet: their first review proposes it");
        drop(office);
    }
}
