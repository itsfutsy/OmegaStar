import type { RequestKind, RunEvent, SkillChangeKind } from "../api/types";

export type TranscriptItem =
  | { kind: "task"; key: string; id: string }
  | { kind: "loaded"; key: string; skill: string; file: string }
  | { kind: "text"; key: string; text: string }
  | { kind: "user"; key: string; text: string; waiting?: boolean }
  | { kind: "tools"; key: string; tools: ToolItem[] }
  | { kind: "skill"; key: string; skill: string; file: string; change: SkillChangeKind }
  | { kind: "delegated"; key: string; childRunId: string; employeeId: string; task: string; asked: boolean; handoff: boolean }
  | { kind: "requested"; key: string; requestId: string; personId: string; reqKind: RequestKind; message: string }
  | { kind: "proposed"; key: string; proposalId: string; name: string; title: string }
  | { kind: "visual"; key: string; id: string; title: string }
  | { kind: "result"; key: string; ok: boolean; text: string };
export type ToolItem = { key: string; interrupted?: boolean; id: string; tool: string; brief: string; result: { ok: boolean; brief: string } | null };

/** Fold raw events into display items: pair tool calls with results, group consecutive tools. A message you sent while
 *  the employee worked reads where they took it (its `heard`), as Claude Code shows a queued message once it goes in;
 *  until then it waits at the end. One from an older build, with no id, reads where it was sent. A failed result is
 *  kept only while it is how the reply stands: once the employee starts again, speaks, takes a step or ends again (a
 *  limit turned an attempt away and the next one got through), it is left out. */
export function toItems(events: RunEvent[]): TranscriptItem[] {
  const out: TranscriptItem[] = [];
  const toolIndex = new Map<string, ToolItem>();
  const sent = new Map(events.flatMap((ev) => (ev.type === "user" && ev.id ? [[ev.id, ev.text] as const] : [])));
  const heard = new Set(events.flatMap((ev) => (ev.type === "heard" ? [ev.id] : [])));
  let stands = events.length - 1;
  while (stands >= 0 && !["attempt", "init", "text", "toolCall", "result"].includes(events[stands].type)) stands--;
  events.forEach((ev, i) => {
    const key = `e${i}`;
    switch (ev.type) {
      case "attempt":
        for (const t of toolIndex.values()) if (!t.result) t.interrupted = true;
        toolIndex.clear();
        break;
      case "skillLoaded": out.push({ kind: "loaded", key, skill: ev.skill, file: ev.file }); break;
      case "taskStarted": out.push({ kind: "task", key, id: ev.taskId }); break;
      case "text": out.push({ kind: "text", key, text: ev.text }); break;
      case "user": if (!ev.id) out.push({ kind: "user", key, text: ev.text }); break;
      case "heard": { const text = sent.get(ev.id); if (text !== undefined) out.push({ kind: "user", key, text }); break; }
      case "textDelta": case "init": case "stderr": break;
      case "toolCall": {
        const t: ToolItem = { key, id: ev.id, tool: ev.tool, brief: ev.brief, result: null };
        toolIndex.set(ev.id, t);
        const last = out[out.length - 1];
        if (last && last.kind === "tools") last.tools.push(t);
        else out.push({ kind: "tools", key, tools: [t] });
        break;
      }
      case "toolResult": {
        const t = toolIndex.get(ev.id);
        if (t) t.result = { ok: ev.ok, brief: ev.brief };
        break;
      }
      case "skillChanged": out.push({ kind: "skill", key, skill: ev.skill, file: ev.file, change: ev.change }); break;
      case "delegated": out.push({ kind: "delegated", key, childRunId: ev.childRunId, employeeId: ev.employeeId, task: ev.task, asked: false, handoff: false }); break;
      case "asked": out.push({ kind: "delegated", key, childRunId: ev.childRunId, employeeId: ev.employeeId, task: ev.question, asked: true, handoff: !!ev.task }); break;
      case "requested": out.push({ kind: "requested", key, requestId: ev.requestId, personId: ev.personId, reqKind: ev.kind, message: ev.message }); break;
      case "proposedHire": out.push({ kind: "proposed", key, proposalId: ev.proposalId, name: ev.name, title: ev.title }); break;
      case "visual": out.push({ kind: "visual", key, id: ev.id, title: ev.title }); break;
      case "result": if (ev.ok || i === stands) out.push({ kind: "result", key, ok: ev.ok, text: ev.text }); break;
      case "taskProgress": case "taskEnded": break;
      default: { const never: never = ev; void never; }
    }
  });
  for (const [id, text] of sent) if (!heard.has(id)) out.push({ kind: "user", key: `w${id}`, text, waiting: true });
  return out;
}

/** Keep every employee update in order. A queued message splits the
 * conversation only when the employee acknowledges it. */
export type Part = { said: string | null; items: TranscriptItem[] };

export function partsOf(events: TranscriptItem[]): Part[] {
  const parts: Part[] = [{ said: null, items: [] }];
  for (const it of events) {
    if (it.kind !== "user") parts[parts.length - 1].items.push(it);
    else if (!it.waiting) parts.push({ said: it.text, items: [] });
  }
  return parts;
}

/** Only allowlisted metadata belongs in the diagnostic disclosure. */
export function diagnosticsOf(events: RunEvent[]): string[] {
  const lines: string[] = [];
  for (const ev of events) {
    if (ev.type === "attempt") lines.push(`Attempt ${ev.number} · ${ev.harness === "claude" ? "Claude Code" : "Codex"} · Session ${ev.session}`);
    if (ev.type === "init") lines.push(`Model ${ev.model}`);
    if (ev.type === "stderr") lines.push("Additional diagnostics saved locally");
  }
  return lines;
}

/** Providers may repeat one error as assistant text, result, summary and
 * run error. Keep distinct reports and warnings in their original order. */
export function closingOf(items: TranscriptItem[], summary: string | null, error: string | null) {
  const spoken = new Set(items.flatMap((it) => it.kind === "text" ? [it.text.trim()] : []));
  const errors = new Set(items.flatMap((it) => it.kind === "result" && !it.ok ? [it.text.trim()] : []));
  const report = summary?.trim();
  const failure = error?.trim();
  return {
    report: report && !spoken.has(report) && !errors.has(report) && report !== failure ? report : null,
    error: failure && !spoken.has(failure) && !errors.has(failure) ? failure : null,
    showResult: (text: string) => !spoken.has(text.trim()),
  };
}
