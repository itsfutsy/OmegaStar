//! An employee's own skills: editing, history, importing and organizing.

use super::*;

impl Office {
    fn employee(&self, id: &str) -> Result<Employee> {
        self.db().employee(id)?.ok_or_else(|| AppError::not_found("employee not found"))
    }

    pub fn employee_skills(&self, employee_id: &str) -> Result<Vec<OwnSkill>> {
        let e = self.employee(employee_id)?;
        Ok(own_skills::own_skills(&self.skills_dir(&e.id), &e.slug))
    }

    /// What can be noticed about the employee's skills and notes without a model (see `health`).
    pub fn skill_health(&self, employee_id: &str) -> Result<SkillHealth> {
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

    pub fn read_skill_file(&self, employee_id: &str, skill: &str, file: &str) -> Result<String> {
        let e = self.employee(employee_id)?;
        let path = own_skills::recorded_path(&self.employee_dir(&e.id), skill, file)?;
        fs::read_to_string(&path).map_err(|_| AppError::not_found(format!("{skill}/{file} not found")))
    }

    /// Writes and records your edit of one file. The company page's writes take `company_writing` after the database,
    /// so they never land inside another writer's check and write.
    fn record_edit(&self, employee_id: &str, skill: &str, file: &str, text: Option<&str>) -> Result<Option<SkillRevision>> {
        let db = self.db();
        let _writing = (skill == own_skills::COMPANY).then(|| lock(&self.0.company_writing));
        record(&db, &self.employee_dir(employee_id), employee_id, skill, file, text, None)
    }

    pub fn save_skill_file(&self, employee_id: &str, skill: &str, file: &str, text: &str) -> Result<Option<SkillRevision>> {
        let e = self.employee(employee_id)?;
        self.record_edit(&e.id, skill, file, Some(text))
    }

    pub fn skill_history(&self, employee_id: &str) -> Result<Vec<SkillRevision>> {
        self.db().revisions(employee_id)
    }

    /// Undoes one revision, writing back the file as it was before it. A guarded file is undone only while it still holds
    /// what the revision wrote (`safe_to_undo`); for the company page that check and the write happen under
    /// `company_writing`, so a save in You cannot land between them and be overwritten.
    pub fn revert_revision(&self, revision_id: &str) -> Result<SkillRevision> {
        let db = self.db();
        let (employee_id, rev) = db.revision(revision_id)?.ok_or_else(|| AppError::not_found("revision not found"))?;
        // The page's lock after the database, as everywhere.
        let _writing = (rev.change.skill == own_skills::COMPANY).then(|| lock(&self.0.company_writing));
        let dir = self.employee_dir(&employee_id);
        if !safe_to_undo(&dir, &rev)? {
            return Err(AppError::conflict("This changed again since then, so undoing it would lose the newer change. Edit it instead."));
        }
        record(&db, &dir, &employee_id, &rev.change.skill, &rev.change.file, rev.before.as_deref(), None)?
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
                return Err(AppError::invalid(format!("'{}' is a plugin: grant it instead of importing it", s.name)));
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

    /// Reverts every skill change a run made, back to the state before it. For an Organize run,
    /// the imports it consumed wait in `imports/` again.
    pub fn revert_run(&self, run_id: &str) -> Result<u32> {
        let run = self.run(run_id)?;
        if !run.state.is_finished() {
            return Err(AppError::conflict("wait for the run to finish before reverting it"));
        }
        let revs: Vec<SkillRevision> = self.db().revisions(&run.employee_id)?.into_iter().filter(|r| r.run_id.as_deref() == Some(run_id)).collect();
        let n = {
            let db = self.db();
            // The page's lock after the database, so a save in You cannot land between a check and its undo.
            let _writing = revs.iter().any(|r| r.change.skill == own_skills::COMPANY).then(|| lock(&self.0.company_writing));
            undo(&db, &self.employee_dir(&run.employee_id), &run.employee_id, &revs)?
        };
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
        Ok(n)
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
        if own_skills::guarded(skill) || skill == own_skills::NOTES {
            return Err(AppError::invalid(format!("'{skill}' is not one of your skills")));
        }
        let dir = self.employee_dir(&caller.id);
        let path = own_skills::recorded_path(&dir, skill, file)?;
        let skills = own_skills::skills_dir(&dir);
        if path.ancestors().take_while(|p| *p != skills).any(own_skills::is_link) {
            return Err(AppError::invalid(format!("{skill}/{file} is a link out of your skills")));
        }
        let text = match edit {
            SkillEdit::Whole(text) => text.to_string(),
            SkillEdit::Replace { .. } => {
                let was = fs::read_to_string(&path).map_err(|_| AppError::not_found(format!("{skill}/{file} not found")))?;
                edit.apply(&was, &format!("{skill}/{file}"))?
            }
        };
        let changed = record(&self.db(), &dir, &caller.id, skill, file, Some(&text), Some(caller_run))?.is_some();
        Ok(json!({ "changed": changed, "skill": skill, "file": file }))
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

/// What `edit_skill` or `edit_reference` writes: `new` in place of the one `old` in the file, or the whole file.
pub(super) enum SkillEdit<'a> {
    Replace { old: &'a str, new: &'a str },
    Whole(&'a str),
}

impl<'a> SkillEdit<'a> {
    /// The edit a tool call's `args` ask for: `old` and `new`, or the whole file as `text`.
    pub(super) fn from_args(args: &'a Value) -> Result<Self> {
        let text = |k: &str| args.get(k).and_then(Value::as_str);
        match (text("old"), text("new"), text("text")) {
            (Some(old), Some(new), None) => Ok(SkillEdit::Replace { old, new }),
            (None, None, Some(text)) => Ok(SkillEdit::Whole(text)),
            _ => Err(AppError::invalid("send `old` and `new` to change part of the file, or `text` for the whole file")),
        }
    }

    /// `was` with this edit made, refused unless `old` is in it once; `what` names the file in a refusal. Pure.
    pub(super) fn apply(&self, was: &str, what: &str) -> Result<String> {
        match *self {
            SkillEdit::Whole(text) => Ok(text.to_string()),
            SkillEdit::Replace { old: "", .. } => Err(AppError::invalid("`old` is empty: send the whole file as `text`")),
            SkillEdit::Replace { old, new } => match was.matches(old).count() {
                1 => Ok(was.replacen(old, new, 1)),
                0 => Err(AppError::invalid(format!("`old` is not in {what}: copy it exactly, or send the whole file as `text`"))),
                n => Err(AppError::invalid(format!("`old` is in {what} {n} times: add the words around it so it is there once"))),
            },
        }
    }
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

/// The run's own top-level calls wrote the file at `path`: a Write, Edit or MultiEdit of exactly that file (a
/// relative path is taken from `employee_dir`). What a shell command says is never enough, since it can name or quote
/// a skill while it writes something else. Calls that came back as errors do not count. Pure.
pub(super) fn made_change(transcript: &str, path: &Path, employee_dir: &Path) -> bool {
    edits_file(&claude::own_calls(transcript), path, employee_dir)
}

/// As `made_change`, with every shell command naming `path` counted, reads too: for a guarded file, where putting
/// back an edit the run only read costs less than letting one it wrote stand. A file in a folder beside the
/// employees' own (a shared reference) is named by that folder, so removing the folder counts. Pure.
pub(super) fn may_have_written(transcript: &str, path: &Path, employee_dir: &Path) -> bool {
    let calls = claude::own_calls(transcript);
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let shared = employee_dir.parent().and_then(|all| path.strip_prefix(all).ok()).and_then(|rel| rel.components().next());
    let near = if path.parent() == Some(employee_dir) { name } else { format!("../{}", shared.map_or(name, |c| c.as_os_str().to_string_lossy().into_owned())) };
    let full = path.to_string_lossy();
    let named = calls.iter().any(|(tool, input)| tool == "Bash" && input["command"].as_str().is_some_and(|c| c.contains(full.as_ref()) || c.contains(&near)));
    named || edits_file(&calls, path, employee_dir)
}

/// A shell command can change a file: a redirect into one (not `/dev/null` or another stream), a call to a write
/// method (`.write`), or a command that edits, moves or removes files. Errs towards yes. Pure.
pub(super) fn shell_writes(command: &str) -> bool {
    let redirect = command.match_indices('>').any(|(i, _)| {
        let arrow = command[..i].ends_with(['-', '=']);
        let to = command[i + 1..].trim_start_matches('>').trim_start();
        !arrow && !to.starts_with('&') && !to.starts_with("/dev/null")
    });
    let words: Vec<&str> = command.split(|c: char| c.is_whitespace() || ";|&()`\"'".contains(c)).filter(|w| !w.is_empty()).collect();
    let in_place = |tool: &str| {
        words.iter().enumerate().filter(|(_, w)| **w == tool).any(|(i, _)| {
            words[i + 1..].iter().take_while(|w| w.starts_with('-')).any(|f| *f == "--in-place" || (!f.starts_with("--") && f.contains('i')))
        })
    };
    redirect
        || command.contains(".write")
        || words.iter().any(|w| ["tee", "mv", "cp", "rm", "truncate", "patch"].contains(w))
        || (words.contains(&"git") && words.iter().any(|w| ["checkout", "restore", "apply"].contains(w)))
        || in_place("sed")
        || in_place("perl")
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

/// The file holds `after` (a missing file holds `None`).
fn unchanged_since(path: &Path, after: Option<&str>) -> bool {
    fs::read_to_string(path).ok().as_deref() == after
}

/// Undo writes back the whole earlier file, so a guarded file (the company page, what an employee
/// owns) is put back only while it still holds what the change wrote, or is already back.
fn safe_to_undo(employee_dir: &Path, r: &SkillRevision) -> Result<bool> {
    if !own_skills::guarded(&r.change.skill) {
        return Ok(true);
    }
    let path = own_skills::recorded_path(employee_dir, &r.change.skill, &r.change.file)?;
    Ok(unchanged_since(&path, r.after.as_deref()) || unchanged_since(&path, r.before.as_deref()))
}

/// Puts back what the revisions changed, skipping a guarded file that changed again since. Returns
/// how many files changed.
fn undo(db: &Store, employee_dir: &Path, employee_id: &str, revs: &[SkillRevision]) -> Result<u32> {
    let mut n = 0;
    for r in revs {
        if safe_to_undo(employee_dir, r)? && record(db, employee_dir, employee_id, &r.change.skill, &r.change.file, r.before.as_deref(), None)?.is_some() {
            n += 1;
        }
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{temp_dir, temp_path};
    use crate::office::fixtures::{employee, held_office, office, Office0};
    use crate::office::runs::{record_changes, Seen};

    #[test]
    fn unchanged_since_compares_the_whole_file() {
        let dir = temp_dir("undo");
        let path = dir.join("CLAUDE.md");
        assert!(unchanged_since(&path, None), "a missing file is None");
        fs::write(&path, "one").unwrap();
        assert!(unchanged_since(&path, Some("one")));
        assert!(!unchanged_since(&path, Some("one more")));
        assert!(!unchanged_since(&path, None));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn undo_keeps_a_newer_change_to_the_company_page() {
        let root = temp_path("undo");
        let employee_dir = root.join("employees").join("e1");
        fs::create_dir_all(own_skills::skills_dir(&employee_dir).join("ada")).unwrap();
        let db = Store::open(&root.join("office.db")).unwrap();
        let page = own_skills::recorded_path(&employee_dir, own_skills::COMPANY, own_skills::COMPANY_FILE).unwrap();
        let skill = own_skills::recorded_path(&employee_dir, "ada", "SKILL.md").unwrap();
        fs::write(&page, "# Company page\n").unwrap();
        fs::write(&skill, "# Ada\n").unwrap();

        // A run changes a skill and the page, then the page changes again in a later conversation.
        let mut run_revs = vec![];
        for (key, path, after) in [(("ada", "SKILL.md"), &skill, "# Ada\n\nA new step.\n"), ((own_skills::COMPANY, own_skills::COMPANY_FILE), &page, "# Company page\n\n- Run line.\n")] {
            let before = fs::read_to_string(path).ok();
            fs::write(path, after).unwrap();
            let fc = own_skills::FileChange {
                change: SkillChange { skill: key.0.into(), file: key.1.into(), change: ChangeKind::Modified },
                before,
                after: Some(after.into()),
            };
            let rev = own_skills::revision(fc, Some("run-1".into()), now());
            db.insert_revision("e1", &rev).unwrap();
            run_revs.push(rev);
        }
        record(&db, &employee_dir, "e1", own_skills::COMPANY, own_skills::COMPANY_FILE, Some("# Company page\n\n- Run line.\n- Newer line.\n"), None).unwrap();

        let revs: Vec<SkillRevision> = db.revisions("e1").unwrap().into_iter().filter(|r| r.run_id.as_deref() == Some("run-1")).collect();
        assert_eq!(undo(&db, &employee_dir, "e1", &revs).unwrap(), 1, "only the skill file is put back");
        assert_eq!(fs::read_to_string(&skill).unwrap(), "# Ada\n");
        assert_eq!(fs::read_to_string(&page).unwrap(), "# Company page\n\n- Run line.\n- Newer line.\n");
        let page_rev = run_revs.iter().find(|r| r.change.skill == own_skills::COMPANY).unwrap();
        assert!(!safe_to_undo(&employee_dir, page_rev).unwrap(), "revert_revision refuses it too");
        let _ = fs::remove_dir_all(&root);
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
        assert_eq!(out, json!({ "changed": true, "skill": "notes", "file": "SKILL.md" }));
        let now = "# Notes\n\n- Order the café menu → Mondays ✓.\n";
        assert_eq!(fs::read_to_string(notes.join("SKILL.md")).unwrap(), now);
        let r = &revisions()[0];
        assert_eq!((r.run_id.as_deref(), r.change.skill.as_str(), r.change.file.as_str(), r.change.change), (Some("run-1"), "notes", "SKILL.md", ChangeKind::Modified));
        assert_eq!((r.before.as_deref(), r.after.as_deref()), (Some(was), Some(now)));

        let out = edit(json!({ "skill": "notes", "file": "references/menu.md", "text": "Café list\n" })).unwrap();
        assert_eq!(out["changed"], true);
        assert_eq!(fs::read_to_string(notes.join("references/menu.md")).unwrap(), "Café list\n");
        let r = &revisions()[0];
        assert_eq!((r.run_id.as_deref(), r.change.file.as_str(), r.change.change, r.before.as_deref()), (Some("run-1"), "references/menu.md", ChangeKind::Added, None));

        edit(json!({ "skill": "notes", "file": "", "text": "# Notes\n" })).unwrap();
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
        o.db.tx(|| record_changes(&o.db, &ada.id, &run.id, run.created_at, seen(&was, &end, true))).unwrap();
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
        assert_eq!(office.revert_run(&run.id).unwrap(), 2);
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
        office.save_skill_file(&ada.id, "notes", "SKILL.md", "# Notes\n\n- Order cake on Fridays.\n- Order bread.\n").unwrap();
        office.edit_skill_tool(&run.id, &ada, &json!({ "skill": "notes", "old": "bread", "new": "rolls" })).unwrap();
        let end = "# Notes\n\n- Order cake on Fridays.\n- Order rolls.\n";
        o.db.tx(|| record_changes(&o.db, &ada.id, &run.id, run.created_at, seen(was, end, true))).unwrap();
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
                o.db.tx(|| record_changes(&o.db, &e.id, run, since, seen(was, end, false))).unwrap();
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
        o.db.tx(|| record_changes(&o.db, &ada.id, &run.id, run.created_at, seen)).unwrap();
        let id = Some(run.id.as_str());
        assert_eq!(notes_history(&o, &ada.id), vec![row(id, was, "# Notes\n\n"), row(id, "# Notes\n\n", was)]);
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
        assert!(may_have_written(&bash.join("\n"), page, employee_dir), "though a guarded file counts it");
        let reference = Path::new("/office/employees/references/forums.md");
        for command in ["sed -i '' 's/a/b/' ../references/forums.md", "rm -rf ../references", "cd ../references && echo x >> forums.md"] {
            let shell = [call("t1", "Bash", json!({ "command": command })), result("t1", false)];
            assert!(may_have_written(&shell.join("\n"), reference, employee_dir), "a shared reference is named by its folder: {command}");
        }
        assert!(!may_have_written(&bash.join("\n"), reference, employee_dir), "a command on the page names no reference");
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
    fn a_shell_command_that_only_reads_a_skill_did_not_write_it() {
        let wrote = shell_writes;

        assert!(!wrote("grep -n \"Delivery\" \"/office/employees/e1/skills/notes/SKILL.md\""));
        assert!(!wrote("sed -n '1,40p' /office/employees/e1/skills/notes/SKILL.md 2>/dev/null"));
        assert!(!wrote("cat /office/employees/e1/skills/notes/SKILL.md 2>&1 | head -5 > /dev/null"));
        assert!(!wrote("diff /office/employees/e1/skills/notes/SKILL.md /tmp/old.md && echo same"));
        assert!(!wrote("grep -c x /office/employees/e1/skills/notes/SKILL.md &>/dev/null || echo none >&2"));

        assert!(wrote("cat > /office/employees/e1/skills/notes/SKILL.md <<'EOF'\n# Notes\nEOF"));
        assert!(wrote("F=/office/employees/e1/skills/notes/SKILL.md; printf '%s\\n' '- A line.' >> \"$F\""));
        assert!(wrote("sed -i '' 's/old/new/' /office/employees/e1/skills/notes/SKILL.md"));
        assert!(wrote("perl -pi -e 's/old/new/' /office/employees/e1/skills/notes/SKILL.md"));
        assert!(wrote("python3 - <<'EOF'\nfrom pathlib import Path\np = Path(\"/office/employees/e1/skills/notes/SKILL.md\")\np.write_text(p.read_text() + \"x\")\nEOF"));
        assert!(wrote("cp /tmp/new.md /office/employees/e1/skills/notes/SKILL.md"));
        assert!(wrote("echo '- A line.' | tee -a /office/employees/e1/skills/notes/SKILL.md"));
        assert!(wrote("rm /office/employees/e1/skills/notes/SKILL.md"));
        assert!(wrote("./check.sh 2> /office/employees/e1/skills/notes/SKILL.md"));
        assert!(wrote("./check.sh &>/office/employees/e1/skills/notes/SKILL.md"));
        assert!(!wrote("grep -n 'café → menu' /office/employees/e1/skills/notes/SKILL.md 2>/dev/null"), "a word in any script reads like any other");
        assert!(!wrote("grep -n write /office/employees/e1/skills/ada-copywriter/SKILL.md"), "the word write alone, in a name or a search, writes nothing");
        assert!(wrote("node -e \"require('fs').writeFileSync('/office/employees/e1/skills/notes/SKILL.md', 'x')\""));
        assert!(wrote("echo '- Order the café menu → Fridays.' >> /office/employees/e1/skills/notes/SKILL.md"));

        let employee_dir = Path::new("/office/employees/e1");
        let read = [call("t1", "Bash", json!({ "command": "grep -n Delivery ../CLAUDE.md" })), result("t1", false)].join("\n");
        assert!(may_have_written(&read, Path::new("/office/employees/CLAUDE.md"), employee_dir), "a guarded file still counts a read");
    }
}
