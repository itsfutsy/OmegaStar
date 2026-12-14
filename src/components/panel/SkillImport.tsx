import { useEffect, useState } from "react";
import { call, errorMessage } from "../../api/client";
import type { EmployeeView, OriginalSkill, Run } from "../../api/types";
import { firstName } from "../../lib/format";
import { refreshOrg } from "../../lib/hooks";
import { toast } from "../../lib/toasts";
import { Icon } from "../Icon";
import { SkillPicker } from "../SkillPicker";
import { ErrorNote, SheetHead, Skeleton, SlideOver } from "../ui";

export type OrganizeRun = Run & { kind: Extract<Run["kind"], { type: "organize" }> };
export const isOrganize = (r: Run): r is OrganizeRun => r.kind.type === "organize";

export function ImportSheet({ e, open, onClose }: { e: EmployeeView; open: boolean; onClose: () => void }) {
  const [keys, setKeys] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const name = firstName(e.name);
  const submit = async () => {
    setBusy(true);
    setErr(null);
    try {
      await call("import_skills", { employeeId: e.id, skillIds: keys });
      refreshOrg();
      onClose();
      toast(`Copied ${keys.length} ${keys.length === 1 ? "skill" : "skills"} to ${name}. ${name} is organizing them now.`, "ok");
    } catch (x) {
      setErr(errorMessage(x));
      setBusy(false);
    }
  };
  return (
    <SlideOver open={open} onClose={onClose} width={620} label={`Import skills for ${name}`}>
      <SheetHead
        title="Import skills"
        lede={<>{name} gets a copy of each skill and works it into their own procedures.</>}
        onClose={onClose}
      />
      <div className="sheet-body import-body">
        <div className="stack" style={{ gap: 12 }}>
          {open ? <SkillPicker keys={keys} onChange={setKeys} /> : null}
          <p className="field-help">Your originals stay in Claude Code. You can undo the changes to {name}'s copies.</p>
        </div>
      </div>
      <footer className="sheet-foot">
        {err ? <ErrorNote text={err} /> : <span className="muted">{name} starts organizing as soon as they land.</span>}
        <span className="grow" />
        <button className="btn btn-ghost" onClick={onClose}>Cancel</button>
        <button className="btn btn-primary" disabled={busy || keys.length === 0} onClick={() => void submit()}>
          {busy ? "Importing…" : keys.length ? `Import ${keys.length} ${keys.length === 1 ? "skill" : "skills"}` : "Import"}
        </button>
      </footer>
    </SlideOver>
  );
}

export function OriginalsSheet({ e, run, onClose }: { e: EmployeeView; run: OrganizeRun | null; onClose: () => void }) {
  const [list, setList] = useState<OriginalSkill[] | null>(null);
  const [picked, setPicked] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const name = firstName(e.name);
  useEffect(() => {
    if (!run) return;
    setList(null); setPicked([]); setErr(null); setBusy(false);
    call("import_originals", { runId: run.id }).then(setList, (x) => setErr(errorMessage(x)));
  }, [run]);
  const finish = async (names: string[]) => {
    if (!run) return;
    setBusy(true);
    setErr(null);
    try {
      if (names.length) {
        const removed = await call("remove_originals", { runId: run.id, names });
        toast(`Moved ${removed.length} ${removed.length === 1 ? "skill" : "skills"} to the Recycle Bin. ${name} keeps their own copies.`, "ok");
      } else {
        await call("settle_originals", { runId: run.id });
        toast("Kept your skills. They and " + name + "'s copies now evolve separately.", "neutral");
      }
      refreshOrg();
      onClose();
    } catch (x) {
      setErr(errorMessage(x));
      setBusy(false);
    }
  };
  const toggle = (n: string) => setPicked((p) => (p.includes(n) ? p.filter((x) => x !== n) : [...p, n]));
  return (
    <SlideOver open={run !== null} onClose={onClose} width={560} label="Your original skills">
      <SheetHead
        title={<>{name} now has their own copies of these skills</>}
        lede={<>
          {name} will manage, change and improve them. They aren't connected to your originals: nothing {name} changes reaches yours, and nothing you change reaches theirs.
          Your originals stay in Claude Code, unchanged. If you no longer need them, you can remove them here.
        </>}
        onClose={onClose}
      />
      <div className="sheet-body import-body">
        {!list && !err ? <div className="stack" style={{ gap: 8 }}><Skeleton /><Skeleton w="80%" /><Skeleton w="60%" /></div> : null}
        {list ? (
          <div className="sp originals">
            {list.map((o) => {
              const on = picked.includes(o.name);
              return (
                <label key={o.id} className={`sp-row ${on ? "sp-row-on" : ""} ${o.removable ? "" : "originals-off"}`}>
                  <input type="checkbox" checked={on} disabled={!o.removable} onChange={() => toggle(o.name)} />
                  <span className="sp-check" aria-hidden><Icon name="check" size={11} strokeWidth={2} /></span>
                  <span className="stack grow" style={{ minWidth: 0 }}>
                    <span className="sp-name mono">{o.name}</span>
                    {!o.present ? <span className="sp-desc">Already gone from your Claude Code skills.</span> : null}
                    {o.notes.map((n) => <span key={n} className="originals-note"><Icon name="alert" size={11} /> {n}</span>)}
                  </span>
                </label>
              );
            })}
          </div>
        ) : null}
        <p className="muted" style={{ fontSize: "var(--t-sm)", marginTop: 10 }}>Removed skills go to the Recycle Bin, so you can restore them from there.</p>
      </div>
      <footer className="sheet-foot">
        {err ? <ErrorNote text={err} /> : <span className="muted">{picked.length ? `${picked.length} selected` : "Nothing is removed unless you tick it."}</span>}
        <span className="grow" />
        <button className="btn btn-ghost" disabled={busy || picked.length === 0} onClick={() => void finish(picked)}>Remove selected</button>
        <button className="btn btn-primary" disabled={busy} onClick={() => void finish([])}>Keep my skills</button>
      </footer>
    </SlideOver>
  );
}
