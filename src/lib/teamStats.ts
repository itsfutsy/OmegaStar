import type { TeamStats } from "../api/types";

/** The team's last seven days, for the foot of the Usage page: what it used and how it went with what it asked you. */
export type TeamWeek = {
  /** Tokens the team used this week. */
  tokens: number;
  /** Cards that asked you something this week. */
  asks: number;
  /** Cards still waiting on your answer, however old. */
  waiting: number;
  /** Half this week's asks got an answer within this. Null when fewer than half have one: an open ask counts as not yet,
   *  and one a newer card replaced or the employee withdrew is left out, since nobody waited on you for it. */
  medianWaitMs: number | null;
};

const pad = (n: number) => String(n).padStart(2, "0");
/** A local date as `YYYY-MM-DD`, as the Office groups days. */
export const dayKey = (d: Date) => `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;

/** The team's week from the Office's all-time rows, over everyone here now. This week is the last seven local days,
 *  today included. */
export function teamWeek(stats: TeamStats, now = new Date()): TeamWeek {
  const day = (back: number) => new Date(now.getFullYear(), now.getMonth(), now.getDate() - back);
  const weekFrom = day(6).getTime();
  const days = new Set(Array.from({ length: 7 }, (_, i) => dayKey(day(i))));
  const here = new Set(stats.staff.filter((s) => !s.departedAt).map((s) => s.employeeId));

  let tokens = 0;
  for (const t of stats.tokens) if (days.has(t.day) && here.has(t.employeeId)) tokens += t.tokens;

  let asks = 0, waiting = 0;
  const waits: number[] = [];
  for (const a of stats.asks) {
    if (!here.has(a.employeeId)) continue;
    if (a.open) waiting++;
    const at = Date.parse(a.at);
    if (at < weekFrom) continue;
    asks++;
    if (a.answeredAt) waits.push(Math.max(0, Date.parse(a.answeredAt) - at));
    else if (a.open) waits.push(Infinity);
  }
  const median = waits.sort((x, y) => x - y)[Math.ceil(waits.length / 2) - 1];
  return { tokens, asks, waiting, medianWaitMs: median !== undefined && Number.isFinite(median) ? median : null };
}
