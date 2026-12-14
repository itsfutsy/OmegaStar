import { useEffect, useRef, useState } from "react";
import type { EmployeeView, Run } from "../../api/types";
import { capitalize, firstName, whenInline } from "../../lib/format";
import { useOrg } from "../../lib/hooks";
import { NO_PROJECT, projectOf } from "../../lib/projects";
import { openMember, openRun, type PanelTab } from "../../lib/router";
import { workTitle } from "../../lib/workTitle";
import { SummaryGroup } from "../../screens/settings/frame";
import { Icon } from "../Icon";
import { Markdown } from "../Markdown";
import { ErrorNote, Section, Skeleton } from "../ui";
import { Checks } from "./Checks";
import { EmployeeDetails } from "./EmployeeDetails";
import { OWN, ownsBody, useOwnPage } from "./Owns";
import { Schedules } from "./Schedules";
import { SkillsList } from "./SkillsList";

/** The chart opens on the person's remit and the procedures they've learned. Only load the editor,
 *  full skills list or routine history when opened. Links from Usage and search open the same sections. */
export function EmployeePage({ e, part, focus, onOpenFile, onGone }: {
  e: EmployeeView; part: PanelTab | null; focus: string | null;
  onOpenFile: (skill: string, file: string) => void; onGone: () => void;
}) {
  const { snap } = useOrg();
  const page = useOwnPage(e.id);
  const pageLoaded = page.data !== undefined;
  const skillsAt = useRef<HTMLDivElement>(null);
  const routinesAt = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (focus?.startsWith("sched~")) return; // The matching routine scrolls itself into view.
    const at = part === "skills" ? skillsAt : part === "work" ? routinesAt : null;
    at?.current?.scrollIntoView({ block: "start" });
  }, [part, focus, pageLoaded]);

  const manager = e.managerId
    ? snap?.employees.find((x) => x.id === e.managerId)?.name ?? snap?.people.find((x) => x.id === e.managerId)?.name ?? "their manager"
    : "you";
  const project = projectOf(e.id, snap?.employees ?? []);
  const failed = e.presence === "attention" && e.lastRun ? e.lastRun : null;
  const back = () => openMember(e.id, null, null, true);
  const load = page.error ? <ErrorNote text={page.error} onRetry={page.reload} /> : <Skeleton h={56} />;

  if (part === "profile") {
    if (page.data === undefined) return <div className="tab-scroll stack"><button className="linkish" onClick={back}>Back to profile</button>{load}</div>;
    return <EmployeeDetails e={e} manager={manager} page={page.data} onDone={back} onGone={onGone} />;
  }
  return (
    <div className="tab-scroll emp-page">
      {failed ? <NeedsALook e={e} run={failed} /> : null}
      <Section title="Details" action={
        <button className="btn btn-sm" onClick={() => openMember(e.id, "profile")}><Icon name="edit" size={12} /> Edit details</button>
      }>
        {e.description.trim() ? <p className="emp-description">{e.description}</p> : null}
        <p className="emp-meta">Reports to {manager}{project !== NO_PROJECT ? ` · ${project}` : ""} · {capitalize(e.clearance)}</p>
        {page.data === undefined ? load : <>
          <Responsibilities text={ownsBody(page.data ?? "").trim()} name={firstName(e.name)} onHistory={page.data === null ? undefined : () => onOpenFile(OWN.skill, OWN.file)} />
          {page.error ? load : null}
        </>}
        {e.status.number ? <p className="emp-result"><span className="field-label">Last review</span> {e.status.number}</p> : null}
      </Section>
      <div ref={skillsAt} className="emp-part">
        <SkillsList e={e} expanded={part === "skills"} onToggle={() => part === "skills" ? back() : openMember(e.id, "skills")} onOpenFile={onOpenFile} />
      </div>
      <div ref={routinesAt} className="emp-part">
        <SummaryGroup title="Routines & follow-ups" open={part === "work"} onToggle={() => part === "work" ? back() : openMember(e.id, "work")}
          summary={e.status.next ? `${e.status.next.text} · ${whenInline(e.status.next.at)}` : `Managed by ${firstName(e.name)}`}>
          {part === "work" ? <div className="emp-set"><Schedules e={e} focus={focus} /><Checks e={e} /></div> : null}
        </SummaryGroup>
      </div>
    </div>
  );
}

/** Long pages can hold many procedures. Show the first outcome here and keep the full document one click away. */
function Responsibilities({ text, name, onHistory }: { text: string; name: string; onHistory?: () => void }) {
  const [full, setFull] = useState(false);
  const lines = text.split(/\r?\n/);
  const first = lines.slice(0, 4).join("\n").trimEnd();
  const long = first.length > 240 || lines.length > 4;
  const excerpt = first.length > 240 ? first.slice(0, 240).replace(/\s+\S*$/, "") + "…" : first;
  return (
    <div className="emp-remit">
      <div className="row">
        <h3 className="field-label grow">Responsibilities</h3>
        {onHistory ? <button className="linkish section-note" onClick={onHistory}>History</button> : null}
      </div>
      {text ? <Markdown text={long && !full ? excerpt : text} /> :
        <p className="field-help">Tell {name} what to look after and when to ask you first, or add it in Edit details.</p>}
      {long ? <button className="linkish section-note" aria-expanded={full} onClick={() => setFull(!full)}>{full ? "Show less" : "Show all responsibilities"}</button> : null}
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
