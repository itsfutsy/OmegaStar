import { useEffect, useRef } from "react";
import { call } from "../../api/client";
import type { EmployeeView } from "../../api/types";
import { useQuery } from "../../lib/hooks";
import { openMember, type PanelTab } from "../../lib/router";
import { Icon } from "../Icon";
import { Avatar, ErrorNote, Skeleton } from "../ui";
import { Message, RunNow, StateLine } from "./EmployeeActions";
import { Profile } from "./Profile";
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
 * An employee's page beside the outline: their profile (see `Profile`), or a skill file or one change to it in its
 * place, under a plain header with a way back. You talk to them in their conversation: Message opens it, on what
 * matters now.
 */
export function EmployeePanel({ employee: e, tab, focus, short, onClose }: { employee: EmployeeView; tab: PanelTab | null; focus: string | null; short: boolean; onClose: () => void }) {
  const opened = parseFocus(tab, focus);
  if (!opened) return <Profile key={e.id} e={e} tab={tab} focus={focus} short={short} onClose={onClose} />;
  return (
    <section className={`mpage ${short ? "mpage-short" : ""}`} aria-label={`${e.name}, ${e.title}`}>
      <PageHead
        av={<Avatar name={e.name} hue={e.hue} image={e.image} size={short ? 32 : 56} />}
        name={e.name} role={<><span>{e.title}</span><StateLine e={e} /></>}
        actions={<><Message e={e} /><RunNow e={e} /></>} onClose={onClose}
      />
      <div key={opened.kind} className="mpage-body enter-rise"><SkillView e={e} opened={opened} /></div>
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
