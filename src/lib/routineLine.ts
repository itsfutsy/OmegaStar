import type { RoutineLine } from "../api/types";
import { firstName, plural, sameDay, usd, whenInline } from "./format";

/** A piece of a routine's sentence; `bad` ones (a failure) show in the failed colour. */
export type LinePart = { text: string; bad?: boolean };

/** A tag beside the schedule's name on the Usage page, where the sentence keeps only its counts. */
export type LineTag = { text: string; bad?: boolean };

/** How often, said the way people do: "once", "twice", "7 times". */
const times = (n: number) => (n === 1 ? "once" : n === 2 ? "twice" : `${n} times`);

/**
 * What a routine's check does before each run, as words for the employee's page (a sentence after the counts) and for the Usage
 * page (a tag by the name): the runs it saved, how often it failed and what its last check found. A failed check is said as a
 * failure, since its run started anyway. The check's time is read on the office's clock (`zone`).
 */
function conditionWords(l: RoutineLine, now = Date.now(), zone?: string): { sentence: LinePart[] | null; tag: LineTag | null } {
  if (!l.checksFirst) return { sentence: null, tag: null };
  const log = l.conditionLog;
  const lead = log && log.saved > 0 ? `Checks first and has saved ${plural(log.saved, "run")}.` : "Checks first.";
  // No record says only that it checks: a condition set before records were kept may have run many times.
  if (!log) return { sentence: [{ text: lead }], tag: { text: "checks first" } };
  const when = whenInline(log.lastAt, new Date(now), zone);
  if (log.lastOutcome === "failed") {
    const why = log.lastFailure ? ` Why: ${log.lastFailure}.` : "";
    return { sentence: [{ text: `${lead} ` }, { text: `Last check ${when} failed, so it ran anyway.${why}`, bad: true }], tag: { text: "check failed", bad: true } };
  }
  const found = log.lastOutcome === "nothing" ? "found nothing new, so it didn't run" : "found something, so it ran";
  const failed: LinePart[] = log.failures > 0 ? [{ text: " " }, { text: `Its check failed ${times(log.failures)}.`, bad: true }] : [];
  return { sentence: [{ text: `${lead} Last check ${when} ${found}.` }, ...failed], tag: { text: "checks first" } };
}

/**
 * What a routine's runs did since it began, as the counts of one sentence: "84 runs", "reached you 3 times",
 * "handed on 19 times", "failed twice". Each count by its true name, none left out when it happened and none said
 * when it never did, except that a quiet routine that never failed says so, since quiet is how it works. "Added
 * today" is read on the office's clock (`zone`).
 */
export function routineCounts(l: RoutineLine, now = Date.now(), zone?: string): LinePart[] {
  if (l.runs === 0) return [{ text: l.createdAt && sameDay(l.createdAt, new Date(now), zone) ? "Added today, no runs yet" : "No runs yet" }];
  const parts: LinePart[] = [{ text: plural(l.runs, "run") }];
  const n = l.approvedInARow;
  if (n !== undefined) {
    parts.push({ text: "asked you first every time" });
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
 * The whole sentence under a schedule on its employee's page: who set it and whether it is off, the counts, and what it cost in all.
 * "Set by Juniper. 84 runs, reached you 3 times, handed on 19 times. $58.90 in all."
 */
export function routineSentence(l: RoutineLine, now = Date.now(), zone?: string): LinePart[] {
  const lead = [!l.enabled && "Switched off.", l.setBy && `Set by ${firstName(l.setBy)}.`].filter(Boolean).join(" ");
  const counts = routineCounts(l, now, zone);
  const parts: LinePart[] = lead ? [{ text: `${lead} ` }] : [];
  parts.push(...joinCounts(counts));
  parts.push({ text: "." });
  if (l.costUsd > 0) parts.push({ text: ` ${usd(l.costUsd)} in all.` });
  const condition = conditionWords(l, now, zone).sentence;
  if (condition) parts.push({ text: " " }, ...condition);
  return parts.filter((p) => p.text);
}

/** The Usage page's tags by a schedule's name: who set it, how it reports, said as its row says it, and its check. */
export function routineTags(l: RoutineLine): LineTag[] {
  const tags: LineTag[] = [];
  if (l.setBy) tags.push({ text: `set by ${firstName(l.setBy)}` });
  if (l.quiet) tags.push({ text: "reports only when needed" });
  const condition = conditionWords(l).tag;
  if (condition) tags.push(condition);
  return tags;
}
