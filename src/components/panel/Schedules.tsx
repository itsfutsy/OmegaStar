import { useEffect, useMemo, useRef, useState } from "react";
import { call } from "../../api/client";
import type { EmployeeView, Harness, PersonView, RoutineLine, Run } from "../../api/types";
import { describeCron } from "../../lib/cron";
import { harnessFor, modelApplies } from "../../lib/harness";
import { firstName, officeClock, relTime, whenInline } from "../../lib/format";
import { useNow, useOrg, useQuery } from "../../lib/hooks";
import { navigate, openChat } from "../../lib/router";
import { routineSentence } from "../../lib/routineLine";
import { isLive } from "../../lib/threads";
import { Icon } from "../Icon";
import { RoutineWords } from "../RoutineLine";
import { RunRow, runOutcome } from "../RunRow";
import { ErrorNote, Skeleton } from "../ui";
import "./Schedules.css";

/** The model and effort it runs on, as the schedule's row says them: "haiku, low effort". The row leaves out a model
 *  the employee's harness ignores. */
const runsOn = (s: { model: string | null; effort: string | null }, harness: Harness) =>
  [s.model && modelApplies(harness, s.model) && s.model, s.effort && `${s.effort} effort`].filter(Boolean).join(", ");

/** How many of a schedule's past runs its row lists before "Show all". */
const PAST_SHOWN = 5;

/** Only mounted when routines are open. Links from Usage and search focus the matching routine. */
export function Schedules({ e, focus }: { e: EmployeeView; focus?: string | null }) {
  const { data: runs, error, reload } = useQuery(() => call("runs", { employeeId: e.id, limit: 300 }), [e.id], ["run:updated"]);
  const { snap } = useOrg();
  const q = useQuery(() => call("schedules", { employeeId: e.id }), [e.id], ["org:changed"]);
  const settings = useQuery(() => call("settings"), [], ["org:changed"]);
  // What each schedule's runs did since it began: one sentence under its times, kept fresh as runs finish.
  const lines = useQuery(() => call("routine_lines", { employeeId: e.id }), [e.id], ["org:changed", "run:updated"]);
  const lineOf = new Map<string, RoutineLine>((lines.data ?? []).map((l) => [l.scheduleId, l]));
  const name = firstName(e.name);
  const office = officeClock(settings.data?.timeZone);
  const harness = harnessFor(e, settings.data?.harness ?? "claude");
  const focused = focus?.startsWith("sched~") ? focus.slice(6) : null;
  const mark = useRef<HTMLDivElement>(null);
  // Scroll once the sentences are in too: they make the rows above taller.
  const loaded = q.data !== undefined && (runs !== undefined || error !== null) && (lines.data !== undefined || lines.error !== null);
  useEffect(() => { if (loaded) mark.current?.scrollIntoView({ block: "nearest" }); }, [focused, loaded]);
  const bySchedule = useMemo(() => {
    const m = new Map<string, Run[]>();
    for (const r of runs ?? []) {
      if (r.kind.type !== "scheduled") continue;
      const group = m.get(r.kind.scheduleId);
      if (group) group.push(r);
      else m.set(r.kind.scheduleId, [r]);
    }
    return m;
  }, [runs]);

  const retired = focused && q.data && !q.data.some((s) => s.id === focused) ? bySchedule.get(focused) : null;
  return (
    <div className="stack sched-overview">
      <div className="sched-intro">
        <span>Tell {name} what to repeat, change or stop. They manage the timing and follow-ups.</span>
        <button className="btn btn-sm" onClick={() => openChat(e.id)}><Icon name="chat" size={12} /> Ask {name}</button>
      </div>
      {settings.data?.paused ? (
        <div className="sched-paused">
          <Icon name="stop" size={12} /> All schedules are paused.
          <button className="linkish" onClick={() => navigate({ page: "settings" })}>Resume in Settings</button>
        </div>
      ) : null}
      {q.error ? <ErrorNote text={q.error} onRetry={q.reload} /> : null}
      {!q.data && !q.error ? <Skeleton h={44} r={10} /> : null}
      {error ? <ErrorNote text={error} onRetry={reload} /> : null}
      {retired?.length ? (
        <div ref={mark} className="sched-item">
          <span className="field-label">Former routine</span>
          <PastRuns label="Former routine" runs={retired} said={false} employees={snap?.employees ?? []} people={snap?.people ?? []} />
        </div>
      ) : null}
      {q.data?.length === 0 ? <p className="field-help">No recurring work right now.</p> : null}
      {q.data && q.data.length > 0 ? (
        <div className="sched-list">
          {q.data.map((s) => (
            <div key={s.id} className={`sched-item ${s.enabled ? "" : "sched-off"}`}>
              <div ref={s.id === focused ? mark : undefined} className={`sched ${s.id === focused ? "is-focus" : ""}`}>
                <div className="sched-main">
                  <span className="sched-label">{s.label}</span>
                  <span className="sched-when">
                    {s.setByManager ? "Set by manager · " : null}
                    {describeCron(s.cron, office?.city) ?? <span className="mono">{s.cron}</span>}
                    {s.activeHours ? <> · business hours only</> : null}
                    {s.quiet ? <> · reports only when needed</> : null}
                    {runsOn(s, harness) ? <> · runs on {runsOn(s, harness)}</> : null}
                  </span>
                  <span className="sched-next num">
                    {!s.enabled ? "Off" : settings.data?.paused || !s.nextFire ? "Paused" :
                      <>Next run {whenInline(s.nextFire, undefined, office?.zone)}{office ? ` ${office.city} time` : null}</>}
                  </span>
                  {lineOf.has(s.id) ? <RoutineWords className="sched-line" parts={routineSentence(lineOf.get(s.id)!, Date.now(), office?.zone)} /> : null}
                </div>
              </div>
              {runs ? <PastRuns label={s.label} runs={bySchedule.get(s.id) ?? []} said={lineOf.has(s.id)} employees={snap?.employees ?? []} people={snap?.people ?? []} /> : null}
            </div>
          ))}
        </div>
      ) : null}
    </div>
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
          {open ? <div className="sched-runs">
            {shown.map((r) => <RunRow key={r.id} run={r} employees={employees} people={people} />)}
            {runs.length > PAST_SHOWN && !all ? <button type="button" className="btn btn-ghost btn-sm sched-more" onClick={() => setAll(true)}>Show all {runs.length}</button> : null}
          </div> : null}
        </div>
      </div>
    </>
  );
}
