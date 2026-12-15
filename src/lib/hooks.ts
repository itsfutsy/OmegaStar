import { useCallback, useEffect, useRef, useState } from "react";
import { call, errorMessage, subscribe } from "../api/client";
import type { Conversations, EventName, Harness, HireProposal, ModelOption, OrgSnapshot, Run, UsageLimits } from "../api/types";
import { createStore, useStore } from "./store";
import { applyChild, applyEvents, applyRun, emptyLiveRun, isChildOf, liveRunOf, type LiveRun } from "./runs";
import { toast } from "./toasts";

export type Query<T> = { data: T | undefined; error: string | null; loading: boolean; reload: () => void; set: (v: T) => void };

/** Fetch with `fn` whenever `deps` (plain values) change, refetching (debounced, keeping stale data) when any of `events` fires. */
export function useQuery<T>(fn: () => Promise<T>, deps: unknown[], events: EventName[] = []): Query<T> {
  const [data, setData] = useState<T | undefined>(undefined);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const fnRef = useRef(fn);
  fnRef.current = fn;
  const seq = useRef(0);

  const load = useCallback(() => {
    const n = ++seq.current;
    setLoading(true);
    fnRef.current().then(
      (v) => { if (n === seq.current) { setData(v); setError(null); setLoading(false); } },
      (e) => { if (n === seq.current) { setError(errorMessage(e)); setLoading(false); } },
    );
  }, []);

  const depKey = JSON.stringify(deps);
  useEffect(() => {
    setData(undefined);
    load();
  }, [depKey, load]);

  const evKey = events.join(",");
  useEffect(() => {
    if (!evKey) return;
    let t: number | undefined;
    const kick = () => { window.clearTimeout(t); t = window.setTimeout(load, 120); };
    const offs = evKey.split(",").map((e) => subscribe(e as EventName, kick));
    return () => { window.clearTimeout(t); offs.forEach((o) => o()); };
  }, [evKey, load]);

  return { data, error, loading, reload: load, set: setData };
}

// ---------------------------------------------------------------- models

const lastModels: Partial<Record<Harness, ModelOption[]>> = {};

/** A harness's model list, asked for again each time a picker opens so a newly released model turns up;
 *  that harness's last answer shows meanwhile. `failed`: it gave no list and there is no earlier one. */
export function useModels(harness: Harness): { models: ModelOption[] | undefined; failed: boolean } {
  const q = useQuery(() => call("models", { harness }).then((m) => (lastModels[harness] = m)), [harness]);
  const last = lastModels[harness];
  return { models: q.data ?? last, failed: q.error !== null && last === undefined };
}

/** The office's default harness, Claude Code until settings load. */
export function useOfficeHarness(): Harness {
  return useQuery(() => call("settings"), [], ["org:changed"]).data?.harness ?? "claude";
}

// ---------------------------------------------------------------- org (shared)

type OrgState = { snap: OrgSnapshot | null; error: string | null };
const org = createStore<OrgState>({ snap: null, error: null });
let orgWired = false;
let orgSeq = 0;

export function refreshOrg() {
  const n = ++orgSeq;
  call("org").then(
    (snap) => { if (n === orgSeq) org.set({ snap, error: null }); },
    (e) => { if (n === orgSeq) org.set({ snap: org.get().snap, error: errorMessage(e) }); },
  );
}
function wireOrg() {
  if (orgWired) return;
  orgWired = true;
  let t: number | undefined;
  const kick = () => { window.clearTimeout(t); t = window.setTimeout(refreshOrg, 80); };
  subscribe("org:changed", kick);
  subscribe("run:updated", kick);
  subscribe("request:updated", kick);
  refreshOrg();
}

export function useOrg(): OrgState {
  useEffect(wireOrg, []);
  return useStore(org);
}

// ---------------------------------------------------------------- conversations (shared)

type ConversationsState = { data: Conversations | null; error: string | null };
const conversations = createStore<ConversationsState>({ data: null, error: null });
let conversationsWired = false;
let conversationsSeq = 0;

/** Takes a thread you just marked done out of every conversation at once, ahead of the reread that confirms it.
 *  A reread already on its way is dropped, so it cannot bring the thread back. */
export function dropConversation(rootId: string) {
  const { data } = conversations.get();
  if (!data) return;
  conversationsSeq++;
  conversations.set({ data: { ...data, threads: data.threads.filter((t) => t.root.id !== rootId), inbox: data.inbox.filter((id) => id !== rootId) }, error: null });
}

/** Rereads every conversation. */
export function refreshConversations() {
  const n = ++conversationsSeq;
  call("conversations").then(
    (data) => { if (n === conversationsSeq) conversations.set({ data, error: null }); },
    (e) => { if (n === conversationsSeq) conversations.set({ data: conversations.get().data, error: errorMessage(e) }); },
  );
}
function wireConversations() {
  if (conversationsWired) return;
  conversationsWired = true;
  let t: number | undefined;
  const kick = () => { window.clearTimeout(t); t = window.setTimeout(refreshConversations, 120); };
  subscribe("run:updated", kick);
  subscribe("org:changed", kick);
  refreshConversations();
}

/** Every conversation across the office, for the Inbox, the sidebar and the conversation screen; one read shared by
 *  every reader. */
export function useConversations(): ConversationsState {
  useEffect(wireConversations, []);
  return useStore(conversations);
}

// ---------------------------------------------------------------- hire proposals (shared)

const proposals = createStore<HireProposal[] | null>(null);
let proposalsWired = false;

function wireProposals() {
  if (proposalsWired) return;
  proposalsWired = true;
  call("proposals").then(proposals.set, () => {});
  subscribe("proposal:updated", (p) => {
    const cur = proposals.get() ?? [];
    proposals.set(cur.some((x) => x.id === p.id) ? cur.map((x) => (x.id === p.id ? p : x)) : [p, ...cur]);
  });
}
/** Every hire proposal, newest first, kept current by `proposal:updated`. `null` until loaded. */
export function useProposals(): HireProposal[] | null {
  useEffect(wireProposals, []);
  return useStore(proposals);
}

// ---------------------------------------------------------------- usage limits

/** Claude subscription usage, kept current by `usage:updated`. `refresh` probes now. */
export function useUsage(): { usage: UsageLimits | null; refreshing: boolean; refresh: () => void } {
  const [usage, setUsage] = useState<UsageLimits | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  useEffect(() => {
    let alive = true;
    call("usage_limits").then((u) => { if (alive) setUsage((cur) => cur ?? u); }, () => {});
    const off = subscribe("usage:updated", (u) => setUsage(u));
    return () => { alive = false; off(); };
  }, []);
  const refresh = useCallback(() => {
    setRefreshing(true);
    call("refresh_usage").then(setUsage, (e) => toast(errorMessage(e), "err")).finally(() => setRefreshing(false));
  }, []);
  return { usage, refreshing, refresh };
}

// ---------------------------------------------------------------- live runs

type LiveRuns = { runs: LiveRun[] | null; error: string | null; reload: () => void; appendRun: (r: Run) => void };

/**
 * Runs with their transcripts, kept current by `run:updated` and `run:event`. `load` lists them; `belongs`
 * admits runs that arrive later, so a new turn of a conversation joins as soon as it is created.
 */
function useLiveRuns(load: () => Promise<LiveRun[]>, belongs: (r: Run) => boolean, deps: unknown[]): LiveRuns {
  const [runs, setRuns] = useState<LiveRun[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const seq = useRef(0);
  const loadRef = useRef(load);
  loadRef.current = load;
  const belongsRef = useRef(belongs);
  belongsRef.current = belongs;

  const reload = useCallback(() => {
    const n = ++seq.current;
    loadRef.current().then(
      (rs) => { if (n === seq.current) { setRuns(rs); setError(null); } },
      (e) => { if (n === seq.current) setError(errorMessage(e)); },
    );
  }, []);

  const depKey = JSON.stringify(deps);
  useEffect(() => {
    setRuns(null);
    setError(null);
    reload();
  }, [depKey, reload]);

  const appendRun = useCallback((r: Run) => {
    setRuns((rs) => (rs && !rs.some((x) => x.run.id === r.id) ? [...rs, emptyLiveRun(r)] : rs));
  }, []);

  useEffect(() => {
    const offRun = subscribe("run:updated", (r) => {
      setRuns((rs) => {
        if (!rs) return rs;
        const i = rs.findIndex((x) => x.run.id === r.id);
        if (i >= 0) return rs.map((x, j) => (j === i ? applyRun(x, r) : x));
        if (belongsRef.current(r)) return [...rs, emptyLiveRun(r)];
        return rs.some((x) => isChildOf(r, x.run.id)) ? rs.map((x) => (isChildOf(r, x.run.id) ? applyChild(x, r) : x)) : rs;
      });
    });
    const offEv = subscribe("run:event", (p) => {
      setRuns((rs) => (rs && rs.some((x) => x.run.id === p.runId) ? rs.map((x) => (x.run.id === p.runId ? applyEvents(x, p.events) : x)) : rs));
    });
    return () => { offRun(); offEv(); };
  }, []);

  return { runs, error, reload, appendRun };
}

const details = (ids: string[]) => Promise.all(ids.map((runId) => call("run_detail", { runId }).then(liveRunOf)));

/** One run with its live transcript, sub-agents and the runs it handed work to. */
export function useRunDetail(runId: string): LiveRun | null {
  const { runs } = useLiveRuns(() => details([runId]), () => false, [runId]);
  return runs?.[0] ?? null;
}

export type Conversation = { turns: LiveRun[] | null; error: string | null; reload: () => void; appendRun: (r: Run) => void };

/** A thread as a conversation: the report (or your first message) first, then every reply, and every answer a
 *  colleague brought back into it. A turn that comes later joins as it is created. */
export function useThread(rootId: string): Conversation {
  const { runs, ...rest } = useLiveRuns(
    () => call("thread", { runId: rootId }).then((t) => details([t.root.id, ...t.replies.map((r) => r.id)])),
    (r) => r.id === rootId || (r.kind.type === "reply" && r.kind.toRunId === rootId) || (r.kind.type === "answered" && r.kind.thread === rootId),
    [rootId],
  );
  return { turns: runs, ...rest };
}

// ---------------------------------------------------------------- forms

/**
 * A form's edits over `base`, the saved value. Outside changes to `base` (say, an "Always allow"
 * elsewhere) flow in while the form is clean; once you have edited it, yours are kept until saved or discarded.
 */
export function useDraft<T extends object>(base: T) {
  const [draft, setDraft] = useState(base);
  const [seen, setSeen] = useState(base);
  const same = (a: T, b: T) => JSON.stringify(a) === JSON.stringify(b);
  if (seen !== base) {
    setSeen(base);
    if (same(draft, seen)) setDraft(base);
  }
  const set = useCallback(<K extends keyof T>(k: K, v: T[K]) => setDraft((d) => ({ ...d, [k]: v })), []);
  return { draft, setDraft, set, dirty: !same(draft, base), reset: () => setDraft(base) };
}

// ---------------------------------------------------------------- small utilities

export function useNow(intervalMs = 1000, enabled = true): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!enabled) return;
    const h = window.setInterval(() => setNow(Date.now()), intervalMs);
    return () => window.clearInterval(h);
  }, [intervalMs, enabled]);
  return now;
}
