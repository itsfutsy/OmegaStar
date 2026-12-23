import { useRef, useState } from "react";
import { call, errorMessage } from "../../api/client";
import type { EmployeeView } from "../../api/types";
import { elapsedMs, firstName, relTime } from "../../lib/format";
import { useNow, useOrg } from "../../lib/hooks";
import { employeeState } from "../../lib/memberState";
import { openChat, openRun, openWork } from "../../lib/router";
import { toast } from "../../lib/toasts";
import { shortTask } from "../../lib/workTitle";
import { conversationFor, useStatuses } from "../conversation/useStatuses";
import { Icon } from "../Icon";
import { Popover, Roll } from "../ui";

/** What they are doing now, after their title on the header's one line: working on what and for how long (the task
 *  opens its conversation), up next, needing you, or what is true while they are quiet. Working is ultramarine with its
 *  dot, and needing you is coral with a warning sign; the rest is quiet. `shown`: the page under it already says what
 *  went wrong and opens it, so this doesn't as well. */
export function StateLine({ e, shown = false }: { e: EmployeeView; shown?: boolean }) {
  const { snap } = useOrg();
  const s = employeeState(e, snap?.employees ?? [], snap?.people ?? []);
  const now = useNow(15_000, s.tone === "live");
  const run = s.run;
  const wrong = s.tone === "attn" || s.tone === "fail";
  const minutes = run && s.tone === "live" ? Math.max(1, Math.round((elapsedMs(run, now) ?? 0) / 60_000)) : null;
  if (s.tone === "plain") return <span className="mpage-state" data-tone="plain">{e.lastWorkedAt ? `Last worked ${relTime(e.lastWorkedAt, now)}` : "Ready to help"}</span>;
  return (
    <span className="mpage-state" data-tone={s.tone}>
      {wrong ? <Icon name="alert" size={14} /> : <span className="mpage-state-dot" aria-hidden />}
      <span className="mpage-state-word">{s.word}</span>
      {run && s.about ? <button className="mpage-state-what" onClick={() => openWork(run)} data-tip={s.about}>{shortTask(s.about)}</button> : null}
      {minutes !== null ? <span className="num"><Roll value={minutes} /> min</span> : null}
      {run && wrong && !shown ? <button className="mpage-state-what" onClick={() => openRun(run.id)}>Take a look</button> : null}
    </span>
  );
}

/** Their conversation, on what matters now: what needs you, what they are working on, else the newest. */
export function Message({ e }: { e: EmployeeView }) {
  const { items } = useStatuses();
  return (
    <button className="btn btn-sm btn-primary" onClick={() => openChat(e.id, conversationFor(e, items))}>
      <Icon name="chat" size={13} /> Message
    </button>
  );
}

/** Starts them now, on their usual work or on what you type. */
export function RunNow({ e }: { e: EmployeeView }) {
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
