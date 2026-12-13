// The team's week: everyone's weekly review in one Inbox row. How each review reads in it (its number, its change
// in words), which routine a review's card is about, and what you said to it. Pure.
import type { Card, CardRoutine, EmployeeView, Run, Score, Thread } from "../api/types";
import { capitalize, firstName } from "./format";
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

/** The routine a review's card is about, as the computer picked it for both apps (`threads::review_routines`), with
 *  its owner. Null when the card names none or its owner no longer works here. */
export function routineOf(at: { run: Run; index: number }, routines: CardRoutine[], employees: EmployeeView[]): Routine | null {
  const r = routines.find((x) => x.runId === at.run.id && x.card === at.index);
  const owner = r && employees.find((e) => e.id === r.ownerId);
  return r && owner ? { label: r.label, owner } : null;
}

/** Whose routine it is and its name, as the yes beside its button says it: "Ines's Reconcile payouts", or when the
 *  card names none, the asker and the card's question. */
export function yesFor(card: Card, asker: EmployeeView, routine: Routine | null): string {
  if (!routine) return `${firstName(asker.name)}: ${card.message}`;
  return `${firstName(routine.owner.name)}'s ${routine.label}`;
}

/** Words in a question that ask to stop something. */
const STOP = /\b(stop|pause|turn off|switch off)\b/i;

/** What a review asks you, in a few words after its asker's name: "asks to stop Reconcile payouts" when its question
 *  asks to stop it, "asks about Mae's Ticket triage" when the routine is someone else's, or "asks you something" when
 *  the card names none. */
export function asksWhat(card: Card, askerId: string, routine: Routine | null): string {
  if (!routine) return "asks you something";
  const what = routine.owner.id === askerId ? routine.label : `${firstName(routine.owner.name)}'s ${routine.label}`;
  return STOP.test(card.message) ? `asks to stop ${what}` : `asks about ${what}`;
}

/** By a review thread's root id, the line its row says about what it asks you: "Asks to stop Reconcile payouts, in the
 *  card above" for the run whose card the item shows (`shown`), and "..., in its own Inbox item" for any other, since
 *  each asking run is an item of its own. A review asking nothing has no line. */
export function asksByReview(week: Thread[], shown: string, routines: CardRoutine[], employees: EmployeeView[]): Record<string, string> {
  return Object.fromEntries(week.flatMap((t) => {
    const runs = [t.root, ...t.replies].filter((r) => r.cards.some(isOpen));
    const run = runs.find((r) => r.id === shown) ?? runs[0];
    const asker = run && employees.find((x) => x.id === run.employeeId);
    if (!run || !asker) return [];
    const index = run.cards.findIndex(isOpen);
    const what = capitalize(asksWhat(run.cards[index], asker.id, routineOf({ run, index }, routines, employees)));
    return [[t.root.id, `${what}, ${run.id === shown ? "in the card above" : "in its own Inbox item"}`]];
  }));
}

/** The runs in the week holding a card that waits on you, oldest first. */
export const asking = (week: Thread): Run[] =>
  rowThreads(week).flatMap((t) => [t.root, ...t.replies]).filter((r) => r.cards.some(isOpen));

/** What you said to the week's cards, as the filed week says it, one line per card you answered, oldest first: "You
 *  said yes to Ines's stop." for the choice she recommended on a question asking to stop something, "You said yes to
 *  Ines." for her recommended choice on any other, "You told Ines: Keep it running." for another choice, "You said no
 *  to Ines." for a no, and "You answered Ines." for anything else. */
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
      const ask = c.ask;
      const chose = ask.type === "choices" ? ask.choices.findIndex((x) => a.text === x || a.text === `Chose: ${x}.`) : -1;
      if (a.how !== "tapped" || ask.type !== "choices" || chose < 0) return [`You answered ${who}.`];
      if (chose !== ask.recommended) return [`You told ${who}: ${ask.choices[chose].replace(/[.!]+$/, "")}.`];
      return [STOP.test(c.message) ? `You said yes to ${who}'s stop.` : `You said yes to ${who}.`];
    });
  });
}
