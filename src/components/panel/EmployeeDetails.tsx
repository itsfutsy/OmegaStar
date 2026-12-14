import { useRef, useState } from "react";
import { call, errorMessage } from "../../api/client";
import type { EmployeeDraft, EmployeeView } from "../../api/types";
import { capitalize, firstName } from "../../lib/format";
import { refreshOrg, useDraft, useOrg } from "../../lib/hooks";
import { up } from "../../lib/org";
import { NO_PROJECT, projectOf } from "../../lib/projects";
import { toast } from "../../lib/toasts";
import { SummaryGroup } from "../../screens/settings/frame";
import { AdvancedBody, ClearancePicker, EmployeeManagerSelect } from "../EmployeeFields";
import { Icon } from "../Icon";
import { ImageField } from "../ImageField";
import { ConfirmButton, ErrorNote, Section } from "../ui";
import { ownsBody } from "./Owns";

type Group = "permissions" | "advanced" | "leave";

/** Keep live work, presence and reports out of the draft. Their updates should never mark a profile dirty. */
function details(e: EmployeeView): EmployeeDraft {
  const { name, title, description, objective, managerId, skills, clearance, allowRules, model, effort, browser, autoTidy, workspaces, hue, image, project } = e;
  return { name, title, description, objective, managerId, skills, clearance, allowRules, model, effort, browser, autoTidy, workspaces, hue, image, project };
}

export function EmployeeDetails({ e, manager, page, onDone, onGone }: {
  e: EmployeeView; manager: string; page: string | null; onDone: () => void; onGone: () => void;
}) {
  const { snap } = useOrg();
  const editor = useRef<HTMLDivElement>(null);
  const name = firstName(e.name);
  // Freeze both baselines together. A concurrent conversation can change either while you're typing.
  const [before] = useState(() => details(e));
  const [base] = useState(page);
  const body = ownsBody(base ?? "");
  const [text, setText] = useState(body);
  const { draft: d, setDraft: setD, set, dirty } = useDraft(before);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [rule, setRule] = useState("");
  const [open, setOpen] = useState<Group | null>(null);
  const toggle = (g: Group) => setOpen((o) => (o === g ? null : g));
  const changed = dirty || text !== body;
  const save = async () => {
    if (busy || !changed) return;
    setBusy(true);
    setErr(null);
    try {
      const originalHeading = base?.slice(0, base.length - body.length) ?? "";
      const rename = !!originalHeading && before.name !== d.name.trim();
      const heading = !base || rename ? `# What ${d.name.trim().replace(/\s+/g, " ")} owns\n\n` : originalHeading;
      const owns = text === body && !rename ? null : { base, text: text.trim() ? heading + text : "" };
      await call("update_employee", { employeeId: e.id, before, draft: d, owns });
      refreshOrg();
      toast("Details saved", "ok");
      if (editor.current) onDone();
    } catch (x) {
      setErr(errorMessage(x));
      setBusy(false);
    }
  };
  const letGo = async () => {
    try {
      await call("let_go", { employeeId: e.id });
      refreshOrg();
      toast(`${name} has left the company`, "ok");
      if (editor.current) onGone();
    } catch (x) {
      toast(errorMessage(x), "err");
    }
  };

  const employees = snap?.employees ?? [];
  const reports = snap ? [...snap.employees, ...snap.people].filter((m) => up(snap, m.id) === e.id) : [];
  const inherited = d.managerId ? projectOf(d.managerId, employees) : NO_PROJECT;
  const projectNames = [...new Set(employees.flatMap((x) => (x.project ? [x.project] : [])))].sort();
  const rulesLine = d.clearance === "autonomous" ? "Autonomous · can run commands without asking" : capitalize(d.clearance);
  const advancedLine = [d.model ?? "Default model", d.effort && `${d.effort} effort`, !d.browser && "Browser off", !d.autoTidy && "Tidying off"].filter(Boolean).join(" · ");

  return (
    <div className="fileview" ref={editor} onKeyDown={(ev) => {
      if ((ev.ctrlKey || ev.metaKey) && ev.key === "s") { ev.preventDefault(); void save(); }
    }}>
      <div className="tab-scroll" inert={busy}>
        <Section title="Edit details" className="tab-form">
          <div className="form-2">
            <label className="field"><span className="field-label">Name</span><input className="input" value={d.name} onChange={(ev) => set("name", ev.target.value)} /></label>
            <label className="field"><span className="field-label">Title</span><input className="input" value={d.title} onChange={(ev) => set("title", ev.target.value)} /></label>
          </div>
          <label className="field">
            <span className="field-label">Description <span className="hint">one line for colleagues</span></span>
            <textarea className="textarea" rows={2} value={d.description} onChange={(ev) => set("description", ev.target.value)} />
          </label>
          <label className="field">
            <span className="field-label">Responsibilities</span>
            <textarea className="textarea owns-editor" rows={6} value={text} onChange={(ev) => setText(ev.target.value)}
              placeholder="What should they look after? What can they decide alone, and when should they ask you?" />
            <span className="field-help">{name} reads this before each task. You can review and undo changes in History.</span>
          </label>
          <div className="form-2">
            <label className="field">
              <span className="field-label">Reports to</span>
              {snap ? <EmployeeManagerSelect value={d.managerId} onChange={(v) => set("managerId", v)} snap={snap} selfId={e.id} /> : null}
            </label>
            <label className="field">
              <span className="field-label">Project <span className="hint">for Inbox grouping</span></span>
              <input className="input" list="profile-projects" value={d.project ?? ""} placeholder={inherited} onChange={(ev) => set("project", ev.target.value)} />
              <datalist id="profile-projects">{projectNames.map((p) => <option key={p} value={p} />)}</datalist>
            </label>
          </div>
          <ImageField name={d.name} hue={d.hue} image={d.image} onChange={(v) => set("image", v)} />
        </Section>
        <div className="emp-part">
          <SummaryGroup title="Permissions" summary={rulesLine} open={open === "permissions"} onToggle={() => toggle("permissions")}>
            <div className="emp-set">
              <ClearancePicker value={d.clearance} onChange={(v) => set("clearance", v)} />
              {d.workspaces.length || d.skills.keys.length ? (
                <div className="field">
                  <span className="field-label">Access granted earlier</span>
                  <div className="rules">
                    {d.workspaces.map((path) => <span key={path} className="rule mono">{path}
                      <button type="button" aria-label={`Revoke access to ${path}`} onClick={() => set("workspaces", d.workspaces.filter((x) => x !== path))}><Icon name="close" size={11} /></button>
                    </span>)}
                    {d.skills.keys.map((key) => <span key={key} className="rule mono">{key}
                      <button type="button" aria-label={`Revoke access to ${key}`} onClick={() => set("skills", { ...d.skills, keys: d.skills.keys.filter((x) => x !== key) })}><Icon name="close" size={11} /></button>
                    </span>)}
                  </div>
                </div>
              ) : null}
              <div className="field">
                <span className="field-label">Allowed without asking <span className="hint">{d.clearance === "autonomous" ? "not needed while autonomous" : "extra permissions"}</span></span>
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
            </div>
          </SummaryGroup>
          <SummaryGroup title="Advanced" summary={advancedLine} open={open === "advanced"} onToggle={() => toggle("advanced")}>
            <div className="emp-set">
              {open === "advanced" ? <AdvancedBody value={{ model: d.model, effort: d.effort, browser: d.browser, autoTidy: d.autoTidy }} onChange={(a) => setD((x) => ({ ...x, ...a }))} /> : null}
            </div>
          </SummaryGroup>
          <SummaryGroup title={`Let ${name} go`} summary="Their schedules stop. Their conversations stay in the Archive." open={open === "leave"} onToggle={() => toggle("leave")}>
            <div className="emp-set">
              <div className="danger">
                <div className="stack grow">
                  <span className="danger-title">Let {name} go</span>
                  <span className="danger-desc">
                    {reports.length ? `${reports.map((r) => firstName(r.name)).join(", ")} will report to ${manager}. ` : ""}
                    Their schedules stop. Their conversations stay in the Archive.
                  </span>
                </div>
                <ConfirmButton label="Let go" className="btn btn-danger" question={`Let ${name} go?`} confirmLabel="Let go" onConfirm={letGo} />
              </div>
            </div>
          </SummaryGroup>
        </div>
      </div>
      <div className="savebar">
        {err ? <ErrorNote text={err} /> : changed ? <span className="field-help">Unsaved changes</span> : null}
        <span className="grow" />
        <button className="btn btn-ghost" disabled={busy} onClick={onDone}>Cancel</button>
        <button className="btn btn-primary" disabled={busy || !changed} onClick={() => void save()}>{busy ? "Saving…" : "Save"}</button>
      </div>
    </div>
  );
}
