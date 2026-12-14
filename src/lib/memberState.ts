import type { EmployeeView, PersonView, Run } from "../api/types";
import { whenInline } from "./format";
import { workTitle } from "./workTitle";

export type StateTone = "live" | "wait" | "attn" | "fail" | "plain";
/** An employee's state in a word (or a short phrase when they are idle), and what it is about. */
export type MemberState = { tone: StateTone; word: string; about: string | null; run: Run | null };

export function employeeState(e: EmployeeView, employees: EmployeeView[], people: PersonView[]): MemberState {
  const running = e.live.find((r) => r.state === "running") ?? null;
  const queued = e.live.find((r) => r.state === "queued") ?? null;
  if (running) return { tone: "live", word: "Working", about: workTitle(running, employees, people), run: running };
  if (queued) return { tone: "wait", word: "Up next", about: workTitle(queued, employees, people), run: queued };
  if (e.presence === "attention" && e.lastRun) {
    const word = e.lastRun.denials.length ? "Needs your OK" : e.lastRun.state === "lost" ? "Interrupted" : "Last run failed";
    return { tone: e.lastRun.denials.length ? "attn" : "fail", word, about: null, run: e.lastRun };
  }
  if (e.lastRun?.looseEnds && e.lastRun.cards.some((c) => c.proposal?.type === "resume" && !c.answer)) {
    return { tone: "attn", word: "Finished with loose ends", about: null, run: e.lastRun };
  }
  if (e.nextFire) return { tone: "plain", word: `Next run ${whenInline(e.nextFire)}`, about: null, run: null };
  return { tone: "plain", word: "Works when asked", about: null, run: null };
}

/** The reporting lines that are carrying work right now: a manager's hand-off or question to their own report, while it
 *  runs. Keyed as the layout keys its edges: "<manager>><report>". */
export function liveLines(employees: EmployeeView[]): Set<string> {
  const lit = new Set<string>();
  for (const e of employees) {
    if (!e.managerId) continue;
    for (const r of e.live) {
      if (r.state !== "running") continue;
      if (r.kind.type === "delegated" || (r.kind.type === "asked" && r.kind.askedBy === e.managerId)) lit.add(`${e.managerId}>${e.id}`);
    }
  }
  return lit;
}

/** A real person: ringed, and "Person" where an employee has a state, unless an employee is waiting on them. */
export function personLine(p: PersonView): { waiting: boolean; text: string } {
  return p.openRequests > 0 ? { waiting: true, text: `${p.openRequests} waiting on them` } : { waiting: false, text: "Person" };
}
