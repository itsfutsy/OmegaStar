import { useRef, useState, type ReactNode } from "react";
import { call, errorMessage } from "../../api/client";
import type { Clearance, EmployeeDraft, EmployeeView } from "../../api/types";
import { firstName } from "../../lib/format";
import { HARNESS_NAME, harnessFor, modelChoices } from "../../lib/harness";
import { refreshOrg, useModels, useOfficeHarness, useOrg } from "../../lib/hooks";
import { employeeManagerOptions, up } from "../../lib/org";
import { NO_PROJECT, projectOf } from "../../lib/projects";
import { toast } from "../../lib/toasts";
import { BROWSER_HELP, EFFORTS } from "../EmployeeFields";
import { Icon } from "../Icon";
import { Avatar, ConfirmButton, Switch } from "../ui";
import { PickMenu, type PickOption } from "./PickMenu";

type Save = (patch: Partial<EmployeeDraft>, said: string) => Promise<boolean>;

const FREEDOM: (PickOption<Clearance> & { note: string })[] = [
  { value: "supervised", label: "Supervised", icon: "shield", note: "Asks you in the Inbox before anything blocked." },
  { value: "autonomous", label: "Autonomous", icon: "bolt", note: "Runs commands across your computer without asking, including ones that delete files or spend money." },
];

/** How an employee is set up, one setting to a row. Each saves as it is picked. */
export function ProfileSettings({ e, save, onGone }: { e: EmployeeView; save: Save; onGone: () => void }) {
  const harness = harnessFor(e, useOfficeHarness());
  const name = firstName(e.name);
  const freedom = FREEDOM.find((f) => f.value === e.clearance);
  return (
    <div className="pf-sets">
      <ReportsTo e={e} save={save} />
      <Project e={e} save={save} />
      <Setting label="Freedom" note={freedom?.note}>
        <PickMenu label="Freedom" value={e.clearance} options={FREEDOM} width={320} onPick={(clearance) => void save({ clearance }, `${name} is ${clearance} now`)} />
      </Setting>
      {e.clearance === "supervised" ? <Allowed e={e} save={save} /> : null}
      <Granted e={e} save={save} />
      <Model e={e} save={save} />
      <Setting label="Effort" note="More effort thinks longer and uses more of your limits.">
        <div className="seg" role="group" aria-label="Effort">
          {EFFORTS.map((x) => (
            <button key={x.label} type="button" aria-pressed={e.effort === x.value} onClick={() => { if (x.value !== e.effort) void save({ effort: x.value }, `Effort is ${x.label.toLowerCase()} now`); }}>{x.label}</button>
          ))}
        </div>
      </Setting>
      <Setting label="Your browser" note={BROWSER_HELP[harness]}>
        <Switch checked={e.browser} label="Your browser" onChange={(browser) => void save({ browser }, `Browser ${browser ? "on" : "off"}`)} />
      </Setting>
      <Setting label="Tidies up alone" note="Cleans up skills and follows up on loose ends. You approve bigger changes.">
        <Switch checked={e.autoTidy} label="Tidies up alone" onChange={(autoTidy) => void save({ autoTidy }, `Tidying ${autoTidy ? "on" : "off"}`)} />
      </Setting>
      <LetGo e={e} onGone={onGone} />
    </div>
  );
}

/** One setting: what it is, a line on what it does, and its value. `wide` puts a longer value under its name. */
function Setting({ label, note, wide = false, children }: { label: string; note?: string; wide?: boolean; children: ReactNode }) {
  return (
    <div className={`pf-set ${wide ? "pf-set-wide" : ""}`}>
      <div className="pf-set-what"><b>{label}</b>{note ? <span>{note}</span> : null}</div>
      <div className="pf-set-value">{children}</div>
    </div>
  );
}

function ReportsTo({ e, save }: { e: EmployeeView; save: Save }) {
  const { snap } = useOrg();
  if (!snap) return null;
  const options = employeeManagerOptions(snap, e.id).flatMap((id): PickOption<string | null>[] => {
    if (id === null) return [{ value: null, label: "You", note: snap.company.title, face: <Avatar name={snap.company.ceoName} hue={220} image={snap.company.image} size={22} you /> }];
    const m = snap.employees.find((x) => x.id === id) ?? snap.people.find((x) => x.id === id);
    return m ? [{ value: id, label: m.name, note: m.title, face: <Avatar name={m.name} hue={m.hue} image={m.image} size={22} /> }] : [];
  });
  return (
    <Setting label="Reports to">
      <PickMenu
        label="Reports to" value={e.managerId} options={options}
        onPick={(managerId) => void save({ managerId }, `${firstName(e.name)} reports to ${managerId === null ? "you" : options.find((o) => o.value === managerId)?.label} now`)}
      />
    </Setting>
  );
}

/** The project their cards come under in the Inbox: their own, else their manager's. */
function Project({ e, save }: { e: EmployeeView; save: Save }) {
  const employees = useOrg().snap?.employees ?? [];
  const inherited = e.managerId ? projectOf(e.managerId, employees) : NO_PROJECT;
  const names = [...new Set(employees.flatMap((x) => (x.project ? [x.project] : [])))].sort();
  const pick = (project: string | null) => { if (project !== e.project) void save({ project }, project ? `${firstName(e.name)} is on ${project} now` : "Project cleared"); };
  return (
    <Setting label="Project" note="Groups their cards in your Inbox.">
      <PickMenu<string | null>
        label="Project" value={e.project || null} onPick={pick}
        options={[{ value: null, label: inherited, note: inherited === NO_PROJECT ? undefined : "Same as their manager" }, ...names.map((n) => ({ value: n, label: n }))]}
        typed={{ label: "A new project", placeholder: "New project", onPick: pick }}
      />
    </Setting>
  );
}

/** What a supervised employee may do without asking, beyond the usual. */
function Allowed({ e, save }: { e: EmployeeView; save: Save }) {
  const [rule, setRule] = useState("");
  const add = async () => {
    const r = rule.trim();
    if (e.allowRules.includes(r) || await save({ allowRules: [...e.allowRules, r] }, "Permission added")) setRule("");
  };
  return (
    <Setting label="Allowed without asking" note={e.allowRules.length ? undefined : "Nothing extra yet. When something is blocked, you can allow it from the Inbox."} wide>
      <Chips items={e.allowRules} verb="Remove" onRemove={(r) => void save({ allowRules: e.allowRules.filter((x) => x !== r) }, "Permission removed")} />
      <form className="pf-allow" onSubmit={(ev) => { ev.preventDefault(); if (rule.trim()) void add(); }}>
        <input className="input mono" value={rule} onChange={(ev) => setRule(ev.target.value)} placeholder="Bash(git status:*)" aria-label="Allow something else" spellCheck={false} />
        <button className="btn" disabled={!rule.trim()}>Allow</button>
      </form>
    </Setting>
  );
}

/** Folders and keys earlier versions of OmegaStar gave them. Nothing grants these now, so there is only taking away. */
function Granted({ e, save }: { e: EmployeeView; save: Save }) {
  if (!e.workspaces.length && !e.skills.keys.length) return null;
  return (
    <Setting label="Access granted earlier" wide>
      <Chips items={e.workspaces} verb="Revoke access to" onRemove={(path) => void save({ workspaces: e.workspaces.filter((x) => x !== path) }, "Access revoked")} />
      <Chips items={e.skills.keys} verb="Revoke access to" onRemove={(key) => void save({ skills: { ...e.skills, keys: e.skills.keys.filter((x) => x !== key) } }, "Access revoked")} />
    </Setting>
  );
}

function Chips({ items, verb, onRemove }: { items: string[]; verb: string; onRemove: (item: string) => void }) {
  if (!items.length) return null;
  return (
    <div className="rules">
      {items.map((x) => <span key={x} className="rule mono">{x}<button type="button" aria-label={`${verb} ${x}`} onClick={() => onRemove(x)}><Icon name="close" size={11} /></button></span>)}
    </div>
  );
}

/** What they run on: the office's default, or a harness and model of their own. */
function Model({ e, save }: { e: EmployeeView; save: Save }) {
  const office = useOfficeHarness();
  const claude = useModels("claude"), codex = useModels("codex");
  const { choices, now } = modelChoices(e, office, { claude: claude.models, codex: codex.models });
  const harness = harnessFor(e, office);
  const failed = { claude, codex }[harness].failed;
  const runOn = (runsOn: Pick<EmployeeDraft, "harness" | "model">, label: string) => void save(runsOn, `${firstName(e.name)} runs on ${label} now`);
  return (
    <Setting label="Model">
      <PickMenu
        label="Model" value={now} options={choices.map(({ id, ...rest }) => ({ value: id, ...rest }))}
        onPick={(id) => { const c = choices.find((x) => x.id === id); if (c) runOn(c.runsOn, c.id ? c.label : "the office default"); }}
        note={failed ? `Couldn't get the model list from ${HARNESS_NAME[harness]}. Type a model ID instead.` : "Work already started keeps its model."}
        typed={{ label: `Another ${HARNESS_NAME[harness]} model ID`, placeholder: harness === "claude" ? "claude-opus-4-1" : "gpt-5-codex", mono: true, onPick: (model) => runOn({ harness: e.harness, model }, model) }}
      />
    </Setting>
  );
}

function LetGo({ e, onGone }: { e: EmployeeView; onGone: () => void }) {
  const { snap } = useOrg();
  const here = useRef<HTMLSpanElement>(null);
  const name = firstName(e.name);
  const all = snap ? [...snap.employees, ...snap.people] : [];
  const reports = snap ? all.filter((m) => up(snap, m.id) === e.id).map((m) => firstName(m.name)) : [];
  const manager = e.managerId ? all.find((m) => m.id === e.managerId)?.name ?? "their manager" : "you";
  const go = async () => {
    try {
      await call("let_go", { employeeId: e.id });
      refreshOrg();
      toast(`${name} has left the company`, "ok");
      if (here.current) onGone(); // Unless you opened someone else while it saved.
    } catch (x) {
      toast(errorMessage(x), "err");
    }
  };
  return (
    <Setting label={`Let ${name} go`} note={`${reports.length ? `${reports.join(", ")} will report to ${manager}. ` : ""}Their schedules stop. Their conversations stay in the Archive.`}>
      <span ref={here}><ConfirmButton label="Let go" className="btn btn-danger" size="btn-sm" question={`Let ${name} go?`} confirmLabel="Let go" onConfirm={go} /></span>
    </Setting>
  );
}
