import { useMemo, useState } from "react";
import { call, errorMessage } from "../../api/client";
import type { Employee, EmployeeView } from "../../api/types";
import { firstName } from "../../lib/format";
import { refreshOrg, useCatalog, useDraft, useOrg, useQuery } from "../../lib/hooks";
import { toast } from "../../lib/toasts";
import { AdvancedFields, ClearancePicker, EmployeeManagerSelect } from "../EmployeeFields";
import { up } from "../../lib/org";
import { NO_PROJECT, projectOf } from "../../lib/projects";
import { SkillPicker } from "../SkillPicker";
import { Icon } from "../Icon";
import { Markdown } from "../Markdown";
import { ConfirmButton, ErrorNote, Section, Skeleton } from "../ui";
import { ImageField } from "../ImageField";
import { Responsibilities } from "./Responsibilities";

function toEmployee(v: EmployeeView): Employee {
  const { presence: _p, live: _a, nextFire: _n, lastRun: _l, ...e } = v;
  return e;
}

export function ProfileTab({ e, onGone }: { e: EmployeeView; onGone: () => void }) {
  const { snap } = useOrg();
  const catalog = useCatalog();
  const base = useMemo(() => toEmployee(e), [e]);
  const { draft: d, setDraft: setD, set, dirty, reset } = useDraft(base);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [rule, setRule] = useState("");
  const name = firstName(e.name);

  const save = async () => {
    setBusy(true);
    setErr(null);
    try {
      await call("update_employee", { employee: { ...d, workspaces: d.workspaces.filter((w) => w.trim()) } });
      refreshOrg();
      toast("Saved", "ok");
    } catch (x) {
      setErr(errorMessage(x));
    } finally {
      setBusy(false);
    }
  };
  const letGo = async () => {
    try {
      await call("let_go", { employeeId: e.id });
      refreshOrg();
      toast(`${name} has left the company`, "ok");
      onGone();
    } catch (x) {
      toast(errorMessage(x), "err");
    }
  };

  const reports = snap ? [...snap.employees, ...snap.people].filter((m) => up(snap, m.id) === e.id) : [];
  const upTo = e.managerId
    ? snap?.employees.find((x) => x.id === e.managerId)?.name ?? snap?.people.find((x) => x.id === e.managerId)?.name ?? "their manager"
    : "you";

  // Blank, their cards come under their manager's project (worked out from the saved org, as the Inbox does).
  const employees = snap?.employees ?? [];
  const inherited = d.managerId ? projectOf(d.managerId, employees) : NO_PROJECT;
  const projectNames = [...new Set(employees.flatMap((x) => (x.project ? [x.project] : [])))].sort();

  return (
    <div className="fileview">
      <div className="tab-scroll">
        <Responsibilities e={e} />
        <Limits e={e} name={name} />
        <Section title="About" className="tab-form">
          <ImageField name={d.name} hue={d.hue} image={d.image} onChange={(v) => set("image", v)} />
          <div className="form-2">
            <label className="field"><span className="field-label">Name</span><input className="input" value={d.name} onChange={(ev) => set("name", ev.target.value)} /></label>
            <label className="field"><span className="field-label">Title</span><input className="input" value={d.title} onChange={(ev) => set("title", ev.target.value)} /></label>
          </div>
          <label className="field">
            <span className="field-label">Reports to</span>
            {snap ? <EmployeeManagerSelect value={d.managerId} onChange={(v) => set("managerId", v)} snap={snap} selfId={e.id} /> : null}
            <span className="field-help">A manager who is an employee can hand {name} work.</span>
          </label>
          <label className="field">
            <span className="field-label">Project <span className="hint">groups {name}'s cards in the Inbox</span></span>
            <input className="input" list="profile-projects" value={d.project ?? ""} placeholder={inherited === NO_PROJECT ? "e.g. Redwood" : inherited} onChange={(ev) => set("project", ev.target.value)} />
            <datalist id="profile-projects">{projectNames.map((p) => <option key={p} value={p} />)}</datalist>
            <span className="field-help">{d.project?.trim() ? `${name}'s cards come under ${d.project.trim()}.` : inherited === NO_PROJECT ? `Not set: ${name}'s cards come under ${NO_PROJECT}.` : `Not set: ${name}'s cards come under ${inherited}, their manager's project.`}</span>
          </label>
          <label className="field"><span className="field-label">Description</span><textarea className="textarea" rows={2} value={d.description} onChange={(ev) => set("description", ev.target.value)} /></label>
          <label className="field">
            <span className="field-label">Objective <span className="hint">what good looks like</span></span>
            <textarea className="textarea" rows={2} value={d.objective} onChange={(ev) => set("objective", ev.target.value)} />
          </label>
        </Section>
        <Section title={`Tools ${name} can use`} action={<span className="section-note">From your Claude Code skills</span>} className="tab-form">
          <SkillPicker catalog={catalog.data} keys={d.skills.keys} builtins={d.skills.builtins} onChange={(s) => set("skills", s)} />
        </Section>
        <Section title="Permissions" className="tab-form">
          <ClearancePicker value={d.clearance} onChange={(v) => set("clearance", v)} />
          <div className="field">
            <span className="field-label">Allowed without asking <span className="hint">{d.clearance === "autonomous" ? "not needed while autonomous" : "everything else is blocked"}</span></span>
            <div className="rules">
              {d.allowRules.length === 0 ? <span className="muted" style={{ fontSize: "var(--t-sm)" }}>Nothing extra yet. When something is blocked, you can allow it from the Inbox.</span> : null}
              {d.allowRules.map((r) => (
                <span key={r} className="rule mono">
                  {r}
                  <button type="button" aria-label={`Remove ${r}`} onClick={() => set("allowRules", d.allowRules.filter((x) => x !== r))}><Icon name="close" size={11} /></button>
                </span>
              ))}
            </div>
            <form className="row" onSubmit={(ev) => { ev.preventDefault(); const r = rule.trim(); if (r && !d.allowRules.includes(r)) set("allowRules", [...d.allowRules, r]); setRule(""); }}>
              <input className="input mono" value={rule} onChange={(ev) => setRule(ev.target.value)} placeholder="e.g. Bash(git status:*)" aria-label="New allow rule" />
              <button className="btn" type="submit" disabled={!rule.trim()}>Add</button>
            </form>
          </div>
        </Section>
        <div className="stack" style={{ gap: 18, marginTop: 24 }}>
          <AdvancedFields value={{ model: d.model, effort: d.effort, browser: d.browser, autoTidy: d.autoTidy, workspaces: d.workspaces }} onChange={(a) => setD((x) => ({ ...x, ...a }))} />
          <div className="danger">
            <div className="stack grow">
              <span className="danger-title">Let {name} go</span>
              <span className="danger-desc">
                {reports.length ? `${reports.map((r) => firstName(r.name)).join(", ")} will report to ${upTo}. ` : ""}
                Their schedules stop. Their past runs stay in Activity.
              </span>
            </div>
            <ConfirmButton label="Let go" className="btn btn-danger" question={`Let ${name} go?`} confirmLabel="Let go" onConfirm={letGo} />
          </div>
        </div>
      </div>
      {dirty || err ? (
        <div className="savebar enter-rise">
          {err ? <ErrorNote text={err} /> : <span className="muted" style={{ fontSize: "var(--t-sm)" }}>Unsaved changes</span>}
          <span className="grow" />
          <button className="btn btn-ghost" onClick={() => { reset(); setErr(null); }}>Discard</button>
          <button className="btn btn-primary" disabled={busy || !dirty} onClick={() => void save()}>{busy ? "Saving…" : "Save"}</button>
        </div>
      ) : null}
    </div>
  );
}

/** The limits file as the section shows it: a title that opens the file ("# What Juniper owns") is dropped, since the
 *  section's title already names it. Section headings ("## My limits") and the rest stay as written, and a file that is
 *  only a title keeps it. */
function limitsBody(text: string): string {
  const rest = text.replace(/^\s*#[ \t][^\n]*(\n|$)/, "");
  return rest.trim() ? rest : text;
}

/** The employee's limits, across every responsibility: the number they answer for, what they decide alone and what they ask first. A
 *  file in their folder (`what-you-own.md`) that every run reads, recorded so Undo works. */
function Limits({ e, name }: { e: EmployeeView; name: string }) {
  const q = useQuery(
    () => call("read_skill_file", { employeeId: e.id, skill: "@own", file: "what-you-own.md" }).catch((x: unknown) => {
      if (typeof x === "object" && x !== null && "code" in x && x.code === "notFound") return null;
      throw x;
    }),
    [e.id],
    ["run:updated"],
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
      const rev = await call("save_skill_file", { employeeId: e.id, skill: "@own", file: "what-you-own.md", base, text });
      if (rev) q.set(rev.after ?? null);
      else q.reload();
      setText(null);
      toast(rev ? "Saved. You can undo it under Changes in the Skills tab." : "No changes to save.", rev ? "ok" : "neutral");
    } catch (x) {
      setErr(errorMessage(x));
      q.reload();
    } finally {
      setBusy(false);
    }
  };

  const edit = text === null && q.data !== undefined ? <button className="btn btn-sm" onClick={() => { setText(q.data ?? ""); setBase(q.data ?? null); setErr(null); }}><Icon name="edit" size={12} /> Edit</button> : null;
  return (
    <Section title={`${name}'s limits`} action={edit}>
      <span className="field-help">The number {name} answers for, what they decide alone and what they ask you first, across every responsibility. Only a conversation with you changes it.</span>
      {q.error ? <ErrorNote text={q.error} onRetry={q.reload} /> : null}
      {q.data === undefined && !q.error ? <Skeleton h={72} r={12} /> : null}
      {text !== null ? (
        <>
          <textarea className="textarea mono" rows={8} value={text} onChange={(ev) => setText(ev.target.value)} spellCheck={false} autoFocus
            onKeyDown={(ev) => { if ((ev.ctrlKey || ev.metaKey) && ev.key === "s") { ev.preventDefault(); void save(); } }} />
          <div className="row" style={{ gap: 8 }}>
            {err ? <ErrorNote text={err} /> : null}
            <span className="grow" />
            <button className="btn btn-ghost" onClick={() => setText(null)}>Cancel</button>
            <button className="btn btn-primary" disabled={busy} onClick={() => void save()}>{busy ? "Saving…" : "Save"}</button>
          </div>
        </>
      ) : q.data?.trim() ? (
        <div className="fileview-doc"><Markdown text={limitsBody(q.data)} /></div>
      ) : q.data !== undefined ? (
        <span className="muted" style={{ fontSize: "var(--t-sm)" }}>Not set yet. {name} proposes it in their first weekly review.</span>
      ) : null}
    </Section>
  );
}
