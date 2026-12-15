import { useRef, useState } from "react";
import { call, errorMessage } from "../api/client";
import type { AccountUsage, UsageLimits, UsageWindow } from "../api/types";
import { capitalize, clockHM, relTime, resetsLabel, untilShort } from "../lib/format";
import { useNow, useOrg, useQuery, useUsage } from "../lib/hooks";
import { accountWarning, activeProviders, highestWindow, limits, type ProviderUsage } from "../lib/usage";
import { navigate } from "../lib/router";
import { toast } from "../lib/toasts";
import { Icon } from "./Icon";
import { Avatar, Popover } from "./ui";
import "./UsageCard.css";

const level = (w: UsageWindow | null) => (!w ? "" : w.percent >= 95 ? "usage-err" : w.percent >= 80 ? "usage-warn" : "");
const pct = (w: UsageWindow | null) => w ? `${Math.round(w.percent)}%` : "—";

const missingLabel = { unchecked: "Not checked", unreported: "Not reported", apiKey: "API key" };

function summary(p: ProviderUsage, now: number) {
  const describe = (w: UsageWindow | null) => w ? `${pct(w)} used ${resetsLabel(w, new Date(now))}`.trim() : missingLabel[p.missing];
  const reading = p.fiveHour || p.sevenDay ? `5-hour ${describe(p.fiveHour)}, 7-day ${describe(p.sevenDay)}` : missingLabel[p.missing];
  return [`${p.name}: ${reading}`, p.note, p.observedAt && `Checked ${relTime(p.observedAt, now)}`, accountWarning(p.accounts)].filter(Boolean).join(" · ");
}

/** A steady colour per account name, as employees have. */
const hueOf = (name: string) => [...name].reduce((h, c) => (h * 31 + c.charCodeAt(0)) % 360, 7);
const hot = (w: UsageWindow) => (w.percent >= 80 ? " ud-hot" : "");

/** One account's share of a limit: its meter fills the tile behind its name, with time left until it resets. */
function Tile({ a, w: reported, now }: { a: AccountUsage; w: UsageWindow; now: number }) {
  const blocked = reported === a.fiveHour && a.blockedByWeek;
  const w = blocked && a.sevenDay ? a.sevenDay : reported;
  const left = w.resetsAt ? untilShort(w.resetsAt, now) : "";
  const detail = blocked ? `7-day limit reached · ${pct(reported)} used in 5 hours` : `${pct(w)} used`;
  return (
    <div className={`ud-tile${hot(w)}`} tabIndex={0} data-tip={`${a.name}: ${detail}${w.resetsAt ? ` · ${resetsLabel(w, new Date(now))}` : ""}`}>
      <span className="ud-fill" style={{ width: `${Math.min(100, w.percent)}%` }} />
      <Avatar name={a.name} hue={hueOf(a.name)} size={16} />
      <span className="ud-name">{a.name.split("@")[0]}</span>
      <span className="ud-pct num">{pct(w)}</span>
      {left ? <span className="ud-left num"><Icon name="refresh" size={10} />{left}</span> : null}
    </div>
  );
}

function ProviderDetails({ provider: p, mixed, now }: { provider: ProviderUsage; mixed: boolean; now: number }) {
  const [expanded, setExpanded] = useState(false);
  const rows = limits(p);
  const count = p.accounts.length;
  return (
    <section className="ud-group">
      <div className="ud-group-head">
        {mixed && p.name}
        {p.observedAt && <span className="ud-checked">Checked {relTime(p.observedAt, now)}</span>}
        {rows.some(r => r.total.resetsAt || r.total.resetsText) && <small>{count > 1 ? "First reset" : "Resets"}</small>}
      </div>
      {p.note && <p>{capitalize(p.note)}</p>}
      {!rows.length && !p.note && <p>{p.missing === "apiKey" ? "API keys have no subscription limits." : missingLabel[p.missing]}</p>}
      {rows.map(({ label, total, each }) => (
        <div key={label}>
          <div className={`ud-meter${hot(total)}`}>
            <span>{label}</span>
            <span className="ud-track"><span style={{ width: `${Math.min(100, total.percent)}%` }} /></span>
            <b>{pct(total)} <span>used</span></b>
            <small>{resetsLabel(total, new Date(now)).replace(/^Resets /, "")}</small>
          </div>
          {expanded && <div className="ud-tiles">{p.accounts.map((a, i) => {
            const w = each(a);
            return w && <Tile key={`${i}-${a.name}`} a={a} w={w} now={now} />;
          })}</div>}
        </div>
      ))}
      {count > 0 && rows.length > 0 && <div className="ud-footer">
        {!expanded && accountWarning(p.accounts)}
        <button aria-expanded={expanded} onClick={() => setExpanded(!expanded)}>
          {expanded ? "Hide" : "Show"} {count} {count === 1 ? "account" : "accounts"}
        </button>
      </div>}
    </section>
  );
}

/** API-key accounts have no usage limits, so the card counts today's runs instead. It opens the Usage page. */
function RunsToday({ usage, now }: { usage: UsageLimits; now: number }) {
  const runs = useQuery(() => call("runs", { employeeId: null, limit: 500 }), [], ["run:updated"]);
  const startToday = new Date().setHours(0, 0, 0, 0);
  const n = runs.data?.filter((r) => Date.parse(r.createdAt) >= startToday).length ?? "—";
  const said = n === "—" ? "Runs today unavailable" : `${n} ${n === 1 ? "run" : "runs"} today`;
  const open = () => navigate({ page: "usage" });
  return (
    <>
      <div className="usage" aria-label="Runs today" title="API-key accounts have no usage limits">
        <button className="usage-open" onClick={open} aria-label={`${said}. Show usage by employee`}>
          <span className="usage-head"><span>Runs today</span><span className="mono num">{n}</span></span>
        </button>
        <ClaudeIssues usage={usage} now={now} />
      </div>
      <button className="usage-mini" onClick={open} data-tip={said} aria-label={`${said}. Show usage by employee`}>
        <span className="usage-mini-cost mono num">{n}</span>
      </button>
    </>
  );
}

/** Schedules wait for the account the office was set up with; the button makes the signed-in one the office's own. */
function AccountIssue({ message, signedInAs }: { message: string; signedInAs: string | null }) {
  const [busy, setBusy] = useState(false);
  const use = () => {
    setBusy(true);
    call("use_signed_in_account").catch((e) => toast(errorMessage(e), "err")).finally(() => setBusy(false));
  };
  return (
    <div className="usage-note usage-note-warn">
      <span>{message}</span>
      {signedInAs ? <button className="btn btn-sm" onClick={use} disabled={busy}>Use {signedInAs} for the office</button> : null}
    </div>
  );
}

function ClaudeIssues({ usage, now }: { usage: UsageLimits; now: number }) {
  const held = usage.heldUntil && Date.parse(usage.heldUntil) > now ? new Date(usage.heldUntil) : null;
  const day = held && held.toDateString() !== new Date(now).toDateString() ? held.toLocaleDateString(undefined, { weekday: "short" }) + " " : "";
  return <>
    {held && <div className="usage-note usage-note-warn">
      {usage.heldForRateLimit ? "Claude is limiting requests." : "Claude reached its usage limit."} Work on Claude can retry {day}at {clockHM(held.getHours(), held.getMinutes())}.
    </div>}
    {usage.accountIssue && <AccountIssue {...usage.accountIssue} />}
    {usage.proxyIssue && <div className="usage-note usage-note-warn">{usage.proxyIssue}</div>}
  </>;
}

export function UsageCard() {
  const { snap } = useOrg();
  const settings = useQuery(() => call("settings"), [], ["org:changed"]);
  const { usage, refreshing, refresh } = useUsage();
  const now = useNow(60_000);
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLElement | null>(null);
  const toggle = (e: React.MouseEvent<HTMLElement>) => {
    anchor.current = e.currentTarget;
    setOpen(o => !o);
  };

  if (!snap) return null;
  if (settings.error) {
    if (open) setOpen(false);
    const retry = "Retry loading usage settings";
    return (
      <>
        <div className="usage">
          <button className="usage-open" onClick={settings.reload} disabled={settings.loading} aria-label={retry}>
            <span className="usage-head">Usage unavailable · Retry</span>
          </button>
        </div>
        <button className="usage-mini" onClick={settings.reload} disabled={settings.loading} data-tip={retry} aria-label={retry}>
          <Icon name="refresh" size={14} />
        </button>
      </>
    );
  }
  if (!settings.data) return null;
  const providers = activeProviders(snap.employees, settings.data.harness, usage);
  const mixed = providers.length > 1;
  if (!mixed && providers[0].missing === "apiKey" && usage) {
    if (open) setOpen(false);
    return <RunsToday usage={usage} now={now} />;
  }

  const title = mixed ? "Usage limits" : `${providers[0].name} usage`;
  const top = highestWindow(providers);
  const near = top?.provider ?? providers.find(p => p.missing !== "apiKey") ?? providers[0];
  const tip = providers.map(p => summary(p, now)).join(" · ");
  const rail = top ? `Highest usage (${top.provider.name} ${top.label}) · ${tip}` : tip;
  return (
    <>
      <div className="usage">
        <button className="usage-open" onClick={toggle} aria-haspopup="dialog" aria-expanded={open} data-tip={tip} aria-label={`${tip}. Show details`}>
          <span className="usage-grid usage-legend"><span>Used</span><span>5h</span><span>7d</span></span>
          {providers.map(p => (
            <span key={p.name} className={`usage-grid usage-row${near === p ? " usage-near" : ""}`}>
              <span>{p.name}</span>
              {p.fiveHour || p.sevenDay ? <>
                <b className={level(p.fiveHour)}>{pct(p.fiveHour)}</b>
                <b className={level(p.sevenDay)}>{pct(p.sevenDay)}</b>
              </> : <span className="usage-status">{missingLabel[p.missing]}</span>}
            </span>
          ))}
        </button>
        {usage && providers.some(p => p.name === "Claude") && <ClaudeIssues usage={usage} now={now} />}
      </div>
      <button className={`usage-mini ${level(top?.window ?? null)}`} onClick={toggle} aria-haspopup="dialog" aria-expanded={open} data-tip={rail} aria-label={`${rail}. Show details`}>
        <span className="usage-mini-n num">{pct(top?.window ?? null)}</span>
        {top && <span className="usage-mini-bar"><span style={{ transform: `scaleX(${Math.min(100, top.window.percent) / 100})` }} /></span>}
      </button>
      <Popover anchor={anchor} open={open} onClose={() => setOpen(false)} side="right" width={500} label={title}>
        <div className="ud">
          <div className="ud-head">
            <span className="ud-title">{title}</span>
            <button autoFocus className="btn btn-ghost btn-sm" onClick={() => { setOpen(false); navigate({ page: "usage" }); }}>By employee <Icon name="arrowRight" size={12} /></button>
            <button className="btn btn-ghost btn-icon btn-sm" onClick={refresh} disabled={refreshing} aria-label="Refresh" data-tip="Refresh"><Icon name="refresh" size={15} /></button>
          </div>
          {providers.map(p => <ProviderDetails key={p.name} provider={p} mixed={mixed} now={now} />)}
        </div>
      </Popover>
    </>
  );
}
