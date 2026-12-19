import { useEffect, useId, useRef, useState } from "react";
import { call, errorMessage } from "../../api/client";
import type { AppSettings, BackupFrequency, BackupSettings, BackupStatus } from "../../api/types";
import type { Query } from "../../lib/hooks";
import { plural, relTime } from "../../lib/format";
import { Switch } from "../../components/ui";
import { Icon } from "../../components/Icon";
import { FailLine, Row, States, Stepper, Swap, dots, sentence, useRowSave, whenAt, type Change, type Saves } from "./rows";

const FREQUENCIES: { value: BackupFrequency; label: string }[] = [
  { value: "off", label: "Off" },
  { value: "hourly", label: "Hourly" },
  { value: "daily", label: "Daily" },
  { value: "weekly", label: "Weekly" },
];

/** The row that holds the backup frequency, the last and next backup, and Back up now. */
const AUTO = "Automatic backups";
/** Back up now's failures, kept apart from the frequency's saves so neither hides the other. */
const NOW = "Back up now";

const TRANSCRIPT_DAYS: { value: number | null; label: string }[] = [
  { value: null, label: "Forever" },
  { value: 365, label: "1 year" },
  { value: 90, label: "90 days" },
  { value: 30, label: "30 days" },
];

/** A backup's size: "640 KB", "46.1 MB", "1.20 GB". */
function size(bytes: number): string {
  if (bytes < 1024 * 1024) return `${Math.max(1, Math.round(bytes / 1024))} KB`;
  if (bytes < 1024 ** 3) return `${(bytes / 1024 ** 2).toFixed(1)} MB`;
  return `${(bytes / 1024 ** 3).toFixed(2)} GB`;
}

/** How long a run's transcript is kept, in words: "90 days", "1 year". */
function keptFor(days: number): string {
  return TRANSCRIPT_DAYS.find((t) => t.value === days)?.label ?? `${days} days`;
}

/** The Data and backups group's line: how often it backs up, how the last one went, and how long transcripts stay. */
export function backupSummary(s: AppSettings, st: BackupStatus | undefined): string {
  const f = s.backup.frequency;
  const often = f === "off" ? "Backs up only by hand" : `Backs up ${FREQUENCIES.find((x) => x.value === f)?.label.toLowerCase() ?? f}`;
  const last = !st ? null : st.lastError ? "last attempt failed" : st.lastAt ? `last ${whenAt(st.lastAt, true)}` : "no backups yet";
  return dots(often, last, `transcripts kept ${s.transcriptDays == null ? "forever" : keptFor(s.transcriptDays)}`);
}

/** The last and next backup, under Automatic backups. They stay as they are while a backup runs (the button says so),
 *  and change in place when it finishes, so the row never collapses and regrows. */
function LastBackup({ st, frequency, hideFailure }: { st: BackupStatus; frequency: BackupFrequency; hideFailure: boolean }) {
  const failed = !!st.lastError && !hideFailure; // cleared by the next success
  const next = frequency !== "off" && st.nextAt ? ` Next backup ${Date.parse(st.nextAt) <= Date.now() ? "within a minute" : whenAt(st.nextAt, true)}.` : null;
  return (
    <>
      <span className="set-note">{st.lastAt ? <>Last backup {whenAt(st.lastAt, true)}{st.lastBytes != null ? `, ${size(st.lastBytes)}` : null}.</> : "No backups yet."}{next}</span>
      {st.skipped > 0 ? <span className="set-note">{plural(st.skipped, "file")} couldn't be read and {st.skipped === 1 ? "was" : "were"} left out.</span> : null}
      {st.leftOut > 0 ? <span className="set-note">{st.leftOut} installers and build folders were left out.</span> : null}
      {st.lastAt && st.checkedAt && Date.parse(st.checkedAt) > Date.parse(st.lastAt) ? <span className="set-note">Nothing has changed since. Checked {relTime(st.checkedAt)}.</span> : null}
      {failed ? <span className="set-note set-err">Last attempt {relTime(st.lastAttemptAt)} failed: {sentence(st.lastError ?? "")}</span> : null}
    </>
  );
}

/** Data and backups' rows. `status` is the backup status, loaded by the page since its line needs it too. */
export function BackupRows({ s, change, saves, status, onOpenData }: {
  /** The settings as they show. */
  s: AppSettings;
  /** Saves a change to the settings, row by row. */
  change: Change;
  /** How each row's save went. */
  saves: Saves;
  /** The backup status, kept fresh by its event. */
  status: Query<BackupStatus>;
  /** Opens the office folder. */
  onOpenData: () => void;
}) {
  // "asking": backup_now hasn't answered; "waiting": it answered while the backup still runs. The row's lines, its
  // button and its "Saved" change together once the status says it has finished.
  const [phase, setPhase] = useState<"idle" | "asking" | "waiting">("idle");
  const nowSave = useRowSave(NOW);
  const failId = useId();
  const b = s.backup;
  const setBackup = (row: string, next: Partial<BackupSettings>) => change(row, (x) => ({ ...x, backup: { ...x.backup, ...next } }));

  const backUpNow = async () => {
    setPhase("asking");
    saves.clear(NOW);
    try {
      status.set(await call("backup_now"));
      setPhase("waiting");
    } catch (e) {
      setPhase("idle");
      status.reload();
      saves.failed(NOW, sentence(errorMessage(e)), () => void backUpNow());
    }
  };
  const again = useRef(() => {});
  useEffect(() => { again.current = () => void backUpNow(); });
  const st = status.data;
  useEffect(() => {
    if (phase !== "waiting" || !st || st.running) return;
    setPhase("idle");
    const failedNow = !!st.lastError && !!st.lastAttemptAt && (!st.lastAt || Date.parse(st.lastAttemptAt) > Date.parse(st.lastAt));
    if (failedNow) saves.failed(NOW, sentence(st.lastError ?? ""), () => again.current());
  }, [phase, st, saves]);
  const choose = async () => {
    saves.clear("Backup folder");
    try {
      const dir = await call("pick_backup_dir");
      if (dir && dir !== b.dir) setBackup("Backup folder", { dir });
    } catch (e) { saves.failed("Backup folder", sentence(errorMessage(e))); }
  };
  const open = async () => {
    saves.clear("Backup folder");
    try { await call("open_backup_dir"); }
    catch (e) { saves.failed("Backup folder", sentence(errorMessage(e)), () => void open()); }
  };

  const running = phase !== "idle" || !!st?.running;
  const lastKey = st ? `${st.lastAt}${st.checkedAt}${st.lastError}${st.nextAt}` : status.error ? "error" : "wait";
  return (
    <>
      <Row title="Office folder" desc={<span className="mono">{s.dataDir}</span>}>
        <button className="btn" onClick={onOpenData}><Icon name="folder" size={13} /> Open</button>
      </Row>
      <Row title="Keep transcripts" desc={<Swap on={String(s.transcriptDays)}>{s.transcriptDays == null ? "Every run's full transcript stays in the office folder." : `A run's full transcript is deleted ${keptFor(s.transcriptDays)} after it finishes. Its report and any pages it showed stay.`}</Swap>}>
        <div className="seg" role="group" aria-label="Keep transcripts">
          {TRANSCRIPT_DAYS.map((t) => (
            <button key={t.label} aria-pressed={s.transcriptDays === t.value} onClick={() => change("Keep transcripts", (x) => ({ ...x, transcriptDays: t.value }))}>{t.label}</button>
          ))}
        </div>
      </Row>
      <Row
        title={AUTO}
        desc={
          <>
            <Swap on={String(b.frequency === "off")}>{b.frequency === "off" ? "Only when you back up by hand." : "A copy of the office: employees, their history, skills and notes. Skipped when nothing has changed. App installers and build and cache folders such as node_modules are left out, unless an employee keeps them as a record."}</Swap>
            <Swap on={lastKey}>{st ? <LastBackup st={st} frequency={b.frequency} hideFailure={nowSave?.state === "failed"} /> : status.error ? <span className="set-note set-err">{sentence(status.error)}</span> : <span className="set-note">Checking…</span>}</Swap>
            <FailLine id={failId} save={nowSave} />
          </>
        }
      >
        <div className="set-hours">
          <div className="seg" role="group" aria-label="Backup frequency">
            {FREQUENCIES.map((f) => (
              <button key={f.value} aria-pressed={b.frequency === f.value} onClick={() => setBackup(AUTO, { frequency: f.value })}>{f.label}</button>
            ))}
          </div>
          <button className="btn" onClick={() => void backUpNow()} disabled={running}>
            <States at={running ? 1 : 0} labels={[<><Icon name="archive" size={13} />Back up now</>, "Backing up…"]} />
          </button>
        </div>
      </Row>
      {s.proxy.apiKey || s.proxy.managementKey ? (
        <Row title="Include proxy keys" desc={b.includeProxyKeys
          ? "Backup ZIPs include your saved proxy keys without encryption. Keep the backup folder private."
          : "New backups omit saved proxy keys. Enter them again after restoring. Older ZIPs are unchanged."}>
          <Switch checked={b.includeProxyKeys} onChange={(v) => setBackup("Include proxy keys", { includeProxyKeys: v })} label="Include proxy keys in backups" />
        </Row>
      ) : null}
      <Row title="Backup folder" desc={<Swap on={b.dir}><span className="mono">{b.dir}</span></Swap>}>
        <button className="btn" onClick={() => void choose()}>Choose…</button>
        <button className="btn" onClick={() => void open()}><Icon name="folder" size={13} /> Open</button>
      </Row>
      <Row title="Backups to keep" desc={<>Older backups are deleted automatically, apart from one a week for the past 4 weeks.{b.keep === 1 && (b.frequency === "hourly" || b.frequency === "daily") ? <span className="set-note set-warn">With one copy, a mistake you notice after the next backup can only be undone from last week's copy. Keep at least 3.</span> : null}</>}>
        <Stepper
          label="Backups to keep" value={b.keep} min={1} max={100} less="Fewer backups to keep" more="More backups to keep"
          onChange={(v) => setBackup("Backups to keep", { keep: v })}
        />
      </Row>
    </>
  );
}

/** Under Data and backups' rows: how to restore from a backup. */
export function Restoring() {
  return <p className="set-aside"><span className="set-aside-title">Restoring</span> Quit OmegaStar from the tray, replace everything in the office folder with the contents of a backup zip, then start OmegaStar again.</p>;
}
