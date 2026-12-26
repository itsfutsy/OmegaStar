//! An employee's own skills: editing, history, importing and organizing.

use super::*;

/// What a tidy decided about the long file `f` points to, if one did; none for any other finding. Pure.
fn decision_on<'a>(f: &HealthFinding, decided: &'a [SizeDecision]) -> Option<&'a SizeDecision> {
    let at = (f.skill.as_deref()?, f.file.as_deref()?);
    decided.iter().find(|d| f.kind == HealthKind::TooLong && (d.skill.as_str(), d.file.as_str()) == at)
}

impl Office {
    fn employee(&self, id: &str) -> Result<Employee> {
        self.db().employee(id)?.ok_or_else(|| AppError::not_found("employee not found"))
    }

    pub fn employee_skills(&self, employee_id: &str) -> Result<Vec<OwnSkill>> {
        let e = self.employee(employee_id)?;
        Ok(own_skills::own_skills(&self.skills_dir(&e.id), &e.slug))
    }

    /// What can be noticed about the employee's skills and notes without a model (see `health`). A skill file a tidy
    /// left getting long, saying why, is measured each time but flagged again only once it grows by more than half
    /// past the size it was left at.
    pub fn skill_health(&self, employee_id: &str) -> Result<SkillHealth> {
        let mut h = self.measured_health(employee_id)?;
        let decided = self.db().size_decisions(employee_id)?;
        h.findings.retain(|f| !decision_on(f, &decided).is_some_and(|d| self.still_holds(employee_id, d)));
        Ok(h)
    }

    /// The findings a tidy is shown: those of `skill_health`, and each long file an earlier tidy kept as it was, with
    /// the reason it gave, so it is kept for a reason once and not for ever. None of these starts a tidy by itself.
    pub(super) fn findings_for_tidy(&self, employee_id: &str) -> Result<Vec<HealthFinding>> {
        let mut findings = self.measured_health(employee_id)?.findings;
        let decided = self.db().size_decisions(employee_id)?;
        findings.retain_mut(|f| match decision_on(f, &decided) {
            Some(d) if d.outcome == SizeOutcome::Kept => {
                f.detail += &format!(" You already kept it long once, saying: \"{}\" Do not give a reason again: rewrite or cut it now, or propose a split.", d.reason);
                true
            }
            Some(d) => !self.still_holds(employee_id, d),
            None => true,
        });
        Ok(findings)
    }

    /// Whether what a tidy decided about a long file still stands: the file has not grown by more than half since.
    pub(super) fn still_holds(&self, employee_id: &str, d: &SizeDecision) -> bool {
        tidy::file_size(&self.employee_dir(employee_id), &d.skill, &d.file).is_some_and(|n| !tidy::grew_by_half(d.size, n))
    }

    /// Everything the health check finds on the employee's skills and notes, long files a tidy decided about included.
    pub(super) fn measured_health(&self, employee_id: &str) -> Result<SkillHealth> {
        let e = self.employee(employee_id)?;
        let at = now();
        let (edits, checks, (used, counted_since)) = {
            let db = self.db();
            (db.edits_since(&e.id, at - chrono::Duration::hours(24))?, db.checks(&e.id, Some(CheckState::Open))?, db.skill_use(&e.id)?)
        };
        let mut h = health::check(&self.skills_dir(&e.id), &self.employee_dir(&e.id).join("workspace"), &e.slug, &edits, &used, counted_since, at);
        h.findings.extend(health::overdue_checks(&checks, at));
        h.findings.extend(self.old_files(&e.id, at));
        h.findings.sort_by(|a, b| (a.kind, &a.skill, &a.file).cmp(&(b.kind, &b.skill, &b.file)));
        Ok(h)
    }

    /// The employee's old-files finding, measured at most once a minute (see `Inner::old_files`).
    fn old_files(&self, employee_id: &str, at: Ts) -> Option<HealthFinding> {
        if let Some((when, found)) = lock(&self.0.old_files).get(employee_id) {
            if (chrono::Duration::zero()..chrono::Duration::minutes(1)).contains(&(at - *when)) {
                return found.clone();
            }
        }
        let found = health::old_files_finding(&self.employee_dir(employee_id).join("workspace"), at);
        lock(&self.0.old_files).insert(employee_id.to_string(), (at, found.clone()));
        found
    }

    /// The same read-only procedure and reference access for both adapters.
    pub fn read_skill_page(&self, me: &Employee, args: &Value) -> Result<Value> {
        let skill = args["skill"].as_str().unwrap_or("");
        let file = args["file"].as_str().unwrap_or("SKILL.md");
        let path = own_skills::instruction_path(&self.employee_dir(&me.id), skill, file)?;
        let body = fs::read_to_string(path)?;
        let offset = args["offset"].as_u64().unwrap_or(0) as usize;
        if offset >= body.len() || !body.is_char_boundary(offset) {
            return Err(AppError::invalid("Empty skill or invalid offset. Start at 0."));
        }
        // Bound bytes rather than lines: even a single long line must fit.
        let end = body.floor_char_boundary((offset + 6000).min(body.len()));
        let next = (end < body.len()).then_some(end);
        Ok(json!({"skill":skill,"file":file,"version":version(&body),"offset":offset,"next":next,"text":&body[offset..end]}))
    }

    pub fn read_skill_file(&self, employee_id: &str, skill: &str, file: &str) -> Result<String> {
        let e = self.employee(employee_id)?;
        let path = own_skills::recorded_path(&self.employee_dir(&e.id), skill, file)?;
        fs::read_to_string(&path).map_err(|_| AppError::not_found(format!("{skill}/{file} not found")))
    }

    /// Changes one recorded file in a step no other OmegaStar writer of that file comes into: reads what it holds,
    /// asks `change` what it should hold instead (`None` deletes it), writes that and records it, as `run_id`'s when a
    /// run made it. Returns the revision, `None` when the file already held that, and what the file holds now.
    /// Writers of other files go on meanwhile. The write and its revision happen together under the store, as a run's
    /// end reads them; a writer that holds the store and not the file (the guarded files') or a shell may change the
    /// file before then, so it is read again there and `change` asked again when it has.
    fn revise(
        &self,
        employee_id: &str,
        skill: &str,
        file: &str,
        run_id: Option<&str>,
        change: impl Fn(Option<&str>) -> Result<Option<String>>,
    ) -> Result<(Option<SkillRevision>, Option<String>)> {
        let dir = self.employee_dir(employee_id);
        let path = own_skills::recorded_path(&dir, skill, file)?;
        let _file = self.0.skill_files.hold(&path, || self.edit_point(EditPoint::Waiting));
        let read = fs::read_to_string(&path).ok();
        // Read before the store, so it may catch another writer's write half done: a refusal stands only once the
        // read below agrees.
        let early = change(read.as_deref());
        self.edit_point(EditPoint::Editing);
        let db = self.db();
        // The company page and shared references are also written under `company_writing` alone (a keeper's
        // `edit_reference`, a carried card), so take it after the store and before the read the write trusts.
        let _writing = (skill == own_skills::COMPANY).then(|| lock(&self.0.company_writing));
        let now = fs::read_to_string(&path).ok();
        let text = if now == read { early } else { change(now.as_deref()) }?;
        let rev = record(&db, &dir, employee_id, skill, file, text.as_deref(), run_id)?;
        Ok((rev, text))
    }

    /// Your save of a file in the app. `base` is what the file held when you opened it (`None`: no file), so a change
    /// made since (a run's, say) is kept beside yours, and one in the same place as yours refuses the save.
    pub fn save_skill_file(&self, employee_id: &str, skill: &str, file: &str, base: Option<&str>, text: &str) -> Result<Option<SkillRevision>> {
        let e = self.employee(employee_id)?;
        let clash = || AppError::conflict("This file changed while you were editing it, in the same place as your change. Copy your text, press Cancel, then Edit, and redo your change.");
        Ok(self.revise(&e.id, skill, file, None, |now| merge(base, now, Some(text)).ok_or_else(clash))?.0)
    }

    pub fn skill_history(&self, employee_id: &str) -> Result<Vec<SkillRevision>> {
        self.db().revisions(employee_id)
    }

    /// Undoes one revision, keeping any change made to the file since that is not in the same place.
    pub fn revert_revision(&self, revision_id: &str) -> Result<SkillRevision> {
        let (employee_id, rev) = self.db().revision(revision_id)?.ok_or_else(|| AppError::not_found("revision not found"))?;
        let clash = || AppError::conflict("This changed again since then in the same place, so undoing it would lose the newer change. Edit it instead.");
        self.revise(&employee_id, &rev.change.skill, &rev.change.file, None, |now| undone(&rev, now).ok_or_else(clash))?
            .0
            .ok_or_else(|| AppError::conflict("the file already matches that revision"))
    }

    pub fn promote_skill(&self, employee_id: &str, skill: &str) -> Result<SkillInfo> {
        let e = self.employee(employee_id)?;
        let catalog = self.skill_catalog();
        own_skills::promote(&self.skills_dir(&e.id), skill, &catalog::config_dir(), &catalog)
    }

    // ------------------------------------------------------------------ importing and organizing

    /// Catalog skills behind `ids`, with the folder each is copied from. User and synced skills only.
    pub(super) fn resolve_imports(catalog: &[SkillInfo], ids: &[String]) -> Result<Vec<(SkillInfo, PathBuf)>> {
        let config = catalog::config_dir();
        let mut out: Vec<(SkillInfo, PathBuf)> = vec![];
        for id in ids {
            let s = catalog.iter().find(|s| &s.id == id).ok_or_else(|| AppError::not_found(format!("no skill '{id}' in your Claude Code skills")))?;
            if s.source == SkillSource::Plugin {
                return Err(AppError::invalid(format!("'{}' is a plugin and cannot be imported", s.name)));
            }
            let dir = catalog::source_dir(&config, s).ok_or_else(|| AppError::not_found(format!("could not find the folder of '{}'", s.name)))?;
            if !out.iter().any(|(x, _)| x.name == s.name) {
                out.push((s.clone(), dir));
            }
        }
        Ok(out)
    }

    /// Copies the skills into `imports/` and queues the Organize run (or adds them to a queued one).
    pub(super) fn stage_and_organize(&self, e: &Employee, picked: &[(SkillInfo, PathBuf)]) -> Result<Run> {
        let imports = own_skills::imports_dir(&self.employee_dir(&e.id));
        if let Some((s, _)) = picked.iter().find(|(s, _)| imports.join(&s.name).exists()) {
            return Err(AppError::conflict(format!("'{}' is already waiting to be organized", s.name)));
        }
        let mut imported = vec![];
        for (s, dir) in picked {
            own_skills::stage_import(&imports, dir, &s.name)?;
            imported.push(ImportedSkill { id: s.id.clone(), name: s.name.clone() });
        }
        self.enqueue_organize(&e.id, imported)
    }

    fn organize_prompt(imported: &[ImportedSkill]) -> String {
        let names: Vec<String> = imported.iter().map(|i| format!("`{}`", i.name)).collect();
        format!("Organize the {} skills waiting in imports/ into your skill family: {}.", imported.len(), names.join(", "))
    }

    fn enqueue_organize(&self, employee_id: &str, imported: Vec<ImportedSkill>) -> Result<Run> {
        let queued = {
            let db = self.db();
            let mut queued = db.runs_in_state(RunState::Queued)?.into_iter().find(|r| r.employee_id == employee_id && matches!(r.kind, RunKind::Organize { .. }));
            if let Some(r) = queued.as_mut() {
                if let RunKind::Organize { imported: have, .. } = &mut r.kind {
                    for i in &imported {
                        if !have.iter().any(|h| h.name == i.name) {
                            have.push(i.clone());
                        }
                    }
                    r.prompt = Self::organize_prompt(have);
                }
                db.save_run(r)?;
            }
            queued
        };
        if let Some(r) = queued {
            self.sink().run_updated(&r);
            return Ok(r);
        }
        let prompt = Self::organize_prompt(&imported);
        let run = Run::new(employee_id, RunKind::Organize { imported, settled: false }, prompt, now());
        let session = run.id.clone();
        self.enqueue(run, session)
    }

    /// Copies catalog skills into the employee's `imports/`, drops them from the grant, and queues an
    /// Organize run. Your originals are never touched.
    pub fn import_skills(&self, employee_id: &str, ids: &[String]) -> Result<Run> {
        let mut e = self.employee(employee_id)?;
        if ids.is_empty() {
            return Err(AppError::invalid("pick at least one skill to import"));
        }
        let picked = Self::resolve_imports(&self.skill_catalog(), ids)?;
        if e.skills.keys.iter().any(|k| ids.contains(k)) {
            e.skills.keys.retain(|k| !ids.contains(k));
            e = self.update_employee(e)?;
        }
        self.stage_and_organize(&e, &picked)
    }

    pub fn staged_imports(&self, employee_id: &str) -> Result<Vec<StagedImport>> {
        let e = self.employee(employee_id)?;
        Ok(own_skills::staged_imports(&own_skills::imports_dir(&self.employee_dir(&e.id))))
    }

    /// Organizes whatever is still waiting in `imports/`.
    pub fn organize(&self, employee_id: &str) -> Result<Run> {
        let e = self.employee(employee_id)?;
        let staged = self.staged_imports(&e.id)?;
        if staged.is_empty() {
            return Err(AppError::invalid("nothing is waiting to be organized"));
        }
        let catalog = self.skill_catalog();
        let id_of = |name: &str| {
            catalog.iter().find(|c| c.name == name && c.source != SkillSource::Plugin).map(|c| c.id.clone()).unwrap_or_else(|| format!("user:{name}"))
        };
        let imported = staged.into_iter().map(|s| ImportedSkill { id: id_of(&s.name), name: s.name }).collect();
        self.enqueue_organize(&e.id, imported)
    }

    /// Reverts every skill change a run made, back to the state before it, apart from a file whose place the run
    /// changed has changed again since: that one stays as it is and is listed in `kept`, with the files of its skill
    /// changed at the same moment, which it may count on. For an Organize run, the imports it consumed wait in
    /// `imports/` again.
    pub fn revert_run(&self, run_id: &str) -> Result<RunUndone> {
        let run = self.run(run_id)?;
        if !run.state.is_finished() {
            return Err(AppError::conflict("wait for the run to finish before reverting it"));
        }
        let revs: Vec<SkillRevision> = self.db().revisions(&run.employee_id)?.into_iter().filter(|r| r.run_id.as_deref() == Some(run_id)).collect();
        // Newest first, each keeping what changed since in other places; one whose place changed again stays.
        let (mut n, mut kept) = (0, Vec::<SkillFileRef>::new());
        let dir = self.employee_dir(&run.employee_id);
        let moved_on = |r: &SkillRevision| own_skills::recorded_path(&dir, &r.change.skill, &r.change.file).is_ok_and(|p| undone(r, fs::read_to_string(p).ok().as_deref()).is_none());
        let together = revs.chunk_by(|a, b| a.at == b.at && a.change.skill == b.change.skill);
        for (r, stays) in together.flat_map(|rs| { let stays = rs.iter().any(moved_on); rs.iter().map(move |r| (r, stays)) }) {
            let clashed = std::cell::Cell::new(false);
            let (rev, _) = self.revise(&run.employee_id, &r.change.skill, &r.change.file, None, |now| {
                let undo = undone(r, now).filter(|_| !stays);
                clashed.set(undo.is_none());
                Ok(undo.unwrap_or_else(|| now.map(String::from)))
            })?;
            n += u32::from(rev.is_some());
            let file = SkillFileRef { skill: r.change.skill.clone(), file: r.change.file.clone() };
            if clashed.get() && !kept.contains(&file) {
                kept.push(file);
            }
        }
        let skills_dir = self.skills_dir(&run.employee_id);
        // A folder the run created can still hold files no revision tracks (binaries, big files).
        let created: HashSet<&str> =
            revs.iter().filter(|r| r.change.change == ChangeKind::Added && r.change.file == "SKILL.md").map(|r| r.change.skill.as_str()).collect();
        for skill in created {
            let dir = skills_dir.join(skill);
            if dir.is_dir() && !dir.join("SKILL.md").exists() {
                let dest = self.run_dir(run_id).join("reverted").join(skill);
                fs::create_dir_all(dest.parent().unwrap())?;
                fs::rename(&dir, &dest)?;
            }
        }
        if let RunKind::Organize { imported, .. } = &run.kind {
            let names: Vec<String> = imported.iter().map(|i| i.name.clone()).collect();
            let imports = own_skills::imports_dir(&self.employee_dir(&run.employee_id));
            own_skills::restore_imports(&self.run_dir(run_id).join("imports"), &imports, &names, &skills_dir)?;
        }
        self.sink().org_changed();
        Ok(RunUndone { undone: n, kept })
    }

    fn organize_run(&self, run_id: &str) -> Result<(Run, Vec<ImportedSkill>)> {
        let run = self.run(run_id)?;
        let RunKind::Organize { imported, .. } = &run.kind else {
            return Err(AppError::invalid("that run did not import skills"));
        };
        let imported = imported.clone();
        Ok((run, imported))
    }

    /// Your originals behind an Organize run, with what removing each could break.
    pub fn import_originals(&self, run_id: &str) -> Result<Vec<OriginalSkill>> {
        let (run, imported) = self.organize_run(run_id)?;
        let catalog = self.skill_catalog();
        let config = catalog::config_dir();
        let employees = self.db().employees()?;
        let names: HashSet<&str> = imported.iter().map(|i| i.name.as_str()).collect();
        let others: Vec<(String, String)> = catalog
            .iter()
            .filter(|c| c.source == SkillSource::User && !names.contains(c.name.as_str()))
            .filter_map(|c| Some((c.name.clone(), fs::read_to_string(config.join("skills").join(&c.name).join("SKILL.md")).ok()?)))
            .collect();
        Ok(imported
            .iter()
            .map(|i| {
                let found = catalog.iter().find(|c| c.id == i.id);
                let source = found.map(|c| c.source).unwrap_or(if i.id.starts_with("synced:") { SkillSource::Synced } else { SkillSource::User });
                let present = found.and_then(|c| catalog::source_dir(&config, c)).is_some();
                let mut notes: Vec<String> =
                    employees.iter().filter(|x| x.id != run.employee_id && x.skills.keys.contains(&i.id)).map(|x| format!("Also granted to {}", x.name)).collect();
                let callers: Vec<String> = others.iter().filter(|(_, text)| mentions(text, &i.name)).map(|(n, _)| format!("`{n}`")).take(3).collect();
                if !callers.is_empty() {
                    notes.push(format!("Called by {}", callers.join(", ")));
                }
                if source == SkillSource::Synced {
                    notes.push("Synced from claude.ai: remove it there, or it comes back".into());
                }
                OriginalSkill { id: i.id.clone(), name: i.name.clone(), source, present, removable: present && source == SkillSource::User, notes }
            })
            .collect())
    }

    /// Moves the chosen originals from your Claude Code skills to the Recycle Bin, and records that
    /// you answered the offer.
    pub fn remove_originals(&self, run_id: &str, names: &[String]) -> Result<Vec<String>> {
        let offered = self.import_originals(run_id)?;
        let config = catalog::config_dir();
        let mut removed = vec![];
        let mut failed = vec![];
        for o in offered.iter().filter(|o| o.removable && names.contains(&o.name)) {
            match trash::delete(config.join("skills").join(&o.name)) {
                Ok(()) => removed.push(o.name.clone()),
                Err(e) => failed.push(format!("{}: {e}", o.name)),
            }
        }
        self.settle_originals(run_id)?;
        if !failed.is_empty() {
            return Err(AppError::internal(format!("could not remove {}", failed.join("; "))));
        }
        Ok(removed)
    }

    /// Records that you answered the "remove your originals?" offer.
    pub fn settle_originals(&self, run_id: &str) -> Result<Run> {
        let (mut run, _) = self.organize_run(run_id)?;
        if let RunKind::Organize { settled, .. } = &mut run.kind {
            *settled = true;
        }
        self.db().save_run(&run)?;
        self.sink().run_updated(&run);
        Ok(run)
    }

    pub fn move_skill_tool(&self, caller: &Employee, from: &str, to: &str) -> Result<Value> {
        let dir = self.employee_dir(&caller.id);
        let dest = own_skills::move_skill(&own_skills::skills_dir(&dir), &own_skills::imports_dir(&dir), &caller.slug, from, to)?;
        let files: Vec<String> = own_skills::staged_imports(dest.parent().unwrap()).into_iter().find(|s| s.name == to).map(|s| s.files).unwrap_or_default();
        Ok(json!({ "moved": from, "to": to, "files": files, "note": "Frontmatter name set. Update every reference to the old name and old paths." }))
    }

    pub fn retire_skill_tool(&self, caller_run: &str, caller: &Employee, name: &str) -> Result<Value> {
        let dir = self.employee_dir(&caller.id);
        let archive = self.run_dir(caller_run).join("retired");
        own_skills::retire_skill(&own_skills::skills_dir(&dir), &own_skills::imports_dir(&dir), &caller.slug, name, &archive)?;
        Ok(json!({ "retired": name, "note": "Kept in the run's archive; the change is recorded and can be reverted." }))
    }

    /// `edit_skill` for the caller's run: writes one file of the caller's own skills and records it as that run's
    /// change at once. Never `omega-skill-craft`, the company page or what it owns.
    pub fn edit_skill_tool(&self, caller_run: &str, caller: &Employee, args: &Value) -> Result<Value> {
        let text = |k: &str| args.get(k).and_then(Value::as_str);
        let skill = text("skill").unwrap_or("");
        let file = text("file").filter(|f| !f.is_empty()).unwrap_or("SKILL.md");
        let edit = SkillEdit::from_args(args)?;
        self.own_file(caller, skill, file)?;
        let what = format!("{skill}/{file}");
        let (rev, now) = self.revise(&caller.id, skill, file, Some(caller_run), |now| edit.apply(&what, now).map(Some))?;
        let mut out = json!({ "changed": rev.is_some(), "skill": skill, "file": file, "version": now.as_deref().map(version) });
        if let Some(note) = rev.zip(now).and_then(|(r, now)| over_limit(&caller.slug, skill, file, r.before.as_deref().unwrap_or_default(), &now)) {
            out["note"] = note.into();
        }
        Ok(out)
    }

    /// The path of `file` in the caller's own skill `skill`, for a tool that changes it: never `omega-skill-craft`, the
    /// company page, what they own or their notes, nor a link out of their skills.
    pub(super) fn own_file(&self, caller: &Employee, skill: &str, file: &str) -> Result<PathBuf> {
        if own_skills::guarded(skill) || skill == own_skills::NOTES {
            return Err(AppError::invalid(format!("'{skill}' is not one of your skills")));
        }
        if skill == own_skills::CRAFT_NAME {
            return Err(AppError::invalid("omega-skill-craft is managed by OmegaStar"));
        }
        let dir = self.employee_dir(&caller.id);
        let path = own_skills::recorded_path(&dir, skill, file)?;
        let skills = own_skills::skills_dir(&dir);
        if path.ancestors().take_while(|p| *p != skills).any(own_skills::is_link) {
            return Err(AppError::invalid(format!("{skill}/{file} is a link out of your skills")));
        }
        Ok(path)
    }

    /// Files the run changed with `edit_skill` that `changes` does not show, as when OmegaStar put back what a tidy
    /// dropped: each as ending where it began, what it holds now, so `record_changes` records what brought it back.
    pub(super) fn undone_edits(&self, run: &Run, employee_dir: &Path, changes: &[own_skills::FileChange]) -> Vec<own_skills::FileChange> {
        let files = self.db().run_files(&run.employee_id, &run.id, run.started_at.unwrap_or(run.created_at)).unwrap_or_else(|e| {
            log!("run {}: could not read the edits it recorded: {e}", run.id);
            vec![]
        });
        files
            .into_iter()
            .filter(|(skill, _)| !own_skills::guarded(skill))
            .filter(|(skill, file)| !changes.iter().any(|c| c.change.skill == *skill && c.change.file == *file))
            .filter_map(|(skill, file)| {
                let now = fs::read_to_string(own_skills::recorded_path(employee_dir, &skill, &file).ok()?).ok();
                Some(own_skills::FileChange { change: SkillChange { skill, file, change: ChangeKind::Modified }, before: now.clone(), after: now })
            })
            .collect()
    }
}

/// What an edit that made a page longer than it may be (`health::page_limit`) hears, so the lesson is folded in while
/// it is fresh. `None` for a page within its limit, one the edit did not lengthen, and a file that is no page. Pure.
fn over_limit(slug: &str, skill: &str, file: &str, was: &str, now: &str) -> Option<String> {
    let (old, size) = (was.chars().count(), now.chars().count());
    let limit = crate::health::page_limit(slug, skill, file, now).filter(|l| size > *l && size > old)?;
    Some(format!(
        "The edit is saved. The page now holds {size} characters and its limit is {limit}. Before this run ends, take out at least what you added: fold it into the principle or step it belongs to, or move detail only some runs need to a file the step points to."
    ))
}

/// A point in an edit of a skill file where a test can stop it (`Inner::edit_hook`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EditPoint {
    /// The edit knows what it will write and is about to write it.
    Editing,
    /// Another edit of the same file is under way, so this one waits for it.
    Waiting,
}

/// What a test runs at each `EditPoint`, on the editing thread.
#[cfg(test)]
pub(super) type EditHook = Arc<dyn Fn(EditPoint) + Send + Sync>;

impl Office {
    /// Runs the test's hook at `point`, if it set one.
    #[cfg(test)]
    fn edit_point(&self, point: EditPoint) {
        let hook = lock(&self.0.edit_hook).clone();
        if let Some(hook) = hook {
            hook(point);
        }
    }

    /// Does nothing outside tests.
    #[cfg(not(test))]
    fn edit_point(&self, _: EditPoint) {}
}

/// What `edit_skill` or `edit_reference` writes: `new` in place of the one `old` in the file, or the whole file, made
/// from the file at version `base` when the file was there.
pub(super) enum SkillEdit<'a> {
    Replace { old: &'a str, new: &'a str },
    Whole { text: &'a str, base: Option<&'a str> },
}

impl<'a> SkillEdit<'a> {
    /// The edit a tool call's `args` ask for: `old` and `new`, or the whole file as `text` with the `base` it starts
    /// from. Refused when `old` is empty.
    pub(super) fn from_args(args: &'a Value) -> Result<Self> {
        let text = |k: &str| args.get(k).and_then(Value::as_str);
        match (text("old"), text("new"), text("text")) {
            (Some(""), Some(_), None) => Err(AppError::invalid("`old` is empty: send the whole file as `text`")),
            (Some(old), Some(new), None) => Ok(SkillEdit::Replace { old, new }),
            (None, None, Some(whole)) => Ok(SkillEdit::Whole { text: whole, base: text("base") }),
            _ => Err(AppError::invalid("send `old` and `new` to change part of the file, or `text` for the whole file")),
        }
    }

    /// What the file `what` names holds after this edit, from what it holds `now` (`None`: no file), or why the edit
    /// cannot go ahead and what to send instead. Pure.
    pub(super) fn apply(&self, what: &str, now: Option<&str>) -> Result<String> {
        let again = |v: &str| format!("Its version now is \"{v}\": read the file again, carry your change into what it holds, and send that as `text` with `base` \"{v}\". Or send `old` and `new` to change just your part.");
        match (self, now) {
            (SkillEdit::Replace { .. }, None) => Err(AppError::not_found(format!("{what} not found"))),
            (SkillEdit::Replace { old, new }, Some(was)) => match was.matches(old).count() {
                1 => Ok(was.replacen(old, new, 1)),
                0 => Err(AppError::invalid(format!(
                    "`old` is not in {what}. It may have changed since you read it: read the file again and copy `old` exactly from it, or send the whole file as `text`."
                ))),
                n => Err(AppError::invalid(format!("`old` is in {what} {n} times: add the words around it so it is there once"))),
            },
            (SkillEdit::Whole { text, base: None }, None) => Ok(text.to_string()),
            (SkillEdit::Whole { base: Some(_), .. }, None) => Err(AppError::conflict(format!("{what} is not there any more. Send `text` without `base` to add it again."))),
            (SkillEdit::Whole { text, base }, Some(was)) => {
                let v = version(was);
                match base {
                    _ if was == *text => Ok(text.to_string()),
                    Some(base) if *base == v => Ok(text.to_string()),
                    Some(_) => Err(AppError::conflict(format!("{what} changed since you read it, so your `text` would lose that change. {}", again(&v)))),
                    None => Err(AppError::invalid(format!("{what} is already there, so `text` needs `base`, the version of the file your text starts from. {}", again(&v)))),
                }
            }
        }
    }
}

/// Skill files an OmegaStar writer is changing now (`Office::revise`, tidy putting rules back): one writer per file at
/// a time, while writers of other files go on. Taken before the store, never while holding it.
#[derive(Default)]
pub(super) struct FileLocks {
    held: Mutex<HashSet<String>>,
    freed: std::sync::Condvar,
}

/// One file held in `FileLocks`, until dropped.
pub(super) struct FileLock<'a> {
    locks: &'a FileLocks,
    key: String,
}

impl FileLocks {
    /// Holds the file at `path` until the returned lock is dropped, waiting while another writer holds it, and calling
    /// `waiting` first when it must. Paths that differ only in case or slashes are one file.
    pub(super) fn hold(&self, path: &Path, waiting: impl FnOnce()) -> FileLock<'_> {
        let key = path.to_string_lossy().replace('\\', "/").to_lowercase();
        let mut waiting = Some(waiting);
        let mut held = lock(&self.held);
        while !held.insert(key.clone()) {
            if let Some(waiting) = waiting.take() {
                drop(held);
                waiting();
                held = lock(&self.held);
                continue;
            }
            held = self.freed.wait(held).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        FileLock { locks: self, key }
    }
}

impl Drop for FileLock<'_> {
    fn drop(&mut self) {
        lock(&self.locks.held).remove(&self.key);
        self.locks.freed.notify_all();
    }
}

/// What a file holding `now` holds with revision `r` undone: the text from before it, with whatever changed since
/// kept (`merge`). `None` when something changed since in the same place. Pure.
fn undone(r: &SkillRevision, now: Option<&str>) -> Option<Option<String>> {
    merge(r.after.as_deref(), now, r.before.as_deref())
}

/// The text with both `ours` and `theirs` changes from `base` (`None` is no file), or `None` when they are in the
/// same word or touch, where keeping one could undo or garble the other. Each side's change is the stretch from its
/// first to its last difference from `base`. Pure.
pub(super) fn merge(base: Option<&str>, ours: Option<&str>, theirs: Option<&str>) -> Option<Option<String>> {
    if ours == base || ours == theirs {
        return Some(theirs.map(String::from));
    }
    if theirs == base {
        return Some(ours.map(String::from));
    }
    let (base, ours, theirs) = (base?, ours?, theirs?);
    let (a, b) = (changed(base, ours), changed(base, theirs));
    let (first, second) = if a.0 <= b.0 { (a, b) } else { (b, a) };
    let between = base.get(first.1..second.0)?;
    between.contains(char::is_whitespace).then(|| Some([&base[..first.0], first.2, between, second.2, &base[second.1..]].concat()))
}

/// Where `other` differs from `base`: the byte range of `base` it replaces, cut between characters, and what `other`
/// has there instead. Pure.
fn changed<'a>(base: &str, other: &'a str) -> (usize, usize, &'a str) {
    let pre: usize = base.chars().zip(other.chars()).take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).sum();
    let (b, o) = (&base[pre..], &other[pre..]);
    let suf: usize = b.chars().rev().zip(o.chars().rev()).take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).sum();
    (pre, base.len() - suf, &other[pre..other.len() - suf])
}

/// `text` names the skill `name` as a whole word (not as part of a longer skill name).
fn mentions(text: &str, name: &str) -> bool {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    text.match_indices(name).any(|(i, _)| {
        let before = text[..i].chars().next_back();
        let after = text[i + name.len()..].chars().next();
        !before.is_some_and(word) && !after.is_some_and(word)
    })
}

/// Include scoped subagent write evidence in file checks only. It must never
/// become a parent tool call or be replayed as a decision after a crash.
fn file_calls(transcript: &str) -> Vec<(String, Value)> {
    let mut calls = harness::own_calls(transcript);
    for v in transcript.lines().filter(|l| l.contains("\"codex_writes\"") || l.contains("\"writes\"")).filter_map(|l| serde_json::from_str::<Value>(l).ok()) {
        let writes = if v["omega_frame"] == "task" { &v["writes"] } else { &v["codex_writes"] };
        for b in writes.as_array().into_iter().flatten() {
            if let Some(name) = b["name"].as_str() {
                calls.push((name.into(), b["input"].clone()));
            }
        }
    }
    calls
}

/// The run's file calls wrote the file at `path`: a Write, Edit or MultiEdit of exactly that file (a
/// relative path is taken from `employee_dir`). What a shell command says is never enough, since it can name or quote
/// a skill while it writes something else. Calls that came back as errors do not count. Pure.
pub(super) fn made_change(transcript: &str, path: &Path, employee_dir: &Path) -> bool {
    edits_file(&file_calls(transcript), path, employee_dir)
}

/// What one attempt of a run did to files by its own calls (`file_calls`), for telling whose a change to a guarded
/// file is.
pub(super) struct FileCalls {
    calls: Vec<(String, Value)>,
    employee_dir: PathBuf,
    /// The names of the shared references on disk.
    references: Vec<String>,
}

impl FileCalls {
    pub(super) fn of(transcript: &str, employee_dir: &Path) -> Self {
        let references = employee_dir.parent().map(own_skills::reference_names).unwrap_or_default();
        Self { calls: file_calls(transcript), employee_dir: employee_dir.to_path_buf(), references }
    }

    /// The calls may have written the file at `path`: as `made_change`, or in a way that hides its lines (`hides`).
    pub(super) fn may_have_written(&self, path: &Path) -> bool {
        self.hides(path) || edits_file(&self.calls, path, &self.employee_dir)
    }

    /// The calls may have changed lines of the file at `path` that they do not show (`show`): a shell command naming it
    /// that may write (`shell::only_reads`), a script they wrote that names it and then ran, a Write of the whole file,
    /// which leaves out the lines it drops, or an edit with no words at an end of its old or new text, or with a line
    /// break after only one of them, since it may change the text beside it too, or one whose texts are not given, as
    /// Codex's are not.
    pub(super) fn hides(&self, path: &Path) -> bool {
        let target = lexical(path);
        let ran = |script: &Path| script.file_name().and_then(|n| n.to_str()).is_some_and(|n| self.writing_commands().any(|c| c.contains(n)));
        let reaches_past = |edit: &Value| {
            let [Some(old), Some(new)] = [&edit["old_string"], &edit["new_string"]].map(Value::as_str) else { return true };
            let ends = [old.lines().next(), old.lines().last(), new.lines().next(), new.lines().last()];
            old.ends_with('\n') != new.ends_with('\n') || ends.iter().any(|l| l.is_none_or(|l| words(l).is_empty()))
        };
        self.writing_commands().any(|c| self.names(c, path))
            || self.calls.iter().any(|(tool, input)| {
                let Some(file) = input["file_path"].as_str().map(|f| lexical(&self.employee_dir.join(f))) else { return false };
                match tool.as_str() {
                    "Write" => file == target || (input["content"].as_str().is_some_and(|text| self.names(text, path)) && ran(&file)),
                    "Edit" | "MultiEdit" => file == target && input["edits"].as_array().map_or_else(|| reaches_past(input), |edits| edits.iter().any(reaches_past)),
                    _ => false,
                }
            })
    }

    /// `text`, a command or a script, names the file at `path`: by its name when it is the employee's own, and else from
    /// the employee's folder, from the employees' folder or in full. Naming the folder that holds it counts too, since a
    /// command may remove it or change all in it, unless it is only to reach another file there (`cd ../references`,
    /// then that file's name). Case is set aside, as a Mac's disk does.
    fn names(&self, text: &str, path: &Path) -> bool {
        let low = |s: &str| s.to_ascii_lowercase();
        let (text, name) = (low(text), low(path.file_name().and_then(|n| n.to_str()).unwrap_or_default()));
        let shared = self.employee_dir.parent().filter(|_| path.parent() != Some(&self.employee_dir));
        let Some((all, top)) = shared.and_then(|all| Some((low(&all.to_string_lossy()), low(path.strip_prefix(all).ok()?.iter().next()?.to_str()?)))) else {
            return text.contains(&name);
        };
        let from_there = text.contains("cd ..") || text.match_indices(&all).any(|(i, _)| !text[i + all.len()..].starts_with('/'));
        let (in_all, in_top) = (format!("{all}/"), format!("{top}/"));
        let by_itself = |before: &str| !before.ends_with(&in_top) && !before.ends_with(|c: char| c.is_alphanumeric() || "-_".contains(c));
        let another = self.references.iter().map(|r| low(r)).any(|r| r != name && text.match_indices(&r).any(|(i, _)| by_itself(&text[..i])));
        text.match_indices(&top).any(|(i, _)| {
            let (before, after) = (&text[..i], &text[i + top.len()..]);
            let inside = after.strip_prefix('/').unwrap_or_default();
            let inside = inside[..inside.find(|c: char| c.is_whitespace() || "'\"`;|&()<>".contains(c)).unwrap_or(inside.len())].trim_start_matches(['.', '/']);
            let reaches = top == name || inside == name || inside.contains(['*', '?', '[', '{', '$']) || (inside.is_empty() && (text.contains(&name) || !another));
            reaches && (from_there || before.ends_with("../") || before.ends_with(&in_all))
        })
    }

    /// The calls hold the words of `line`: in a shell command that may write, in a file they wrote (which may be a
    /// script), or in what an edit of the file at `path` took out or put in. Marks and spacing are set aside, since a
    /// command quotes a line in its own way. `since` is what the file lost and gained while the run was at work
    /// (`guarded::changes`).
    pub(super) fn show(&self, path: &Path, line: &str, since: &[HashSet<String>; 2]) -> bool {
        let said = words(line);
        if said.is_empty() {
            return false;
        }
        let target = lexical(path);
        let edited = |edit: &Value| {
            let [old, new] = ["old_string", "new_string"].map(|k| edit[k].as_str().map_or(vec![], |text| text.split('\n').map(|l| l.trim_end_matches('\r')).collect::<Vec<_>>()));
            let quoted = super::guarded::matched(&old, &new);
            let taken_out = old.iter().enumerate().filter(|(i, _)| quoted.iter().all(|(o, _)| o != i));
            let put_in = new.iter().enumerate().filter(|(i, _)| quoted.iter().all(|(_, n)| n != i));
            // A line it only quotes is as it was, unless it is at an end of one text and not of the other: it may be part
            // of a line, which the edit then split in two or ran together with the next.
            let ends = |at: usize, text: &[&str]| [at == 0, at + 1 == text.len()];
            let part = quoted.iter().filter(|(o, n)| {
                ends(*o, &old).into_iter().zip(ends(*n, &new)).any(|(was, is)| {
                    let (short, long) = (&since[usize::from(was)], &since[usize::from(is)]);
                    was != is && short.iter().any(|s| s.contains(old[*o]) && long.iter().any(|l| l != s && l.contains(s)))
                })
            });
            taken_out.chain(put_in).map(|(_, l)| *l).chain(part.map(|(o, _)| old[*o])).map(words).any(|l| !l.is_empty() && (l.contains(&said) || said.contains(&l)))
        };
        self.writing_commands().any(|c| words(c).contains(&said))
            || self.calls.iter().any(|(tool, input)| match tool.as_str() {
                "Write" => input["content"].as_str().is_some_and(|t| words(t).contains(&said)),
                "Edit" | "MultiEdit" if input["file_path"].as_str().is_some_and(|f| lexical(&self.employee_dir.join(f)) == target) => {
                    edited(input) || input["edits"].as_array().into_iter().flatten().any(edited)
                }
                _ => false,
            })
    }

    /// A shell command among the calls names the file at `path` and removes or moves files.
    pub(super) fn removes(&self, path: &Path) -> bool {
        self.writing_commands().any(|c| super::shell::removes(c) && self.names(c, path))
    }

    fn writing_commands(&self) -> impl Iterator<Item = &str> {
        self.calls.iter().filter(|(tool, _)| tool == "Bash").filter_map(|(_, input)| input["command"].as_str()).filter(|c| !super::shell::only_reads(c))
    }
}

/// The letters and digits of `text`, by which two spellings of a line are told to be the same. Pure.
pub(super) fn words(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).collect()
}

/// One of `calls` is a Write, Edit or MultiEdit of the file at `path`.
fn edits_file(calls: &[(String, Value)], path: &Path, employee_dir: &Path) -> bool {
    let target = lexical(path);
    calls.iter().any(|(tool, input)| matches!(tool.as_str(), "Write" | "Edit" | "MultiEdit") && input["file_path"].as_str().is_some_and(|f| lexical(&employee_dir.join(f)) == target))
}

/// `p` with `.` and `..` resolved without touching the disk.
fn lexical(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}

/// Writes `text` to a recorded file (`None` deletes it) and records the change, as `run_id`'s when a run made it.
/// `None` when the file already holds it.
pub(super) fn record(db: &Store, employee_dir: &Path, employee_id: &str, skill: &str, file: &str, text: Option<&str>, run_id: Option<&str>) -> Result<Option<SkillRevision>> {
    if skill == own_skills::CRAFT_NAME {
        return Err(AppError::invalid("omega-skill-craft is managed by OmegaStar"));
    }
    let path = own_skills::recorded_path(employee_dir, skill, file)?;
    let Some(fc) = own_skills::file_change(skill, &file.replace('\\', "/"), fs::read_to_string(&path).ok(), text.map(String::from)) else {
        return Ok(None);
    };
    own_skills::write_recorded(&path, skill, text)?;
    let rev = own_skills::revision(fc, run_id.map(String::from), now());
    db.insert_revision(employee_id, &rev)?;
    Ok(Some(rev))
}

/// A short name for one exact text of a file, the same on every run and computer: what `edit_skill` answers as
/// `version` and takes back as `base`. FNV-1a over the text's bytes. Pure.
pub(super) fn version(text: &str) -> String {
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    format!("{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::office::fixtures::{employee, held_office, office, Office0};
    use crate::office::runs::{record_changes, Seen};

    #[tokio::test]
    async fn undo_keeps_a_newer_change_to_the_company_page() {
        let o = office();
        let office = held_office(&o).await;
        let (ada, notes) = with_notes(&office, &o, "Ada", "# Notes\n");
        let run = finished_run(&o, &ada);
        let employee_dir = office.employee_dir(&ada.id);
        let page = own_skills::recorded_path(&employee_dir, own_skills::COMPANY, own_skills::COMPANY_FILE).unwrap();
        fs::write(&page, "# Company page\n").unwrap();

        // A run changes a skill and the page, then the page changes again in a later conversation.
        let (newer, run_line) = ("# Company page\n\n- Run line.\n- Newer line.\n", "# Company page\n\n- Run line.\n");
        for (skill, file, after) in [("notes", "SKILL.md", "# Notes\n\nA new step.\n"), (own_skills::COMPANY, own_skills::COMPANY_FILE, run_line)] {
            record(&o.db, &employee_dir, &ada.id, skill, file, Some(after), Some(&run.id)).unwrap();
        }
        record(&o.db, &employee_dir, &ada.id, own_skills::COMPANY, own_skills::COMPANY_FILE, Some(newer), None).unwrap();

        let undone = office.revert_run(&run.id).unwrap();
        assert_eq!(undone.undone, 1, "only the skill file is put back");
        assert_eq!(undone.kept, vec![SkillFileRef { skill: own_skills::COMPANY.into(), file: own_skills::COMPANY_FILE.into() }], "the page is reported as left");
        assert_eq!(fs::read_to_string(notes.join("SKILL.md")).unwrap(), "# Notes\n");
        assert_eq!(fs::read_to_string(&page).unwrap(), newer);
        let page_rev = o.db.revisions(&ada.id).unwrap().into_iter().find(|r| r.run_id.as_deref() == Some(run.id.as_str()) && r.change.skill == own_skills::COMPANY).unwrap();
        assert!(office.revert_revision(&page_rev.id).is_err(), "revert_revision refuses it too");
        assert_eq!(fs::read_to_string(&page).unwrap(), newer);
    }

    /// `name`, saved in `o`'s store, with a `notes` skill whose SKILL.md holds `text`; and that skill's folder.
    fn with_notes(office: &Office, o: &Office0, name: &str, text: &str) -> (Employee, PathBuf) {
        let e = employee(&o.db, name, None);
        let notes = own_skills::skills_dir(&office.employee_dir(&e.id)).join("notes");
        fs::create_dir_all(&notes).unwrap();
        fs::write(notes.join("SKILL.md"), text).unwrap();
        (e, notes)
    }

    #[tokio::test]
    async fn edit_skill_writes_the_file_and_records_it_as_the_callers_run() {
        let o = office();
        let office = held_office(&o).await;
        let was = "# Notes\n\n- Order the café menu → Fridays.\n";
        let (ada, notes) = with_notes(&office, &o, "Ada", was);
        let edit = |args: Value| office.edit_skill_tool("run-1", &ada, &args);
        let revisions = || o.db.revisions(&ada.id).unwrap();

        let out = edit(json!({ "skill": "notes", "old": "→ Fridays", "new": "→ Mondays ✓" })).unwrap();
        let now = "# Notes\n\n- Order the café menu → Mondays ✓.\n";
        assert_eq!(out, json!({ "changed": true, "skill": "notes", "file": "SKILL.md", "version": version(now) }));
        assert_eq!(fs::read_to_string(notes.join("SKILL.md")).unwrap(), now);
        let r = &revisions()[0];
        assert_eq!((r.run_id.as_deref(), r.change.skill.as_str(), r.change.file.as_str(), r.change.change), (Some("run-1"), "notes", "SKILL.md", ChangeKind::Modified));
        assert_eq!((r.before.as_deref(), r.after.as_deref()), (Some(was), Some(now)));

        let out = edit(json!({ "skill": "notes", "file": "references/menu.md", "text": "Café list\n" })).unwrap();
        assert_eq!(out["changed"], true);
        assert_eq!(fs::read_to_string(notes.join("references/menu.md")).unwrap(), "Café list\n");
        let r = &revisions()[0];
        assert_eq!((r.run_id.as_deref(), r.change.file.as_str(), r.change.change, r.before.as_deref()), (Some("run-1"), "references/menu.md", ChangeKind::Added, None));

        edit(json!({ "skill": "notes", "file": "", "text": "# Notes\n", "base": version(now) })).unwrap();
        assert_eq!(fs::read_to_string(notes.join("SKILL.md")).unwrap(), "# Notes\n", "an empty file is SKILL.md");
        assert_eq!(edit(json!({ "skill": "notes", "text": "# Notes\n" })).unwrap()["changed"], false);
        assert_eq!(revisions().len(), 3, "writing what the file holds records nothing");
    }

    /// The revisions of `id`'s `notes/SKILL.md`, oldest first, as (run, before, after), checking each starts where the
    /// one before it ended.
    fn notes_history(o: &Office0, id: &str) -> Vec<(Option<String>, Option<String>, Option<String>)> {
        let history: Vec<_> =
            o.db.revisions(id).unwrap().into_iter().rev().filter(|r| r.change.skill == "notes" && r.change.file == "SKILL.md").map(|r| (r.run_id, r.before, r.after)).collect();
        for pair in history.windows(2) {
            assert_eq!(pair[1].1, pair[0].2, "each revision starts where the one before it ended");
        }
        history
    }

    /// One history row: `run`'s change of the file from `before` to `after`.
    fn row(run: Option<&str>, before: &str, after: &str) -> (Option<String>, Option<String>, Option<String>) {
        (run.map(String::from), Some(before.into()), Some(after.into()))
    }

    /// What a run saw change in `notes/SKILL.md` from `before` to `after`, as its own or not.
    fn seen(before: &str, after: &str, own: bool) -> Vec<Seen> {
        vec![Seen { change: own_skills::file_change("notes", "SKILL.md", Some(before.into()), Some(after.into())).unwrap(), wrote: false, own }]
    }

    /// A run of `e`'s that started a minute ago, saved as finished so it can be undone.
    fn finished_run(o: &Office0, e: &Employee) -> Run {
        let mut run = Run::new(&e.id, crate::fixtures::task("Talk"), "Talk.".into(), now() - chrono::Duration::minutes(1));
        run.state = RunState::Succeeded;
        o.db.insert_run(&run, &run.id).unwrap();
        o.db.save_run(&run).unwrap();
        run
    }

    /// Ada's run working alone changes one line with a shell command and another with `edit_skill`; returns the run,
    /// her `notes` folder, and the file before, between and after.
    fn shell_then_edit_skill(o: &Office0, office: &Office) -> (Run, PathBuf, [String; 3]) {
        let was = "# Notes\n\n- Café → Fridays.\n- Bakery → Tuesdays.\n".to_string();
        let (ada, notes) = with_notes(office, o, "Ada", &was);
        let run = finished_run(o, &ada);
        let shell = was.replace("Fridays", "Mondays ✓");
        fs::write(notes.join("SKILL.md"), &shell).unwrap();
        office.edit_skill_tool(&run.id, &ada, &json!({ "skill": "notes", "old": "Tuesdays", "new": "Thursdays 🍰" })).unwrap();
        let end = fs::read_to_string(notes.join("SKILL.md")).unwrap();
        o.db.tx(|| record_changes(&o.db, &office.employee_dir(&ada.id), &ada.id, &run.id, run.created_at, seen(&was, &end, true))).unwrap();
        (run, notes, [was, shell, end])
    }

    #[tokio::test]
    async fn a_shell_edit_before_edit_skill_in_a_run_working_alone_stays_in_history() {
        let o = office();
        let office = held_office(&o).await;
        let (run, _, [was, shell, end]) = shell_then_edit_skill(&o, &office);
        let id = Some(run.id.as_str());
        assert_eq!(notes_history(&o, &run.employee_id), vec![row(id, &was, &shell), row(id, &shell, &end)]);
    }

    #[tokio::test]
    async fn undo_of_a_run_that_edited_by_shell_and_edit_skill_puts_the_file_back_to_before_it() {
        let o = office();
        let office = held_office(&o).await;
        let (run, notes, [was, ..]) = shell_then_edit_skill(&o, &office);
        assert_eq!(office.revert_run(&run.id).unwrap(), RunUndone { undone: 2, kept: vec![] });
        assert_eq!(fs::read_to_string(notes.join("SKILL.md")).unwrap(), was);
        assert_eq!(notes_history(&o, &run.employee_id).len(), 4);
    }

    #[tokio::test]
    async fn a_shell_edit_then_your_save_then_edit_skill_are_each_recorded_once() {
        let o = office();
        let office = held_office(&o).await;
        let was = "# Notes\n\n- Order cake.\n";
        let (ada, notes) = with_notes(&office, &o, "Ada", was);
        let run = finished_run(&o, &ada);
        fs::write(notes.join("SKILL.md"), "# Notes\n\n- Order cake.\n- Order bread.\n").unwrap();
        office.save_skill_file(&ada.id, "notes", "SKILL.md", Some("# Notes\n\n- Order cake.\n- Order bread.\n"), "# Notes\n\n- Order cake on Fridays.\n- Order bread.\n").unwrap();
        office.edit_skill_tool(&run.id, &ada, &json!({ "skill": "notes", "old": "bread", "new": "rolls" })).unwrap();
        let end = "# Notes\n\n- Order cake on Fridays.\n- Order rolls.\n";
        o.db.tx(|| record_changes(&o.db, &office.employee_dir(&ada.id), &ada.id, &run.id, run.created_at, seen(was, end, true))).unwrap();
        let id = Some(run.id.as_str());
        assert_eq!(
            notes_history(&o, &ada.id),
            vec![
                row(id, was, "# Notes\n\n- Order cake.\n- Order bread.\n"),
                row(None, "# Notes\n\n- Order cake.\n- Order bread.\n", "# Notes\n\n- Order cake on Fridays.\n- Order bread.\n"),
                row(id, "# Notes\n\n- Order cake on Fridays.\n- Order bread.\n", end),
            ]
        );
    }

    #[tokio::test]
    async fn two_runs_side_by_side_one_editing_by_shell_and_one_with_edit_skill_keep_both_edits() {
        let o = office();
        let office = held_office(&o).await;
        for (name, shell_ends_first) in [("Ada", true), ("Bo", false)] {
            let was = "# Notes\n\n- Order cake.\n- Order bread.\n";
            let (e, notes) = with_notes(&office, &o, name, was);
            let since = now() - chrono::Duration::minutes(1);
            let shell = "# Notes\n\n- Order cake on Fridays.\n- Order bread.\n";
            fs::write(notes.join("SKILL.md"), shell).unwrap();
            office.edit_skill_tool("tool-run", &e, &json!({ "skill": "notes", "old": "bread", "new": "rolls" })).unwrap();
            let end = "# Notes\n\n- Order cake on Fridays.\n- Order rolls.\n";
            let order = if shell_ends_first { ["shell-run", "tool-run"] } else { ["tool-run", "shell-run"] };
            for run in order {
                o.db.tx(|| record_changes(&o.db, &office.employee_dir(&e.id), &e.id, run, since, seen(was, end, false))).unwrap();
            }
            assert_eq!(notes_history(&o, &e.id), vec![row(None, was, shell), row(Some("tool-run"), shell, end)], "{name}");
        }
    }

    #[tokio::test]
    async fn an_edit_put_back_after_edit_skill_is_one_more_change_at_run_end() {
        let o = office();
        let office = held_office(&o).await;
        let was = "# Notes\n\n- Café → Fridays.\n";
        let (ada, notes) = with_notes(&office, &o, "Ada", was);
        let run = Run::new(&ada.id, crate::fixtures::task("Tidy"), "Tidy up.".into(), now() - chrono::Duration::seconds(1));
        let dir = office.employee_dir(&ada.id);
        office.edit_skill_tool(&run.id, &ada, &json!({ "skill": "notes", "old": "- Café → Fridays.\n", "new": "" })).unwrap();
        fs::write(notes.join("SKILL.md"), was).unwrap();
        let undone = office.undone_edits(&run, &dir, &[]);
        assert_eq!((undone.len(), undone[0].before.as_deref(), undone[0].after.as_deref()), (1, Some(was), Some(was)));
        assert!(office.undone_edits(&run, &dir, &undone).is_empty(), "only files the snapshots show unchanged");
        let other = Run::new(&ada.id, crate::fixtures::task("Other"), "Other.".into(), now() - chrono::Duration::seconds(1));
        assert!(office.undone_edits(&other, &dir, &[]).is_empty(), "only the run's own edits");

        let seen = undone.into_iter().map(|change| Seen { change, wrote: false, own: true }).collect();
        o.db.tx(|| record_changes(&o.db, &office.employee_dir(&ada.id), &ada.id, &run.id, run.created_at, seen)).unwrap();
        let id = Some(run.id.as_str());
        assert_eq!(notes_history(&o, &ada.id), vec![row(id, was, "# Notes\n\n"), row(id, "# Notes\n\n", was)]);
    }

    #[test]
    fn an_edit_that_makes_a_page_too_long_hears_so_at_once() {
        let (short, long) = ("é".repeat(5_990), "é".repeat(6_010));
        let note = over_limit("ada", "ada-billing", "SKILL.md", &short, &long).unwrap();
        assert!(note.contains("now holds 6010 characters and its limit is 6000") && note.contains("take out at least what you added"), "{note}");
        assert!(over_limit("ada", "ada-billing", "SKILL.md", &long, &short).is_none() && over_limit("ada", "ada-billing", "SKILL.md", &format!("{long}é"), &long).is_none(), "one that makes it shorter does not");
        assert!(over_limit("ada", "ada-billing", "examples.md", &short, &long).is_none(), "nor one of a file only some runs open");
        assert!(over_limit("ada", "ada", "SKILL.md", &short[..8_000], &short).is_some_and(|n| n.contains("limit is 4000")), "the role skill holds less");
    }

    #[tokio::test]
    async fn edit_skill_changes_nothing_unless_old_is_in_the_file_once() {
        let o = office();
        let office = held_office(&o).await;
        let was = "# Notes\n\n- Café → Fridays.\n- Café → Mondays.\n";
        let (ada, notes) = with_notes(&office, &o, "Ada", was);
        let refused = |args: Value| office.edit_skill_tool("run-1", &ada, &args).unwrap_err().message;

        assert!(refused(json!({ "skill": "notes", "old": "Café → Sundays", "new": "x" })).contains("is not in notes/SKILL.md"));
        assert!(refused(json!({ "skill": "notes", "old": "Café →", "new": "x" })).contains("is in notes/SKILL.md 2 times"));
        assert!(refused(json!({ "skill": "notes", "old": "", "new": "x" })).contains("`old` is empty"));
        assert!(refused(json!({ "skill": "notes", "old": "Café", "new": "x", "text": "x" })).contains("or `text` for the whole file"));
        assert!(refused(json!({ "skill": "notes", "old": "Café" })).contains("or `text` for the whole file"));
        assert!(refused(json!({ "skill": "notes" })).contains("or `text` for the whole file"));
        assert!(refused(json!({ "skill": "notes", "file": "gone.md", "old": "a", "new": "b" })).contains("notes/gone.md not found"));
        assert_eq!(fs::read_to_string(notes.join("SKILL.md")).unwrap(), was);
        assert!(o.db.revisions(&ada.id).unwrap().is_empty());
    }

    #[tokio::test]
    async fn edit_skill_never_leaves_the_callers_own_skills() {
        let o = office();
        let office = held_office(&o).await;
        let (ada, notes) = with_notes(&office, &o, "Ada", "# Notes\n");
        let (bo, theirs) = with_notes(&office, &o, "Bo", "# Bo's notes\n");
        let ada_dir = office.employee_dir(&ada.id);
        fs::write(ada_dir.join(own_skills::OWN_FILE), "# What Ada owns\n").unwrap();
        fs::create_dir_all(ada_dir.join("workspace")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&theirs, own_skills::skills_dir(&ada_dir).join("shared")).unwrap();
        let refused = |skill: &str, file: &str| office.edit_skill_tool("run-1", &ada, &json!({ "skill": skill, "file": file, "text": "taken" })).is_err();

        let bo_skill = format!("../{}/skills/notes", bo.id);
        assert!(refused(&bo_skill, "SKILL.md"), "another employee's folder");
        assert!(refused("notes", &format!("../../../{}/skills/notes/SKILL.md", bo.id)));
        assert!(refused("notes", "../SKILL.md"));
        assert!(refused("notes", "/etc/hosts"));
        assert!(refused("/etc", "hosts"));
        assert!(refused("", "SKILL.md"));
        assert!(refused(own_skills::CRAFT_NAME, "SKILL.md"));
        assert!(refused(own_skills::COMPANY, own_skills::COMPANY_FILE));
        assert!(refused(own_skills::OWN, own_skills::OWN_FILE));
        assert!(refused(own_skills::NOTES, "notes.md"));
        #[cfg(unix)]
        assert!(refused("shared", "SKILL.md"), "a link to another employee's skill");

        assert_eq!(fs::read_to_string(theirs.join("SKILL.md")).unwrap(), "# Bo's notes\n");
        assert_eq!(fs::read_to_string(notes.join("SKILL.md")).unwrap(), "# Notes\n");
        assert_eq!(fs::read_to_string(ada_dir.join(own_skills::OWN_FILE)).unwrap(), "# What Ada owns\n");
        assert!(!ada_dir.join("workspace/notes.md").exists());
        assert!(!own_skills::skills_dir(&ada_dir).join(own_skills::CRAFT_NAME).join("SKILL.md").exists());
        assert!(o.db.revisions(&ada.id).unwrap().is_empty() && o.db.revisions(&bo.id).unwrap().is_empty());
    }

    fn call(id: &str, tool: &str, input: Value) -> String {
        json!({ "type": "assistant", "message": { "content": [{ "type": "tool_use", "id": id, "name": tool, "input": input }] } }).to_string()
    }

    fn result(id: &str, error: bool) -> String {
        json!({ "type": "user", "message": { "content": [{ "type": "tool_result", "tool_use_id": id, "is_error": error, "content": "done" }] } }).to_string()
    }

    #[test]
    fn made_change_reads_the_runs_own_edits_of_the_file() {
        let employee_dir = Path::new("/office/employees/e1");
        let page = Path::new("/office/employees/CLAUDE.md");
        let own = Path::new("/office/employees/e1/what-you-own.md");
        let wrote = |lines: &[String], path: &Path| made_change(&lines.join("\n"), path, employee_dir);

        let write = [call("t1", "Write", json!({ "file_path": "/office/employees/CLAUDE.md", "content": "x" })), result("t1", false)];
        assert!(wrote(&write, page));
        assert!(!wrote(&write, own));
        let edit = [call("t1", "Edit", json!({ "file_path": "../CLAUDE.md", "old_string": "a", "new_string": "b" })), result("t1", false)];
        assert!(wrote(&edit, page), "a relative path is taken from the employee's folder");
        let bash = [call("t1", "Bash", json!({ "command": "cat >> ../CLAUDE.md <<'EOF'\n- A line.\nEOF" })), result("t1", false)];
        assert!(!wrote(&bash, page), "a shell command is never enough");
        assert!(FileCalls::of(&bash.join("\n"), employee_dir).may_have_written(page), "though a guarded file counts it");
        let reference = Path::new("/office/employees/references/forums.md");
        for command in ["sed -i '' 's/a/b/' ../references/forums.md", "rm -rf ../references", "cd ../references && echo x >> forums.md"] {
            let shell = [call("t1", "Bash", json!({ "command": command })), result("t1", false)];
            assert!(FileCalls::of(&shell.join("\n"), employee_dir).may_have_written(reference), "a shared reference is named by its folder: {command}");
        }
        assert!(!FileCalls::of(&bash.join("\n"), employee_dir).may_have_written(reference), "a command on the page names no reference");
        let multi = [call("t1", "MultiEdit", json!({ "file_path": "what-you-own.md", "edits": [] })), result("t1", false)];
        assert!(wrote(&multi, own));

        let failed = [call("t1", "Write", json!({ "file_path": "/office/employees/CLAUDE.md", "content": "x" })), result("t1", true)];
        assert!(!wrote(&failed, page), "a write that errored changed nothing");
        let handbook = [
            call("t1", "Edit", json!({ "file_path": "CLAUDE.md", "old_string": "a", "new_string": "b" })),
            result("t1", false),
            call("t2", "Edit", json!({ "file_path": "/office/employees/e1/CLAUDE.md", "old_string": "a", "new_string": "b" })),
            result("t2", false),
        ];
        assert!(!wrote(&handbook, page), "the employee's own CLAUDE.md is not the company page");
    }

    #[test]
    fn a_run_beside_the_one_that_edited_a_skill_did_not_make_the_change_by_quoting_it() {
        let employee_dir = Path::new("/office/employees/e1");
        let skill = Path::new("/office/employees/e1/skills/notes/SKILL.md");
        let line = "- Send the weekly summary to the team once the numbers are in.";
        let made = |tool: &str, input: Value| made_change(&[call("t1", tool, input), result("t1", false)].join("\n"), skill, employee_dir);

        assert!(made("Edit", json!({ "file_path": "skills/notes/SKILL.md", "old_string": "# Notes\n", "new_string": format!("# Notes\n{line}\n") })));
        let writes_another_file = "cd /office/employees/e1/skills/notes/references && python3 -c \"open('guide.md', 'w').write('x')\" && grep -n summary guide.md ../SKILL.md";
        assert!(!made("Bash", json!({ "command": writes_another_file })), "it wrote another file and only read the skill");
        let quotes = format!("grep -n '{line}' /office/employees/e1/skills/notes/SKILL.md > workspace/found.txt");
        assert!(!made("Bash", json!({ "command": quotes })), "it copied the new line out of the skill");
    }

    #[test]
    fn a_shell_read_of_a_guarded_file_is_no_write() {
        let employee_dir = Path::new("/office/employees/e1");
        let page = Path::new("/office/employees/CLAUDE.md");
        let wrote = |command: &str| FileCalls::of(&[call("t1", "Bash", json!({ "command": command })), result("t1", false)].join("\n"), employee_dir).may_have_written(page);
        assert!(!wrote("grep -n Delivery ../CLAUDE.md"));
        assert!(wrote("grep -v Delivery ../CLAUDE.md > page.md && mv page.md ../CLAUDE.md"));
    }

    #[test]
    fn a_way_of_writing_a_guarded_file_that_hides_its_lines_is_told_from_one_that_shows_them() {
        let employee_dir = Path::new("/office/employees/e1");
        let forums = Path::new("/office/employees/references/forums.md");
        let bash = |command: &str| ("Bash", json!({ "command": command }));
        let edit = |old: &str, new: &str| ("Edit", json!({ "file_path": "../references/forums.md", "old_string": old, "new_string": new }));
        let write = |file: &str, content: &str| ("Write", json!({ "file_path": file, "content": content }));
        let calls = |made: &[(&str, Value)]| {
            let lines: Vec<String> = made.iter().enumerate().flat_map(|(i, (tool, input))| [call(&format!("t{i}"), tool, input.clone()), result(&format!("t{i}"), false)]).collect();
            FileCalls { references: vec!["forums.md".into(), "voice.md".into()], ..FileCalls::of(&lines.join("\n"), employee_dir) }
        };
        for hidden in [
            vec![bash("sed -i '' 's/a/b/' ../references/forums.md")],
            vec![bash("cd .. && sed -i '' 's/a/b/' references/forums.md")],
            vec![bash("cd /office/employees && sed -i '' 's/a/b/' references/forums.md")],
            vec![bash("cd '/office/employees/references' && sed -i '' 's/a/b/' forums.md")],
            vec![write("workspace/fix.sh", "sed -i '' 's/a/b/' ../references/forums.md"), bash("sh workspace/fix.sh")],
            vec![bash("rm -rf ../references && echo done >> workspace/notes.md")],
            vec![bash("grep -rl a ../references | xargs sed -i '' 's/a/b/'; python3 /tmp/count.py ../references/voice.md ../CLAUDE.md")],
            vec![bash("sed -i '' 's/a/b/' ../references/./Forums.md")],
            vec![bash("for f in ../references/*.md; do sed -i '' 's/a/b/' \"$f\"; done; echo done >> workspace/notes.md")],
            vec![bash("python3 -c \"import pathlib; p = pathlib.Path('/office/employees/references') / 'forums.md'; p.write_text('')\"")],
            vec![write("../references/forums.md", "# Forums\n")],
            vec![edit(" on Mondays", "")],
            vec![edit("- One (old)\n- Two", "\n- Two")],
            vec![edit("- One\n- Two\n", "- One")],
            vec![edit("- One", "- One\n")],
            vec![edit("- ", "- Say ")],
            vec![("Edit", json!({ "file_path": "../references/forums.md" }))],
            vec![("MultiEdit", json!({ "file_path": "../references/forums.md", "edits": [{ "old_string": "- One\n", "new_string": "" }] }))],
        ] {
            assert!(calls(&hidden).hides(forums), "{hidden:?}");
        }
        for shown in [
            vec![edit("- One\n", "- One\n- Two\n")],
            vec![("MultiEdit", json!({ "file_path": "../references/forums.md", "edits": [{ "old_string": "- One", "new_string": "- Two" }] }))],
            vec![bash("cat ../references/forums.md")],
            vec![bash("python3 check.py skills/notes/references/forums.md")],
            vec![bash("python3 -c \"print(open('/office/employees/references/voice.md').read())\"")],
            vec![bash("sed -i '' 's/a/b/' ../references/voice.md")],
            vec![bash("cd ../references && python3 /tmp/count.py voice.md")],
            vec![bash("cd .. && python3 /tmp/count.py references/voice.md CLAUDE.md")],
            vec![write("workspace/count.py", "print(len((Path('../references') / 'voice.md').read_text()))"), bash("python3 workspace/count.py")],
            vec![write("workspace/notes.md", "See ../references/forums.md"), bash("python3 report.py")],
        ] {
            assert!(!calls(&shown).hides(forums), "{shown:?}");
        }
    }

    #[test]
    fn a_runs_calls_show_the_lines_they_write_and_not_those_they_read() {
        let employee_dir = Path::new("/office/employees/e1");
        let forums = Path::new("/office/employees/references/forums.md");
        let line = "- Say \"hello\" first (Ada, 5 Nov 2026)";
        let shows = |tool: &str, input: Value| FileCalls::of(&[call("t1", tool, input), result("t1", false)].join("\n"), employee_dir).show(forums, line, &Default::default());
        assert!(shows("Bash", json!({ "command": r#"printf '%s\n' "- Say \"hello\" first (Ada, 5 Nov 2026)" >> ../references/forums.md"# })), "however the command quotes it");
        assert!(shows("Write", json!({ "file_path": "workspace/add.py", "content": format!("LINE = '{line}'") })), "a script it wrote and ran");
        assert!(shows("Edit", json!({ "file_path": "../references/forums.md", "old_string": "- Say hi", "new_string": "- Say \"hello\"" })), "part of the line");
        assert!(!shows("Edit", json!({ "file_path": "notes.md", "old_string": "- Say hi", "new_string": line })), "an edit of another file");
        assert!(!shows("Bash", json!({ "command": format!("grep -n '{line}' ../references/forums.md") })));
        assert!(!shows("Bash", json!({ "command": "sed -i '' 's/hi/hey/' ../references/forums.md" })));
    }

    /// An edit of a file alone accounts for each line the file lost and gained, whole or in part, split or run together,
    /// and for none of those it only quotes around its change, when another run then takes one out, adds to it or rewords it.
    #[test]
    fn an_edit_shows_the_lines_it_changes_and_not_those_it_only_quotes() {
        let forums = Path::new("/office/employees/references/forums.md");
        let file = "- One\n- Post on Mondays\n- Three\n- Three\n- Last\n".to_string();
        let calls = |edits: &[(&str, &str)]| {
            let edits: Vec<Value> = edits.iter().map(|(old, new)| json!({ "old_string": old, "new_string": new })).collect();
            let input = json!({ "file_path": forums, "edits": edits });
            FileCalls::of(&[call("t1", "MultiEdit", input), result("t1", false)].join("\n"), Path::new("/office/employees/e1"))
        };
        for edits in [
            vec![("- One\n- Post on Mondays\n", "- Post on Mondays\n")],
            vec![("- One\n- Post on Mondays", "- Post on Mondays\n- One")],
            vec![("- One\n- Post on Mondays", "- One - Post on Mondays")],
            vec![("Mondays", "Mondays and Fridays")],
            vec![("- Three\n- Three\n", "- Three\n")],
            vec![("- Post", "- Post\n- More")],
            vec![("Post on Mondays", "Be brief\nPost on Mondays")],
            vec![("ost on", "ost\n- Then on")],
            vec![("on", "on\n")],
            vec![("- One\n- Post", "- One")],
            vec![("- One\n- Post on Mondays\n", "- One")],
            vec![("- One\n- Post", "- 1\n- Post"), ("- Post on Mondays\n- Three", "- Three")],
        ] {
            let after = edits.iter().fold(file.clone(), |text, (old, new)| text.replacen(old, new, 1));
            let since = super::super::guarded::changes(Some(&file), Some(&after));
            let calls = calls(&edits);
            assert!(calls.hides(forums) || since.iter().flatten().all(|line| calls.show(forums, line, &since)), "{edits:?}: {since:?}");
        }
        let line = "- Post on Mondays";
        for (old, new) in [("- One\n- Post on Mondays\n- Three", "- 1\n- Post on Mondays\n- 3"), ("- One\n- Post", "- 1\n- Post"), (line, "- Post on Mondays\n- More")] {
            for then in ["", "- Post on Mondays and Fridays\n", "- Fridays\n"] {
                let after = file.replacen(old, new, 1).replacen("- Post on Mondays\n", then, 1);
                let since = super::super::guarded::changes(Some(&file), Some(&after));
                let calls = calls(&[(old, new)]);
                assert!(!calls.hides(forums) && since[0].contains(line), "{old:?} to {new:?}, then {then:?}: {since:?}");
                let shown: Vec<_> = [line, then.trim_end()].into_iter().filter(|l| calls.show(forums, l, &since)).collect();
                assert!(shown.is_empty(), "{old:?} to {new:?}, then {then:?}: {shown:?}");
            }
        }
    }

    /// The file two runs both change in the tests below, before either does.
    const WEEK: &str = "# Week\n\n- Shop at the café on Monday and Saturday.\n";

    /// `WEEK` with each `(old, new)` swapped in, in turn.
    fn week(swaps: &[(&str, &str)]) -> String {
        swaps.iter().fold(WEEK.to_string(), |text, (old, new)| text.replacen(old, new, 1))
    }

    /// `edit_skill` arguments that swap `old` for `new` in Ada's `notes/SKILL.md`.
    fn swap(old: &str, new: &str) -> Value {
        json!({ "skill": "notes", "old": old, "new": new })
    }

    /// Guards a test from hanging when a lock it does not expect stops a thread: no wait in these tests should come near.
    const HANG: std::time::Duration = std::time::Duration::from_secs(60);

    /// Sets the office's edit hook so the edit on the thread named "a" stops at `EditPoint::Editing` until `go` is
    /// sent, and every thread's arrival there or at `EditPoint::Waiting` is told on the returned channel as
    /// (thread name, point).
    fn stop_a(office: &Office) -> (std::sync::mpsc::Receiver<(String, EditPoint)>, std::sync::mpsc::Sender<()>) {
        let (told, events) = std::sync::mpsc::channel();
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let wait = Mutex::new(wait);
        *lock(&office.0.edit_hook) = Some(Arc::new(move |point| {
            let name = std::thread::current().name().unwrap_or_default().to_string();
            let a = name == "a" && point == EditPoint::Editing;
            let _ = told.send((name, point));
            if a {
                lock(&wait).recv_timeout(HANG).expect("the test lets a go on");
            }
        }));
        (events, go)
    }

    /// Waits for the thread named `who` to tell `what` on `events`, skipping what other threads tell.
    fn wait_for(events: &std::sync::mpsc::Receiver<(String, EditPoint)>, who: &str, what: &[EditPoint]) -> EditPoint {
        loop {
            let (name, point) = events.recv_timeout(HANG).unwrap_or_else(|_| panic!("{who} never got to {what:?}"));
            if name == who && what.contains(&point) {
                return point;
            }
        }
    }

    /// What `edit_skill` answered run "run-a" and run "run-b" of `e`, each sending its arguments at once on its own
    /// thread: run a has read the file and knows what to write when run b starts, and writes only once run b has
    /// finished or is waiting for it. The moment a lost update needs, made every time.
    fn at_once(office: &Office, e: &Employee, a: Value, b: Value) -> (Result<Value>, Result<Value>) {
        let (events, go) = stop_a(office);
        let (done_tx, done) = std::sync::mpsc::channel();
        std::thread::scope(|s| {
            let ta = std::thread::Builder::new().name("a".into()).spawn_scoped(s, || office.edit_skill_tool("run-a", e, &a)).unwrap();
            wait_for(&events, "a", &[EditPoint::Editing]);
            let tb = std::thread::Builder::new()
                .name("b".into())
                .spawn_scoped(s, || {
                    let out = office.edit_skill_tool("run-b", e, &b);
                    done_tx.send(()).unwrap();
                    out
                })
                .unwrap();
            // b either finishes while a waits (no lock) or stops behind a (a lock): either way a goes on now.
            let start = std::time::Instant::now();
            loop {
                assert!(start.elapsed() < HANG, "b neither finished nor waited for a");
                if done.try_recv().is_ok() {
                    break;
                }
                if let Ok((name, EditPoint::Waiting)) = events.recv_timeout(std::time::Duration::from_millis(10)) {
                    if name == "b" {
                        break;
                    }
                }
            }
            go.send(()).unwrap();
            (ta.join().unwrap(), tb.join().unwrap())
        })
    }

    #[tokio::test]
    async fn two_runs_changing_one_skill_at_once_both_keep_their_change() {
        let o = office();
        let office = held_office(&o).await;
        let (ada, notes) = with_notes(&office, &o, "Ada", WEEK);

        let (a, b) = at_once(&office, &ada, swap("Monday", "Tuesday"), swap("Saturday", "Sunday"));

        assert_eq!((a.unwrap()["changed"].clone(), b.unwrap()["changed"].clone()), (json!(true), json!(true)));
        let both = week(&[("Monday", "Tuesday"), ("Saturday", "Sunday")]);
        assert_eq!(fs::read_to_string(notes.join("SKILL.md")).unwrap(), both, "Tuesday and Sunday");
        let tuesday = week(&[("Monday", "Tuesday")]);
        assert_eq!(notes_history(&o, &ada.id), vec![row(Some("run-a"), WEEK, &tuesday), row(Some("run-b"), &tuesday, &both)]);
    }

    #[tokio::test]
    async fn a_replace_of_text_another_run_just_changed_is_refused_and_loses_nothing() {
        let o = office();
        let office = held_office(&o).await;
        let (ada, notes) = with_notes(&office, &o, "Ada", WEEK);

        let (a, b) = at_once(&office, &ada, swap("Monday", "Tuesday"), swap("Monday", "Friday"));

        assert_eq!(a.unwrap()["changed"], true);
        let refused = b.unwrap_err().message;
        assert!(refused.contains("`old` is not in notes/SKILL.md") && refused.contains("read the file again"), "{refused}");
        let tuesday = week(&[("Monday", "Tuesday")]);
        assert_eq!(fs::read_to_string(notes.join("SKILL.md")).unwrap(), tuesday);
        assert_eq!(notes_history(&o, &ada.id), vec![row(Some("run-a"), WEEK, &tuesday)]);
    }

    #[tokio::test]
    async fn a_whole_file_write_needs_the_version_it_started_from() {
        let o = office();
        let office = held_office(&o).await;
        let (ada, notes) = with_notes(&office, &o, "Ada", WEEK);
        let edit = |run: &str, args: Value| office.edit_skill_tool(run, &ada, &args);
        let on_disk = || fs::read_to_string(notes.join("SKILL.md")).unwrap();

        // Run a changes the file and learns its version; run b changes it again after that.
        let read = edit("run-a", swap("Monday", "Tuesday")).unwrap();
        assert_eq!(read["version"], json!(version(&on_disk())));
        edit("run-b", swap("Saturday", "Sunday")).unwrap();
        let both = on_disk();

        // Run a's whole file, built from what it saw, would lose Sunday.
        let stale = week(&[("Monday", "Tuesday"), ("café", "café and the bakery")]);
        let refused = edit("run-a", json!({ "skill": "notes", "text": stale, "base": read["version"] })).unwrap_err().message;
        assert!(refused.contains("changed since you read it") && refused.contains(&version(&both)), "{refused}");
        // So would one that names no version at all.
        let refused = edit("run-a", json!({ "skill": "notes", "text": stale })).unwrap_err().message;
        assert!(refused.contains("`base`") && refused.contains(&version(&both)), "{refused}");
        assert_eq!(on_disk(), both, "neither write landed");

        // Read again, with run b's change carried in, the same write goes through.
        let fresh = both.replacen("café", "café and the bakery", 1);
        let out = edit("run-a", json!({ "skill": "notes", "text": fresh, "base": version(&both) })).unwrap();
        assert_eq!((out["changed"].clone(), out["version"].clone()), (json!(true), json!(version(&fresh))));
        assert_eq!(on_disk(), fresh);
        // A new file needs no version.
        assert_eq!(edit("run-a", json!({ "skill": "notes", "file": "references/shops.md", "text": "Café\n" })).unwrap()["changed"], true);
        assert_eq!(notes_history(&o, &ada.id).len(), 3);
    }

    #[tokio::test]
    async fn edits_of_different_skills_never_wait_for_each_other() {
        let o = office();
        let office = held_office(&o).await;
        let (ada, notes) = with_notes(&office, &o, "Ada", WEEK);
        let recipes = notes.with_file_name("recipes");
        fs::create_dir_all(&recipes).unwrap();
        fs::write(recipes.join("SKILL.md"), "# Recipes\n\n- Crème brûlée.\n").unwrap();
        let (events, go) = stop_a(&office);

        std::thread::scope(|s| {
            let a = std::thread::Builder::new().name("a".into()).spawn_scoped(s, || office.edit_skill_tool("run-a", &ada, &swap("Monday", "Tuesday"))).unwrap();
            wait_for(&events, "a", &[EditPoint::Editing]);
            // While run a is midway through changing notes, run c changes recipes from start to end.
            let c = std::thread::Builder::new()
                .name("c".into())
                .spawn_scoped(s, || office.edit_skill_tool("run-c", &ada, &json!({ "skill": "recipes", "old": "Crème brûlée", "new": "Tarte tatin" })))
                .unwrap();
            assert_eq!(wait_for(&events, "c", &[EditPoint::Editing, EditPoint::Waiting]), EditPoint::Editing, "recipes never waits for notes");
            assert_eq!(c.join().unwrap().unwrap()["changed"], true);
            go.send(()).unwrap();
            assert_eq!(a.join().unwrap().unwrap()["changed"], true);
        });
        assert_eq!(fs::read_to_string(recipes.join("SKILL.md")).unwrap(), "# Recipes\n\n- Tarte tatin.\n");
        assert_eq!(fs::read_to_string(notes.join("SKILL.md")).unwrap(), week(&[("Monday", "Tuesday")]));
    }

    #[tokio::test]
    async fn undo_after_two_runs_changed_one_skill_keeps_the_other_runs_change() {
        let o = office();
        let office = held_office(&o).await;
        let (ada, notes) = with_notes(&office, &o, "Ada", WEEK);
        let [a, b, c] = [(); 3].map(|_| finished_run(&o, &ada));
        let on_disk = || fs::read_to_string(notes.join("SKILL.md")).unwrap();
        office.edit_skill_tool(&a.id, &ada, &swap("Monday", "Tuesday")).unwrap();
        office.edit_skill_tool(&b.id, &ada, &swap("Saturday", "Sunday")).unwrap();
        let of = |run: &Run| o.db.revisions(&ada.id).unwrap().into_iter().find(|r| r.run_id.as_deref() == Some(run.id.as_str())).unwrap();

        // Undo run a: Monday is back, and run b's Sunday stays.
        assert_eq!(office.revert_run(&a.id).unwrap(), RunUndone { undone: 1, kept: vec![] });
        assert_eq!(on_disk(), week(&[("Saturday", "Sunday")]));
        // Run c changes the place run b changed, so undoing run b now would lose run c's change.
        office.edit_skill_tool(&c.id, &ada, &swap("Sunday", "Sunday ☀️")).unwrap();
        let refused = office.revert_revision(&of(&b).id).unwrap_err().message;
        assert!(refused.contains("changed again"), "{refused}");
        assert_eq!(on_disk(), week(&[("Saturday", "Sunday ☀️")]));
        // Once run c's change is undone, run b's can be.
        office.revert_revision(&of(&c).id).unwrap();
        office.revert_revision(&of(&b).id).unwrap();
        assert_eq!(on_disk(), WEEK);
        assert_eq!(notes_history(&o, &ada.id).len(), 6);
    }

    #[tokio::test]
    async fn undo_of_a_run_names_the_file_it_left_because_it_changed_again() {
        let o = office();
        let office = held_office(&o).await;
        let (ada, notes) = with_notes(&office, &o, "Ada", WEEK);
        let recipes = notes.with_file_name("recipes");
        fs::create_dir_all(&recipes).unwrap();
        fs::write(recipes.join("SKILL.md"), "# Recipes\n\n- Crème brûlée.\n").unwrap();
        let [a, b] = [(); 2].map(|_| finished_run(&o, &ada));
        office.edit_skill_tool(&a.id, &ada, &swap("Monday", "Tuesday")).unwrap();
        office.edit_skill_tool(&a.id, &ada, &json!({ "skill": "recipes", "old": "Crème brûlée", "new": "Tarte tatin" })).unwrap();
        // Run b changes the place run a changed in notes, so undoing run a there would lose run b's change.
        office.edit_skill_tool(&b.id, &ada, &swap("Tuesday", "Wednesday")).unwrap();

        let undone = office.revert_run(&a.id).unwrap();
        assert_eq!(undone, RunUndone { undone: 1, kept: vec![SkillFileRef { skill: "notes".into(), file: "SKILL.md".into() }] });
        assert_eq!(fs::read_to_string(recipes.join("SKILL.md")).unwrap(), "# Recipes\n\n- Crème brûlée.\n");
        assert_eq!(fs::read_to_string(notes.join("SKILL.md")).unwrap(), week(&[("Monday", "Wednesday")]));
    }

    #[tokio::test]
    async fn undo_of_a_company_page_change_keeps_a_newer_change_elsewhere_on_the_page() {
        let o = office();
        let office = held_office(&o).await;
        let (ada, _) = with_notes(&office, &o, "Ada", WEEK);
        let run = finished_run(&o, &ada);
        let employee_dir = office.employee_dir(&ada.id);
        let page = own_skills::recorded_path(&employee_dir, own_skills::COMPANY, own_skills::COMPANY_FILE).unwrap();
        let was = "# Company page\n\n## Tools\n\n- Bo keeps the café list.\n\n## Voice\n\n- Short lines.\n";
        fs::write(&page, was).unwrap();
        let by_run = was.replace("- Bo keeps", "- Cy reads the menu.\n- Bo keeps");
        record(&o.db, &employee_dir, &ada.id, own_skills::COMPANY, own_skills::COMPANY_FILE, Some(&by_run), Some(&run.id)).unwrap();
        // A later conversation adds a line in another section.
        let newer = by_run.replace("- Short lines.", "- Short lines.\n- Plain words.");
        record(&o.db, &employee_dir, &ada.id, own_skills::COMPANY, own_skills::COMPANY_FILE, Some(&newer), None).unwrap();

        assert_eq!(office.revert_run(&run.id).unwrap(), RunUndone { undone: 1, kept: vec![] });
        assert_eq!(fs::read_to_string(&page).unwrap(), was.replace("- Short lines.", "- Short lines.\n- Plain words."));
    }

    #[tokio::test]
    async fn saving_in_the_app_keeps_what_a_run_changed_while_you_edited() {
        let o = office();
        let office = held_office(&o).await;
        let (ada, notes) = with_notes(&office, &o, "Ada", WEEK);
        let on_disk = || fs::read_to_string(notes.join("SKILL.md")).unwrap();
        let save = |base: &str, text: &str| office.save_skill_file(&ada.id, "notes", "SKILL.md", Some(base), text);

        // You open the file; a run changes Saturday; you save Tuesday.
        let opened = office.read_skill_file(&ada.id, "notes", "SKILL.md").unwrap();
        office.edit_skill_tool("run-b", &ada, &swap("Saturday", "Sunday")).unwrap();
        let saved = save(&opened, &opened.replacen("Monday", "Tuesday", 1)).unwrap().unwrap();
        let both = week(&[("Monday", "Tuesday"), ("Saturday", "Sunday")]);
        assert_eq!((on_disk(), saved.after.as_deref()), (both.clone(), Some(both.as_str())));

        // You open it again; a run changes Sunday; you change Sunday too: refused, and the run's change stays.
        let opened = office.read_skill_file(&ada.id, "notes", "SKILL.md").unwrap();
        office.edit_skill_tool("run-c", &ada, &swap("Sunday", "Sunday ☀️")).unwrap();
        let refused = save(&opened, &opened.replacen("Sunday", "Saturday", 1)).unwrap_err().message;
        assert!(refused.contains("changed while you were editing"), "{refused}");
        assert_eq!(on_disk(), week(&[("Monday", "Tuesday"), ("Saturday", "Sunday ☀️")]));
        assert_eq!(notes_history(&o, &ada.id).len(), 3);
    }

    #[tokio::test]
    async fn a_run_ending_after_another_runs_edit_does_not_record_undoing_it() {
        let o = office();
        let office = held_office(&o).await;
        let (ada, notes) = with_notes(&office, &o, "Ada", WEEK);
        let dir = office.employee_dir(&ada.id);
        let a = finished_run(&o, &ada);
        // Run a changes Monday by shell, and its process ends: OmegaStar has its last look at the file.
        let tuesday = week(&[("Monday", "Tuesday")]);
        fs::write(notes.join("SKILL.md"), &tuesday).unwrap();
        let a_saw = seen(WEEK, &tuesday, true);
        // Run b changes Saturday with edit_skill before run a's end is recorded.
        office.edit_skill_tool("run-b", &ada, &swap("Saturday", "Sunday")).unwrap();
        o.db.tx(|| record_changes(&o.db, &dir, &ada.id, &a.id, a.created_at, a_saw)).unwrap();

        let both = week(&[("Monday", "Tuesday"), ("Saturday", "Sunday")]);
        assert_eq!(fs::read_to_string(notes.join("SKILL.md")).unwrap(), both);
        assert_eq!(notes_history(&o, &ada.id), vec![row(Some(&a.id), WEEK, &tuesday), row(Some("run-b"), &tuesday, &both)]);
    }

    #[tokio::test]
    async fn a_run_that_put_back_another_runs_edit_records_putting_it_back() {
        let o = office();
        let office = held_office(&o).await;
        let (ada, notes) = with_notes(&office, &o, "Ada", WEEK);
        let dir = office.employee_dir(&ada.id);
        let a = finished_run(&o, &ada);
        let tuesday = week(&[("Monday", "Tuesday")]);
        fs::write(notes.join("SKILL.md"), &tuesday).unwrap();
        office.edit_skill_tool("run-b", &ada, &swap("Saturday", "Sunday")).unwrap();
        // Run a writes its own text back over run b's change before it ends.
        fs::write(notes.join("SKILL.md"), &tuesday).unwrap();
        o.db.tx(|| record_changes(&o.db, &dir, &ada.id, &a.id, a.created_at, seen(WEEK, &tuesday, true))).unwrap();

        let both = week(&[("Monday", "Tuesday"), ("Saturday", "Sunday")]);
        let id = Some(a.id.as_str());
        assert_eq!(notes_history(&o, &ada.id), vec![row(id, WEEK, &tuesday), row(Some("run-b"), &tuesday, &both), row(id, &both, &tuesday)]);
    }

    #[tokio::test]
    async fn skill_pages_must_cover_one_complete_version_of_the_procedure() {
        let o = office();
        let e = employee(&o.db, "Ada", None);
        let app = held_office(&o).await;
        let folder = app.skills_dir(&e.id).join("ada-route");
        fs::create_dir_all(&folder).unwrap();
        let body = format!("{}終", "a".repeat(5999));
        fs::write(folder.join("SKILL.md"), &body).unwrap();
        let page = |offset| app.read_skill_page(&e, &json!({"skill":"ada-route","offset":offset})).unwrap();
        let (one, two) = (page(0), page(5999));
        assert_eq!(one["next"], 5999);
        assert_eq!(two["text"], "終");
        assert!(two["next"].is_null());
        assert!(app.read_skill_page(&e, &json!({"skill":"ada-route","file":"../other/SKILL.md"})).is_err());
        let loaded = |pages: &[Value]| {
            let mut delivery = harness::skills::Delivery::default();
            for page in pages { delivery.received("parent", page); }
            delivery.procedures(&HashSet::from(["ada-route".to_string()]))
        };
        assert!(loaded(std::slice::from_ref(&one)).is_empty());
        assert!(loaded(std::slice::from_ref(&two)).is_empty());
        let mut changed = two.clone();
        changed["version"] = json!("different");
        assert!(loaded(&[one.clone(), changed]).is_empty());
        assert!(loaded(&[one, two]).contains("ada-route"));
    }

    #[test]
    fn child_edits_are_guarded_without_replaying_them_as_parent_calls() {
        let log = json!({"type":"system","subtype":"task_progress","codex_writes":[
            {"name":"Bash","input":{"command":"echo text > what-you-own.md"}},
            {"name":"Edit","input":{"file_path":"skills/ada/SKILL.md"}}
        ]})
        .to_string();
        let home = Path::new("employee");
        assert!(FileCalls::of(&log, home).may_have_written(&home.join("what-you-own.md")));
        assert!(made_change(&log, &home.join("skills/ada/SKILL.md"), home));
        assert!(harness::own_calls(&log).is_empty());
    }
}
