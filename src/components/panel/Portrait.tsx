import { useEffect, useRef, useState, type CSSProperties } from "react";
import type { EmployeeView } from "../../api/types";
import { firstName } from "../../lib/format";
import { toast } from "../../lib/toasts";
import { Icon } from "../Icon";
import { displayImage, useDefaultAvatars } from "../ImageField";
import { Avatar, Popover } from "../ui";

/** Their picture, filling its end of the banner. Click it to pick another, upload one or go without. */
export function Portrait({ e, onChange }: { e: EmployeeView; onChange: (image: string | null) => void }) {
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLButtonElement>(null);
  const file = useRef<HTMLInputElement>(null);
  const avatars = useDefaultAvatars(open, () => setOpen(false));
  const use = (image: string | null) => { setOpen(false); anchor.current?.focus({ preventScroll: true }); if (image !== e.image) onChange(image); };
  const upload = (f: File) => { displayImage(f).then(use, () => toast("That file is not a picture OmegaStar can read.", "err")); };
  return (
    <>
      <button ref={anchor} type="button" className="pf-face" aria-label={`Change ${firstName(e.name)}'s picture`} aria-haspopup="dialog" aria-expanded={open} onClick={() => setOpen((o) => !o)}>
        {e.image ? <img src={e.image} alt="" draggable={false} /> : <Avatar name={e.name} hue={e.hue} size={120} />}
        <span className="pf-face-pen"><Icon name="edit" size={14} /></span>
      </button>
      <Popover anchor={anchor} open={open} onClose={() => setOpen(false)} width={376} label="Picture">
        <div className="faces" role="group" aria-label="Pictures">
          {avatars && e.image && !avatars.some((a) => a.image === e.image)
            ? <button type="button" aria-label="The picture now" aria-pressed data-tip="Now" onClick={() => setOpen(false)}><img src={e.image} alt="" width={48} height={48} draggable={false} /></button> : null}
          {avatars?.map((a) => (
            <button key={a.id} type="button" aria-label={a.name} aria-pressed={a.image === e.image} data-tip={a.name} onClick={() => use(a.image)}><img src={a.image} alt="" width={48} height={48} draggable={false} /></button>
          ))}
        </div>
        <div className="faces-foot">
          <button type="button" className="btn btn-sm" onClick={() => file.current?.click()}><Icon name="image" size={13} /> Upload a picture</button>
          {e.image ? <button type="button" className="btn btn-sm btn-ghost" onClick={() => use(null)}>Remove</button> : null}
        </div>
        <input ref={file} type="file" accept="image/*" hidden onChange={(ev) => { const f = ev.target.files?.[0]; ev.target.value = ""; if (f) upload(f); }} />
      </Popover>
    </>
  );
}

// Pure black and white: one of the two reads at 4.5:1 or better on any colour at all.
const DARK = "#000000";
const LIGHT = "#ffffff";
/** The banner's own colour, the words on it, and what goes on a button filled with the words' colour. */
type Backdrop = CSSProperties & Record<"--back" | "--on" | "--on-ink", string>;
// Pictures already read this session, so a page opened again has its colour at once.
const read = new Map<string, Backdrop>();

const colours = (back: string, onDark: boolean): Backdrop =>
  ({ "--back": back, "--on": onDark ? LIGHT : DARK, "--on-ink": onDark ? DARK : LIGHT });

const initialsColour = (hue: number) => colours(`oklch(0.42 0.09 ${hue})`, true);

/** The colour down a picture's left edge, where the banner meets it, and whether light or dark words read better there. */
function edgeOf(img: HTMLImageElement): Backdrop | null {
  const canvas = document.createElement("canvas");
  canvas.width = canvas.height = 32;
  const ctx = canvas.getContext("2d");
  if (!ctx) return null;
  ctx.drawImage(img, 0, 0, 32, 32);
  // Near the top, above the shoulders of a portrait.
  const d = ctx.getImageData(0, 3, 1, 12).data;
  const rgb = [0, 1, 2].map((k) => { let sum = 0; for (let i = k; i < d.length; i += 4) sum += d[i]; return Math.round((sum * 4) / d.length); });
  const [r, g, b] = rgb.map((v) => (v / 255 <= 0.04045 ? v / 255 / 12.92 : ((v / 255 + 0.055) / 1.055) ** 2.4));
  const light = 0.2126 * r + 0.7152 * g + 0.0722 * b;
  return colours(`rgb(${rgb.join(" ")})`, 1.05 / (light + 0.05) >= (light + 0.05) / 0.05);
}

/** The banner's colours, taken from their picture so the two meet without a seam. Without a picture it is the colour of
 *  their initials. Null while the picture is being read. */
export function useBackdrop(image: string | null, hue: number): Backdrop | null {
  const [, redraw] = useState(0);
  const known = image === null ? undefined : read.get(image);
  useEffect(() => {
    if (image === null || read.has(image)) return;
    let live = true;
    const done = (c: Backdrop | null) => { read.set(image, c ?? initialsColour(hue)); if (live) redraw((n) => n + 1); };
    const img = new Image();
    img.onload = () => done(edgeOf(img));
    img.onerror = () => done(null);
    img.src = image;
    return () => { live = false; };
  }, [image, hue]);
  return image === null ? initialsColour(hue) : known ?? null;
}
