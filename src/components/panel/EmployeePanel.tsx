import { useEffect, useRef, useState } from "react";
import { call, errorMessage } from "../../api/client";
import type { EmployeeView, ScheduleDraft } from "../../api/types";
import { elapsedMs, firstName, relTime } from "../../lib/format";
import { refreshOrg, useNow, useOrg, useQuery } from "../../lib/hooks";
import { employeeState, type MemberState } from "../../lib/memberState";
import { toast } from "../../lib/toasts";
import { openChat, openMember, openRun, openWork, type PanelTab } from "../../lib/router";
import { shortTask } from "../../lib/workTitle";
import { conversationFor, useStatuses } from "../conversation/useStatuses";
import { Icon } from "../Icon";
import { Avatar, ErrorNote, Popover, Roll, Skeleton } from "../ui";
import { EmployeePage } from "./EmployeePage";
import { ScheduleEditor } from "./Schedules";
import { FileView, pseudoFolder, RevisionView } from "./SkillFile";
import "./Panel.css";
import "./Skills.css";

/** What the page shows in place of itself: one file of a skill, one change to a file, or a link to a run's change
 *  that is still being found. */
type Opened =
  | { kind: "file"; skill: string; file: string }
  | { kind: "rev"; id: string }
  | { kind: "resolve"; runId: string; skill: string; file: string };

function parseFocus(tab: PanelTab | null, focus: string | null): Opened | null {
  if (tab !== "skills" || !focus) return null;
  const [k, ...rest] = focus.split("~");
  if (k === "file" && rest.length >= 2) return { kind: "file", skill: rest[0], file: rest.slice(1).join("~") };
  if (k === "rev" && rest[0]) return { kind: "rev", id: rest[0] };
  if (k === "diff" && rest.length >= 3) return { kind: "resolve", runId: rest[0], skill: rest[1], file: rest.slice(2).join("~") };
  return null;
}

/**
 * An employee's page beside the outline: who they are and what they are doing now on one line, then one page that
 * scrolls (see `EmployeePage`). A schedule being edited, a skill's file or one change to it takes the page's place,
 * with a way back. You talk to them in their conversation: Message opens it, on what matters now.
 */
export function EmployeePanel({ employee: e, tab, focus, short, onClose }: { employee: EmployeeView; tab: PanelTab | null; focus: string | null; short: boolean; onClose: () => void }) {
  const [editing, setEditing] = useState<ScheduleDraft | null>(null);
  const opened = parseFocus(tab, focus);
  const key = editing ? "schedule" : opened ? `${opened.kind}` : "page";
  return (
    <section className={`mpage ${short ? "mpage-short" : ""}`} aria-label={`${e.name}, ${e.title}`}>
      <PageHead
        av={<Avatar name={e.name} hue={e.hue} image={e.image} size={short ? 32 : 56} />}
        name={e.name} role={<><span>{e.title}</span><StateLine e={e} /></>}
        actions={<><Message e={e} /><RunNow e={e} /></>} onClose={onClose}
      />
      <div key={key} className="mpage-body enter-rise">
        {editing ? (
          <ScheduleEditor e={e} initial={editing} onDone={() => { setEditing(null); refreshOrg(); }} />
        ) : opened ? (
          <SkillView e={e} opened={opened} />
        ) : (
          <EmployeePage
            e={e} part={tab} focus={focus} onEditSchedule={setEditing} onGone={onClose}
            onOpenFile={(skill, file) => openMember(e.id, "skills", `file~${skill}~${file}`)}
          />
        )}
      </div>
    </section>
  );
}

/** A skill's file or one change to it, in place of the page. A link to a run's change to a file lands on that change
 *  once the history is in, else on the file. Back returns to the page, at its skills. */
function SkillView({ e, opened }: { e: EmployeeView; opened: Opened }) {
  const skills = useQuery(() => call("employee_skills", { employeeId: e.id }), [e.id], ["org:changed", "run:updated"]);
  const history = useQuery(() => call("skill_history", { employeeId: e.id }), [e.id], ["org:changed", "run:updated"]);
  const runs = useQuery(() => call("runs", { employeeId: e.id, limit: 300 }), [e.id], ["run:updated"]);
  const go = (f: string | null, replace = true) => openMember(e.id, "skills", f, replace);
  const found = history.data;
  useEffect(() => {
    if (opened.kind !== "resolve" || !found) return;
    const match = found.find((r) => r.runId === opened.runId && r.skill === opened.skill && r.file === opened.file)
      ?? found.find((r) => r.skill === opened.skill && r.file === opened.file);
    openMember(e.id, "skills", match ? `rev~${match.id}` : `file~${opened.skill}~${opened.file}`, true);
  }, [opened, found, e.id]);

  const reload = () => { skills.reload(); history.reload(); };
  const err = skills.error ?? history.error;
  if (err) return <div className="tab-scroll"><ErrorNote text={err} onRetry={reload} /></div>;
  if (!skills.data || !history.data || opened.kind === "resolve") {
    return <div className="tab-scroll stack" style={{ gap: 12 }}><Skeleton h={72} r={12} /><Skeleton h={40} /><Skeleton h={40} /><Skeleton h={40} /></div>;
  }
  const runById = new Map((runs.data ?? []).map((r) => [r.id, r]));
  // What they own is on the page itself, so its way back lands at the top; a skill's lands on the skills.
  const back = (skill: string) => (pseudoFolder(skill) ? openMember(e.id, null, null, true) : go(null));
  if (opened.kind === "file") {
    const s = pseudoFolder(opened.skill) ?? skills.data.find((x) => x.name === opened.skill);
    return (
      <FileView
        key={`${opened.skill}~${opened.file}`} e={e} skill={s} file={opened.file} history={history.data} runById={runById}
        onBack={() => back(opened.skill)} onOpenFile={(sk, f) => go(`file~${sk}~${f}`)} onOpenRev={(id) => go(`rev~${id}`, false)} onChanged={reload}
      />
    );
  }
  const rev = history.data.find((r) => r.id === opened.id);
  return (
    <RevisionView
      e={e} rev={rev} run={rev?.runId ? runById.get(rev.runId) : undefined}
      onBack={() => (rev ? back(rev.skill) : go(null))} onOpenFile={(sk, f) => go(`file~${sk}~${f}`)}
      onChanged={() => { reload(); if (rev) go(`file~${rev.skill}~${rev.file}`); else go(null); }}
    />
  );
}

/** The identity row every page shares: avatar, the name in Display, one line under it, then actions and Close. Focus
 *  lands on the name when the page opens, so the page is announced and nothing invites typing. */
export function PageHead({ av, name, role, actions, onClose }: {
  av: React.ReactNode; name: string; role: React.ReactNode; actions?: React.ReactNode; onClose: () => void;
}) {
  const heading = useRef<HTMLHeadingElement>(null);
  useEffect(() => { heading.current?.focus({ preventScroll: true }); }, [name]);
  return (
    <header className="mpage-head">
      {av}
      <div className="mpage-id">
        <h2 className="mpage-name" ref={heading} tabIndex={-1}>{name}</h2>
        <span className="mpage-role">{role}</span>
      </div>
      <div className="mpage-acts">
        {actions}
        <button className="btn btn-ghost btn-icon" aria-label="Close" data-tip="Close" onClick={onClose}><Icon name="close" size={16} /></button>
      </div>
    </header>
  );
}

/** What is true of someone with nothing running and nothing needing you: when they next run, else when they last
 *  worked, else that they work when asked. */
function quietLine(e: EmployeeView, s: MemberState, now = Date.now()): string {
  if (s.word !== "Works when asked") return s.word;
  return e.lastWorkedAt ? `Last worked ${relTime(e.lastWorkedAt, now)}` : "Works when asked";
}

/** What they are doing now, after their title on the header's one line: working on what and for how long (the task
 *  opens its conversation), up next, needing you, or what is true while they are quiet. Working is ultramarine and
 *  needing you is coral, each with its dot; the rest is quiet. */
function StateLine({ e }: { e: EmployeeView }) {
  const { snap } = useOrg();
  const s = employeeState(e, snap?.employees ?? [], snap?.people ?? []);
  const now = useNow(15_000, s.tone === "live");
  const run = s.run;
  const minutes = run && s.tone === "live" ? Math.max(1, Math.round((elapsedMs(run, now) ?? 0) / 60_000)) : null;
  if (s.tone === "plain") return <span className="mpage-state" data-tone="plain">{quietLine(e, s, now)}</span>;
  return (
    <span className="mpage-state" data-tone={s.tone}>
      <span className="mpage-state-dot" aria-hidden />
      <span className="mpage-state-word">{s.word}</span>
      {run && s.about ? <button className="mpage-state-what" onClick={() => openWork(run)} data-tip={s.about}>{shortTask(s.about)}</button> : null}
      {minutes !== null ? <span className="num"><Roll value={minutes} /> min</span> : null}
      {run && (s.tone === "attn" || s.tone === "fail") ? <button className="mpage-state-what" onClick={() => openRun(run.id)}>Take a look</button> : null}
    </span>
  );
}

/** Their conversation, on what matters now: what needs you, what they are working on, else the newest. */
function Message({ e }: { e: EmployeeView }) {
  const { items } = useStatuses();
  return (
    <button className="btn btn-sm btn-primary" onClick={() => openChat(e.id, conversationFor(e, items))}>
      <Icon name="chat" size={13} /> Message
    </button>
  );
}

function RunNow({ e }: { e: EmployeeView }) {
  const [open, setOpen] = useState(false);
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const ref = useRef<HTMLButtonElement>(null);
  const go = async () => {
    setBusy(true);
    try {
      const r = await call("run_now", { employeeId: e.id, instruction: text.trim() || null });
      setOpen(false);
      setText("");
      toast(r.state === "queued" && e.presence === "working" ? `Up next. ${firstName(e.name)} will start when they finish what they are on` : `${firstName(e.name)} is on it`, "ok", { label: "Open", run: () => openRun(r.id) });
    } catch (err) {
      toast(errorMessage(err), "err");
    } finally {
      setBusy(false);
    }
  };
  return (
    <>
      <button ref={ref} className="btn btn-sm" onClick={() => setOpen((o) => !o)} aria-expanded={open}>
        <Icon name="play" size={12} /> Run now
      </button>
      <Popover anchor={ref} open={open} onClose={() => setOpen(false)} width={340}>
        <div className="stack" style={{ gap: 10 }} data-esc-stop>
          <label className="field">
            <span className="field-label">Anything specific? <span className="hint">optional</span></span>
            <textarea
              className="textarea" rows={3} autoFocus value={text} onChange={(ev) => setText(ev.target.value)}
              placeholder={`Leave empty and ${firstName(e.name)} does their usual work.`}
              onKeyDown={(ev) => { if (ev.key === "Enter" && (ev.ctrlKey || ev.metaKey)) { ev.preventDefault(); void go(); } }}
            />
          </label>
          <div className="row">
            <span className="muted" style={{ fontSize: "var(--t-sm)" }}>{e.presence === "working" ? "If they're busy with other work, this waits its turn." : "Starts right away."}</span>
            <span className="grow" />
            <button className="btn btn-primary btn-sm" disabled={busy} onClick={() => void go()}>Run {firstName(e.name)}</button>
          </div>
        </div>
      </Popover>
    </>
  );
}
