import { useEffect, useRef, useState, type ReactNode } from "react";
import { Icon, type IconName } from "../Icon";
import { Popover } from "../ui";

export type PickOption<V> = { value: V; label: string; note?: string; group?: string; icon?: IconName; face?: ReactNode };

/** A value you pick: its words, and a menu of the others with a line about each. `typed` adds a box at the foot for one
 *  that isn't listed. */
export function PickMenu<V extends string | null>({ label, value, options, onPick, width = 260, typed, note }: {
  label: string; value: V; options: PickOption<V>[]; onPick: (v: V) => void; width?: number;
  typed?: { label: string; placeholder: string; mono?: boolean; onPick: (text: string) => void };
  /** Said under the list, such as why it is short. */
  note?: string;
}) {
  const [open, setOpen] = useState(false);
  const [text, setText] = useState("");
  const anchor = useRef<HTMLButtonElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const at = options.find((o) => o.value === value);
  const choices = () => [...(list.current?.querySelectorAll<HTMLElement>("[role=option]") ?? [])];
  useEffect(() => {
    if (!open) return;
    const f = requestAnimationFrame(() => {
      const all = choices();
      (all.find((o) => o.ariaSelected === "true") ?? all[0])?.focus();
    });
    return () => cancelAnimationFrame(f);
  }, [open]);
  const shut = () => { setOpen(false); setText(""); };
  const pick = (v: V) => { shut(); anchor.current?.focus({ preventScroll: true }); if (v !== value) onPick(v); };

  return (
    <>
      <button
        ref={anchor} type="button" className="pick" aria-haspopup="listbox" aria-expanded={open} aria-label={`${label}: ${at?.label ?? value ?? "none"}`}
        onClick={() => setOpen((o) => !o)}
      >
        {at?.face}<span className="pick-text">{at?.label ?? value}</span><Icon name="chevronDown" size={13} />
      </button>
      <Popover anchor={anchor} open={open} onClose={shut} align="end" width={width} label={label}>
        <div ref={list} className="menu pick-list" role="listbox" aria-label={label} onKeyDown={(ev) => {
          const all = choices(), i = all.findIndex((o) => o === document.activeElement);
          const to = ev.key === "ArrowDown" ? i + 1 : ev.key === "ArrowUp" ? i - 1 : ev.key === "Home" ? 0 : ev.key === "End" ? all.length - 1 : null;
          if (to === null) return;
          ev.preventDefault();
          all[Math.max(0, Math.min(all.length - 1, to))]?.focus();
        }}>
          {options.map((o, i) => (
            <div key={o.value ?? ""} role="presentation">
              {o.group && o.group !== options[i - 1]?.group ? <div className="pick-group">{o.group}</div> : null}
              <button type="button" role="option" aria-selected={o.value === value} className="menu-item pick-item" onClick={() => pick(o.value)}>
                {o.face ?? (o.icon ? <Icon name={o.icon} size={15} /> : null)}
                <span className="pick-words"><span>{o.label}</span>{o.note ? <small>{o.note}</small> : null}</span>
                {o.value === value ? <Icon name="check" size={14} className="pick-check" /> : null}
              </button>
            </div>
          ))}
        </div>
        {note ? <p className="pick-note">{note}</p> : null}
        {typed ? (
          <form className="pick-typed" onSubmit={(ev) => { ev.preventDefault(); const t = text.trim(); if (t) { shut(); anchor.current?.focus({ preventScroll: true }); typed.onPick(t); } }}>
            <input className={`input ${typed.mono ? "mono" : ""}`} value={text} onChange={(ev) => setText(ev.target.value)} placeholder={typed.placeholder} aria-label={typed.label} spellCheck={false} />
            <button className="btn" disabled={!text.trim()}>Use</button>
          </form>
        ) : null}
      </Popover>
    </>
  );
}
