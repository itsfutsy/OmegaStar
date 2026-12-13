// An employee's responsibilities as their Profile tab and Schedules list show them: the figure their latest weekly
// number gives a measure, which responsibility each schedule serves, and the changes to them waiting on a card. Pure.
import type { Card, Responsibility, Run, Thread } from "../api/types";
import { closingGroupStart } from "./memberState";

/** Text compared as a person reads it: spaces collapsed, ends trimmed, a closing full stop dropped. */
const plain = (t: string) => t.replace(/\s+/g, " ").trim().replace(/[.。]+$/, "");

/**
 * The figure an employee's latest weekly number (`status.number`, "metric value (change)") gives `measure`: its value
 * and change, when the number counts exactly what the measure says (the same words, any case). Null when it counts
 * something else, when either is missing, or when nothing follows the words: a measure never borrows another's figure.
 */
export function measureFigure(number: string | null, measure: string | undefined): { value: string; change: string | null } | null {
  const n = number ? plain(number) : "", m = measure ? plain(measure) : "";
  if (!n || !m || n.length <= m.length + 1 || n[m.length] !== " ") return null;
  if (n.slice(0, m.length).toLocaleLowerCase() !== m.toLocaleLowerCase()) return null;
  const rest = n.slice(m.length + 1);
  const open = closingGroupStart(rest);
  const value = (open < 0 ? rest : rest.slice(0, open)).trim();
  const change = open < 0 ? null : rest.slice(open + 1, -1).trim() || null;
  return value ? { value, change } : null;
}

/** Which responsibility each of the employee's schedules serves, by schedule id: the first that names it. */
export function scheduleDuties(list: Responsibility[] | undefined): Map<string, string> {
  const out = new Map<string, string>();
  for (const r of list ?? []) for (const id of r.routines) if (!out.has(id)) out.set(id, r.name);
  return out;
}

/** A change to a responsibility the employee proposed, still waiting on its card. `forId`: the responsibility it
 *  changes or drops, null for a new one. `later`: you put the card off, so it waits in the Inbox's Later list. */
export type WaitingChange = { run: Run; card: Card; forId: string | null; before?: Responsibility; after?: Responsibility; later: boolean };

/** Whether a card still waits on your decision, and where: unanswered (the Inbox), or put off with Later or parked
 *  (the Later list). Null once decided. */
function waiting(c: Card): "open" | "later" | null {
  if (!c.answer) return c.ask.type === "news" ? null : "open";
  return c.parked || (c.backAt && Date.parse(c.backAt) > Date.parse(c.answer.at)) ? "later" : null;
}

/** Every responsibility card of `employeeId` not yet decided, across the office's conversations, newest run first. */
export function waitingChanges(threads: Thread[], employeeId: string): WaitingChange[] {
  const out: WaitingChange[] = [];
  const seen = new Set<string>();
  const visit = (t: Thread) => {
    for (const run of [t.root, ...t.replies]) {
      if (run.employeeId !== employeeId || seen.has(run.id)) continue;
      seen.add(run.id);
      for (const card of run.cards) {
        const p = card.proposal;
        const w = p?.type === "responsibility" ? waiting(card) : null;
        if (p?.type !== "responsibility" || !w) continue;
        out.push({ run, card, forId: p.before?.id ?? null, before: p.before, after: p.after, later: w === "later" });
      }
    }
    t.related.forEach(visit);
  };
  threads.forEach(visit);
  return out.sort((a, b) => (b.run.endedAt ?? b.run.createdAt).localeCompare(a.run.endedAt ?? a.run.createdAt));
}

/** The change in one line, said as what `name` proposes: the one rule it changes when it changes only what they decide
 *  alone or only what they ask first, else that it changes the responsibility. */
export function changeSentence(name: string, c: Pick<WaitingChange, "before" | "after">): string {
  const { before: b, after: a } = c;
  if (!a) return `${name} proposes to drop this responsibility.`;
  if (!b) return `${name} proposes a new responsibility: ${plain(a.name)}.`;
  const same = (x?: string, y?: string) => plain(x ?? "") === plain(y ?? "");
  const rest = (r: Responsibility) => JSON.stringify([r.name, r.outcome, r.measure ?? "", r.skills, r.routines]);
  const decides = !same(b.decides, a.decides), asks = !same(b.asksFirst, a.asksFirst);
  if (rest(a) === rest(b) && decides !== asks) {
    const to = decides ? a.decides : a.asksFirst;
    if (!to?.trim()) return decides ? `${name} proposes to decide nothing here alone.` : `${name} proposes to ask you first only what their limits say.`;
    return `${name} proposes to ${decides ? "decide alone" : "ask you first"}: ${plain(to)}.`;
  }
  return `${name} proposes a change to this responsibility.`;
}

/** When a responsibility began, as its foot line says it: "29 Oct". */
export const sinceDay = (iso: string) => new Date(iso).toLocaleDateString(undefined, { day: "numeric", month: "short" });
