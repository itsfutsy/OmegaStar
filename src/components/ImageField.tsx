import { useEffect, useId, useRef, useState } from "react";
import { toast } from "../lib/toasts";
import { Avatar } from "./ui";
import "./ImageField.css";

/** Side of a display image, in pixels: sharp across an employee's banner on a 2x screen. */
const IMAGE_SIDE = 512;
/** The office refuses a longer picture (`MAX_IMAGE_CHARS`). */
const MAX_IMAGE_CHARS = 256 * 1024;

/** A picture as a display image: its middle square, scaled down, as a data URL. WebP where the webview writes it, else
 *  PNG (what a webview answers instead), else JPEG on white for a photo too big for that, at the best quality that fits. Rejects a file that is not a
 *  picture. */
export async function displayImage(file: File): Promise<string> {
  const bmp = await createImageBitmap(file);
  const canvas = document.createElement("canvas");
  const ctx = canvas.getContext("2d");
  if (!ctx) throw new Error("No canvas");
  try {
    const side = Math.min(bmp.width, bmp.height);
    canvas.width = canvas.height = Math.min(side, IMAGE_SIDE);
    ctx.imageSmoothingQuality = "high";
    ctx.drawImage(bmp, (bmp.width - side) / 2, (bmp.height - side) / 2, side, side, 0, 0, canvas.width, canvas.height);
  } finally {
    bmp.close();
  }
  const url = canvas.toDataURL("image/webp", 0.9);
  if (url.length <= MAX_IMAGE_CHARS) return url;
  ctx.globalCompositeOperation = "destination-over";
  ctx.fillStyle = "#fff";
  ctx.fillRect(0, 0, canvas.width, canvas.height);
  const jpegs = [0.85, 0.7].map((quality) => canvas.toDataURL("image/jpeg", quality));
  return jpegs.find((jpeg) => jpeg.length <= MAX_IMAGE_CHARS) ?? canvas.toDataURL("image/jpeg", 0.5);
}

type Avatars = typeof import("../lib/defaultAvatars").DEFAULT_AVATARS;

/** The pictures that come with the app, loaded the first time `open` is true: each is a whole picture, so nothing
 *  loads them before someone looks. `onFail` runs when they can't be read. */
export function useDefaultAvatars(open: boolean, onFail: () => void): Avatars | undefined {
  const [avatars, setAvatars] = useState<Avatars>();
  const fail = useRef(onFail);
  useEffect(() => { fail.current = onFail; });
  useEffect(() => {
    if (!open || avatars) return;
    let active = true;
    import("../lib/defaultAvatars").then(
      (m) => { if (active) setAvatars(m.DEFAULT_AVATARS); },
      () => {
        if (!active) return;
        fail.current();
        toast("Could not load the avatars. Try again.", "err");
      },
    );
    return () => { active = false; };
  }, [open, avatars]);
  return avatars;
}

/** A display image for anyone on the chart, shown in place of their initials: their avatar as it will look, and a way
 *  to choose, change or remove it. The change is part of the form it sits in, saved with the rest. */
export function ImageField({ name, hue, image, person = false, you = false, onChange }: {
  name: string; hue: number; image: string | null | undefined; person?: boolean; you?: boolean; onChange: (image: string | null) => void;
}) {
  const picker = useRef<HTMLInputElement>(null);
  const disclosure = useRef<HTMLButtonElement>(null);
  const request = useRef(0);
  const choicesId = useId();
  const [expanded, setExpanded] = useState(false);
  const avatars = useDefaultAvatars(expanded, () => setExpanded(false));

  useEffect(() => () => { request.current++; }, [image]);

  const change = (value: string | null) => {
    request.current++;
    onChange(value);
  };
  const close = () => {
    setExpanded(false);
    disclosure.current?.focus();
  };
  const pick = async (file: File | undefined) => {
    if (!file) return;
    const current = ++request.current;
    try {
      const value = await displayImage(file);
      if (current === request.current) onChange(value);
    } catch {
      if (current === request.current) toast("That file is not a picture OmegaStar can read.", "err");
    }
  };
  return (
    <div className="field" onKeyDown={(event) => {
      if (expanded && event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        close();
      }
    }}>
      <span className="field-label">Display image</span>
      <div className="row image-field-controls">
        <Avatar name={name} hue={hue} image={image} size={40} person={person} you={you} />
        <button ref={disclosure} type="button" className="btn btn-sm" aria-expanded={expanded} aria-controls={choicesId} onClick={() => setExpanded(!expanded)}>Choose avatar</button>
        <button type="button" className="btn btn-sm btn-ghost" onClick={() => picker.current?.click()}>Upload image</button>
        {image ? <button type="button" className="btn btn-sm btn-ghost" onClick={() => change(null)}>Remove</button> : null}
        <input ref={picker} type="file" accept="image/*" hidden onChange={(ev) => { void pick(ev.target.files?.[0]); ev.target.value = ""; }} />
      </div>
      {expanded ? (
        <div id={choicesId} className="image-field-choices" role="group" aria-label="Default avatars" aria-busy={!avatars}>
          {avatars?.map((avatar) => (
            <button key={avatar.id} type="button" className="image-field-choice" aria-label={`Use ${avatar.name} avatar`} aria-pressed={image === avatar.image} title={avatar.name}
              onClick={() => { change(avatar.image); close(); }}>
              <img src={avatar.image} alt="" width={48} height={48} draggable={false} />
            </button>
          ))}
        </div>
      ) : null}
      <span className="field-help">Shown in place of {you ? "your" : "their"} initials wherever {you ? "you appear" : "they appear"}.</span>
    </div>
  );
}
