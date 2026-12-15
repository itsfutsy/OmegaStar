import { useState } from "react";
import type { Clearance, Company, Effort, EmployeeDraft, Harness, ModelOption, OrgSnapshot, PersonManager, PersonView } from "../api/types";
import { CLAUDE_ALIASES, HARNESSES, HARNESS_NAME, harnessFor } from "../lib/harness";
import { useModels, useOfficeHarness } from "../lib/hooks";
import { aboveYou, employeeManagerOptions, personManagerOptions } from "../lib/org";
import { Icon } from "./Icon";
import { Switch } from "./ui";

/** "Name (you, CIO)": how you appear in every "Reports to" picker. */
const youLabel = (c: Company) => `${c.ceoName} (you, ${c.title})`;

type Groups = { below: { id: string; label: string }[]; above: { id: string; label: string }[]; employees: { id: string; label: string }[] };

function groupsOf(snap: OrgSnapshot, ids: Set<string>): Groups {
  const above = aboveYou(snap);
  const person = (p: PersonView) => ({ id: p.id, label: `${p.name}${p.title ? ` · ${p.title}` : ""}` });
  return {
    employees: snap.employees.filter((e) => ids.has(e.id)).map((e) => ({ id: e.id, label: `${e.name} · ${e.title}` })),
    below: snap.people.filter((p) => ids.has(p.id) && !above.has(p.id)).map(person),
    above: snap.people.filter((p) => ids.has(p.id) && above.has(p.id)).map(person),
  };
}

function MemberOptions({ g }: { g: Groups }) {
  return (
    <>
      {g.employees.length ? <optgroup label="Employees">{g.employees.map((o) => <option key={o.id} value={o.id}>{o.label}</option>)}</optgroup> : null}
      {g.below.length ? <optgroup label="People">{g.below.map((o) => <option key={o.id} value={o.id}>{o.label}</option>)}</optgroup> : null}
      {g.above.length ? <optgroup label="Above you">{g.above.map((o) => <option key={o.id} value={o.id}>{o.label}</option>)}</optgroup> : null}
    </>
  );
}

/** An employee's manager: you or anyone below you. Never someone above you (see lib/org). */
export function EmployeeManagerSelect({ value, onChange, snap, selfId }: {
  value: string | null; onChange: (v: string | null) => void; snap: OrgSnapshot; selfId: string | null;
}) {
  const allowed = employeeManagerOptions(snap, selfId);
  const ids = new Set(allowed.filter((m): m is string => m !== null));
  return (
    <select className="select" value={value ?? ""} onChange={(e) => onChange(e.target.value || null)}>
      <option value="">{youLabel(snap.company)}</option>
      <MemberOptions g={groupsOf(snap, ids)} />
    </select>
  );
}

const TOP_VALUE = "__top__";
const encodeManager = (m: PersonManager) => (m.type === "you" ? "" : m.type === "top" ? TOP_VALUE : m.id);
const decodeManager = (v: string): PersonManager => (v === "" ? { type: "you" } : v === TOP_VALUE ? { type: "top" } : { type: "member", id: v });

/** A person's manager: you, a member, or (only for the top of your line) nobody. */
export function PersonManagerSelect({ value, onChange, snap, selfId }: {
  value: PersonManager; onChange: (v: PersonManager) => void; snap: OrgSnapshot; selfId: string | null;
}) {
  const allowed = personManagerOptions(snap, selfId);
  const ids = new Set(allowed.flatMap((m) => (m.type === "member" ? [m.id] : [])));
  return (
    <select className="select" value={encodeManager(value)} onChange={(e) => onChange(decodeManager(e.target.value))}>
      {allowed.some((m) => m.type === "you") ? <option value="">{youLabel(snap.company)}</option> : null}
      {allowed.some((m) => m.type === "top") ? <option value={TOP_VALUE}>Nobody, top of the company</option> : null}
      <MemberOptions g={groupsOf(snap, ids)} />
    </select>
  );
}

export function ClearancePicker({ value, onChange }: { value: Clearance; onChange: (v: Clearance) => void }) {
  return (
    <div className="clearance" role="radiogroup" aria-label="Clearance">
      <button type="button" role="radio" aria-checked={value === "supervised"} className="clearance-opt" onClick={() => onChange("supervised")}>
        <span className="clearance-icon"><Icon name="shield" size={15} /></span>
        <span className="stack">
          <span className="clearance-title">Supervised <span className="pill pill-outline" style={{ height: 18, fontSize: 11 }}>Recommended</span></span>
          <span className="clearance-desc">Manages routines and skills independently. You review blocked actions in the Inbox.</span>
        </span>
      </button>
      <button type="button" role="radio" aria-checked={value === "autonomous"} className="clearance-opt" onClick={() => onChange("autonomous")}>
        <span className="clearance-icon"><Icon name="bolt" size={15} /></span>
        <span className="stack">
          <span className="clearance-title">Autonomous</span>
          <span className="clearance-desc">Can run commands across your computer without asking.</span>
          {value === "autonomous" ? (
            <span className="clearance-warn"><Icon name="alert" size={12} /> This includes commands that can delete files or spend money.</span>
          ) : null}
        </span>
      </button>
    </div>
  );
}

const MODEL_DEFAULT = "";
const MODEL_OTHER = "__other__";
const HARNESS_OFFICE = "";
const EFFORTS: { value: Effort | null; label: string }[] = [
  { value: null, label: "Default" }, { value: "low", label: "Low" }, { value: "medium", label: "Medium" },
  { value: "high", label: "High" }, { value: "xhigh", label: "Extra" }, { value: "max", label: "Max" },
];

type Advanced = Pick<EmployeeDraft, "harness" | "model" | "effort" | "browser" | "autoTidy">;

/** Claude Code's models by family ("Opus 5.5" is an Opus), families and models in the order it lists them. */
function byFamily(models: ModelOption[]): [string, ModelOption[]][] {
  const families = new Map<string, ModelOption[]>();
  for (const m of models) {
    const family = m.name.split(" ")[0];
    families.set(family, [...(families.get(family) ?? []), m]);
  }
  return [...families];
}

/** The model an employee runs on: one from their harness's own list, saved as its exact ID, which goes to the harness
 *  as it is. Claude Code's list is grouped by family; Codex's is one list, in its order. */
function ModelField({ harness, value, onChange }: { harness: Harness; value: string | null; onChange: (model: string | null) => void }) {
  const { models, failed } = useModels(harness);
  const name = HARNESS_NAME[harness];
  const alias = harness === "claude" ? CLAUDE_ALIASES.find((a) => a.value === value) : undefined;
  // "Other" stays chosen while its ID is being typed, even if that text happens to match a listed model.
  const [typing, setTyping] = useState(false);
  const unlisted = value !== null && !alias && !models?.some((m) => m.id === value);
  // A saved model the list lacks is an "Other" one. Until the list is in, it is shown as its ID alone.
  const other = typing || (unlisted && (models !== undefined || failed));
  const options = (list: ModelOption[]) => list.map((m) => <option key={m.id} value={m.id}>{m.name}</option>);
  return (
    <label className="field">
      <span className="field-label">Model</span>
      <select
        className="select" value={other ? MODEL_OTHER : value ?? MODEL_DEFAULT}
        onChange={(e) => {
          const v = e.target.value;
          setTyping(v === MODEL_OTHER);
          // "Other" starts from an empty ID rather than the model it replaces, which would be typed onto.
          onChange(v === MODEL_DEFAULT || v === MODEL_OTHER ? null : v);
        }}
      >
        <option value={MODEL_DEFAULT}>Default (your {name} setting)</option>
        {harness === "claude"
          ? byFamily(models ?? []).map(([family, list]) => <optgroup key={family} label={family}>{options(list)}</optgroup>)
          : options(models ?? [])}
        {unlisted && !other ? <option value={value}>{value}</option> : null}
        {alias ? <optgroup label="Saved earlier"><option value={alias.value}>{alias.label}</option></optgroup> : null}
        <option value={MODEL_OTHER}>Other model ID…</option>
      </select>
      {other ? (
        <input
          className="input mono" placeholder={harness === "claude" ? "claude-opus-4-1" : "gpt-5-codex"} aria-label="Model ID" value={value ?? ""} spellCheck={false} autoFocus={typing}
          onChange={(e) => {
            setTyping(true);
            onChange(e.target.value.trim() === "" ? null : e.target.value.trim());
          }}
        />
      ) : null}
      {failed ? <span className="field-help">Couldn't get the model list from {name}. Choose "Other model ID…" to type one.</span> : null}
    </label>
  );
}

/** Which harness runs them: the office's default, or one of their own. */
function HarnessField({ value, office, onChange }: { value: Harness | null; office: Harness; onChange: (v: Harness | null) => void }) {
  return (
    <label className="field">
      <span className="field-label">Harness</span>
      <select className="select" value={value ?? HARNESS_OFFICE} onChange={(e) => onChange(HARNESSES.find((h) => h === e.target.value) ?? null)}>
        <option value={HARNESS_OFFICE}>Office default ({HARNESS_NAME[office]})</option>
        {HARNESSES.map((h) => <option key={h} value={h}>{HARNESS_NAME[h]}</option>)}
      </select>
      <span className="field-help">Work already started keeps its harness and model, including after a restart.</span>
    </label>
  );
}

const BROWSER_HELP: Record<Harness, string> = {
  claude: "Uses your signed-in Chrome through the Claude in Chrome extension.",
  codex: "Codex uses the ChatGPT app's Computer Use to drive your Mac's apps, Chrome included (needs the ChatGPT app).",
};

/** The Advanced line's summary: what an employee runs on and what is off. */
export function advancedSummary(a: Advanced, office: Harness): string {
  const harness = HARNESS_NAME[harnessFor(a, office)];
  return [a.harness ? harness : `${harness} (office default)`, a.model ?? "Default model", a.effort && `${a.effort} effort`, !a.browser && "Browser off", !a.autoTidy && "Tidying off"]
    .filter(Boolean).join(" · ");
}

/** The settings few roles need: the harness, model and effort they run on, browser control, and automatic tidying. */
export function AdvancedBody({ value, onChange }: { value: Advanced; onChange: (v: Advanced) => void }) {
  const office = useOfficeHarness();
  const harness = harnessFor(value, office);
  // A model ID belongs to the harness it was picked for, so changing which harness runs them clears it.
  const setHarness = (next: Harness | null) =>
    onChange({ ...value, harness: next, model: harnessFor({ harness: next }, office) === harness ? value.model : null });
  return (
    <div className="advanced-body">
      <HarnessField value={value.harness} office={office} onChange={setHarness} />
      <ModelField key={harness} harness={harness} value={value.model} onChange={(model) => onChange({ ...value, model })} />
      <div className="form-2">
        <div className="field">
          <span className="field-label">Browser control</span>
          <span className="row" style={{ justifyContent: "space-between", alignItems: "flex-start", gap: 12 }}>
            <span className="field-help" style={{ margin: 0 }}>{BROWSER_HELP[harness]}</span>
            <Switch checked={value.browser} onChange={(v) => onChange({ ...value, browser: v })} label="Browser control" />
          </span>
        </div>
        <div className="field">
          <span className="field-label">Tidy on its own</span>
          <span className="row" style={{ justifyContent: "space-between", alignItems: "flex-start", gap: 12 }}>
            <span className="field-help" style={{ margin: 0 }}>Checks for missed lessons, cleans up skills and follows up on loose ends. You approve bigger changes.</span>
            <Switch checked={value.autoTidy} onChange={(v) => onChange({ ...value, autoTidy: v })} label="Tidy on its own" />
          </span>
        </div>
      </div>
      <div className="field">
        <span className="field-label">Effort</span>
        <div className="seg" role="group" aria-label="Effort">
          {EFFORTS.map((ef) => (
            <button key={ef.label} type="button" aria-pressed={value.effort === ef.value} onClick={() => onChange({ ...value, effort: ef.value })}>{ef.label}</button>
          ))}
        </div>
        <span className="field-help">More effort thinks longer and uses more of your limits. Default suits most roles.</span>
      </div>
    </div>
  );
}

/** The advanced settings behind their own line, for a form that shows the rest in full (the Hire sheet). */
export function AdvancedFields({ value, onChange }: { value: Advanced; onChange: (v: Advanced) => void }) {
  const [open, setOpen] = useState(false);
  return (
    <div className={`advanced ${open ? "advanced-open" : ""}`}>
      <button type="button" className="advanced-toggle" aria-expanded={open} onClick={() => setOpen((o) => !o)}>
        <Icon name="chevronRight" size={13} className="advanced-chev" />
        Advanced
        <span className="advanced-summary">Harness, model, effort, browser, tidying</span>
      </button>
      {open ? <AdvancedBody value={value} onChange={onChange} /> : null}
    </div>
  );
}
