import { useEffect, useRef, useState, type RefObject, type SyntheticEvent, type VideoHTMLAttributes } from "react";
import { convertFileSrc } from "@tauri-apps/api/core";
import { call } from "../../api/client";
import { holdMedia } from "../../lib/holdMedia";
import { openInApp } from "../../lib/reader";
import { Icon } from "../Icon";
import { Overlay } from "../ui";

/** Whether a path is a video or a recording a card plays, by its extension, as `cards::file_kind` in Rust judges it. */
export const mediaKind = (path: string): "video" | "audio" | null => {
  const ext = /\.([a-z0-9]+)$/i.exec(path)?.[1].toLowerCase() ?? "";
  return ["mp4", "mov", "m4v", "webm"].includes(ext) ? "video" : ["mp3", "m4a", "wav", "ogg"].includes(ext) ? "audio" : null;
};

/**
 * Whether this is the Linux app. Its webview cannot play from the app's own scheme, so a card there reads its file
 * whole and plays it from memory.
 */
const FROM_MEMORY = "__TAURI_INTERNALS__" in window && /Linux/.test(navigator.platform);

/** Whether this is the Mac app, whose players must not keep a file nobody is watching (`holdMedia`). */
const MAC = "__TAURI_INTERNALS__" in window && /Mac/.test(navigator.platform);

/**
 * The Linux app's player starts its sound late by as long as it sat loaded before the click. So there, a player's
 * first play loads the file afresh and starts from where it was.
 */
const playFresh = (e: SyntheticEvent<HTMLMediaElement>) => {
  const el = e.currentTarget;
  if (!FROM_MEMORY || el.dataset.fresh === el.src) return;
  el.dataset.fresh = el.src;
  const at = el.currentTime;
  el.load();
  el.addEventListener("loadedmetadata", () => {
    el.currentTime = at;
    void el.play().catch(() => {});
  }, { once: true });
};

/** A card's player, with its own controls. */
function Player({ video, player, src, ...props }: {
  /** A video, or a recording. */
  video: boolean;
  /** The player itself, for where it is and whether it plays. */
  player: RefObject<HTMLVideoElement | null>;
  src: string;
} & VideoHTMLAttributes<HTMLVideoElement>) {
  useEffect(() => (MAC && player.current ? holdMedia(player.current, src) : undefined), [player, src]);
  const all = { ref: player, src, controls: true, onPlay: playFresh, ...props };
  return video ? <video playsInline {...all} /> : <audio {...all} />;
}

/**
 * A card's video or recording, played in place with the player's own controls, never on its own. It is served by the
 * card and its slot (`card_media` in Rust), a part at a time or on Linux whole, so only a file the card was allowed
 * to carry plays. A video has Expand, which plays it full-window from where it was. Where it cannot play, it shows a
 * note and Open. Nothing here answers the card.
 */
export function CardMedia({ runId, index, slot, path, label }: {
  /** The run that raised the card. */
  runId: string;
  /** The card's place in the run's cards. */
  index: number;
  /** Which of the card's files: `file`, `files/<n>` or `item/<n>`. */
  slot: string;
  /** Where the file is, for its kind, its name and Open. It plays by its slot, never by this. */
  path: string;
  /** What it is, such as "Before", in place of its name. */
  label?: string;
}) {
  const [broken, setBroken] = useState(false);
  // The file read whole and held in memory, where the webview plays it from there.
  const [held, setHeld] = useState<string | null>(null);
  useEffect(() => {
    if (!FROM_MEMORY) return;
    let url = "";
    let gone = false;
    call("card_media", { runId, card: index, slot }).then((bytes) => {
      if (gone) return;
      url = URL.createObjectURL(new Blob([bytes]));
      setHeld(url);
    }, () => setBroken(true));
    return () => {
      gone = true;
      URL.revokeObjectURL(url);
    };
  }, [runId, index, slot]);
  const src = FROM_MEMORY ? held : convertFileSrc(`${runId}/${index}/${slot}`, "omega-media");
  // On the card it starts just past the start, so WebKit (the Mac's and Linux's webview) shows the first frame, not black.
  const first = `${src}#t=0.001`;
  const video = mediaKind(path) === "video";
  const name = label ?? path.split(/[\\/]/).pop()!;
  const player = useRef<HTMLVideoElement>(null);
  const sheet = useRef<HTMLVideoElement>(null);
  // Where the full-window player starts, and whether it carries on playing, taken from the one on the card.
  const [open, setOpen] = useState<{ at: number; playing: boolean } | null>(null);
  const expand = () => {
    const v = player.current;
    setOpen({ at: v?.currentTime ?? 0, playing: !!v && !v.paused && !v.ended });
    v?.pause();
  };
  const close = () => {
    // Before it has loaded, its time reads 0.
    if (player.current && sheet.current?.readyState) player.current.currentTime = sheet.current.currentTime;
    setOpen(null);
  };
  const cannot = () => {
    setBroken(true);
    setOpen(null);
  };
  return (
    <div className="card-file card-media">
      <div className="card-file-head">
        <Icon name="play" size={13} />
        <span className={label ? "card-file-label" : "card-file-name"} title={path}>{name}</span>
        <span className="grow" />
        {video && src && !broken ? <button className="btn btn-ghost btn-icon btn-sm" aria-label={`Expand ${name}`} data-tip="Expand" onClick={expand}><Icon name="expand" size={14} /></button> : null}
        <button className="btn btn-ghost btn-sm" title="Open in its app" onClick={() => void openInApp(path)}><Icon name="external" size={12} /> Open</button>
      </div>
      {broken ? <p className="card-file-note">It can't play here. Open plays it in its own app.</p>
        : !src ? null
        : <Player video={video} player={player} className={video ? "card-media-video" : "card-media-audio"} src={video ? first : src} preload="metadata" aria-label={name} onError={cannot} />}
      {open && src ? (
        <Overlay label={name} onClose={close}>
          <div className="lightbox card-media-sheet">
            {/* The Linux app's default buffering hands a large file back damaged, so there it loads as the card's player does. */}
            <Player
              video player={sheet} className="lightbox-img card-media-full" src={src} preload={FROM_MEMORY ? "metadata" : undefined} aria-label={name} onError={cannot}
              onLoadedMetadata={(e) => {
                e.currentTarget.currentTime = open.at;
                if (!open.playing) return;
                void e.currentTarget.play().catch(() => {});
                // Only the first time: the file loads again when the window comes back (`holdMedia`).
                setOpen({ ...open, playing: false });
              }}
            />
            <div className="lightbox-bar">
              <span className="lightbox-caption" title={path}>{name}</span>
              <button className="btn btn-sm" onClick={() => void openInApp(path)}><Icon name="external" size={13} /> Open</button>
            </div>
          </div>
        </Overlay>
      ) : null}
    </div>
  );
}
