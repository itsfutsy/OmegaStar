import { useEffect, useMemo, useRef, useState } from "react";
import { call, errorMessage } from "../../api/client";
import type { CronPreview, EmployeeView, PersonView, RoutineLine, Run, Schedule, ScheduleDraft } from "../../api/types";
import { CRON_PRESETS, describeCron, matchPreset, presetCron, type CronPresetId } from "../../lib/cron";
import { firstName, officeClock, relTime, whenInline, whenShort } from "../../lib/format";
import { refreshOrg, useDebounced, useNow, useOrg, useQuery } from "../../lib/hooks";
import { toast } from "../../lib/toasts";
import { navigate } from "../../lib/router";
import { routineSentence } from "../../lib/routineLine";
import { useScrollFade } from "../../lib/scrollFade";
import { isLive } from "../../lib/threads";
import { Icon } from "../Icon";
import { RoutineWords } from "../RoutineLine";
import { RunRow, runOutcome } from "../RunRow";
import { ConfirmButton, ErrorNote, Section, Skeleton, Switch } from "../ui";
import "./Schedules.css";

export const blankSchedule = (e: EmployeeView): ScheduleDraft => ({ employeeId: e.id, label: "", cron: "0 9 * * 1-5", instruction: "", enabled: true, quiet: false, model: null, effort: null, activeHours: false });

/** The model and effort it runs on, as the schedule's row says them: "haiku, low effort". */
const runsOn = (s: { model: string | null; effort: string | null }) => [s.model, s.effort && `${s.effort} effort`].filter(Boolean).join(", ");

/** How many of a schedule's past runs its row lists before "Show all". */
const PAST_SHOWN = 5;

/** The employee's schedules, first on their page: when they run on their own, how each last went, and its past runs
 *  under it. `runs` are the employee's recent runs, newest first. `focus` ("sched~<id>") brings that row into view,
 *  marked. */
export function Schedules({ e, runs, focus, onEdit }: { e: EmployeeView; runs: Run[] | undefined; focus?: string | null; onEdit: (d: ScheduleDraft) => void }) {
  const { snap } = useOrg();
  const q = useQuery(() => call("schedules", { employeeId: e.id }), [e.id], ["org:changed"]);
  const settings = useQuery(() => call("settings"), [], ["org:changed"]);
  // What each schedule's runs did since it began: one sentence under its times, kept fresh as runs finish.
  const lines = useQuery(() => call("routine_lines", { employeeId: e.id }), [e.id], ["org:changed", "run:updated"]);
  const lineOf = new Map<string, RoutineLine>((lines.data ?? []).map((l) => [l.scheduleId, l]));
  const name = firstName(e.name);
  const office = officeClock(settings.data?.timeZone);
  const focused = focus?.startsWith("sched~") ? focus.slice(6) : null;
  const mark = useRef<HTMLDivElement>(null);
  // Scroll once the sentences are in too: they make the rows above taller.
  const loaded = q.data !== undefined && (lines.data !== undefined || lines.error !== null);
  useEffect(() => { if (loaded) mark.current?.scrollIntoView({ block: "nearest" }); }, [focused, loaded]);
  const bySchedule = useMemo(() => {
    const m = new Map<string, Run[]>();
    for (const r of runs ?? []) {
      if (r.kind.type !== "scheduled") continue;
      m.set(r.kind.scheduleId, [...(m.get(r.kind.scheduleId) ?? []), r]);
    }
    return m;
  }, [runs]);

  const toggle = async (s: Schedule, enabled: boolean) => {
    q.set((q.data ?? []).map((x) => (x.id === s.id ? { ...x, enabled } : x)));
    try {
      const { nextFire: _n, ...draft } = s;
      await call("save_schedule", { draft: { ...draft, enabled } });
      refreshOrg();
    } catch (err) {
      toast(errorMessage(err), "err");
      q.reload();
    }
  };

  return (
    <Section title="Schedules" action={q.data && q.data.length > 0 ? <button className="section-note linkish" onClick={() => onEdit(blankSchedule(e))}><Icon name="plus" size={11} /> Add</button> : null}>
      {settings.data?.paused ? (
        <div className="sched-paused">
          <Icon name="stop" size={12} /> All schedules are paused.
          <button className="linkish" onClick={() => navigate({ page: "settings" })}>Resume in Settings</button>
        </div>
      ) : null}
      {q.error ? <ErrorNote text={q.error} onRetry={q.reload} /> : null}
      {!q.data && !q.error ? <Skeleton h={44} r={10} /> : null}
      {q.data && q.data.length === 0 ? (
        <div className="sched-empty">
          <span>{name} works only when asked. Add a schedule and they run on their own.</span>
          <button className="btn btn-sm" onClick={() => onEdit(blankSchedule(e))}><Icon name="plus" size={12} /> Add a schedule</button>
        </div>
      ) : null}
      {q.data && q.data.length > 0 ? (
        <div className="sched-list">
          {q.data.map((s) => (
            <div key={s.id} className={`sched-item ${s.enabled ? "" : "sched-off"}`}>
              <div ref={s.id === focused ? mark : undefined} className={`sched ${s.id === focused ? "is-focus" : ""}`}>
                <button className="sched-main" onClick={() => onEdit({ ...s })}>
                  <span className="sched-label">{s.label}</span>
                  <span className="sched-when">
                    {describeCron(s.cron, office?.city) ?? <span className="mono">{s.cron}</span>}
                    {s.activeHours ? <> · business hours only</> : null}
                    {s.quiet ? <> · reports only when needed</> : null}
                    {s.model || s.effort ? <> · runs on {runsOn(s)}</> : null}
                  </span>
                  <span className="sched-next num">{s.enabled && s.nextFire ? <>Next run {whenInline(s.nextFire, undefined, office?.zone)}{office ? ` ${office.city} time` : null}</> : s.enabled ? "Paused" : "Off"}</span>
                  {lineOf.has(s.id) ? <RoutineWords className="sched-line" parts={routineSentence(lineOf.get(s.id)!, Date.now(), office?.zone)} /> : null}
                </button>
                <Switch checked={s.enabled} onChange={(v) => void toggle(s, v)} label={`${s.label} on`} />
              </div>
              {runs ? <PastRuns label={s.label} runs={bySchedule.get(s.id) ?? []} said={lineOf.has(s.id)} employees={snap?.employees ?? []} people={snap?.people ?? []} /> : null}
            </div>
          ))}
        </div>
      ) : null}
    </Section>
  );
}

/** How a schedule last went, in one line under its row; the line opens its past runs in place, newest first, each
 *  opening its conversation. A schedule that has not run says so and opens nothing, unless the sentence of what its
 *  runs did has already said it (`said`). */
function PastRuns({ label, runs, said, employees, people }: { label: string; runs: Run[]; said: boolean; employees: EmployeeView[]; people: PersonView[] }) {
  const [open, setOpen] = useState(false);
  const [all, setAll] = useState(false);
  const live = runs.find(isLive);
  const last = runs.find((r) => !isLive(r));
  const now = useNow(60_000, runs.length > 0);
  if (!runs.length) return said ? null : <p className="sched-last sched-last-none">Not run yet</p>;
  const failed = !live && last && (last.state === "failed" || last.state === "lost");
  const blocked = !live && last && last.state === "succeeded" && last.denials.length > 0;
  const when = live ? (live.state === "queued" ? "Up next" : "Running now") : last ? `Last run ${relTime(last.endedAt ?? last.startedAt ?? last.createdAt, now)}` : "";
  const what = live ? "" : failed ? (last.state === "lost" ? "Interrupted" : "Failed") : blocked ? "Blocked" : last ? runOutcome(last) : "";
  const shown = all ? runs : runs.slice(0, PAST_SHOWN);
  return (
    <>
      <button type="button" className="sched-last" aria-expanded={open} aria-label={`${label}: ${when}${what ? `, ${what}` : ""}. ${open ? "Hide" : "Show"} past runs`} onClick={() => setOpen((o) => !o)}>
        <Icon name="chevronRight" size={12} className="sched-chev" />
        <span className="sched-last-when">{when}</span>
        {what ? <span className={`sched-last-what ${failed || blocked ? "sched-last-bad" : ""}`}>{what}</span> : null}
      </button>
      <div className="collapse" data-open={open} inert={!open}>
        <div>
          <div className="sched-runs">
            {shown.map((r) => <RunRow key={r.id} run={r} employees={employees} people={people} />)}
            {runs.length > PAST_SHOWN && !all ? <button type="button" className="btn btn-ghost btn-sm sched-more" onClick={() => setAll(true)}>Show all {runs.length}</button> : null}
          </div>
        </div>
      </div>
    </>
  );
}

export function ScheduleEditor({ e, initial, onDone }: { e: EmployeeView; initial: ScheduleDraft; onDone: () => void }) {
  const [d, setD] = useState<ScheduleDraft>(initial);
  const matched = matchPreset(initial.cron);
  const [preset, setPreset] = useState<CronPresetId>(initial.id ? matched.id : "weekdays");
  const [time, setTime] = useState(matched.time === "09:00" && !initial.id ? "08:00" : matched.time);
  const [preview, setPreview] = useState<CronPreview | null>(null);
  const settings = useQuery(() => call("settings"), []);
  const office = officeClock(settings.data?.timeZone);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  // The editor scrolls above its fixed foot; the edge hiding more fades rather than slicing a row.
  const scroll = useScrollFade<HTMLDivElement>();
  const cron = preset === "custom" ? d.cron : presetCron(preset, time);
  const debounced = useDebounced(cron, 220);
  // More often than hourly: two of the next runs fall under an hour apart.
  const next = preview?.ok ? preview.next : [];
  const frequent = next.some((n, i) => i > 0 && Date.parse(n) - Date.parse(next[i - 1]) < 3_600_000);
  const light = /haiku/i.test(d.model ?? "");

  useEffect(() => {
    let alive = true;
    call("cron_preview", { cron: debounced }).then((p) => { if (alive) setPreview(p); }, (x) => { if (alive) setPreview({ ok: false, error: errorMessage(x) }); });
    return () => { alive = false; };
  }, [debounced]);

  const set = <K extends keyof ScheduleDraft>(k: K, v: ScheduleDraft[K]) => setD((x) => ({ ...x, [k]: v }));
  const save = async () => {
    if (!d.label.trim()) { setErr("Give the schedule a name, like “Weekly checks”."); return; }
    setBusy(true);
    setErr(null);
    try {
      await call("save_schedule", { draft: { ...d, cron, label: d.label.trim() } });
      toast(initial.id ? "Schedule saved" : `${firstName(e.name)} has a new schedule`, "ok");
      onDone();
    } catch (x) {
      setErr(errorMessage(x));
      setBusy(false);
    }
  };
  const remove = async () => {
    if (!initial.id) return;
    try {
      await call("delete_schedule", { scheduleId: initial.id });
      toast("Schedule removed", "ok");
      onDone();
    } catch (x) {
      setErr(errorMessage(x));
    }
  };

  return (
    <div className="fileview">
      <div className="tab-scroll scroll-fade" ref={scroll}>
        <nav className="crumbs" aria-label="Breadcrumb">
          <button onClick={onDone}>Schedules</button><Icon name="chevronRight" size={11} />
          <span className="crumb-here">{initial.id ? initial.label : "New schedule"}</span>
        </nav>
        <div className="stack" style={{ gap: 18 }}>
          <label className="field">
            <span className="field-label">Name</span>
            <input className="input" autoFocus={!initial.id} value={d.label} onChange={(ev) => set("label", ev.target.value)} placeholder="e.g. Weekly checks" />
          </label>
          <div className="field">
            <span className="field-label">When</span>
            <div className="row" style={{ flexWrap: "wrap", gap: 6 }}>
              {CRON_PRESETS.map((p) => (
                <button key={p.id} type="button" className="chip" aria-pressed={preset === p.id} onClick={() => { if (p.id === "custom") set("cron", cron); setPreset(p.id); }}>{p.label}</button>
              ))}
            </div>
            <div className="sched-when-row">
              {preset === "custom" ? (
                <input className="input mono" value={d.cron} onChange={(ev) => set("cron", ev.target.value)} placeholder="minute hour day month weekday" aria-label="Cron expression" spellCheck={false} />
              ) : preset === "hourly" ? (
                <span className="muted" style={{ fontSize: "var(--t-sm)" }}>On the hour, every hour.</span>
              ) : (
                <label className="row" style={{ gap: 8 }}>
                  <span className="muted" style={{ fontSize: "var(--t-sm)" }}>at</span>
                  <input type="time" className="input mono sched-time" value={time} onChange={(ev) => setTime(ev.target.value || "09:00")} aria-label="Time" />
                </label>
              )}
            </div>
            <div className={`sched-preview ${preview && !preview.ok ? "sched-preview-err" : ""}`} aria-live="polite">
              {!preview ? <Skeleton h={14} w="60%" /> : preview.ok ? (
                <>
                  {/* The same words as the schedule's row for a pattern the app knows, else the Office's own description. */}
                  <span className="sched-preview-desc">{describeCron(debounced, office?.city) ?? preview.description}</span>
                  <span className="sched-preview-next num">
                    {preview.next.map((n) => <span key={n}>{whenShort(n, undefined, office?.zone)}</span>)}
                  </span>
                </>
              ) : <span><Icon name="alert" size={12} /> {preview.error}</span>}
            </div>
            {frequent && !light ? (
              <span className="field-help">
                This runs more often than hourly. If each run is a simple check, Haiku at low effort does it for a fraction of the usage.{" "}
                <button type="button" className="linkish" onClick={() => setD((x) => ({ ...x, model: "haiku", effort: "low" }))}>Use Haiku, low effort</button>
              </span>
            ) : d.model || d.effort ? <span className="field-help">Runs on {runsOn(d)}.</span> : null}
          </div>
          <div className="field">
            <span className="field-label">Hours</span>
            <div className="row" style={{ height: 34 }}><Switch checked={d.activeHours} onChange={(v) => set("activeHours", v)} label="Only during business hours" /><span className="muted" style={{ fontSize: "var(--t-sm)" }}>Only during business hours</span></div>
            <span className="field-help">{d.activeHours ? "Times outside the business hours in Settings are skipped, not made up later." : "Runs at every time above, day or night."}</span>
          </div>
          <label className="field">
            <span className="field-label">What should {firstName(e.name)} do each time?</span>
            <textarea className="textarea" rows={3} value={d.instruction} onChange={(ev) => set("instruction", ev.target.value)} placeholder="e.g. Run the weekly checks and report to Maya." />
            <span className="field-help">Keep it short. The how lives in their skills.</span>
          </label>
          <div className="field">
            <span className="field-label">Reports</span>
            <div className="sched-reports" role="radiogroup" aria-label="Reports">
              <button type="button" role="radio" aria-checked={!d.quiet} className="sched-reports-opt" onClick={() => set("quiet", false)}>
                <span className="sched-reports-radio" /><span className="stack"><b>Every run</b><span>Each report reaches you, in your Inbox when it needs you and in the Archive when it does not.</span></span>
              </button>
              <button type="button" role="radio" aria-checked={d.quiet} className="sched-reports-opt" onClick={() => set("quiet", true)}>
                <span className="sched-reports-radio" /><span className="stack"><b>Only when something needs you</b><span>Quiet runs are kept under the schedule, on {firstName(e.name)}'s page. Anything {firstName(e.name)} flags, and any failed run, reaches you with a desktop notification.</span></span>
              </button>
            </div>
          </div>
          <div className="field">
            <span className="field-label">On</span>
            <div className="row" style={{ height: 34 }}><Switch checked={d.enabled} onChange={(v) => set("enabled", v)} label="Schedule on" /><span className="muted" style={{ fontSize: "var(--t-sm)" }}>{d.enabled ? "Runs at these times" : "Off until you turn it on"}</span></div>
          </div>
        </div>
      </div>
      <div className="savebar">
        {err ? <ErrorNote text={err} /> : initial.id ? <ConfirmButton label="Delete" icon="trash" className="btn btn-ghost btn-danger" size="btn-sm" question="Delete this schedule?" confirmLabel="Delete" onConfirm={remove} /> : null}
        <span className="grow" />
        <button className="btn btn-ghost" onClick={onDone}>Cancel</button>
        <button className="btn btn-primary" disabled={busy || (preview !== null && !preview.ok)} onClick={() => void save()}>{busy ? "Saving…" : initial.id ? "Save" : "Add schedule"}</button>
      </div>
    </div>
  );
}
