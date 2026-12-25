import type { RequestKind, RunEvent, SkillChangeKind } from "../api/types";

export type TranscriptItem =
  | { kind: "task"; key: string; id: string }
  | { kind: "loaded"; key: string; skill: string; file: string }
  | { kind: "text"; key: string; text: string }
  | { kind: "progress"; key: string; text: string }
  | { kind: "user"; key: string; text: string; waiting?: boolean }
  | { kind: "tools"; key: string; tools: ToolItem[] }
  | { kind: "skill"; key: string; skill: string; file: string; change: SkillChangeKind }
  | { kind: "delegated"; key: string; childRunId: string; employeeId: string; task: string; asked: boolean; handoff: boolean }
  | { kind: "requested"; key: string; requestId: string; personId: string; reqKind: RequestKind; message: string }
  | { kind: "proposed"; key: string; proposalId: string; name: string; title: string }
  | { kind: "visual"; key: string; id: string; title: string }
  | { kind: "result"; key: string; ok: boolean; text: string };
export type ToolItem = { key: string; interrupted?: boolean; id: string; tool: string; brief: string; result: { ok: boolean; brief: string } | null };

/** The results that answered a helper's notice and were followed by the answer to a later one, by index: what they said
 *  was progress ("two of five are done"), which the later answer stands in for, as it does in the run's report (Rust
 *  `merge_outcome`). A failed or empty answer stands in for nothing, and a message's answer ends the run of them. */
function supersededNotices(events: RunEvent[]): Set<number> {
  const out = new Set<number>();
  let latest = -1;
  events.forEach((ev, i) => {
    if (ev.type !== "result") return;
    if (!ev.notice) latest = -1;
    else if (ev.ok && ev.text.trim()) {
      if (latest >= 0) out.add(latest);
      latest = i;
    }
  });
  return out;
}

/** Fold raw events into display items: pair tool calls with results, group consecutive tools. A message you sent while
 *  the employee worked reads where they took it (its `heard`), as Claude Code shows a queued message once it goes in;
 *  until then it waits at the end. One from an older build, with no id, reads where it was sent. A failed result is
 *  kept only while it is how the reply stands: once the employee starts again, speaks, takes a step or ends again (a
 *  limit turned an attempt away and the next one got through), it is left out. What the employee said in answer to a
 *  helper's notice is progress once the answer to a later notice follows it: it goes with the work, not the reply. So does a
 *  message held back, which the next one replaces. */
export function toItems(events: RunEvent[]): TranscriptItem[] {
  const out: TranscriptItem[] = [];
  const toolIndex = new Map<string, ToolItem>();
  const sent = new Map(events.flatMap((ev) => (ev.type === "user" && ev.id ? [[ev.id, ev.text] as const] : [])));
  const heard = new Set(events.flatMap((ev) => (ev.type === "heard" ? [ev.id] : [])));
  let stands = events.length - 1;
  while (stands >= 0 && !["attempt", "init", "text", "toolCall", "result"].includes(events[stands].type)) stands--;
  // Each event's turn, by the index of the result that ends it (-1 while it runs).
  const superseded = supersededNotices(events);
  const endsAt: number[] = [];
  for (let i = events.length - 1, next = -1; i >= 0; i--) {
    if (events[i].type === "result") next = i;
    endsAt[i] = next;
  }
  events.forEach((ev, i) => {
    const key = `e${i}`;
    switch (ev.type) {
      case "attempt":
        for (const t of toolIndex.values()) if (!t.result) t.interrupted = true;
        toolIndex.clear();
        break;
      case "skillLoaded": out.push({ kind: "loaded", key, skill: ev.skill, file: ev.file }); break;
      case "taskStarted": out.push({ kind: "task", key, id: ev.taskId }); break;
      case "text": out.push({ kind: superseded.has(endsAt[i]) ? "progress" : "text", key, text: ev.text }); break;
      case "heldBack":
        for (let j = out.length - 1, it = out[j]; it?.kind === "text"; it = out[--j]) out[j] = { ...it, kind: "progress" };
        break;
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

/** `text` is one of `report`'s blocks (text between blank lines), or the whole of it. */
export const holds = (report: string, text: string) => !!text.trim() && `\n\n${report.trim()}\n\n`.includes(`\n\n${text.trim()}\n\n`);

/** What of `report` the transcript has not said: the report without each of its blocks (text between blank lines) that
 *  one of `said` already is. A report joins its turns' answers and OmegaStar's notes with blank lines, so the answers go
 *  and the notes stay. Null when nothing is left. */
export function unsaid(report: string, said: Iterable<string>): string | null {
  let rest = `\n\n${report.trim()}\n\n`;
  const longestFirst = [...new Set([...said].map((t) => t.trim()).filter(Boolean))].sort((a, b) => b.length - a.length);
  for (const t of longestFirst) {
    const block = `\n\n${t}\n\n`;
    for (let at = rest.indexOf(block); at >= 0; at = rest.indexOf(block)) rest = `${rest.slice(0, at)}\n\n${rest.slice(at + block.length)}`;
  }
  return rest.replace(/\n{3,}/g, "\n\n").trim() || null;
}

/** Providers may repeat one error as assistant text, result, summary and
 * run error. Keep distinct reports and warnings in their original order. A report the transcript already said, in part
 * or whole, shows only what it did not. */
export function closingOf(items: TranscriptItem[], summary: string | null, error: string | null) {
  const spoken = new Set(items.flatMap((it) => it.kind === "text" || it.kind === "progress" ? [it.text.trim()] : []));
  const errors = new Set(items.flatMap((it) => it.kind === "result" && !it.ok ? [it.text.trim()] : []));
  const report = summary?.trim();
  const failure = error?.trim();
  return {
    report: report && !errors.has(report) && report !== failure ? unsaid(report, spoken) : null,
    error: failure && !spoken.has(failure) && !errors.has(failure) ? failure : null,
    showResult: (text: string) => !spoken.has(text.trim()),
  };
}
