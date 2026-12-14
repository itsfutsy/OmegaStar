import { useEffect, useMemo, useRef, useState } from "react";
import { call, errorMessage } from "../../api/client";
import type { Employee, EmployeeView, Run, ScheduleDraft } from "../../api/types";
import { SummaryGroup } from "../../screens/settings/frame";
import { firstName } from "../../lib/format";
import { refreshOrg, useCatalog, useDraft, useOrg, useQuery } from "../../lib/hooks";
import { up } from "../../lib/org";
import { NO_PROJECT, projectOf } from "../../lib/projects";
import { openRun, type PanelTab } from "../../lib/router";
import { toast } from "../../lib/toasts";
import { workTitle } from "../../lib/workTitle";
import { AdvancedBody, ClearancePicker, EmployeeManagerSelect } from "../EmployeeFields";
import { Icon } from "../Icon";
import { ImageField } from "../ImageField";
import { SkillPicker } from "../SkillPicker";
import { ConfirmButton, ErrorNote } from "../ui";
import { Checks } from "./Checks";
import { Owns, OWN } from "./Owns";
import { Schedules } from "./Schedules";
import { SkillsList } from "./SkillsList";

function toEmployee(v: EmployeeView): Employee {
  const { presence: _p, live: _a, nextFire: _n, lastRun: _l, ...e } = v;
  return e;
}

type Group = "details" | "claude" | "permissions" | "advanced" | "leave";

/**
 * Everything about an employee on one page, in the order you need it: a run that needs a look, their schedules (each
 * with how it last went and its past runs), what they own, and what they know. What you set once and rarely touch (their
 * details, the Claude Code skills they may use, permissions, the model, letting them go) is folded shut below, one line
 * each saying what it is set to. `part` says where to land: their skills, or their details opened.
 */
export function EmployeePage({ e, part, focus, onEditSchedule, onOpenFile, onGone }: {
  e: EmployeeView; part: PanelTab | null; focus: string | null;
  onEditSchedule: (d: ScheduleDraft) => void; onOpenFile: (skill: string, file: string) => void; onGone: () => void;
}) {
  const { snap } = useOrg();
  const catalog = useCatalog();
  const name = firstName(e.name);
  const runs = useQuery(() => call("runs", { employeeId: e.id, limit: 300 }), [e.id], ["run:updated"]);
  const skills = useQuery(() => call("employee_skills", { employeeId: e.id }), [e.id], ["org:changed", "run:updated"]);
  const staged = useQuery(() => call("staged_imports", { employeeId: e.id }), [e.id], ["org:changed", "run:updated"]);
  // The run that needs a look, said once, at the top.
  const failed = e.presence === "attention" && e.lastRun ? e.lastRun : null;

  const base = useMemo(() => toEmployee(e), [e]);
  const { draft: d, setDraft: setD, set, dirty, reset } = useDraft(base);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [rule, setRule] = useState("");
  const [open, setOpen] = useState<Group | null>(part === "profile" ? "details" : null);
  const toggle = (g: Group) => setOpen((o) => (o === g ? null : g));

  // Land on the part the link named: their skills, or their details. Anything else starts at the top.
  const skillsAt = useRef<HTMLDivElement>(null);
  const settingsAt = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const at = part === "skills" ? skillsAt.current : part === "profile" ? settingsAt.current : null;
    at?.scrollIntoView({ block: "start" });
  }, [part]);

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

  const employees = snap?.employees ?? [];
  const reports = snap ? [...snap.employees, ...snap.people].filter((m) => up(snap, m.id) === e.id) : [];
  const managerName = e.managerId
    ? employees.find((x) => x.id === e.managerId)?.name ?? snap?.people.find((x) => x.id === e.managerId)?.name ?? "their manager"
    : "you";
  // Blank, their cards come under their manager's project (worked out from the saved org, as the Inbox does).
  const inherited = d.managerId ? projectOf(d.managerId, employees) : NO_PROJECT;
  const projectNames = [...new Set(employees.flatMap((x) => (x.project ? [x.project] : [])))].sort();
  const granted = d.skills.keys.map((k) => catalog.data?.find((c) => c.id === k)?.name ?? k.split(":").pop() ?? k);
  const grantedLine = [granted.length ? (granted.length <= 3 ? granted.join(", ") : `${granted.slice(0, 2).join(", ")} and ${granted.length - 2} more`) : null, d.skills.builtins ? "Claude Code's built-ins" : null].filter(Boolean).join(" · ");
  const rulesLine = d.clearance === "autonomous" ? "Autonomous: runs anything without asking" : `Supervised${d.allowRules.length ? ` · ${d.allowRules.length} allowed without asking` : ""}`;
  const advancedLine = [d.model ?? "Default model", d.effort ? `${d.effort} effort` : null, d.browser ? "browser control" : null, d.autoTidy ? "tidies on their own" : "tidying off"].filter(Boolean).join(" · ");

  return (
    <div className="fileview">
      <div className="tab-scroll">
        {failed ? <NeedsALook e={e} run={failed} /> : null}
        <Schedules e={e} runs={runs.data} focus={focus} onEdit={onEditSchedule} />
        <Checks e={e} />
        <Owns e={e} onHistory={() => onOpenFile(OWN.skill, OWN.file)} />
        <div ref={skillsAt} className="emp-anchor" />
        <SkillsList e={e} skills={skills.data} error={skills.error} onRetry={skills.reload} runs={runs.data ?? []} staged={staged.data ?? []} onOpenFile={onOpenFile} />
        <div ref={settingsAt} className="emp-anchor" />
        <div className="emp-groups">
          <SummaryGroup title="Details" summary={`${d.title} · reports to ${managerName}`} open={open === "details"} onToggle={() => toggle("details")}>
            <div className="emp-set">
              <ImageField name={d.name} hue={d.hue} image={d.image} onChange={(v) => set("image", v)} />
              <div className="form-2">
                <label className="field"><span className="field-label">Name</span><input className="input" value={d.name} onChange={(ev) => set("name", ev.target.value)} /></label>
                <label className="field"><span className="field-label">Title</span><input className="input" value={d.title} onChange={(ev) => set("title", ev.target.value)} /></label>
              </div>
              <label className="field">
                <span className="field-label">Description <span className="hint">one line, as colleagues see them</span></span>
                <textarea className="textarea" rows={2} value={d.description} onChange={(ev) => set("description", ev.target.value)} />
              </label>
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
            </div>
          </SummaryGroup>
          <SummaryGroup title="Claude Code skills" summary={grantedLine || `None: ${name} works only from their own skills`} open={open === "claude"} onToggle={() => toggle("claude")}>
            <div className="emp-set">
              <span className="field-help">Skills of yours in Claude Code that {name} may also use, as they are. To make one {name}'s own, so it improves as they learn, import it under Skills.</span>
              <SkillPicker catalog={catalog.data} keys={d.skills.keys} builtins={d.skills.builtins} onChange={(s) => set("skills", s)} />
            </div>
          </SummaryGroup>
          <SummaryGroup title="Permissions" summary={rulesLine} open={open === "permissions"} onToggle={() => toggle("permissions")}>
            <div className="emp-set">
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
            </div>
          </SummaryGroup>
          <SummaryGroup title="Advanced" summary={advancedLine} open={open === "advanced"} onToggle={() => toggle("advanced")}>
            <div className="emp-set">
              <AdvancedBody value={{ model: d.model, effort: d.effort, browser: d.browser, autoTidy: d.autoTidy, workspaces: d.workspaces }} onChange={(a) => setD((x) => ({ ...x, ...a }))} />
            </div>
          </SummaryGroup>
          <SummaryGroup title={`Let ${name} go`} summary="Their schedules stop. Their conversations stay in the Archive." open={open === "leave"} onToggle={() => toggle("leave")}>
            <div className="emp-set">
              <div className="danger">
                <div className="stack grow">
                  <span className="danger-title">Let {name} go</span>
                  <span className="danger-desc">
                    {reports.length ? `${reports.map((r) => firstName(r.name)).join(", ")} will report to ${managerName}. ` : ""}
                    Their schedules stop. Their conversations stay in the Archive.
                  </span>
                </div>
                <ConfirmButton label="Let go" className="btn btn-danger" question={`Let ${name} go?`} confirmLabel="Let go" onConfirm={letGo} />
              </div>
            </div>
          </SummaryGroup>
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

/** The run that failed, was interrupted or is blocked: what it was, what went wrong, and one way to act. */
function NeedsALook({ e, run }: { e: EmployeeView; run: Run }) {
  const { snap } = useOrg();
  const what = workTitle(run, snap?.employees ?? [], snap?.people ?? []);
  const blocked = run.denials.length > 0;
  const title = blocked ? `${what} is blocked` : run.state === "lost" ? `${what} was interrupted` : `${what} failed`;
  const text = blocked
    ? `${firstName(e.name)} needs your OK to use ${run.denials.map((d) => d.tool).filter((t, i, a) => a.indexOf(t) === i).join(", ")}. Allow it in the conversation, and it retries.`
    : run.error ?? "It stopped before it finished.";
  return (
    <section className="psec needs-look">
      <div className="error-note error-note-block" role="alert">
        <Icon name="alert" size={15} />
        <div className="grow">
          <div className="error-note-title">{title}</div>
          <div className="error-note-text">{text}</div>
        </div>
        <button className="btn btn-sm" onClick={() => openRun(run.id)}>Open conversation</button>
      </div>
    </section>
  );
}
