//! How employees grow: role-skill scaffold, the managed omega-skill-craft skill, skill snapshots and
//! diffs (the raw material of `skill_revisions`), guarded file access, and promotion to the catalog.

use crate::catalog;
use crate::claude::{granted_line, one_line};
use crate::model::*;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

pub const CRAFT_NAME: &str = "omega-skill-craft";
const CRAFT: &str = include_str!("../resources/omega-skill-craft/SKILL.md");
const SNAPSHOT_MAX_BYTES: u64 = 256 * 1024;

/// The employee's own skills. They live outside `.claude/` because Claude Code refuses edits under
/// a project's `.claude/` without an interactive approval, even with allow rules (verified on
/// 2.1.283); `.claude/skills` links here so Claude Code still loads them.
pub fn skills_dir(employee_dir: &Path) -> PathBuf {
    employee_dir.join("skills")
}

pub(crate) fn is_link(p: &Path) -> bool {
    let sym = fs::symlink_metadata(p).map(|m| m.file_type().is_symlink()).unwrap_or(false);
    #[cfg(windows)]
    let sym = sym || junction::exists(p).unwrap_or(false);
    sym
}

fn make_link(real: &Path, link: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    return junction::create(real, link); // junctions need no privileges, unlike symlinks
    #[cfg(unix)]
    return std::os::unix::fs::symlink(real, link);
}

/// Makes `.claude/skills` a link to `skills/`.
pub fn ensure_skill_link(employee_dir: &Path) -> Result<()> {
    let real = skills_dir(employee_dir);
    let link = employee_dir.join(".claude").join("skills");
    fs::create_dir_all(&real)?;
    fs::create_dir_all(employee_dir.join(".claude"))?;
    if is_link(&link) {
        if fs::canonicalize(&link).ok() == fs::canonicalize(&real).ok() {
            return Ok(());
        }
        fs::remove_dir(&link).or_else(|_| fs::remove_file(&link))?;
    } else if link.exists() {
        fs::remove_file(&link)?;
    }
    make_link(&real, &link)?;
    Ok(())
}

/// Lowercase ASCII `[a-z0-9-]` from the name, unique among `taken` (other slugs and catalog names).
pub fn slugify(name: &str, taken: &HashSet<String>) -> String {
    let mut base = String::new();
    for c in name.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            base.push(c);
        } else if !base.ends_with('-') {
            base.push('-');
        }
    }
    let base = base.trim_matches('-');
    let base = if base.is_empty() { "employee" } else { base };
    let free = |s: &str| !taken.contains(s) && s != CRAFT_NAME;
    if free(base) {
        return base.to_string();
    }
    (2..).map(|n| format!("{base}-{n}")).find(|s| free(s)).expect("unbounded")
}

fn yaml_quote(s: &str) -> String {
    format!("\"{}\"", one_line(s).replace('\\', "\\\\").replace('"', "\\\""))
}

/// The role skill a hire starts with, as `scaffold_role_skill` writes it.
pub fn role_skill_text(e: &Employee, granted: &[SkillInfo]) -> String {
    let about = e.description.trim();
    let granted_list = if granted.is_empty() {
        String::new()
    } else {
        let list = granted.iter().map(granted_line).collect::<Vec<_>>().join("\n");
        format!("## Granted skills\n\nCatalog skills you compose by name. Never copy their content.\n\n{list}\n\n")
    };
    format!(
        "---\nname: {slug}\ndescription: {desc}\n---\n\n# {name}, {title}\n\n{about}\n\n\
## What you own\n\n`what-you-own.md` in your folder says what you look after, what good looks like, what you decide alone and what you\n\
ask first. Your handbook shows it at the start of every run. Work from it.\n\n\
## Procedures\n\nYour own procedures are sibling skills named `{slug}-<task>`. List each here with one line on when to\n\
use it. None yet: when you learn a repeatable task, write it as a leaf per `omega-skill-craft` and link it here.\n\n\
{granted_list}## Principles\n\nWhat the person you work for is after in everything you do, in your words. Their own words go in\n\
`examples.md` beside this page, under `## Rules word for word`: open it when a principle here leaves you unsure what they meant.\n\
None yet.\n",
        slug = e.slug,
        desc = yaml_quote(&format!(
            "Role skill for {}, {}. Use at the start of every task to recall what you own, the principles you work by, and which procedure to use.",
            e.name, e.title
        )),
        name = one_line(&e.name),
        title = one_line(&e.title),
    )
}

/// Hire-time scaffold. Never overwrites: after hiring, the role skill belongs to the employee.
pub fn scaffold_role_skill(skills_dir: &Path, e: &Employee, granted: &[SkillInfo]) -> Result<()> {
    let path = skills_dir.join(&e.slug).join("SKILL.md");
    if !path.exists() {
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, role_skill_text(e, granted))?;
    }
    Ok(())
}

pub fn install_craft(skills_dir: &Path) -> Result<()> {
    let dir = skills_dir.join(CRAFT_NAME);
    fs::create_dir_all(&dir)?;
    let path = dir.join("SKILL.md");
    if fs::read_to_string(&path).ok().as_deref() != Some(CRAFT) {
        fs::write(path, CRAFT)?;
    }
    Ok(())
}

/// Text files under the employee's skills, keyed by (skill, relative file), excluding the managed skill.
pub type Snapshot = BTreeMap<(String, String), String>;

/// Every file under `dir`, keyed by its path from there, going into only the folders `enter` accepts by name.
fn walk(dir: &Path, rel: &str, enter: &dyn Fn(&str) -> bool, out: &mut Vec<(String, PathBuf)>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let r = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
        let p = e.path();
        if p.is_dir() {
            if enter(&name) {
                walk(&p, &r, enter, out);
            }
        } else {
            out.push((r, p));
        }
    }
}

pub(crate) fn skill_files(skill_dir: &Path) -> Vec<(String, PathBuf)> {
    let mut v = vec![];
    walk(skill_dir, "", &|_| true, &mut v);
    v.sort();
    v
}

pub(crate) fn skill_dirs(skills_dir: &Path) -> Vec<(String, PathBuf)> {
    let mut v: Vec<(String, PathBuf)> = fs::read_dir(skills_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
        .collect();
    v.sort();
    v
}

/// Folders a skill's scripts fill with dependencies and caches, and data files they write: neither is
/// what the employee wrote, so snapshots leave them out.
const UNRECORDED_DIRS: [&str; 5] = ["node_modules", "__pycache__", ".cache", ".venv", ".git"];
const UNRECORDED_EXTS: [&str; 3] = ["json", "jsonl", "csv"];

/// The files of a skill worth recording: `skill_files` without UNRECORDED_DIRS and data files.
fn recorded_files(skill_dir: &Path) -> Vec<(String, PathBuf)> {
    let mut v = vec![];
    walk(skill_dir, "", &|name| !UNRECORDED_DIRS.contains(&name), &mut v);
    v.retain(|(_, p)| !p.extension().is_some_and(|x| UNRECORDED_EXTS.iter().any(|u| x.eq_ignore_ascii_case(u))));
    v.sort();
    v
}

pub fn snapshot(skills_dir: &Path) -> Snapshot {
    let mut snap = Snapshot::new();
    for (skill, dir) in skill_dirs(skills_dir).into_iter().filter(|(s, _)| s != CRAFT_NAME) {
        for (file, path) in recorded_files(&dir) {
            let small = fs::metadata(&path).map(|m| m.len() < SNAPSHOT_MAX_BYTES).unwrap_or(false);
            if let (true, Ok(text)) = (small, fs::read_to_string(&path)) {
                snap.insert((skill.clone(), file), text);
            }
        }
    }
    snap
}

/// Keeps a snapshot on disk (a JSON list of [skill, file, text]), so a run's edits can still be
/// recorded after a crash.
pub fn save_snapshot(path: &Path, s: &Snapshot) -> std::io::Result<()> {
    let rows: Vec<[&str; 3]> = s.iter().map(|((skill, file), text)| [skill.as_str(), file.as_str(), text.as_str()]).collect();
    fs::write(path, serde_json::to_string(&rows)?)
}

/// A snapshot `save_snapshot` wrote; `None` when it is missing or unreadable.
pub fn load_snapshot(path: &Path) -> Option<Snapshot> {
    let rows: Vec<[String; 3]> = serde_json::from_str(&fs::read_to_string(path).ok()?).ok()?;
    Some(rows.into_iter().map(|[skill, file, text]| ((skill, file), text)).collect())
}

/// The name a tidy's changes to an employee's notes (top-level markdown in `workspace/`) are recorded
/// under, so they can be reviewed and reverted like skill edits. Not a folder, so never a skill name.
pub const NOTES: &str = "@workspace";

/// Top-level markdown files in the employee's `workspace/`, keyed like skill files. Only a tidy records
/// changes to them: ordinary runs rewrite their state files every time, which would drown the history.
pub fn notes_snapshot(workspace: &Path) -> Snapshot {
    let mut snap = Snapshot::new();
    for e in fs::read_dir(workspace).into_iter().flatten().flatten() {
        let (p, name) = (e.path(), e.file_name().to_string_lossy().into_owned());
        let small = fs::metadata(&p).map(|m| m.len() < SNAPSHOT_MAX_BYTES).unwrap_or(false);
        if p.is_file() && small && name.to_lowercase().ends_with(".md") {
            if let Ok(text) = fs::read_to_string(&p) {
                snap.insert((NOTES.to_string(), name), text);
            }
        }
    }
    snap
}

/// Markdown notes anywhere under `workspace/` changed since `since`: (path inside it, when), newest
/// first. Hidden files and folders and `node_modules` are left out.
pub fn changed_notes(workspace: &Path, since: Ts) -> Vec<(String, Ts)> {
    fn walk(dir: &Path, rel: &str, since: Ts, out: &mut Vec<(String, Ts)>) {
        for e in fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || name == "node_modules" {
                continue;
            }
            let r = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            let Ok(meta) = e.metadata() else { continue };
            if meta.is_dir() {
                walk(&e.path(), &r, since, out);
            } else if name.to_lowercase().ends_with(".md") {
                if let Some(at) = meta.modified().ok().map(Ts::from).filter(|at| *at >= since) {
                    out.push((r, at));
                }
            }
        }
    }
    let mut v = vec![];
    walk(workspace, "", since, &mut v);
    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    v
}

/// The company page and what an employee owns are recorded under these names. Only a conversation
/// with the person they all work for changes either, so Undo never overwrites a newer change to them.
pub const COMPANY: &str = "@company";
pub const COMPANY_FILE: &str = "CLAUDE.md";
pub const OWN: &str = "@own";
pub const OWN_FILE: &str = "what-you-own.md";

/// The shared references sit in this folder beside the company page and are recorded under the page's name.
pub const REFERENCES: &str = "references";

pub fn guarded(skill: &str) -> bool {
    skill == COMPANY || skill == OWN
}

/// The company page: a CLAUDE.md above every employee's folder, so Claude Code loads it in every run.
pub fn company_page_path(employees_dir: &Path) -> PathBuf {
    employees_dir.join(COMPANY_FILE)
}

/// The shared references: lines only some employees need on some tasks, opened when the company page says.
pub fn references_dir(employees_dir: &Path) -> PathBuf {
    employees_dir.join(REFERENCES)
}

/// A shared reference's file name: ASCII letters, digits, `-` and `_`, ending `.md`.
pub fn reference_name(name: &str) -> bool {
    name.strip_suffix(".md").is_some_and(|stem| !stem.is_empty() && stem.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
}

const COMPANY_PAGE: &str = "# Company page

Every employee reads this page at the start of every run, so keep it short: one line per fact, and point to where details live instead of copying them. Each subject has one line that says how it is now, and a change rewrites that line. Never write a password, key or account number here. Only the person you all work for changes it: in a conversation, or by accepting a line you propose.

## What we sell

## What we use

Tools, hosting and accounts, and which account to use for what.

## Who to ask

## How things work here

## Voice and style

How we write, one rule per line, with example rewrites in the words of the person you all work for.

## Public copy rules
";

/// Writes the empty company page once. An existing page is never touched.
pub fn seed_company_page(employees_dir: &Path) -> Result<()> {
    let path = company_page_path(employees_dir);
    if !path.exists() {
        fs::write(path, COMPANY_PAGE)?;
    }
    Ok(())
}

/// Where a recorded file lives: a skill file under `skills/`, a notes file under `workspace/`, the
/// company page and its shared references above the employee's folder, or what they own in it.
pub fn recorded_path(employee_dir: &Path, skill: &str, file: &str) -> Result<PathBuf> {
    if guarded(skill) {
        let reference = file.strip_prefix("references/").filter(|name| skill == COMPANY && reference_name(name));
        let (want, dir) = if skill == COMPANY { (COMPANY_FILE, employee_dir.parent()) } else { (OWN_FILE, Some(employee_dir)) };
        return match (dir, reference) {
            (Some(dir), Some(name)) => Ok(references_dir(dir).join(name)),
            (Some(dir), None) if file == want => Ok(dir.join(file)),
            _ => Err(AppError::invalid(format!("invalid file '{skill}/{file}'"))),
        };
    }
    if skill == NOTES {
        if !safe_segment(file) {
            return Err(AppError::invalid(format!("invalid notes file '{file}'")));
        }
        return Ok(employee_dir.join("workspace").join(file));
    }
    resolve(&skills_dir(employee_dir), skill, file)
}

/// Only regular files inside the employee's own skill tree can be supplied
/// to Codex. In particular, a link cannot turn the office into a file reader.
pub(crate) fn instruction_path(employee: &Path, skill: &str, file: &str) -> Result<PathBuf> {
    let root = skills_dir(employee);
    let path = resolve(&root, skill, file)?;
    if path.ancestors().take_while(|p| *p != employee).any(is_link) || !path.is_file() {
        return Err(AppError::invalid(format!("Missing or linked skill file {skill}/{file}")));
    }
    Ok(fs::canonicalize(path)?)
}

/// Writes (`Some`) or deletes (`None`) a recorded file. Deleting a notes or guarded file never removes
/// the folder it sits in. A link in a notes or guarded file's place, or in place of the references folder,
/// is replaced, never written through: a run could have aimed it at any file.
pub fn write_recorded(path: &Path, skill: &str, text: Option<&str>) -> Result<()> {
    if skill != NOTES && !guarded(skill) {
        return write_file(path, text);
    }
    if let Some(dir) = path.parent().filter(|d| skill == COMPANY && d.file_name().is_some_and(|n| n == REFERENCES)) {
        if is_link(dir) {
            fs::remove_file(dir)?;
        }
        fs::create_dir_all(dir)?;
    }
    let link = is_link(path);
    if link || (text.is_none() && path.exists()) {
        fs::remove_file(path)?;
    }
    if let Some(t) = text {
        fs::write(path, t)?;
    }
    Ok(())
}

/// The company page, its shared references and what the employee owns, keyed like skill files, each only
/// while it exists. No size cap: a page too large to read would look missing, and putting that back would
/// delete it. Kept apart from the skills snapshot: a run that should not change them has its change put back
/// instead of recorded.
pub fn guarded_snapshot(employee_dir: &Path) -> Snapshot {
    let mut snap = Snapshot::new();
    let mut files = vec![(COMPANY, COMPANY_FILE.to_string()), (OWN, OWN_FILE.to_string())];
    files.extend(employee_dir.parent().map(reference_names).unwrap_or_default().into_iter().map(|n| (COMPANY, format!("{REFERENCES}/{n}"))));
    for (skill, file) in files {
        if let Some(text) = recorded_path(employee_dir, skill, &file).ok().and_then(|p| read_guarded(&p)) {
            snap.insert((skill.to_string(), file), text);
        }
    }
    snap
}

/// A guarded file's text. A link reads as missing, so its target is never quoted and a put-back replaces it with the file.
pub(crate) fn read_guarded(path: &Path) -> Option<String> {
    fs::symlink_metadata(path).ok().filter(|m| m.is_file()).and_then(|_| fs::read_to_string(path).ok())
}

/// The names of the shared references on disk. A link in the folder's place holds none.
pub(crate) fn reference_names(employees_dir: &Path) -> Vec<String> {
    let dir = references_dir(employees_dir);
    if !fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
        return vec![];
    }
    let names = fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|e| e.file_name().into_string().ok());
    names.filter(|n| reference_name(n)).collect()
}

/// Which shared references on disk a reference name means: names compared without regard to case, since a disk
/// that ignores case opens `Forums.md` as `forums.md`, so the office keeps one keeper record per file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReferenceMatch {
    /// Exactly one file, by its name on disk.
    One(String),
    /// No file.
    None,
    /// More than one file, as on a disk that tells case apart, by their names on disk.
    Many(Vec<String>),
}

/// Which of `names` (the file names on disk) the reference name `name` means, compared without regard to case. Pure.
pub fn match_reference(names: &[String], name: &str) -> ReferenceMatch {
    let mut found: Vec<String> = names.iter().filter(|n| n.eq_ignore_ascii_case(name)).cloned().collect();
    found.sort();
    found.dedup();
    match found.len() {
        0 => ReferenceMatch::None,
        1 => ReferenceMatch::One(found.remove(0)),
        _ => ReferenceMatch::Many(found),
    }
}

/// Which shared reference on disk under `employees_dir` the reference name `name` means, read from a listing of the
/// references folder (`match_reference`). Every read and write of a keeper record goes through it.
pub fn resolve_reference(employees_dir: &Path, name: &str) -> ReferenceMatch {
    match_reference(&reference_names(employees_dir), name)
}

/// The shared references as they are now, by file name.
pub fn references(employees_dir: &Path) -> BTreeMap<String, String> {
    let dir = references_dir(employees_dir);
    reference_names(employees_dir).into_iter().filter_map(|n| Some((n.clone(), read_guarded(&dir.join(&n))?))).collect()
}

/// A shared reference split into its front matter (the opening `---` line through the closing one) and the rest.
/// Without a closed block at the very top, the front matter is empty and the rest is all of `text`. Pure.
pub fn front_matter(text: &str) -> (&str, &str) {
    let mut lines = text.split_inclusive('\n');
    let Some(first) = lines.next().filter(|l| l.trim_end() == "---") else { return ("", text) };
    let mut end = first.len();
    for line in lines {
        end += line.len();
        if line.trim_end() == "---" {
            return text.split_at(end);
        }
    }
    ("", text)
}

/// The slug of the employee who keeps a shared reference, from `keeper: <slug>` in its front matter, in lower case:
/// slugs are, and the key and slug match whatever their case. Pure.
pub fn reference_keeper(text: &str) -> Option<String> {
    let (front, _) = front_matter(text);
    let value = |l: &str| l.split_once(':').filter(|(key, _)| key.trim().eq_ignore_ascii_case("keeper")).map(|(_, v)| v.trim().trim_matches(['"', '\'']).to_lowercase());
    front.lines().find_map(value).filter(|k| !k.is_empty())
}

#[derive(Clone)]
pub struct FileChange {
    pub change: SkillChange,
    pub before: Option<String>,
    pub after: Option<String>,
}

/// The change from `before` to `after` of one file (`None` is a missing file), or `None` when they are the same.
pub fn file_change(skill: &str, file: &str, before: Option<String>, after: Option<String>) -> Option<FileChange> {
    let change = match (&before, &after) {
        (None, Some(_)) => ChangeKind::Added,
        (Some(_), None) => ChangeKind::Removed,
        (Some(x), Some(y)) if x != y => ChangeKind::Modified,
        _ => return None,
    };
    Some(FileChange { change: SkillChange { skill: skill.into(), file: file.into(), change }, before, after })
}

pub fn diff(before: &Snapshot, after: &Snapshot) -> Vec<FileChange> {
    let keys: std::collections::BTreeSet<&(String, String)> = before.keys().chain(after.keys()).collect();
    keys.into_iter().filter_map(|k| file_change(&k.0, &k.1, before.get(k).cloned(), after.get(k).cloned())).collect()
}

pub fn revision(fc: FileChange, run_id: Option<String>, at: Ts) -> SkillRevision {
    SkillRevision {
        change: fc.change,
        id: uuid::Uuid::new_v4().to_string(),
        run_id,
        at,
        before: fc.before,
        after: fc.after,
    }
}

fn safe_segment(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && !s.contains([':', '/', '\\'])
        && matches!(Path::new(s).components().next(), Some(Component::Normal(_)))
        && Path::new(s).components().count() == 1
}

/// Resolves `<skills_dir>/<skill>/<file>`, refusing anything that could leave the skill folder.
fn resolve(skills_dir: &Path, skill: &str, file: &str) -> Result<PathBuf> {
    let bad = || AppError::invalid(format!("invalid skill path '{skill}/{file}'"));
    if !safe_segment(skill) {
        return Err(bad());
    }
    let parts: Vec<&str> = file.split(['/', '\\']).collect();
    if parts.iter().any(|p| !safe_segment(p)) {
        return Err(bad());
    }
    let mut p = skills_dir.join(skill);
    for part in parts {
        p.push(part);
    }
    Ok(p)
}

/// Writes (`Some`) or deletes (`None`) a skill file, removing the skill folder once it is empty.
fn write_file(path: &Path, text: Option<&str>) -> Result<()> {
    match text {
        Some(t) => {
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(path, t)?;
        }
        None => {
            if path.exists() {
                fs::remove_file(path)?;
            }
            let mut dir = path.parent();
            while let Some(d) = dir {
                if d.file_name().map(|n| n == "skills").unwrap_or(true) || fs::remove_dir(d).is_err() {
                    break;
                }
                dir = d.parent();
            }
        }
    }
    Ok(())
}

/// The employee's skills: role first, then leaves by name, the managed skill last.
pub fn own_skills(skills_dir: &Path, slug: &str) -> Vec<OwnSkill> {
    let mut v: Vec<OwnSkill> = skill_dirs(skills_dir)
        .into_iter()
        .map(|(name, dir)| {
            let files = skill_files(&dir);
            let updated = files
                .iter()
                .filter_map(|(_, p)| fs::metadata(p).and_then(|m| m.modified()).ok())
                .max()
                .map(Ts::from)
                .unwrap_or_default();
            OwnSkill {
                description: catalog::read_skill(&dir).map(|s| s.1).unwrap_or_default(),
                role: name == slug,
                managed: name == CRAFT_NAME,
                files: files.into_iter().map(|f| f.0).collect(),
                updated_at: updated,
                name,
            }
        })
        .collect();
    v.sort_by_key(|s| (!s.role, s.managed, s.name.clone()));
    v
}

/// Folder and frontmatter names of the employee's skills.
pub fn own_skill_names(skills_dir: &Path) -> HashSet<String> {
    let mut names = HashSet::new();
    for (name, dir) in skill_dirs(skills_dir) {
        if let Some((n, _)) = catalog::read_skill(&dir) {
            names.insert(n);
        }
        names.insert(name);
    }
    names
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for (rel, path) in skill_files(from) {
        let dest = to.join(&rel);
        fs::create_dir_all(dest.parent().unwrap())?;
        fs::copy(path, dest)?;
    }
    Ok(())
}

// ---------------------------------------------------------------- importing and organizing

/// Where imported skills wait to be organized. Outside `skills/`, so Claude Code never loads a
/// copy that still shares its name with your original.
pub fn imports_dir(employee_dir: &Path) -> PathBuf {
    employee_dir.join("imports")
}

/// Copies a catalog skill folder, scripts and all, into `imports/<name>`.
pub fn stage_import(imports: &Path, from: &Path, name: &str) -> Result<()> {
    if !safe_segment(name) {
        return Err(AppError::invalid(format!("invalid skill name '{name}'")));
    }
    let dest = imports.join(name);
    if dest.exists() {
        return Err(AppError::conflict(format!("'{name}' is already waiting to be organized")));
    }
    copy_dir(from, &dest)
}

pub fn staged_imports(imports: &Path) -> Vec<StagedImport> {
    skill_dirs(imports)
        .into_iter()
        .map(|(name, dir)| StagedImport {
            description: catalog::read_skill(&dir).map(|s| s.1).unwrap_or_default(),
            files: skill_files(&dir).into_iter().map(|f| f.0).collect(),
            name,
        })
        .collect()
}

/// Copies every staged import under `dest`, so reverting an Organize run can put them back.
pub fn backup_imports(imports: &Path, dest: &Path) -> Result<()> {
    for (name, dir) in skill_dirs(imports) {
        if !dest.join(&name).exists() {
            copy_dir(&dir, &dest.join(&name))?;
        }
    }
    Ok(())
}

/// Restores backed-up imports that are neither staged nor in the family any more.
pub fn restore_imports(backup: &Path, imports: &Path, names: &[String], skills_dir: &Path) -> Result<()> {
    for name in names {
        let (src, dest) = (backup.join(name), imports.join(name));
        if src.is_dir() && !dest.exists() && !skills_dir.join(name).exists() {
            copy_dir(&src, &dest)?;
        }
    }
    Ok(())
}

/// `<slug>-<words>`: lowercase ASCII words joined by single hyphens.
fn family_name_ok(slug: &str, name: &str) -> bool {
    let Some(rest) = name.strip_prefix(slug).and_then(|r| r.strip_prefix('-')) else { return false };
    name.len() <= 64 && !rest.is_empty() && rest.split('-').all(|w| !w.is_empty() && w.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()))
}

/// Sets the frontmatter `name`, adding frontmatter when the file has none.
fn with_name(text: &str, name: &str) -> String {
    let body = text.trim_start_matches('\u{feff}');
    let Some(rest) = body.strip_prefix("---\n").or_else(|| body.strip_prefix("---\r\n")) else {
        return format!("---\nname: {name}\n---\n\n{body}");
    };
    let mut lines: Vec<String> = vec![];
    let mut done = false;
    let mut in_fm = true;
    for line in rest.split_inclusive('\n') {
        if in_fm && line.trim_end() == "---" {
            if !done {
                lines.push(format!("name: {name}\n"));
                done = true;
            }
            in_fm = false;
        } else if in_fm && !done && line.starts_with("name:") {
            lines.push(format!("name: {name}\n"));
            done = true;
            continue;
        }
        lines.push(line.to_string());
    }
    format!("---\n{}", lines.concat())
}

/// Finds `name` among the staged imports first, then the family. The role skill and the managed
/// skill never move.
fn movable(skills_dir: &Path, imports: &Path, slug: &str, name: &str) -> Result<PathBuf> {
    if !safe_segment(name) {
        return Err(AppError::invalid(format!("invalid skill name '{name}'")));
    }
    if name == CRAFT_NAME || name == slug {
        return Err(AppError::invalid(format!("'{name}' cannot be moved or retired")));
    }
    [imports.join(name), skills_dir.join(name)]
        .into_iter()
        .find(|d| d.is_dir())
        .ok_or_else(|| AppError::not_found(format!("no skill '{name}' in imports/ or in your skills")))
}

/// Moves a staged import or one of the employee's skills to `skills/<to>`, whole folder, and sets
/// its frontmatter name.
pub fn move_skill(skills_dir: &Path, imports: &Path, slug: &str, from: &str, to: &str) -> Result<PathBuf> {
    let src = movable(skills_dir, imports, slug, from)?;
    if !family_name_ok(slug, to) {
        return Err(AppError::invalid(format!("'{to}' is not a family name: use {slug}-<task>, lowercase words joined by hyphens")));
    }
    let dest = skills_dir.join(to);
    if dest.exists() {
        return Err(AppError::conflict(format!("you already have a skill named '{to}'")));
    }
    fs::rename(&src, &dest)?;
    let md = dest.join("SKILL.md");
    if let Ok(text) = fs::read_to_string(&md) {
        fs::write(&md, with_name(&text, to))?;
    }
    Ok(dest)
}

/// Moves a staged import or one of the employee's skills out of the way, into `archive/<name>`.
pub fn retire_skill(skills_dir: &Path, imports: &Path, slug: &str, name: &str, archive: &Path) -> Result<()> {
    let src = movable(skills_dir, imports, slug, name)?;
    let dest = (1..).map(|n| if n == 1 { archive.join(name) } else { archive.join(format!("{name}-{n}")) }).find(|d| !d.exists()).expect("unbounded");
    fs::create_dir_all(archive)?;
    if fs::rename(&src, &dest).is_err() {
        copy_dir(&src, &dest)?;
        fs::remove_dir_all(&src)?;
    }
    Ok(())
}

/// Copies an employee skill into the user's Claude Code skills, where it joins the catalog.
pub fn promote(skills_dir: &Path, skill: &str, config_dir: &Path, catalog: &[SkillInfo]) -> Result<SkillInfo> {
    let src = resolve(skills_dir, skill, "SKILL.md")?;
    if skill == CRAFT_NAME {
        return Err(AppError::invalid("omega-skill-craft is managed by OmegaStar"));
    }
    let Some((name, _)) = catalog::read_skill(src.parent().unwrap()) else {
        return Err(AppError::not_found(format!("skill '{skill}' has no SKILL.md")));
    };
    let dest = config_dir.join("skills").join(skill);
    if dest.exists() || catalog.iter().any(|s| s.name == name || s.name == skill) {
        return Err(AppError::conflict(format!("a skill named '{skill}' already exists in Claude Code")));
    }
    copy_dir(src.parent().unwrap(), &dest)?;
    let (name, description) = catalog::read_skill(&dest).unwrap_or((skill.to_string(), String::new()));
    Ok(SkillInfo { id: format!("user:{name}"), name, description, source: SkillSource::User, skills: None })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("omegastar-own-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A reference name matches the file names on disk without regard to case: one, none, or more than one.
    #[test]
    fn a_reference_name_matches_the_names_on_disk_whatever_their_case() {
        let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(match_reference(&names(&["forums.md", "cafe.md"]), "Forums.md"), ReferenceMatch::One("forums.md".into()));
        assert_eq!(match_reference(&names(&["forums.md"]), "forums.md"), ReferenceMatch::One("forums.md".into()));
        assert_eq!(match_reference(&names(&["forums.md"]), "posts.md"), ReferenceMatch::None);
        let two = ReferenceMatch::Many(names(&["Forums.md", "forums.md"]));
        for name in ["forums.md", "Forums.md", "FORUMS.MD"] {
            assert_eq!(match_reference(&names(&["forums.md", "Forums.md", "cafe.md"]), name), two, "{name}");
        }
    }

    #[test]
    fn a_reference_names_its_keeper_only_in_closed_front_matter_at_the_top() {
        let kept = "---\nkeeper: zoë\n---\n- Café orders go out Mondays (Zoë, 2 Nov 2026)\n";
        assert_eq!(front_matter(kept), ("---\nkeeper: zoë\n---\n", "- Café orders go out Mondays (Zoë, 2 Nov 2026)\n"));
        assert_eq!(reference_keeper(kept).as_deref(), Some("zoë"));
        assert_eq!(reference_keeper("---\r\nkeeper: \"ada\"\r\n---\r\n- A line.\r\n").as_deref(), Some("ada"));
        assert_eq!(reference_keeper("---\nKeeper: Zoë\n---\n").as_deref(), Some("zoë"), "the key and the slug in any case");
        assert_eq!(reference_keeper("---\nkeeper: ADA\n---\n").as_deref(), Some("ada"));
        assert_eq!(reference_keeper("---\nkeepers: ada\n---\n"), None, "another key");
        let open = "---\nkeeper: ada\n- Never closed.\n";
        assert_eq!(front_matter(open), ("", open), "an unclosed block is content");
        assert_eq!(reference_keeper(open), None);
        assert_eq!(reference_keeper("- A line.\n---\nkeeper: ada\n---\n"), None, "only at the very top");
        assert_eq!(reference_keeper("---\nkeeper:\n---\n"), None, "a blank keeper is none");
    }

    #[test]
    fn the_skill_craft_has_no_em_dash() {
        assert!(!CRAFT.contains('\u{2014}'));
    }

    #[test]
    fn company_page_is_seeded_once() {
        let dir = temp_dir();
        seed_company_page(&dir).unwrap();
        assert_eq!(fs::read_to_string(company_page_path(&dir)).unwrap(), COMPANY_PAGE);
        let at = |heading: &str| COMPANY_PAGE.find(heading).unwrap_or_else(|| panic!("{heading}: {COMPANY_PAGE}"));
        assert!(at("## What we sell\n") < at("## What we use\n") && at("## What we use\n") < at("## Who to ask\n"), "{COMPANY_PAGE}");
        assert!(at("## How things work here\n") < at("## Voice and style\n") && at("## Voice and style\n") < at("## Public copy rules\n"), "{COMPANY_PAGE}");
        assert!(!COMPANY_PAGE.contains('\u{2014}'));
        assert!(COMPANY_PAGE.contains("Each subject has one line that says how it is now, and a change rewrites that line."), "{COMPANY_PAGE}");
        assert!(!COMPANY_PAGE.contains("## Right now") && !COMPANY_PAGE.contains("## Decisions") && !COMPANY_PAGE.contains("newest first"), "no log sections: {COMPANY_PAGE}");
        let mine = "# Company page\n\n## What we sell\n\nGarden tools.\n";
        fs::write(company_page_path(&dir), mine).unwrap();
        seed_company_page(&dir).unwrap();
        assert_eq!(fs::read(company_page_path(&dir)).unwrap(), mine.as_bytes(), "an existing page is left byte for byte");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn changed_notes_are_markdown_outside_hidden_and_dependency_folders() {
        let dir = temp_dir();
        for f in ["brief.md", "notes/log.md", "data.csv", "node_modules/pkg/README.md", ".cache/old.md", ".hidden.md"] {
            let p = dir.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, "x").unwrap();
        }
        let since = Ts::from(std::time::SystemTime::now() - std::time::Duration::from_secs(60));
        let mut names: Vec<String> = changed_notes(&dir, since).into_iter().map(|(f, _)| f).collect();
        names.sort();
        assert_eq!(names, ["brief.md", "notes/log.md"]);
        assert!(changed_notes(&dir, Ts::from(std::time::SystemTime::now() + std::time::Duration::from_secs(60))).is_empty(), "older than since");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn guarded_files_have_one_place_each() {
        let employee = Path::new("/office/employees/e1");
        assert_eq!(recorded_path(employee, COMPANY, COMPANY_FILE).unwrap(), Path::new("/office/employees/CLAUDE.md"));
        assert_eq!(recorded_path(employee, OWN, OWN_FILE).unwrap(), Path::new("/office/employees/e1/what-you-own.md"));
        assert_eq!(recorded_path(employee, COMPANY, "references/forums_2.md").unwrap(), Path::new("/office/employees/references/forums_2.md"));
        let bad = ["references/../CLAUDE.md", "references/a/b.md", "references/.md", "references/notes.txt", "references/café.md", "references/"];
        for (skill, file) in [(COMPANY, "x.md"), (COMPANY, "../CLAUDE.md"), (OWN, "../what-you-own.md"), (OWN, COMPANY_FILE), (OWN, "references/x.md"), (NOTES, "../state.md")].into_iter().chain(bad.map(|f| (COMPANY, f))) {
            assert!(recorded_path(employee, skill, file).is_err(), "{skill}/{file}");
        }
        assert!(guarded(COMPANY) && guarded(OWN) && !guarded(NOTES) && !guarded("ada"));
    }

    #[test]
    fn resolve_refuses_paths_that_leave_the_skill() {
        let root = temp_dir();
        let (skills, imports, archive, from) = (root.join("skills"), root.join("imports"), root.join("archive"), root.join("catalog-pdf"));
        fs::create_dir_all(&from).unwrap();
        fs::write(from.join("SKILL.md"), "---\nname: pdf\n---\n").unwrap();
        for name in ["..", ".", "", "a/b", "a\\b", "C:x", "/abs"] {
            assert_eq!(resolve(&skills, name, "SKILL.md").unwrap_err().code, ErrorCode::Invalid, "skill {name:?}");
            assert_eq!(stage_import(&imports, &from, name).unwrap_err().code, ErrorCode::Invalid, "import {name:?}");
            assert_eq!(retire_skill(&skills, &imports, "ada", name, &archive).unwrap_err().code, ErrorCode::Invalid, "retire {name:?}");
            assert_eq!(recorded_path(&root, NOTES, name).unwrap_err().code, ErrorCode::Invalid, "notes {name:?}");
        }
        for file in ["..", "../x", "a/../../x", "a\\..\\x", "", ".", "/etc/hosts", "C:x", "a//b"] {
            assert_eq!(resolve(&skills, "ada-pdf", file).unwrap_err().code, ErrorCode::Invalid, "file {file:?}");
        }
        assert_eq!(resolve(&skills, "ada-pdf", "scripts\\run.sh").unwrap(), skills.join("ada-pdf").join("scripts").join("run.sh"));
        stage_import(&imports, &from, "pdf").unwrap();
        assert!(imports.join("pdf").join("SKILL.md").is_file());
        assert!(!archive.exists(), "nothing was retired");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn guarded_snapshot_reads_the_page_and_what_they_own() {
        let root = temp_dir();
        let employee = root.join("e1");
        fs::create_dir_all(&employee).unwrap();
        assert!(guarded_snapshot(&employee).is_empty(), "neither file exists yet");
        fs::write(company_page_path(&root), "# Company page\n").unwrap();
        fs::write(employee.join(OWN_FILE), "The weekly signups.\n").unwrap();
        fs::write(employee.join(COMPANY_FILE), "# Handbook\n").unwrap();
        let snap = guarded_snapshot(&employee);
        assert_eq!(snap.len(), 2, "the employee's own handbook is not guarded");
        assert_eq!(snap[&(COMPANY.to_string(), COMPANY_FILE.to_string())], "# Company page\n");
        assert_eq!(snap[&(OWN.to_string(), OWN_FILE.to_string())], "The weekly signups.\n");
        let large = "- A line about the company.\n".repeat(SNAPSHOT_MAX_BYTES as usize / 10);
        fs::write(company_page_path(&root), &large).unwrap();
        assert_eq!(guarded_snapshot(&employee)[&(COMPANY.to_string(), COMPANY_FILE.to_string())], large, "a large page is not taken for a missing one");
        fs::create_dir_all(references_dir(&root).join("sub.md")).unwrap();
        fs::write(references_dir(&root).join("forums.md"), "- Café rule.\n").unwrap();
        fs::write(references_dir(&root).join("notes.txt"), "Not a reference.\n").unwrap();
        let snap = guarded_snapshot(&employee);
        assert_eq!(snap.len(), 3, "a folder or a file not named like a reference is not one: {:?}", snap.keys());
        assert_eq!(snap[&(COMPANY.to_string(), "references/forums.md".to_string())], "- Café rule.\n");
        assert_eq!(references(&root), BTreeMap::from([("forums.md".to_string(), "- Café rule.\n".to_string())]));
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_guarded_file_turned_into_a_link_is_put_back_without_touching_its_target() {
        let root = temp_dir();
        let employee = root.join("e1");
        fs::create_dir_all(&employee).unwrap();
        let target = root.join("zshrc");
        fs::write(&target, "export SECRET=1\n").unwrap();
        let own = employee.join(OWN_FILE);
        std::os::unix::fs::symlink(&target, &own).unwrap();
        assert!(!guarded_snapshot(&employee).contains_key(&(OWN.to_string(), OWN_FILE.to_string())), "the target is not read");
        write_recorded(&own, OWN, Some("The weekly signups.\n")).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "export SECRET=1\n", "the target is untouched");
        assert!(!is_link(&own));
        assert_eq!(fs::read_to_string(&own).unwrap(), "The weekly signups.\n");
        fs::remove_file(&own).unwrap();
        std::os::unix::fs::symlink(root.join("gone"), &own).unwrap();
        write_recorded(&own, OWN, None).unwrap();
        assert!(!is_link(&own), "a dangling link is removed too");
        let elsewhere = root.join("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        fs::write(elsewhere.join("x.md"), "Not ours.\n").unwrap();
        std::os::unix::fs::symlink(&elsewhere, references_dir(&root)).unwrap();
        assert!(references(&root).is_empty(), "a folder link is not read through");
        let reference = recorded_path(&employee, COMPANY, "references/x.md").unwrap();
        write_recorded(&reference, COMPANY, Some("- Ours.\n")).unwrap();
        assert_eq!(fs::read_to_string(elsewhere.join("x.md")).unwrap(), "Not ours.\n", "the link's target is untouched");
        assert_eq!(references(&root)["x.md"], "- Ours.\n");
        let _ = fs::remove_dir_all(&root);
    }
}
