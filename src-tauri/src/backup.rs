//! Office backups: one zip of the office folder per backup, with a consistent database snapshot in
//! place of the live `office.db`, read back whole before it is kept, and pruned to the newest few plus one a week
//! for the past 4 weeks. What can be rebuilt (dependencies, builds and app installers) is left out, except in an
//! employee's `records/`, which goes in whole. File work only; the Office decides when.

use crate::model::*;
use crate::office::RUNNING_MARKER;
use crate::remote::store as remote;
use crate::own_skills;
use crate::store::{BACKUP_STATUS, DB_FILE};
use chrono::{DateTime, Datelike, Duration, Local, NaiveDateTime, Timelike};
use rusqlite::{Connection, OpenFlags};
use std::collections::hash_map::DefaultHasher;
use std::fs::{self, File};
use std::hash::{Hash, Hasher};
use std::io::{BufWriter, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

const PREFIX: &str = "OmegaStar-backup-";
const EXT: &str = ".zip";
const STAMP: &str = "%Y%m%d-%H%M%S";
/// A backup being written; renamed to its final name only once complete.
pub const PARTIAL: &str = ".partial";
/// The live database and its journals. The snapshot goes in as `office.db` instead.
const DB_FILES: [&str; 4] = ["office.db", "office.db-wal", "office.db-shm", "office.db-journal"];
/// Each employee's folder (skills, notes, workspace), which every restorable backup holds.
const EMPLOYEES: &str = "employees";
/// Backed up, but it changes on its own every session, so the fingerprint ignores it.
const LOG: &str = "omega.log";
/// App installers, by extension: they can be downloaded or built again.
const INSTALLERS: [&str; 11] = ["dmg", "pkg", "exe", "msi", "AppImage", "deb", "rpm", "snap", "apk", "aab", "ipa"];
/// Dependency, build and cache folders, left out wherever they are in the office folder.
const BULK_DIRS: [&str; 12] = ["node_modules", "target", ".gradle", "DerivedData", "Pods", "__pycache__", ".venv", ".cache", ".next", ".turbo", "build", "dist"];
const LEFT_OUT_NOTE: &str = "App installers and bundles, Python environments, and dependency, build and cache folders (such as node_modules, target, build and dist) are not in this backup, unless an employee keeps them as a record.";
const GB: u64 = 1024 * 1024 * 1024;
pub const RESTORE_STEPS: &str = "Quit OmegaStar from the tray, replace the contents of the office folder with the contents \
of this zip, then start OmegaStar. If you excluded proxy keys, enter them again in Settings.";

impl From<zip::result::ZipError> for AppError {
    fn from(e: zip::result::ZipError) -> Self {
        AppError::internal(format!("zip: {e}"))
    }
}

pub fn file_name(at: DateTime<Local>) -> String {
    format!("{PREFIX}{}{EXT}", at.format(STAMP))
}

/// The time a backup was taken, read from its file name; `None` for a name that isn't a finished backup's.
fn taken_at(name: &str) -> Option<NaiveDateTime> {
    let stamp = name.strip_prefix(PREFIX)?.strip_suffix(EXT)?;
    if stamp.len() != 15 {
        return None;
    }
    NaiveDateTime::parse_from_str(stamp, STAMP).ok()
}

/// Whether `name` is a finished backup's file name.
fn is_backup_name(name: &str) -> bool {
    taken_at(name).is_some()
}

/// When the next automatic backup is due: an interval after the last success or the last check that
/// found nothing changed, but no sooner than an hour (or the interval, if shorter) after a failed
/// attempt. `None` when backups are off.
pub fn next_at(freq: BackupFrequency, st: &BackupStatus, now: Ts) -> Option<Ts> {
    let interval = freq.interval()?;
    // A clock set far back would otherwise hold backups off until it caught up.
    let due = st.last_at.max(st.checked_at).map(|t| t + interval).filter(|t| *t <= now + interval);
    let retry = st.last_error.as_ref().and(st.last_attempt_at).map(|t| t + interval.min(Duration::hours(1)));
    Some(match (due, retry) {
        (Some(d), Some(r)) => d.max(r),
        (d, r) => d.or(r).unwrap_or(now),
    })
}

pub fn is_due(freq: BackupFrequency, st: &BackupStatus, now: Ts) -> bool {
    next_at(freq, st, now).is_some_and(|t| t <= now)
}

/// The existing part of `p` resolved (symlinks, case, 8.3 names), with the rest appended as given.
pub(crate) fn resolved(p: &Path) -> PathBuf {
    let mut rest = Vec::new();
    let mut cur = p;
    loop {
        if let Ok(c) = fs::canonicalize(cur) {
            return rest.iter().rev().fold(c, |acc, part| acc.join(part));
        }
        match (cur.parent(), cur.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_os_string());
                cur = parent;
            }
            _ => return p.to_path_buf(),
        }
    }
}

/// Checks a backup folder: a full path, outside the office folder. It need not exist yet.
pub fn validate_dir(dir: &str, data_dir: &Path) -> Result<PathBuf> {
    let d = dir.trim();
    if d.is_empty() {
        return Err(AppError::invalid("Choose a folder for backups."));
    }
    let p = PathBuf::from(d);
    if !p.is_absolute() {
        return Err(AppError::invalid("The backup folder must be a full path, like C:\\Backups."));
    }
    if resolved(&p).starts_with(resolved(data_dir)) {
        return Err(AppError::invalid("Choose a backup folder outside the office folder, so backups survive if it's lost."));
    }
    Ok(p)
}

/// Whether the last backup already holds the office as `fingerprint` says it is, and is still in the
/// folder backups now go to: a new folder, or a deleted zip, needs a fresh backup.
pub fn up_to_date(st: &BackupStatus, fingerprint: &str, dir: &str, data_dir: &Path) -> bool {
    let in_place = |f: &Path| f.is_file() && validate_dir(dir, data_dir).is_ok_and(|d| f.parent() == Some(d.as_path()));
    st.skipped == 0 && st.last_error.is_none() && st.fingerprint.as_deref() == Some(fingerprint) && st.last_file.as_deref().map(Path::new).is_some_and(in_place)
}

/// The alert for automatic backups that keep failing: up once the office's last good backup is older than the
/// copies kept cover (`keep` intervals), or at once when there never was one. A due check that found nothing changed
/// since the last backup counts as good, so an office left alone for days is not flagged on its first failure.
/// `None` while backups are off or the last attempt worked; whether the office is a sandbox is the Office's to say.
pub fn alert(settings: &BackupSettings, st: &BackupStatus, now: Ts) -> Option<Alert> {
    let interval = settings.frequency.interval()?;
    let error = st.last_error.clone()?;
    let good = st.last_at.max(st.checked_at);
    let since = match good {
        Some(t) => t.checked_add_signed(interval.checked_mul(i32::try_from(settings.keep).ok()?)?)?,
        None => st.last_attempt_at?,
    };
    (good.is_none() || now > since).then_some(Alert::Backup { since, last_at: good, error })
}

/// What the pop-up says when backups stop working: when the last good one was, in calendar days where `now`
/// is, then why.
pub fn alert_body<Z: chrono::TimeZone>(last_at: Option<Ts>, error: &str, now: DateTime<Z>) -> String {
    let when = match last_at.map(|t| (now.date_naive() - t.with_timezone(&now.timezone()).date_naive()).num_days()) {
        None => "No backup yet.".to_string(),
        Some(n) if n <= 0 => "Last good backup today.".to_string(),
        Some(1) => "Last good backup yesterday.".to_string(),
        Some(n) => format!("Last good backup {n} days ago."),
    };
    let stop = if error.ends_with(['.', '!', '?']) { "" } else { "." };
    format!("{when} {error}{stop}")
}

/// The name of the drive `dir` is on when that drive isn't there: `/Volumes/<name>` on a Mac, or a drive root
/// such as `E:\` on Windows. `exists` says whether a path is there. `None` for any other folder.
pub fn missing_drive(dir: &str, exists: impl Fn(&Path) -> bool) -> Option<String> {
    let b = dir.as_bytes();
    let (root, name) = if let Some(rest) = dir.strip_prefix("/Volumes/") {
        let name = rest.split('/').next().filter(|n| !n.is_empty())?;
        (format!("/Volumes/{name}"), name.to_string())
    } else if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/') {
        (dir[..3].to_string(), format!("{}:", dir[..1].to_ascii_uppercase()))
    } else {
        return None;
    };
    (!exists(Path::new(&root))).then_some(name)
}

/// Makes the backup folder if need be. On a drive that isn't connected it says so in plain words, rather
/// than making the folder on this computer's own disk in its place or failing with a system error.
pub fn make_dir(dir: &Path) -> Result<()> {
    if let Some(drive) = missing_drive(&dir.to_string_lossy(), Path::exists) {
        return Err(AppError::invalid(format!(
            "The drive {drive} isn't connected, so OmegaStar can't reach the backup folder. Connect it and backups carry on by themselves."
        )));
    }
    fs::create_dir_all(dir).map_err(|e| AppError::invalid(format!("Could not create the backup folder {}: {e}", dir.display())))
}

#[derive(Debug, Default)]
pub struct Summary {
    pub files: u64,
    /// Files or folders that couldn't be read and were left out.
    pub skipped: u32,
    /// Installers and build folders left out on purpose.
    pub left_out: u32,
    /// The zip's size.
    pub bytes: u64,
}

fn options(meta: Option<&fs::Metadata>) -> SimpleFileOptions {
    let mut o = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    if let Some(m) = meta {
        o = o.large_file(m.len() >= u32::MAX as u64);
        let t = m.modified().ok().map(DateTime::<Local>::from).and_then(|t| {
            zip::DateTime::from_date_and_time(t.year() as u16, t.month() as u8, t.day() as u8, t.hour() as u8, t.minute() as u8, t.second() as u8).ok()
        });
        if let Some(t) = t {
            o = o.last_modified_time(t);
        }
    }
    o
}

/// Copies `src` into the open entry. Returns false if reading stopped early (the entry keeps what
/// was read); errors are only for writing the zip.
fn copy_into(src: &mut File, out: &mut impl Write) -> Result<bool> {
    let mut buf = vec![0; 64 * 1024];
    loop {
        let n = match src.read(&mut buf) {
            Ok(0) => return Ok(true),
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(_) => return Ok(false),
        };
        out.write_all(&buf[..n])?;
    }
}

fn entry_name(root: &Path, p: &Path) -> Option<String> {
    let rel = p.strip_prefix(root).ok()?;
    let parts: Vec<_> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// Bulk that backups leave out: dependency, build and cache folders (by name, or marked with a
/// CACHEDIR.TAG), Python environments (by their pyvenv.cfg), app bundles, and app installers.
fn left_out(path: &Path, is_dir: bool) -> bool {
    if !is_dir {
        let ext = path.extension().map(|e| e.to_string_lossy()).unwrap_or_default();
        return INSTALLERS.iter().any(|i| i.eq_ignore_ascii_case(&ext));
    }
    let name = path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
    BULK_DIRS.contains(&name.as_ref()) || name.ends_with(".app") || path.join("CACHEDIR.TAG").is_file() || path.join("pyvenv.cfg").is_file()
}

/// Whether the folder backups name `name` is an employee's records (`employees/<id>/records`): documents kept
/// for good, so nothing in it is bulk.
fn is_records(name: &str) -> bool {
    matches!(name.split('/').collect::<Vec<_>>()[..], ["employees", _, "records"])
}

/// One entry of a folder, as backups see it. `whole` marks a folder inside records, kept with everything in it.
enum Item {
    Dir { path: PathBuf, name: String, meta: Option<fs::Metadata>, whole: bool },
    File { path: PathBuf, name: String, meta: Option<fs::Metadata> },
    LeftOut,
    Unreadable,
}

/// The entries of `dir` in name order, without links (`.claude/skills` points at `skills/` and is
/// rebuilt by OmegaStar; following it would store its target twice) and the live database. Bulk is
/// left out unless `dir` is `whole` or is records. `None` when the folder can't be read.
fn items(root: &Path, dir: &Path, whole: bool) -> Option<Vec<Item>> {
    let mut entries: Vec<_> = fs::read_dir(dir).ok()?.collect();
    entries.sort_by_key(|e| e.as_ref().map(|e| e.file_name()).ok());
    let mut out = Vec::new();
    for e in entries {
        let Ok(e) = e else {
            out.push(Item::Unreadable);
            continue;
        };
        let path = e.path();
        let Ok(ft) = e.file_type() else {
            out.push(Item::Unreadable);
            continue;
        };
        if ft.is_symlink() || (ft.is_dir() && own_skills::is_link(&path)) {
            continue;
        }
        let Some(name) = entry_name(root, &path) else { continue };
        // The clean-exit marker is always there while OmegaStar runs: restored, it would read as a crash. A restored
        // phone pairing, or its copy mid-save, would bring a second computer into the same relay room.
        if dir == root && (DB_FILES.contains(&name.as_str()) || name == RUNNING_MARKER || name == remote::FILE || name == remote::TEMP) {
            continue;
        }
        let meta = e.metadata().ok();
        let whole = whole || (ft.is_dir() && is_records(&name));
        if !whole && (ft.is_dir() || ft.is_file()) && left_out(&path, ft.is_dir()) {
            out.push(Item::LeftOut);
        } else if ft.is_dir() {
            out.push(Item::Dir { path, name, meta, whole });
        } else if ft.is_file() {
            out.push(Item::File { path, name, meta });
        }
    }
    Some(out)
}

fn walk<W: Write + std::io::Seek>(root: &Path, dir: &Path, whole: bool, zip: &mut ZipWriter<W>, s: &mut Summary) -> Result<()> {
    let Some(items) = items(root, dir, whole) else {
        s.skipped += 1;
        return Ok(());
    };
    for item in items {
        match item {
            Item::Unreadable => s.skipped += 1,
            Item::LeftOut => s.left_out += 1,
            Item::Dir { path, name, meta, whole } => {
                zip.add_directory(format!("{name}/"), options(meta.as_ref()))?;
                walk(root, &path, whole, zip, s)?;
            }
            Item::File { path, name, .. } => {
                let Ok(mut f) = File::open(&path) else {
                    s.skipped += 1;
                    continue;
                };
                zip.start_file(name, options(f.metadata().ok().as_ref()))?;
                if copy_into(&mut f, zip)? {
                    s.files += 1;
                } else {
                    s.skipped += 1;
                }
            }
        }
    }
    Ok(())
}

/// Whether anything worth backing up has changed: a hash of the size and modified time of every file
/// a backup would hold (never their content), and of every database row. The backup status in `meta`
/// and the log are ignored, so a backup or a check never changes it.
/// If the database cannot be read, force a fresh archive instead of comparing two read errors.
pub fn fingerprint(data_dir: &Path) -> Option<String> {
    let mut h = DefaultHasher::new();
    hash_files(data_dir, data_dir, false, &mut h);
    hash_db(&data_dir.join(DB_FILE), &mut h).ok()?;
    Some(format!("{:016x}", h.finish()))
}

fn hash_files(root: &Path, dir: &Path, whole: bool, h: &mut DefaultHasher) {
    for item in items(root, dir, whole).unwrap_or_default() {
        match item {
            Item::Dir { path, whole, .. } => hash_files(root, &path, whole, h),
            Item::File { name, meta, .. } if !(dir == root && name == LOG) => {
                name.hash(h);
                meta.as_ref().map(|m| m.len()).hash(h);
                meta.and_then(|m| m.modified().ok()).hash(h);
            }
            _ => {}
        }
    }
}

/// Calls `visit` with every file in `dir` that a backup holds and its metadata, bulk and links left out as a
/// backup leaves them. Only for folders below the office folder's top level, such as a workspace, whose files
/// are never the office's own.
pub(crate) fn each_kept_file(dir: &Path, visit: &mut impl FnMut(&Path, &fs::Metadata)) {
    for item in items(dir.parent().unwrap_or(dir), dir, false).unwrap_or_default() {
        match item {
            Item::Dir { path, .. } => each_kept_file(&path, visit),
            Item::File { path, meta: Some(m), .. } => visit(&path, &m),
            _ => {}
        }
    }
}

/// Through its own read-only connection, so the store's lock is never taken (WAL allows it).
fn hash_db(path: &Path, h: &mut DefaultHasher) -> rusqlite::Result<()> {
    use rusqlite::types::ValueRef;

    let mut conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    let tx = conn.transaction()?;
    let names = tx
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT GLOB 'sqlite_*' ORDER BY name")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    // Some tables have no JSON column. Even on those that do, departures, read markers
    // and schedule slots change independently. Read every column from the same snapshot.
    for name in names {
        name.hash(h);
        let sql = if name == "meta" {
            format!("SELECT key, value FROM meta WHERE key <> '{BACKUP_STATUS}' ORDER BY key")
        } else {
            format!("SELECT * FROM \"{}\" ORDER BY rowid", name.replace('"', "\"\""))
        };
        let mut st = tx.prepare(&sql)?;
        let columns = st.column_count();
        let mut rows = st.query([])?;
        while let Some(row) = rows.next()? {
            for column in 0..columns {
                let value = row.get_ref(column)?;
                std::mem::discriminant(&value).hash(h);
                match value {
                    ValueRef::Null => {}
                    ValueRef::Integer(n) => n.hash(h),
                    ValueRef::Real(n) => n.to_bits().hash(h),
                    ValueRef::Text(bytes) | ValueRef::Blob(bytes) => bytes.hash(h),
                }
            }
        }
    }
    tx.commit()
}

/// Scrub only the private snapshot. Read its own policy so a concurrent settings
/// change cannot put newer credentials in an archive under an older policy.
pub(crate) fn prepare_snapshot(path: &Path) -> Result<()> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.execute_batch("PRAGMA journal_mode=DELETE; PRAGMA secure_delete=ON;")?;
    let removed = db.execute(
        "UPDATE meta SET value = json_remove(value, '$.proxy.apiKey', '$.proxy.managementKey')
         WHERE key = 'settings' AND json_extract(value, '$.backup.includeProxyKeys') = 0
         AND (coalesce(json_extract(value, '$.proxy.apiKey'), '') <> ''
              OR coalesce(json_extract(value, '$.proxy.managementKey'), '') <> '')", [],
    )?;
    if removed != 0 {
        // Rewrite the snapshot so deleted text cannot survive in free space.
        db.execute_batch("VACUUM")?;
    }
    Ok(())
}

/// A readable ZIP with missing files is useful for recovery, but must never
/// replace the last complete backup or advance the successful-backup clock.
pub(crate) fn finish_archive(partial: &Path, file: &Path, skipped: u32) -> Result<()> {
    if skipped == 0 {
        fs::rename(partial, file)?;
        return Ok(());
    }
    let incomplete = file.with_extension("incomplete.zip");
    fs::rename(partial, &incomplete)?;
    // Repeated failures keep a single recovery copy without displacing a complete one.
    if let Some(dir) = file.parent() {
        if let Ok((_, unfinished)) = backups(dir) {
            for name in unfinished.into_iter().filter(|name| name.ends_with(".incomplete.zip")) {
                let path = dir.join(name);
                if path != incomplete {
                    let _ = fs::remove_file(path);
                }
            }
        }
    }
    Err(AppError::internal(format!(
        "The backup skipped {skipped} unreadable entries. An incomplete copy is at {}. Check file access and try again.",
        incomplete.display()
    )))
}

/// Writes a new zip at `dest`: the database snapshot as `office.db`, everything else in `data_dir`
/// except the live database, links and bulk, and `backup.json` (the manifest plus the counts).
pub fn write_archive(data_dir: &Path, db_snapshot: &Path, dest: &Path, mut manifest: serde_json::Value) -> Result<Summary> {
    let mut options_file = fs::OpenOptions::new();
    options_file.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options_file.mode(0o600);
    }
    let mut zip = ZipWriter::new(BufWriter::new(options_file.open(dest)?));
    let mut s = Summary::default();
    let mut db = File::open(db_snapshot)?;
    zip.start_file(DB_FILE, options(db.metadata().ok().as_ref()))?;
    if !copy_into(&mut db, &mut zip)? {
        return Err(AppError::internal("could not read the database snapshot"));
    }
    s.files += 1;
    walk(data_dir, data_dir, false, &mut zip, &mut s)?;
    manifest["files"] = s.files.into();
    manifest["skipped"] = s.skipped.into();
    manifest["leftOut"] = s.left_out.into();
    manifest["leftOutNote"] = LEFT_OUT_NOTE.into();
    zip.start_file("backup.json", options(None))?;
    zip.write_all(serde_json::to_string_pretty(&manifest)?.as_bytes())?;
    let file = zip.finish()?.into_inner().map_err(|e| e.into_error())?;
    file.sync_all()?;
    s.bytes = file.metadata()?.len();
    Ok(s)
}

/// Checks a just-written backup restores: the zip opens, every entry reads back whole (each entry's checksum is checked
/// as it is read), its `office.db` is a SQLite database, and it holds `employees/` when the office has that folder (a
/// linked one is left out of backups, so it is not looked for).
pub fn check_archive(zip_path: &Path, data_dir: &Path) -> Result<()> {
    let bad = |why: &str| AppError::internal(format!("The new backup didn't check out ({why}), so it was not kept."));
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(File::open(zip_path)?)).map_err(|e| bad(&format!("it would not open: {e}")))?;
    {
        let mut db = zip.by_name(DB_FILE).map_err(|_| bad("it has no office.db"))?;
        let mut head = [0u8; 16];
        if db.read_exact(&mut head).is_err() || &head != b"SQLite format 3\0" {
            return Err(bad("its office.db is not a database"));
        }
    }
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| bad(&format!("an entry would not open: {e}")))?;
        let name = entry.name().map_or_else(|_| format!("entry {i}"), |n| n.into_owned());
        std::io::copy(&mut entry, &mut std::io::sink()).map_err(|e| bad(&format!("{name} did not read back: {e}")))?;
    }
    let staff = data_dir.join(EMPLOYEES);
    let prefix = format!("{EMPLOYEES}/");
    if staff.is_dir() && !own_skills::is_link(&staff) && !zip.file_names().any(|n| n.is_ok_and(|n| n.starts_with(&prefix))) {
        return Err(bad("it has no employees folder"));
    }
    Ok(())
}

/// Deletes every backup in `dir` that isn't one of the newest `keep` or a weekly copy (see `WEEKS`), and any
/// half-written ones. Files that aren't OmegaStar backups are never touched.
pub fn prune(dir: &Path, keep: u32) -> Result<()> {
    for path in prunable(dir, keep)? {
        fs::remove_file(path)?;
    }
    Ok(())
}

/// What `prune` deletes: the finished backups `kept` doesn't keep, and any half-written ones.
fn prunable(dir: &Path, keep: u32) -> Result<Vec<PathBuf>> {
    let (done, partial) = backups(dir)?;
    let stays = kept(&done, keep);
    let old = done.into_iter().zip(stays).filter(|(_, stays)| !stays).map(|((_, name), _)| name);
    Ok(old.chain(partial).map(|name| dir.join(name)).collect())
}

/// How many calendar weeks before the newest backup's own week keep their newest backup on top of the newest
/// `keep`, so a mistake noticed weeks later can still be undone. Weeks are fixed calendar weeks rather than a
/// span counted back from now, so the copy kept for a week is the same one from day to day; and they are the
/// weeks that have a backup, so the copies stay when backups stop for a while.
const WEEKS: usize = 4;

/// A finished backup: when it was taken, and its file name.
type Finished = (NaiveDateTime, String);

/// The backups in `dir`: the finished ones, oldest first, and the half-written ones.
fn backups(dir: &Path) -> Result<(Vec<Finished>, Vec<String>)> {
    let mut done = Vec::new();
    let mut partial = Vec::new();
    for e in fs::read_dir(dir)?.flatten() {
        if !e.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        if let Some(at) = taken_at(&name) {
            done.push((at, name));
        } else if name.strip_suffix(PARTIAL).is_some_and(is_backup_name)
            || name.strip_suffix(".incomplete.zip").is_some_and(|stem| is_backup_name(&format!("{stem}.zip")))
        {
            partial.push(name);
        }
    }
    done.sort();
    Ok((done, partial))
}

/// Which of the finished backups `done` (oldest first) stay: the newest `keep` (at least one), and the newest
/// of the newest backup's calendar week and of each of the `WEEKS` weeks before it that have a backup.
fn kept(done: &[Finished], keep: u32) -> Vec<bool> {
    let newest = done.len().saturating_sub(keep.max(1) as usize);
    let mut stays = vec![false; done.len()];
    let mut weeks = 0;
    let mut last_week = None;
    for (i, (at, _)) in done.iter().enumerate().rev() {
        let week = at.iso_week();
        let newest_of_week = last_week != Some(week);
        if newest_of_week {
            weeks += 1;
            last_week = Some(week);
        }
        stays[i] = i >= newest || (newest_of_week && weeks <= WEEKS + 1);
    }
    stays
}

/// Makes room in `dir` for a backup: it wants twice the size of the last one free (`last_bytes`), or a
/// gigabyte before the first. When `free` reports less, it deletes the fewest backups that make enough room,
/// half-written ones first, then the oldest finished ones, weekly copies included, since a fresh backup is worth
/// more than a month-old one; never one of the newest `keep` but one (and never the last one, see `prune`). What
/// a backup frees is the space it takes on this disk (`on_disk`): a backup a cloud service keeps only online frees
/// nothing, so it is never deleted for nothing. When deleting them all would still not be enough, nothing is
/// deleted and no backup is written. A volume whose free space can't be read is let through.
pub fn make_room(dir: &Path, keep: u32, last_bytes: Option<u64>, free: impl Fn(&Path) -> Option<u64>, on_disk: impl Fn(&Path) -> u64) -> Result<()> {
    let need = last_bytes.map_or(GB, |b| b.saturating_mul(2));
    if let Some(mut room) = free(dir).filter(|&f| f < need) {
        let (done, partial) = backups(dir)?;
        let spare = done.len().saturating_sub(keep.saturating_sub(1).max(1) as usize);
        let candidates = partial.into_iter().chain(done.into_iter().take(spare).map(|(_, name)| name));
        let mut doomed = Vec::new();
        for path in candidates.map(|name| dir.join(name)) {
            if room >= need {
                break;
            }
            let bytes = on_disk(&path);
            if bytes > 0 {
                room = room.saturating_add(bytes);
                doomed.push(path);
            }
        }
        if room >= need {
            for path in &doomed {
                fs::remove_file(path)?;
            }
        }
    }
    if free(dir).is_some_and(|f| f < need) {
        return Err(AppError::invalid(format!("Not enough free disk space for a backup: it needs about {:.1} GB.", need as f64 / GB as f64)));
    }
    Ok(())
}

/// The space a file takes on its disk: its allocated blocks, not its length, so a file a cloud service keeps only
/// online takes next to none. Nothing when it can't be read.
#[cfg(unix)]
pub fn on_disk(path: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(path).map_or(0, |m| m.blocks().saturating_mul(512))
}

/// The space a file takes on its disk: its length, or nothing for a file a cloud service keeps only online (offline,
/// or fetched when it is opened or read). Nothing when it can't be read.
#[cfg(windows)]
pub fn on_disk(path: &Path) -> u64 {
    use std::os::windows::fs::MetadataExt;
    // FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_OPEN and FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.
    const ONLINE_ONLY: u32 = 0x1000 | 0x4_0000 | 0x40_0000;
    fs::metadata(path).map_or(0, |m| if m.file_attributes() & ONLINE_ONLY != 0 { 0 } else { m.len() })
}

#[cfg(not(any(unix, windows)))]
pub fn on_disk(path: &Path) -> u64 {
    fs::metadata(path).map_or(0, |m| m.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;

    fn temp_office(what: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("omegastar-backup-{what}-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn put(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn big(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        File::create(path).unwrap().set_len(11 * 1024 * 1024).unwrap();
    }

    #[test]
    fn bulk_is_left_out() {
        let office = temp_office("bulk");
        let ws = office.join("employees/e1");
        put(&ws.join("notes.md"), "keep me");
        put(&ws.join("node_modules/pkg/index.js"), "x");
        put(&ws.join("Tool.app/Contents/Info.plist"), "x");
        put(&ws.join("scratch/CACHEDIR.TAG"), "Signature: 8a477f597d28d172789f06886806bc55");
        put(&ws.join("scratch/debug/out"), "x");
        put(&ws.join("env-tools/pyvenv.cfg"), "home = /usr/bin");
        put(&ws.join("env-tools/lib/site-packages/pkg.py"), "x");
        put(&ws.join("Setup.dmg"), "x");
        big(&ws.join("film.mp4"));
        big(&office.join("runs/r1/transcript.jsonl"));
        put(&office.join(RUNNING_MARKER), "");
        put(&office.join(remote::FILE), "{}");
        put(&office.join(remote::TEMP), "{}");
        put(&office.join("remote.json-notes/keep.md"), "keep me");
        let out = temp_office("bulk-out");
        let snapshot = out.join("snapshot.db");
        put(&snapshot, "db");
        let dest = out.join("backup.zip");

        let s = write_archive(&office, &snapshot, &dest, serde_json::json!({})).unwrap();
        assert_eq!(s.left_out, 5);
        let zip = zip::ZipArchive::new(File::open(&dest).unwrap()).unwrap();
        let owned: Vec<_> = zip.file_names().collect::<zip::result::ZipResult<_>>().unwrap();
        let names: Vec<&str> = owned.iter().map(|n| n.as_ref()).collect();
        assert!(names.contains(&"employees/e1/notes.md"), "{names:?}");
        assert!(names.contains(&"employees/e1/film.mp4"), "large files are kept: {names:?}");
        assert!(names.contains(&"runs/r1/transcript.jsonl"), "{names:?}");
        assert!(names.contains(&"remote.json-notes/keep.md"), "only the pairing's own files are left out: {names:?}");
        for gone in ["node_modules", "Tool.app", "scratch", "env-tools", "Setup.dmg", RUNNING_MARKER] {
            assert!(!names.iter().any(|n| n.contains(gone)), "{gone} left out: {names:?}");
        }
        assert!(!names.iter().any(|n| [remote::FILE, remote::TEMP].contains(n)), "the pairing is left out: {names:?}");

        let _ = fs::remove_dir_all(&office);
        let _ = fs::remove_dir_all(&out);
    }

    #[test]
    fn build_and_cache_folders_are_left_out_by_name_anywhere() {
        let office = temp_office("names");
        let ws = office.join("employees/e1/workspace");
        for (i, name) in BULK_DIRS.iter().enumerate() {
            let depth = if i % 2 == 0 { format!("app-{i}") } else { format!("apps/app-{i}/src") };
            put(&ws.join(depth).join(name).join("out.txt"), "x");
        }
        put(&ws.join("build"), "a file, not a folder");
        put(&ws.join("plans/build-plan.md"), "keep me");
        put(&ws.join("builds/new-login/notes.md"), "keep me");
        put(&office.join("employees/e1/skills/e1-notes/SKILL.md"), "keep me");
        let out = temp_office("names-out");
        let snapshot = out.join("snapshot.db");
        put(&snapshot, "db");
        let dest = out.join("backup.zip");

        let s = write_archive(&office, &snapshot, &dest, serde_json::json!({})).unwrap();
        assert_eq!(s.left_out, BULK_DIRS.len() as u32);
        let zip = zip::ZipArchive::new(File::open(&dest).unwrap()).unwrap();
        let owned: Vec<_> = zip.file_names().collect::<zip::result::ZipResult<_>>().unwrap();
        let names: Vec<&str> = owned.iter().map(|n| n.as_ref()).collect();
        for kept in ["employees/e1/workspace/build", "employees/e1/workspace/plans/build-plan.md", "employees/e1/workspace/builds/new-login/notes.md", "employees/e1/skills/e1-notes/SKILL.md"] {
            assert!(names.contains(&kept), "{kept} kept: {names:?}");
        }
        assert!(!names.iter().any(|n| n.ends_with("out.txt")), "{names:?}");

        let _ = fs::remove_dir_all(&office);
        let _ = fs::remove_dir_all(&out);
    }

    /// The file names in `dir`, sorted.
    fn listing(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    /// Noon on a Monday, at the start of an ISO week.
    fn monday() -> DateTime<Local> {
        use chrono::TimeZone;
        Local.with_ymd_and_hms(2026, 3, 2, 12, 0, 0).unwrap()
    }

    /// The backup file name for noon `days` after `monday()`.
    fn day(days: i64) -> String {
        file_name(monday() + Duration::days(days))
    }

    /// Writes an empty backup named for each time, pruning after each one as a real backup does.
    fn back_up_and_prune(dir: &Path, keep: u32, times: impl IntoIterator<Item = DateTime<Local>>) {
        for at in times {
            put(&dir.join(file_name(at)), "");
            prune(dir, keep).unwrap();
        }
    }

    #[test]
    fn daily_backups_keep_the_newest_and_one_a_week_for_four_weeks() {
        let dir = temp_office("weekly");
        // Six weeks of daily backups, from a Monday to the Wednesday of the sixth week.
        back_up_and_prune(&dir, 3, (0..=37).map(|d| monday() + Duration::days(d)));
        assert_eq!(listing(&dir), vec![day(13), day(20), day(27), day(34), day(35), day(36), day(37)], "the newest 3, plus the Sundays of the 4 weeks before this one");

        back_up_and_prune(&dir, 3, [monday() + Duration::days(38)]);
        assert_eq!(listing(&dir), vec![day(13), day(20), day(27), day(34), day(36), day(37), day(38)], "a day later the weekly copies are the same ones");

        back_up_and_prune(&dir, 3, (39..=42).map(|d| monday() + Duration::days(d)));
        assert_eq!(listing(&dir), vec![day(20), day(27), day(34), day(40), day(41), day(42)], "a new week lets the oldest weekly copy go");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn weekly_copies_stay_when_backups_stop() {
        let dir = temp_office("stopped");
        back_up_and_prune(&dir, 3, (0..=37).map(|d| monday() + Duration::days(d)));
        let before = listing(&dir);
        prune(&dir, 3).unwrap();
        assert_eq!(listing(&dir), before, "with no new backup, nothing more goes, however long ago the last one was");

        back_up_and_prune(&dir, 3, [monday() + Duration::days(37 + 35)]);
        assert_eq!(listing(&dir), vec![day(20), day(27), day(34), day(36), day(37), day(72)], "the 4 newest weeks before the gap keep their copy");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn hourly_backups_in_one_week_keep_only_the_newest() {
        let dir = temp_office("hourly");
        let hours: Vec<DateTime<Local>> = (0..48).map(|h| monday() + Duration::days(1) + Duration::hours(h)).collect();
        back_up_and_prune(&dir, 3, hours.clone());
        assert_eq!(listing(&dir), hours[45..].iter().map(|&at| file_name(at)).collect::<Vec<_>>(), "the week's newest is one of the newest 3, so nothing more stays");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn records_go_in_whole() {
        let office = temp_office("records");
        let e1 = office.join("employees/e1");
        for base in ["records", "workspace"] {
            put(&e1.join(base).join("2026-03-14-lease/build/scan.pdf"), "x");
            put(&e1.join(base).join("setup.dmg"), "x");
        }
        let out = temp_office("records-out");
        let snapshot = out.join("snapshot.db");
        put(&snapshot, "db");
        let dest = out.join("backup.zip");

        let s = write_archive(&office, &snapshot, &dest, serde_json::json!({})).unwrap();
        assert_eq!(s.left_out, 2, "only the workspace's build folder and installer");
        let zip = zip::ZipArchive::new(File::open(&dest).unwrap()).unwrap();
        let owned: Vec<_> = zip.file_names().collect::<zip::result::ZipResult<_>>().unwrap();
        let names: Vec<&str> = owned.iter().map(|n| n.as_ref()).collect();
        for kept in ["employees/e1/records/2026-03-14-lease/build/scan.pdf", "employees/e1/records/setup.dmg"] {
            assert!(names.contains(&kept), "{kept} kept: {names:?}");
        }
        for gone in ["employees/e1/workspace/2026-03-14-lease/build/scan.pdf", "employees/e1/workspace/setup.dmg"] {
            assert!(!names.contains(&gone), "{gone} left out: {names:?}");
        }

        Store::open(&office.join(DB_FILE)).unwrap();
        let fp = fingerprint(&office);
        put(&e1.join("records/2026-03-14-lease/build/scan.pdf"), "a rescan");
        assert_ne!(fingerprint(&office), fp, "a change inside records is noticed");
        let fp = fingerprint(&office);
        put(&e1.join("workspace/2026-03-14-lease/build/scan.pdf"), "a rescan");
        assert_eq!(fingerprint(&office), fp, "the workspace's build folder is still bulk");

        let _ = fs::remove_dir_all(&office);
        let _ = fs::remove_dir_all(&out);
    }

    #[test]
    fn a_short_disk_drops_the_oldest_weekly_copies_first() {
        let dir = temp_office("room-weekly");
        back_up_and_prune(&dir, 3, (0..=37).map(|d| monday() + Duration::days(d)));
        assert_eq!(listing(&dir), vec![day(13), day(20), day(27), day(34), day(35), day(36), day(37)]);
        // A disk where each backup takes a gigabyte, with 1 GB free beside the seven.
        let free = |d: &Path| Some((8 - fs::read_dir(d).unwrap().count() as u64) * GB);
        let local = |_: &Path| GB;

        let err = make_room(&dir, 3, Some(4 * GB), free, local).unwrap_err();
        assert_eq!(err.message, "Not enough free disk space for a backup: it needs about 8.0 GB.");
        assert_eq!(listing(&dir).len(), 7, "all five that may go would still not be enough, so nothing goes");

        make_room(&dir, 3, Some(GB), free, local).unwrap();
        assert_eq!(listing(&dir), vec![day(20), day(27), day(34), day(35), day(36), day(37)], "only the oldest weekly copy, since that was enough");

        make_room(&dir, 3, Some(3 * GB), free, local).unwrap();
        assert_eq!(listing(&dir), vec![day(36), day(37)], "down to the newest 2, never one of them");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_short_disk_drops_the_oldest_backups_before_giving_up() {
        let dir = temp_office("room");
        let backups = ["OmegaStar-backup-20260101-090000.zip", "OmegaStar-backup-20260102-090000.zip", "OmegaStar-backup-20260103-090000.zip"];
        for name in backups {
            put(&dir.join(name), "zip");
        }
        put(&dir.join(format!("OmegaStar-backup-20260104-090000.zip{PARTIAL}")), "half");
        put(&dir.join("notes.txt"), "not a backup");
        let left = || listing(&dir);
        // A 6 GB disk where each file in the folder takes a gigabyte.
        let free = |d: &Path| Some((6 - fs::read_dir(d).unwrap().count() as u64) * GB);
        let local = |_: &Path| GB;

        make_room(&dir, 3, Some(GB / 4), free, local).unwrap();
        assert_eq!(left().len(), 5, "1 GB free is twice the last backup and more");
        make_room(&dir, 3, None, |_| None, local).unwrap();
        assert_eq!(left().len(), 5, "free space that can't be read lets the backup go ahead");

        // Kept only online, the backups take no space here, so deleting them would make no room.
        let err = make_room(&dir, 3, Some(GB), free, |_| 0).unwrap_err();
        assert_eq!(err.message, "Not enough free disk space for a backup: it needs about 2.0 GB.");
        assert_eq!(left().len(), 5, "nothing is deleted for nothing");

        make_room(&dir, 3, Some(GB), free, local).unwrap();
        assert_eq!(left(), vec![backups[0], backups[1], backups[2], "notes.txt"], "the half-written one goes first, and was enough");

        let err = make_room(&dir, 2, Some(5 * GB / 2), free, local).unwrap_err();
        assert_eq!(err.message, "Not enough free disk space for a backup: it needs about 5.0 GB.");
        assert_eq!(left(), vec![backups[0], backups[1], backups[2], "notes.txt"], "down to one fewer than keep would still be short, so nothing goes");
        make_room(&dir, 2, Some(3 * GB / 2), free, local).unwrap();
        assert_eq!(left(), vec![backups[1], backups[2], "notes.txt"], "the oldest alone was enough");
        make_room(&dir, 2, Some(2 * GB), free, local).unwrap();
        assert_eq!(left(), vec![backups[2], "notes.txt"], "down to one fewer than keep");
        let err = make_room(&dir, 1, None, |_| Some(GB / 2), local).unwrap_err();
        assert_eq!(err.message, "Not enough free disk space for a backup: it needs about 1.0 GB.");
        assert_eq!(left(), vec![backups[2], "notes.txt"], "the last backup always stays");

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_counts_the_space_it_takes_here_not_its_length() {
        let dir = temp_office("on-disk");
        let sparse = dir.join("OmegaStar-backup-20260101-090000.zip");
        File::create(&sparse).unwrap().set_len(GB).unwrap();
        put(&dir.join("notes.txt"), &"x".repeat(10_000));
        assert!(on_disk(&sparse) < 1024 * 1024, "a gigabyte long, but next to nothing here, as a backup kept only online is");
        assert!(on_disk(&dir.join("notes.txt")) >= 10_000);
        assert_eq!(on_disk(&dir.join("gone.zip")), 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fingerprint_follows_real_changes() {
        let office = temp_office("fingerprint");
        let db = Store::open(&office.join("office.db")).unwrap();
        let notes = office.join("employees/e1/notes.md");
        put(&notes, "first");
        put(&office.join("employees/e1/node_modules/pkg/index.js"), "x");
        put(&office.join("omega.log"), "started\n");

        let fp = fingerprint(&office);
        assert_eq!(fingerprint(&office), fp, "steady");

        put(&notes, "first, then more");
        let fp2 = fingerprint(&office);
        assert_ne!(fp2, fp, "a note was edited");

        let mut run = Run::new("e1", RunKind::Manual, "go".into(), chrono::Utc::now());
        db.insert_run(&run, &run.id).unwrap();
        let fp3 = fingerprint(&office);
        assert_ne!(fp3, fp2, "a run was added");
        run.state = RunState::Succeeded;
        db.save_run(&run).unwrap();
        let fp4 = fingerprint(&office);
        assert_ne!(fp4, fp3, "a run was saved");
        run.prompt = "do".into();
        db.save_run(&run).unwrap();
        let fp5 = fingerprint(&office);
        assert_ne!(fp5, fp4, "an edit of the same length");
        let company = Company { name: "Sample Co".into(), ceo_name: "Sam".into(), title: "CEO".into(), email: None, reports_to: None, image: None };
        db.set_company(&company).unwrap();
        let fp6 = fingerprint(&office);
        assert_ne!(fp6, fp5, "the company profile");
        db.set_settings(&AppSettings { paused: true, ..Default::default() }).unwrap();
        let fp7 = fingerprint(&office);
        assert_ne!(fp7, fp6, "a setting");

        put(&office.join("employees/e1/node_modules/pkg/index.js"), "a much longer file");
        put(&office.join("omega.log"), "started\nstarted again\n");
        db.set_backup_status(&BackupStatus { last_at: Some(chrono::Utc::now()), ..Default::default() }).unwrap();
        assert_eq!(fingerprint(&office), fp7, "dependencies, the log and the backup status don't count");

        drop(db);
        let _ = fs::remove_dir_all(&office);
    }

    #[test]
    fn fingerprints_cover_columns_outside_json_and_tables_without_data() {
        let office = temp_office("columns");
        let path = office.join(DB_FILE);
        assert_eq!(fingerprint(&office), None, "a missing database is never considered unchanged");
        let db = Store::open(&path).unwrap();
        let e = crate::fixtures::employee();
        db.save_employee(&e).unwrap();
        let before = fingerprint(&office);
        db.depart_employee(&e.id, chrono::Utc::now()).unwrap();
        assert_ne!(fingerprint(&office), before, "departed_at changes without rewriting data");

        let conn = Connection::open(&path).unwrap();
        conn.execute("INSERT INTO runs(id, employee_id, lane, state, session, created_at, data) VALUES ('r','e','work','queued','s',1,'{}')", []).unwrap();
        for change in [
            "INSERT INTO run_execution VALUES ('r','{}',1)",
            "UPDATE run_execution SET attempts = 2",
            "INSERT INTO skill_use VALUES ('e','review',1)",
            "INSERT INTO reference_keepers VALUES ('notes','e',1)",
            "INSERT INTO condition_results(schedule_id, condition, last_at, last_outcome) VALUES ('s','check',1,'nothing')",
            "INSERT INTO size_decisions VALUES ('e','review','notes',1,'keep','brief','r',1)",
        ] {
            let before = fingerprint(&office);
            conn.execute(change, []).unwrap();
            assert_ne!(fingerprint(&office), before, "{change}");
        }
        drop((db, conn));
        let _ = fs::remove_dir_all(&office);
    }

    #[test]
    fn a_backup_then_a_check_both_skip() {
        let office = temp_office("check");
        let db = Store::open(&office.join("office.db")).unwrap();
        put(&office.join("employees/e1/notes.md"), "notes");
        let at = chrono::Utc::now();
        let mut st = BackupStatus { last_at: Some(at), fingerprint: fingerprint(&office), ..Default::default() };
        db.set_backup_status(&st).unwrap();
        assert_eq!(st.fingerprint, fingerprint(&office), "recording the backup changes nothing");
        st.checked_at = Some(at + Duration::hours(1));
        db.set_backup_status(&st).unwrap();
        assert_eq!(st.fingerprint, fingerprint(&office), "recording the check changes nothing");

        drop(db);
        let _ = fs::remove_dir_all(&office);
    }

    #[test]
    fn incomplete_backups_do_not_displace_a_good_copy() {
        let dir = temp_office("incomplete");
        let good = dir.join("OmegaStar-backup-20260101-090000.zip");
        let next = dir.join("OmegaStar-backup-20260102-090000.zip");
        let writing = next.with_extension("zip.partial");
        let other = dir.join("my.incomplete.zip");
        put(&good, "good");
        put(&other, "unrelated");
        put(&writing, "partial");
        assert!(finish_archive(&writing, &next, 2).is_err());
        assert!(next.with_extension("incomplete.zip").is_file());
        assert!(!next.exists());
        assert_eq!(backups(&dir).unwrap().0.len(), 1);
        assert!(good.is_file());
        put(&writing, "complete");
        finish_archive(&writing, &next, 0).unwrap();
        prune(&dir, 1).unwrap();
        assert!(next.is_file() && other.is_file());
        assert!(!next.with_extension("incomplete.zip").exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn snapshot_redaction_preserves_the_source_and_removes_key_bytes() {
        let dir = temp_office("redaction");
        let db = Store::open(&dir.join(DB_FILE)).unwrap();
        let mut settings = AppSettings::default();
        settings.proxy.api_key = "synthetic-proxy-secret".into();
        settings.proxy.management_key = "synthetic-management-secret".into();
        settings.proxy.url = "https://proxy.example".into();
        for include in [false, true] {
            settings.backup.include_proxy_keys = Some(include);
            db.set_settings(&settings).unwrap();
            let file = dir.join(format!("{include}.db"));
            db.snapshot_to(&file).unwrap();
            prepare_snapshot(&file).unwrap();
            let bytes = fs::read(&file).unwrap();
            for key in [&settings.proxy.api_key, &settings.proxy.management_key] {
                assert_eq!(bytes.windows(key.len()).any(|w| w == key.as_bytes()), include);
            }
            let saved = Store::open(&file).unwrap().settings().unwrap().unwrap();
            assert_eq!(saved.proxy.url, settings.proxy.url);
            assert_eq!(saved.proxy.api_key.is_empty(), !include);
            assert_eq!(db.settings().unwrap().unwrap().proxy, settings.proxy);
        }
        drop(db);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn up_to_date_needs_the_last_zip_in_the_current_folder() {
        let office = temp_office("current");
        let dest = temp_office("current-dest");
        let zip = dest.join("OmegaStar-backup-20260101-090000.zip");
        put(&zip, "zip");
        let dir = dest.to_string_lossy().into_owned();
        let st = BackupStatus { fingerprint: Some("fp".into()), last_file: Some(zip.to_string_lossy().into_owned()), ..Default::default() };
        assert!(up_to_date(&st, "fp", &dir, &office));
        assert!(!up_to_date(&BackupStatus { skipped: 1, ..st.clone() }, "fp", &dir, &office));
        assert!(!up_to_date(&st, "other", &dir, &office), "the office changed");
        let moved = office.parent().unwrap().join(format!("elsewhere-{}", uuid::Uuid::new_v4()));
        assert!(!up_to_date(&st, "fp", &moved.to_string_lossy(), &office), "a new folder");
        fs::remove_file(&zip).unwrap();
        assert!(!up_to_date(&st, "fp", &dir, &office), "the zip is gone");

        let _ = fs::remove_dir_all(&office);
        let _ = fs::remove_dir_all(&dest);
    }

    #[test]
    fn next_at_counts_from_a_check() {
        let t = chrono::Utc::now();
        let st = BackupStatus { last_at: Some(t), checked_at: Some(t + Duration::minutes(30)), ..Default::default() };
        let next = next_at(BackupFrequency::Hourly, &st, t + Duration::minutes(50));
        assert_eq!(next, Some(t + Duration::minutes(90)));
    }

    #[test]
    fn backups_alert_once_failing_outlasts_the_copies_kept() {
        let now: Ts = "2026-03-10T09:00:00Z".parse().unwrap();
        let error = "The backup folder is read-only";
        let daily = BackupSettings { frequency: BackupFrequency::Daily, dir: "/backups".into(), keep: 3, include_proxy_keys: Some(false) };
        let failing = |last_at: Option<Ts>| BackupStatus {
            last_at,
            last_attempt_at: Some(now - Duration::hours(1)),
            last_error: Some(error.into()),
            ..Default::default()
        };
        let days = |n| Some(now - Duration::days(n));

        assert_eq!(alert(&daily, &failing(days(2)), now), None, "the copies kept still cover it");
        assert_eq!(alert(&daily, &failing(days(3)), now), None, "only just covered");
        assert_eq!(alert(&daily, &failing(days(4)), now), Some(Alert::Backup { since: now - Duration::days(1), last_at: days(4), error: error.into() }));
        assert_eq!(
            alert(&daily, &failing(None), now),
            Some(Alert::Backup { since: now - Duration::hours(1), last_at: None, error: error.into() }),
            "never backed up: up from the first failure"
        );
        assert_eq!(alert(&daily, &BackupStatus { last_error: None, ..failing(days(4)) }, now), None, "the last attempt worked");
        let unchanged = BackupStatus { checked_at: days(1), ..failing(days(10)) };
        assert_eq!(alert(&daily, &unchanged, now), None, "nothing changed since the old backup until yesterday's check");
        let unchanged = BackupStatus { checked_at: days(5), ..failing(days(10)) };
        assert_eq!(alert(&daily, &unchanged, now), Some(Alert::Backup { since: now - Duration::days(2), last_at: days(5), error: error.into() }));
        let off = BackupSettings { frequency: BackupFrequency::Off, ..daily.clone() };
        assert_eq!(alert(&off, &failing(None), now), None, "backups are off");
        let hourly = BackupSettings { frequency: BackupFrequency::Hourly, ..daily.clone() };
        assert!(alert(&hourly, &failing(Some(now - Duration::hours(4))), now).is_some(), "hourly counts hours");
        let weekly = BackupSettings { frequency: BackupFrequency::Weekly, ..daily };
        assert_eq!(alert(&weekly, &failing(days(20)), now), None, "weekly counts weeks");
    }

    #[test]
    fn the_pop_up_says_when_the_last_good_backup_was() {
        let now: DateTime<chrono::Utc> = "2026-03-10T09:00:00Z".parse().unwrap();
        let error = "Could not create the backup folder: permission denied";
        assert_eq!(alert_body(Some(now - Duration::days(4)), error, now), format!("Last good backup 4 days ago. {error}."));
        assert_eq!(alert_body(Some(now - Duration::hours(10)), error, now), format!("Last good backup yesterday. {error}."), "by the calendar");
        assert_eq!(alert_body(Some(now - Duration::hours(2)), error, now), format!("Last good backup today. {error}."));
        assert_eq!(alert_body(None, "The drive is full.", now), "No backup yet. The drive is full.");
    }

    #[test]
    fn an_unplugged_drive_is_named() {
        let there = |p: &Path| p == Path::new("/Volumes/Archive") || p == Path::new("C:\\");
        assert_eq!(missing_drive("/Volumes/Travel/OmegaStar", there).as_deref(), Some("Travel"));
        assert_eq!(missing_drive("/Volumes/Travel", there).as_deref(), Some("Travel"), "the drive itself");
        assert_eq!(missing_drive("/Volumes/Archive/OmegaStar", there), None, "connected");
        assert_eq!(missing_drive("e:\\Backups\\OmegaStar", there).as_deref(), Some("E:"));
        assert_eq!(missing_drive("C:\\Backups", there), None, "connected");
        assert_eq!(missing_drive("/media/sam/Travel/OmegaStar", |_| false), None, "other folders keep their own error");
        assert_eq!(missing_drive("/Volumes/", |_| false), None);
    }

    #[test]
    fn storage_names_agree_with_the_store() {
        assert_eq!(DB_FILES[0], DB_FILE);
        assert!(DB_FILES.iter().all(|f| f.starts_with(DB_FILE)));
    }

    #[test]
    fn a_new_backup_is_checked_before_it_is_kept() {
        let office = temp_office("check");
        put(&office.join("employees/e1/notes.md"), "keep me");
        let out = temp_office("check-out");
        let snapshot = out.join("snapshot.db");
        Connection::open(&snapshot).unwrap().execute_batch("CREATE TABLE t (x); INSERT INTO t VALUES (1);").unwrap();
        let zip_of = |name: &str, office: &Path, snapshot: &Path| {
            let dest = out.join(name);
            write_archive(office, snapshot, &dest, serde_json::json!({})).unwrap();
            dest
        };

        let good = zip_of("good.zip", &office, &snapshot);
        check_archive(&good, &office).unwrap();

        let text = out.join("text.db");
        put(&text, "not sqlite at all");
        let err = check_archive(&zip_of("text.zip", &office, &text), &office).unwrap_err();
        assert!(err.message.contains("its office.db is not a database"), "{}", err.message);

        let empty = temp_office("check-empty");
        let no_staff = zip_of("no-staff.zip", &empty, &snapshot);
        check_archive(&no_staff, &empty).unwrap();
        let err = check_archive(&no_staff, &office).unwrap_err();
        assert!(err.message.contains("it has no employees folder"), "{}", err.message);

        let cut = out.join("cut.zip");
        let bytes = fs::read(&good).unwrap();
        fs::write(&cut, &bytes[..bytes.len() / 2]).unwrap();
        let err = check_archive(&cut, &office).unwrap_err();
        assert!(err.message.starts_with("The new backup didn't check out (it would not open"), "{}", err.message);

        // A flipped byte inside an entry opens fine but fails its checksum on the way out.
        let flipped = out.join("flipped.zip");
        let mut zip = ZipWriter::new(File::create(&flipped).unwrap());
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.start_file(DB_FILE, stored).unwrap();
        zip.write_all(b"SQLite format 3\0").unwrap();
        zip.start_file("notes.md", stored).unwrap();
        zip.write_all(b"keep me safe").unwrap();
        zip.finish().unwrap();
        let mut bytes = fs::read(&flipped).unwrap();
        let at = bytes.windows(12).position(|w| w == b"keep me safe").unwrap();
        bytes[at] ^= 1;
        fs::write(&flipped, &bytes).unwrap();
        let err = check_archive(&flipped, &empty).unwrap_err();
        assert!(err.message.contains("notes.md did not read back"), "{}", err.message);

        for d in [office, out, empty] {
            let _ = fs::remove_dir_all(d);
        }
    }
}
