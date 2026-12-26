import { useCallback, useEffect, useRef, useState } from "react";
import { call, errorMessage, listening, subscribe } from "../api/client";
import type { Conversations, Employee, EventName, Events, Harness, HireProposal, ModelOption, OrgSnapshot, Run, UsageLimits } from "../api/types";
import { createStore, useStore } from "./store";
import { applyEvents, liveRunOf, loadTurns, updateTurn, type LiveRun } from "./runs";
import { heldLabel } from "./format";
import { inOrder } from "./inOrder";
import { toast } from "./toasts";

export type Query<T> = { data: T | undefined; error: string | null; loading: boolean; reload: () => void; set: (v: T) => void };

/** Which of an event's firings a query refetches for; every one of an event left out. */
export type Only = { [E in EventName]?: (payload: Events[E]) => boolean };

/** The last answer of each query that asked to `keep` it. */
const kept = new Map<string, unknown>();

/** Fetch with `fn` whenever `deps` (plain values) change, refetching (debounced, keeping stale data) when any of `events`
 *  fires, or only for the firings `only` picks. With `keep`, the query's name, its last answer shows at once the next
 *  time a screen asks, while a new one loads. */
export function useQuery<T>(fn: () => Promise<T>, deps: unknown[], events: EventName[] = [], { only = {}, keep }: { only?: Only; keep?: string } = {}): Query<T> {
  const depKey = JSON.stringify(deps);
  const keepKey = keep && `${keep}:${depKey}`;
  const last = keepKey ? kept.get(keepKey) as T | undefined : undefined;
  const [result, setResult] = useState<{ key: string; data?: T; error: string | null; loading: boolean }>({
    key: depKey, data: last, error: null, loading: true,
  });
  const latest = useRef({ fn, depKey, only });
  latest.current = { fn, depKey, only };
  const [reads] = useState(inOrder);
  const load = useCallback(() => {
    if (latest.current.depKey !== depKey) return;
    const n = reads.ask();
    const mine = () => latest.current.depKey === depKey;
    setResult((r) => r.key === depKey ? { ...r, loading: true } : { key: depKey, data: keepKey ? kept.get(keepKey) as T | undefined : undefined, loading: true, error: null });
    latest.current.fn().then(
      (data) => {
        if (!mine() || !reads.take(n)) return;
        if (keepKey) kept.set(keepKey, data);
        setResult({ key: depKey, data, error: null, loading: !reads.newest(n) });
      },
      (e) => { if (mine() && reads.fail(n)) setResult((r) => ({ ...r, error: errorMessage(e), loading: false })); },
    );
  }, [depKey, keepKey, reads]);
  const reload = useCallback(() => { reads.drop(); load(); }, [load, reads]);
  const set = useCallback((data: T) => {
    // A delayed save from a previous selection must not cancel the new read.
    if (latest.current.depKey !== depKey) return;
    reads.ask();
    reads.drop();
    if (keepKey) kept.set(keepKey, data);
    setResult({ key: depKey, data, error: null, loading: false });
  }, [depKey, keepKey, reads]);

  useEffect(load, [load]);

  const evKey = events.join(",");
  useEffect(() => {
    if (!evKey) return;
    let t: number | undefined;
    const kick = () => { window.clearTimeout(t); t = window.setTimeout(load, 120); };
    const on = <E extends EventName>(e: E) => subscribe(e, (payload) => { if (latest.current.only[e]?.(payload) ?? true) kick(); });
    const offs = evKey.split(",").map((e) => on(e as EventName));
    return () => { window.clearTimeout(t); offs.forEach((o) => o()); };
  }, [evKey, load]);

  const current = result.key === depKey;
  return { data: current ? result.data : last, error: current ? result.error : null, loading: !current || result.loading, reload, set };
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
const orgReads = inOrder();

function readOrg() {
  const n = orgReads.ask();
  call("org").then(
    (snap) => { if (orgReads.take(n)) org.set({ snap, error: null }); },
    (e) => { if (orgReads.fail(n)) org.set({ snap: org.get().snap, error: errorMessage(e) }); },
  );
}

/** Rereads the team, dropping the reads already on their way, which may predate a change of yours. */
export function refreshOrg() {
  orgReads.drop();
  readOrg();
}
function wireOrg() {
  if (orgWired) return;
  orgWired = true;
  let t: number | undefined;
  const kick = () => { window.clearTimeout(t); t = window.setTimeout(readOrg, 80); };
  subscribe("org:changed", kick);
  subscribe("run:updated", kick);
  subscribe("request:updated", kick);
  refreshOrg();
}

export function useOrg(): OrgState {
  useEffect(wireOrg, []);
  return useStore(org);
}

/** The employee as the office last had them, for a save that waits its turn outside any component. */
export const employeeNow = (id: string) => org.get().snap?.employees.find((e) => e.id === id);

/** Shows a saved employee everywhere at once, ahead of the reread that confirms it. */
export function employeeSaved(saved: Employee) {
  const { snap, error } = org.get();
  if (snap) org.set({ snap: { ...snap, employees: snap.employees.map((e) => (e.id === saved.id ? { ...e, ...saved } : e)) }, error });
  refreshOrg();
}

// ---------------------------------------------------------------- conversations (shared)

type ConversationsState = { data: Conversations | null; error: string | null };
const conversations = createStore<ConversationsState>({ data: null, error: null });
let conversationsWired = false;
const conversationReads = inOrder();

/** The threads you marked done that the office is still filing. */
const filing = new Set<string>();

const withoutFiling = (data: Conversations): Conversations => filing.size
  ? { ...data, threads: data.threads.filter((t) => !filing.has(t.root.id)), inbox: data.inbox.filter((id) => !filing.has(id)) }
  : data;

/** Takes the threads you marked done out of every conversation at once, while `file` has the office file them. Nothing
 *  read meanwhile brings one back; the reread at the end does, if it could not be filed. */
export async function fileConversations<T>(rootIds: string[], file: () => Promise<T>): Promise<T> {
  rootIds.forEach((id) => filing.add(id));
  const { data } = conversations.get();
  if (data) conversations.set({ data: withoutFiling(data), error: null });
  try {
    return await file();
  } finally {
    rootIds.forEach((id) => filing.delete(id));
    refreshConversations();
  }
}

function readConversations() {
  const n = conversationReads.ask();
  call("conversations").then(
    (data) => { if (conversationReads.take(n)) conversations.set({ data: withoutFiling(data), error: null }); },
    (e) => { if (conversationReads.fail(n)) conversations.set({ data: conversations.get().data, error: errorMessage(e) }); },
  );
}

/** Rereads every conversation, dropping the reads already on their way, which may predate a change of yours. */
export function refreshConversations() {
  conversationReads.drop();
  readConversations();
}
function wireConversations() {
  if (conversationsWired) return;
  conversationsWired = true;
  let t: number | undefined;
  const kick = () => { window.clearTimeout(t); t = window.setTimeout(readConversations, 120); };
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
  subscribe("proposal:updated", (p) => {
    const cur = proposals.get() ?? [];
    proposals.set(cur.some((x) => x.id === p.id) ? cur.map((x) => (x.id === p.id ? p : x)) : [p, ...cur]);
  });
  void loadProposals();
}

async function loadProposals() {
  await listening("proposal:updated");
  for (const delay of [0, 500, 2000]) {
    if (delay) await new Promise((resolve) => window.setTimeout(resolve, delay));
    try {
      const rows = await call("proposals");
      // Updates received while loading take precedence over the initial snapshot.
      const updates = new Map(proposals.get()?.map((p) => [p.id, p]));
      const merged = rows.map((p) => {
        const latest = updates.get(p.id);
        updates.delete(p.id);
        return latest ?? p;
      });
      proposals.set([...updates.values(), ...merged]);
      return;
    } catch (e) {
      if (delay === 2000) toast(errorMessage(e), "err");
    }
  }
}
/** Every hire proposal, newest first, kept current by `proposal:updated`. `null` until loaded. */
export function useProposals(): HireProposal[] | null {
  useEffect(wireProposals, []);
  return useStore(proposals);
}

// ---------------------------------------------------------------- usage limits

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

/** The wait shown on a queued run, both in its conversation and under its schedule. */
export function useHeld(runId: string): string | null {
  const { data } = useQuery(() => call("queue_hold", { runId }), [runId], ["usage:updated", "org:changed"]);
  const now = useNow(60_000);
  return data && Date.parse(data.until) > now ? heldLabel(data.until, data.rateLimit, new Date(now)) : null;
}

// ---------------------------------------------------------------- live runs

export type Conversation = { turns: LiveRun[] | null; error: string | null; reload: () => void; appendRun: (r: Run) => void };

const detail = (runId: string) => call("run_detail", { runId }).then(liveRunOf);

/** The conversations you left last, newest last, as they stood. */
const left = new Map<string, LiveRun[]>();
/** How many of them are kept. */
const LEFT = 8;

/** Keeps a conversation as you leave it, without the words still being typed, which its next read starts again. */
function leave(rootId: string, turns: LiveRun[]) {
  left.delete(rootId);
  left.set(rootId, turns.map((t) => (t.live ? { ...t, live: "" } : t)));
  if (left.size > LEFT) left.delete(left.keys().next().value!);
}

/** Subscribe before reading the thread. If streaming overlaps a snapshot, read
 *  just the affected turns again once quiet. Replaying the same event batch on
 *  top of a transcript can duplicate tool calls and messages. One you come back
 *  to shows as you left it until it is read. */
export function useThread(rootId: string): Conversation {
  const [snapshot, setSnapshot] = useState<{ root: string; turns: LiveRun[] | null; error: string | null }>({
    root: rootId, turns: left.get(rootId) ?? null, error: null,
  });
  const latest = useRef(snapshot);
  latest.current = snapshot;
  const [attempt, setAttempt] = useState(0);
  const reload = useCallback(() => setAttempt((n) => n + 1), []);
  const appendRun = useCallback((run: Run) => {
    setSnapshot((s) => s.root === rootId && s.turns && !s.turns.some((x) => x.run.id === run.id) ? { ...s, turns: updateTurn(s.turns, rootId, run) } : s);
  }, [rootId]);

  useEffect(() => {
    let active = true;
    let loading = true;
    let timer: number | undefined;
    const arrivals = new Map<string, Run>();
    const changed = new Set<string>();
    const streaming = new Map<string, string>();
    let revision = 0;
    const fail = (e: unknown) => {
      if (active) setSnapshot((s) => ({ root: rootId, turns: s.root === rootId ? s.turns : null, error: errorMessage(e) }));
    };
    const reconcile = () => {
      const ticket = ++revision;
      window.clearTimeout(timer);
      timer = window.setTimeout(() => {
        void loadTurns([...changed], detail).then((fresh) => {
          if (!active || ticket !== revision) return;
          changed.clear();
          const byId = new Map(fresh.map((r) => [r.run.id, r]));
          setSnapshot((s) => {
            if (!s.turns || s.root !== rootId) return s;
            return { ...s, turns: s.turns.map((r) => {
              const saved = byId.get(r.run.id);
              if (!saved) return r;
              // Live deltas are intentionally absent from on-disk replay.
              return saved.run.state === "running" ? { ...saved, live: r.live } : saved;
            }) };
          });
        }, (e) => { if (ticket === revision) fail(e); });
      }, 250);
    };
    const offRun = subscribe("run:updated", (r) => {
      if (loading) {
        arrivals.set(r.id, r);
        changed.add(r.id);
        return;
      }
      if (changed.size) {
        const parent = r.kind.type === "delegated" || r.kind.type === "asked" ? r.kind.parentRunId : r.id;
        if (changed.has(r.id) || changed.has(parent)) reconcile();
      }
      setSnapshot((s) => {
        if (!s.turns || s.root !== rootId) return s;
        const turns = updateTurn(s.turns, rootId, r);
        return turns === s.turns ? s : { ...s, turns };
      });
    });
    const offEv = subscribe("run:event", ({ runId, events }) => {
      if (loading) {
        changed.add(runId);
        for (const event of events) {
          if (event.type === "textDelta") streaming.set(runId, (streaming.get(runId) ?? "") + event.text);
          if (event.type === "text" || event.type === "result" || event.type === "attempt") streaming.delete(runId);
        }
        return;
      }
      if (changed.has(runId)) reconcile();
      setSnapshot((s) => {
        if (!s.turns || s.root !== rootId || !s.turns.some((r) => r.run.id === runId)) return s;
        return { ...s, turns: s.turns.map((r) => r.run.id === runId ? applyEvents(r, events) : r) };
      });
    });
    async function read() {
      await Promise.all([listening("run:updated"), listening("run:event")]);
      if (!active) return;
      const thread = await call("thread", { runId: rootId });
      if (!active) return;
      let turns = await loadTurns([thread.root.id, ...thread.replies.map((r) => r.id)], detail);
      if (!active) return;
      for (const r of arrivals.values()) turns = updateTurn(turns, rootId, r);
      arrivals.clear();
      const relevant = new Set(turns.map((t) => t.run.id));
      for (const id of changed) if (!relevant.has(id)) changed.delete(id);
      turns = turns.map((t) => {
        // A running turn may already include a batch the backend has yet to emit.
        if (t.run.state !== "running") return t;
        changed.add(t.run.id);
        return { ...t, live: streaming.get(t.run.id) ?? "" };
      });
      streaming.clear();
      loading = false;
      setSnapshot({ root: rootId, turns, error: null });
      if (changed.size) reconcile();
    }
    const stop = () => { active = false; offRun(); offEv(); window.clearTimeout(timer); };
    // Stop buffering office events if the initial snapshot failed. Reload resubscribes.
    void read().catch((e) => { fail(e); stop(); });
    return () => {
      stop();
      const { root, turns } = latest.current;
      if (root === rootId && turns) leave(rootId, turns);
    };
  }, [rootId, attempt]);

  const current = snapshot.root === rootId;
  return { turns: current ? snapshot.turns : left.get(rootId) ?? null, error: current ? snapshot.error : null, reload, appendRun };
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
