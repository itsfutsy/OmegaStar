import { useMemo, useState } from "react";
import { call } from "../api/client";
import type { SkillSource } from "../api/types";
import { useQuery } from "../lib/hooks";
import { Icon } from "./Icon";
import { ErrorNote, Skeleton } from "./ui";
import "./SkillPicker.css";

const GROUPS: { source: SkillSource; label: string }[] = [
  { source: "user", label: "Yours" },
  { source: "synced", label: "claude.ai" },
];

/** Rows shown before "Show all": the list renders inline (no inner scroll), so a long catalog is capped. */
const COLLAPSED_ROWS = 6;

/** Only skills that can be copied into the employee's own collection. */
export function SkillPicker({ keys, onChange }: {
  keys: string[]; onChange: (keys: string[]) => void;
}) {
  const [q, setQ] = useState("");
  const [all, setAll] = useState(false);
  const scan = useQuery(() => call("importable_skills"), []);
  const sources = scan.data;
  const catalog = sources?.catalog;
  const selected = useMemo(() => new Set(keys), [keys]);
  const filtered = useMemo(() => {
    const needle = q.trim().toLowerCase();
    return (catalog ?? []).filter((s) => !needle || s.name.toLowerCase().includes(needle) || s.description.toLowerCase().includes(needle));
  }, [catalog, q]);

  const capped = !all && !q.trim() && filtered.length > COLLAPSED_ROWS + 1;
  const shown = useMemo(() => {
    const ordered = GROUPS.flatMap((g) => filtered.filter((s) => s.source === g.source));
    if (!capped) return new Set(ordered.map((s) => s.id));
    // Selected skills stay visible even when they fall below the cap.
    return new Set([...ordered.slice(0, COLLAPSED_ROWS).map((s) => s.id), ...keys]);
  }, [filtered, capped, keys]);

  const toggle = (id: string) => onChange(selected.has(id) ? keys.filter((k) => k !== id) : [...keys, id]);

  return (
    <div className="sp">
      <div className="sp-top">
        <div className="input-affix grow">
          <span className="affix"><Icon name="search" size={13} /></span>
          <input className="input" value={q} onChange={(e) => setQ(e.target.value)} placeholder="Search your skills" aria-label="Search skills" />
        </div>
        <span className="sp-count num">
          {keys.length} to import
        </span>
      </div>
      <div className={`sp-list ${capped ? "sp-list-capped" : ""}`}>
        {!catalog ? (
          scan.error ? <div style={{ padding: 12 }}><ErrorNote text={scan.error} onRetry={scan.reload} /></div>
            : <div className="stack" style={{ gap: 10, padding: 12 }}><Skeleton /><Skeleton w="80%" /><Skeleton w="60%" /></div>
        ) : null}
        {catalog && catalog.length === 0 && !q.trim() ? (
          <div className="empty sp-none">
            <Icon name="layers" size={22} />
            <span className="empty-title">No skills to import</span>
            <p>OmegaStar looked in <span className="mono">{sources?.skillsDir ?? "your Claude Code skills folder"}</span>.</p>
            {sources?.error ? <p className="sp-none-err mono">{sources.error}</p> : null}
            <button type="button" className="btn btn-sm" onClick={scan.reload} disabled={scan.loading}>
              <Icon name="refresh" size={12} /> {scan.loading ? "Scanning…" : "Rescan"}
            </button>
          </div>
        ) : null}
        {catalog && filtered.length === 0 && q.trim() ? <div className="sp-empty">No skills match “{q.trim()}”.</div> : null}
        {GROUPS.map((g) => {
          const items = filtered.filter((s) => s.source === g.source && shown.has(s.id));
          if (items.length === 0) return null;
          return (
            <div key={g.source} className="sp-group">
              <div className="sp-group-label">{g.label}</div>
              {items.map((s) => {
                const on = selected.has(s.id);
                return (
                  <label key={s.id} className={`sp-row ${on ? "sp-row-on" : ""}`}>
                    <input type="checkbox" checked={on} onChange={() => toggle(s.id)} />
                    <span className="sp-check" aria-hidden><Icon name="check" size={11} strokeWidth={2} /></span>
                    <span className="stack grow" style={{ minWidth: 0 }}>
                      <span className="sp-name">{s.name}</span>
                      <span className="sp-desc">{s.description}</span>
                    </span>
                  </label>
                );
              })}
            </div>
          );
        })}
      </div>
      {capped ? (
        <button type="button" className="sp-more" onClick={() => setAll(true)}>
          Show all {filtered.length} skills <Icon name="chevronDown" size={12} />
        </button>
      ) : null}
      {catalog && catalog.length > 0 && sources && sources.unreadable > 0 ? (
        <div className="sp-warn" title={sources.error ?? undefined}>
          <Icon name="alert" size={12} />
          <span className="grow">{sources.unreadable === 1 ? "1 skill couldn't be read." : `${sources.unreadable} skills couldn't be read.`}</span>
          <button type="button" className="sp-link" onClick={scan.reload} disabled={scan.loading}>{scan.loading ? "Scanning…" : "Rescan"}</button>
        </div>
      ) : null}
    </div>
  );
}
