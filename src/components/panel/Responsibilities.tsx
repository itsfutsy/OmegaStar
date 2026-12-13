import { useState } from "react";
import { call } from "../../api/client";
import type { EmployeeView, Responsibility, Schedule, WaitingDuty } from "../../api/types";
import { cardEntry, inInbox, inLater } from "../../lib/decisions";
import { firstName, officeClock, whenShort } from "../../lib/format";
import { useQuery } from "../../lib/hooks";
import { changeFor, changeSentence, measureFigure, sameDay, sinceDay } from "../../lib/responsibilities";
import { openChat, openInbox, openMember } from "../../lib/router";
import { threadFocus } from "../../lib/threads";
import { useStatuses } from "../conversation/useStatuses";
import { Icon } from "../Icon";
import { Section } from "../ui";
import "./Responsibilities.css";

/**
 * What the employee looks after, at the top of their Profile tab. Each responsibility leads with its name and outcome,
 * its measure and next routine on the right; open, it says what they decide alone and what they ask you first. With
 * two or more each folds to that line, so About stays in view. A change they proposed that waits on its card shows in
 * the responsibility it changes, with Review to open that card.
 */
export function Responsibilities({ e }: { e: EmployeeView }) {
  const name = firstName(e.name);
  const list = e.responsibilities ?? [];
  const scheds = useQuery(() => call("schedules", { employeeId: e.id }), [e.id], ["org:changed"]);
  const skills = useQuery(() => call("employee_skills", { employeeId: e.id }), [e.id], ["org:changed", "run:updated"]);
  const settings = useQuery(() => call("settings"), [], ["org:changed"]);
  const waiting = useQuery(() => call("waiting_duties", { employeeId: e.id }), [e.id], ["org:changed", "run:updated"]);
  const [toggled, setToggled] = useState<Map<string, boolean>>(new Map());

  // A change with nothing to say (no responsibility before or after) shows nothing, and opens nothing.
  const waits = (waiting.data ?? []).filter((w) => changeSentence(name, w, false));
  const ids = new Set(list.map((r) => r.id));
  // New ones, and changes to a responsibility no longer on the list, wait above it.
  const loose = waits.filter((w) => !ids.has(changeFor(w) ?? ""));
  const byId = new Map((scheds.data ?? []).map((s) => [s.id, s]));
  const own = new Set((skills.data ?? []).map((s) => s.name));
  const zone = officeClock(settings.data?.timeZone)?.zone;
  const fold = list.length > 1;
  // One is always open; of two or three the first is; four or more start folded. A waiting change opens its own.
  const isOpen = (r: Responsibility, i: number) =>
    !fold || (toggled.get(r.id) ?? (waits.some((w) => changeFor(w) === r.id) || (i === 0 && list.length <= 3)));
  const toggle = (r: Responsibility, i: number) => setToggled((m) => new Map(m).set(r.id, !isOpen(r, i)));

  const message = list.length || loose.length
    ? <button className="linkish rs-msg" onClick={() => openChat(e.id, null)}><Icon name="chat" size={12} /> Message {name} to add or change one</button>
    : null;
  const hiredToday = sameDay(e.hiredAt, new Date(), zone);

  return (
    <Section title="Responsibilities" count={list.length > 1 ? list.length : null} action={message} className="rsp-sec">
      {loose.map((w) => <Waiting key={`${w.runId}:${w.index}`} w={w} e={e} inRow={false} />)}
      {list.length ? (
        <div className="rsp-list">
          {list.map((r, i) => {
            const open = isOpen(r, i);
            const routines = r.routines.flatMap((id) => byId.get(id) ?? []);
            const foot = [
              routines.length > 1 ? <span key="r" className="rs-foot-item">{routines.slice(1).map((s) => <Routine key={s.id} e={e} s={s} zone={zone} />)}</span> : null,
              r.skills.length ? (
                <span key="s" className="rs-foot-item">
                  <Icon name="layers" size={12} />
                  {r.skills.map((k, j) => (
                    <span key={k} className="rs-skill-word">
                      {own.has(k)
                        ? <button className="rs-skill mono" onClick={() => openMember(e.id, "skills", `file~${k}~SKILL.md`)}>{k}</button>
                        : <span className="rs-skill mono">{k}</span>}
                      {j < r.skills.length - 1 ? "," : null}
                    </span>
                  ))}
                </span>
              ) : null,
              <span key="since" className="rs-foot-item">Since {sinceDay(r.since, zone)}</span>,
            ];
            return (
              <article key={r.id} className={`rsp${open ? " is-open" : ""}${fold ? " can-fold" : ""}`}>
                {/* The whole line opens and closes it; the name is the button a keyboard and screen reader use. */}
                <div className="rsp-row" onClick={fold ? (ev) => { if (!(ev.target as Element).closest(".rs-sched")) toggle(r, i); } : undefined}>
                  {fold ? (
                    <button className="rsp-toggle" aria-expanded={open} aria-controls={open ? `rsp-body-${r.id}` : undefined} onClick={(ev) => { ev.stopPropagation(); toggle(r, i); }}>
                      <span className="rsp-chev"><Icon name={open ? "chevronDown" : "chevronRight"} size={14} /></span>
                      <Head r={r} />
                    </button>
                  ) : <div className="rsp-toggle"><Head r={r} /></div>}
                  <div className="rsp-side">
                    <Measure e={e} r={r} />
                    {routines[0] ? <Routine e={e} s={routines[0]} zone={zone} /> : null}
                  </div>
                </div>
                {open ? (
                  <div className="rsp-body" id={`rsp-body-${r.id}`}>
                    {waits.filter((w) => changeFor(w) === r.id).map((w) => <Waiting key={`${w.runId}:${w.index}`} w={w} e={e} inRow />)}
                    <div className="rs-cols">
                      <div><h4 className="rs-k">Decides alone</h4><p>{r.decides?.trim() || `Nothing yet: ${name} asks you`}</p></div>
                      <div><h4 className="rs-k">Asks you first</h4><p>{r.asksFirst?.trim() || `Nothing beyond ${name}'s limits`}</p></div>
                    </div>
                    <p className="rs-foot">{foot}</p>
                  </div>
                ) : null}
              </article>
            );
          })}
        </div>
      ) : (
        <p className="rs-empty">
          {hiredToday ? `${name} was hired today and looks after nothing yet.` : `${name} has no responsibilities yet.`}{" "}
          Use Message above to tell {name} what to look after, and each responsibility shows up here with what {name} decides
          alone and what {name} asks you first.
        </p>
      )}
    </Section>
  );
}

function Head({ r }: { r: Responsibility }) {
  return (
    <span className="rsp-main">
      <span className="rsp-name">{r.name}</span>
      <span className="rsp-outcome">{r.outcome}</span>
    </span>
  );
}

/** The measure's words, with the figure from their latest weekly number when that number counts exactly this, or
 *  "no number yet" when it counts something else. A long measure gives way to the outcome, cut short with its full
 *  words on hover. */
function Measure({ e, r }: { e: EmployeeView; r: Responsibility }) {
  const words = r.measure?.trim();
  if (!words) return <span className="rs-measure rs-none">No measure yet</span>;
  const fig = measureFigure(e.status.score, words);
  return (
    <span className="rs-measure" title={words}>
      <span className="rs-m-label">{words}</span>
      {fig
        ? <> <b className="num">{fig.value}</b>{fig.change ? <span className="rs-m-change">, {fig.change}</span> : null}</>
        : <> <span className="rs-m-none">no number yet</span></>}
    </span>
  );
}

/** A routine by name and when it next runs; it opens the schedule on the Work tab. */
function Routine({ e, s, zone }: { e: EmployeeView; s: Schedule; zone?: string }) {
  const when = !s.enabled ? "Off" : s.nextFire ? whenShort(s.nextFire, undefined, zone) : "Paused";
  return (
    <button className="rs-sched" onClick={() => openMember(e.id, "work", `sched~${s.id}`)}>
      <Icon name="clock" size={12} />
      <span className="rs-sched-name">{s.label}</span>
      <span className="rs-sched-when num">{when}</span>
    </button>
  );
}

/** A change waiting on its card, said in one line, with Review to open that card where it is. A parked card is in
 *  the Later list. An open card is in the Inbox, or in Later when you put its whole row off there, so Review asks the
 *  Inbox's own lists which one holds it. A card put off on its own, or one no list holds, opens its thread.
 *  `inRow`: shown inside the responsibility it changes. */
function Waiting({ w, e, inRow }: { w: WaitingDuty; e: EmployeeView; inRow: boolean }) {
  const { items } = useStatuses();
  const review = () => {
    if (w.wait === "parked") return openInbox("snoozed", w.runId);
    const inbox = w.wait === "open" && items ? cardEntry(inInbox(items), w.runId) : null;
    if (inbox) return openInbox("inbox", inbox);
    const later = w.wait === "open" && items ? cardEntry(inLater(items), w.runId) : null;
    if (later) return openInbox("snoozed", later);
    openChat(e.id, threadFocus(w.threadId));
  };
  const text = changeSentence(firstName(e.name), w, inRow);
  if (!text) return null;
  return (
    <div className="rs-wait">
      <span className="rs-wait-text">{text}</span>
      <button className="btn btn-sm" onClick={review}>Review</button>
    </div>
  );
}
