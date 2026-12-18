import { useRef, useState } from "react";
import { call, errorMessage } from "../api/client";
import type { UsageLimits } from "../api/types";
import { capitalize, clockHM, initials, relTime, resetsLabel, untilShort } from "../lib/format";
import { useNow, useOrg, useQuery, useUsage } from "../lib/hooks";
import { activeProviders, describeLimit, limits, poolRemaining, remainingLabel, reporterScope, type LimitRow, type ProviderUsage } from "../lib/usage";
import { navigate } from "../lib/router";
import { toast } from "../lib/toasts";
import { Icon } from "./Icon";
import { Avatar, Popover } from "./ui";
import "./UsageCard.css";

const missingLabel = { unchecked: "Not checked", unreported: "Not reported", apiKey: "API key" };

type Provider = ProviderUsage & { rows: LimitRow[] };
type Meter = LimitRow["meters"][number];

function level(left: number | null) {
  return left === null ? "" : left <= 5 ? "usage-err" : left <= 20 ? "usage-warn" : "";
}

function reading(row: LimitRow) {
  if (row.partial) return "Partial";
  return row.remaining === null ? "Mixed" : remainingLabel(row.remaining);
}

function compactLabel(row: LimitRow) {
  const scope = reporterScope(row);
  const session = row.kind === "session";
  if (scope) return `${session ? "5h" : "7d"} ${scope}`;
  return session ? "5-hour" : "7-day";
}

function SidebarMeters({ provider: p }: { provider: Provider }) {
  const rows = p.rows.filter(row => row.kind !== "model");
  const units = p.accounts.length > 1 ? "Avg. left" : "Left";
  return (
    <span className="usage-provider">
      <span className="usage-provider-head">{p.name}<small>{rows.length ? units : missingLabel[p.missing]}</small></span>
      {rows.map(row => (
        <span className={`usage-row ${level(row.remaining)}`} key={row.kind}>
          <span>{compactLabel(row)}</span>
          {row.remaining === null ? <span /> : (
            <span className="usage-bar"><span style={{ transform: `scaleX(${row.remaining / 100})` }} /></span>
          )}
          <b>{reading(row)}</b>
        </span>
      ))}
    </span>
  );
}

function summary(p: Provider, now: number) {
  const windows = p.rows.map(row => {
    const reset = row.reset && row.remaining !== null ? resetsLabel(row.reset, new Date(now)) : "";
    return [describeLimit(row), reset].filter(Boolean).join(" ");
  });
  return [`${p.name}: ${windows.join(", ") || missingLabel[p.missing]}`, p.note, p.observedAt && `Checked ${relTime(p.observedAt, now)}`].filter(Boolean).join(" · ");
}

function badges(p: Provider) {
  const names = p.accounts.map(a => initials(a.name.split("@")[0]));
  return new Set(names).size === names.length ? names : names.map((_, i) => String(i + 1));
}

const hueOf = (name: string) => [...name].reduce((h, c) => (h * 31 + c.charCodeAt(0)) % 360, 7);

function Tile({ meter, badge, session, now }: { meter: Meter; badge: string; session: boolean; now: number }) {
  const { account, window: w, blocked } = meter;
  const missing = account.signedOut ? "Signed out" : session && account.sevenDay ? "Weekly only" : "Not reported";
  const remaining = w ? remainingLabel(100 - w.percent) : missing;
  const reset = w ? resetsLabel(w, new Date(now)) : "";
  const detail = blocked && account.fiveHour ? `Weekly cap reached. ${remainingLabel(100 - account.fiveHour.percent)} left on the session limit`
    : w ? `${remaining} left`
    : account.signedOut ? "Signed out. Sign in to it again in the CLI proxy to use it" : missing;
  const tip = [`${account.name}: ${detail}`, reset].filter(Boolean).join(" · ");
  const timer = blocked ? "Weekly cap" : w?.resetsAt && Date.parse(w.resetsAt) > now ? untilShort(w.resetsAt, now) : "";
  return (
    <div className={`ud-tile${w && !blocked ? " ud-meter" : ""}`} tabIndex={0} role="group" aria-label={tip} data-tip={tip}>
      {w && <span className="ud-fill" style={{ width: `${Math.max(0, 100 - w.percent)}%` }} />}
      <span className="ud-value"><Avatar name={badge} hue={hueOf(account.name)} size={20} />{remaining}</span>
      {timer && <span className="ud-time">{timer}</span>}
    </div>
  );
}

function Limit({ row, ids, now }: { row: LimitRow; ids: string[]; now: number }) {
  const { label, meters, reset, gain, remaining } = row;
  const reports = meters.filter(m => m.window);
  const single = !row.partial && remaining === null && reports.length === 1 ? reports[0] : null;
  let value = reading(row);
  let caption = remaining === null ? "limits" : meters.length > 1 ? "avg. left" : "left";
  const scope = reporterScope(row);
  if (scope) caption = `left on ${scope}`;
  if (row.partial) caption = "data";
  if (single?.window) {
    value = ids[meters.indexOf(single)];
    caption = single.window.percent === 100 ? "at limit" : `${remainingLabel(100 - single.window.percent)} left`;
  }
  const when = row.partial ? null : single?.window ?? reset;
  const time = when?.resetsAt && Date.parse(when.resetsAt) > now ? untilShort(when.resetsAt, now) : "";
  const change = gain && gain >= 0.05 ? `+${Math.round(gain * 10) / 10} pts` : "Resets";
  const next = time ? `${change} in ${time}` : when?.resetsText ? resetsLabel(when) : "";
  return (
    <div className="ud-row">
      <div className="ud-total">
        <span>{label}</span>
        <div><b>{value}</b> {caption}</div>
        {next && <small>{next}</small>}
      </div>
      {meters.length ? <div className="ud-tiles">
        {meters.map((meter, i) => <Tile key={i} meter={meter} badge={ids[i]} session={row.kind === "session"} now={now} />)}
      </div> : <div className="ud-track"><span style={{ width: `${remaining ?? 0}%` }} /></div>}
    </div>
  );
}

function ProviderDetails({ provider: p, now }: { provider: Provider; now: number }) {
  const ids = badges(p);
  const count = p.accounts.length;
  return (
    <section className="ud-group" aria-label={p.name}>
      <div className="ud-group-head">
        {p.name}
        {count > 0 && <span>{count} {count === 1 ? "account" : "accounts"}</span>}
        {p.observedAt && <span>Checked {relTime(p.observedAt, now)}</span>}
      </div>
      {p.note && <p>{capitalize(p.note)}</p>}
      {!p.rows.length && !p.note && <p>{p.missing === "apiKey" ? "API keys have no subscription limits." : missingLabel[p.missing]}</p>}
      {p.rows.map(row => <Limit key={row.label} row={row} ids={ids} now={now} />)}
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
  const providers = activeProviders(snap.employees, settings.data.harness, usage).map(p => ({ ...p, rows: limits(p, now) }));
  const mixed = providers.length > 1;
  if (!mixed && providers[0].missing === "apiKey" && usage) {
    if (open) setOpen(false);
    return <RunsToday usage={usage} now={now} />;
  }

  const title = mixed ? "Usage limits" : `${providers[0].name} usage`;
  const top = providers.flatMap(provider => provider.rows.flatMap(row => {
    const left = poolRemaining(row);
    return left === null ? [] : [{ provider, label: row.label, left }];
  }))
    .sort((a, b) => a.left - b.left)[0];
  const tip = providers.map(p => summary(p, now)).join(" · ");
  const nearest = top ? `Least left (${top.provider.name} ${top.label})` : null;
  const rail = nearest ? `${nearest} · ${tip}` : tip;
  const left = top?.left ?? null;
  return (
    <>
      <div className="usage">
        <button className="usage-open" onClick={toggle} aria-haspopup="dialog" aria-expanded={open} data-tip={open ? undefined : "Show usage details"} aria-label={`${tip}. Show details`}>
          {providers.map(p => <SidebarMeters key={p.name} provider={p} />)}
        </button>
        {usage && providers.some(p => p.name === "Claude") && <ClaudeIssues usage={usage} now={now} />}
      </div>
      <button className={`usage-mini ${level(left)}`} onClick={toggle} aria-haspopup="dialog" aria-expanded={open} data-tip={open ? undefined : nearest ?? title} aria-label={`${rail}. Show details`}>
        <span className="usage-mini-n num">{top ? remainingLabel(top.left) : "—"}</span>
        {left !== null && <span className="usage-mini-bar"><span style={{ transform: `scaleX(${left / 100})` }} /></span>}
      </button>
      <Popover anchor={anchor} open={open} onClose={() => setOpen(false)} side="right" width={providers.some(p => p.accounts.length > 1) ? 856 : 500} label={title}>
        <div className="ud">
          <div className="ud-head">
            <span className="ud-title">Usage left</span>
            <button autoFocus className="btn btn-ghost btn-sm" onClick={() => { setOpen(false); navigate({ page: "usage" }); }}>By employee <Icon name="arrowRight" size={12} /></button>
            <button className="btn btn-ghost btn-sm" onClick={refresh} disabled={refreshing}>Refresh <Icon name="refresh" size={15} /></button>
          </div>
          {providers.map(p => <ProviderDetails key={p.name} provider={p} now={now} />)}
        </div>
      </Popover>
    </>
  );
}
