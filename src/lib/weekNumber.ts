import type { Score, TeamStats } from "../api/types";

/** An employee's weekly number as one sentence: "92%" "answered within a day" "up 6 on last week". */
type WeekNumber = { value: string; metric: string; change: string | null };

const WEEK = 7 * 86_400_000;
const plain = (metric: string) => metric.replace(/\s*\([^)]*\)/g, "").replace(/\s*(?:\/|\bper\s+)\s*(?:week|wk)$/i, "").trim();
/** Said after a number, so its first letter drops, unless the word is an acronym. */
const said = (s: string) => (/^[A-Z][a-z]/.test(s) ? s[0].toLowerCase() + s.slice(1) : s);
const minus = (s: string) => s.replace(/^-(?=[\d$£€])/, "\u2212");

/** The number inside a recorded value, and the words around it, which must match before two weeks compare. */
function amount(value: string) {
  const m = /-?\d[\d,]*(?:\.\d+)?/.exec(value);
  if (!m) return null;
  const digits = m[0].replace(/,/g, "");
  return { n: Number(digits), places: digits.split(".")[1]?.length ?? 0, around: value.replace(m[0], "#").replace(/\s+/g, " ").trim() };
}

const monday = (at: string) => {
  const d = new Date(at);
  return Date.UTC(d.getFullYear(), d.getMonth(), d.getDate() - ((d.getDay() + 6) % 7));
};

/** The latest weekly number, with how it moved worked out from the weeks on record rather than taken from the review's
 *  own words. `numbers` is undefined until it has loaded, and the change waits for it. */
export function weekNumber(score: Score, numbers: TeamStats["numbers"] | undefined, employeeId: string): WeekNumber {
  const metric = plain(score.metric);
  return { value: minus(score.value), metric: said(metric), change: numbers ? moved(numbers.filter((x) => x.employeeId === employeeId), metric) : null };
}

function moved(own: TeamStats["numbers"], metric: string): string | null {
  // A review that ran twice in a week counts once, as it last stood.
  const weeks = new Map(own.filter((x) => plain(x.metric).toLowerCase() === metric.toLowerCase()).map((x) => [monday(x.at), x.value]));
  const [then, now] = [...weeks].slice(-2);
  if (!then) return null;
  if (!now) return "first week counted";
  const a = amount(then[1]), b = amount(now[1]);
  if (!a || !b || a.around !== b.around) return null;
  const by = Number((b.n - a.n).toFixed(Math.max(a.places, b.places)));
  const since = now[0] - then[0] === WEEK ? "last week" : "the last count";
  return by ? `${by > 0 ? "up" : "down"} ${Math.abs(by).toLocaleString("en-US", { maximumFractionDigits: 6 })} on ${since}` : `same as ${since}`;
}
