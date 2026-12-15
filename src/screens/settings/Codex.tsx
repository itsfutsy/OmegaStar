import type { CodexLimits, CodexStatus, UsageWindow } from "../../api/types";
import { capitalize, resetsLabel } from "../../lib/format";
import { useNow, useUsage } from "../../lib/hooks";
import { SHELL, codexSignInCommand } from "../../lib/claudeCode";
import { CopyCommand } from "../../components/CopyCommand";
import { Icon } from "../../components/Icon";
import { InstallRow } from "./ClaudeCode";
import { Row, dots, type Change, type Saves } from "./rows";

/** The Codex rows' save keys: their titles are the Claude Code group's too. */
const INSTALL = "Codex installation";

/** The Codex group's line: its version (or that it is missing), then whose account or which provider runs use. */
export function codexSummary(codex: CodexStatus): string {
  const a = codex.account;
  const account = !a ? null : a.provider ? `through ${a.provider}` : a.signedIn ? (a.email ? `signed in as ${a.email}` : "signed in") : "not signed in";
  return dots(codex.found ? codex.version : "Not found", account);
}

/** Whether Codex needs you before employees can run on it: not installed, or not signed in. */
export function codexNeedsYou(codex: CodexStatus): boolean {
  return !codex.found || codex.account?.signedIn === false;
}

/** "5-hour 12% used, resets 3:15 pm". */
function windowSaid(label: string, w: UsageWindow | null, now: Date): string | null {
  if (!w) return null;
  const resets = resetsLabel(w, now);
  return `${label} ${Math.round(w.percent)}% used${resets ? `, ${resets.replace(/^Resets/, "resets")}` : ""}`;
}

/** Codex's own windows, or why there are none. */
function limitsSaid(limits: CodexLimits | null | undefined, now: Date): string {
  if (!limits) return "Not checked yet.";
  const said = dots(windowSaid("5-hour", limits.fiveHour, now), windowSaid("7-day", limits.sevenDay, now));
  return said || limits.note || "Codex reported no limits.";
}

/** The Codex group's rows: Installation, Account (or the model provider its config routes through) and Usage limits. */
export function CodexRows({ codex, path, change, saves, onStatus }: {
  /** What setup_status last found. */
  codex: CodexStatus;
  /** The saved path override, empty when Codex is found automatically. */
  path: string;
  /** Saves a change to the settings, row by row. */
  change: Change;
  /** How each row's save went. */
  saves: Saves;
  /** Asks setup_status again, after a change that moves what it finds. */
  onStatus: () => void;
}) {
  const { usage } = useUsage();
  const now = new Date(useNow(60_000));
  const a = codex.account;
  return (
    <>
      <InstallRow
        name={INSTALL} tool="Codex" found={codex} confirmed={path}
        onEdit={() => saves.clear(INSTALL)}
        onSave={(next, then) => change(INSTALL, (x) => ({ ...x, codexPath: next || null }), () => { onStatus(); then(); })}
      />
      {!a ? null : a.provider ? (
        <Row title="Account" name="Codex account" desc={`Uses the ${a.provider} model provider from your Codex config.`}>
          <span className="tag">Model provider</span>
        </Row>
      ) : (
        <Row
          title="Account" name="Codex account"
          desc={a.signedIn ? dots(a.email, a.plan && capitalize(a.plan)) : `Not signed in. Run this in ${SHELL}, then come back.`}
        >
          {a.signedIn ? <span className="pill pill-ok"><Icon name="check" size={11} /> Signed in</span> : <CopyCommand command={codexSignInCommand(codex.path)} />}
        </Row>
      )}
      {codex.found ? <Row title="Usage limits" name="Codex usage limits" desc={limitsSaid(usage?.codex, now)} /> : null}
    </>
  );
}
