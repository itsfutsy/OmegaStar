import { useState, type ReactNode } from "react";
import { call, errorMessage } from "../api/client";
import { useQuery } from "../lib/hooks";
import { capitalize, QUICK_ASK_KEYS } from "../lib/format";
import { HARNESSES, HARNESS_NAME } from "../lib/harness";
import { setTheme, useTheme, type ThemePref } from "../lib/theme";
import { useUpdateCheck } from "../lib/update";
import { Icon } from "../components/Icon";
import { ErrorNote, PageColumn, Switch } from "../components/ui";
import { Row, SaveRows, Stepper, Swap, dots, sentence, useRowSaves, useSettingsSaves } from "./settings/rows";
import { SettingsLoading, SummaryGroup } from "./settings/frame";
import { ClaudeCodeRows, claudeNeedsYou, claudeSummary } from "./settings/ClaudeCode";
import { CodexRows, codexNeedsYou, codexSummary } from "./settings/Codex";
import { AboutRow, SupportCard, aboutSummary } from "./settings/About";
import { NotificationRows, RepliesRows, notifySummary, repliesSummary } from "./settings/Notifications";
import { BackupRows, Restoring, backupSummary } from "./settings/Backups";
import { PairCard, PhoneRows, isPaired, phoneSummary } from "./settings/Phone";
import "./Settings.css";

/** The groups on the page, in order. */
type GroupId = "phone" | "claude" | "codex" | "general" | "notifications" | "replies" | "data" | "about";

/** One group's line and what opens under it. */
type GroupEntry = { id: GroupId; title: string; summary: string; warn?: boolean; rows: ReactNode; foot?: ReactNode };

/** The background switch's row; its saves and failures are keyed by this title. */
const BACKGROUND = "Run in the background";

/** Every time zone this computer knows (none where the system is too old to list them), with `current` too if it is not among them. */
function timeZones(current: string): string[] {
  const known = (Intl as unknown as { supportedValuesOf?(key: "timeZone"): string[] }).supportedValuesOf?.("timeZone") ?? [];
  return known.includes(current) ? known : [...known, current].sort();
}

/** Settings: the phone pairing card while no phone is paired, then one line per group saying what it is set to,
 *  each opening its rows in place, one at a time. `group`: the one open as the page opens. */
export function SettingsScreen({ group = null }: { group?: string | null }) {
  const status = useQuery(() => call("setup_status"), []);
  const settings = useQuery(() => call("settings"), [], ["settings:paused"]);
  const remote = useQuery(() => call("remote_status"), [], ["remote:updated"]);
  const backup = useQuery(() => call("backup_status"), [], ["backup:updated"]);
  const update = useUpdateCheck();
  const theme = useTheme();
  const saves = useRowSaves();
  const { view: s, change } = useSettingsSaves(settings, saves);
  const [open, setOpen] = useState<string | null>(group);

  const setBackground = async (enabled: boolean) => {
    const before = status.data;
    if (before) status.set({ ...before, background: enabled });
    saves.saving(BACKGROUND);
    try {
      status.set(await call("set_background", { enabled }));
      saves.saved(BACKGROUND);
    } catch (e) {
      if (before) status.set(before);
      saves.failed(BACKGROUND, sentence(errorMessage(e)), () => void setBackground(enabled));
    }
  };
  const openData = async () => {
    saves.clear("Office folder");
    try { await call("open_data_dir"); }
    catch (e) { saves.failed("Office folder", sentence(errorMessage(e)), () => void openData()); }
  };

  const st = status.data;
  const err = (!settings.data && !settings.loading && settings.error) || (!st && !status.loading && status.error) || null;
  // The page waits for the phone's status too (an in-memory read), so a paired phone never flashes the pairing card.
  const remoteWait = !remote.data && remote.loading;
  let body: ReactNode;
  if (err) {
    body = (
      <div className="set-state">
        <ErrorNote title="Couldn't load your settings" text={`${sentence(err)} Nothing was changed.`} onRetry={() => { settings.reload(); status.reload(); }} />
      </div>
    );
  } else if (!s || !st || !settings.data || remoteWait) {
    body = <SettingsLoading />;
  } else {
    const paired = isPaired(remote.data);
    const proxyOn = !!s.proxy.url;
    const groups: GroupEntry[] = [
      ...(paired && remote.data ? [{ id: "phone" as const, title: "Phone", summary: phoneSummary(remote.data), rows: <PhoneRows status={remote} saves={saves} /> }] : []),
      {
        id: "claude", title: "Claude Code", summary: claudeSummary(st, proxyOn), warn: claudeNeedsYou(st, proxyOn),
        rows: <ClaudeCodeRows st={st} path={settings.data.claudePath ?? ""} proxy={settings.data.proxy} proxyOn={proxyOn} change={change} saves={saves} onStatus={status.reload} />,
      },
      {
        id: "codex", title: "Codex", summary: codexSummary(st.codex), warn: s.harness === "codex" && codexNeedsYou(st.codex),
        rows: <CodexRows codex={st.codex} path={settings.data.codexPath ?? ""} change={change} saves={saves} onStatus={status.reload} />,
      },
      {
        id: "general", title: "General",
        summary: dots(
          s.paused && "All schedules paused",
          `Runs on ${HARNESS_NAME[s.harness]}`,
          st.background ? "Runs in the background" : "Runs only while open",
          `${s.maxConcurrentRuns} ${s.maxConcurrentRuns === 1 ? "run" : "runs"} at a time`,
          (s.timeZone ?? "UTC").replace(/_/g, " "),
          `${capitalize(theme)} theme`,
        ),
        rows: (
          <>
            <Row title="Default harness" desc="What employees run on, unless an employee's Advanced settings choose another.">
              <div className="seg" role="group" aria-label="Default harness">
                {HARNESSES.map((h) => (
                  <button key={h} aria-pressed={s.harness === h} onClick={() => change("Default harness", (x) => ({ ...x, harness: h }))}>{HARNESS_NAME[h]}</button>
                ))}
              </div>
            </Row>
            <Row title={BACKGROUND} desc="Schedules only run while OmegaStar is open. With this on, it starts at login and stays in the tray.">
              <Switch checked={st.background} onChange={(v) => void setBackground(v)} label="Run in the background" />
            </Row>
            <Row title="Pause all schedules" desc={<Swap on={String(s.paused)}>{s.paused ? "Nobody runs on a schedule until you resume. Manual runs and conversations still work." : "Stop every schedule at once, for a holiday or a noisy week."}</Swap>}>
              <Switch checked={s.paused} onChange={(v) => change("Pause all schedules", (x) => ({ ...x, paused: v }))} label="Pause schedules" />
            </Row>
            <Row title="Quick ask from anywhere" desc={<Swap on={String(s.quickAsk)}>{s.quickAsk ? <>Press <span className="kbd">{QUICK_ASK_KEYS}</span> in any app for a small box. Name someone, say what you need, and it starts a conversation with them.</> : "A shortcut that opens a small box over any app, to message someone on your team."}</Swap>}>
              <Switch checked={s.quickAsk} onChange={(v) => change("Quick ask from anywhere", (x) => ({ ...x, quickAsk: v }))} label="Quick ask from anywhere" />
            </Row>
            <Row title="Time zone" desc="Schedules, checks and business hours follow it.">
              <select className="select set-select" aria-label="Time zone" value={s.timeZone ?? "UTC"} onChange={(e) => change("Time zone", (x) => ({ ...x, timeZone: e.target.value }))}>
                {timeZones(s.timeZone ?? "UTC").map((z) => <option key={z} value={z}>{z.replace(/_/g, " ")}</option>)}
              </select>
            </Row>
            <Row title="Runs at the same time" desc="Across the office and for each employee. Extra work, card answers included, waits its turn. What you type to an employee never waits.">
              <Stepper
                label="Runs at the same time" value={s.maxConcurrentRuns} min={1} max={16} less="Fewer runs at the same time" more="More runs at the same time"
                onChange={(v) => change("Runs at the same time", (x) => ({ ...x, maxConcurrentRuns: v }))}
              />
            </Row>
            <Row title="Theme" desc="System follows your computer's light or dark setting.">
              <div className="seg" role="group" aria-label="Theme">
                {(["system", "light", "dark"] as ThemePref[]).map((t) => (
                  <button key={t} aria-pressed={theme === t} onClick={() => setTheme(t)}>
                    <Icon name={t === "system" ? "monitor" : t === "light" ? "sun" : "moon"} size={14} /> {capitalize(t)}
                  </button>
                ))}
              </div>
            </Row>
          </>
        ),
      },
      { id: "notifications", title: "Notifications", summary: notifySummary(s.notifications), rows: <NotificationRows n={s.notifications} change={change} /> },
      { id: "replies", title: "Replies from people", summary: repliesSummary(s.watch), rows: <RepliesRows w={s.watch} change={change} /> },
      {
        id: "data", title: "Data and backups", summary: backupSummary(s, backup.data), foot: <Restoring />,
        rows: <BackupRows s={s} change={change} saves={saves} status={backup} onOpenData={() => void openData()} />,
      },
      { id: "about", title: "About", summary: aboutSummary(st, update), rows: <AboutRow st={st} /> },
    ];
    body = (
      <SaveRows.Provider value={saves.rows}>
        <div className="set-page">
          <div className="set-main">
            {!paired ? <PairCard status={remote} saves={saves} /> : null}
            <div className="set-groups">
              {groups.map((g) => (
                <SummaryGroup key={g.id} title={g.title} summary={g.summary} warn={g.warn} open={open === g.id} onToggle={() => setOpen(open === g.id ? null : g.id)} foot={g.foot}>
                  {g.rows}
                </SummaryGroup>
              ))}
            </div>
            <SupportCard />
          </div>
          <p className="sr-only" aria-live="polite">{saves.said}</p>
        </div>
      </SaveRows.Provider>
    );
  }
  return <PageColumn title="Settings" className="set-col">{body}</PageColumn>;
}
