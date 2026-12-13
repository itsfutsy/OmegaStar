// The team's week: everyone's weekly review in one Inbox row. How each review reads in it (its number, its change
// in words), which routine a review's card is about, and what you said to it. Pure.
import type { Card, EmployeeView, Run, Schedule, Score, Thread } from "../api/types";
import { firstName } from "./format";
import { isOpen, rowThreads } from "./threads";

/** A review's number with what it says: the newest run in the review's thread that recorded one, else the review
 *  itself with no number. */
export function reviewOf(t: Thread): { run: Run; score: Score | null } {
  const run = [...t.replies].reverse().concat(t.root).find((r) => r.score) ?? t.root;
  return { run, score: run.score };
}

/** A number's change in words: "+6" is "up 6", "-2" is "down 2", nothing or zero is "same". Anything else, as the
 *  employee wrote it. */
export function changeWords(change: string): string {
  const c = change.trim().replace(/^−/, "-");
  if (!c || /^[+-]?0+(\.0+)?%?$/.test(c)) return c ? "same" : "";
  const m = /^([+-])\s*(.+)$/.exec(c);
  return m ? `${m[1] === "+" ? "up" : "down"} ${m[2]}` : c;
}

/** A routine and its owner. */
export type Routine = { label: string; owner: EmployeeView };

/** Every word a card says: its question, why, choices, list lines and brief. */
const cardText = (c: Card): string => {
  const a = c.ask;
  const asked = a.type === "choices" ? a.choices : a.type === "items" ? a.items.map((i) => i.text) : [];
  return [c.message, c.why ?? "", ...asked, ...c.brief.map((b) => b.text)].join("\n").toLowerCase();
};

/** The routine a review's card is about: the longest routine name the card says, the asker's own first. A weekly
 *  review never counts, since every card in the week comes from one. Null when it names none. The phone gets the same
 *  pick from the computer (`threads::review_routines`). */
export function routineOf(card: Card, askerId: string, routines: Schedule[], employees: EmployeeView[]): Routine | null {
  const text = cardText(card);
  const named = routines
    .filter((s) => !s.review && s.label.trim() && text.includes(s.label.trim().toLowerCase()))
    .sort((a, b) => Number(b.employeeId === askerId) - Number(a.employeeId === askerId) || b.label.length - a.label.length);
  for (const s of named) {
    const owner = employees.find((e) => e.id === s.employeeId);
    if (owner) return { label: s.label.trim(), owner };
  }
  return null;
}

/** Whose routine it is and its name, as the yes beside its button says it: "Ines's Reconcile payouts", or when the
 *  card names none, the asker and the card's question. */
export function yesFor(card: Card, asker: EmployeeView, routine: Routine | null): string {
  if (!routine) return `${firstName(asker.name)}: ${card.message}`;
  return `${firstName(routine.owner.name)}'s ${routine.label}`;
}

/** What a review asks you, in a few words after its asker's name: "asks to stop Reconcile payouts", "asks about
 *  Mae's Ticket triage" when the routine is someone else's, or "asks you something" when the card names none. */
export function asksWhat(card: Card, askerId: string, routine: Routine | null): string {
  if (!routine) return "asks you something";
  const what = routine.owner.id === askerId ? routine.label : `${firstName(routine.owner.name)}'s ${routine.label}`;
  return /\b(stop|pause|turn off|switch off)\b/i.test(cardText(card)) ? `asks to stop ${what}` : `asks about ${what}`;
}

/** The runs in the week holding a card that waits on you, oldest first. */
export const asking = (week: Thread): Run[] =>
  rowThreads(week).flatMap((t) => [t.root, ...t.replies]).filter((r) => r.cards.some(isOpen));

/** What you said to the week's cards, as the filed week says it: "You chose Stop until it's back for Ines.", one line
 *  per card you answered, oldest first. */
export function saidLines(week: Thread, employees: EmployeeView[]): string[] {
  const runs = rowThreads(week).flatMap((t) => [t.root, ...t.replies]);
  return runs.flatMap((r) => {
    const e = employees.find((x) => x.id === r.employeeId);
    const who = e ? firstName(e.name) : "them";
    return r.cards.flatMap((c) => {
      const a = c.answer;
      if (!a || a.held || c.ask.type === "news") return [];
      if (a.how === "rejected") return [`You said no to ${who}.`];
      if (a.how === "dismissed" || a.how === "withdrawn") return [];
      const chose = c.ask.type === "choices" ? c.ask.choices.find((x) => a.text === x || a.text.startsWith(`Chose: ${x}`)) : undefined;
      if (a.how === "tapped" && chose) return [`You chose ${chose.replace(/[.!]+$/, "")} for ${who}.`];
      return [`You answered ${who}.`];
    });
  });
}
