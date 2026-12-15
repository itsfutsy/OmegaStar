import type { AccountUsage, CodexLimits, Employee, Harness, UsageLimits, UsageWindow } from "../api/types";

export type ProviderUsage = Pick<UsageLimits, "fiveHour" | "sevenDay" | "accounts"> & {
  name: "Claude" | "Codex";
  missing: "unchecked" | "unreported" | "apiKey";
  observedAt: string | null;
  note: string | null;
};

export function activeProviders(employees: Pick<Employee, "harness">[], fallback: Harness, usage: UsageLimits | null) {
  const active = new Set(employees.map(e => e.harness ?? fallback));
  if (!active.size) active.add(fallback);
  const providers: ProviderUsage[] = [];
  if (active.has("claude")) {
    const limits = usage?.subscription ? usage : null;
    providers.push({
      name: "Claude", observedAt: limits?.observedAt ?? null, note: limits?.proxyIssue ?? null,
      missing: usage?.subscription === false ? "apiKey" : limits?.observedAt ? "unreported" : "unchecked",
      fiveHour: limits?.fiveHour ?? null, sevenDay: limits?.sevenDay ?? null, accounts: limits?.accounts ?? [],
    });
  }
  if (active.has("codex")) providers.push(codexProvider(usage?.codex));
  return providers;
}

export function codexProvider(codex: CodexLimits | null | undefined): ProviderUsage {
  return {
    name: "Codex", fiveHour: codex?.fiveHour ?? null, sevenDay: codex?.sevenDay ?? null,
    missing: codex ? "unreported" : "unchecked", observedAt: null, note: codex?.note ?? null, accounts: codex?.accounts ?? [],
  };
}

export type LimitRow = {
  label: string;
  kind: "session" | "weekly" | "model";
  remaining: number | null;
  partial: boolean;
  meters: { account: AccountUsage; window: UsageWindow | null; blocked: boolean }[];
  reset: UsageWindow | null;
  gain: number | null;
};

/** Keep small amounts of available or used capacity visible after rounding. */
export function remainingLabel(value: number): string {
  if (value > 0 && value < 1) return "<1%";
  if (value > 99 && value < 100) return ">99%";
  return `${Math.round(value)}%`;
}

/** A text reset can be displayed but cannot establish the order of resets. */
function resetTime(window: UsageWindow): number {
  return window.resetsAt ? Date.parse(window.resetsAt) : NaN;
}

/** A weekly block can lift without restoring the full session allowance. */
function nextGain(meters: LimitRow["meters"], reset: UsageWindow | null, now: number): number | null {
  if (meters.length < 2 || !reset) return null;
  const next = resetTime(reset);
  if (!Number.isFinite(next) || next <= now) return null;
  let gain = 0;
  for (const { window, blocked } of meters) {
    if (!window || !Number.isFinite(resetTime(window))) return null;
    if (resetTime(window) !== next) continue;
    if (blocked) return null;
    gain += window.percent;
  }
  return gain / meters.length;
}

function averageUsed(windows: UsageWindow[]) {
  return windows.reduce((sum, w) => sum + w.percent, 0) / windows.length;
}

/** Proxy totals cover only reporting accounts. A missing meter leaves the pool unknown. */
export function limits(p: ProviderUsage, now: number): LimitRow[] {
  const rows: LimitRow[] = [];
  const partial = p.accounts.length > 0 && (!!p.note || p.accounts.some(a => !a.fiveHour && !a.sevenDay));

  function addRow(kind: LimitRow["kind"], label: string, total: UsageWindow | null,
    read: (account: AccountUsage) => UsageWindow | null) {
    if (kind !== "model" && !total) return;
    const meters = p.accounts.map(account => {
      const blocked = kind === "session" && p.name === "Claude" && account.blockedByWeek;
      return { account, blocked, window: blocked ? account.sevenDay : read(account) };
    });
    const windows = meters.flatMap(m => m.window ? [m.window] : []);
    const complete = !partial && windows.length === meters.length;
    const remaining = complete ? 100 - (total?.percent ?? averageUsed(windows)) : null;
    const dated = windows.filter(w => Number.isFinite(resetTime(w)));
    const reset = dated.sort((a, b) => resetTime(a) - resetTime(b))[0]
      ?? windows.find(w => w.resetsText) ?? total;
    rows.push({
      kind, label, meters, reset, remaining, partial,
      gain: complete ? nextGain(meters, reset, now) : null,
    });
  }

  addRow("session", "Session", p.fiveHour, a => a.fiveHour);
  addRow("weekly", "Weekly", p.sevenDay, a => a.sevenDay);
  const models = new Set(p.accounts.flatMap(a => a.modelWeeks.map(m => m.model)));
  for (const model of models) {
    addRow("model", `Weekly · ${model}`, null, a => a.modelWeeks.find(m => m.model === model)?.window ?? null);
  }
  return rows;
}

export function describeLimit(row: LimitRow) {
  if (row.partial) return `${row.label} readings incomplete`;
  if (row.remaining === null) return `${row.label} limits vary by account`;
  return `${row.label} ${remainingLabel(row.remaining)} ${row.meters.length > 1 ? "average " : ""}left`;
}
