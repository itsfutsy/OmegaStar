import { useState } from "react";
import { call, errorMessage } from "../../api/client";
import type { EmployeeView, OwnSkill, Run, StagedImport } from "../../api/types";
import { firstName, relTime } from "../../lib/format";
import { useQuery } from "../../lib/hooks";
import { toast } from "../../lib/toasts";
import { openChat, openRun } from "../../lib/router";
import { isLive } from "../../lib/threads";
import { Icon } from "../Icon";
import { ErrorNote, Section, Skeleton } from "../ui";
import { ImportSheet, isOrganize, OriginalsSheet, type OrganizeRun } from "./SkillImport";

/**
 * What an employee knows, as one plain list: each skill's name, the line that says when they use it, and when it last
 * changed. Their role comes first, then the rest by name, so skills that share a start sit together. A skill opens its
 * own page, which has its other files and every change made to it. One notice above the list, and only for imports:
 * something in flight, or waiting on you.
 */
export function SkillsList({ e, skills, error, onRetry, runs, staged, onOpenFile }: {
  e: EmployeeView; skills: OwnSkill[] | undefined; error: string | null; onRetry: () => void; runs: Run[]; staged: StagedImport[];
  onOpenFile: (skill: string, file: string) => void;
}) {
  const [importing, setImporting] = useState(false);
  // Each opening remounts the import sheet, so it starts with nothing picked.
  const [importKey, setImportKey] = useState(0);
  const [originalsOf, setOriginalsOf] = useState<OrganizeRun | null>(null);
  const name = firstName(e.name);
  const organizeRuns = runs.filter(isOrganize);
  const organizing = organizeRuns.find(isLive);
  const unsettled = organizeRuns.find((r) => r.state === "succeeded" && !r.kind.settled);
  const list = skills ? [...skills].sort((a, b) => Number(b.role) - Number(a.role) || Number(a.managed) - Number(b.managed) || a.name.localeCompare(b.name)) : [];
  const own = list.filter((s) => !s.managed);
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
  ) : staged.length > 0 ? (
    <div className="skills-notice">
      <span className="grow">
        <b>{staged.length} imported {staged.length === 1 ? "skill is" : "skills are"} waiting to be organized</b>
        <span className="mono">{staged.map((x) => x.name).join("  ")}</span>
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

  return (
    <Section title="Skills" action={<button className="section-note linkish" onClick={() => { setImporting(true); setImportKey((k) => k + 1); }}><Icon name="plus" size={11} /> Import skills</button>}>
      {notice}
      {error ? <ErrorNote text={error} onRetry={onRetry} /> : null}
      {!skills && !error ? <div className="stack" style={{ gap: 8 }}><Skeleton h={40} r={10} /><Skeleton h={40} r={10} /><Skeleton h={40} r={10} /></div> : null}
      {skills ? (
        <div className="skill-list">
          {list.map((s) => <SkillRow key={s.name} s={s} name={name} onOpen={() => onOpenFile(s.name, "SKILL.md")} />)}
        </div>
      ) : null}
      {skills && own.filter((s) => !s.role).length === 0 ? (
        <div className="skill-empty">
          <span>{own.length ? `Only their role so far.` : "Nothing yet."} Teach {name} a task in a conversation and it becomes a skill here.</span>
          <button className="btn btn-sm" onClick={() => openChat(e.id)}><Icon name="teach" size={12} /> Teach a task</button>
        </div>
      ) : null}
      <OtherFiles e={e} onOpenFile={onOpenFile} />
      <ImportSheet key={importKey} e={e} preselect={importing ? [] : null} onClose={() => setImporting(false)} />
      <OriginalsSheet e={e} run={originalsOf} onClose={() => setOriginalsOf(null)} />
    </Section>
  );
}

/** One skill: its name, what its description says, and on the right how many other files it has and when it last
 *  changed. The skill OmegaStar keeps for them says so instead of a description. */
function SkillRow({ s, name, onOpen }: { s: OwnSkill; name: string; onOpen: () => void }) {
  const extra = s.files.filter((f) => f !== "SKILL.md").length;
  return (
    <button className="skill-row" onClick={onOpen}>
      <span className="skill-row-top">
        <span className="skill-row-name mono">{s.name}</span>
        {s.role ? <span className="pill pill-accent skill-row-pill">Role</span> : null}
        {s.managed ? <span className="pill skill-row-pill"><Icon name="lock" size={11} /> Managed</span> : null}
      </span>
      <span className="skill-row-desc">{s.managed ? `How ${name} writes skills. OmegaStar rewrites it before every run.` : s.description}</span>
      <span className="skill-row-meta num">{extra ? `${extra + 1} files · ` : ""}{s.updatedAt ? relTime(s.updatedAt) : ""}</span>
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
