// An employee's responsibilities as their Profile tab and Schedules list show them: the figure their latest weekly
// number gives a measure, which responsibility each schedule serves, and the changes to them waiting on a card. Pure.
import type { Responsibility, Score, WaitingDuty } from "../api/types";
import { moveWords } from "./memberState";

/** Text compared as a person reads it: spaces collapsed, ends trimmed, a closing full stop dropped. */
const plain = (t: string) => t.replace(/\s+/g, " ").trim().replace(/[.。]+$/, "");

/**
 * The figure an employee's latest weekly number (`status.score`) gives `measure`: its value, and how it moved in the
 * words the profile's strip uses, when the number's metric is exactly what the measure says (the same words, any case).
 * Null when it counts something else or either is missing: a measure never borrows another's figure, nor that of a
 * metric that only starts with its words.
 */
export function measureFigure(score: Score | null, measure: string | undefined): { value: string; change: string | null } | null {
  const m = measure ? plain(measure) : "", value = score?.value.trim();
  if (!score || !value || !m || plain(score.metric).toLocaleLowerCase() !== m.toLocaleLowerCase()) return null;
  return { value, change: moveWords(score.change) };
}

/** Which responsibility each of the employee's schedules serves, by schedule id: the first that names it. */
export function scheduleDuties(list: Responsibility[] | undefined): Map<string, string> {
  const out = new Map<string, string>();
  for (const r of list ?? []) for (const id of r.routines) if (!out.has(id)) out.set(id, r.name);
  return out;
}

/** The responsibility a waiting change is about: the one it changes or drops, null for a new one. */
export const changeFor = (w: WaitingDuty): string | null => w.before?.id ?? null;

/** The change in one line, said as what `name` proposes: the one rule it changes when it changes only what they decide
 *  alone or only what they ask first, else that it changes the responsibility. `inRow`: shown inside the responsibility
 *  it changes, so it can say "this"; anywhere else it names it. */
export function changeSentence(name: string, c: Pick<WaitingDuty, "before" | "after">, inRow: boolean): string {
  const { before: b, after: a } = c;
  if (!b) return a ? `${name} proposes a new responsibility: ${plain(a.name)}.` : "";
  const it = inRow ? "this responsibility" : plain(b.name);
  if (!a) return `${name} proposes to drop ${it}.`;
  const of = inRow ? "" : ` for ${plain(b.name)}`;
  const same = (x?: string, y?: string) => plain(x ?? "") === plain(y ?? "");
  const rest = (r: Responsibility) => JSON.stringify([r.name, r.outcome, r.measure ?? "", r.skills, r.routines]);
  const decides = !same(b.decides, a.decides), asks = !same(b.asksFirst, a.asksFirst);
  if (rest(a) === rest(b) && decides !== asks) {
    const to = decides ? a.decides : a.asksFirst;
    if (!to?.trim()) return decides ? `${name} proposes to decide nothing alone${of || " here"}.` : `${name} proposes to ask you first only what ${name}'s limits say${of}.`;
    return `${name} proposes to ${decides ? "decide alone" : "ask you first"}${of}: ${plain(to)}.`;
  }
  return `${name} proposes a change to ${it}.`;
}

/** When a responsibility began, as its foot line says it, on the office's calendar (`zone`, else this computer's):
 *  "29 Oct". */
export const sinceDay = (iso: string, zone?: string) =>
  new Date(iso).toLocaleDateString(undefined, { day: "numeric", month: "short", timeZone: zone });

/** Whether `iso` falls on the same calendar day as `now` in the office (`zone`, else this computer's zone). */
export function sameDay(iso: string, now: Date, zone?: string): boolean {
  const day = (d: Date) => d.toLocaleDateString("en-CA", { timeZone: zone });
  return day(new Date(iso)) === day(now);
}
