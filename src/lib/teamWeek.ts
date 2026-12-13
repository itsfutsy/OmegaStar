// The team's week: everyone's weekly review in one Inbox row. How each review reads in it (its number, its change
// in words), which routine a review's card is about, and what you said to it. Pure.
import type { Card, CardRoutine, EmployeeView, Run, Score, Thread } from "../api/types";
import { decisions, unsent, type CardDecision } from "./decisions";
import { capitalize, firstName } from "./format";
import { isOpen, leadOf, rowThreads, type OpenCard } from "./threads";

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
 *  asks to stop it, "asks about Mae's Ticket triage" when the routine is someone else's, "asks you something" when
 *  the card names none, and "has news" for news, which asks nothing. */
export function asksWhat(card: Card, askerId: string, routine: Routine | null): string {
  if (card.ask.type === "news") return "has news";
  if (!routine) return "asks you something";
  const what = routine.owner.id === askerId ? routine.label : `${firstName(routine.owner.name)}'s ${routine.label}`;
  return STOP.test(card.message) ? `asks to stop ${what}` : `asks about ${what}`;
}

const COUNTS = ["No", "One", "Two", "Three", "Four", "Five", "Six", "Seven", "Eight", "Nine"];
/** A count at the start of a sentence: "Two", and "12" past nine. */
const count = (n: number) => COUNTS[n] ?? String(n);

/** Where the week's asks are, as the item showing decision `d` says them, counted by decision: what waits on a yes
 *  here (`d`'s card, and every run whose card joined it because it asks the same) and each other decision in the week
 *  waiting on a yes, an Inbox item of its own. News is no yes. `line`: the line under the title. `rows`: by a review
 *  thread's root id, what its row says it asks and where, "Asks to stop Reconcile payouts, in the card above" or
 *  "..., in its own Inbox item". A review asking nothing has no row line. */
export function weekAsks<T extends { thread: Thread }>(d: CardDecision<T>, routines: CardRoutine[], employees: EmployeeView[]): { line: string; rows: Record<string, string> } {
  const who = firstName(employees.find((x) => x.id === d.run.employeeId)?.name ?? "Former employee");
  /** A decision's cards that wait on a yes, one per run: its own lead and the lead of each run that joined it. */
  const leads = (x: CardDecision<T>): OpenCard[] => [leadOf(x.cards), ...x.also.map((r) => leadOf(unsent(r))), ...x.differ].filter((c) => isOpen(c.card));
  const here = leads(d);
  const taken = new Set([d.run, ...d.also, ...d.differ.map((c) => c.run)].map((r) => r.id));
  const elsewhere = decisions([d.item]).flatMap((x) =>
    x.type === "card" && !taken.has(x.run.id) && !x.also.some((r) => taken.has(r.id)) && leads(x).length ? [leads(x)] : []);
  const n = elsewhere.length;
  const own = n === 1 ? "in its own Inbox item" : "each in its own Inbox item";
  const line = here.length
    ? n ? `${count(n + 1)} things need a yes. ${who}'s is here, the ${n === 1 ? "other is in its own Inbox item" : "others are each in their own Inbox item"}.` : "One thing needs a yes. Open a row for its review."
    : n ? `${count(n)} ${n === 1 ? "thing needs" : "things need"} a yes, ${own}. ${who}'s news is here.` : `Nothing needs a yes. ${who}'s news is here.`;
  const placed = [...here.map((c) => ({ c, where: "in the card above" })), ...elsewhere.flat().map((c) => ({ c, where: "in its own Inbox item" }))];
  const rows = Object.fromEntries(rowThreads(d.item.thread).flatMap((t) => {
    const runs = new Set([t.root, ...t.replies].map((r) => r.id));
    const at = placed.find((p) => runs.has(p.c.run.id));
    const asker = at && employees.find((x) => x.id === at.c.run.employeeId);
    if (!at || !asker) return [];
    return [[t.root.id, `${capitalize(asksWhat(at.c.card, asker.id, routineOf(at.c, routines, employees)))}, ${at.where}`]];
  }));
  return { line, rows };
}

/** What you said to the week's cards, as the filed week says it, one line per card you answered, oldest first: "You
 *  said yes to stopping Ines's Reconcile payouts." for the choice she recommended on a question asking to stop the
 *  routine the computer named for it (`routines`), "You said yes to Ines." for her recommended choice on any other,
 *  "You told Ines: Keep it running." for another choice, "You said no to Ines." for a no, and "You answered Ines." for
 *  anything else. */
export function saidLines(week: Thread, employees: EmployeeView[], routines: CardRoutine[]): string[] {
  const runs = rowThreads(week).flatMap((t) => [t.root, ...t.replies]);
  return runs.flatMap((r) => {
    const e = employees.find((x) => x.id === r.employeeId);
    const who = e ? firstName(e.name) : "them";
    return r.cards.flatMap((c, index) => {
      const a = c.answer;
      if (!a || a.held || c.ask.type === "news") return [];
      if (a.how === "rejected") return [`You said no to ${who}.`];
      if (a.how === "dismissed" || a.how === "withdrawn") return [];
      const ask = c.ask;
      const chose = ask.type === "choices" ? ask.choices.findIndex((x) => a.text === x || a.text === `Chose: ${x}.`) : -1;
      if (a.how !== "tapped" || ask.type !== "choices" || chose < 0) return [`You answered ${who}.`];
      if (chose !== ask.recommended) return [`You told ${who}: ${ask.choices[chose].replace(/[.!]+$/, "")}.`];
      const routine = routineOf({ run: r, index }, routines, employees);
      return [routine && STOP.test(c.message) ? `You said yes to stopping ${firstName(routine.owner.name)}'s ${routine.label}.` : `You said yes to ${who}.`];
    });
  });
}
