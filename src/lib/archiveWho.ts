import { openInbox } from "./router";
import { createStore, useStore } from "./store";

// Whose conversations the Archive is showing: one employee's, or everyone's (null). It lasts while the app is open, so
// moving between the Archive's items keeps it, and it is set from outside the Inbox (an employee's earlier
// conversations) as well as from the Archive's own control.
const who = createStore<string | null>(null);

export const setArchiveWho = who.set;

/** The employee the Archive is narrowed to, or null for everyone. */
export const useArchiveWho = () => useStore(who);

/** An employee's earlier conversations: the Archive, showing only theirs. */
export function openArchiveOf(employeeId: string) {
  setArchiveWho(employeeId);
  openInbox("archive");
}
