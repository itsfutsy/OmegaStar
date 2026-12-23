import { call, errorMessage } from "../../api/client";
import type { EmployeeDraft, EmployeeView } from "../../api/types";
import { employeeNow, employeeSaved, refreshOrg } from "../../lib/hooks";
import { retitled } from "../../lib/ownPage";
import { dismissToast, toast } from "../../lib/toasts";
import { OWN, readOwnPage } from "./Owns";

/** How long Undo stays after a change. */
const UNDO_MS = 6000;

/** What a person sets about an employee, as the office saves it. */
function details(e: EmployeeView): EmployeeDraft {
  const { name, title, description, objective, managerId, skills, clearance, allowRules, harness, model, effort, browser, autoTidy, workspaces, hue, image, project } = e;
  return { name, title, description, objective, managerId, skills, clearance, allowRules, harness, model, effort, browser, autoTidy, workspaces, hue, image, project };
}

/** The same fields as `patch`, holding what `was` had in them. */
function before<T extends object>(patch: Partial<T>, was: T): Partial<T> {
  const back: Partial<T> = {};
  for (const k in patch) back[k] = was[k];
  return back;
}

// Two quick changes save one after the other, so the second starts from what the first left.
let last: Promise<unknown> = Promise.resolve();
let undoToast = 0;

/** Runs a change after the one ahead of it. When it fails, says why and answers false, and whoever asked keeps what
 *  was typed. */
function inTurn(change: () => Promise<void>): Promise<boolean> {
  const run = last.then(change).then(() => true, (x: unknown) => {
    toast(errorMessage(x), "err");
    refreshOrg();
    return false;
  });
  last = run;
  return run;
}

/** Says a change was saved, with Undo. Only the latest change offers it: an older one may have been built on since. */
function saved(text: string, undo: () => Promise<void>) {
  dismissToast(undoToast);
  undoToast = toast(text, "ok", { label: "Undo", run: () => void inTurn(undo) }, { ms: UNDO_MS });
}

async function write(id: string, patch: Partial<EmployeeDraft>, owns: { base: string; text: string } | null) {
  const e = employeeNow(id);
  if (!e) throw new Error("They no longer work here.");
  const now = details(e);
  employeeSaved(await call("update_employee", { employeeId: id, before: now, draft: { ...now, ...patch }, owns }));
  return before(patch, now);
}

/** Saves one change to an employee's details. A new name also goes into the title of the page of what they own. */
export function saveDetails(id: string, patch: Partial<EmployeeDraft>, said: string): Promise<boolean> {
  return inTurn(async () => {
    const page = patch.name === undefined ? null : await readOwnPage(id);
    const named = page === null || patch.name === undefined ? null : retitled(page, patch.name);
    const renamed = page !== null && named !== null && named !== page ? { base: page, text: named } : null;
    const was = await write(id, patch, renamed);
    saved(said, async () => { await write(id, was, renamed && { base: renamed.text, text: renamed.base }); });
  });
}

/** Saves one change to the page of what they own. `edit` gets the page as it is now, which a run may have written to
 *  since it was drawn, and answers null when the line it changes has gone. `show` draws the page that results,
 *  and again when it is undone. */
export function savePage(id: string, edit: (page: string) => string | null, said: string, show: (page: string | null, undone: boolean) => void): Promise<boolean> {
  return inTurn(async () => {
    const base = await readOwnPage(id);
    const text = edit(base ?? "");
    if (text === null) throw new Error("That part of the page changed while you were typing. Copy your words, then start that line again.");
    const rev = await call("save_skill_file", { employeeId: id, ...OWN, base, text });
    show(rev ? rev.after : text, false);
    if (!rev) return;
    refreshOrg();
    saved(said, async () => { show((await call("revert_revision", { revisionId: rev.id })).after, true); refreshOrg(); });
  });
}
