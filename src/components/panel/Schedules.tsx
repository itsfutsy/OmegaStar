import { useEffect, useMemo, useRef, useState } from "react";
import { call, errorMessage } from "../../api/client";
import type { EmployeeView, Harness, PersonView, Run } from "../../api/types";
import { describeCron } from "../../lib/cron";
import { harnessFor, modelApplies } from "../../lib/harness";
import { capitalize, firstName, officeClock, relTime, whenInline } from "../../lib/format";
import { useNow, useOrg, useQuery } from "../../lib/hooks";
import { navigate, openChat, openRun } from "../../lib/router";
import { routineSentence, type LinePart } from "../../lib/routineLine";
import { isLive } from "../../lib/threads";
import { toast } from "../../lib/toasts";
import { Icon } from "../Icon";
import { RoutineWords } from "../RoutineLine";
import { RunRow, runOutcome } from "../RunRow";
import { ErrorNote, Skeleton } from "../ui";
import { Checks } from "./Checks";
import "./Schedules.css";

/** The model and effort it runs on, as the schedule's row says them: "haiku, low effort". The row leaves out a model
 *  the employee's harness ignores. */
const runsOn = (s: { model: string | null; effort: string | null }, harness: Harness) =>
  [s.model && modelApplies(harness, s.model) && s.model, s.effort && `${s.effort} effort`].filter(Boolean).join(", ");

/** How many of a schedule's past runs its row lists before "Show all". */
const PAST_SHOWN = 5;

/** What an employee does by themselves and when, one to a row. A row opens to how it runs, how it last went, and a box
 *  to tell them what to change: they manage the timing. Links from Usage and search open the matching row. */
export function Schedules({ e, focus }: { e: EmployeeView; focus: string | null }) {
  const { data: runs, error, reload } = useQuery(() => call("runs", { employeeId: e.id, limit: 300 }), [e.id], ["run:updated"]);
  const { snap } = useOrg();
  const q = useQuery(() => call("schedules", { employeeId: e.id }), [e.id], ["org:changed"]);
  const settings = useQuery(() => call("settings"), [], ["org:changed"]);
  // What each schedule's runs did since it began: one sentence, kept fresh as runs finish.
  const lines = useQuery(() => call("routine_lines", { employeeId: e.id }), [e.id], ["org:changed", "run:updated"]);
  const office = officeClock(settings.data?.timeZone);
  const harness = harnessFor(e, settings.data?.harness ?? "claude");
  const paused = settings.data?.paused ?? false;
  const focused = focus?.startsWith("sched~") ? focus.slice(6) : null;
  const [picked, setPicked] = useState<string | null | undefined>(undefined);
  const open = picked === undefined ? focused : picked;
  useEffect(() => setPicked(undefined), [focused]);
  const mark = useRef<HTMLLIElement>(null);
  const loaded = q.data !== undefined && (runs !== undefined || error !== null) && (lines.data !== undefined || lines.error !== null);
  useEffect(() => { if (focused && loaded) mark.current?.scrollIntoView({ block: "center" }); }, [focused, loaded]);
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
  const past = (label: string, of: Run[], words?: LinePart[]) => <PastRuns label={label} runs={of} words={words} employees={snap?.employees ?? []} people={snap?.people ?? []} />;
  return (
    <>
      {paused ? (
        <div className="sched-paused">
          <Icon name="stop" size={12} /> All schedules are paused.
          <button className="linkish" onClick={() => navigate({ page: "settings" })}>Resume in Settings</button>
        </div>
      ) : null}
      {q.error ? <ErrorNote text={q.error} onRetry={q.reload} /> : null}
      {!q.data && !q.error ? <Skeleton h={44} r={10} /> : null}
      {error ? <ErrorNote text={error} onRetry={reload} /> : null}
      {q.data?.length === 0 ? <p className="field-help">No recurring work right now.</p> : null}
      <ul className="pf-rows">
        {retired?.length ? (
          <li ref={mark} className="is-open"><span className="pf-row"><span className="pf-row-name">Former routine</span></span><div className="sched-more">{past("Former routine", retired)}</div></li>
        ) : null}
        {q.data?.map((s) => {
          const own = bySchedule.get(s.id) ?? [], line = lines.data?.find((l) => l.scheduleId === s.id), on = open === s.id;
          const words = line && routineSentence(line, Date.now(), office?.zone);
          const next = !s.enabled ? "Off" : paused || !s.nextFire ? "Paused" : null;
          return (
            <li key={s.id} ref={s.id === focused ? mark : undefined} className={`sched ${on ? "is-open" : ""} ${s.enabled ? "" : "sched-off"}`}>
              <button type="button" className="pf-row" aria-expanded={on} onClick={() => setPicked(on ? null : s.id)}>
                <span className="pf-row-name">{s.label}</span>
                {wentWrong(own) ? <span className="sched-bad">{wentWrong(own)}</span> : null}
                <span className="pf-row-when num">{next ?? capitalize(whenInline(s.nextFire, undefined, office?.zone))}</span>
              </button>
              {on ? (
                <div className="sched-more">
                  <p>{[
                    describeCron(s.cron, office?.city) ?? `On the timer ${s.cron}`,
                    !next && office && `Times are ${office.city}'s`,
                    s.activeHours && "Business hours only",
                    s.urgent && "Urgent, so it can start when the office is full",
                    s.quiet && "Reports only when needed",
                    s.setByManager && "Set by their manager",
                    runsOn(s, harness) && `Runs on ${runsOn(s, harness)}`,
                  ].filter(Boolean).join(". ")}.</p>
                  {runs ? past(s.label, own, words) : words ? <RoutineWords parts={words} /> : null}
                  <ChangeIt e={e} label={s.label} />
                </div>
              ) : null}
            </li>
          );
        })}
      </ul>
      <button className="btn pf-more" onClick={() => openChat(e.id)}><Icon name="chat" size={14} /> Ask {firstName(e.name)} for a routine</button>
      <Checks e={e} />
    </>
  );
}

/** Tells them what to change about a routine, as a task of their own. */
function ChangeIt({ e, label }: { e: EmployeeView; label: string }) {
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const name = firstName(e.name);
  const send = async () => {
    if (!text.trim() || busy) return;
    setBusy(true);
    try {
      const run = await call("start_task", { employeeId: e.id, text: `About your routine “${label}”: ${text.trim()}`, attachments: [] });
      setText("");
      toast(`Sent to ${name}`, "ok", { label: "Open", run: () => openRun(run.id) });
    } catch (x) {
      toast(errorMessage(x), "err");
    } finally {
      setBusy(false);
    }
  };
  return (
    <form className="sched-ask" onSubmit={(ev) => { ev.preventDefault(); void send(); }}>
      <input className="input" value={text} onChange={(ev) => setText(ev.target.value)} placeholder={`Tell ${name} what to change, or to stop`} aria-label={`Change ${label}`} />
      <button className="btn" disabled={!text.trim() || busy}><Icon name="send" size={13} /> Send</button>
    </form>
  );
}

/** What went wrong the last time a routine ran, or null when it went well, is running now or hasn't run. */
function wentWrong(runs: Run[]): "Failed" | "Interrupted" | "Blocked" | null {
  if (runs.some(isLive) || !runs.length) return null;
  const { state, denials } = runs[0];
  return state === "failed" ? "Failed" : state === "lost" ? "Interrupted" : state === "succeeded" && denials.length > 0 ? "Blocked" : null;
}

/** How a schedule last went, in one line under its row. The line opens what its runs did in all (`words`), then its
 *  past runs, newest first, each opening its conversation. A failure among the words stays in sight, and so do the
 *  words of a schedule with no runs to open. */
function PastRuns({ label, runs, words, employees, people }: { label: string; runs: Run[]; words?: LinePart[]; employees: EmployeeView[]; people: PersonView[] }) {
  const [open, setOpen] = useState(false);
  const [all, setAll] = useState(false);
  const live = runs.find(isLive);
  const last = runs.find((r) => !isLive(r));
  const now = useNow(60_000, runs.length > 0);
  const did = words ? <RoutineWords parts={words} /> : null;
  if (!runs.length) return did ?? <p className="sched-last">Not run yet</p>;
  const inSight = words?.some((p) => p.bad);
  const wrong = wentWrong(runs);
  const when = live ? (live.state === "queued" ? "Up next" : "Running now") : last ? `Last run ${relTime(last.endedAt ?? last.startedAt ?? last.createdAt, now)}` : "";
  const what = live ? "" : wrong ?? (last ? runOutcome(last) : "");
  const shown = all ? runs : runs.slice(0, PAST_SHOWN);
  return (
    <>
      {inSight ? did : null}
      <button type="button" className="sched-last" aria-expanded={open} aria-label={`${label}: ${when}${what ? `, ${what}` : ""}. ${open ? "Hide" : "Show"} past runs`} onClick={() => setOpen((o) => !o)}>
        <Icon name="chevronRight" size={12} className="sched-chev" />
        <span className="sched-last-when">{when}</span>
        {what ? <span className={`sched-last-what ${wrong ? "sched-last-bad" : ""}`}>{what}</span> : null}
      </button>
      <div className="collapse" data-open={open} inert={!open}>
        <div>
          {open ? <div className="sched-runs">
            {inSight ? null : did}
            {shown.map((r) => <RunRow key={r.id} run={r} employees={employees} people={people} />)}
            {runs.length > PAST_SHOWN && !all ? <button type="button" className="btn btn-ghost btn-sm sched-all" onClick={() => setAll(true)}>Show all {runs.length}</button> : null}
          </div> : null}
        </div>
      </div>
    </>
  );
}
