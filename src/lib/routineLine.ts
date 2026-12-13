import type { RoutineLine } from "../api/types";
import { firstName } from "./format";

/** A piece of a routine's sentence; `bad` ones (a failure) show in the failed colour. */
export type LinePart = { text: string; bad?: boolean };

/** A tag beside the routine's name in Numbers, where the sentence keeps only its counts. */
export type LineTag = { text: string; bad?: boolean };

/** How often, said the way people do: "once", "twice", "7 times". */
export const times = (n: number) => (n === 1 ? "once" : n === 2 ? "twice" : `${n} times`);

/** Its cost since it began: "$58.90", or "under $0.01" for a run too cheap to show in cents. */
const usd = (n: number) => (n < 0.01 ? "under $0.01" : `$${n.toFixed(2)}`);

/** Whether `iso` falls on the same local day as `now`. */
const sameDay = (iso: string, now: number) => new Date(iso).toDateString() === new Date(now).toDateString();

/**
 * What a routine's check does before each run, as words for the Work tab (a sentence after the counts) and for Numbers
 * (a tag by the name). The one place a routine's condition is said: today the Work tab says nothing about it and Numbers
 * says "checks first". The condition's results (last check, runs saved, a failed check) come here when they are counted.
 */
export function conditionWords(l: RoutineLine): { sentence: LinePart[] | null; tag: LineTag | null } {
  return { sentence: null, tag: l.checksFirst ? { text: "checks first" } : null };
}

/**
 * What a routine's runs did since it began, as the counts of one sentence: "84 runs", "reached you 3 times",
 * "handed on 19 times", "failed twice". Each count by its true name, none left out when it happened and none said
 * when it never did, except that a quiet routine that never failed says so, since quiet is how it works.
 */
export function routineCounts(l: RoutineLine, now = Date.now()): LinePart[] {
  if (l.runs === 0) return [{ text: l.createdAt && sameDay(l.createdAt, now) ? "Added today, no runs yet" : "No runs yet" }];
  const parts: LinePart[] = [{ text: l.runs === 1 ? "1 run" : `${l.runs} runs` }];
  if (l.runs >= 2 && l.asked === l.runs) {
    parts.push({ text: "asked you first every time" });
    const n = l.approvedInARow;
    if (n >= 2 && n === l.runs) parts.push({ text: "approved as recommended every time" });
    else if (n === 1) parts.push({ text: "last one approved as recommended" });
    else if (n > 1) parts.push({ text: `last ${n} approved as recommended` });
  } else if (l.reachedYou > 0) {
    parts.push({ text: `reached you ${l.reachedYou === l.runs && l.runs >= 2 ? "every time" : times(l.reachedYou)}` });
  }
  if (l.handedOn > 0) parts.push({ text: `handed on ${times(l.handedOn)}` });
  if (l.lastFailed) parts.push({ text: l.failed <= 1 ? "failed its last run" : `failed ${times(l.failed)}, its last run too`, bad: true });
  else if (l.failed > 0) parts.push({ text: `failed ${times(l.failed)}`, bad: true });
  else if (l.quiet) parts.push({ text: "never failed" });
  return parts;
}

/** Counts joined the way the sentence says them: "84 runs, reached you 3 times, handed on 19 times". */
export function joinCounts(counts: LinePart[]): LinePart[] {
  return counts.flatMap((p, i) => (i ? [{ text: ", " }, p] : [p]));
}

/**
 * The Work tab's whole sentence: who set it and whether it is off, the counts, and what it cost in all.
 * "Set by Juniper. 84 runs, reached you 3 times, handed on 19 times. $58.90 in all."
 */
export function routineSentence(l: RoutineLine, now = Date.now()): LinePart[] {
  const lead = [!l.enabled && "Switched off.", l.setBy && `Set by ${firstName(l.setBy)}.`].filter(Boolean).join(" ");
  const counts = routineCounts(l, now);
  const parts: LinePart[] = lead ? [{ text: `${lead} ` }] : [];
  parts.push(...joinCounts(counts));
  parts.push({ text: "." });
  if (l.costUsd > 0) parts.push({ text: ` ${usd(l.costUsd)} in all.` });
  const condition = conditionWords(l).sentence;
  if (condition) parts.push({ text: " " }, ...condition);
  return parts.filter((p) => p.text);
}

/** Numbers' tags by a routine's name: who set it, and its check. */
export function routineTags(l: RoutineLine): LineTag[] {
  const tags: LineTag[] = [];
  if (l.setBy) tags.push({ text: `set by ${firstName(l.setBy)}` });
  const condition = conditionWords(l).tag;
  if (condition) tags.push(condition);
  return tags;
}
