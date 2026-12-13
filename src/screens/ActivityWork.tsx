import { useRef, useState } from "react";
import type { EmployeeView, WorkPartState, WorkPiece, WorkStands } from "../api/types";
import { firstName, shortAge, timeOrDay } from "../lib/format";
import { useNow } from "../lib/hooks";
import { openRun } from "../lib/router";
import { Icon } from "../components/Icon";
import { Avatar, StatePill } from "../components/ui";

/** How many open pieces the Everyone menu lists before it folds the rest under "N more open". */
const SHOWN_OPEN = 8;

/** The colour a state word takes: rust for what needs you or failed, cobalt for working, green for done, grey for waits. */
type Tone = "attn" | "live" | "ok" | "quiet";

/** Where a piece stands, as the one or two words the menu shows beside its title, and their colour. */
function standsWord(stands: WorkStands): { word: string; tone: Tone } {
  switch (stands) {
    case "blocked": return { word: "Blocked", tone: "attn" };
    case "asks": return { word: "Asks you", tone: "attn" };
    case "failed": return { word: "Failed", tone: "attn" };
    case "working": return { word: "Working", tone: "live" };
    case "waits": return { word: "Waits outside", tone: "quiet" };
    case "checks": return { word: "Checks later", tone: "quiet" };
    case "idle": return { word: "Open", tone: "quiet" };
    case "done": return { word: "Done", tone: "ok" };
    case "dropped": return { word: "Dropped", tone: "quiet" };
  }
}

/** What one employee's part of a piece is doing, as the strip's chip says it. */
const PART_WORD: Record<WorkPartState, { word: string; tone: Tone }> = {
  blocked: { word: "blocked", tone: "attn" },
  failed: { word: "failed", tone: "attn" },
  working: { word: "working", tone: "live" },
  reported: { word: "reported", tone: "quiet" },
  queued: { word: "up next", tone: "quiet" },
  cancelled: { word: "cancelled", tone: "quiet" },
};

/** A day as words after "started" or "Done": "today", "yesterday", "Monday" within the week, else "on 3 November". */
function dayWords(iso: string, now = Date.now()): string {
  const d = new Date(iso);
  const start = (t: number) => new Date(t).setHours(0, 0, 0, 0);
  const days = Math.round((start(now) - start(d.getTime())) / 86_400_000);
  if (days <= 0) return "today";
  if (days === 1) return "yesterday";
  if (days < 7) return d.toLocaleDateString(undefined, { weekday: "long" });
  return `on ${d.toLocaleDateString(undefined, { day: "numeric", month: "long" })}`;
}

/** One piece of work as a choice in the Everyone menu: its owner, its whole title cut only by the menu's edge, and
 *  where it stands in that state's colour. */
function PieceItem({ w, owner, picked, onPick, ref }: { w: WorkPiece; owner?: EmployeeView; picked: boolean; onPick: (id: string) => void; ref?: (el: HTMLButtonElement | null) => void }) {
  const { word, tone } = standsWord(w.stands);
  return (
    <button ref={ref} type="button" role="menuitemradio" className="menu-item act-work-item" aria-checked={picked} title={w.title} onClick={() => onPick(w.id)}>
      <span className="act-who-mark">{picked ? <Icon name="check" size={13} /> : null}</span>
      {owner ? <Avatar name={owner.name} hue={owner.hue} image={owner.image} size={18} /> : null}
      <span className="act-work-title">{w.title}</span>
      <span className="act-work-state" data-tone={tone}>{word}</span>
    </button>
  );
}

/**
 * The Work group of the Everyone menu: each open piece (the first eight, then a row that opens the rest), then the
 * pieces finished in the last week. With none, one line says how a piece starts.
 */
export function WorkMenu({ work, picked, employees, onPick }: { work: WorkPiece[]; picked: string | null; employees: EmployeeView[]; onPick: (id: string) => void }) {
  const [more, setMore] = useState(false);
  // Pressing "N more open" moves focus to the first piece it shows, as the row itself goes.
  const reveal = useRef(false);
  const firstMore = (el: HTMLButtonElement | null) => { if (el && reveal.current) { reveal.current = false; el.focus(); } };
  const open = work.filter((w) => w.state === "open");
  const closed = work.filter((w) => w.state !== "open");
  // A piece picked from the folded rest stays in sight when the menu opens again.
  const pickedAt = open.findIndex((w) => w.id === picked);
  const all = more || open.length <= SHOWN_OPEN || pickedAt >= SHOWN_OPEN;
  const shown = all ? open : open.slice(0, SHOWN_OPEN);
  const owner = (w: WorkPiece) => employees.find((e) => e.id === w.owner);
  return (
    <>
      <div className="menu-sep" />
      <div className="act-menu-label" role="presentation">Work</div>
      {!work.length ? (
        <p className="act-menu-empty">None yet. When you ask an employee for something that takes more than one run, it shows here and you can see just its runs.</p>
      ) : null}
      {shown.map((w, i) => <PieceItem key={w.id} w={w} owner={owner(w)} picked={picked === w.id} onPick={onPick} ref={i === SHOWN_OPEN ? firstMore : undefined} />)}
      {all ? null : (
        <button type="button" role="menuitem" className="menu-item act-work-more" onClick={() => { reveal.current = true; setMore(true); }}>
          <span className="act-who-mark" />{open.length - SHOWN_OPEN} more open<Icon name="chevronRight" size={13} />
        </button>
      )}
      {closed.length ? (
        <>
          <div className="act-menu-label" role="presentation">Finished lately</div>
          {closed.map((w) => <PieceItem key={w.id} w={w} owner={owner(w)} picked={picked === w.id} onPick={onPick} />)}
        </>
      ) : null}
    </>
  );
}

/** The strip's words after "started ...": what the piece waits on and since when, or a pill for working or failed. */
function Tail({ w, now }: { w: WorkPiece; now: number }) {
  const age = w.since ? shortAge(w.since, now) : "";
  switch (w.stands) {
    case "blocked": case "asks": return <>Waits on you{age ? `, ${age}` : ""}.</>;
    case "working": return <StatePill tone="accent">Working</StatePill>;
    case "failed": return <StatePill tone="err">Failed</StatePill>;
    case "waits": return <>Waits on {w.waitsOn ?? "something outside the office"}{age ? `, ${age}` : ""}.</>;
    case "checks": return w.since ? <>Checks again {timeOrDay(w.since, new Date(now)).replace(/^(Today|Tomorrow|Yesterday)/, (m) => m.toLowerCase())}.</> : null;
    case "done": return w.closedAt ? <>Done {dayWords(w.closedAt, now)}.</> : <>Done.</>;
    case "dropped": return w.closedAt ? <>Dropped {dayWords(w.closedAt, now)}.</> : <>Dropped.</>;
    case "idle": return null;
  }
}

/**
 * The picked piece in one line above Needs you: whose it is, when it started and what it waits on, then a chip for
 * each colleague it was handed to, saying what their part is doing. A chip opens that colleague's newest run in it. A
 * finished piece adds what it came to.
 */
export function WorkStrip({ w, employees }: { w: WorkPiece; employees: EmployeeView[] }) {
  const now = useNow(60_000);
  const owner = employees.find((e) => e.id === w.owner);
  const who = owner ? `${firstName(owner.name)}'s piece of work` : "A piece of work";
  return (
    <section className="act-work-strip" aria-label="This piece of work">
      <p className="act-work-line">
        <span>{who}, started {dayWords(w.createdAt, now)}.</span><Tail w={w} now={now} />
      </p>
      {w.state !== "open" && w.result ? <p className="act-work-result">{w.result}</p> : null}
      {w.parts.length ? (
        <div className="act-work-parts">
          {w.parts.map((p) => {
            const e = employees.find((x) => x.id === p.employeeId);
            const { word, tone } = PART_WORD[p.state];
            return (
              <button key={p.employeeId} type="button" className="act-work-part" onClick={() => openRun(p.runId)}>
                {e ? <Avatar name={e.name} hue={e.hue} image={e.image} size={18} /> : null}
                <b>{e ? firstName(e.name) : "Someone who left"}</b>
                <span data-tone={tone}>{word}</span>
              </button>
            );
          })}
        </div>
      ) : null}
    </section>
  );
}
