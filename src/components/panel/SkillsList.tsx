import { useState } from "react";
import { call, errorMessage } from "../../api/client";
import type { EmployeeView, OwnSkill } from "../../api/types";
import { getDraft, setDraft } from "../../lib/drafts";
import { capitalize, firstName, relTime } from "../../lib/format";
import { useQuery } from "../../lib/hooks";
import { toast } from "../../lib/toasts";
import { openChat, openRun } from "../../lib/router";
import { newConversationDraft, TEACH_PREFIX } from "../conversation/NewConversation";
import { Icon } from "../Icon";
import { ErrorNote, Skeleton } from "../ui";
import { ImportSheet, isOrganize, OriginalsSheet, type OrganizeRun } from "./SkillImport";

type OpenFile = (skill: string, file: string) => void;

/** The procedures an employee has learned, the newest change first, each opening its file. Under them, a way to teach
 *  another, then the parts few people need: their role guide, importing skills, and other files they keep. */
export function SkillsList({ e, onOpenFile }: { e: EmployeeView; onOpenFile: OpenFile }) {
  const skills = useQuery(() => call("employee_skills", { employeeId: e.id }), [e.id], ["org:changed", "run:updated"]);
  const name = firstName(e.name);
  const learned = skills.data?.filter((s) => !s.managed && !s.role)
    .sort((a, b) => Date.parse(b.updatedAt) - Date.parse(a.updatedAt) || a.name.localeCompare(b.name));
  const role = skills.data?.find((s) => s.role);
  const teach = () => {
    const draft = newConversationDraft(e.id);
    if (!getDraft(draft)) setDraft(draft, TEACH_PREFIX);
    openChat(e.id);
  };
  return (
    <>
      <ImportStatus e={e} />
      {skills.error ? <ErrorNote text={skills.error} onRetry={skills.reload} /> : null}
      {!learned && !skills.error ? <Skeleton h={64} /> : null}
      {learned?.length ? (
        <ul className="pf-rows">
          {learned.map((s) => <li key={s.name}><SkillRow s={s} slug={e.slug} onOpen={() => onOpenFile(s.name, "SKILL.md")} /></li>)}
        </ul>
      ) : learned ? <p className="field-help">Give {name} a task in a conversation. As they learn how you work, they save repeatable steps here.</p> : null}
      <button className="btn pf-more" onClick={teach}><Icon name="teach" size={14} /> Teach {name} something</button>
      <div className="pf-quiet-row">
        {role ? <button className="linkish pf-quiet" onClick={() => onOpenFile(role.name, "SKILL.md")}>Role guide</button> : null}
        <ImportAction e={e} />
      </div>
      <OtherFiles e={e} onOpenFile={onOpenFile} />
    </>
  );
}

function ImportAction({ e }: { e: EmployeeView }) {
  const [importing, setImporting] = useState(false);
  const [importKey, setImportKey] = useState(0);
  return (
    <>
      <button className="linkish pf-quiet" onClick={() => { setImporting(true); setImportKey((k) => k + 1); }}>Import skills</button>
      <ImportSheet key={importKey} e={e} open={importing} onClose={() => setImporting(false)} />
    </>
  );
}

function ImportStatus({ e }: { e: EmployeeView }) {
  const [originalsOf, setOriginalsOf] = useState<OrganizeRun | null>(null);
  const name = firstName(e.name);
  const staged = useQuery(() => call("staged_imports", { employeeId: e.id }), [e.id], ["org:changed", "run:updated"]);
  const runs = useQuery(() => call("runs", { employeeId: e.id, limit: 300 }), [e.id], ["run:updated"]);
  const organizing = e.live.find(isOrganize);
  const unsettled = runs.data?.filter(isOrganize).find((r) => r.state === "succeeded" && !r.kind.settled);
  const organizeNow = async () => {
    try {
      await call("organize", { employeeId: e.id });
      toast(`${name} is organizing them now`, "ok");
    } catch (x) {
      toast(errorMessage(x), "err");
    }
  };

  const notice = organizing ? (
    <div className="skills-notice skills-notice-live">
      <span className="grow">
        <b>{name} is organizing {organizing.kind.imported.length} imported {organizing.kind.imported.length === 1 ? "skill" : "skills"}</b>
        <span>They load once {name} has sorted and merged them.</span>
      </span>
      <button className="btn btn-sm" onClick={() => openRun(organizing.id)}>{organizing.state === "queued" ? "Queued" : "Watch"} <Icon name="arrowUpRight" size={11} /></button>
    </div>
  ) : staged.data?.length ? (
    <div className="skills-notice">
      <span className="grow">
        <b>{staged.data.length} imported {staged.data.length === 1 ? "skill is" : "skills are"} waiting to be organized</b>
        <span className="mono">{staged.data.map((x) => x.name).join("  ")}</span>
      </span>
      <button className="btn btn-sm btn-primary" onClick={() => void organizeNow()}>Organize now</button>
    </div>
  ) : unsettled ? (
    <div className="skills-notice">
      <span className="grow">
        <b>{name} organized the {unsettled.kind.imported.length} skills you imported</b>
        <span>Your originals are still in Claude Code, unchanged. Keep them or remove them.</span>
      </span>
      <button className="btn btn-sm" onClick={() => setOriginalsOf(unsettled)}>Review originals</button>
    </div>
  ) : null;

  return <>{notice}<OriginalsSheet e={e} run={originalsOf} onClose={() => setOriginalsOf(null)} /></>;
}

function SkillRow({ s, slug, onOpen }: { s: OwnSkill; slug: string; onOpen: () => void }) {
  const short = s.name.startsWith(`${slug}-`) ? s.name.slice(slug.length + 1) : s.name;
  return (
    <button className="pf-row" onClick={onOpen} title={s.description}>
      <span className="pf-row-name">{capitalize(short.replace(/[-_]+/g, " "))}</span>
      <span className="pf-row-when num">{s.updatedAt ? relTime(s.updatedAt) : ""}</span>
    </button>
  );
}

/** Most other files the line under the list names. */
const OTHER_FILES = 6;

/**
 * The other files {name}'s runs changed that keep a history like a skill does: their notes, and the company page and
 * its shared references. One quiet line under the list, newest change first, each opening that file with its changes
 * and their undo. Nothing at all when their runs changed none.
 */
function OtherFiles({ e, onOpenFile }: { e: EmployeeView; onOpenFile: (skill: string, file: string) => void }) {
  const history = useQuery(() => call("skill_history", { employeeId: e.id }), [e.id], ["org:changed", "run:updated"]);
  const files: { skill: string; file: string }[] = [];
  for (const r of history.data ?? []) {
    if ((r.skill === "@workspace" || r.skill === "@company") && !files.some((f) => f.skill === r.skill && f.file === r.file)) files.push({ skill: r.skill, file: r.file });
  }
  if (!files.length) return null;
  const label = (f: { skill: string; file: string }) => (f.skill === "@company" && f.file === "CLAUDE.md" ? "the company page" : f.file.replace(/^references\//, ""));
  return (
    <p className="skill-other">
      {firstName(e.name)} also changed{" "}
      {files.slice(0, OTHER_FILES).map((f, i) => (
        <span key={`${f.skill}/${f.file}`}>{i ? ", " : ""}<button className="linkish" onClick={() => onOpenFile(f.skill, f.file)}>{label(f)}</button></span>
      ))}
      {files.length > OTHER_FILES ? ` and ${files.length - OTHER_FILES} more` : ""}. Each keeps its history, with undo.
    </p>
  );
}
