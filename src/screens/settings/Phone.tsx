import { useEffect, useState } from "react";
import { call, errorMessage } from "../../api/client";
import type { RemoteStatus } from "../../api/types";
import type { Query } from "../../lib/hooks";
import { relTime, whenInline } from "../../lib/format";
import { Icon } from "../../components/Icon";
import { Switch } from "../../components/ui";
import { FailLine, Row, States, Swap, dots, sentence, useRowSave, whenAt, type Saves } from "./rows";
import pairBlur from "./pair-blur.svg";

/** The pairing card's saves and failures (starting pairing, copying its link, cancelling). */
const PHONE = "Your phone";
const PUSH = "Notifications on your phone";

/** What the phone did, in words, by what the status calls it. */
const DID: Record<string, string> = {
  connected: "Connected",
  start_task: "Started a conversation",
  answer_card: "Answered a card",
  save_card_file: "Edited a card's file",
  save_card_item: "Edited an item on a card",
  reply_to_run: "Replied",
  approve_blocked: "Allowed a blocked tool",
  approve_tidy: "Approved a tidy",
  approve_proposal: "Approved a hire",
  decline_proposal: "Declined a hire",
  set_archived: "Marked a conversation done",
  unarchive_runs: "Brought a conversation back",
  retry_run: "Retried a failed run",
  backup_now: "Started a backup",
  archive_alert: "Archived an alert",
  push_register: "Changed where its notifications go",
};

/** Where a paired phone's link stands, in words for the middle of a sentence. */
function linkWords(st: RemoteStatus): string {
  switch (st.state) {
    case "session": return "connected now";
    case "online": return st.lastSeenAt ? `last connected ${relTime(st.lastSeenAt)}` : "waiting for it to connect";
    case "pairing": return "pairing a new phone";
    case "off": case "connecting": return "connecting…";
    default: {
      const _exhaustive: never = st.state;
      return _exhaustive;
    }
  }
}

/** Whether a phone is paired; the page shows the pairing card until one is. */
export const isPaired = (st: RemoteStatus | undefined): boolean => !!st?.deviceName;

/** The Phone group's line: the phone, where its link stands, and when it last did something. */
export function phoneSummary(st: RemoteStatus): string {
  const last = st.activity[0];
  return dots(st.deviceName, linkWords(st), last ? `last used ${whenAt(last.at, true)}` : null);
}

/** The live pairing code, until its five minutes are up; it ticks so the code goes away on time. */
function useLiveCode(st: RemoteStatus | undefined) {
  const code = st?.code ?? null;
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!code) return;
    setNow(Date.now());
    const t = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(t);
  }, [code]);
  return code && Date.parse(code.expiresAt) > now ? code : null;
}

/** The pairing card at the top of the page while no phone is paired. The tile is blurred until you click it, and
 *  until then it shows a pattern that encodes nothing: the click starts pairing (or uses the code already live) and
 *  shows the real code, so a code never sits on a shared or recorded screen unasked. Copy link and Cancel keep their
 *  place while hidden, so nothing moves when the code shows. */
export function PairCard({ status, saves }: {
  /** The phone link's status, which holds the live code once pairing starts. */
  status: Query<RemoteStatus>;
  /** The page's saves, for the card's failures. */
  saves: Saves;
}) {
  const st = status.data;
  const shown = useLiveCode(st);
  const [busy, setBusy] = useState(false);
  const [copied, setCopied] = useState(false);
  /** The link of the code you chose to show; a new code starts blurred again. */
  const [revealed, setRevealed] = useState<string | null>(null);
  const save = useRowSave(PHONE);
  const open = !!shown && revealed === shown.link;

  const connect = async () => {
    saves.clear(PHONE);
    setBusy(true);
    try {
      const code = await call("remote_pair_start");
      setRevealed(code.link);
      status.reload();
    } catch (e) {
      saves.failed(PHONE, sentence(errorMessage(e)), () => void connect());
    } finally {
      setBusy(false);
    }
  };
  const show = () => {
    if (shown) setRevealed(shown.link);
    else void connect();
  };
  const cancel = async () => {
    saves.clear(PHONE);
    try { await call("remote_pair_cancel"); status.reload(); }
    catch (e) { saves.failed(PHONE, sentence(errorMessage(e)), () => void cancel()); }
  };
  const copy = async () => {
    if (!shown) return;
    try {
      await navigator.clipboard.writeText(shown.link);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1600);
    } catch (e) {
      saves.failed(PHONE, sentence(errorMessage(e)));
    }
  };

  const line = !st && status.error
    ? <span className="set-err">{sentence(status.error)}</span>
    : open ? "Scan this code with the OmegaStar app on your phone. It works for 5 minutes."
    : "Open the OmegaStar app on your phone, then click the code and scan it.";
  const key = !st && status.error ? "error" : open ? "shown" : "blur";
  return (
    <section className="set-pair" aria-labelledby="set-pair-title">
      {open ? (
        <span className="set-qr"><img src={shown.qr} width={176} height={176} alt="Pairing code for the OmegaStar app on your phone." /></span>
      ) : (
        <button type="button" className="set-qr set-qr-hidden" onClick={show} disabled={busy} aria-label="Show the pairing code">
          <img src={pairBlur} width={176} height={176} alt="" />
          <span className="set-qr-show"><States at={busy ? 1 : 0} labels={["Click to show", "Starting…"]} /></span>
        </button>
      )}
      <div className="set-pair-words">
        <h2 id="set-pair-title" className="h-lg">Pair your phone</h2>
        <p className="set-pair-sub">Read and answer your Inbox from the OmegaStar app on your phone.</p>
        <div className="set-pair-step"><Swap on={key}>{line}</Swap></div>
        {st?.error ? <p className="set-pair-note set-err">{sentence(st.error)}</p> : null}
        <FailLine id="set-pair-fail" save={save} />
        <div className="set-pair-acts" data-shown={open}>
          <button type="button" className="btn" onClick={() => void copy()}>
            <States at={copied ? 1 : 0} labels={[<><Icon name="copy" size={13} />Copy link</>, <><Icon name="check" size={13} />Copied</>]} />
          </button>
          <button type="button" className="btn" onClick={() => void cancel()}>Cancel</button>
        </div>
        <p className="set-privacy">
          <Icon name="lock" size={12} />
          <span>Your phone reaches this computer through OmegaStar's relay, sealed so the relay can't read it.</span>
        </p>
      </div>
    </section>
  );
}

/** The paired phone's rows, inside the Phone group: the phone with where its link stands and Unpair, its
 *  notifications switch, and what it did lately when it did anything. A failed unpair shows on the phone's row. */
export function PhoneRows({ status, saves }: {
  /** The phone link's status: the paired phone and its activity. */
  status: Query<RemoteStatus>;
  /** The page's saves, for Unpair and the notifications switch. */
  saves: Saves;
}) {
  const st = status.data;
  const [busy, setBusy] = useState(false);
  if (!st?.deviceName) return null;
  const name = st.deviceName;

  const unpair = async () => {
    saves.clear(name);
    setBusy(true);
    try {
      await call("remote_unpair");
      status.reload();
    } catch (e) {
      saves.failed(name, sentence(errorMessage(e)), () => void unpair());
    } finally {
      setBusy(false);
    }
  };
  const setPush = async (on: boolean) => {
    status.set({ ...st, pushOn: on });
    saves.saving(PUSH);
    try {
      status.set(await call("remote_set_push", { on }));
      saves.saved(PUSH);
    } catch (e) {
      status.reload();
      saves.failed(PUSH, sentence(errorMessage(e)), () => void setPush(on));
    }
  };

  return (
    <>
      <Row
        title={name}
        desc={
          <Swap on={`${st.state}${st.lastSeenAt}${st.error}`}>
            Paired. {sentence(linkWords(st))}
            {st.error ? <span className="set-note set-err">{sentence(st.error)}</span> : null}
          </Swap>
        }
      >
        <button className="btn" onClick={() => void unpair()} disabled={busy}><States at={busy ? 1 : 0} labels={["Unpair", "Unpairing…"]} /></button>
      </Row>
      <Row title={PUSH} desc="Your phone gets the notifications this computer shows. Their titles pass through the relay to reach it.">
        <Switch checked={st.pushOn} onChange={(v) => void setPush(v)} label="Notifications on your phone" />
      </Row>
      {st.activity.length ? (
        <Row
          title="Phone activity"
          desc={
            <>
              What this phone did lately. Unpair it if any of this was not you.
              {st.activity.map((a, i) => <span key={i} className="set-note">{DID[a.what] ?? a.what}, {whenInline(a.at)}</span>)}
            </>
          }
        />
      ) : null}
    </>
  );
}
