import { useCallback, useRef, useState } from "react";
import { call } from "../../api/client";
import type { EmployeeView, Run } from "../../api/types";
import { firstName } from "../../lib/format";
import { useOrg, useQuery } from "../../lib/hooks";
import { addLine, changeLine, ownParts, readable, steady, type OwnLine, type OwnPart } from "../../lib/ownPage";
import { openRun } from "../../lib/router";
import { weekNumber } from "../../lib/weekNumber";
import { workTitle } from "../../lib/workTitle";
import { Icon } from "../Icon";
import { ErrorNote, Skeleton } from "../ui";
import { EditText } from "./EditText";
import { OWN, useOwnPage } from "./Owns";
import { savePage } from "./saveProfile";

const keyOf = (part: OwnPart) => JSON.stringify([part.title, part.nth]);

/** What an employee is answerable for: this week's number, then their page of what they own, a heading at a time with
 *  the first one open. Each line is changed where it is read; the whole page and its history are a click away. */
export function ProfileJob({ e, onOpenFile }: { e: EmployeeView; onOpenFile: (skill: string, file: string) => void }) {
  const page = useOwnPage(e.id);
  // While somebody types, the page stays as it was drawn: a run may write to it, and lines must not move under the box.
  const [boxes, setBoxes] = useState(0);
  const [drawn, setDrawn] = useState(page.data);
  if (!boxes && drawn !== page.data) setDrawn(page.data);
  const onTyping = useCallback((on: boolean) => setBoxes((n) => n + (on ? 1 : -1)), []);
  // Your own change shows at once, and so does undoing it, unless that would move another line you are typing in.
  const save: SaveLine = (edit, said) => savePage(e.id, edit, said, (now, undone) => {
    page.set(now);
    setDrawn((d) => { const next = undone ? now : edit(d ?? ""); return next !== null && steady(d ?? "", next) ? next : d; });
  });

  const parts = drawn === undefined ? null : ownParts(drawn ?? "");
  // The first heading starts open, and is still the open one when another arrives above it.
  const [open, setOpen] = useState<string[]>();
  if (parts && (!open || (open.length && !parts.some((p) => open.includes(keyOf(p)))))) setOpen(parts.slice(0, 1).map(keyOf));
  const failed = e.presence === "attention" && e.lastRun ? e.lastRun : null;
  return (
    <>
      {failed ? <NeedsALook e={e} run={failed} /> : null}
      <ThisWeek e={e} />
      {page.error ? <ErrorNote text={page.error} onRetry={page.reload} /> : null}
      {!parts && !page.error ? <div className="stack" style={{ gap: 12 }}><Skeleton h={28} /><Skeleton h={28} /><Skeleton h={28} /></div> : null}
      {parts?.map((part) => {
        const key = keyOf(part), on = !!open?.includes(key);
        return (
          <JobPart
            key={key} e={e} part={part} seen={drawn ?? ""} open={on} save={save} onTyping={onTyping}
            onToggle={() => setOpen((all = []) => on ? all.filter((k) => k !== key) : [...all, key])}
          />
        );
      })}
      {page.data ? <button className="linkish pf-quiet" onClick={() => onOpenFile(OWN.skill, OWN.file)}>Whole page and earlier versions</button> : null}
    </>
  );
}

type SaveLine = (edit: (page: string) => string | null, said: string) => Promise<boolean>;

/** One heading of the page and its lines. The plus adds a line at its foot. */
function JobPart({ e, part, seen, open, onToggle, save, onTyping }: {
  e: EmployeeView; part: OwnPart;
  /** The page as drawn, which `part` was read from. */
  seen: string;
  open: boolean; onToggle: () => void; save: SaveLine; onTyping: (on: boolean) => void;
}) {
  const [adding, setAdding] = useState(false);
  const fold = useRef<HTMLButtonElement>(null);
  const name = firstName(e.name);
  const head = part.title === null ? `What ${name} owns` : readable(part.title);
  const change = (line: OwnLine, from: string, text: string) =>
    save((page) => changeLine(page, seen, part, { ...line, text: from }, text), text ? "Job updated" : "Line removed");
  const remove = async (line: OwnLine, from: string) => {
    const at = document.activeElement;
    const gone = await change(line, from, "");
    // The line that had focus is not there any more. Unless you moved on while it saved.
    if (gone && [at, document.body].includes(document.activeElement)) fold.current?.focus({ preventScroll: true });
    return gone;
  };
  return (
    <section className="pf-part">
      <header className="pf-head">
        <h3><button ref={fold} type="button" className="pf-fold" aria-expanded={open} onClick={onToggle}><Icon name="chevronRight" size={14} />{head}</button></h3>
        {open ? <button type="button" className="pf-add" aria-label={`Add a line under ${head}`} data-tip="Add a line" onClick={() => setAdding(true)}><Icon name="plus" size={14} /></button> : null}
      </header>
      {open ? (
        <ul className="pf-lines">
          {part.lines.map((line, i) => (
            <li key={i} style={{ paddingLeft: line.depth * 16 }}>
              <EditText
                value={line.text} label={head} breaks={line.kind === "block" ? "return" : "shift"} className={`pf-line ${line.kind === "block" ? "pf-block" : ""}`}
                show={line.kind === "block" ? undefined : readable(line.text)} onSave={(text, from) => change(line, from, text)} onRemove={(from) => remove(line, from)} onTyping={onTyping}
              />
            </li>
          ))}
          {adding || !part.lines.length ? (
            <li key={adding ? "adding" : "empty"}>
              <EditText
                value="" label={`New line under ${head}`} placeholder={part.lines.length ? "Say it in one line" : `Tell ${name} what to look after, and when to ask you first`}
                breaks="shift" className="pf-line" start={adding} onEnd={() => setAdding(false)} onTyping={onTyping}
                onSave={(text) => save((page) => addLine(page, seen, part, text, e.name), "Line added")}
              />
            </li>
          ) : null}
        </ul>
      ) : null}
    </section>
  );
}

/** The number they answer for, as this week's sentence. */
function ThisWeek({ e }: { e: EmployeeView }) {
  const stats = useQuery(() => call("team_stats", { includeNumbers: true }), [], ["org:changed"]);
  const { score, number } = e.status;
  if (!score) return number ? <p className="pf-week">{number}</p> : null;
  const now = weekNumber(score, stats.data?.numbers, e.id);
  return <p className="pf-week"><b className="num">{now.value}</b> {now.metric}{now.change ? `, ${now.change}` : ""}</p>;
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
    <div className="pf-look">
      <ErrorNote title={title} text={text} action={<button className="btn btn-sm" onClick={() => openRun(run.id)}>Open conversation</button>} />
    </div>
  );
}
