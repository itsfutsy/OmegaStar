import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { call, errorMessage, subscribe } from "../api/client";
import type { EmployeeDraft, HireAsk, HireProposal, HireWay, SkillInfo } from "../api/types";
import { refreshOrg, useCatalog, useOrg, useProposals } from "../lib/hooks";
import { toast } from "../lib/toasts";
import { setDraft } from "../lib/drafts";
import { openChat } from "../lib/router";
import { firstName, hueFromName, MOD } from "../lib/format";
import { AdvancedFields, ClearancePicker, EmployeeManagerSelect } from "./EmployeeFields";
import { Markdown } from "./Markdown";
import { SkillPicker } from "./SkillPicker";
import { ImageField } from "./ImageField";
import { Icon } from "./Icon";
import { Avatar, ErrorNote, SheetHead, SlideOver } from "./ui";
import { newConversationDraft } from "./conversation/NewConversation";
import { ChoiceRows } from "./conversation/CardView";
import { extendeeName, pickedWay, stewardOf, TakesOn, wayOptions } from "./HireWays";
import "./Sheet.css";

type Template = { id: string; title: string; description: string; objective: string; skills: string[]; firstLesson: string };

export const TEMPLATES: Template[] = [
  {
    id: "cloud", title: "Cloud Engineer",
    description: "Looks after the cloud estate: patching, backups, cost and certificates.",
    objective: "Keep infrastructure patched, backed up and within budget, and prove it with a weekly report.",
    skills: ["recurring-weekly", "aws-cost-review", "aws-toolkit", "incident-postmortem"],
    firstLesson: "Let's start with your weekly checks. Every Monday morning I want to know that patching ran, backups exist and cost is on track. Interview me until you can write it down as a skill.",
  },
  {
    id: "ea", title: "Executive Assistant",
    description: "Runs your inbox and calendar so nothing important waits and nothing trivial interrupts.",
    objective: "Every morning, I see only what needs me, with a draft reply ready.",
    skills: ["inbox-triage", "workspace", "docx", "meeting-notes"],
    firstLesson: "Let's start with the morning inbox pass. I'll tell you who matters and what I never want to see. Ask me questions until you can write it down as a skill.",
  },
  {
    id: "cos", title: "Chief of Staff",
    description: "Coordinates the team: hands out work, chases it, and reports up with one clear picture.",
    objective: "One honest weekly picture of the whole company, with an owner for every open action.",
    skills: ["recurring-weekly", "docx", "meeting-notes"],
    firstLesson: "You'll run our weekly rhythm. Let's define the Monday report together: what goes in, who you collect it from, and what counts as a red flag. Ask me until you can write it as a skill.",
  },
  { id: "blank", title: "Blank", description: "", objective: "", skills: [], firstLesson: "" },
];

const emptyDraft = (): EmployeeDraft => ({
  name: "", title: "", description: "", objective: "", managerId: null,
  skills: { builtins: false, keys: [] }, clearance: "supervised", allowRules: [],
  model: null, effort: null, browser: true, autoTidy: true, workspaces: [], hue: 250,
});

function keysFor(t: Template, catalog: SkillInfo[] | undefined): string[] {
  if (!catalog) return [];
  return t.skills.map((n) => catalog.find((c) => c.name === n)?.id).filter((x): x is string => !!x);
}

const withTemplate = (d: EmployeeDraft, t: Template, catalog: SkillInfo[] | undefined): EmployeeDraft => ({
  ...d,
  title: t.id === "blank" ? "" : t.title,
  description: t.description,
  objective: t.objective,
  skills: { ...d.skills, keys: keysFor(t, catalog) },
});

function initialDraft(template: string | null, proposal: HireProposal | null, catalog: SkillInfo[] | undefined): EmployeeDraft {
  if (proposal) return { ...proposal.draft, skills: { ...proposal.draft.skills, keys: [...proposal.draft.skills.keys] } };
  const t = TEMPLATES.find((x) => x.id === template);
  return t ? withTemplate(emptyDraft(), t, catalog) : emptyDraft();
}

/** Where the sheet is when it opens on "What do you want done?": asking, waiting for the answer, the proposal that
 *  answers it, an answer with no proposal (someone already covers it), or the ask that failed. `form` is today's hire
 *  form on its own. */
type Phase =
  | { at: "ask" }
  | { at: "thinking"; runId: string }
  | { at: "failed" }
  | { at: "answer"; p: HireProposal }
  | { at: "answered"; line: string | null }
  | { at: "form" };

const ENDED = new Set(["succeeded", "failed", "cancelled", "lost"]);

/** The first line of a proposal's reason, as the hire's one line when it offers nothing else. */
const firstLine = (t: string) => t.trim().split("\n")[0] ?? "";

/** Hire an employee; with `proposal`, review a hire an employee proposed and approve it, changed or not. Opened on
 *  its own, it first asks what you want done: whoever reports to you longest answers with a proposal offering
 *  extending someone's role or a hire, and you pick one. Its form starts from the props when it mounts, so the
 *  Shell remounts it (a new `key`) each time it opens. */
export function HireSheet({ open, template, proposal, onClose, returnFocus = null }: {
  open: boolean; template: string | null; proposal: HireProposal | null; onClose: () => void;
  /** Where focus goes back to when it closes (the Inbox's Review and hire). */
  returnFocus?: HTMLElement | null;
}) {
  const { snap } = useOrg();
  const catalog = useCatalog();
  const [draft, setD] = useState(() => initialDraft(template, proposal, catalog.data));
  const [tpl, setTpl] = useState(proposal ? null : template);
  const [hueTouched, setHueTouched] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [touched, setTouched] = useState(false);
  const [imports, setImports] = useState<string[]>([]);
  const [note, setNote] = useState("");
  const [phase, setPhase] = useState<Phase>(proposal || template ? { at: "form" } : { at: "ask" });
  const [want, setWant] = useState("");
  const askRef = useRef<HTMLTextAreaElement>(null);
  const [way, setWay] = useState<HireWay>("hire");
  const steward = stewardOf(snap);
  const stewardName = steward ? firstName(steward.name) : "OmegaStar";
  // Nobody to ask yet: the form, as before.
  const at = phase.at === "ask" && snap && !steward ? "form" : phase.at;
  const answer = phase.at === "answer" ? phase.p : null;
  // The proposal this sheet approves: the one you opened from the Inbox, or the answer to your ask.
  const target = proposal ?? answer;
  const proposer = target ? snap?.employees.find((e) => e.id === target.employeeId) : undefined;
  const proposerName = proposer ? firstName(proposer.name) : "They";
  /** What became of a proposal answered or withdrawn while this sheet showed it. */
  const settledLine = (state: HireProposal["state"]) =>
    state === "declined" ? "You declined this in the Inbox."
    : state === "withdrawn" ? (proposer ? `${proposerName} withdrew this proposal. Nothing was changed.` : "Whoever proposed this has left, so it was withdrawn. Nothing was changed.")
    : "You already answered this in the Inbox.";

  // The answer is the open proposal the ask's run made, seen live or from `hire_ask` when the run ends.
  const all = useProposals();
  const waiting = phase.at === "thinking" ? phase.runId : null;
  const arrived = waiting ? all?.find((p) => p.runId === waiting && p.state === "open") : undefined;
  if (arrived && phase.at === "thinking") setPhase({ at: "answer", p: arrived });
  // When the run ends, the office says how the ask came out: a proposal, the steward's last line, or failed. It asks
  // once as soon as it listens too, since a run that fails at once can end before this listens. Only the run's own
  // outcome shows failed, or the run being gone. Any other error is a hiccup, so the sheet asks again, waiting twice
  // as long each time up to half a minute, until it hears. One timer serves every ask. A closed sheet stays mounted
  // until the next one opens, so the timer and the listener go as soon as it closes, and when it moves on.
  useEffect(() => {
    if (!waiting || !open) return;
    let gone = false;
    let timer: number | undefined;
    let pause = 2000;
    const still = (cur: Phase) => cur.at === "thinking" && cur.runId === waiting;
    const settle = (out: HireAsk) => {
      if (out.at === "proposed") setPhase((cur) => (still(cur) ? { at: "answer", p: out.proposal } : cur));
      else if (out.at !== "working") setPhase((cur) => (still(cur) ? (out.at === "answered" ? { at: "answered", line: out.line } : { at: "failed" }) : cur));
    };
    const check = (): void => {
      window.clearTimeout(timer);
      call("hire_ask", { runId: waiting }).then(settle, (err: unknown) => {
        if (gone) return;
        if (typeof err === "object" && err !== null && "code" in err && err.code === "notFound") {
          settle({ at: "failed" });
          return;
        }
        window.clearTimeout(timer);
        timer = window.setTimeout(check, pause);
        pause = Math.min(pause * 2, 30_000);
      });
    };
    const stop = subscribe("run:updated", (r) => {
      if (r.id === waiting && ENDED.has(r.state)) check();
    });
    check();
    return () => {
      gone = true;
      window.clearTimeout(timer);
      stop();
    };
  }, [waiting, open]);
  // The answer fills the form, and the way starts on the proposer's pick.
  const [filled, setFilled] = useState<string | null>(null);
  if (answer && filled !== answer.id) {
    setFilled(answer.id);
    setWay(pickedWay(answer));
    setD(initialDraft(null, answer, catalog.data));
  }
  // The same proposal waits in the Inbox: answered there (or on the phone), it is settled here too.
  const live = target ? all?.find((p) => p.id === target.id) : undefined;
  const settled = !busy && !!live && live.state !== "open";

  const applyTemplate = (id: string | null) => {
    setTpl(id);
    const t = TEMPLATES.find((x) => x.id === id);
    if (t) setD((d) => withTemplate(d, t, catalog.data));
  };

  // Template skill keys need the catalog; fill them in when a scan lands.
  const [scanned, setScanned] = useState(catalog.data);
  if (scanned !== catalog.data) {
    setScanned(catalog.data);
    const t = TEMPLATES.find((x) => x.id === tpl);
    if (t && catalog.data && draft.skills.keys.length === 0 && t.skills.length > 0) setD({ ...draft, skills: { ...draft.skills, keys: keysFor(t, catalog.data) } });
  }

  const hue = hueTouched ? draft.hue : hueFromName(draft.name);
  const set = <K extends keyof EmployeeDraft>(k: K, v: EmployeeDraft[K]) => setD((d) => ({ ...d, [k]: v }));
  const nameMissing = touched && !draft.name.trim();
  const titleMissing = touched && !draft.title.trim();
  const managerName = useMemo(() => {
    if (!draft.managerId) return snap?.company.ceoName ?? "You";
    return snap?.employees.find((e) => e.id === draft.managerId)?.name ?? snap?.people.find((p) => p.id === draft.managerId)?.name ?? "";
  }, [draft.managerId, snap]);
  const grantedNames = draft.skills.keys.map((k) => catalog.data?.find((c) => c.id === k)?.name).filter((x): x is string => !!x);
  const missing = target?.missingSkills ?? [];

  const ask = async () => {
    const text = want.trim();
    if (!text || busy) return;
    setBusy(true);
    setError(null);
    try {
      const run = await call("ask_hire", { want: text });
      setPhase(run ? { at: "thinking", runId: run.id } : { at: "form" });
    } catch (err) {
      setError(errorMessage(err));
    }
    setBusy(false);
  };

  const extend = async (p: HireProposal) => {
    setBusy(true);
    setError(null);
    try {
      const e = await call("extend_proposal", { proposalId: p.id, note: null });
      refreshOrg();
      onClose();
      toast(`${firstName(e.name)} takes on ${p.extend?.after.name ?? "it"} from their next run.`, "ok", { label: "Open", run: () => openChat(e.id) });
    } catch (err) {
      setError(errorMessage(err));
      setBusy(false);
    }
  };

  // No to the proposal you're reviewing. The note field is for a hire ("What to focus on first"), so it never goes
  // with a no: the proposer hears only that it was declined.
  const decline = async (p: HireProposal) => {
    setBusy(true);
    setError(null);
    try {
      await call("decline_proposal", { proposalId: p.id, note: null });
      onClose();
      toast(`Declined. ${proposer ? proposerName : "Whoever proposed it"} hears it's a no and adjusts the plan.`, "ok");
    } catch (err) {
      setError(errorMessage(err));
      setBusy(false);
    }
  };

  const submit = async () => {
    setTouched(true);
    if (!draft.name.trim() || !draft.title.trim()) return;
    setBusy(true);
    setError(null);
    try {
      const toImport = imports.filter((k) => draft.skills.keys.includes(k));
      const skills = { ...draft.skills, keys: draft.skills.keys.filter((k) => !toImport.includes(k)) };
      const final = { ...draft, skills, name: draft.name.trim(), title: draft.title.trim(), hue, workspaces: draft.workspaces.filter((w) => w.trim()) };
      if (target) {
        const e = await call("approve_proposal", { proposalId: target.id, draft: final, imports: toImport, note: note.trim() || null });
        refreshOrg();
        onClose();
        const briefs = e.managerId === target.employeeId ? ` ${proposerName} will brief them.` : "";
        toast(`${firstName(e.name)} joined ${snap?.company.name ?? "the company"}.${briefs}`, "ok", { label: "Open", run: () => openChat(e.id) });
        return;
      }
      const e = await call("hire", { draft: final, imports: toImport });
      const t = TEMPLATES.find((x) => x.id === tpl);
      const lesson = t?.firstLesson || `Welcome aboard, ${firstName(e.name)}. Let's start with the most important thing you'll do for me. Ask me questions until you can write it down as a skill.`;
      // A new conversation opens with it written, ready to send.
      setDraft(newConversationDraft(e.id), lesson);
      refreshOrg();
      onClose();
      toast(`${firstName(e.name)} joined ${snap?.company.name ?? "the company"}`, "ok");
      window.setTimeout(() => openChat(e.id), 380);
    } catch (err) {
      setError(errorMessage(err));
      setBusy(false);
    }
  };

  // The sheet's one next step: ask, try again, extend, or hire (or approve).
  const main = () => {
    if (at === "ask" || at === "failed") return ask();
    if (at === "thinking") return;
    if (at === "answered" || settled) return onClose();
    if (answer && way === "extend") return extend(answer);
    return submit();
  };

  // ⌘ or Ctrl+Enter takes it from anywhere in the sheet.
  const latestSubmit = useRef(main);
  latestSubmit.current = main;
  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Enter" || !(e.metaKey || e.ctrlKey) || e.defaultPrevented) return;
      e.preventDefault();
      void latestSubmit.current();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open]);

  const asked = at !== "form";
  const extending = !settled && !!answer?.extend && way === "extend";
  const showForm = !settled && (at === "form" || (at === "answer" && !extending));
  const ways = answer ? wayOptions(answer, {
    who: proposerName, extending: answer.extend ? extendeeName(answer.extend, snap) : "", hire: "Hire someone new", hireDetail: firstLine(answer.reason),
  }) : [];
  const pick = Math.max(0, ways.findIndex((o) => o.way === way));
  const mainLabel = busy && at !== "ask" && at !== "failed"
    ? (extending ? "Extending…" : "Hiring…")
    : at === "ask" || at === "thinking" ? `Ask ${stewardName}`
    : at === "failed" ? "Try again"
    : at === "answered" || settled ? "Close"
    : extending && answer?.extend ? `Extend ${extendeeName(answer.extend, snap)}'s role`
    : draft.name.trim() ? `${proposal ? "Approve & hire" : "Hire"} ${firstName(draft.name.trim())}` : proposal ? "Approve & hire" : "Hire";

  return (
    <SlideOver open={open} onClose={onClose} width={760} label={proposal ? "Review a hire proposal" : "Hire an employee"} returnFocus={returnFocus}>
      <SheetHead
        title={proposal ? `${proposerName}'s hire proposal` : "Hire an employee"}
        lede={proposal
          ? `${proposerName} proposed this hire. Change anything you like, then hire.`
          : asked ? `Say what you want done. ${stewardName} checks who does what, then suggests giving it to someone or hiring.`
          : "An agent on your Claude Code who works on their own and grows skills as you teach them."}
        onClose={onClose}
      />
      <div className={`sheet-body ${extending || settled ? "sheet-body-one" : ""}`}>
        <form className="sheet-form" onSubmit={(e) => { e.preventDefault(); void main(); }} noValidate>
          {asked ? <AskField inputRef={askRef} value={want} onChange={setWant} locked={at !== "ask" && at !== "failed"} onAsk={() => void ask()} /> : null}
          {at === "thinking" ? <p className="status status-live hire-thinking" role="status">{stewardName} is checking who does what now</p> : null}
          {at === "failed" ? (
            <div className="hire-failed" role="alert">
              <b>{stewardName} couldn't answer</b>
              <p>Checking who does what didn't finish. Nothing was changed.</p>
            </div>
          ) : null}
          {phase.at === "answered" ? (
            <div className="hire-answered" role="status">
              <span className="field-label">{stewardName}'s answer</span>
              <p>{phase.line ?? `${stewardName} found nobody new is needed for this.`}</p>
              <span className="faint">Nothing was changed.</span>
            </div>
          ) : null}
          {settled && live ? (
            <div className="hire-answered" role="status">
              <span className="field-label">{proposer ? `${proposerName}'s proposal` : "The proposal"}</span>
              <p>{settledLine(live.state)}</p>
            </div>
          ) : null}
          {answer && !settled ? (
            <div className="field hire-ways-field">
              <span className="field-label">{proposerName} suggests</span>
              <ChoiceRows label={`${proposerName} suggests`} options={ways} pick={pick} onPick={(k) => setWay(ways[k]?.way ?? "hire")} disabled={busy} />
            </div>
          ) : null}
          {extending && answer?.extend ? <TakesOn x={answer.extend} who={extendeeName(answer.extend, snap)} /> : null}
          {!showForm ? null : proposal ? (
            <div className="sheet-reason">
              <span className="field-label"><Icon name="userPlus" size={12} /> Why {proposerName} proposes it</span>
              <Markdown text={proposal.reason} />
              {proposal.missingSkills.length ? (
                <span className="muted">Also asked for, not in your Claude Code skills: <span className="mono">{proposal.missingSkills.join(", ")}</span>. Install them and grant them later.</span>
              ) : null}
            </div>
          ) : answer ? null : (
          <div className="field">
            <span className="field-label">Start from</span>
            <div className="row" style={{ flexWrap: "wrap", gap: 6 }}>
              {TEMPLATES.map((t) => (
                <button key={t.id} type="button" className="chip" aria-pressed={tpl === t.id} onClick={() => applyTemplate(t.id)}>
                  {t.id === "cos" ? <Icon name="org" size={12} /> : null}
                  {t.title}
                  {t.id === "cos" ? <span className="faint" style={{ fontWeight: 400 }}>manager</span> : null}
                </button>
              ))}
            </div>
          </div>
          )}
          {showForm ? <>
          <div className="form-2">
            <label className="field">
              <span className="field-label">Name</span>
              <input className="input" data-autofocus={asked ? undefined : true} value={draft.name} onChange={(e) => set("name", e.target.value)} placeholder="e.g. Felix" aria-invalid={nameMissing} />
              {nameMissing ? <span className="field-error">Every employee needs a name.</span> : null}
            </label>
            <label className="field">
              <span className="field-label">Title</span>
              <input className="input" value={draft.title} onChange={(e) => set("title", e.target.value)} placeholder="e.g. Cloud Engineer" aria-invalid={titleMissing} />
              {titleMissing ? <span className="field-error">Add a title so the team knows what they do.</span> : null}
            </label>
          </div>
          <ImageField name={draft.name} hue={hue} image={draft.image} onChange={(image) => set("image", image)} />
          <label className="field">
            <span className="field-label">Reports to</span>
            {snap ? <EmployeeManagerSelect value={draft.managerId} onChange={(v) => set("managerId", v)} snap={snap} selfId={null} /> : null}
          </label>
          <label className="field">
            <span className="field-label">Description</span>
            <textarea className="textarea" rows={2} value={draft.description} onChange={(e) => set("description", e.target.value)} placeholder="What they look after, in a sentence or two." />
          </label>
          <label className="field">
            <span className="field-label">What they own</span>
            <textarea className="textarea" rows={4} value={draft.objective} onChange={(e) => set("objective", e.target.value)} placeholder="What they look after and what good looks like. Add what they decide alone and what they ask you first, if you know." />
            <span className="field-help">This starts their job description, the one page they read before every run. You can edit it on their page any time.</span>
          </label>
          <div className="field">
            <span className="field-label">Claude Code skills they can use <span className="hint">yours, as they are</span></span>
            <SkillPicker catalog={catalog.data} keys={draft.skills.keys} builtins={draft.skills.builtins} onChange={(s) => set("skills", s)} imports={imports} onImportsChange={setImports} />
          </div>
          <div className="field">
            <span className="field-label">Clearance</span>
            <ClearancePicker value={draft.clearance} onChange={(v) => set("clearance", v)} />
          </div>
          <AdvancedFields
            value={{ model: draft.model, effort: draft.effort, browser: draft.browser, autoTidy: draft.autoTidy, workspaces: draft.workspaces }}
            onChange={(a) => setD((d) => ({ ...d, ...a }))}
          />
          {proposal ? (
            <label className="field">
              <span className="field-label">Note to {proposerName} <span className="hint">optional</span></span>
              <textarea className="textarea" rows={2} value={note} onChange={(e) => setNote(e.target.value)} placeholder="What to focus on first, or why you changed their proposal." />
            </label>
          ) : null}
          </> : null}
          <button type="submit" hidden />
        </form>
        {at === "ask" || at === "thinking" || at === "failed" || at === "answered" ? (
          <aside className="sheet-preview sheet-how" aria-label="How this works">
            <span className="msg-label">How this works</span>
            <ol className="preview-steps">
              <li><b>You say what you want done,</b> in your own words.</li>
              <li><b>{stewardName} checks who does what now,</b> and whether someone already covers it.</li>
              <li><b>You pick one of two ways:</b> extend someone's role, or hire someone new. Both can change later.</li>
            </ol>
          </aside>
        ) : showForm ? (
        <aside className="sheet-preview" aria-label="Preview">
          <span className="msg-label">Preview</span>
          <div className="preview-card">
            <div className="mcard-head">
              {draft.image ? <Avatar name={draft.name} hue={hue} image={draft.image} size={40} proposed /> : (
                <button
                  type="button" className="preview-av" title="Try another colour" aria-label="Try another avatar colour"
                  onClick={() => { setHueTouched(true); set("hue", (hue + 47) % 360); }}
                >
                  {draft.name.trim()
                    ? <Avatar name={draft.name} hue={hue} size={40} proposed />
                    : <span className="av av-proposed" style={{ "--h": hue, width: 40, height: 40 } as React.CSSProperties} aria-hidden />}
                </button>
              )}
              <div className="stack grow" style={{ minWidth: 0 }}>
                <span className="card-name">{draft.name.trim() || "Their name"}</span>
                <span className="card-title">{draft.title.trim() || "Their title"}</span>
              </div>
            </div>
            <div className="preview-meta">
              <span><Icon name="org" size={12} /> Reports to {managerName}</span>
              <span>{draft.clearance === "supervised" ? <><Icon name="shield" size={12} /> Supervised</> : <><Icon name="bolt" size={12} /> Autonomous</>}</span>
            </div>
            {draft.objective.trim() ? <p className="preview-objective">{draft.objective}</p> : null}
            <div className="preview-skills">
              <span className="preview-skill preview-skill-role mono">{(draft.name.trim().split(/\s+/)[0] || "role").toLowerCase()}</span>
              {grantedNames.slice(0, 6).map((n) => <span key={n} className="preview-skill mono" title={n}><span className="hire-skill-name">{n}</span></span>)}
              {grantedNames.length > 6 ? <span className="preview-skill">+{grantedNames.length - 6}</span> : null}
              {missing.map((s) => (
                <span key={s} className="preview-skill preview-skill-missing mono" title={`${s}: not in your Claude Code skills, so it can't be given to them yet`}>
                  <Icon name="alert" size={11} /><span className="hire-skill-name">{s}</span><span className="hire-skill-tail">, not installed</span>
                </span>
              ))}
            </div>
          </div>
          <ol className="preview-steps">
            <li><b>OmegaStar sets up their page and role skill</b> from what they own, listing the skills they may use.</li>
            {imports.some((k) => draft.skills.keys.includes(k)) ? <li><b>They organize what you import</b> into their own skill family, first thing. Your originals stay as they are.</li> : null}
            <li><b>You teach them in conversation.</b> Every procedure you explain becomes one of their own skills.</li>
            <li><b>Give them a schedule</b> and they run on their own, refining their skills after each run.</li>
          </ol>
        </aside>
        ) : null}
      </div>
      <footer className="sheet-foot">
        {error ? <ErrorNote text={error} /> : at === "answered" || settled ? null : <span className="faint">You can change all of this later.</span>}
        <span className="grow" />
        {at === "failed"
          ? <button className="btn btn-ghost" onClick={() => { setPhase({ at: "form" }); setError(null); }}>Fill in a hire yourself</button>
          : at === "answered"
          ? <button className="btn btn-ghost" onClick={() => { setPhase({ at: "ask" }); setError(null); window.setTimeout(() => askRef.current?.focus()); }}>Ask again</button>
          : settled ? null
          : <button className="btn btn-ghost" onClick={onClose}>Cancel</button>}
        {proposal && !settled ? <button className="btn" disabled={busy} onClick={() => void decline(proposal)}>Decline</button> : null}
        <button
          className="btn btn-primary" disabled={busy || at === "thinking" || ((at === "ask" || at === "failed") && !want.trim())}
          onClick={() => void main()} aria-keyshortcuts={MOD === "⌘" ? "Meta+Enter" : "Control+Enter"}
        >
          {mainLabel}
          <span className="kc">{MOD} ↵</span>
        </button>
      </footer>
    </SlideOver>
  );
}

/** "What do you want done?": the ask that opens the sheet. Enter asks, Shift+Enter starts a new line. It keeps the
 *  focus and its words while the answer comes, but can't change them then. */
function AskField({ inputRef: ref, value, onChange, locked, onAsk }: {
  inputRef: React.RefObject<HTMLTextAreaElement | null>; value: string; onChange: (v: string) => void; locked: boolean; onAsk: () => void;
}) {
  // As tall as its words, so a long ask shows whole.
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    el.style.height = "auto";
    if (value) el.style.height = `${el.scrollHeight + 2}px`;
  }, [ref, value]);
  return (
    <label className="field">
      <span className="field-label">What do you want done?</span>
      <textarea
        ref={ref} className="textarea hire-ask" data-autofocus rows={value ? 1 : 2} value={value} readOnly={locked}
        maxLength={600} onChange={(e) => onChange(e.target.value)}
        placeholder="One sentence is enough, like “Answer billing questions within a day”"
        onKeyDown={(e) => {
          if (e.key !== "Enter" || e.shiftKey || e.metaKey || e.ctrlKey || e.nativeEvent.isComposing) return;
          e.preventDefault();
          if (!locked) onAsk();
        }}
      />
    </label>
  );
}
