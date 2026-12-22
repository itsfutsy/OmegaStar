import { Fragment, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { call, errorMessage } from "../api/client";
import type { Alert, BriefRow, Card, CardReply, CardRoutine, EmployeeView, HireProposal, NewAttachment, OrgSnapshot, PersonView, Run, Thread } from "../api/types";
import { askAboutCard, askAboutCards, usePendingAnswers } from "../lib/cardAnswers";
import { saveEdit, savingEdit } from "../lib/cardEdits";
import type { CardDecision, Decision, Group } from "../lib/decisions";
import { dateLong, firstName, listNames, plural, shortAge, taskLabel, threadTitle, whenInline } from "../lib/format";
import { useQuery, useThread } from "../lib/hooks";
import { lastMoved, useMarkSeen } from "../lib/marks";
import { navigate, openChat, openMember } from "../lib/router";
import { toolName } from "../lib/rules";
import { toast } from "../lib/toasts";
import { activityAt, archivable, askedAbout, askedText, didNotFinish, isLive, isOpen, isTeamWeek, latestFinished, leadOf, reviewResponsibilities, rowThreads, STREAK, threadBusy, threadFocus, wasArchived, type OpenCard } from "../lib/threads";
import { asksWhat, routineOf, saidLines, weekAsks, yesFor } from "../lib/teamWeek";
import { kindNames } from "../lib/workTitle";
import { BlockedCard } from "../components/BlockedCard";
import { Icon, LogoMark, type IconName } from "../components/Icon";
import { Markdown } from "../components/Markdown";
import { ProposalActions, ProposalRecord, hireTitle } from "../components/ProposalCard";
import { extendeeName, pickedWay, wayOptions } from "../components/HireWays";
import { Avatar, tipWhenCut } from "../components/ui";
import { CardImages } from "../components/conversation/CardImages";
import { CardLink, webUrl } from "../components/conversation/CardLink";
import { CardList, CardProposal, CardText, CardView, CardWork, ChoiceRows, keepFocus } from "../components/conversation/CardView";
import { lines } from "../components/conversation/RowHistory";
import { ThreadView, useRetry } from "../components/conversation/ThreadView";
import { WeekRows } from "../components/conversation/WeekRows";
import { WhatIChanged } from "../components/conversation/WhatIChanged";
import type { Item } from "../components/conversation/useStatuses";
import { sentence } from "./settings/rows";

// ---------------------------------------------------------------- the model: what each row is and needs

/** What an item needs from you, in one word. */
export type Word = "Hire" | "Decide" | "Approve" | "Do" | "Answer" | "Know" | "Reply" | "Failed";
export const WORDS: Word[] = ["Hire", "Decide", "Approve", "Do", "Answer", "Know", "Reply", "Failed"];

/** One row of the list: something OmegaStar itself needs you for, a hire proposal, a decision (with the group of one
 *  employee's cards it is in), a run holding cards you parked, or a line of the Archive under its day. */
export type Row =
  | { kind: "alert"; id: string; a: Alert }
  | { kind: "hire"; id: string; p: HireProposal }
  | { kind: "decision"; id: string; d: Decision<Item>; group: Group<Item> | null }
  | { kind: "parked"; id: string; run: Run }
  | { kind: "archived"; id: string; item: Item; day: string };

/** What an Inbox entry can do to the threads it is about. */
export type ItemActions = {
  /** Archive it. */
  done: () => void;
  /** Reply and archive it in one go. */
  sendDone: (text: string, attachments: NewAttachment[]) => Promise<void>;
  /** Answer the card at `index` of `run`'s cards. */
  answer: (run: Run, index: number, reply: CardReply) => Promise<void>;
  /** Answer these cards together once the Undo window has passed, settling the entries `ids`. */
  answerMany: (picks: { card: OpenCard; reply: CardReply }[], ids: string[]) => Promise<void>;
};

const handOff = (r: Run): boolean => r.kind.type === "asked" || r.kind.type === "delegated" || r.kind.type === "answered";

/** A thread's own name: its title, a routine's label or a conversation's name. Null for a hand-off with no title of
 *  its own, which the Inbox names by who it is for or from, as "for Bo". */
function ownName(r: Run, employees: EmployeeView[], people: PersonView[]): string | null {
  // A run you started by hand is named by what you asked, not "Manual run".
  if (r.kind.type === "manual" && !r.title) return taskLabel(r.prompt, r.attachments);
  const names = kindNames(r, employees, people);
  const title = threadTitle(r, names);
  return handOff(r) && !r.title ? null : title;
}

/** What an entry is about rather than how it came: the thread's own name, and on a hand-off who it is for (or, for an
 *  answer that came back, who it is from), as "Pricing page for Bo". */
function topic(t: Thread, employees: EmployeeView[], people: PersonView[]): string {
  const r = t.root;
  const names = kindNames(r, employees, people);
  const them = handOff(r) ? names.asker ?? names.manager : undefined;
  const other = them ? `${r.kind.type === "answered" ? "from" : "for"} ${them}` : null;
  return [ownName(r, employees, people), other].filter(Boolean).join(" ") || threadTitle(r, names);
}

/** The first line of what a run said, or why it said nothing. */
const firstLine = (r: Run): string => lines(r.summary)[0] ?? (didNotFinish(r) ? r.error ?? "Didn't finish" : "No report");

/** A list of first names, as "Ada, Bo and Cy". */
function names(ids: string[], employees: EmployeeView[]): string {
  const ns = [...new Set(ids)].flatMap((id) => employees.find((x) => x.id === id) ?? []).map((x) => firstName(x.name));
  return listNames(ns);
}

/** OmegaStar's own offer to finish what a run's stopped helpers left: no employee picked it, and its No dismisses it. */
const resume = (c: Card) => c.proposal?.type === "resume";
const NUMS = ["No", "One", "Two", "Three", "Four", "Five", "Six", "Seven", "Eight", "Nine"];
/** A count at the start of a sentence: "Two", and "12" past nine. */
const Count = (n: number) => NUMS[n] ?? String(n);

/** The word for what a decision needs. */
function wordOf(d: Decision<Item>): Word {
  switch (d.type) {
    case "card": {
      const a = leadOf(d.cards).card.ask.type;
      return a === "choices" ? "Decide" : a === "items" ? "Approve" : a === "task" || a === "chore" ? "Do" : a === "question" ? "Answer" : "Know";
    }
    case "flag": return "Know";
    case "proposal": case "blocked": return "Approve";
    case "broken": case "failures": return "Failed";
    case "answered": return "Reply";
  }
}

export const rowWord = (r: Row): Word | null => (r.kind === "alert" ? "Failed" : r.kind === "hire" ? "Hire" : r.kind === "decision" ? wordOf(r.d) : null);

/** An alert's row id: one per kind, since each kind shows once at most. */
export const alertId = (a: Alert) => `alert:${a.kind}`;

/** Days between two dates on the calendar: "today", "yesterday", "4 days ago". */
function daysAgo(iso: string, now = new Date()): string {
  const day = (d: Date) => new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
  const n = Math.round((day(now) - day(new Date(iso))) / 86_400_000);
  return n <= 0 ? "today" : n === 1 ? "yesterday" : `${n} days ago`;
}

/** When the last good backup was, as the backup alert says it: "Last good backup 4 days ago", or "No backup yet". */
const lastGood = (lastAt: string | null) => (lastAt ? `Last good backup ${daysAgo(lastAt)}` : "No backup yet");

/** OmegaStar's own avatar, on what it needs you for: its mark on the sidebar's ultramarine. */
const OmegaAvatar = ({ size }: { size: number }) => (
  <span className="irow-noav omega-av" aria-hidden><LogoMark size={Math.round(size * 0.78)} /></span>
);

/** A card decision in the team's week, which the Inbox shows as the whole week with the card on top; else null. */
const weekCard = (d: Decision<Item>): CardDecision<Item> | null => (d.type === "card" && isTeamWeek(d.item.thread) ? d : null);

/** A decision as the Inbox titles it, and one line on why. Where OmegaStar writes the title it asks the decision;
 *  a card's question, a flagged line and a reply are the employee's own words. */
function ask(d: Decision<Item>, who: string, employees: EmployeeView[], people: PersonView[]): { title: string; why: string | null } {
  const r = d.run;
  switch (d.type) {
    case "card": {
      const { card } = leadOf(d.cards);
      return { title: card.message, why: card.why };
    }
    case "flag": return reviewResponsibilities(d.text)
      ? { title: `Review ${who}'s responsibilities`, why: "They changed during a background run. OmegaStar kept the current version to avoid overwriting another edit." }
      : { title: d.text, why: null };
    case "proposal": return { title: `Approve ${who}'s skill changes?`, why: null };
    case "blocked":
      return {
        title: r.denials.length === 1 ? `Allow ${who} to use ${toolName(r.denials[0].tool)}?` : `Allow ${r.denials.length} actions ${who} was blocked on?`,
        why: r.denials.length === 1 ? r.denials[0].brief : null,
      };
    case "broken": {
      const name = ownName(d.thread.root, employees, people);
      return {
        title: d.times >= STREAK ? `${name ?? "A schedule"} failed ${d.times} times in a row` : name ? `${name} didn't finish` : "Didn't finish",
        why: lines(r.error)[0] ?? null,
      };
    }
    case "failures": return { title: `${Count(d.failures.length)} runs didn't finish`, why: lines(r.error)[0] ?? null };
    case "answered": return { title: firstLine(r), why: null };
  }
}

/** How the open item's first line says what the employee did: "flagged this", "was blocked". */
function verbOf(d: Exclude<Decision<Item>, CardDecision<Item>>): string {
  switch (d.type) {
    case "flag": return "flagged this";
    case "proposal": return "proposes skill changes";
    case "blocked": return "was blocked";
    case "broken": case "failures": return "couldn't finish";
    case "answered": return "replied";
  }
}

/** When a decision started waiting on you. */
const since = (d: Decision<Item>) => (d.type === "card" ? leadOf(d.cards).card.saidAt : null) ?? d.run.endedAt ?? activityAt(d.item.thread);

/** "just now", "5 minutes ago", "3 hours ago", "2 days ago", else the date. */
function ageLong(iso: string | null): string {
  if (!iso) return "";
  const s = Math.max(0, (Date.now() - Date.parse(iso)) / 1000);
  const n = (v: number, unit: string) => `${v} ${unit}${v === 1 ? "" : "s"} ago`;
  if (s < 60) return "just now";
  if (s < 3600) return n(Math.floor(s / 60), "minute");
  if (s < 86_400) return n(Math.floor(s / 3600), "hour");
  if (s < 7 * 86_400) return n(Math.floor(s / 86_400), "day");
  return dateLong(iso);
}

/** `routines`: the routine each open card on a weekly review names, so the team's week can say whose routine a yes is
 *  about; empty while they load. */
export type RowContext = { employees: EmployeeView[]; people: PersonView[]; routines?: CardRoutine[] };

/** What a row shows in the list: who, the title, the line under it, its word (or, in Later, the parked tag) and its age. */
type RowView = { title: string; meta: string; avatar: ReactNode; word: Word | "Parked" | null; side: string; sideTip: string; unread: boolean };

export function rowView(row: Row, { employees, people, routines = [] }: RowContext): RowView {
  if (row.kind === "alert") {
    return {
      title: "Backups aren't working", meta: `OmegaStar · ${lastGood(row.a.lastAt)}`, avatar: <OmegaAvatar size={28} />, word: "Failed",
      side: shortAge(row.a.since), sideTip: dateLong(row.a.since), unread: true,
    };
  }
  if (row.kind === "hire") {
    const by = employees.find((e) => e.id === row.p.employeeId);
    return {
      title: hireTitle(row.p), meta: `${by ? firstName(by.name) : "An employee"} wants to hire`, word: "Hire",
      avatar: <Avatar name={row.p.draft.name} hue={row.p.draft.hue} size={28} proposed />,
      side: shortAge(row.p.createdAt), sideTip: dateLong(row.p.createdAt), unread: false,
    };
  }
  if (row.kind === "parked") {
    const e = employees.find((x) => x.id === row.run.employeeId);
    const cards = row.run.cards.filter((c) => c.parked);
    const at = row.run.endedAt ?? row.run.createdAt;
    return {
      title: cards.length === 1 ? cards[0].message : `${Count(cards.length)} parked questions`,
      meta: `${e ? firstName(e.name) : "Former employee"} · ${topic({ root: row.run, replies: [], related: [] }, employees, people)}`,
      avatar: e ? <Avatar name={e.name} hue={e.hue} image={e.image} size={28} /> : <span className="irow-noav" />,
      word: "Parked", side: shortAge(at), sideTip: dateLong(at), unread: false,
    };
  }
  if (row.kind === "archived") {
    const { thread: t, employee: e } = row.item;
    const team = isTeamWeek(t);
    const run = latestFinished(t);
    const text = team ? names(rowThreads(t).map((x) => x.root.employeeId), employees) : run.cards[0] && !lines(run.summary).length ? run.cards[0].message : firstLine(run);
    return {
      title: text, meta: team ? `Your team's week · ${rowThreads(t).length} reviews` : `${firstName(e.name)} · ${topic(t, employees, people)}`,
      avatar: <Avatar name={e.name} hue={e.hue} image={e.image} size={28} />, word: didNotFinish(run) ? "Failed" : null,
      side: "", sideTip: dateLong(activityAt(t)), unread: false,
    };
  }
  const d = row.d;
  const e = employees.find((x) => x.id === d.run.employeeId) ?? d.item.employee;
  const who = firstName(e.name);
  const week = weekCard(d);
  const lead = week ? week.item.employee : e;
  const { title } = week ? { title: "Your team's week" } : ask(d, who, employees, people);
  const meta = week ? `${plural(rowThreads(week.item.thread).length, "review")} · ${who} ${asksWhat(leadOf(week.cards).card, e.id, routineOf(leadOf(week.cards), routines, employees))}`
    : d.type === "failures" ? names(d.failures.map((f) => f.run.employeeId), employees) : `${who} · ${topic(d.thread, employees, people)}`;
  const snoozed = d.item.status.snoozedUntil;
  return {
    title, meta, avatar: <Avatar name={lead.name} hue={lead.hue} image={lead.image} size={28} />, word: wordOf(d),
    side: snoozed ? `Back ${whenInline(snoozed).replace(/^(today|tomorrow) /, "")}` : shortAge(since(d)),
    sideTip: snoozed ? `Comes back ${whenInline(snoozed)}` : dateLong(since(d)), unread: d.item.status.unread,
  };
}

// ---------------------------------------------------------------- a row in the list

/** One row of the list: avatar, the title (two lines at most), who and what about, and its word and age in a fixed
 *  right track. It only selects. `held`: it left while the pointer was over the list, so it keeps its place, faded. */
export function InboxRow({ id, view, selected, held, onSelect }: { id: string; view: RowView; selected: boolean; held: boolean; onSelect: () => void }) {
  return (
    <div
      role="option" id={`irow-${id}`} aria-selected={selected} tabIndex={selected ? 0 : -1} aria-disabled={held || undefined} data-row={id}
      className={`irow ${selected ? "irow-on" : ""} ${view.unread ? "irow-unread" : ""} ${held ? "irow-held" : ""}`}
      onClick={held ? undefined : onSelect}
    >
      {view.avatar}
      <span className="item-title irow-t" onPointerEnter={tipWhenCut}>{view.title}</span>
      <span className="irow-m">{view.meta}</span>
      <span className="irow-r">
        {held ? <span className="irow-cleared"><Icon name="check" size={12} /> Cleared</span> : (
          <>
            {view.word ? <span className={`tag ${view.word === "Hire" ? "tag-hire" : view.word === "Failed" ? "tag-attn" : ""}`}>{view.word}</span> : null}
            {view.side ? <span className="irow-age num" title={view.sideTip}>{view.side}</span> : null}
          </>
        )}
      </span>
    </div>
  );
}

/** A row's place while loading: the same geometry, holding still. */
export function RowSkeleton({ w }: { w: number }) {
  return (
    <div className="irow irow-skel" aria-hidden>
      <span className="skeleton skeleton-c" style={{ width: 28, height: 28 }} />
      <span className="irow-t"><span className="skeleton" style={{ width: `${w}%`, height: 10 }} /></span>
      <span className="irow-m"><span className="skeleton" style={{ width: `${w - 24}%`, height: 8 }} /></span>
      <span className="irow-r"><span className="skeleton" style={{ width: 44, height: 20 }} /></span>
    </div>
  );
}

// ---------------------------------------------------------------- the open item

/** What the open item needs from the screen. */
export type DetailContext = RowContext & {
  snap: OrgSnapshot | null;
  actionsFor: (d: Decision<Item>) => ItemActions;
  /** Answer a parked card. */
  answerParked: (run: Run, index: number, reply: CardReply) => Promise<void>;
  /** Settle entries `ids` while `go` runs; they come back if it resolves false. */
  settle: (ids: string[], go: () => Promise<boolean>) => void;
  /** Every other row from this employee, for a hire proposal's "Also waiting from". */
  alsoFrom: (employeeId: string, except: string) => { id: string; title: string; word: RowView["word"]; age: string }[];
  select: (id: string) => void;
  reviewProposal: (p: HireProposal, from: HTMLElement | null) => void;
  reopen: (id: string) => void;
  /** Archive an alert until what caused it comes back. */
  archiveAlert: (a: Alert) => void;
};

type Portal = (node: ReactNode) => ReactNode;

/** The open item's body, and through `foot` (a portal) its actions in the bar at the foot. `slot`: the bar's place for
 *  the open card's own buttons (CardView's actionsSlot), so the answer sits where Enter presses it. */
export function DetailBody({ row, ctx, foot, slot }: { row: Row; ctx: DetailContext; foot: HTMLElement | null; slot: HTMLElement | null }) {
  const actions: Portal = (node) => (foot ? createPortal(node, foot) : null);
  if (row.kind === "alert") return <AlertBody a={row.a} ctx={ctx} actions={actions} />;
  if (row.kind === "hire") return <HireBody key={row.p.id} p={row.p} ctx={ctx} actions={actions} />;
  if (row.kind === "parked") return <ParkedBody run={row.run} ctx={ctx} slot={slot} />;
  if (row.kind === "archived") return <ArchivedBody row={row} ctx={ctx} actions={actions} />;
  return <DecisionBody d={row.d} group={row.group} ctx={ctx} actions={actions} slot={slot} />;
}

/** The open item's first line: who, what they did, what about and when, on one line with even space round each dot.
 *  When what it is about doesn't fit whole, it is left out (the list's row says it), never cut short. */
function From({ e, avatar, verb, about, at }: {
  e: { name: string; hue: number; image?: string | null } | null; avatar?: ReactNode; verb: ReactNode; about: string | null; at: string | null;
}) {
  const line = useRef<HTMLDivElement>(null);
  const [fits, setFits] = useState(true);
  useLayoutEffect(() => {
    const el = line.current;
    if (!el || !about) return;
    const check = () => {
      // Measure with it shown; keep it only if the whole line fits.
      el.dataset.measure = "";
      const over = el.scrollWidth > el.clientWidth + 1;
      delete el.dataset.measure;
      setFits(!over);
    };
    check();
    const ro = new ResizeObserver(check);
    ro.observe(el);
    return () => ro.disconnect();
  }, [about]);
  const shown = about && fits;
  return (
    <div ref={line} className="d-from">
      {avatar ?? (e ? <Avatar name={e.name} hue={e.hue} image={e.image} size={24} /> : null)}
      <span className="d-who">{e ? <><b>{e.name}</b> </> : null}{verb}</span>
      {about ? <><span className={`d-sep ${shown ? "" : "d-off"}`} aria-hidden>·</span><span className={`d-about ${shown ? "" : "d-off"}`}>{about}</span></> : null}
      {at ? <><span className="d-sep" aria-hidden>·</span><span className="d-at" title={dateLong(at)}>{ageLong(at)}</span></> : null}
    </div>
  );
}

/** The open item's title: Display, a step smaller when it is a long question in the employee's own words, or over a
 *  card's brief. */
const Title = ({ text, memo = false }: { text: string; memo?: boolean }) => <h2 className={`d-title ${text.length > 90 ? "d-title-sm" : memo ? "d-title-memo" : ""}`}>{text}</h2>;

/** A card's brief: each fact once, in labelled rows, with the attachment a row shows under its text. Its file is not
 *  one: it leads the card, above the question (`CardWork`). */
function Brief({ card }: { card: Card }) {
  const link = webUrl(card.link);
  const shown = (shows: BriefRow["shows"]): ReactNode => {
    switch (shows) {
      case "images": return card.images.length ? <div className="d-brief-pics"><CardImages paths={card.images.slice(0, 3)} /></div> : null;
      case "link": return link ? <div className="cv-card d-brief-att"><div className="card-about"><CardLink url={link} /></div></div> : null;
      default: return null;
    }
  };
  return (
    <dl className="d-brief">
      {card.brief.map((r, i) => (
        <Fragment key={i}>
          <dt>{r.label}</dt>
          <dd><Markdown text={r.text} breaks />{shown(r.shows)}</dd>
        </Fragment>
      ))}
    </dl>
  );
}

/** A card as the card under its brief shows it: without the attachments its brief's rows show already. */
function unshown(card: Card): Card {
  const shows = new Set(card.brief.map((r) => r.shows));
  return { ...card, images: shows.has("images") ? [] : card.images, link: shows.has("link") ? null : card.link };
}

/** The report a decision came from, in full: the evidence for it, and under it the skills its run changed. */
function Report({ who, text, run }: { who: string; text: string | null; run: Run }) {
  if (!text?.trim()) return null;
  return (
    <section className="d-sec d-report" aria-label={`${who}'s report`}>
      <h3 className="d-sec-h">From {who}'s report</h3>
      <div className="d-report-body"><Markdown text={text} /></div>
      <WhatIChanged run={run} />
    </section>
  );
}

/** What you asked about a decision's cards and what came back, oldest first. The answer is a reply in the card's
 *  thread, which an open card's entry does not show, so it is said here, under the card it is about. */
function Asked({ runs, who }: { runs: Run[]; who: string }) {
  if (!runs.length) return null;
  return (
    <section className="d-sec d-asked" aria-label={`Your questions to ${who}`}>
      <h3 className="d-sec-h">You asked {who}</h3>
      {runs.map((r) => (
        <div key={r.id} className="d-qa">
          <p className="d-qa-q">{askedText(r)}</p>
          {isLive(r)
            ? <p className="d-qa-wait">{r.state === "queued" ? `${who} hasn't started on it yet.` : `${who} is answering…`}</p>
            : r.summary?.trim() ? <div className="d-report-body"><Markdown text={r.summary} /></div>
            : <p className="d-qa-wait">{firstLine(r)}</p>}
        </div>
      ))}
    </section>
  );
}

/** The main action's button for the action bar: black, with ↵ on it. */
function Main({ label, icon, disabled, title, onClick }: { label: string; icon?: IconName; disabled?: boolean; title?: string; onClick: () => void }) {
  return (
    <button type="button" className="btn btn-primary" data-main disabled={disabled} title={title} onClick={onClick}>
      {icon ? <Icon name={icon} size={14} /> : null}{label}<span className="kc">↵</span>
    </button>
  );
}

/** What OmegaStar itself needs you for, opened: backups that keep failing, with Back up now on Enter, Settings at Data
 *  and backups, and Archive (E), which hides it until backups fail again after a good one. */
function AlertBody({ a, ctx, actions }: { a: Alert; ctx: DetailContext; actions: Portal }) {
  const status = useQuery(() => call("backup_status"), [], ["backup:updated"]);
  const [asking, setAsking] = useState(false);
  const running = asking || !!status.data?.running;
  const backUp = async () => {
    setAsking(true);
    try {
      status.set(await call("backup_now"));
    } catch (e) {
      toast(sentence(errorMessage(e)), "err");
      status.reload();
    } finally {
      setAsking(false);
    }
  };
  return (
    <>
      <From e={null} avatar={<OmegaAvatar size={24} />} verb={<><b>OmegaStar</b> couldn't back up the office</>} about={null} at={a.since} />
      <Title text="Backups aren't working" />
      <p className="d-why">{lastGood(a.lastAt)}. {sentence(a.error)}</p>
      {actions(
        <>
          <button type="button" className="btn btn-primary" data-main disabled={running} onClick={() => void backUp()}>
            <Icon name="refresh" size={14} />{running ? "Backing up…" : <>Back up now<span className="kc">↵</span></>}
          </button>
          <button type="button" className="btn" onClick={() => navigate({ page: "settings", group: "data" })}><Icon name="settings" size={14} /> Settings</button>
          <button type="button" className="btn" title="Hide it until backups fail again (E)" onClick={() => ctx.archiveAlert(a)}>
            <Icon name="archive" size={14} /> Archive
          </button>
        </>,
      )}
    </>
  );
}

function HireBody({ p, ctx, actions }: { p: HireProposal; ctx: DetailContext; actions: Portal }) {
  const proposer = ctx.employees.find((e) => e.id === p.employeeId);
  const who = proposer ? firstName(proposer.name) : "them";
  const also = ctx.alsoFrom(p.employeeId, p.id);
  // A proposal that also offers extending someone's role shows both ways, the proposer's pick chosen to start.
  const [way, setWay] = useState(pickedWay(p));
  const x = p.extend ?? null;
  const grows = x ? extendeeName(x, ctx.snap) : "them";
  const ways = x ? wayOptions(p, { who, extending: grows, hire: `Hire ${p.draft.name}` }) : [];
  const pick = Math.max(0, ways.findIndex((o) => o.way === way));
  return (
    <>
      <From e={proposer ?? null} verb="wants to hire" about={null} at={p.createdAt} />
      <h2 className="d-title">{hireTitle(p)}</h2>
      {ways.length ? (
        <div className="hire-ways">
          <ChoiceRows label={hireTitle(p)} options={ways} pick={pick} onPick={(k) => setWay(ways[k]?.way ?? "hire")} disabled={false} />
        </div>
      ) : null}
      <ProposalRecord p={p} proposer={proposer} snap={ctx.snap} extending={x && way === "extend" ? x : null} />
      {also.length ? (
        <section className="d-sec d-also" aria-label={`Also waiting from ${who}`}>
          <h3 className="d-sec-h">Also waiting from {who} <span className="d-sec-n num">{also.length}</span></h3>
          <ul className="d-also-list">
            {also.map((a) => (
              <li key={a.id}>
                <button type="button" className="d-also-row" onClick={() => ctx.select(a.id)}>
                  <span className="d-also-t">{a.title}</span>
                  {a.word ? <span className={`tag ${a.word === "Failed" ? "tag-attn" : ""}`}>{a.word}</span> : null}
                  <span className="d-also-age num">{a.age}</span>
                </button>
              </li>
            ))}
          </ul>
        </section>
      ) : null}
      {actions(
        <ProposalActions
          p={p} proposer={proposer} onReview={(from) => ctx.reviewProposal(p, from)} onDecline={(go) => ctx.settle([p.id], go)}
          way={way} extending={grows} onExtend={(go) => ctx.settle([p.id], go)}
        />,
      )}
    </>
  );
}

/** A card decision's cards, answered in place: its lead card with its buttons in the bar (`slot`), or a run's several
 *  questions together, the to-dos that go with them, and who else asks the same. */
function CardBody({ d, group, e, employees, act, actions, slot, inBar = false }: {
  d: CardDecision<Item>; group: Group<Item> | null; e: EmployeeView; employees: EmployeeView[]; act: ItemActions; actions: Portal; slot: HTMLElement | null;
  /** A choice is answered in the bar alone (`CardView`'s `inBar`). */
  inBar?: boolean;
}) {
  const who = firstName(e.name);
  const also = names(d.also.map((r) => r.employeeId).filter((id) => id !== e.id), employees);
  const c = leadOf(d.cards);
  const tasks = d.cards.filter((x) => x !== c && x.card.ask.type === "task");
  const rest = d.cards.filter((x) => x !== c && !tasks.includes(x));
  const ids = !rest.length && c.card.ask.type === "items" ? c.card.ask.items.map((i) => i.id) : [];
  const after = (x: OpenCard) => (x.card.ask.type === "task" ? x.card.ask.after ?? null : null);
  const line = (x: OpenCard, steps = false) => <TaskLine key={x.index} c={x} e={e} act={act} steps={steps} />;
  const loose = tasks.filter((x) => !ids.includes(after(x) ?? ""));
  return (
    <>
      {rest.length ? <CardSet d={d} cards={[c, ...rest]} e={e} act={act} actions={actions} /> : (
        <>
          <div className="d-card d-card-main">
            <CardView
              card={unshown(c.card)} runId={c.run.id} index={c.index} e={e} working={isLive(c.run)} onAnswer={(reply) => act.answer(c.run, c.index, reply)} actionsSlot={slot} inBar={inBar}
              under={(id) => tasks.filter((x) => after(x) === id).map((x) => line(x))}
            />
          </div>
          {c.card.brief.length ? <Brief card={c.card} /> : null}
        </>
      )}
      {loose.length ? <div className="d-subs">{loose.map((x) => line(x, true))}</div> : null}
      {also ? <p className="d-note">{also} {d.also.length === 1 ? "asks" : "ask"} the same. Your answer goes to everyone asking.</p> : null}
      {d.differ.length ? <OtherChoices cards={d.differ} employees={employees} act={act} /> : null}
      {group ? <GroupMore d={d} group={group} who={who} act={act} actions={actions} /> : null}
    </>
  );
}

/**
 * The team's week with a card from one of its reviews waiting on you: everyone's names and when, the title, how many
 * things need a yes and where each is, then that review's question under who asks, answered in the bar. Beside its
 * buttons, whose routine the yes is about, by name. Under it, the week as one list, each asking review's row saying
 * what it asks and where. A review's news, which asks no yes, sits where the question would.
 */
function TeamWeekBody({ d, group, ctx, actions, slot }: { d: CardDecision<Item>; group: Group<Item> | null; ctx: DetailContext; actions: Portal; slot: HTMLElement | null }) {
  const { employees, routines = [] } = ctx;
  const e = employees.find((x) => x.id === d.run.employeeId) ?? d.item.employee;
  const who = firstName(e.name);
  const act = ctx.actionsFor(d);
  const week = rowThreads(d.item.thread);
  const lead = leadOf(d.cards);
  const asks = isOpen(lead.card);
  const routine = routineOf(lead, routines, employees);
  const where = weekAsks(d, routines, employees);
  const heading = asks ? "Needs your yes" : `News from ${who}`;
  return (
    <>
      <From e={null} verb={<b>{names(week.map((t) => t.root.employeeId), employees)}</b>} about={null} at={since(d)} />
      <Title text="Your team's week" />
      <p className="d-why">{where.line}</p>
      <section className="d-sec" aria-label={heading}>
        <h3 className="d-sec-h">{heading}</h3>
        <CardWork card={lead.card} runId={lead.run.id} index={lead.index} name={who} working={isLive(lead.run)} />
        <p className="wk-yes-t"><b>{who}</b>{lead.card.message}</p>
        {lead.card.why ? <p className="d-q-why">{lead.card.why}</p> : null}
        <CardBody d={d} group={group} e={e} employees={employees} act={act} actions={actions} slot={slot} inBar />
      </section>
      <Asked runs={askedAbout(d.thread, d.run)} who={who} />
      <section className="d-sec" aria-label="This week's reviews">
        <h3 className="d-sec-h">This week's reviews</h3>
        <WeekRows week={week} employees={employees} asks={where.rows} />
      </section>
      {asks ? actions(<span className="wk-for" title={yesFor(lead.card, e, routine)}>{routine ? <><b>{firstName(routine.owner.name)}'s</b> {routine.label}</> : yesFor(lead.card, e, routine)}</span>) : null}
    </>
  );
}

function DecisionBody({ d, group, ctx, actions, slot }: { d: Decision<Item>; group: Group<Item> | null; ctx: DetailContext; actions: Portal; slot: HTMLElement | null }) {
  const week = weekCard(d);
  if (week) return <TeamWeekBody d={week} group={group} ctx={ctx} actions={actions} slot={slot} />;
  const { employees, people } = ctx;
  const e = employees.find((x) => x.id === d.run.employeeId) ?? d.item.employee;
  const who = firstName(e.name);
  const act = ctx.actionsFor(d);
  const { title, why } = ask(d, who, employees, people);
  const busy = threadBusy(d.thread);
  const root = d.thread.root;
  const failures = d.type === "failures" ? d.failures : null;
  const canArchive = failures ? failures.some((f) => archivable(f.thread, f.item.thread)) : archivable(d.thread, d.item.thread);
  const archiveTip = busy ? `${who} is still working on it` : "Move it to the Archive (E)";
  const archive = (main: boolean, label = "Archive") => main
    ? <Main label={label} icon="archive" disabled={!canArchive} title={archiveTip} onClick={act.done} />
    : <button type="button" className="btn" disabled={!canArchive} title={archiveTip} onClick={act.done}><Icon name="archive" size={14} /> {label}</button>;

  const lead = d.type === "card" ? leadOf(d.cards) : null;
  let body: ReactNode = null;
  let foot: ReactNode = null;
  switch (d.type) {
    case "card":
      body = <CardBody d={d} group={group} e={e} employees={employees} act={act} actions={actions} slot={slot} />;
      break;
    case "blocked":
      body = <div className="d-card d-card-main"><BlockedCard run={d.run} employee={e} /></div>;
      break;
    case "flag":
      foot = reviewResponsibilities(d.text)
        ? <>{archive(true)}<button type="button" className="btn" onClick={() => openMember(e.id)}><Icon name="org" size={14} /> Open profile</button></>
        : archive(true);
      break;
    case "proposal":
      // It waits in its thread, where a reply can correct it before you approve.
      body = <ItemThread item={d.item} e={e} onSendDone={act.sendDone} />;
      break;
    case "broken": {
      const retry = root.kind.type !== "scheduled";
      const more = lines(d.run.error).slice(1);
      body = more.length ? <pre className="d-error">{more.join("\n")}</pre> : null;
      foot = retry ? <><RetryMain run={d.run} who={who} disabled={busy} />{archive(false)}</> : archive(true);
      break;
    }
    case "failures":
      body = <FailureList failures={d.failures} employees={employees} people={people} />;
      foot = <><RetryAllMain d={d} />{archive(false, "Archive all")}</>;
      break;
    case "answered":
      body = <ItemThread item={d.item} e={e} onSendDone={act.sendDone} />;
      foot = archive(true);
      break;
  }
  const memo = !!lead?.card.brief.length;
  const asked = d.type === "card" ? askedAbout(d.thread, d.run) : [];
  const report = d.type === "answered" || d.type === "proposal" || d.type === "card" || failures ? null : d.run.summary;
  return (
    <>
      {failures
        ? <From e={null} verb={<><b>{names(failures.map((f) => f.run.employeeId), employees)}</b> couldn't finish</>} about={null} at={since(d)} />
        : <From e={e} verb={d.type === "card" ? null : verbOf(d)} about={d.type === "answered" ? null : topic(d.thread, employees, people)} at={since(d)} />}
      {lead ? <CardWork card={lead.card} runId={lead.run.id} index={lead.index} name={who} working={isLive(lead.run)} /> : null}
      <Title text={d.type === "answered" ? topic(d.thread, employees, people) : title} memo={memo} />
      {why ? <p className="d-why">{why}</p> : null}
      {body}
      <Asked runs={asked} who={who} />
      <Report who={who} text={report} run={d.run} />
      {foot ? actions(foot) : null}
    </>
  );
}

/** Retry a run that didn't finish, from where it stopped. It stays in the Inbox until the retry is through. */
function RetryMain({ run, who, disabled }: { run: Run; who: string; disabled: boolean }) {
  const { busy, retry } = useRetry(run, who);
  return <Main label={busy ? "Trying again" : "Retry"} icon="refresh" disabled={disabled || busy} title="Try it again from where it stopped" onClick={() => void retry()} />;
}

/** Retry all, for runs that didn't finish on the same error. Each retry carries on where it stopped. */
function RetryAllMain({ d }: { d: Extract<Decision<Item>, { type: "failures" }> }) {
  const [trying, setTrying] = useState(false);
  const retry = async () => {
    setTrying(true);
    const tries = await Promise.allSettled(d.failures.map((f) => call("retry_run", { runId: f.run.id })));
    // An answer OmegaStar already sent again is on its way: nothing to retry, and nothing went wrong.
    const again = (t: PromiseSettledResult<unknown>) => t.status === "rejected" && /already went again/.test(errorMessage(t.reason));
    const went = tries.filter((t) => t.status === "fulfilled" || again(t)).length;
    const failed = tries.find((t) => t.status === "rejected" && !again(t));
    if (went) toast(`Trying ${plural(went, "run")} again`, "ok");
    if (failed?.status === "rejected") toast(errorMessage(failed.reason), "err");
    if (!went) setTrying(false);
  };
  return <Main label={trying ? "Trying again" : "Retry all"} icon="refresh" disabled={trying} title="Try each one again from where it stopped" onClick={() => void retry()} />;
}

/** What a card's employee recommends, in a few words: the choice they marked, or how many of a list they ticked. */
function recommends(card: Card): string | null {
  const a = card.ask;
  if (a.type === "choices") return a.choices[a.recommended] ?? null;
  if (a.type !== "items") return null;
  const n = a.items.filter((i) => i.recommended).length;
  return n ? `${a.verb} ${n} of ${a.items.length}` : null;
}

/**
 * A run's several questions, one under another, the first the entry's title. A choice shows its options as rows, and
 * No, with the employee's pick already chosen; change any, then one Send answers them all, after an Undo window. Reply in words answers a choice in your own words
 * instead, or asks about it first. A question that needs words, a list or a to-do is answered on its own card, and Send
 * waits for it. Reply to the employee, beside Send, opens a line under them all: your words about every card at once (a
 * question, or more to go on), sent now and answering none. While the run is still working nothing is answered yet.
 */
function CardSet({ d, cards, e, act, actions }: { d: CardDecision<Item>; cards: OpenCard[]; e: EmployeeView; act: ItemActions; actions: Portal }) {
  const who = firstName(e.name);
  const going = usePendingAnswers();
  const on = (c: OpenCard) => going.some((p) => p.runId === c.run.id && p.index === c.index);
  const choices = cards.filter((c) => c.card.ask.type === "choices" && isOpen(c.card) && !on(c));
  const [picks, setPicks] = useState<Record<number, number | "no">>(() =>
    Object.fromEntries(choices.map((c) => [c.index, c.card.ask.type === "choices" ? c.card.ask.recommended : 0])));
  const working = cards.some((c) => isLive(c.run));
  const waiting = cards.filter((c) => c.card.ask.type !== "choices" && c.card.ask.type !== "news" && isOpen(c.card) && !on(c));
  // A choice you would rather answer in your own words, or ask about first: its line, open under its choices, and the
  // words on it, kept here so Undo gives them back.
  const [writing, setWriting] = useState<Record<number, boolean>>({});
  const [texts, setTexts] = useState<Record<number, string>>({});
  const [asking, setAsking] = useState(false);
  const askAbout = (c: OpenCard) => async (text: string) => {
    setAsking(true);
    try { return await askAboutCard(c.run.id, c.index, who, text); } finally { setAsking(false); }
  };
  const [replying, setReplying] = useState(false);
  const asks = cards.some((c) => isOpen(c.card));
  const askAll = async (text: string) => {
    setAsking(true);
    try { return await askAboutCards(d.run.id, who, text); } finally { setAsking(false); }
  };
  const n = choices.length;
  const reply = (pick: number | "no" = 0): CardReply => (pick === "no" ? { type: "reject" } : { type: "choice", index: pick });
  const send = () => act.answerMany(choices.map((c) => ({ card: c, reply: reply(picks[c.index]) })), [d.id]);
  const label = n === 2 ? "Send both answers" : n === 1 ? "Send the answer" : `Send ${n} answers`;
  return (
    <>
      <ol className="d-qs">
        {cards.map((c, n) => {
          const a = c.card.ask;
          const titled = n === 0;
          return (
            <li key={c.index} className="d-q">
              {titled ? null : <CardWork card={c.card} runId={c.run.id} index={c.index} name={who} working={isLive(c.run)} />}
              {titled ? null : <div className="d-q-t">{c.card.message}</div>}
              {!titled && c.card.why ? <div className="d-q-why">{c.card.why}</div> : null}
              {a.type === "choices" && isOpen(c.card) && !on(c) ? (<>
                <CardProposal proposal={c.card.proposal} />
                <ChoiceRows
                  label={c.card.message} pick={picks[c.index] ?? a.recommended} disabled={working} onPick={(pick) => setPicks((p) => ({ ...p, [c.index]: pick }))}
                  options={[
                    ...a.choices.map((label, i) => ({ key: i as number | "no", label, detail: a.details[i], tag: i === a.recommended && !resume(c.card) ? `${who}'s pick` : null })),
                    { key: "no", label: resume(c.card) ? "Dismiss" : "No" },
                  ]}
                />
                <div className="d-q-picks">
                  <button
                    type="button" className="btn btn-ghost btn-sm" aria-expanded={!!writing[c.index]} disabled={working}
                    onClick={() => setWriting((w) => ({ ...w, [c.index]: !w[c.index] }))}
                  >
                    <Icon name="reply" size={14} /> Reply in words
                  </button>
                </div>
                {writing[c.index] ? (
                  <div className="d-q-words enter-drop">
                    <CardText
                      name={who} hint={`Your answer for ${who}, or a question about it`} autoFocus sending={working || asking}
                      text={texts[c.index] ?? ""} setText={(t) => setTexts((x) => ({ ...x, [c.index]: t }))}
                      onText={(t) => { if (!savingEdit(c.run.id, c.index)) void saveEdit(c.run.id, c.index).then((ok) => { if (ok) void act.answer(c.run, c.index, { type: "text", text: t }); }); }}
                      onAsk={askAbout(c)}
                    />
                  </div>
                ) : null}
                <CardContext card={unshown(c.card)} />
              </>) : (
                <div className="d-card"><CardView card={unshown(c.card)} runId={c.run.id} index={c.index} e={e} working={isLive(c.run)} onAnswer={(reply) => act.answer(c.run, c.index, reply)} /></div>
              )}
              {c.card.brief.length ? <Brief card={c.card} /> : null}
            </li>
          );
        })}
      </ol>
      {replying && asks ? <EntryReply who={who} sending={working || asking} onSend={askAll} /> : null}
      {asks ? actions(
        <>
          {n ? (
            <Main
              label={label} icon="send" disabled={working || waiting.length > 0}
              title={working ? `Waiting for ${who} to finish` : waiting.length ? `Answer ${who}'s other ${waiting.length === 1 ? "question" : "questions"} first` : undefined}
              onClick={send}
            />
          ) : null}
          <button type="button" className="btn" aria-expanded={replying} disabled={working} data-entry-reply onClick={() => setReplying((r) => !r)}>
            <Icon name="reply" size={14} /> Reply to {who}
          </button>
        </>,
      ) : null}
    </>
  );
}

/** The line under a run's several questions for words about all of them: a question, or more to go on. It answers
 *  none, so Send (or Enter) sends it to the employee straight away and every card stays as it is; the line clears once
 *  it went. It keeps the focus while it sends and after: a key pressed outside it reaches the Inbox's shortcuts, where
 *  Enter answers every card. `onSend` resolves whether it went. */
function EntryReply({ who, sending, onSend }: { who: string; sending: boolean; onSend: (text: string) => Promise<boolean> }) {
  const [text, setText] = useState("");
  const input = useRef<HTMLInputElement>(null);
  const going = useRef(false);
  const said = text.trim();
  const go = async () => {
    if (going.current || sending || !said) return;
    going.current = true;
    input.current?.focus();
    try { if (await onSend(said)) setText(""); } finally { going.current = false; }
  };
  const hint = `Ask ${who} about these, or tell them more`;
  return (
    <div className="d-q-words d-entry-reply enter-drop">
      <div className="card-text" onPointerDown={keepFocus}>
        <input
          ref={input} className="input" value={text} readOnly={sending} placeholder={hint} aria-label={hint} data-card-reply autoFocus
          onChange={(ev) => setText(ev.target.value)}
          onKeyDown={(ev) => { if (ev.key === "Enter" && !ev.nativeEvent.isComposing && said) { ev.preventDefault(); void go(); } }}
        />
        <button className="btn btn-sm" disabled={sending || !said} data-tip={`Goes to ${who} now (Enter). Nothing is answered.`} onClick={() => void go()}>Send</button>
      </div>
    </div>
  );
}

/** A to-do that goes with the entry's lead card, on one line: what to do, then Open and I've done it. Under an item
 *  its steps are its tooltip; on its own (`steps`) they show under the line, since nothing else says them. */
function TaskLine({ c, e, act, steps: shown }: { c: OpenCard; e: EmployeeView; act: ItemActions; steps: boolean }) {
  const steps = c.card.ask.type === "task" ? c.card.ask.steps.trim() : "";
  return (
    <div className="card-sub">
      <span className="card-sub-mark" aria-hidden>↳</span>
      <span className="card-sub-t" title={!shown && steps ? steps : undefined}>{c.card.message}</span>
      <CardView card={c.card} runId={c.run.id} index={c.index} e={e} working={isLive(c.run)} compact onAnswer={(reply) => act.answer(c.run, c.index, reply)} />
      {shown && steps ? <div className="card-steps card-sub-steps"><Markdown text={steps} breaks /></div> : null}
    </div>
  );
}

/** What a choice card is about, under its choices: its link and up to three images, as the card shows them in a
 *  conversation. Its file leads it, above its question. */
function CardContext({ card }: { card: Card }) {
  const link = webUrl(card.link);
  if (!link && !card.images.length) return null;
  return (
    <div className="d-q-about">
      <div className="card-about">
        {link ? <CardLink url={link} /> : null}
        {card.images.length ? <CardImages paths={card.images.slice(0, 3)} /> : null}
      </div>
    </div>
  );
}

/** The others in a group: one employee's cards about the same thing. Each shows its pick, and one button answers the
 *  whole group with them. */
function GroupMore({ d, group, who, act, actions }: { d: CardDecision<Item>; group: Group<Item>; who: string; act: ItemActions; actions: Portal }) {
  const going = usePendingAnswers();
  const others = group.decisions.filter((x) => x.id !== d.id);
  if (!others.length) return null;
  const ready = group.decisions.filter((x) => {
    const c = x.cards[0];
    return c.card.ask.type === "choices" && isOpen(c.card) && !isLive(c.run) && !going.some((p) => p.runId === c.run.id && p.index === c.index);
  });
  const recommended = (c: OpenCard): CardReply => ({ type: "choice", index: c.card.ask.type === "choices" ? c.card.ask.recommended : 0 });
  const about = group.about.replace(/[-_]+/g, " ");
  return (
    <>
      <section className="d-sec" aria-label={`${others.length} more from ${who} about ${about}`}>
        <h3 className="d-sec-h">{Count(others.length)} more from {who} about {about}</h3>
        <ul className="d-also-list">
          {others.map((x) => (
            <li key={x.id} className="d-also-row d-also-still">
              <span className="d-also-t">{x.cards[0].card.message}</span>
              <span className="d-also-pick">{recommends(x.cards[0].card)}</span>
            </li>
          ))}
        </ul>
      </section>
      {ready.length > 1 ? actions(
        <button type="button" className="btn" onClick={() => act.answerMany(ready.map((x) => ({ card: x.cards[0], reply: recommended(x.cards[0]) })), ready.map((x) => x.id))}>
          <Icon name="checklist" size={14} /> Answer {ready.length === 2 ? "both" : `all ${ready.length}`} with {who}'s picks
        </button>,
      ) : null}
    </>
  );
}

/** Others asking the same thing with choices of their own: each one's work, question and recommendation, answered here too.
 *  Whichever you answer goes to everyone asking. */
function OtherChoices({ cards, employees, act }: { cards: OpenCard[]; employees: EmployeeView[]; act: ItemActions }) {
  return (
    <section className="d-sec" aria-label="Others asking the same">
      {cards.map((c) => {
        const e = employees.find((x) => x.id === c.run.employeeId);
        if (!e) return null;
        return (
          <div key={`${c.run.id}:${c.index}`} className="d-other">
            <h3 className="d-sec-h">{firstName(e.name)} asks the same{c.card.ask.type === "choices" ? ", with other choices" : ""}</h3>
            <CardWork card={c.card} runId={c.run.id} index={c.index} name={firstName(e.name)} working={isLive(c.run)} />
            <p className="d-q-t">{c.card.message}</p>
            {c.card.why ? <p className="d-q-why">{c.card.why}</p> : null}
            <div className="d-card"><CardView card={c.card} runId={c.run.id} index={c.index} e={e} working={isLive(c.run)} onAnswer={(reply) => act.answer(c.run, c.index, reply)} /></div>
          </div>
        );
      })}
      <p className="d-note">Whichever you answer goes to everyone asking.</p>
    </section>
  );
}

/** The runs an entry of failures stands for: who, what each was about, when it stopped, and the way to its thread. */
function FailureList({ failures, employees, people }: { failures: Extract<Decision<Item>, { type: "failures" }>["failures"]; employees: EmployeeView[]; people: PersonView[] }) {
  return (
    <ul className="d-also-list d-fails">
      {failures.map((f) => {
        const e = employees.find((x) => x.id === f.run.employeeId);
        const at = f.run.endedAt ?? f.run.createdAt;
        return (
          <li key={f.id}>
            <button type="button" className="d-also-row" disabled={!e} title={e ? "Open the conversation" : undefined} onClick={() => e && openChat(e.id, threadFocus(f.thread.root.id))}>
              {e ? <Avatar name={e.name} hue={e.hue} image={e.image} size={20} /> : <span className="irow-noav" />}
              <span className="d-also-t"><b>{e ? firstName(e.name) : "Former employee"}</b> <span className="muted">· {topic(f.thread, employees, people)}</span></span>
              <span className="d-also-age num" title={dateLong(at)}>{shortAge(at)}</span>
            </button>
          </li>
        );
      })}
    </ul>
  );
}

/** A run holding cards you parked: its cards, answered here as on any card. */
function ParkedBody({ run, ctx, slot }: { run: Run; ctx: DetailContext; slot: HTMLElement | null }) {
  const e = ctx.employees.find((x) => x.id === run.employeeId);
  if (!e) return null;
  const who = firstName(e.name);
  const cards = run.cards.flatMap((card, index) => (card.parked ? [{ card, index }] : []));
  const one = cards.length === 1 ? cards[0] : null;
  const working = isLive(run);
  const answer = (index: number, reply: CardReply) => ctx.answerParked(run, index, reply);
  const memo = !!one?.card.brief.length;
  return (
    <>
      <From e={e} verb="asked, and you parked it" about={topic({ root: run, replies: [], related: [] }, ctx.employees, ctx.people)} at={run.endedAt ?? run.createdAt} />
      {one ? <CardWork card={one.card} runId={run.id} index={one.index} name={who} working={working} /> : null}
      <Title text={one ? one.card.message : `${Count(cards.length)} parked questions`} memo={memo} />
      {one?.card.why && !memo ? <p className="d-why">{one.card.why}</p> : null}
      {one && memo ? <Brief card={one.card} /> : null}
      <div className="d-card d-card-main">
        {one
          ? <CardView card={unshown(one.card)} runId={run.id} index={one.index} e={e} working={working} onAnswer={(reply) => answer(one.index, reply)} actionsSlot={slot} />
          : <CardList runId={run.id} cards={cards} e={e} working={working} onAnswer={answer} />}
      </div>
      <Report who={who} text={memo ? null : run.summary} run={run} />
    </>
  );
}

/** A line of the Archive, opened: its whole thread, and Reopen when you archived something in it. */
function ArchivedBody({ row, ctx, actions }: { row: Extract<Row, { kind: "archived" }>; ctx: DetailContext; actions: Portal }) {
  const { thread: t, employee: e } = row.item;
  const team = isTeamWeek(t);
  const view = rowView(row, ctx);
  return (
    <>
      {team
        ? <From e={null} verb={<b>{view.title}</b>} about={null} at={activityAt(t)} />
        : <From e={e} verb="reported" about={null} at={activityAt(t)} />}
      {/* Named by what it was about; the report under it says what it said, once. */}
      <Title text={team ? "Your team's week" : topic(t, ctx.employees, ctx.people)} />
      {team ? <FiledWeek week={t} employees={ctx.employees} routines={ctx.routines ?? []} /> : <ItemThread item={row.item} e={e} onSendDone={null} />}
      {wasArchived(t) ? actions(<Main label="Reopen" icon="undo" title="Bring it back to the Inbox (E)" onClick={() => ctx.reopen(t.root.id)} />) : null}
    </>
  );
}

/** The team's week once nothing in it waits on you: what you said to its cards, then the week as one list. */
function FiledWeek({ week, employees, routines }: { week: Thread; employees: EmployeeView[]; routines: CardRoutine[] }) {
  const said = saidLines(week, employees, routines);
  return (
    <>
      <p className="wk-done"><Icon name="check" size={14} />{said.length ? `${said.join(" ")} Nothing else needed you.` : "Nothing needed you this week."}</p>
      <section className="d-sec" aria-label="This week's reviews">
        <h3 className="d-sec-h">This week's reviews</h3>
        <WeekRows week={rowThreads(week)} employees={employees} asks={{}} />
      </section>
    </>
  );
}

/** An open entry's thread, live: the same conversation the conversation screen shows, seen once it is in front of you.
 *  The row's other runs head it. */
function ItemThread({ item, e, onSendDone }: { item: Item; e: EmployeeView; onSendDone: ItemActions["sendDone"] | null }) {
  const id = item.thread.root.id;
  const live = useThread(id);
  useMarkSeen(item.status.state === "done" ? null : id, lastMoved(live.turns?.map((t) => t.run) ?? []));
  return (
    <div className="d-thread">
      <ThreadView e={e} rootId={id} thread={live} row={item.thread} onSendDone={item.status.state === "done" ? null : onSendDone} autoFocus={false} recent />
    </div>
  );
}
