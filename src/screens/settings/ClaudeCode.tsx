import { useState } from "react";
import type { ProxySettings, SetupStatus } from "../../api/types";
import { SHELL, signInCommand } from "../../lib/claudeCode";
import { CopyCommand } from "../../components/CopyCommand";
import { Icon } from "../../components/Icon";
import { Row, SaveButton, Swap, dots, useRowSave, type Change, type Saves } from "./rows";
import { ProxyRows } from "./Proxy";

export const INSTALL = "Installation";

/** The Claude Code group's line: its version (or that it is missing), then whose account runs use. */
export function claudeSummary(st: SetupStatus, proxyOn: boolean): string {
  const install = st.claude.found ? st.claude.version : "Not found";
  const account = proxyOn ? "through the CLI proxy" : st.account?.loggedIn ? (st.account.email ? `signed in as ${st.account.email}` : "signed in") : st.account ? "not signed in" : null;
  return dots(install, account);
}

/** Whether Claude Code needs you before employees can work: not installed, or not signed in with no proxy. */
export function claudeNeedsYou(st: SetupStatus, proxyOn: boolean): boolean {
  return !st.claude.found || (!proxyOn && st.account?.loggedIn === false);
}

/** Installation: where a harness was found, and Change to point OmegaStar at another copy. Save and Find
 *  automatically (an empty path) close the field once saved; a failed save keeps it open with what you typed. */
export function InstallRow({ name, tool, found, confirmed, onEdit, onSave }: {
  /** The key its saves go by, unique on the page. */
  name: string;
  /** The harness's name, "Claude Code". */
  tool: string;
  /** What setup_status last found. */
  found: { found: boolean; path: string | null; version: string | null };
  /** The saved path override, empty when it is found automatically. */
  confirmed: string;
  /** Clears a failed save once you edit or cancel. */
  onEdit: () => void;
  /** Saves a path (empty for automatic); `then` runs once it saved. */
  onSave: (path: string, then: () => void) => void;
}) {
  const [draft, setDraft] = useState<string | null>(null);
  const save = useRowSave(name);
  const failed = save?.state === "failed";
  const start = confirmed || found.path || "";
  const editing = draft !== null;
  const pill = found.found
    ? <span className="pill pill-ok"><Icon name="check" size={11} /> v{found.version}</span>
    : <span className="pill pill-err">Not found</span>;
  const submit = (path: string) => onSave(path, () => setDraft(null));
  const cancel = () => { setDraft(null); onEdit(); };

  if (editing) {
    return (
      <Row
        title={INSTALL} name={name} mark={false}
        desc={<>Where OmegaStar runs {tool} from.<span className="set-note"><button type="button" className="set-link set-link-inline" onClick={() => submit("")}>Find automatically</button></span></>}
      >
        <form className="set-field-row" onSubmit={(e) => { e.preventDefault(); if (draft.trim() !== start) submit(draft.trim()); }}>
          <input
            className="input mono set-input" value={draft} placeholder="Automatic" aria-label={`${tool} path`} autoFocus
            onChange={(e) => { setDraft(e.target.value); if (failed) onEdit(); }}
          />
          <button type="button" className="btn" onClick={cancel}>Cancel</button>
          <SaveButton state={failed ? undefined : save?.state} disabled={draft.trim() === start} />
        </form>
      </Row>
    );
  }
  return (
    <Row
      title={INSTALL} name={name}
      desc={<Swap on={`${found.found}${found.path}`}>{found.found ? <span className="mono">{found.path}</span> : `Not found. Install ${tool}, or click Change if it's somewhere else.`}</Swap>}
    >
      {pill}
      <button type="button" className="btn" onClick={() => { onEdit(); setDraft(start); }}>Change</button>
    </Row>
  );
}

/** The Claude Code group's rows: Installation and Account (with the CLI proxy it can open). */
export function ClaudeCodeRows({ st, path, proxy, proxyOn, change, saves, onStatus }: {
  /** What setup_status last found. */
  st: SetupStatus;
  /** The saved path override, empty when Claude Code is found automatically. */
  path: string;
  /** The CLI proxy as last saved. */
  proxy: ProxySettings;
  /** Whether runs go through the CLI proxy, saves still on their way included. */
  proxyOn: boolean;
  /** Saves a change to the settings, row by row. */
  change: Change;
  /** How each row's save went. */
  saves: Saves;
  /** Asks setup_status again, after a change that moves what it finds. */
  onStatus: () => void;
}) {
  const [setup, setSetup] = useState(false);
  return (
    <>
      <InstallRow
        name={INSTALL} tool="Claude Code" found={st.claude} confirmed={path}
        onEdit={() => saves.clear(INSTALL)}
        onSave={(next, then) => change(INSTALL, (x) => ({ ...x, claudePath: next || null }), () => { onStatus(); then(); })}
      />
      {proxyOn ? (
        <Row title="Account" desc="Runs use the CLI proxy's accounts, not the one Claude Code is signed in to.">
          <span className="tag">CLI proxy</span>
        </Row>
      ) : (
        <Row
          title="Account"
          desc={
            <>
              {st.account?.loggedIn ? <>{st.account.email} · {st.account.orgName}{st.account.plan ? ` · ${st.account.plan}` : null}</> : `Not signed in. Run this in ${SHELL}, then come back.`}
              {setup ? null : <span className="set-note"><button type="button" className="set-link set-link-inline" onClick={() => setSetup(true)}>Use a CLI proxy instead</button></span>}
            </>
          }
        >
          {st.account?.loggedIn ? <span className="pill pill-ok"><Icon name="check" size={11} /> Signed in</span> : <CopyCommand command={signInCommand(st.claude.path)} />}
        </Row>
      )}
      <ProxyRows
        confirmed={proxy} setup={setup} onClose={() => setSetup(false)}
        onEdit={() => saves.clear("CLI proxy")}
        onSave={(next, then) => change("CLI proxy", (x) => ({ ...x, proxy: next }), () => { onStatus(); then(); })}
      />
    </>
  );
}
