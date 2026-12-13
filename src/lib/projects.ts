import type { Employee } from "../api/types";

/** How the Inbox orders what needs you: as it always was (Most urgent first), or under a heading per project or per owner. */
export type Grouping = "urgent" | "project" | "owner";

/** Where an employee nobody up the chain gave a project is counted. */
export const NO_PROJECT = "No project";

/** The project an employee's cards come under: their own, else the nearest manager's up the chain. */
export function projectOf(employeeId: string, employees: Employee[]): string {
  const seen = new Set<string>();
  let e = employees.find((x) => x.id === employeeId);
  while (e && !seen.has(e.id)) {
    seen.add(e.id);
    if (e.project) return e.project;
    const up = e.managerId;
    e = employees.find((x) => x.id === up);
  }
  return NO_PROJECT;
}

/** `rows` under their group's heading, groups in name order with the catch-all `last` at the end; rows with no group
 *  (null) stay first, and each group keeps the rows' own order. `groups` counts each, in the same order. */
export function grouped<T>(rows: T[], groupOf: (row: T) => string | null, last: string): { rows: T[]; groups: { name: string; count: number }[] } {
  const by = new Map<string | null, T[]>();
  for (const r of rows) {
    const g = groupOf(r);
    const list = by.get(g);
    if (list) list.push(r);
    else by.set(g, [r]);
  }
  const names = [...by.keys()].filter((g): g is string => g !== null)
    .sort((a, b) => Number(a === last) - Number(b === last) || a.localeCompare(b));
  return {
    rows: [...(by.get(null) ?? []), ...names.flatMap((g) => by.get(g)!)],
    groups: names.map((name) => ({ name, count: by.get(name)!.length })),
  };
}
