import { useMemo, useRef, useState, type ReactNode } from "react";
import { call } from "../api/client";
import type { EmployeeUsage, RoutineLine, RunUsage } from "../api/types";
import { dollars, firstName, officeClock, plural } from "../lib/format";
import { refreshOrg, useNow, useOrg, useQuery } from "../lib/hooks";
import { openMember } from "../lib/router";
import { joinCounts, routineCounts, routineTags } from "../lib/routineLine";
import { useScrollFade } from "../lib/scrollFade";
import { teamWeek } from "../lib/teamStats";
import { isLive } from "../lib/threads";
import { useShell } from "../Shell";
import { Icon } from "../components/Icon";
import { RoutineTags, RoutineWords } from "../components/RoutineLine";
import { Avatar, PageHeader, Popover, Roll, Skeleton } from "../components/ui";
import "./Usage.css";

/** Local midnight `daysBack` days ago, as the backend takes a time; it changes only when the day does. */
function dayStart(now: number, daysBack = 0): string {
  const d = new Date(now);
  d.setHours(0, 0, 0, 0);
  d.setDate(d.getDate() - daysBack);
  return d.toISOString();
}

/** A share as a whole percent, never 0% for any use at all. */
const percent = (share: number) => `${share > 0 ? Math.max(1, Math.round(share * 100)) : 0}%`;
/** A token count, short: "840", "12k", "3.4M". */
const tokenWords = (n: number) =>
  n >= 1e6 ? `${(n / 1e6).toLocaleString(undefined, { maximumFractionDigits: 1 })}M` : n >= 1e3 ? `${Math.round(n / 1e3)}k` : String(n);
/** Keeps a number on one line with its unit. */
const NBSP = " ";
/** How long an answer took, rounded up: "a minute", "8 min", "2 h 21 min", "3 days". */
function waitWords(ms: number): string {
  const m = Math.ceil(ms / 60_000);
  if (m <= 1) return "a minute";
  if (m < 60) return `${m}${NBSP}min`;
  if (m < 1440) return m % 60 ? `${Math.floor(m / 60)}${NBSP}h ${m % 60}${NBSP}min` : `${m / 60}${NBSP}h`;
  const d = Math.ceil(m / 1440);
  return `${d}${NBSP}${d === 1 ? "day" : "days"}`;
}

/** One schedule's line under its person: its counts since it began beside what it ran and used this week. */
type ScheduleRow = { scheduleId: string; label: string; runs: number; costUsd: number; line?: RoutineLine };

type Span = "today" | "week";
const NO_USAGE = (employeeId: string): EmployeeUsage => ({ employeeId, runs: 0, decisions: 0, handoffs: 0, failed: 0, costUsd: 0 });

/**
 * What the team used, and what it cost, today or over the last seven days. The sidebar's usage meter opens it. One big
 * figure with the last seven days under it, then one row per employee who ran this week: how often they asked you,
 * handed work on or failed, their share of the usage, their runs and what those cost. For the week, each person's
 * schedules open under them, each with what its runs did since it began, since a schedule that runs often and does
 * nothing is where usage goes. The table ends on a line that says what it covered, and how the team did with what it
 * asked you. It only shows, it changes nothing.
 */
export function UsageScreen() {
  const { snap, error } = useOrg();
  const shell = useShell();
  const now = useNow(60_000);
  const today = dayStart(now);
  // What was used since each of the last seven midnights: today's numbers are the first, the week's the last.
  const starts = useMemo(() => Array.from({ length: 7 }, (_, i) => dayStart(Date.parse(today), i)), [today]);
  const usage = useQuery((): Promise<RunUsage[]> => Promise.all(starts.map((since) => call("run_usage", { since }))), [starts], ["run:updated"]);
  const reviews = useQuery(() => call("week_reviews"), [], ["run:updated"]);
  const lines = useQuery(() => call("routine_lines", {}), [], ["run:updated", "org:changed"]);
  const settings = useQuery(() => call("settings"), [], ["org:changed"]);
  const zone = officeClock(settings.data?.timeZone)?.zone;
  const stats = useQuery(() => call("team_stats"), [], ["org:changed", "run:updated"]);
  const team = useMemo(() => (stats.data ? teamWeek(stats.data) : null), [stats.data]);
  const [span, setSpanNow] = useState<Span>("today");
  // The notes change with the span; they fade into place once it has changed, never on the first paint.
  const [moved, setMoved] = useState(false);
  const setSpan = (s: Span) => { if (s !== span) { setSpanNow(s); setMoved(true); } };
  const [closed, setClosed] = useState<Set<string>>(() => new Set());
  const main = useScrollFade<HTMLDivElement>();

  const employees = snap?.employees ?? [];
  const week = usage.data?.[6];
  const shown = usage.data ? (span === "today" ? usage.data[0] : usage.data[6]) : undefined;
  const rows = employees.filter((e) => week?.employees.some((y) => y.employeeId === e.id)).map((e) => {
    const x = shown?.employees.find((y) => y.employeeId === e.id) ?? NO_USAGE(e.id);
    const mine = (lines.data ?? []).filter((l) => l.employeeId === e.id);
    const ran: ScheduleRow[] = (week?.routines ?? []).filter((r) => r.employeeId === e.id)
      .map((r) => ({ scheduleId: r.scheduleId, label: r.label, runs: r.runs, costUsd: r.costUsd, line: mine.find((l) => l.scheduleId === r.scheduleId) }));
    // The weekly review is a schedule too, with its own row: the week's usage counts it apart from the others.
    for (const r of reviews.data ?? []) {
      if (r.employeeId !== e.id || r.kind.type !== "scheduled" || !r.kind.review || isLive(r) || Date.parse(r.createdAt) < Date.parse(starts[6])) continue;
      const { scheduleId, label } = r.kind;
      const row = ran.find((y) => y.scheduleId === scheduleId);
      if (row) { row.runs += 1; row.costUsd += r.costUsd ?? 0; }
      else ran.push({ scheduleId, label, runs: 1, costUsd: r.costUsd ?? 0, line: mine.find((l) => l.scheduleId === scheduleId) });
    }
    // A schedule added this week that has not run yet still has its line, at nothing used.
    const added: ScheduleRow[] = mine.filter((l) => l.enabled && l.createdAt && Date.parse(l.createdAt) >= Date.parse(starts[6]) && !ran.some((r) => r.scheduleId === l.scheduleId))
      .map((l) => ({ scheduleId: l.scheduleId, label: l.label, runs: 0, costUsd: 0, line: l }));
    const schedules = [...ran.sort((a, b) => b.costUsd - a.costUsd), ...added];
    // What the schedules leave of the week's runs: conversations, hand-offs, due checks, the office review and one-off runs.
    const w = week?.employees.find((y) => y.employeeId === e.id) ?? NO_USAGE(e.id);
    const other = { runs: w.runs - ran.reduce((n, r) => n + r.runs, 0), costUsd: Math.max(0, w.costUsd - ran.reduce((n, r) => n + r.costUsd, 0)) };
    return { e, x, schedules, other };
  });
  const total = rows.reduce((s, r) => s + r.x.costUsd, 0);
  const runsTotal = rows.reduce((s, r) => s + r.x.runs, 0);
  const people = rows.filter((r) => r.x.runs > 0).length;
  // What each day used, from the cumulative totals: a day is what its midnight saw less what the next one did.
  const spent = (d: number) => (usage.data?.[d]?.employees ?? []).reduce((s, x) => s + x.costUsd, 0);
  const days = usage.data ? starts.map((at, i) => ({ at, cost: Math.max(0, spent(i) - (i ? spent(i - 1) : 0)) })).reverse() : null;
  const toggle = (id: string) => setClosed((s) => { const n = new Set(s); if (n.has(id)) n.delete(id); else n.add(id); return n; });

  let list: ReactNode;
  if (!snap && error) list = <ErrorCard title="Couldn't load the office" text={error} onRetry={refreshOrg} />;
  else if (usage.error && !usage.data) list = <ErrorCard title="Couldn't load the usage" text={usage.error} onRetry={usage.reload} />;
  else if (!usage.data || !snap) list = <div className="use-list" aria-hidden>{[64, 48, 72, 56].map((w, i) => <div key={i} className="use-skel"><Skeleton h={20} w={20} r={10} /><Skeleton h={12} w={`${w}%`} /><Skeleton h={12} w={44} /></div>)}</div>;
  else if (!employees.length) {
    list = (
      <EmptyPage
        title="Nobody works here yet" text="Once you hire someone, what they use shows up here, with what it cost and how often they ask you."
        action={<button className="btn btn-primary" onClick={(ev) => shell.hire(null, ev.currentTarget)}><Icon name="plus" size={14} strokeWidth={1.8} /> Hire an employee</button>}
      />
    );
  } else if (!rows.length) list = <EmptyPage title="Nothing has run this week" text="Each employee's runs and what they used show up here once they work." />;
  else {
    list = (
      <>
        <div className="use-list">
          {/* Which span the runs and costs are for. */}
          <div className="use-cols" aria-hidden>
            <span className="use-cols-span"><Roll value={span === "today" ? "Today" : "This week"} /></span>
          </div>
          {rows.map(({ e, x, schedules, other }) => {
            const open = span === "week" && schedules.length > 0 && !closed.has(e.id);
            const share = total > 0 ? x.costUsd / total : 0;
            return (
              <div key={e.id} className="use-group" data-open={open}>
                <div className="use-row">
                  {/* The chevron's slot is held in both spans, so a row is one height whichever is shown. */}
                  <span className="use-fold-slot">
                    {span === "week" && schedules.length ? (
                      <button className="use-fold" aria-expanded={open} aria-label={`${firstName(e.name)}'s schedules`} data-tip={open ? "Hide schedules" : `Show ${plural(schedules.length, "schedule")}`} onClick={() => toggle(e.id)}>
                        <Icon name="chevronDown" size={14} />
                      </button>
                    ) : null}
                  </span>
                  <button className="use-main" onClick={() => openMember(e.id)}>
                    <Avatar name={e.name} hue={e.hue} image={e.image} size={20} />
                    <b className="use-who">{firstName(e.name)}</b>
                    <span className="use-what"><span key={span} className={`use-what-in ${moved ? "enter-fade" : ""}`}><What u={x} span={span} /></span></span>
                    <span className="use-share" aria-label={`${percent(share)} of the usage`}>
                      <span className="use-track"><i style={{ transform: `scaleX(${share})` }} /></span>
                      <span className="use-pct num"><Roll value={percent(share)} /></span>
                    </span>
                    <span className="use-runs num"><Roll value={x.runs} /> {x.runs === 1 ? "run" : "runs"}</span>
                    <span className="use-cost num">$<Roll value={dollars(x.costUsd)} /></span>
                  </button>
                </div>
                {schedules.length ? (
                  <div className="collapse" data-open={open} inert={!open}>
                    <div>
                      <div className="use-subs">
                        {schedules.map((r) => (
                          <button key={r.scheduleId} className="use-sub" onClick={() => openMember(e.id, "work", `sched~${r.scheduleId}`)}>
                            <span className="use-sub-main">
                              <span className="use-sub-name"><span className="use-sub-label">{r.label}</span>{r.line ? <RoutineTags tags={routineTags(r.line)} /> : null}</span>
                              {r.line ? <RoutineWords className="use-sub-what" parts={joinCounts(routineCounts(r.line, now, zone))} /> : null}
                            </span>
                            <span className="use-runs num">{plural(r.runs, "run")}</span>
                            <span className="use-cost num">${dollars(r.costUsd)}</span>
                          </button>
                        ))}
                        {other.runs > 0 ? (
                          <div className="use-sub use-sub-other">
                            <span className="use-sub-main"><span className="use-sub-name">Other runs</span></span>
                            <span className="use-runs num">{plural(other.runs, "run")}</span>
                            <span className="use-cost num">${dollars(other.costUsd)}</span>
                          </div>
                        ) : null}
                      </div>
                    </div>
                  </div>
                ) : null}
              </div>
            );
          })}
        </div>
        <div className="use-foot">
          <p><Roll value={people === 0 ? `Nobody has run anything ${span === "today" ? "today" : "this week"} yet.` : `${plural(people, "person", "people")} ran ${plural(runsTotal, "run")} ${span === "today" ? "today" : "this week"}.`} /></p>
          {team ? (
            <p>
              {team.tokens ? `${tokenWords(team.tokens)} tokens over the last seven days. ` : ""}
              {team.medianWaitMs !== null ? `Half of what the team asked you in that time got its answer within ${waitWords(team.medianWaitMs)}. ` : ""}
              {team.waiting ? <span className="use-waiting">{plural(team.waiting, "question")} still {team.waiting === 1 ? "waits" : "wait"} on you.</span> : null}
            </p>
          ) : null}
        </div>
      </>
    );
  }

  return (
    <div className="usepage">
      <PageHeader title="Usage" />
      <div ref={main} className="usepage-main scroll-fade">
        <div className="usepage-inner">
          <div className="use-head">
            <span className="use-total num">{usage.data ? <>$<Roll value={dollars(total)} /></> : <Skeleton h={30} w={120} />}</span>
            <SpanPicker span={span} onPick={setSpan} />
            <span className="use-total-label"><Roll value={span === "today" ? "Used today, at API list price" : "Used this week, at API list price"} /></span>
            <DaySpend days={days} span={span} />
          </div>
          {list}
        </div>
      </div>
    </div>
  );
}

/** What someone's runs came to, in words: how often they asked you, handed work on, or failed. */
function What({ u, span }: { u: EmployeeUsage; span: Span }) {
  const parts = [u.decisions ? `Asked you ${u.decisions === 1 ? "once" : `${u.decisions} times`}` : null, u.handoffs ? plural(u.handoffs, "hand-off") : null].filter(Boolean);
  if (!parts.length && !u.failed) return <span className="muted">{u.runs ? "Nothing to note" : span === "today" ? "Nothing today" : "Nothing this week"}</span>;
  return (
    <>
      {parts.join(" · ")}
      {u.failed ? <span className="use-failed">{parts.length ? " · " : ""}{u.failed} failed</span> : null}
    </>
  );
}

/** Today or This week: a quiet control that fits its words, so it never reads as a set of tabs. */
function SpanPicker({ span, onPick }: { span: Span; onPick: (s: Span) => void }) {
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLButtonElement>(null);
  const pick = (s: Span) => { setOpen(false); onPick(s); anchor.current?.focus(); };
  const label = (s: Span) => (s === "today" ? "Today" : "This week");
  return (
    <span className="use-span">
      <button ref={anchor} type="button" className="btn btn-ghost btn-sm use-pick" aria-haspopup="menu" aria-expanded={open} onClick={() => setOpen((o) => !o)}>
        <Roll value={label(span)} /> <Icon name="chevronDown" size={13} />
      </button>
      <Popover anchor={anchor} open={open} onClose={() => setOpen(false)} width={180}>
        <div className="menu" role="menu" aria-label="Which days">
          {(["today", "week"] as Span[]).map((s) => (
            <button key={s} type="button" role="menuitem" className="menu-item" aria-checked={span === s} onClick={() => pick(s)}>
              <span className="use-pick-mark">{span === s ? <Icon name="check" size={13} /> : null}</span>{label(s)}
            </button>
          ))}
        </div>
      </Popover>
    </span>
  );
}

/** The last seven days' spend across the column: seven thin bars on one baseline, today last (labelled with its figure
 *  when the big number above is the week's). The days the figure above covers are in ink; the rest are quiet. Each bar
 *  says its day and amount on hover. */
function DaySpend({ days, span }: { days: { at: string; cost: number }[] | null; span: Span }) {
  const max = Math.max(0.01, ...(days ?? []).map((d) => d.cost));
  return (
    <div className="use-days" aria-label="What each of the last seven days used">
      {(days ?? Array.from({ length: 7 }, (_, i) => ({ at: String(i), cost: 0 }))).map((d, i) => {
        const day = days ? new Date(d.at).toLocaleDateString(undefined, { weekday: "short" }) : "";
        const on = span === "week" || i === 6;
        return (
          <div key={d.at} className="use-day" data-on={on} data-tip={days ? `${day}: $${dollars(d.cost)}` : undefined} aria-label={days ? `${day}, $${dollars(d.cost)}` : undefined}>
            {/* On Today the big figure already says it; for the week, today's bar names its own. */}
            <span className="use-day-figure num">{i === 6 && days && span === "week" ? <>$<Roll value={dollars(d.cost)} /></> : null}</span>
            <span className="use-bar-track"><span className="use-bar" style={{ "--v": `${days ? Math.max(4, (d.cost / max) * 100) : 0}%` } as React.CSSProperties} /></span>
            <span className="use-day-label">{i === 6 && days ? "Today" : day}</span>
          </div>
        );
      })}
    </div>
  );
}

/** Something couldn't load: what happened, and one way to act. */
function ErrorCard({ title, text, onRetry }: { title: string; text: ReactNode; onRetry: () => void }) {
  return (
    <div className="use-error" role="alert">
      <Icon name="alert" size={15} className="use-error-icon" />
      <div className="use-error-body">
        <div className="use-error-title">{title}</div>
        <div className="use-error-text">{text}</div>
      </div>
      <button className="btn btn-sm" onClick={onRetry}><Icon name="refresh" size={12} /> Try again</button>
    </div>
  );
}

/** Nothing here yet: the message as page type, with at most one action. */
function EmptyPage({ title, text, action }: { title: string; text: ReactNode; action?: ReactNode }) {
  return (
    <div className="use-blank">
      <p className="use-blank-title">{title}</p>
      <p className="use-blank-text">{text}</p>
      {action ? <div className="use-blank-action">{action}</div> : null}
    </div>
  );
}
