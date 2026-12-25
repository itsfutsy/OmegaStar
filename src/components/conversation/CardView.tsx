import { createContext, useContext, useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent, type PointerEvent, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { call, errorMessage } from "../../api/client";
import type { Card, CardAnswer, CardItem, CardReply, EmployeeView, LabelledFile, Proposal, Run } from "../../api/types";
import { answerCard, askAboutCard, backDay, onCard, undoAnswer, usePendingAnswers, type PendingAnswer } from "../../lib/cardAnswers";
import { splitFrontmatter } from "../../lib/frontmatter";
import { registerEditBox, saveBox, saveEdit } from "../../lib/cardEdits";
import { dateLong, firstName, MOD, relTime } from "../../lib/format";
import { useQuery } from "../../lib/hooks";
import { textFile } from "../../lib/reader";
import { isLive, isOpen } from "../../lib/threads";
import { Diff } from "../Diff";
import { Icon } from "../Icon";
import { ID_PATTERN, Markdown } from "../Markdown";
import { CardImages } from "./CardImages";
import { CardMedia, mediaKind, openInApp } from "./CardMedia";
import { CardLink, openWeb, webUrl } from "./CardLink";
import "./Cards.css";

/** A card answered in your own words through the conversation's composer: "Reply" aims the composer at it,
 *  so there is one place to type. `key` is the card (`<run id>:<index>`). */
export type AimTarget = { key: string; label: string; name: string; send: (text: string) => Promise<boolean>; ask: (text: string) => Promise<boolean>; summarise: () => void };
/** Present where a composer can take a card's answer (a thread); absent (the Inbox), a card opens its own line. */
export const CardAim = createContext<{ aim: (target: AimTarget | null) => void; aimed: string | null } | null>(null);

/** Ids like INV-2291 or PR-88 kept whole, never broken at their hyphen. */
function keepIds(text: string): ReactNode {
  const parts = text.split(ID_PATTERN);
  return parts.length === 1 ? text : parts.map((p, i) => (i % 2 ? <span key={i} className="nowrap">{p}</span> : p));
}

/** What an open card needs from you, in a word, as its lead. */
const NEEDS: Partial<Record<Card["ask"]["type"], string>> = { choices: "Needs your decision", items: "Needs your OK", task: "Needs you to do this", chore: "Needs you to do this", question: "Needs your answer" };

/** What Summarise asks. A question answers nothing, so the card stays open. */
const SUMMARISE = "Summarise this in three short lines: what it is, what changes, and what you recommend.";

/** What became of an answered card, as one line. */
function answered(c: Card, a: CardAnswer): string {
  const tail = a.held ? ". Sends when the rest are answered." : "";
  if (c.parked) return `Parked${tail}`;
  // Put off to a day still ahead when you answered: Later, not an answer given once it came back.
  if (c.backAt && Date.parse(c.backAt) > Date.parse(a.at)) return `Later: back on ${backDay(c.backAt)}${tail}`;
  if (c.ask.type === "news" && a.how !== "typed" && a.how !== "replaced") return "Got it";
  switch (a.how) {
    // OmegaStar puts a rewritten page in itself, so nothing was sent.
    case "tapped": return a.held ? `${a.text} Sends when the rest are answered.` : a.text ? `Sent: ${a.text}` : "Used";
    // A dismissed chore sends nothing and does not come back.
    case "dismissed": return `Not now${a.text ? " (back in a day)" : ""}${tail}`;
    case "rejected": return `${c.ask.type === "task" ? "Can't do this" : c.proposal?.type === "resume" ? "Dismissed" : "No"}${tail}`;
    case "replaced": return "A newer card replaced this one";
    case "typed": return a.held ? `"${a.text}" Sends when the rest are answered.` : `Sent: "${a.text}"`;
    case "withdrawn": return a.text ? `Withdrawn: ${a.text}` : "They withdrew it";
  }
}

/** A run's cards, each with its question and the answer built in, as a thread shows them: what each needs from you
 *  leads it in coral, and news is one line. */
export function RunCards({ run, e }: { run: Run; e: EmployeeView }) {
  const name = firstName(e.name);
  // The card itself is the record of what you answered, so a thread adds no toast.
  return <CardList runId={run.id} cards={run.cards.map((card, index) => ({ card, index }))} e={e} working={isLive(run)} lead onAnswer={(i, reply) => answerCard(run, i, reply, name, { quiet: true })} />;
}

/** Cards of run `runId`, each with what it is about first (a draft, a video, files to compare), then its question and
 *  the answer built in. `index`: the card's place in the run's cards. `working`: the run is still working, so they take
 *  no answer yet. */
export function CardList({ runId, cards, e, working, onAnswer, lead = false }: {
  runId: string;
  cards: { card: Card; index: number }[];
  e: EmployeeView;
  working: boolean;
  /** Resolves false when the answer did not go (taken back, or it failed). */
  onAnswer: (index: number, reply: CardReply) => Promise<void | boolean>;
  /** Lead each open card with what it needs from you, in coral: the strongest mark in its turn (a thread), under the
   *  work it is about, so the question sits directly over its options. */
  lead?: boolean;
}) {
  const pending = usePendingAnswers();
  return cards.map(({ card: c, index }) => {
    const open = (isOpen(c) || c.parked) && !pending.some(onCard(runId, index));
    const needs = lead && open ? NEEDS[c.ask.type] : undefined;
    return (
      <div key={index} className={`card-ask cv-ask ${lead ? (open ? "cv-ask-open" : "cv-ask-done") : ""} ${lead && c.ask.type === "news" ? "cv-ask-news" : ""}`}>
        <CardWork card={c} runId={runId} index={index} name={firstName(e.name)} working={working} />
        {needs ? <div className="cv-needs"><span className="dot dot-attn" />{needs}</div> : null}
        <div className="card-q">{keepIds(c.message)}</div>
        {c.why ? <div className="card-why">{keepIds(c.why)}</div> : null}
        {lead && c.saidAt ? <span className="cv-when" title={dateLong(c.saidAt)}>{relTime(c.saidAt)}</span> : null}
        <CardView card={c} runId={runId} index={index} e={e} working={working} onAnswer={(reply) => onAnswer(index, reply)} />
      </div>
    );
  });
}

/** A card's answer built in, under the link, images and proposal it is about if it has them (its files go above its
 *  question, in `CardWork`): buttons for a
 *  decision, a tick list, Done for a to-do or a chore, your own words for a question, or Got it for news. Under
 *  every other, a line for your own words or a question (on news, a follow-up). An answer shows as on its way, with
 *  Undo, until it goes; once answered, one line on what you did. `index`: its place in run `runId`'s cards.
 *  `working`: the run is still working, so the card takes no answer until it finishes. Later belongs to what holds the
 *  card (the thread, the Inbox item), never to the card. */
export function CardView({ card, runId, index, e, working, onAnswer, actionsSlot, compact = false, under, inBar = false }: {
  /** With `actionsSlot`, a choice is answered in the answer row alone: the pick first, the other choices beside it,
   *  and no rows to choose from on the page. */
  inBar?: boolean;
  /** A to-do on one line beside its question: Open and Done, no steps. */
  compact?: boolean;
  /** For a list, what goes under an item, by its id (a to-do that belongs to it). */
  under?: (id: string) => ReactNode;
  card: Card;
  runId: string;
  index: number;
  e: EmployeeView;
  working: boolean;
  onAnswer: (reply: CardReply) => Promise<void | boolean>;
  /** Where the card's answer buttons go when given (the Inbox's answer row), through a portal; inline otherwise. Enter
   *  presses the main one there, so it carries the key. */
  actionsSlot?: HTMLElement | null;
}) {
  const [sending, setSending] = useState(false);
  // Your words on the reply line, kept here so Undo gives them back.
  const [text, setText] = useState("");
  const [words, setWords] = useState(false);
  const [pick, setPick] = useState(card.ask.type === "choices" ? card.ask.recommended : 0);
  const aimer = useContext(CardAim);
  const going = usePendingAnswers().find(onCard(runId, index));
  const ask = card.ask;
  const link = webUrl(card.link);
  const thumbs = card.images.length ? <CardImages paths={card.images.slice(0, 3)} captions={ask.type === "choices" && ask.choices.length === Math.min(3, card.images.length) ? ask.choices.slice(0, 3) : undefined} /> : null;
  const about = link || thumbs ? <div className="card-about">{link ? <CardLink url={link} /> : null}{thumbs}</div> : null;
  // Answered, or on its way: the card stays as the record. Its link stays, and a choice keeps its options with the one
  // you chose filled and ticked, the others quiet. A parked card stays answerable: its Not now is only a placeholder.
  if ((card.answer && !card.parked) || going) {
    const said = going ? going.said : card.answer?.how === "tapped" ? card.answer.text : null;
    const chosen = ask.type === "choices" && said !== null ? ask.choices.indexOf(said) : -1;
    return (
      <div className="cv-card cv-card-done">
        {about}
        {chosen >= 0 && ask.type === "choices" ? (
          <div className="card-choices card-record" aria-label="Your answer">
            {ask.choices.map((c, i) => (
              <span key={i} className={`card-opt ${i === chosen ? "card-chosen" : ""}`}>{i === chosen ? <Icon name="check" size={13} /> : null}{c}</span>
            ))}
          </div>
        ) : null}
        {going ? <Sending p={going} short={chosen >= 0} />
          : <p className="card-answered"><Icon name="check" size={13} />{chosen >= 0 ? (card.answer?.held ? "Sends when the rest are answered." : "Sent") : answered(card, card.answer!)}</p>}
      </div>
    );
  }
  const name = firstName(e.name);
  const busy = sending || working;
  const send = async (reply: CardReply): Promise<boolean> => {
    setSending(true);
    try { return (await saveEdit(runId, index)) && (await onAnswer(reply)) !== false; } finally { setSending(false); }
  };
  const askAbout = async (text: string): Promise<boolean> => {
    setSending(true);
    try { return await askAboutCard(runId, index, name, text); } finally { setSending(false); }
  };
  /** The key that presses the main button, where there is one. */
  const enter = actionsSlot ? <span className="kc">↵</span> : null;
  /** No, in the card's own words, with what it does as its tip. */
  const decline = (no: string, does = "They drop it and don't ask again") => (
    <button className="btn btn-ghost btn-sm" data-card-no title={does} disabled={busy} onClick={() => void send({ type: "reject" })}>
      {no}
    </button>
  );
  // The page a to-do or a chore is done on, opened in your browser: the first step until you have done it.
  const url = ask.type === "task" || ask.type === "chore" ? webUrl(ask.url) : null;
  const open = (label: string, primary = true) => url ? (
    <button className={`btn btn-sm ${primary ? "btn-primary" : ""}`} title={url.href} onClick={() => openWeb(url)}><Icon name="external" size={12} /> {label}{primary ? enter : null}</button>
  ) : null;
  const did = (title: string, primary = !url) => (
    <button className={`btn btn-sm ${primary ? "btn-primary" : ""}`} title={title} disabled={busy} data-card-recommended onClick={() => void send({ type: "done" })}>
      Done{primary ? enter : null}
    </button>
  );
  const line = (hint: string, autoFocus = false) => (
    <CardText name={name} main={ask.type === "question"} hint={hint} text={text} setText={setText} sending={busy} autoFocus={autoFocus} onText={(t) => void send({ type: "text", text: t })} onAsk={askAbout} />
  );
  // Your own words: in a thread, the composer is aimed at this card, so there is one place to type; elsewhere the card
  // opens its own line.
  const key = `${runId}:${index}`;
  const aimed = aimer?.aimed === key;
  const aim = () => aimer?.aim(aimed ? null : {
    key, name, label: card.message,
    send: (t) => send({ type: "text", text: t }),
    ask: askAbout,
    summarise: () => void askAbout(SUMMARISE),
  });
  const wordsButton = (label: string, primary = false) => (
    <button type="button" className={`btn btn-sm ${primary ? "btn-primary" : "btn-ghost"}`} aria-pressed={aimer ? aimed : undefined} aria-expanded={aimer ? undefined : words} disabled={busy}
      data-entry-reply onClick={() => (aimer ? aim() : setWords((w) => !w))}>
      {label}
    </button>
  );
  const inWords = ask.type === "question" ? null : wordsButton("Reply");
  const toSlot = (node: ReactNode) => (actionsSlot ? createPortal(node, actionsSlot) : node);
  const resume = card.proposal?.type === "resume";
  const answer = (): ReactNode => {
    switch (ask.type) {
      case "choices": if (actionsSlot) {
        const chosen = pick < ask.choices.length ? pick : ask.recommended;
        // The other choices carry no number key, so a key press never answers what you have not read. What each choice
        // means shows on the card above the answer row, so you read it before you press.
        if (inBar) {
          const notes = ask.choices.flatMap((c, i) => (ask.details[i] ? [{ i, c, detail: ask.details[i] }] : []));
          return (
          <>
            {notes.length ? (
              <dl className="card-choice-notes">
                {notes.map((n) => <div key={n.i}><dt>{n.c}</dt><dd>{n.detail}</dd></div>)}
              </dl>
            ) : null}
            {toSlot(<div className="card-choices">
              <button type="button" className="btn btn-primary btn-sm" data-main disabled={busy} onClick={() => void send({ type: "choice", index: ask.recommended })}>
                {ask.choices[ask.recommended]}{enter}
              </button>
              {ask.choices.map((c, i) => (i === ask.recommended ? null : (
                <button key={i} type="button" className="btn btn-sm" disabled={busy} onClick={() => void send({ type: "choice", index: i })}>{c}</button>
              )))}
              {resume ? decline("Dismiss", "Nothing more runs") : decline("No")}
              {inWords}
            </div>)}
          </>
          );
        }
        return (
        <>
          <ChoiceRows
            label={card.message} pick={chosen} onPick={setPick} disabled={busy}
            options={choiceOptions(card, runId, index)}
          />
          {toSlot(<div className="card-choices">
            <button type="button" className="btn btn-primary btn-sm" data-main disabled={busy} onClick={() => void send({ type: "choice", index: chosen })}>
              {ask.choices[chosen]}{enter}
            </button>
            {resume ? decline("Dismiss", "Nothing more runs") : decline("No")}
            {inWords}
          </div>)}
        </>
        );
      }
      // No option looks chosen before you choose: the employee's pick is outlined and labelled, not filled.
      return (
        <div className="card-choices">
          {ask.choices.map((c, i) => (
            <button
              key={i} className={`btn btn-sm ${i === ask.recommended ? "card-pick" : ""}`} disabled={busy}
              data-card-choice={i} data-card-recommended={i === ask.recommended || undefined} onClick={() => void send({ type: "choice", index: i })}
            >
              {c}{i === ask.recommended && !resume ? <span className="card-rec">{name}'s pick</span> : null}
            </button>
          ))}
          {resume ? decline("Dismiss", "Nothing more runs") : decline("No")}
          {inWords}
        </div>
      );
      case "items": return <ItemsCard runId={runId} index={index} verb={ask.verb} items={ask.items} name={name} editable={!working && !card.proposal} sending={busy} send={send} decline={<>{decline("No")}{inWords}</>} slot={actionsSlot} under={under} />;
      case "task": return compact ? <div className="card-choices">{open("Open", false)}{did(`Tells ${name} you did it`, false)}</div> : (
        <>
          {ask.steps.trim() ? <div className="card-steps"><Markdown text={ask.steps.trim()} breaks /></div> : null}
          {toSlot(<div className="card-choices">
            {open("Open")}
            {did(`Tells ${name} you did it`)}
            <button className="btn btn-ghost btn-sm" title={`Tells ${name} you can't do it`} disabled={busy} data-card-no onClick={() => void send({ type: "cant" })}>Can't do this</button>
            {inWords}
          </div>)}
        </>
      );
      // Your answer is your words: in a thread the composer takes them; elsewhere the reply line, first.
      case "question": return aimer ? <div className="card-choices">{wordsButton("Answer", true)}</div> : line("Your answer");
      // In a thread its composer is right there for a follow-up, so news keeps only a quiet Got it.
      case "news": return (
        <div className="card-choices">
          <button className={`btn btn-sm ${aimer ? "" : "btn-primary"}`} disabled={busy} data-card-recommended onClick={() => void send({ type: "seen" })}><Icon name="check" size={13} /> Got it{enter}</button>
          {aimer ? null : inWords}
        </div>
      );
      case "chore": return (
        <div className="card-choices">
          {open(ask.subject.startsWith("sign-in:") ? "Open sign-in page" : "Open")}
          {did("You did it. Every run waiting on this carries on.")}
          <button className="btn btn-ghost btn-sm" title="Nothing runs now, and it doesn't come back" disabled={busy} data-card-no onClick={() => void send({ type: "dismiss" })}>Not now</button>
          {inWords}
        </div>
      );
    }
  };
  const proposal = card.proposal;
  // The buttons go to the slot when there is one; the steps, the list and the Reply line stay with the card.
  const answerEl = answer();
  const split = ask.type === "task" || (ask.type === "choices" && !!actionsSlot);
  if (compact) return <div className="cv-card">{answerEl}</div>;
  return (
    <div className="cv-card">
      {about}
      <CardProposal proposal={proposal} />
      {working ? <p className="card-wait">Waiting for {name} to finish</p> : null}
      {ask.type === "items" || split ? answerEl : toSlot(answerEl)}
      {words && !aimer ? <div className="enter-drop">{line(ask.type === "news" ? `Your reply to ${name}, or a question about it` : `Your answer for ${name}, or a question about it`, true)}</div> : null}
    </div>
  );
}

/** One way to answer a choice, as a row: its words, one line on what it means, the file it stands for with the word that
 *  opens it, and a mark at the end. */
type ChoiceOption<K> = { key: K; label: string; detail?: string | null; tag?: string | null; file?: ReactNode; opens?: string };

/** Whether the files `card` compares are its choices themselves: they carry the choices' own labels. Then each choice
 *  opens its file, and the files are not shown again above them. A card with a brief keeps the layout it was written
 *  for. */
export function filesAreChoices(card: Card): boolean {
  const { ask, files, brief } = card;
  return ask.type === "choices" && files.length > 0 && !brief.length && files.every((f) => ask.choices.includes(f.label));
}

/** A choice card's options for `ChoiceRows`, each with its own file when the card's files are the choices themselves. */
export function choiceOptions(card: Card, runId: string, index: number): ChoiceOption<number>[] {
  if (card.ask.type !== "choices") return [];
  const { choices, details } = card.ask;
  const own = filesAreChoices(card);
  return choices.map((label, key) => {
    const n = own ? card.files.findIndex((f) => f.label === label) : -1;
    if (n < 0) return { key, label, detail: details[key] };
    const path = card.files[n].path;
    return { key, label, detail: details[key], opens: mediaKind(path) ? "Play it" : "Read it", file: <Attachment runId={runId} index={index} slot={`files/${n}`} path={path} label={label} /> };
  });
}

/** A choice's options as rows: a radio, the option in bold and one line on what it means. An option with a file of its
 *  own opens it in place, under the row. Picking one only chooses it; the button that sends it is elsewhere. Keys 1 to 4
 *  pick by place. */
export function ChoiceRows<K extends number | "no">({ label, options, pick, onPick, disabled }: {
  label: string;
  options: ChoiceOption<K>[];
  pick: K;
  onPick: (key: K) => void;
  disabled: boolean;
}) {
  const [reading, setReading] = useState<K | null>(null);
  return (
    <div className="card-options" role="radiogroup" aria-label={label}>
      {options.map((o) => (
        <div key={o.key} className="card-option-w">
          <button
            type="button" role="radio" aria-checked={pick === o.key} className="card-option" disabled={disabled}
            data-card-choice={typeof o.key === "number" ? o.key : undefined} onClick={() => onPick(o.key)}
          >
            <span className="card-option-rd" aria-hidden />
            <b>{o.label}</b>
            {o.detail ? <span className="card-option-t">{o.detail}</span> : null}
            {o.tag ? <span className="card-option-tag">{o.tag}</span> : null}
          </button>
          {o.file ? (
            <button type="button" className="card-option-read" aria-expanded={reading === o.key} aria-label={`${o.opens}: ${o.label}`} onClick={() => setReading(reading === o.key ? null : o.key)}>
              {reading === o.key ? "Close" : o.opens}
            </button>
          ) : null}
          {o.file && reading === o.key ? <div className="cv-work">{o.file}</div> : null}
        </div>
      ))}
    </div>
  );
}

/** The line a company-page proposal adds, and the heading it goes under: what Add it does. A line that replaces
 *  bullets already on the page shows as the change, those bullets out and the line in. */
export function CardProposal({ proposal }: { proposal: Proposal | null }) {
  if (proposal?.type !== "companyLine") return null;
  return (
    <div className="card-proposal">
      {proposal.replaces.length ? (
        <>
          <p className="card-proposal-head">Updates the company page under <b>{proposal.section}</b>:</p>
          <Diff before={proposal.replaces.join("\n")} after={proposal.line} numbered={false} />
        </>
      ) : (
        <>
          <p className="card-proposal-head">Adds to the company page under <b>{proposal.section}</b>:</p>
          <div className="card-proposal-line"><Markdown text={proposal.line} /></div>
        </>
      )}
    </div>
  );
}

/** What a proposal's file holds, as its label: the version it proposes. */
function proposedVersion(p: Proposal | null, name: string): string | undefined {
  if (p?.type === "owns") return `Proposed version of what ${name} owns`;
  if (p?.type === "reference") return `New shared file ${p.name}`;
  if (p?.type === "referenceChange") return `Change to the shared file ${p.name}`;
  return p?.type === "profile" ? `Proposed update to ${name}'s profile` : undefined;
}

/** An answer on its way, in place of the card's buttons, with Undo until it goes. */
function Sending({ p, short = false }: { p: PendingAnswer; short?: boolean }) {
  return (
    <p className="card-answered card-sending" role="status">
      <span className="card-sending-said">{short ? "Sending" : `Sending: ${p.said}`}</span>
      {p.going ? null : (
        <>
          <span aria-hidden="true">·</span>
          <button type="button" className="card-undo" aria-label={`Undo ${p.said}`} onClick={() => undoAnswer(p.runId, p.index)}>Undo</button>
        </>
      )}
    </p>
  );
}

/** A press on a line's disabled button (a second click while it sends) leaves the typing focus in the line; the
 *  enabled ones put it back themselves. */
export const keepFocus = (ev: PointerEvent) => { if (ev.target instanceof Element && ev.target.closest("button:disabled")) ev.preventDefault(); };

/** A line under an open card: Enter answers it in your own words, this card only. Ask sends the words as a question,
 *  and Summarise asks for the card in three short lines; either way the card stays open for your answer. The line
 *  keeps the focus while it sends: a key pressed outside it reaches the Inbox's shortcuts, where Enter answers the
 *  cards. */
export function CardText({ name, main = false, hint, text, setText, sending, onText, onAsk, autoFocus = false }: {
  name: string;
  /** Send is the card's main button: the card asks for words. */
  main?: boolean;
  autoFocus?: boolean;
  /** What the line is for, as its placeholder and label. */
  hint: string;
  text: string;
  setText: (text: string) => void;
  sending: boolean;
  onText: (text: string) => void;
  /** Resolves whether the question went. */
  onAsk: (text: string) => Promise<boolean>;
}) {
  const input = useRef<HTMLInputElement>(null);
  const going = useRef(false);
  const said = text.trim();
  const answer = () => {
    input.current?.focus();
    if (!going.current && !sending && said) onText(said);
  };
  const ask = async (words: string, clear: boolean) => {
    input.current?.focus();
    if (going.current || sending) return;
    going.current = true;
    try { if ((await onAsk(words)) && clear) setText(""); } finally { going.current = false; }
  };
  return (
    <div className="card-text" onPointerDown={keepFocus}>
      <input
        ref={input} className="input" value={text} readOnly={sending} placeholder={hint} aria-label={hint} data-card-reply autoFocus={autoFocus}
        onChange={(ev) => setText(ev.target.value)}
        onKeyDown={(ev) => { if (ev.key === "Enter" && !ev.nativeEvent.isComposing && said) { ev.preventDefault(); answer(); } }}
      />
      <button className={`btn btn-sm ${main ? "btn-primary" : ""}`} disabled={sending || !said} data-tip="Answers the card in your words (Enter)" onClick={answer}>Send</button>
      <button className="btn btn-ghost btn-sm" disabled={sending || !said} data-tip="Sends it as a question. The card stays open." onClick={() => void ask(said, true)}>
        <Icon name="ask" size={14} /> Ask
      </button>
      <button className="btn btn-ghost btn-sm" disabled={sending} data-tip={`${name} sums it up in three short lines. The card stays open.`} onClick={() => void ask(SUMMARISE, false)}>
        <Icon name="lines" size={14} /> Summarise
      </button>
    </div>
  );
}

/** The work a card is about, above its question, so you review it first: its file (a draft, a video or a recording),
 *  or the files it compares. Nothing when it has neither. `name`: the employee's first name. */
export function CardWork({ card, runId, index, name, working }: { card: Card; runId: string; index: number; name: string; working: boolean }) {
  const going = usePendingAnswers().some(onCard(runId, index));
  if (card.files.length) return <div className="cv-work"><CardFiles runId={runId} index={index} files={card.files} /></div>;
  if (!card.file) return null;
  if (card.proposal?.type === "companyPage") return <div className="cv-work"><CardPageDiff runId={runId} index={index} path={card.file} /></div>;
  const label = proposedVersion(card.proposal, name);
  if (mediaKind(card.file)) return <div className="cv-work"><Attachment runId={runId} index={index} slot="file" path={card.file} label={label} /></div>;
  const editable = !working && !going && !card.proposal && (isOpen(card) || card.parked);
  return <div className="cv-work"><CardFile runId={runId} index={index} path={card.file} label={label} edited={card.edited} editable={editable} /></div>;
}

/** The files a card compares, each under its label: two side by side, more one at a time with Previous and Next. */
function CardFiles({ runId, index, files }: { runId: string; index: number; files: LabelledFile[] }) {
  const [at, setAt] = useState(0);
  if (files.length <= 2) {
    return <div className="card-compare">{files.map((f, n) => <Attachment key={n} runId={runId} index={index} slot={`files/${n}`} path={f.path} label={f.label} />)}</div>;
  }
  const n = Math.min(at, files.length - 1);
  return (
    <div className="card-stepper">
      <div className="card-step" role="group" aria-label="Files to compare">
        <button className="btn btn-ghost btn-sm" disabled={n === 0} onClick={() => setAt(n - 1)}><Icon name="arrowLeft" size={13} /> Previous</button>
        <span className="card-step-count num" aria-live="polite">{n + 1} of {files.length}</span>
        <button className="btn btn-ghost btn-sm" disabled={n === files.length - 1} onClick={() => setAt(n + 1)}>Next <Icon name="arrowRight" size={13} /></button>
      </div>
      <Attachment key={n} runId={runId} index={index} slot={`files/${n}`} path={files[n].path} label={files[n].label} />
    </div>
  );
}

/** One of a card's files as it shows: a video or recording plays, any other is read as text. */
function Attachment({ unless, ...p }: { runId: string; index: number; slot: string; path: string; label?: string; unless?: string[] }) {
  // Keyed by its path, so a card changed in place to another video gets a fresh player.
  return mediaKind(p.path) ? <CardMedia key={p.path} {...p} /> : <CardFile {...p} unless={unless} />;
}

/** The file a card is about, e.g. a draft, read as it is now so you see what would go out: its first lines, and the
 *  rest on Show all. Read again whenever a run changes, so a draft the employee reworked shows the new version.
 *  `slot`: which of the card's files (`file`, `files/<n>` or `item/<n>`). `label`: what it is, in place of its name,
 *  such as "Before" or the version a proposal would put in place. `unless`: texts it need not repeat, so a file that says
 *  just one of them (trimmed) shows nothing. */
function CardFile({ runId, index, path, label, slot = "file", unless, editable = false, edited = false }: {
  runId: string; index: number; path: string; label?: string; slot?: string; unless?: string[]; editable?: boolean; edited?: boolean;
}) {
  const file = useQuery(() => call("card_file", { runId, card: index, slot }), [runId, index, slot, path], ["run:updated"]);
  const [all, setAll] = useState(false);
  const [long, setLong] = useState(false);
  const [edit, setEdit] = useState<Edit>();
  const body = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    if (body.current && !all) setLong(body.current.scrollHeight > body.current.clientHeight + 1);
  }, [file.data, all]);
  useEditBox(runId, index, "file", !!edit, () => saveWords(edit, setEdit, async (base, text) => {
    await call("save_card_file", { runId, card: index, base, text });
    file.set(text);
  }));
  const current = file.data;
  if (unless && !file.error && (current === undefined || unless.some((t) => t.trim() === current.trim()))) return null;
  const canEdit = editable && !edit && !file.error && current !== undefined;
  return (
    <div className="card-file">
      <FileHead path={path} label={label} edited={edited} onEdit={canEdit ? () => setEdit(startEdit(current)) : undefined} />
      {edit ? (
        <div className="card-file-editing">
          <EditBox
            what={label ?? path.split("/").pop() ?? path} edit={edit} onText={(text) => setEdit({ ...edit, text })}
            onSave={() => void saveBox(runId, index, "file")} onCancel={() => setEdit(undefined)}
          />
        </div>
      ) : file.error ? <p className="card-file-note">{file.error}</p> : file.data === undefined ? null : (
        <>
          <div ref={body} className={`card-file-body ${all ? "" : "card-file-clip"} ${long && !all ? "card-file-fade" : ""}`}>
            <FileText path={path} text={file.data} />
          </div>
          {long ? <button className="btn btn-ghost btn-sm card-file-more" onClick={() => setAll(!all)}>{all ? "Show less" : "Show all"}</button> : null}
        </>
      )}
    </div>
  );
}

/** Words of a card being edited: what they were, what you have typed, and why the last save was refused. */
type Edit = { base: string; text: string; saving: boolean; error: string | null };

const startEdit = (base: string): Edit => ({ base, text: base, saving: false, error: null });

/** Saves `edit` with `write` when you changed it, and closes it. A refusal keeps it open, with your words and why. */
async function saveWords(edit: Edit | undefined, set: (edit: Edit | undefined) => void, write: (base: string, text: string) => Promise<void>): Promise<boolean> {
  if (!edit) return true;
  // A text box hands back every line break as \n, so words written with \r\n get their own breaks back.
  const text = edit.base.includes("\r\n") ? edit.text.replace(/\r?\n/g, "\r\n") : edit.text;
  if (text !== edit.base) {
    set({ ...edit, saving: true, error: null });
    try {
      await write(edit.base, text);
    } catch (err) {
      set({ ...edit, saving: false, error: errorMessage(err) });
      return false;
    }
  }
  set(undefined);
  return true;
}

/** While `open`, any answer to the card saves this box first (`saveEdit`). */
function useEditBox(runId: string, index: number, slot: string, open: boolean, save: () => Promise<boolean>) {
  const saveNow = useRef(save);
  saveNow.current = save;
  useEffect(() => (open ? registerEditBox(runId, index, slot, () => saveNow.current()) : undefined), [open, runId, index, slot]);
}

function EditBox({ what, edit, onText, onSave, onCancel }: { what: string; edit: Edit; onText: (text: string) => void; onSave: () => void; onCancel: () => void }) {
  return (
    <>
      <textarea
        className="input card-file-edit" value={edit.text} readOnly={edit.saving} autoFocus aria-label={`Edit ${what}`} onChange={(ev) => onText(ev.target.value)}
        ref={(el) => { if (el) { el.style.height = "auto"; el.style.height = `${el.scrollHeight + 2}px`; } }}
      />
      <div className="card-file-edit-row">
        {/* Never disabled: that drops the focus, and the next Enter would answer the card. A second press joins the first. */}
        <button className="btn btn-sm" onClick={onSave}>Save</button>
        <button className="btn btn-ghost btn-sm" disabled={edit.saving} onClick={onCancel}>Cancel</button>
        {edit.error ? <span className="card-file-edit-error" role="alert">{edit.error}</span> : null}
      </div>
    </>
  );
}

function FileHead({ path, label, edited = false, onEdit }: { path: string; label?: string; edited?: boolean; onEdit?: () => void }) {
  return (
    <div className="card-file-head">
      <Icon name="file" size={13} />
      <span className={label ? "card-file-label" : "card-file-name"} title={path}>{label ?? path.split("/").pop()}</span>
      {edited ? <span className="card-file-edited">Edited by you</span> : null}
      <span className="grow" />
      {onEdit ? <button className="btn btn-ghost btn-sm" title="Change the draft yourself" onClick={onEdit}><Icon name="edit" size={12} /> Edit</button> : null}
      <button className="btn btn-ghost btn-sm" title="Open in its app" onClick={() => void openInApp(path)}><Icon name="external" size={12} /> Open</button>
    </div>
  );
}

/** A proposed company page (the card's file at `path`) as what it changes on the page as it is now, so you read the
 *  difference, not the whole page. Open still opens the whole version. Once the two read the same (you used it), or
 *  either can't be read, the version itself shows, as any card file does. */
function CardPageDiff({ runId, index, path }: { runId: string; index: number; path: string }) {
  const file = useQuery(() => call("card_file", { runId, card: index, slot: "file" }), [runId, index, path], ["run:updated"]);
  const page = useQuery(() => call("company_page"), [], ["run:updated"]);
  if (file.error || page.error || (file.data !== undefined && file.data === page.data?.text)) {
    return <CardFile runId={runId} index={index} path={path} label="Proposed version of the company page" />;
  }
  return (
    <div className="card-file">
      <FileHead path={path} label="Changes to the company page" />
      {file.data === undefined || page.data === undefined ? null : <Diff before={page.data.text} after={file.data} />}
    </div>
  );
}

/** A file's text as a card or the reader shows it: plain text as written, anything else as markdown. A skill's page
 *  opens with what it is for, as the skill's own page shows it, not with its frontmatter. */
export function FileText({ path, text }: { path: string; text: string }) {
  if (textFile(path) === "txt") return <pre className="card-file-text">{text}</pre>;
  const { meta, body } = splitFrontmatter(text);
  if (!meta.description) return <Markdown text={text} breaks />;
  return <><p className="card-file-about">{meta.description}</p><Markdown text={body} breaks /></>;
}

/** A list to approve one by one, what the employee recommends ticked already: one row an item, opened in place,
 *  a note or your own words on any item, then Send. On a focused item, arrows move, Space ticks, Enter opens it and N
 *  adds a note; Cmd or Ctrl + Enter sends. `under`: what goes under an item, by its id. */
function ItemsCard({ runId, index, verb, items: asked, name, editable, sending, send, decline, slot, under }: {
  slot?: HTMLElement | null;
  runId: string;
  /** The card's place in the run's cards, for each item's own file. */
  index: number;
  verb: string;
  items: CardItem[];
  name: string;
  editable: boolean;
  sending: boolean;
  send: (reply: CardReply) => Promise<unknown>;
  decline: ReactNode;
  under?: (id: string) => ReactNode;
}) {
  const [ticks, setTicks] = useState<Record<string, boolean>>(() => Object.fromEntries(asked.map((i) => [i.id, i.recommended])));
  const [notes, setNotes] = useState<Record<string, string | undefined>>({});
  const [opened, setOpened] = useState<Record<string, boolean>>({});
  // Open edits, kept here so they outlast their closed rows, and the words just saved, shown until the card is read again.
  const [edits, setEdits] = useState<Record<string, Edit | undefined>>({});
  const [saved, setSaved] = useState<Record<string, { was: string; text?: string } | undefined>>({});
  useEffect(() => setSaved((x) => {
    const read = asked.filter((i) => x[i.id]?.text !== undefined && x[i.id]?.was !== i.text);
    return read.length ? { ...x, ...Object.fromEntries(read.map((i) => [i.id, { was: x[i.id]!.was }])) } : x;
  }), [asked]);
  const items = asked.map((i) => {
    const s = saved[i.id];
    return s?.text !== undefined && s.was === i.text ? { ...i, text: s.text, edited: true } : i;
  });
  const setEdit = (id: string, edit: Edit | undefined) => setEdits((x) => ({ ...x, [id]: edit }));
  const saveItem = async (id: string) => {
    const ok = await saveWords(edits[id], (edit) => setEdit(id, edit), async (base, text) => {
      await call("save_card_item", { runId, card: index, item: id, base, text });
      if (text.trim() !== base) setSaved((x) => ({ ...x, [id]: { was: base, text: text.trim() } }));
    });
    if (!ok) setOpened((x) => ({ ...x, [id]: true }));
    return ok;
  };
  const list = useRef<HTMLUListElement>(null);
  const ticked = items.filter((i) => ticks[i.id]).length;
  const noted = items.some((i) => notes[i.id]?.trim());
  const ready = !sending && (ticked > 0 || noted);
  const go = () => {
    if (ready) void send({ type: "items", picks: items.map((i) => ({ id: i.id, tick: !!ticks[i.id], note: notes[i.id]?.trim() || null })) });
  };
  return (
    <div className="card-items" onKeyDown={(ev) => { if (ev.key === "Enter" && (ev.metaKey || ev.ctrlKey)) { ev.preventDefault(); go(); } }}>
      <ul ref={list}>
        {items.map((i, n) => (
          <ItemRow
            key={i.id} item={i} runId={runId} index={index} under={under?.(i.id)} verb={verb} name={name} sending={sending} ticked={!!ticks[i.id]} note={notes[i.id]}
            file={i.file ? <Attachment runId={runId} index={index} slot={`item/${n}`} path={i.file} unless={[i.text, saved[i.id]?.was ?? i.text]} /> : null}
            open={!!opened[i.id]} setOpen={(open) => setOpened((x) => ({ ...x, [i.id]: open }))}
            editable={editable} edit={edits[i.id]} onEdit={(edit) => setEdit(i.id, edit)} onSave={() => saveItem(i.id)}
            onTick={() => setTicks((t) => ({ ...t, [i.id]: !t[i.id] }))}
            onNote={(note) => setNotes((x) => ({ ...x, [i.id]: note }))}
            onMove={(by) => (list.current?.children[n + by] as HTMLElement | undefined)?.focus()}
          />
        ))}
      </ul>
      {(() => {
        const foot = (
          <div className="card-items-foot">
            <button className="btn btn-primary btn-sm" disabled={!ready} data-card-recommended onClick={go}>
              {ticked ? `${verb} ${ticked}` : noted ? "Send notes" : verb}{slot ? <span className="kc">↵</span> : <span className="card-kbd">{MOD} ↵</span>}
            </button>
            {decline}
          </div>
        );
        return slot ? createPortal(foot, slot) : foot;
      })()}
    </div>
  );
}

/** One item as a row: its tick, its id and when, what it is about on the line under, and the button that opens it.
 *  Opened (a click on the row or Enter) it shows the text that would go out in full, its own file when that says more
 *  than the text, Edit and Note. `note`: undefined until you add one. `edit`: your open edit of its text. `under`: what
 *  belongs under it, such as a to-do for it. */
function ItemRow({ item, runId, index, file, under, verb, name, open, setOpen, editable, edit, sending, ticked, note, onEdit, onSave, onTick, onNote, onMove }: {
  item: CardItem;
  runId: string;
  index: number;
  /** The item's own file, shown inside it, so you watch and tick in one place. */
  file: ReactNode;
  under: ReactNode;
  verb: string;
  name: string;
  open: boolean;
  setOpen: (open: boolean) => void;
  editable: boolean;
  edit: Edit | undefined;
  sending: boolean;
  ticked: boolean;
  note: string | undefined;
  onEdit: (edit: Edit | undefined) => void;
  onSave: () => Promise<boolean>;
  onTick: () => void;
  onNote: (note: string | undefined) => void;
  onMove: (by: 1 | -1) => void;
}) {
  const row = useRef<HTMLLIElement>(null);
  const slot = `item:${item.id}`;
  useEditBox(runId, index, slot, !!edit, onSave);
  const noteInput = useRef<HTMLInputElement>(null);
  const addNote = () => { setOpen(true); if (note === undefined) onNote(""); else noteInput.current?.focus(); };
  const onKey = (ev: KeyboardEvent<HTMLLIElement>) => {
    if (ev.target !== ev.currentTarget || ev.metaKey || ev.ctrlKey || ev.altKey || sending) return;
    if (ev.key === "ArrowDown" || ev.key === "ArrowUp") onMove(ev.key === "ArrowDown" ? 1 : -1);
    else if (ev.key === " ") onTick();
    else if (ev.key === "Enter") setOpen(!open);
    else if (ev.key.toLowerCase() === "n") addNote();
    else return;
    ev.preventDefault();
  };
  const about = item.about ?? (open ? null : item.text);
  const opens = open ? "Close" : editable ? "Read or edit" : "Read";
  return (
    <li ref={row} className={`card-item ${ticked ? "card-item-on" : ""} ${open ? "card-item-open" : ""}`} tabIndex={0} onKeyDown={onKey}>
      <div className="card-item-row" onClick={() => setOpen(!open)}>
        <label className="card-check" onClick={(ev) => ev.stopPropagation()}>
          <input type="checkbox" tabIndex={-1} checked={ticked} disabled={sending} aria-label={`${verb} ${item.id}`} onChange={onTick} />
          <span className="card-check-box" aria-hidden><Icon name="check" size={11} strokeWidth={2} /></span>
        </label>
        <div className="card-item-words">
          <span className="card-item-head">
            <b className="card-item-id" title={item.id}>{item.id}</b>
            {item.when ? <span className="card-item-when">{item.when}</span> : null}
            {item.edited ? <span className="card-file-edited">Edited by you</span> : null}
          </span>
          {about ? <span className="card-item-about">{about}</span> : null}
        </div>
        {/* The row's own click opens it: the button says so, and takes the keyboard. */}
        <button type="button" className="btn btn-ghost btn-sm" aria-expanded={open} aria-label={`${opens} ${item.id}`}>{opens}</button>
      </div>
      {open ? (
        <div className="card-item-body">
          {edit ? (
            <div className="card-item-editing">
              <EditBox
                what={item.id} edit={edit} onText={(text) => onEdit({ ...edit, text })}
                onSave={() => void saveBox(runId, index, slot).then((ok) => { if (ok) row.current?.focus(); })}
                onCancel={() => { onEdit(undefined); row.current?.focus(); }}
              />
            </div>
          ) : <div className="card-item-text">{item.text}</div>}
          {file ? <div className="card-item-file">{file}</div> : null}
          {!edit && (editable || note === undefined) ? (
            <div className="card-item-acts">
              {editable ? <button className="btn btn-ghost btn-sm" title="Change the words yourself" disabled={sending} onClick={() => onEdit(startEdit(item.text))}><Icon name="edit" size={12} /> Edit</button> : null}
              {note === undefined ? <button className="btn btn-ghost btn-sm" disabled={sending} onClick={addNote}>Note</button> : null}
            </div>
          ) : null}
        </div>
      ) : null}
      {note !== undefined ? (
        <input
          ref={noteInput} className="input card-item-noted" autoFocus maxLength={300} placeholder={`Note for ${name} (optional)`} value={note} disabled={sending}
          onChange={(ev) => onNote(ev.target.value)}
          onKeyDown={(ev) => { if (ev.key === "Escape" && !note) { ev.preventDefault(); onNote(undefined); row.current?.focus(); } }}
        />
      ) : null}
      {under}
    </li>
  );
}
