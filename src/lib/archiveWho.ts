import { useSyncExternalStore } from "react";
import { openInbox } from "./router";

// Whose conversations the Archive is showing: one employee's, or everyone's (null). It lasts while the app is open, so
// moving between the Archive's items keeps it, and it is set from outside the Inbox (an employee's earlier
// conversations) as well as from the Archive's own control.
let who: string | null = null;
const listeners = new Set<() => void>();

export function setArchiveWho(id: string | null) {
  if (who === id) return;
  who = id;
  for (const l of listeners) l();
}

function subscribe(cb: () => void) {
  listeners.add(cb);
  return () => { listeners.delete(cb); };
}

/** The employee the Archive is narrowed to, or null for everyone. */
export const useArchiveWho = (): string | null => useSyncExternalStore(subscribe, () => who);

/** An employee's earlier conversations: the Archive, showing only theirs. */
export function openArchiveOf(employeeId: string) {
  setArchiveWho(employeeId);
  openInbox("archive");
}
