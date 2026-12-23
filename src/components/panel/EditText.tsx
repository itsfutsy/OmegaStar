import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { toast } from "../../lib/toasts";
import { Icon } from "../Icon";

/** Words shown on the page that become a box to type in when clicked, in the same place and size. Return or a click
 *  elsewhere saves, Escape puts them back. When a save fails the box stays open with what was typed. A box that goes
 *  away with its page (a link or a notification opened another) saves first. */
export function EditText({ value, label, onSave, show, className = "", placeholder = "", required = false, breaks = "none", onRemove, start = false, onEnd, onTyping }: {
  value: string;
  /** What this is, for a screen reader: "Title". */
  label: string;
  /** Saves the words; false when that failed. `from` is what they were when typing began. */
  onSave: (text: string, from: string) => Promise<boolean>;
  /** How it reads while nobody is typing, when that differs from the words themselves. */
  show?: ReactNode;
  className?: string; placeholder?: string;
  /** It can't be left empty: clearing it puts the old words back. */
  required?: boolean;
  /** How a new line is typed: not at all, with Shift+Return, or with Return, which leaves Cmd+Return to save. */
  breaks?: "none" | "shift" | "return";
  /** Adds a tick and a bin beside the words being typed. */
  onRemove?: (from: string) => Promise<boolean>;
  /** Opens ready to type, for something being added. `onEnd` runs when it closes. */
  start?: boolean; onEnd?: () => void;
  /** Told true when the box opens and false when it closes or goes away. */
  onTyping?: (on: boolean) => void;
}) {
  // The words it opened on go with the draft: a run may change them on the page meanwhile.
  const [edit, setEdit] = useState<{ draft: string; from: string } | null>(start ? { draft: value, from: value } : null);
  const [busy, setBusy] = useState(false);
  const box = useRef<HTMLTextAreaElement>(null);
  const face = useRef<HTMLButtonElement>(null);
  const toFace = useRef(false);
  const editing = edit !== null;

  useLayoutEffect(() => {
    const b = box.current;
    if (editing && b) {
      b.focus({ preventScroll: true });
      b.setSelectionRange(b.value.length, b.value.length);
    } else if (toFace.current) {
      toFace.current = false;
      if (document.activeElement === document.body) face.current?.focus({ preventScroll: true }); // Unless you moved on while it saved.
    }
  }, [editing]);

  // Before the paint, so what was held back while typing is on the page the moment the box closes.
  useLayoutEffect(() => {
    if (!editing) return;
    onTyping?.(true);
    return () => onTyping?.(false);
  }, [editing, onTyping]);

  const send = async (text: string, from: string) => {
    const ok = await onSave(text, from);
    if (!ok && !box.current) { // The page has gone, so no box is left to keep the words in.
      toast("What you typed isn't saved.", "err", { label: "Copy it", run: () => void navigator.clipboard.writeText(text) });
    }
    return ok;
  };

  /** Saves the words still being typed, or null when there are none to save. */
  const leave = useRef<(() => void) | null>(null);
  useEffect(() => {
    const text = edit?.draft.trim();
    leave.current = edit && !busy && text && text !== edit.from.trim() ? () => void send(text, edit.from) : null;
  });
  useEffect(() => () => leave.current?.(), []);

  /** `byKey`: the keyboard closed it, so focus goes back to the words. A click elsewhere has already moved it. */
  const close = (byKey: boolean) => { leave.current = null; toFace.current = byKey; setEdit(null); onEnd?.(); };
  const during = async (work: Promise<boolean>, byKey: boolean) => {
    setBusy(true);
    const ok = await work;
    setBusy(false);
    if (ok) close(byKey);
    else if (byKey) box.current?.focus({ preventScroll: true });
  };
  const save = (byKey: boolean) => {
    if (!edit || busy) return;
    const text = edit.draft.trim();
    if (text === edit.from.trim() || (!text && required)) close(byKey);
    else void during(send(text, edit.from), byKey);
  };

  if (!edit) {
    return (
      <button
        ref={face} type="button" className={`ed ${className} ${value ? "" : "ed-empty"}`} aria-label={`${label}: ${value || "empty"}. Click to change`}
        onClick={() => setEdit({ draft: value, from: value })}
      >
        <span className="ed-text">{value ? show ?? value : placeholder}</span><Icon name="edit" size={13} className="ed-pen" />
      </button>
    );
  }
  const stay = (ev: React.MouseEvent) => ev.preventDefault(); // Keeps the box focused, so pressing a tool is not a click elsewhere.
  return (
    <span className={`ed ed-on ${onRemove ? "ed-tools" : ""} ${className}`} aria-busy={busy}>
      {/* The same words, unseen, give the box its size as they are typed. */}
      <span className="ed-grow" aria-hidden>{`${edit.draft || placeholder}\u200b`}</span>
      <textarea
        ref={box} rows={1} value={edit.draft} readOnly={busy} aria-label={label} placeholder={placeholder} spellCheck={breaks !== "return"}
        onChange={(ev) => setEdit({ ...edit, draft: breaks === "none" ? ev.target.value.replace(/\n/g, " ") : ev.target.value })}
        onBlur={(ev) => { if (document.activeElement !== ev.target) save(false); }} // Still active: the whole window lost focus.
        onKeyDown={(ev) => {
          if (ev.nativeEvent.isComposing) return;
          if (ev.key === "Escape") {
            ev.preventDefault();
            ev.stopPropagation();
            if (!busy) close(true);
          } else if (ev.key === "Enter" && !(breaks === "shift" && ev.shiftKey) && (breaks !== "return" || ev.metaKey || ev.ctrlKey)) {
            ev.preventDefault();
            save(true);
          }
        }}
      />
      {onRemove ? (
        <span className="ed-acts">
          <button type="button" aria-label="Save this line" data-tip="Save" disabled={busy} onMouseDown={stay} onClick={() => save(true)}><Icon name="check" size={14} /></button>
          <button type="button" className="ed-remove" aria-label="Remove this line" data-tip="Remove" disabled={busy} onMouseDown={stay} onClick={() => void during(onRemove(edit.from), false)}><Icon name="trash" size={14} /></button>
        </span>
      ) : null}
    </span>
  );
}
