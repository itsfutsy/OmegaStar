import { useState } from "react";
import { call, errorMessage } from "../../api/client";
import type { EmployeeView } from "../../api/types";
import { firstName } from "../../lib/format";
import { useQuery } from "../../lib/hooks";
import { toast } from "../../lib/toasts";
import { Icon } from "../Icon";
import { Markdown } from "../Markdown";
import { ErrorNote, Section, Skeleton } from "../ui";

/** The page's file in the employee's folder, recorded like a skill's so each change can be undone. */
export const OWN = { skill: "@own", file: "what-you-own.md" } as const;

/** The page as the section shows it: a title that opens the file ("# What Juniper owns") is dropped, since the
 *  section's title already names it. Section headings and the rest stay as written, and a file that is only a title
 *  keeps it. */
export function ownsBody(text: string): string {
  const rest = text.replace(/^\s*#[ \t][^\n]*(\n|$)/, "");
  return rest.trim() ? rest : text;
}

/**
 * What an employee owns: their one job description. What they look after, what good looks like, what they decide alone
 * and what they ask you first, on one page (`what-you-own.md` in their folder) that every run reads. You edit it here;
 * when they want to change it outside a conversation with you, the change comes to your Inbox first.
 */
export function Owns({ e, onHistory }: { e: EmployeeView; onHistory: () => void }) {
  const name = firstName(e.name);
  const q = useQuery(
    () => call("read_skill_file", { employeeId: e.id, ...OWN }).catch((x: unknown) => {
      if (typeof x === "object" && x !== null && "code" in x && x.code === "notFound") return null;
      throw x;
    }),
    [e.id],
    ["run:updated", "org:changed"],
  );
  const [text, setText] = useState<string | null>(null);
  /** What the file held when you started editing (`null`: no file yet), so a change made meanwhile is kept beside yours. */
  const [base, setBase] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);

  const save = async () => {
    if (text === null) return;
    setBusy(true);
    setErr(null);
    try {
      const rev = await call("save_skill_file", { employeeId: e.id, ...OWN, base, text });
      if (rev) q.set(rev.after ?? null);
      else q.reload();
      setText(null);
      toast(rev ? "Saved. Its history keeps the earlier version." : "No changes to save.", rev ? "ok" : "neutral");
    } catch (x) {
      setErr(errorMessage(x));
      q.reload();
    } finally {
      setBusy(false);
    }
  };
  const startEdit = () => { setText(q.data ?? `# What ${name} owns\n\n`); setBase(q.data ?? null); setErr(null); };
  const written = !!q.data?.trim();

  const actions = text === null && q.data !== undefined ? (
    <>
      {written ? <button className="section-note linkish" onClick={onHistory}>History</button> : null}
      <button className="btn btn-sm" onClick={startEdit}><Icon name="edit" size={12} /> {written ? "Edit" : "Write it"}</button>
    </>
  ) : null;
  return (
    <Section title={`What ${name} owns`} action={actions}>
      <span className="field-help">{name}'s job description: what they look after, what good looks like, what they decide alone and what they ask you first. {name} reads it at the start of every run.</span>
      {q.error ? <ErrorNote text={q.error} onRetry={q.reload} /> : null}
      {q.data === undefined && !q.error ? <Skeleton h={72} r={12} /> : null}
      {text !== null ? (
        <>
          <textarea className="textarea mono owns-editor" rows={12} value={text} onChange={(ev) => setText(ev.target.value)} spellCheck={false} autoFocus
            onKeyDown={(ev) => { if ((ev.ctrlKey || ev.metaKey) && ev.key === "s") { ev.preventDefault(); void save(); } }} />
          <div className="row" style={{ gap: 8 }}>
            {err ? <ErrorNote text={err} /> : null}
            <span className="grow" />
            <button className="btn btn-ghost" onClick={() => setText(null)}>Cancel</button>
            <button className="btn btn-primary" disabled={busy} onClick={() => void save()}>{busy ? "Saving…" : "Save"}</button>
          </div>
        </>
      ) : written ? (
        <div className="fileview-doc"><Markdown text={ownsBody(q.data ?? "")} /></div>
      ) : q.data !== undefined ? (
        <span className="muted" style={{ fontSize: "var(--t-sm)" }}>Not written yet. Write it here, or {name} proposes it in their first weekly review.</span>
      ) : null}
    </Section>
  );
}
