//! Setup, settings, backups, transcripts, usage limits and the skill catalog.

use super::*;

/// The first transcript sweep, a while after launch, and the time between sweeps.
const SWEEP_FIRST: Duration = Duration::from_secs(300);
const SWEEP_EVERY: Duration = Duration::from_secs(24 * 3600);
/// How long a backup may take before OmegaStar gives up on it, so a folder the system holds up fails loudly.
const BACKUP_LIMIT: Duration = Duration::from_secs(30 * 60);

/// How long a run that met a Codex limit waits for the proxy's reading of its accounts before it goes on without one.
const POOL_READ_LIMIT: Duration = Duration::from_secs(45);

/// Existing addresses may still be saved unchanged, including on private networks.
fn validate_proxy_url(address: &str) -> Result<()> {
    if address.is_empty() {
        return Ok(());
    }
    let invalid = || AppError::invalid("Use a proxy URL with a host and no credentials, query string or fragment.");
    let url = reqwest::Url::parse(address).map_err(|_| invalid())?;
    let host = url.host_str().ok_or_else(invalid)?;
    if !address.starts_with("https://") && !address.starts_with("http://")
        || !url.username().is_empty() || url.password().is_some() || url.query().is_some() || url.fragment().is_some()
        || address.contains('\\') || address.chars().any(char::is_whitespace)
    {
        return Err(invalid());
    }
    let local = host == "localhost" || host == "[::1]" || host.parse::<std::net::Ipv4Addr>().is_ok_and(|ip| ip.is_loopback());
    if url.scheme() == "http" && !local {
        return Err(AppError::invalid("Use HTTPS for a remote proxy. HTTP is only allowed on this computer."));
    }
    Ok(())
}

impl Office {
    pub async fn setup_status(&self, background: bool) -> Result<SetupStatus> {
        let settings = self.settings()?;
        let path = claude::locate(settings.claude_path.as_deref());
        let codex_path = codex::locate(settings.codex_path.as_deref());
        let proxy_env = settings.proxy.env();
        let claude_status = async {
            match &path {
                Some(p) => tokio::join!(claude::version(p), claude::auth_status(p, &proxy_env)),
                None => (None, None),
            }
        };
        let ((version, account), codex) = tokio::join!(claude_status, codex::status(codex_path.as_deref()));
        Ok(SetupStatus {
            claude: ClaudeStatus {
                found: path.is_some(),
                path: path.map(|p| p.to_string_lossy().into_owned()),
                version,
            },
            codex,
            account,
            company: self.db().company()?,
            background,
            build: self.0.build.clone(),
            sandbox: self.0.sandbox,
        })
    }

    /// The models an employee on `harness` can be given: that harness's own list.
    pub async fn models(&self, harness: Harness) -> Result<Vec<ModelOption>> {
        let settings = self.settings()?;
        match harness {
            Harness::Claude => {
                let program = claude::locate(settings.claude_path.as_deref()).ok_or_else(|| AppError::invalid("Claude Code was not found"))?;
                claude::models(&program).await
            }
            Harness::Codex => {
                let program = codex::locate(settings.codex_path.as_deref()).ok_or_else(|| AppError::invalid("Codex was not found"))?;
                codex::models(&program).await
            }
        }
    }

    pub async fn complete_setup(&self, company_name: String, ceo_name: String, title: Option<String>) -> Result<Company> {
        if company_name.trim().is_empty() || ceo_name.trim().is_empty() {
            return Err(AppError::invalid("company name and your name are required"));
        }
        let email = signed_in(&self.settings()?).await.and_then(|a| a.email);
        let c = Self::edit_org(&self.db(), |org| {
            org.company = Company {
                name: company_name.trim().into(),
                ceo_name: ceo_name.trim().into(),
                title: Company::title_or_default(title.as_deref()),
                email,
                reports_to: org.company.reports_to.take(),
                image: org.company.image.take(),
            };
            Ok(org.company.clone())
        })?;
        self.sink().org_changed();
        Ok(c)
    }

    /// Your name, title and company name, and who you report to (a person, or nobody).
    pub fn update_company(&self, name: String, ceo_name: String, title: String, reports_to: Option<String>, image: Option<String>) -> Result<Company> {
        if name.trim().is_empty() || ceo_name.trim().is_empty() {
            return Err(AppError::invalid("company name and your name are required"));
        }
        check_image(image.as_deref())?;
        let c = {
            let db = self.db();
            if db.company()?.is_none() {
                return Err(AppError::invalid("finish setting up first"));
            }
            Self::edit_org(&db, |org| {
                org.company.name = name.trim().into();
                org.company.ceo_name = ceo_name.trim().into();
                org.company.title = Company::title_or_default(Some(&title));
                org.company.image = image;
                org.set_reports_to(reports_to.as_deref().map(str::trim).filter(|r| !r.is_empty()))?;
                Ok(org.company.clone())
            })?
        };
        self.sink().org_changed();
        Ok(c)
    }

    pub fn settings(&self) -> Result<AppSettings> {
        let mut s = self.db().settings()?.unwrap_or_default();
        s.data_dir = self.0.data_dir.to_string_lossy().into_owned();
        Ok(s)
    }

    #[cfg(test)]
    pub fn save_settings(&self, s: AppSettings) -> Result<AppSettings> {
        self.save_settings_edit(s, false)
    }

    /// Settings saves the whole form. Only an explicit edit of Pause can override
    /// a tray action that happened after the form opened.
    pub fn save_settings_edit(&self, mut s: AppSettings, keep_paused: bool) -> Result<AppSettings> {
        s.max_concurrent_runs = s.max_concurrent_runs.clamp(1, 16);
        s.claude_path = s.claude_path.filter(|p| !p.trim().is_empty());
        s.codex_path = s.codex_path.filter(|p| !p.trim().is_empty());
        s.data_dir = self.0.data_dir.to_string_lossy().into_owned();
        s.backup.keep = s.backup.keep.clamp(1, 100);
        s.backup.dir = s.backup.dir.trim().to_string();
        s.transcript_days = s.transcript_days.map(|d| d.max(1));
        s.watch.validate()?;
        if s.notifications.quiet.is_some_and(|q| q.start_minute >= 1440 || q.end_minute >= 1440 || q.start_minute == q.end_minute) {
            return Err(AppError::invalid("quiet hours must start and end at different times of the day"));
        }
        let p = &mut s.proxy;
        p.url = p.url.trim().trim_end_matches('/').to_string();
        p.api_key = p.api_key.trim().to_string();
        p.management_key = p.management_key.trim().to_string();
        let prev = self.settings()?;
        if p.url != prev.proxy.url {
            validate_proxy_url(&p.url)?;
        }
        if !p.management_key.is_empty() && p.management_key == p.api_key {
            return Err(AppError::invalid("the management key is the proxy's management secret, not one of its API keys"));
        }
        s.time_zone = match s.time_zone.as_deref().map(str::trim) {
            None | Some("") => prev.time_zone.clone(),
            Some(z) => Some(z.parse::<chrono_tz::Tz>().map_err(|_| AppError::invalid(format!("{z} is not a time zone")))?.name().to_string()),
        };
        let old = prev.backup;
        // Only a changed folder, or turning backups on, is checked: an unusable default folder must
        // not block unrelated settings.
        let enabling = old.frequency == BackupFrequency::Off && s.backup.frequency != BackupFrequency::Off;
        if s.backup.dir != old.dir || enabling {
            backup::validate_dir(&s.backup.dir, self.data_dir())?;
        }
        {
            let db = self.db();
            db.tx(|| {
                let current = db.settings()?.unwrap_or_default();
                if keep_paused {
                    s.paused = current.paused;
                }
                db.set_settings(&s)?;
                if s.time_zone != current.time_zone {
                    db.reset_schedule_slots(now())?;
                }
                Ok(())
            })?;
        }
        self.sink().settings_changed(&s);
        if s.time_zone != prev.time_zone || s.paused != prev.paused || s.harness != prev.harness {
            self.sink().org_changed();
        }
        if s.backup != old {
            self.sink().backup_updated(&self.backup_status()?);
            self.sink().alerts_updated();
        }
        if s.proxy != prev.proxy {
            self.proxy_changed(s.proxy.url != prev.proxy.url);
            // Probed again even when a probe is in flight: it may still be reading the old source.
            let office = self.clone();
            self.0.rt.spawn(async move {
                let _probing = office.0.probing.lock().await;
                office.probe_usage().await;
            });
        }
        self.pump();
        Ok(s)
    }

    pub fn set_paused(&self, paused: bool) -> Result<AppSettings> {
        let s = {
            let db = self.db();
            let s = AppSettings { paused, ..db.settings()?.unwrap_or_default() };
            db.set_settings(&s)?;
            s
        };
        self.sink().settings_changed(&s);
        self.sink().org_changed();
        self.pump();
        Ok(s)
    }

    // ------------------------------------------------------------------ backups

    pub fn backup_status(&self) -> Result<BackupStatus> {
        let running = self.0.backing_up.try_lock().is_err();
        self.status_of_backups(running)
    }

    fn status_of_backups(&self, running: bool) -> Result<BackupStatus> {
        let freq = self.settings()?.backup.frequency;
        let mut st = self.db().backup_status()?.unwrap_or_default();
        st.running = running;
        st.next_at = backup::next_at(freq, &st, now());
        Ok(st)
    }

    /// Backs up now, whatever the schedule says. Fails if a backup is already running.
    pub async fn backup_now(&self) -> Result<BackupStatus> {
        if self.0.sandbox {
            return Err(AppError::conflict("This office is a sandbox copy, so it never backs up."));
        }
        let Ok(backing_up) = self.0.backing_up.clone().try_lock_owned() else {
            return Err(AppError::conflict("A backup is already running."));
        };
        self.run_backup(backing_up, now(), BACKUP_LIMIT).await
    }

    /// Backs up if an automatic backup is due at `at` and the last one is out of date or gone.
    pub async fn backup_tick(&self, at: Ts) -> Result<()> {
        if self.0.sandbox {
            return Ok(());
        }
        let settings = self.settings()?.backup;
        let st = self.db().backup_status()?.unwrap_or_default();
        if !backup::is_due(settings.frequency, &st, at) {
            return Ok(());
        }
        let Ok(backing_up) = self.0.backing_up.clone().try_lock_owned() else { return Ok(()) };
        let dir = self.data_dir().to_path_buf();
        let fingerprint = tokio::task::spawn_blocking(move || backup::fingerprint(&dir))
            .await
            .map_err(|e| AppError::internal(format!("backup check: {e}")))?;
        // A manual backup could have finished before we acquired the lock, or
        // the user could have changed the backup settings during the scan.
        let mut st = self.db().backup_status()?.unwrap_or_default();
        if self.settings()?.backup != settings || !backup::is_due(settings.frequency, &st, at) {
            return Ok(());
        }
        if fingerprint.is_some_and(|fp| backup::up_to_date(&st, &fp, &settings.dir, self.data_dir())) {
            st.checked_at = Some(at);
            self.db().set_backup_status(&st)?;
            self.sink().backup_updated(&self.status_of_backups(false)?);
            self.sink().alerts_updated();
            return Ok(());
        }
        if let Err(e) = self.run_backup(backing_up, at, BACKUP_LIMIT).await {
            log!("backup failed: {e}");
        }
        Ok(())
    }

    /// Records the outcome either way, a write still going after `limit` as a failure. The write holds
    /// `backing_up` until it ends, so a stuck one stops the next from starting on top of it. Pops up once
    /// when backups stop working: on the attempt that first finds the backup alert up. Both sides are judged at an
    /// attempt's start, so one that runs across the line pops up once, not on it and again on the next.
    async fn run_backup(&self, backing_up: tokio::sync::OwnedMutexGuard<()>, at: Ts, limit: Duration) -> Result<BackupStatus> {
        let prev = self.db().backup_status()?.unwrap_or_default();
        let up_before = backup::alert(&self.settings()?.backup, &prev, prev.last_attempt_at.unwrap_or(at)).is_some();
        self.sink().backup_updated(&self.status_of_backups(true)?);
        let office = self.clone();
        // Both sides must finish before another backup starts. The writer can
        // outlive a timeout, and the caller still has to persist the result.
        let backing_up = Arc::new(backing_up);
        let writer = Arc::clone(&backing_up);
        let write = tokio::task::spawn_blocking(move || {
            let _guard = writer;
            office.write_backup(at)
        });
        let result = match tokio::time::timeout(limit, write).await {
            Ok(done) => done.unwrap_or_else(|e| Err(AppError::internal(format!("backup task: {e}")))),
            Err(_) => Err(AppError::internal(format!(
                "The backup took over {} minutes, so OmegaStar stopped waiting. Check that the backup folder is reachable and OmegaStar is allowed to use it.",
                limit.as_secs() / 60
            ))),
        };
        let mut st = self.db().backup_status()?.unwrap_or_default();
        st.last_attempt_at = Some(at);
        match &result {
            Ok((file, sum, fingerprint)) => {
                st.last_at = Some(at);
                st.last_file = Some(file.clone());
                st.last_bytes = Some(sum.bytes);
                st.skipped = sum.skipped;
                st.left_out = sum.left_out;
                st.fingerprint = fingerprint.clone();
                st.last_error = None;
            }
            Err(e) => st.last_error = Some(e.message.clone()),
        }
        self.db().set_backup_status(&st)?;
        drop(backing_up);
        let st = self.backup_status()?;
        self.sink().backup_updated(&st);
        self.sink().alerts_updated();
        if !up_before {
            if let Some(Alert::Backup { last_at, error, .. }) = self.alerts_at(at)?.into_iter().find(|a| a.kind() == "backup") {
                self.sink().notify("Backups aren't working", &backup::alert_body(last_at, &error, Local::now()));
            }
        }
        result.map(|_| st)
    }

    /// Writes the zip beside older backups, then prunes. Returns the zip's path, and the office's
    /// fingerprint, taken before the snapshot so a change during the backup is caught next time.
    fn write_backup(&self, at: Ts) -> Result<(String, backup::Summary, Option<String>)> {
        let settings = self.settings()?.backup;
        let dir = backup::validate_dir(&settings.dir, self.data_dir())?;
        backup::make_dir(&dir)?;
        let last_bytes = self.db().backup_status()?.unwrap_or_default().last_bytes;
        backup::make_room(&dir, settings.keep, last_bytes, free_bytes, backup::on_disk)?;
        let mut stamp = at.with_timezone(&Local);
        while dir.join(backup::file_name(stamp)).exists() || dir.join(backup::file_name(stamp)).with_extension("incomplete.zip").exists() {
            stamp += chrono::Duration::seconds(1);
        }
        let file = dir.join(backup::file_name(stamp));
        let manifest = json!({
            "app": "OmegaStar",
            "version": env!("CARGO_PKG_VERSION"),
            "createdAt": at,
            "officeFolder": self.data_dir(),
            "restore": backup::RESTORE_STEPS,
        });
        let fingerprint = backup::fingerprint(self.data_dir());
        let mut scratch = tempfile::Builder::new();
        scratch.prefix("omegastar-snapshot-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            scratch.permissions(fs::Permissions::from_mode(0o700));
        }
        let scratch = scratch.tempdir()?;
        let snapshot = scratch.path().join("office.db");
        let partial = PathBuf::from(format!("{}{}", file.display(), backup::PARTIAL));
        // Its own statement, so the store is free again before the zip goes to a folder that may hang.
        let snapped = self.db().snapshot_to(&snapshot);
        let written = snapped
            .and_then(|_| backup::prepare_snapshot(&snapshot))
            .and_then(|_| backup::write_archive(self.data_dir(), &snapshot, &partial, manifest))
            .and_then(|sum| backup::check_archive(&partial, self.data_dir()).map(|_| sum));
        let done = written.and_then(|sum| {
            backup::finish_archive(&partial, &file, sum.skipped)?;
            Ok(sum)
        });
        if done.is_err() {
            let _ = fs::remove_file(&partial);
        }
        let sum = done?;
        if let Err(e) = backup::prune(&dir, settings.keep) {
            log!("could not prune old backups: {e}");
        }
        Ok((file.to_string_lossy().into_owned(), sum, fingerprint))
    }

    // ------------------------------------------------------------------ alerts

    /// What OmegaStar itself needs you for, for the Inbox: today only automatic backups failing for longer
    /// than the copies they keep cover. None in a sandbox, and none you archived until what caused it comes back.
    pub fn alerts(&self) -> Result<Vec<Alert>> {
        self.alerts_at(now())
    }

    /// The alerts showing at `at`, so an attempt is judged at its own start, as the one before it was.
    fn alerts_at(&self, at: Ts) -> Result<Vec<Alert>> {
        if self.0.sandbox {
            return Ok(vec![]);
        }
        let st = self.db().backup_status()?.unwrap_or_default();
        let archived = self.db().archived_alerts()?;
        let backup = backup::alert(&self.settings()?.backup, &st, at);
        Ok(backup.into_iter().filter(|a| archived.get(a.kind()) != Some(&a.episode())).collect())
    }

    /// Archives the alert of `kind` showing now until what caused it comes back; nothing when none shows.
    /// Returns the alerts still showing.
    pub fn archive_alert(&self, kind: &str) -> Result<Vec<Alert>> {
        if !Alert::KINDS.contains(&kind) {
            return Err(AppError::invalid("There's no alert of that kind."));
        }
        let Some(alert) = self.alerts()?.into_iter().find(|a| a.kind() == kind) else { return self.alerts() };
        {
            let db = self.db();
            let mut archived = db.archived_alerts()?;
            archived.insert(kind.to_string(), alert.episode());
            db.set_archived_alerts(&archived)?;
        }
        self.sink().alerts_updated();
        self.alerts()
    }

    // ------------------------------------------------------------------ transcripts

    /// Sweeps old transcripts five minutes after launch, then once a day.
    pub fn spawn_transcript_sweep(&self) {
        let office = self.clone();
        self.0.rt.spawn(async move {
            let mut every = tokio::time::interval_at(tokio::time::Instant::now() + SWEEP_FIRST, SWEEP_EVERY);
            every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                every.tick().await;
                let o = office.clone();
                match tokio::task::spawn_blocking(move || o.sweep_transcripts(now())).await {
                    Ok(Ok(_)) => {}
                    Ok(Err(e)) => log!("deleting old transcripts failed: {e}"),
                    Err(e) => log!("deleting old transcripts failed: {e}"),
                }
            }
        });
    }

    /// Deletes the transcripts and logs of runs that finished more than `transcript_days` before `at`. The rest
    /// of each run's folder (the pages it showed, archives) and its row and report stay. Returns how many went.
    pub(super) fn sweep_transcripts(&self, at: Ts) -> Result<usize> {
        let Some(days) = self.settings()?.transcript_days else { return Ok(0) };
        let runs_dir = self.0.data_dir.join("runs");
        let ids: Vec<String> = fs::read_dir(&runs_dir)?
            .flatten()
            .filter(|e| e.path().join(TRANSCRIPT).is_file())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        let runs = self.db().runs_by_id(&ids)?;
        let mut deleted = 0;
        for id in expired(&runs, at - chrono::Duration::days(days.into())) {
            let dir = runs_dir.join(id);
            match fs::remove_file(dir.join(TRANSCRIPT)) {
                Ok(()) => deleted += 1,
                Err(e) => log!("could not delete the transcript of run {id}: {e}"),
            }
            let _ = fs::remove_file(dir.join("stderr.log"));
        }
        if deleted > 0 {
            log!("deleted the transcripts of {deleted} runs that finished over {days} days ago");
        }
        Ok(deleted)
    }

    // ------------------------------------------------------------------ usage limits

    pub fn usage_limits(&self) -> UsageLimits {
        lock(&self.0.usage).clone()
    }

    /// Probes now, unless a probe finished while this call waited for the one in flight.
    pub async fn refresh_usage(&self) -> UsageLimits {
        let seen = self.usage_limits().observed_at;
        let _probing = self.0.probing.lock().await;
        if self.usage_limits().observed_at == seen {
            self.probe_usage().await;
        }
        self.usage_limits()
    }

    /// Callers hold `probing`. Behind a CLI proxy, its accounts' limits are the office's, not those of
    /// the account Claude Code is signed in to.
    pub(super) async fn probe_usage(&self) {
        let Ok(settings) = self.settings() else { return };
        let codex = self.probe_codex_usage(&settings).await;
        let pool_codex = matches!(codex, Some(codex::Limits::OfficeProxy));
        if let Some(codex::Limits::Direct(limits)) = codex {
            self.set_codex_limits(limits);
        }
        let sample = if settings.proxy.url.is_empty() {
            let Some(program) = claude::locate(settings.claude_path.as_deref()) else { return };
            claude::probe_usage(&program, &self.0.data_dir).await
        } else {
            let read = match proxy::usage(&settings.proxy, pool_codex).await {
                Ok(readings) => {
                    if let Some(limits) = readings.codex {
                        self.set_codex_limits(limits);
                    }
                    readings.claude
                }
                Err(error) => {
                    if pool_codex {
                        self.set_codex_limits(CodexLimits { note: Some(error.message.clone()), ..CodexLimits::default() });
                    }
                    Err(error)
                }
            };
            self.0.proxy_refused.store(read.as_ref().is_err_and(|f| f.refused), Ordering::Relaxed);
            self.set_proxy_issue(read.as_ref().err().map(|f| f.message.clone()));
            read.ok()
        };
        if let Some(sample) = sample {
            self.observe_usage(sample, true);
        }
    }

    fn set_proxy_issue(&self, issue: Option<String>) {
        let next = {
            let mut u = lock(&self.0.usage);
            if u.proxy_issue == issue {
                return;
            }
            u.proxy_issue = issue;
            u.clone()
        };
        self.sink().usage_updated(&next);
    }

    /// The proxy settings changed, so a key it refused may work now. With another source of limits
    /// (`new_source`), the old one's readings and hold mean nothing: a run that meets a limit holds again.
    fn proxy_changed(&self, new_source: bool) {
        self.0.proxy_refused.store(false, Ordering::Relaxed);
        let next = {
            let mut u = lock(&self.0.usage);
            *u = if new_source {
                UsageLimits { account_issue: u.account_issue.take(), ..UsageLimits::default() }
            } else {
                UsageLimits { proxy_issue: None, ..u.clone() }
            };
            u.clone()
        };
        if new_source {
            if let Err(e) = self.db().set_held_until(None) {
                log!("could not clear the usage hold: {e}");
            }
        }
        self.sink().usage_updated(&next);
    }

    pub(super) fn observe_usage(&self, sample: claude::UsageSample, from_probe: bool) {
        let (next, released) = {
            let mut u = lock(&self.0.usage);
            let held = u.held_until;
            *u = merge_usage(&u, sample, from_probe, now());
            (u.clone(), held.filter(|_| u.held_until.is_none()))
        };
        self.sink().usage_updated(&next);
        if let Some(until) = released {
            log!("hold for the usage limit ended early: a usage check showed room (it held work until {})", until.with_timezone(&Local).format("%Y-%m-%d %H:%M"));
            if let Err(e) = self.db().set_held_until(None) {
                log!("could not clear the usage hold: {e}");
            }
            self.pump();
        }
    }

    /// Holds the office until `until`, when the usage limit resets or a rate limit has had time to ease: no run
    /// starts before then. Tells you once, when the hold is new.
    pub(super) fn hold_until(&self, until: Ts, why: Limit) {
        let at = now();
        let (next, new) = {
            let mut u = lock(&self.0.usage);
            let new = u.held_until.is_none_or(|t| t <= at);
            if u.held_until.is_none_or(|t| until > t) {
                u.held_until = Some(until);
                u.held_for_rate_limit = why == Limit::Transient;
            }
            (u.clone(), new)
        };
        if let Err(e) = self.db().set_held_until(next.held_until) {
            log!("could not save the usage hold: {e}");
        }
        self.save_rate_limits();
        self.sink().usage_updated(&next);
        if new {
            log!("holding work for {} until {}", why.as_str(), until.with_timezone(&Local).format("%Y-%m-%d %H:%M"));
            let time = until.with_timezone(&Local).format("%-I:%M %P");
            match why {
                Limit::Usage => self.sink().notify("Waiting for the usage limit", &format!("Work starts again at {time}, when the limit resets.")),
                Limit::Transient => self.sink().notify("Waiting out a rate limit", &format!("Claude is turning requests away for now, so work starts again at {time}.")),
            }
        }
    }

    /// Keeps the rate limits in a row and whether the hold is for one in the store, so a restart keeps the backoff and a
    /// usage check after it cannot end a rate limit's hold.
    pub(super) fn save_rate_limits(&self) {
        let (n, holding) = (self.0.transient_limits.load(Ordering::SeqCst), self.usage_limits().held_for_rate_limit);
        if let Err(e) = self.db().set_rate_limits(n, holding) {
            log!("could not save the rate limits: {e}");
        }
    }

    /// Ends a hold whose reset time has come, Claude's or Codex's. Returns whether there was one.
    pub(super) fn release_hold(&self, now: Ts) -> bool {
        let codex = self.release_codex_hold(now);
        self.release_claude_hold(now) || codex
    }

    fn release_claude_hold(&self, now: Ts) -> bool {
        let (next, until, why) = {
            let mut u = lock(&self.0.usage);
            let Some(until) = u.held_until.filter(|t| *t <= now) else { return false };
            let why = if u.held_for_rate_limit { Limit::Transient } else { Limit::Usage };
            u.held_until = None;
            u.held_for_rate_limit = false;
            (u.clone(), until, why)
        };
        log!("hold for {} ended (it held work until {})", why.as_str(), until.with_timezone(&Local).format("%Y-%m-%d %H:%M"));
        if let Err(e) = self.db().set_held_until(None) {
            log!("could not clear the usage hold: {e}");
        }
        self.sink().usage_updated(&next);
        true
    }

    /// The harness `employee_id`'s runs use; Claude when they or the settings cannot be read.
    pub(super) fn harness_of(&self, employee_id: &str) -> Harness {
        let db = self.db();
        let settings = db.settings().ok().flatten().unwrap_or_default();
        db.employee(employee_id).ok().flatten().map(|e| harness_for(&e, &settings)).unwrap_or_default()
    }

    /// Whether Codex holds its employees' runs at `at`.
    pub(super) fn codex_held(&self, at: Ts) -> bool {
        lock(&self.0.codex_hold).until.is_some_and(|t| t > at)
    }

    /// Holds Codex employees' runs until `until`, as `hold_until` holds Claude's. Tells you once, when the hold is new.
    pub(super) fn hold_codex_until(&self, until: Ts, why: Limit) {
        let at = now();
        let (new, kept) = {
            let mut h = lock(&self.0.codex_hold);
            let new = h.until.is_none_or(|t| t <= at);
            if h.until.is_none_or(|t| until > t) {
                h.until = Some(until);
                h.rate = why == Limit::Transient;
            }
            (new, h.clone())
        };
        self.keep_codex_hold(&kept);
        if new {
            log!("holding Codex work for {} until {}", why.as_str(), until.with_timezone(&Local).format("%Y-%m-%d %H:%M"));
            let time = until.with_timezone(&Local).format("%-I:%M %P");
            match why {
                Limit::Usage => self.sink().notify("Waiting for Codex's usage limit", &format!("Codex work starts again at {time}, when its limit resets.")),
                Limit::Transient => self.sink().notify("Waiting out a Codex rate limit", &format!("Codex is turning requests away for now, so its work starts again at {time}.")),
            }
        }
    }

    /// Holds Codex employees' runs for a rate limit, longer each time in a row (`rate_wait`).
    pub(super) fn hold_codex_for_transient_limit(&self, stated: Option<chrono::Duration>) {
        let at = now();
        let n = {
            let mut h = lock(&self.0.codex_hold);
            if h.until.is_some_and(|t| t > at) {
                return;
            }
            h.streak += 1;
            h.streak - 1
        };
        self.hold_codex_until(at + super::runs::rate_wait(n, stated), Limit::Transient);
    }

    /// A Codex run worked: the next rate limit waits the shortest time again.
    pub(super) fn codex_ran(&self) {
        let kept = {
            let mut h = lock(&self.0.codex_hold);
            if h.streak == 0 {
                return;
            }
            h.streak = 0;
            h.clone()
        };
        self.keep_codex_hold(&kept);
    }

    /// Saves Codex's hold, so a restart keeps it and its backoff. Called with no lock held.
    fn keep_codex_hold(&self, h: &CodexHold) {
        if let Err(e) = self.db().set_codex_hold(h) {
            log!("could not save the Codex hold: {e}");
        }
        self.sink().usage_updated(&self.usage_limits());
    }

    fn release_codex_hold(&self, now: Ts) -> bool {
        let kept = {
            let mut h = lock(&self.0.codex_hold);
            let Some(until) = h.until.filter(|t| *t <= now) else { return false };
            log!("Codex hold for {} ended (it held work until {})", if h.rate { "rate limit" } else { "usage limit" }, until.with_timezone(&Local).format("%Y-%m-%d %H:%M"));
            (h.until, h.rate) = (None, false);
            h.clone()
        };
        self.keep_codex_hold(&kept);
        true
    }

    /// A Codex run's reading of Codex's own windows: only the windows it reports change.
    pub(super) fn observe_codex_usage(&self, sample: claude::UsageSample) {
        let next = {
            let mut u = lock(&self.0.usage);
            let pooled = u.codex.as_ref().is_some_and(|c| !c.accounts.is_empty());
            if pooled {
                return;
            }
            let old = u.codex.take().unwrap_or_default();
            u.codex = Some(CodexLimits { five_hour: sample.five_hour.or(old.five_hour), seven_day: sample.seven_day.or(old.seven_day), ..CodexLimits::default() });
            u.clone()
        };
        self.sink().usage_updated(&next);
    }

    /// When the office proxy's Codex accounts have room again, from a reading taken now: behind a proxy Codex names
    /// no reset time itself. `None` when Codex is not on the proxy's accounts, when one of them still has room (the
    /// limit is a passing one), or when the proxy cannot say.
    pub(super) async fn codex_pool_reset(&self) -> Option<Ts> {
        let pooled = self.usage_limits().codex.is_some_and(|c| !c.accounts.is_empty());
        if !pooled || self.0.proxy_refused.load(Ordering::Relaxed) {
            return None;
        }
        let usage = tokio::time::timeout(POOL_READ_LIMIT, self.refresh_usage()).await.ok()?;
        proxy::codex_pool_reset(&usage.codex?.accounts, now())
    }

    /// Asks Codex for its limits, when the office default or any employee runs on it.
    async fn probe_codex_usage(&self, settings: &AppSettings) -> Option<codex::Limits> {
        let in_use = settings.harness == Harness::Codex || self.db().employees().is_ok_and(|es| es.iter().any(|e| e.harness == Some(Harness::Codex)));
        let program = codex::locate(settings.codex_path.as_deref()).filter(|_| in_use)?;
        Some(codex::limits(&program, &settings.proxy.url).await)
    }

    fn set_codex_limits(&self, limits: CodexLimits) {
        let next = {
            let mut u = lock(&self.0.usage);
            u.codex = Some(limits);
            u.clone()
        };
        self.sink().usage_updated(&next);
    }

    // ------------------------------------------------------------------ account

    /// Asks Claude Code which account it is signed in to and caches the answer, `None` when it
    /// could not tell. The only `claude auth status` cache in the app.
    pub(super) async fn refresh_account(&self) {
        let settings = self.settings().unwrap_or_default();
        let account = signed_in(&settings).await;
        *lock(&self.0.account) = Some((now(), account.clone()));
        let recorded = match self.db().company() {
            Ok(c) => c.and_then(|c| c.email),
            Err(e) => {
                log!("reading the account set up for the office failed: {e}");
                return;
            }
        };
        // Behind the CLI proxy, runs work whichever account Claude Code is signed in to, or none.
        let issue = if settings.proxy.url.is_empty() { account_issue(recorded.as_deref(), account.as_ref()) } else { None };
        let changed = {
            let mut u = lock(&self.0.usage);
            (u.account_issue != issue).then(|| {
                u.account_issue = issue.clone();
                u.clone()
            })
        };
        if let Some(next) = changed {
            self.sink().usage_updated(&next);
            if let Some(i) = &issue {
                self.sink().notify("Routines are paused", &i.message);
            }
        }
        // Background work waits for the first check, so this may be what starts it.
        self.pump();
    }

    /// Makes the account Claude Code is signed in to now the office's own, which ends an account pause.
    pub async fn use_signed_in_account(&self) -> Result<Company> {
        let account = signed_in(&self.settings()?).await;
        let email = account
            .as_ref()
            .filter(|a| a.logged_in)
            .and_then(|a| a.email.clone())
            .ok_or_else(|| AppError::invalid("Claude Code is not signed in."))?;
        let c = {
            let db = self.db();
            if db.company()?.is_none() {
                return Err(AppError::invalid("finish setting up first"));
            }
            Self::edit_org(&db, |org| {
                org.company.email = Some(email);
                Ok(org.company.clone())
            })?
        };
        *lock(&self.0.account) = Some((now(), account));
        let next = {
            let mut u = lock(&self.0.usage);
            u.account_issue = None;
            u.clone()
        };
        self.sink().org_changed();
        self.sink().usage_updated(&next);
        self.pump();
        Ok(c)
    }

    /// The last account check and when it ran; `None` when it has not run yet.
    pub(super) fn account_cached(&self) -> Option<(Ts, Option<Account>)> {
        lock(&self.0.account).clone()
    }

    /// The stamp for a run starting now. Records the organisation, never the email.
    pub(super) fn run_build(&self) -> RunBuild {
        let org = self.account_cached().and_then(|(_, a)| a).and_then(|a| a.org_name);
        RunBuild { app: self.0.build.clone(), claude: None, org }
    }

    pub fn skill_catalog(&self) -> Vec<SkillInfo> {
        catalog::scan(&catalog::config_dir())
    }

    pub fn importable_skills(&self) -> ImportableSkills {
        catalog::importable(&catalog::config_dir())
    }
}

/// Folds a usage observation into the cached limits. A run's `rate_limit_event` updates only the
/// windows it reports. A `/usage` probe replaces both; its reset time is only text, so a still
/// future exact reset time from an earlier run is kept.
///
/// The hold and the account issue carry over, except that a probe showing room in every window the
/// account has ends a usage limit's hold. A window it does not report holds nothing back: a pool of Team seats has
/// no 7-day limit. A rate limit is not in the windows, so room there never ends its hold.
fn merge_usage(old: &UsageLimits, sample: claude::UsageSample, from_probe: bool, now: Ts) -> UsageLimits {
    let subscription = sample.five_hour.is_some() || sample.seven_day.is_some();
    let account_issue = old.account_issue.clone();
    let proxy_issue = old.proxy_issue.clone();
    if from_probe && !subscription {
        return UsageLimits { five_hour: None, seven_day: None, observed_at: Some(now), subscription: false, held_until: old.held_until, held_for_rate_limit: old.held_for_rate_limit, account_issue, proxy_issue, accounts: vec![], codex: old.codex.clone() };
    }
    let room = |w: &Option<UsageWindow>| w.as_ref().is_none_or(|w| w.percent < 100.0);
    let held_until = if from_probe && !old.held_for_rate_limit && room(&sample.five_hour) && room(&sample.seven_day) { None } else { old.held_until };
    let fold = |old: &Option<UsageWindow>, new: Option<UsageWindow>| match new {
        None if from_probe => None,
        None => old.clone(),
        Some(mut w) => {
            // A proxy's first reset can now belong to a different account or window.
            if w.resets_at.is_none() && sample.accounts.is_empty() {
                w.resets_at = old.as_ref().and_then(|o| o.resets_at).filter(|t| *t > now);
            }
            Some(w)
        }
    };
    UsageLimits {
        five_hour: fold(&old.five_hour, sample.five_hour),
        seven_day: fold(&old.seven_day, sample.seven_day),
        observed_at: Some(now),
        subscription: true,
        held_until,
        held_for_rate_limit: old.held_for_rate_limit,
        account_issue,
        proxy_issue,
        // A run's own reading is the signed-in account's alone, so the last probe's accounts stand.
        accounts: if from_probe { sample.accounts } else { old.accounts.clone() },
        codex: old.codex.clone(),
    }
}

/// The runs whose transcripts the sweep deletes: those that finished before `cutoff`. Pure.
fn expired(runs: &[Run], cutoff: Ts) -> Vec<&str> {
    runs.iter().filter(|r| r.state.is_finished() && r.ended_at.is_some_and(|t| t < cutoff)).map(|r| r.id.as_str()).collect()
}

/// The account Claude Code is signed in to; `None` when it is not found or could not tell.
async fn signed_in(settings: &AppSettings) -> Option<Account> {
    let program = claude::locate(settings.claude_path.as_deref())?;
    claude::auth_status(&program, &settings.proxy.env()).await
}

/// Why routines must wait for the account: Claude Code is signed out, or signed in to another account
/// than `recorded`, the one set up. `None` when it is the same, or when either is unknown.
fn account_issue(recorded: Option<&str>, now: Option<&Account>) -> Option<AccountIssue> {
    let (recorded, now) = (recorded?, now?);
    if !now.logged_in {
        return Some(AccountIssue { message: "Claude Code is signed out, so routines are paused until you sign in again.".into(), signed_in_as: None });
    }
    let current = now.email.as_deref()?;
    (!current.eq_ignore_ascii_case(recorded)).then(|| AccountIssue {
        message: format!("Claude Code is signed in as {current} instead of {recorded}, so routines are paused until you switch back."),
        signed_in_as: Some(current.to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{open_office, temp_dir, Told};

    fn window(percent: f64) -> Option<UsageWindow> {
        Some(UsageWindow { percent, resets_at: None, resets_text: None })
    }

    #[test]
    fn a_proxy_does_not_inherit_an_unusable_session_reset() {
        let at = Utc::now();
        let old = UsageLimits {
            five_hour: Some(UsageWindow { percent: 30.0, resets_at: Some(at + chrono::Duration::hours(1)), resets_text: None }),
            ..UsageLimits::default()
        };
        let blocked = AccountUsage {
            name: "seat".into(), five_hour: old.five_hour.clone(), seven_day: window(100.0), blocked_by_week: true, signed_out: false, model_weeks: vec![],
            five_hour_share: None, seven_day_share: None,
        };
        let sample = claude::UsageSample { five_hour: window(100.0), seven_day: window(100.0), accounts: vec![blocked] };
        assert_eq!(merge_usage(&old, sample, true, at).five_hour.unwrap().resets_at, None);
    }

    #[test]
    fn the_hold_and_account_issue_survive_a_merge_until_a_probe_shows_room() {
        let at = Utc::now();
        let issue = AccountIssue { message: "Paused.".into(), signed_in_as: None };
        let old = UsageLimits { held_until: Some(at + chrono::Duration::hours(2)), account_issue: Some(issue.clone()), ..UsageLimits::default() };
        let from_run = merge_usage(&old, claude::UsageSample { five_hour: window(100.0), seven_day: None, accounts: vec![] }, false, at);
        assert_eq!((from_run.held_until, from_run.account_issue.as_ref()), (old.held_until, Some(&issue)));
        let full = merge_usage(&old, claude::UsageSample { five_hour: window(100.0), seven_day: window(40.0), accounts: vec![] }, true, at);
        assert_eq!((full.held_until, full.account_issue.as_ref()), (old.held_until, Some(&issue)));
        let room = merge_usage(&old, claude::UsageSample { five_hour: window(12.0), seven_day: window(40.0), accounts: vec![] }, true, at);
        assert_eq!((room.held_until, room.account_issue), (None, Some(issue)));
        let no_week = merge_usage(&old, claude::UsageSample { five_hour: window(20.0), seven_day: None, accounts: vec![] }, true, at);
        assert_eq!(no_week.held_until, None, "an account with no 7-day window is not held for one");
        let full_week = merge_usage(&old, claude::UsageSample { five_hour: None, seven_day: window(100.0), accounts: vec![] }, true, at);
        assert_eq!(full_week.held_until, old.held_until);
        let rate = UsageLimits { held_for_rate_limit: true, ..old.clone() };
        let room = merge_usage(&rate, claude::UsageSample { five_hour: window(12.0), seven_day: window(40.0), accounts: vec![] }, true, at);
        assert_eq!((room.held_until, room.held_for_rate_limit), (old.held_until, true), "room in the windows never ends a rate limit's hold");
    }

    fn account(logged_in: bool, email: Option<&str>) -> Account {
        Account { logged_in, email: email.map(String::from), org_name: None, plan: None }
    }

    /// A `codex` at `program` that is signed in to nothing and sends its requests to the provider at `base`.
    #[cfg(unix)]
    fn codex_on_provider(program: &Path, base: &str) {
        let script = r#"#!/bin/sh
read -r init
echo '{"id":1,"result":{}}'
read -r initialized
read -r limits
echo '{"id":2,"error":{"message":"account authentication required"}}'
read -r config
echo '{"id":3,"result":{"config":{"model_provider":"router","model_providers":{"router":{"base_url":"PROXY/v1/"}}}}}'
"#;
        crate::fixtures::program(program, script.replace("PROXY", base));
    }

    /// The office runs Codex, the one at `program`, through the proxy at `url`.
    #[cfg(unix)]
    fn run_codex_through(office: &Office, program: &Path, url: String) {
        let mut settings = office.settings().unwrap();
        settings.harness = Harness::Codex;
        settings.codex_path = Some(program.to_string_lossy().into_owned());
        settings.proxy = ProxySettings { url, management_key: "right-key".into(), ..ProxySettings::default() };
        office.db().set_settings(&settings).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn codex_using_the_office_proxy_reports_its_own_windows() {
        let dir = temp_dir("codex-proxy");
        let office = open_office(&dir).await;
        let url = proxy::fake_proxy().await;
        let program = dir.join("codex");
        codex_on_provider(&program, &url);
        run_codex_through(&office, &program, url);
        let usage = office.refresh_usage().await;
        let codex = usage.codex.unwrap();
        assert_eq!(codex.five_hour.map(|w| w.percent), Some(34.0), "{:?}", codex.note);
        assert_eq!(codex.seven_day.map(|w| w.percent), Some(51.0));
        assert_eq!(usage.five_hour.unwrap().percent, 60.0);
        assert_eq!(usage.accounts.len(), 2);
        office.observe_codex_usage(claude::UsageSample { five_hour: window(92.0), ..Default::default() });
        let pooled = office.usage_limits().codex.unwrap();
        assert_eq!(pooled.accounts.len(), 1);
        assert_eq!(pooled.five_hour.unwrap().percent, 34.0);

        assert_eq!(office.codex_pool_reset().await, None, "the account has room, so the limit is a passing one");

        codex_on_provider(&program, "https://other.example.org");
        let other = office.refresh_usage().await.codex.unwrap();
        assert!(other.accounts.is_empty() && other.five_hour.is_none() && other.seven_day.is_none());
        assert!(other.note.is_some());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_codex_limit_behind_the_proxy_waits_for_its_accounts_to_have_room() {
        let dir = temp_dir("codex-pool-reset");
        let office = open_office(&dir).await;
        let program = dir.join("codex");
        let url = proxy::fake_proxy_out_of_codex().await;
        codex_on_provider(&program, &url);
        run_codex_through(&office, &program, url);
        assert_eq!(office.codex_pool_reset().await, None, "no reading yet says Codex is on the proxy's accounts");
        assert_eq!(office.usage_limits().observed_at, None, "so the proxy was not asked");
        office.refresh_usage().await;
        assert_eq!(office.codex_pool_reset().await.map(|t| t.timestamp()), Some(2000000000), "its only account's 5-hour window resets then");
        office.0.proxy_refused.store(true, Ordering::Relaxed);
        assert_eq!(office.codex_pool_reset().await, None, "a refused key is not tried again");
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn turning_on_a_proxy_drops_the_old_hold_and_a_refused_key_stops_the_monitor() {
        let dir = temp_dir("proxy");
        Store::open(&dir.join("office.db")).unwrap().set_held_until(Some(Utc::now() + chrono::Duration::hours(3))).unwrap();
        let office = open_office(&dir).await;
        let url = proxy::fake_proxy().await;
        let with = |api_key: &str, management_key: &str| AppSettings {
            proxy: ProxySettings { url: url.clone(), api_key: api_key.into(), management_key: management_key.into() },
            ..office.settings().unwrap()
        };

        assert!(office.save_settings(with("api-key", "api-key")).is_err(), "an API key is not the management key");
        office.save_settings(with("api-key", "")).unwrap();
        office.refresh_usage().await;
        let u = office.usage_limits();
        assert!(u.subscription, "a pool with no management key is not taken for an API-key account with no limits");
        assert!(u.proxy_issue.is_some_and(|i| i.contains("management key")), "it says how to show the limits");
        office.save_settings(with("api-key", "wrong-key")).unwrap();
        assert_eq!(office.usage_limits().held_until, None, "the signed-in account's hold means nothing for the pool");
        assert_eq!(office.db().held_until().unwrap(), None);
        office.refresh_usage().await;
        assert!(office.0.proxy_refused.load(Ordering::Relaxed));
        assert!(office.usage_limits().proxy_issue.is_some_and(|i| i.contains("invalid management key")));

        office.save_settings(with("api-key", "right-key")).unwrap();
        assert!(!office.0.proxy_refused.load(Ordering::Relaxed));
        office.refresh_usage().await;
        let u = office.usage_limits();
        assert_eq!((u.proxy_issue, u.five_hour.map(|w| w.percent)), (None, Some(60.0)));
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_tray_pause_survives_an_unrelated_settings_edit_and_expired_holds_clear() {
        let dir = temp_dir("tray");
        let office = open_office(&dir).await;
        let edit = AppSettings { max_concurrent_runs: 5, ..office.settings().unwrap() };
        office.set_paused(true).unwrap();
        assert!(office.save_settings_edit(edit.clone(), true).unwrap().paused);
        assert_eq!(office.settings().unwrap().max_concurrent_runs, 5);
        let until = now() + chrono::Duration::hours(1);
        office.hold_until(until, Limit::Usage);
        office.tick(until).unwrap();
        assert!(office.usage_limits().held_until.is_none());
        assert!(!office.save_settings_edit(edit, false).unwrap().paused, "an explicit resume still works");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn quiet_hours_start_and_end_at_different_times() {
        let dir = temp_dir("quiet");
        let office = open_office(&dir).await;
        let with = |start_minute: u16, end_minute: u16| AppSettings {
            notifications: NotificationSettings { mode: NotifyMode::All, quiet: Some(QuietHours { start_minute, end_minute }) },
            ..office.settings().unwrap()
        };
        assert!(office.save_settings(with(480, 480)).is_err());
        assert!(office.save_settings(with(1320, 1440)).is_err(), "midnight is minute 0");
        let saved = office.save_settings(with(1320, 480)).unwrap();
        assert_eq!(office.settings().unwrap().notifications, saved.notifications, "overnight, 10 pm to 8 am");
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn the_office_time_zone_changes_only_to_a_zone_you_pick() {
        let dir = temp_dir("zone");
        let office = open_office(&dir).await;
        let with = |zone: Option<&str>| AppSettings { time_zone: zone.map(String::from), ..office.settings().unwrap() };
        office.save_settings(with(Some("Australia/Sydney"))).unwrap();
        assert_eq!(office.save_settings(with(Some("Atlantis/Lost"))).unwrap_err().message, "Atlantis/Lost is not a time zone");
        assert_eq!(office.save_settings(with(None)).unwrap().time_zone.as_deref(), Some("Australia/Sydney"), "leaving it out keeps it");
        assert_eq!(office.save_settings(with(Some("Europe/London"))).unwrap().time_zone.as_deref(), Some("Europe/London"));
        assert_eq!(office.settings().unwrap().zone(), chrono_tz::Europe::London);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_sweep_takes_only_runs_that_finished_before_the_cutoff() {
        let cutoff: Ts = "2026-09-01T00:00:00Z".parse().unwrap();
        let day = chrono::Duration::days(1);
        let run = |state: RunState, ended_at: Option<Ts>| Run { state, ended_at, ..Run::new("e1", RunKind::Manual, "go".into(), cutoff - day * 60) };
        let runs = [
            run(RunState::Succeeded, Some(cutoff - day)),
            run(RunState::Failed, Some(cutoff - day * 30)),
            run(RunState::Cancelled, Some(cutoff - day)),
            run(RunState::Lost, Some(cutoff - day)),
            run(RunState::Succeeded, Some(cutoff + day)),
            run(RunState::Running, Some(cutoff - day)),
            run(RunState::Queued, Some(cutoff - day)),
            run(RunState::Succeeded, None),
        ];
        let old: Vec<&str> = runs[..4].iter().map(|r| r.id.as_str()).collect();
        assert_eq!(expired(&runs, cutoff), old, "finished before the cutoff, and only those");
    }

    #[test]
    fn new_proxy_addresses_require_a_secure_remote_origin() {
        for url in ["", "http://127.0.0.2:8317", "http://[::1]", "http://localhost", "https://proxy.example/base"] {
            assert!(validate_proxy_url(url).is_ok(), "{url}");
        }
        for url in ["http://", "http://proxy.example", "http://localhost.example", "https://name@proxy.example",
                    "https://proxy.example?a=1", "https://proxy.example#frag", "ftp://proxy.example", "http://[::2]"] {
            assert!(validate_proxy_url(url).is_err(), "{url}");
        }
    }

    #[tokio::test]
    async fn a_proxy_address_from_an_older_build_still_saves_until_it_changes() {
        let dir = temp_dir("proxy-compat");
        let office = open_office(&dir).await;
        let mut old = office.settings().unwrap();
        old.proxy.url = "http://proxy.example".into();
        office.db().set_settings(&old).unwrap();
        let mut settings = office.settings().unwrap();
        settings.max_concurrent_runs = 2;
        office.save_settings(settings.clone()).unwrap();
        settings.proxy.url = "http://another.example".into();
        assert!(office.save_settings(settings).is_err());
        drop(office);
        let _ = fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_backup_restores_to_an_office_that_opens() {
        let (dir, backups, restored) = (temp_dir("restore-from"), temp_dir("restore-zips"), temp_dir("restore-to"));
        let office = open_office(&dir).await;
        let ada = crate::fixtures::employee_named("Ada");
        office.db().save_employee(&ada).unwrap();
        let run = Run::new(&ada.id, RunKind::Manual, "Do the books.".into(), Utc::now());
        office.db().insert_run(&run, &run.id).unwrap();
        let skill = dir.join("employees").join(&ada.id).join("skills/ada-books/SKILL.md");
        fs::create_dir_all(skill.parent().unwrap()).unwrap();
        fs::write(&skill, "# Books\n").unwrap();
        let backup = BackupSettings { dir: backups.to_string_lossy().into_owned(), ..BackupSettings::default() };
        office.save_settings(AppSettings { backup, ..office.settings().unwrap() }).unwrap();
        let status = office.backup_now().await.unwrap();
        assert!(!status.running);
        assert_eq!(status.last_file, office.backup_status().unwrap().last_file);
        let zip = PathBuf::from(status.last_file.unwrap());
        drop(office);

        // Restored as the Restoring steps say: the zip's contents in place of the office folder's.
        zip::ZipArchive::new(fs::File::open(&zip).unwrap()).unwrap().extract(&restored).unwrap();
        let again = open_office(&restored).await;
        let names: Vec<String> = again.db().employees().unwrap().into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["Ada"]);
        assert_eq!(again.db().run(&run.id).unwrap().unwrap().run.prompt, "Do the books.");
        let skill = restored.join("employees").join(&ada.id).join("skills/ada-books/SKILL.md");
        assert_eq!(fs::read_to_string(skill).unwrap(), "# Books\n");
        assert!(restored.join("backup.json").is_file());
        again.backup_now().await.expect("a restored office backs up again");
        drop(again);
        for d in [dir, backups, restored] {
            let _ = fs::remove_dir_all(d);
        }
    }

    /// An older build had a switch that put the proxy's keys in backups. An office that had it on opens, keeps its keys,
    /// and backs up without them.
    #[tokio::test]
    async fn no_backup_holds_the_proxy_keys_even_where_the_old_switch_was_on() {
        let (dir, backups, restored) = (temp_dir("keys-from"), temp_dir("keys-zips"), temp_dir("keys-to"));
        let office = open_office(&dir).await;
        let mut s = office.settings().unwrap();
        s.proxy = ProxySettings { url: "https://proxy.example".into(), api_key: "synthetic-proxy-key".into(), management_key: "synthetic-management-key".into() };
        s.backup.dir = backups.to_string_lossy().into_owned();
        office.save_settings(s.clone()).unwrap();
        let old = r#"UPDATE meta SET value = json_set(value, '$.backup.includeProxyKeys', json('true')) WHERE key = 'settings'"#;
        assert_eq!(rusqlite::Connection::open(dir.join("office.db")).unwrap().execute(old, []).unwrap(), 1);
        assert_eq!(office.settings().unwrap().proxy, s.proxy, "a row that still holds the switch loads");

        let zip = office.backup_now().await.unwrap().last_file.unwrap();
        assert_eq!(office.settings().unwrap().proxy, s.proxy, "the office keeps its keys");
        drop(office);
        let mut zip = zip::ZipArchive::new(fs::File::open(&zip).unwrap()).unwrap();
        for i in 0..zip.len() {
            let (mut file, mut bytes) = (zip.by_index(i).unwrap(), vec![]);
            std::io::Read::read_to_end(&mut file, &mut bytes).unwrap();
            for key in ["synthetic-proxy-key", "synthetic-management-key"] {
                assert!(!bytes.windows(key.len()).any(|w| w == key.as_bytes()), "{key} is in {:?}", file.name());
            }
        }
        zip.extract(&restored).unwrap();
        let saved = Store::open(&restored.join("office.db")).unwrap().settings().unwrap().unwrap();
        assert_eq!(saved.proxy, ProxySettings { url: s.proxy.url, ..Default::default() }, "the address stays, the keys do not");
        assert_eq!(saved.backup, s.backup);
        for d in [dir, backups, restored] {
            let _ = fs::remove_dir_all(d);
        }
    }

    #[test]
    fn a_backup_past_its_limit_fails_and_says_why() {
        // The one thread a backup can be written on is busy, as with a folder the system holds up.
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().max_blocking_threads(1).build().unwrap();
        runtime.block_on(async {
            let (dir, backups) = (temp_dir("stall-from"), temp_dir("stall-zips"));
            let office = open_office(&dir).await;
            let backup = BackupSettings { dir: backups.to_string_lossy().into_owned(), ..BackupSettings::default() };
            office.save_settings(AppSettings { backup, ..office.settings().unwrap() }).unwrap();
            let backing_up = office.0.backing_up.clone().try_lock_owned().unwrap();
            let (free, held_up) = std::sync::mpsc::channel::<()>();
            tokio::task::spawn_blocking(move || held_up.recv());
            let e = office.run_backup(backing_up, Utc::now(), Duration::ZERO).await.unwrap_err();
            assert!(e.message.starts_with("The backup took over 0 minutes"), "{}", e.message);
            assert_eq!(office.backup_status().unwrap().last_error, Some(e.message), "recorded as any failed backup is");
            assert!(office.0.backing_up.try_lock().is_err(), "no second backup starts until the write ends");
            drop(free);
            drop(office.0.backing_up.lock().await);
            drop(office);
            for d in [dir, backups] {
                let _ = fs::remove_dir_all(d);
            }
        });
    }

    #[tokio::test]
    async fn failing_backups_pop_up_once_and_stay_in_the_inbox_until_archived_or_fixed() {
        let (dir, backups) = (temp_dir("alert-from"), temp_dir("alert-zips"));
        let told = Arc::new(Told::default());
        let office = Office::open(dir.clone(), told.clone(), Build::new("0.0.0".into())).await.unwrap();
        // A file where the folder should be, so every backup fails.
        let blocked = backups.join("taken");
        fs::write(&blocked, "").unwrap();
        let backup_to = |to: &Path| {
            let backup = BackupSettings { frequency: BackupFrequency::Daily, dir: to.to_string_lossy().into_owned(), keep: 3 };
            office.save_settings(AppSettings { backup, ..office.settings().unwrap() }).unwrap();
        };
        let told_of = || told.0.lock().unwrap().clone();
        backup_to(&blocked);
        assert_eq!(office.alerts().unwrap(), []);

        let e = office.backup_now().await.unwrap_err();
        let alerts = office.alerts().unwrap();
        assert!(matches!(&alerts[..], [Alert::Backup { last_at: None, error, .. }] if *error == e.message), "never backed up: {alerts:?}");
        office.backup_now().await.unwrap_err();
        assert_eq!(told_of(), [backup::alert_body(None, &e.message, Local::now())], "one pop-up, not one an attempt");

        assert_eq!(office.archive_alert("backup").unwrap(), []);
        office.backup_now().await.unwrap_err();
        assert_eq!(office.alerts().unwrap(), [], "archived until a good backup ends this episode");
        assert_eq!(office.archive_alert("backup").unwrap(), [], "nothing showing to archive");

        backup_to(&backups);
        office.backup_now().await.unwrap();
        assert_eq!(office.alerts().unwrap(), [], "a good backup clears it");

        // Failing for two days since: the alert came up by itself after the last attempt.
        let last_at = Utc::now() - chrono::Duration::days(4);
        let st = office.db().backup_status().unwrap().unwrap();
        let failing = BackupStatus { last_at: Some(last_at), last_attempt_at: Some(last_at + chrono::Duration::days(2)), last_error: Some("earlier".into()), ..st };
        office.db().set_backup_status(&failing).unwrap();
        backup_to(&blocked);
        let e = office.backup_now().await.unwrap_err();
        assert!(matches!(&office.alerts().unwrap()[..], [Alert::Backup { last_at: Some(t), .. }] if *t == last_at), "a new episode shows again");
        assert_eq!(told_of().len(), 2);
        assert_eq!(told_of()[1], backup::alert_body(Some(last_at), &e.message, Local::now()), "the attempt that first finds it up pops up");
        drop(office);
        for d in [dir, backups] {
            let _ = fs::remove_dir_all(d);
        }
    }

    #[tokio::test]
    async fn an_attempt_that_runs_across_the_line_pops_up_once() {
        let (dir, backups) = (temp_dir("alert-across-from"), temp_dir("alert-across-zips"));
        let told = Arc::new(Told::default());
        let office = Office::open(dir.clone(), told.clone(), Build::new("0.0.0".into())).await.unwrap();
        let blocked = backups.join("taken");
        fs::write(&blocked, "").unwrap();
        let backup = BackupSettings { frequency: BackupFrequency::Daily, dir: blocked.to_string_lossy().into_owned(), keep: 3 };
        office.save_settings(AppSettings { backup, ..office.settings().unwrap() }).unwrap();
        // The copies kept stopped covering the last good backup half an hour ago.
        let line = Utc::now() - chrono::Duration::minutes(30);
        let last_at = line - chrono::Duration::days(3);
        let st = BackupStatus { last_at: Some(last_at), last_attempt_at: Some(last_at), ..BackupStatus::default() };
        office.db().set_backup_status(&st).unwrap();
        // The first attempt starts before the line and ends after it; the retries come an hour apart.
        for at in [line - chrono::Duration::minutes(1), line + chrono::Duration::minutes(59), line + chrono::Duration::minutes(119)] {
            let backing_up = office.0.backing_up.clone().try_lock_owned().unwrap();
            office.run_backup(backing_up, at, BACKUP_LIMIT).await.unwrap_err();
        }
        assert_eq!(told.0.lock().unwrap().len(), 1, "one pop-up for the stretch");
        drop(office);
        for d in [dir, backups] {
            let _ = fs::remove_dir_all(d);
        }
    }

    #[tokio::test]
    async fn the_sweep_deletes_old_transcripts_and_keeps_their_rows() {
        let dir = temp_dir("sweep");
        let office = open_office(&dir).await;
        let at = Utc::now();
        let finished = |days: i64| {
            let mut r = Run::new("e1", RunKind::Manual, "go".into(), at - chrono::Duration::days(days));
            r.state = RunState::Succeeded;
            r.started_at = Some(r.created_at);
            r.ended_at = Some(r.created_at);
            r.summary = Some("All done.".into());
            r
        };
        let (old, recent) = (finished(40), finished(10));
        for r in [&old, &recent] {
            office.db().insert_run(r, &r.id).unwrap();
            fs::create_dir_all(dir.join("runs").join(&r.id)).unwrap();
            fs::write(dir.join("runs").join(&r.id).join("transcript.jsonl"), "{}\n").unwrap();
        }
        fs::create_dir_all(dir.join("runs/not-a-run")).unwrap();

        assert_eq!(office.sweep_transcripts(at).unwrap(), 0, "kept forever unless you choose otherwise");
        office.save_settings(AppSettings { transcript_days: Some(30), ..office.settings().unwrap() }).unwrap();
        assert_eq!(office.sweep_transcripts(at).unwrap(), 1);
        assert!(!dir.join("runs").join(&old.id).join("transcript.jsonl").exists());
        assert!(dir.join("runs").join(&old.id).exists(), "the rest of its folder, such as pages it showed, stays");
        assert!(dir.join("runs").join(&recent.id).join("transcript.jsonl").exists());
        assert!(dir.join("runs/not-a-run").exists(), "a folder no run owns is left alone");

        let gone = office.run_detail(&old.id).unwrap();
        assert!(gone.events.is_empty());
        assert_eq!(gone.run.summary.as_deref(), Some("All done."), "the row and its report stay");
        drop(office);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn account_issue_covers_each_case() {
        let ada = account(true, Some("ada@example.com"));
        assert_eq!(account_issue(Some("ada@example.com"), None), None);
        assert_eq!(account_issue(None, Some(&ada)), None);
        let out = account_issue(Some("ada@example.com"), Some(&account(false, None))).unwrap();
        assert_eq!(out.message, "Claude Code is signed out, so routines are paused until you sign in again.");
        assert_eq!(out.signed_in_as, None);
        let other = account_issue(Some("ada@example.com"), Some(&account(true, Some("bob@example.com")))).unwrap();
        assert_eq!(other.message, "Claude Code is signed in as bob@example.com instead of ada@example.com, so routines are paused until you switch back.");
        assert_eq!(other.signed_in_as.as_deref(), Some("bob@example.com"));
        assert_eq!(account_issue(Some("Ada@Example.com"), Some(&ada)), None);
    }
}
