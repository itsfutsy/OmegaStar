import type { AccountUsage, Employee, Harness, UsageLimits, UsageWindow } from "../api/types";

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
      name: "Claude", observedAt: limits?.observedAt ?? null, note: null,
      missing: usage?.subscription === false ? "apiKey" : limits?.observedAt ? "unreported" : "unchecked",
      fiveHour: limits?.fiveHour ?? null, sevenDay: limits?.sevenDay ?? null, accounts: limits?.accounts ?? [],
    });
  }
  if (active.has("codex")) {
    const codex = usage?.codex;
    providers.push({
      name: "Codex", fiveHour: codex?.fiveHour ?? null, sevenDay: codex?.sevenDay ?? null,
      missing: codex ? "unreported" : "unchecked", observedAt: null, note: codex?.note ?? null, accounts: codex?.accounts ?? [],
    });
  }
  return providers;
}

export function highestWindow(providers: ProviderUsage[]) {
  let top: { provider: ProviderUsage; label: string; window: UsageWindow } | undefined;
  for (const provider of providers) {
    for (const [label, window] of [["5-hour", provider.fiveHour], ["7-day", provider.sevenDay]] as const) {
      if (window && (!top || window.percent > top.window.percent)) top = { provider, label, window };
    }
  }
  return top;
}

type Limit = { label: string; total: UsageWindow; each: (a: AccountUsage) => UsageWindow | null };

function average(ws: (UsageWindow | null)[]): UsageWindow | null {
  const seen = ws.filter((w): w is UsageWindow => !!w);
  if (!seen.length) return null;
  const resets = seen.map((w) => w.resetsAt).filter((t): t is string => !!t).sort((a, b) => Date.parse(a) - Date.parse(b));
  return { percent: seen.reduce((n, w) => n + w.percent, 0) / seen.length, resetsAt: resets[0] ?? null, resetsText: null };
}

export function limits(usage: ProviderUsage): Limit[] {
  const models = [...new Set(usage.accounts.flatMap((a) => a.modelWeeks.map((m) => m.model)))];
  const all: { label: string; total: UsageWindow | null; each: Limit["each"] }[] = [
    { label: "5-hour", total: usage.fiveHour, each: (a) => a.fiveHour },
    { label: "7-day", total: usage.sevenDay, each: (a) => a.sevenDay },
    ...models.map((m) => {
      const each = (a: AccountUsage) => a.modelWeeks.find((x) => x.model === m)?.window ?? null;
      return { label: `7-day · ${m}`, total: average(usage.accounts.map(each)), each };
    }),
  ];
  return all.filter((l): l is Limit => !!l.total);
}

export function accountWarning(accounts: AccountUsage[]) {
  const high = accounts.flatMap(a => {
    const windows = [
      { label: "weekly", w: a.sevenDay },
      { label: "5-hour", w: a.fiveHour },
      ...a.modelWeeks.map(m => ({ label: m.model + " weekly", w: m.window })),
    ];
    return windows
      .flatMap(({ label, w }) => w && w.percent >= 80 ? [{ label, percent: w.percent }] : [])
      .sort((a, b) => b.percent - a.percent).slice(0, 1);
  });
  if (!high.length) return "";
  if (high.length > 1) return `${high.length} accounts at or above 80% of a limit`;
  return `1 account at ${Math.round(high[0].percent)}% of its ${high[0].label} limit`;
}
