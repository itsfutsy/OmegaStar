// A film or recording on the Mac. WebKit gives a player with a file its own line to the Mac's sound system, paused or
// not, on the page or not. Four minutes after the window goes out of sight it puts the page to sleep, and from then on
// each change to the page makes every such player open a new line: four paused films opened 408 in 100 seconds. The
// whole app shares one queue for them, so once one never opens, no film or recording starts until the app is quit.

/** How long the window is out of sight before a paused player lets its file go: well before WebKit's four minutes. */
const OUT_OF_SIGHT_MS = 60_000;

/** How long a player may stand still after play. On a very busy Mac a good film has taken 13 seconds to start. */
const STUCK_MS = 30_000;

/**
 * Lets a player hold its file only while someone could be watching. It lets go when it leaves the page (the returned
 * function) and when it sits paused in a window out of sight, and takes the file up from where it was when the window
 * is back. One that stands still after play reports an `error`, as a file it cannot play does.
 */
export function holdMedia(el: HTMLMediaElement, src: string) {
  let from = src;
  let hidden: ReturnType<typeof setTimeout> | undefined;
  let started: ReturnType<typeof setTimeout> | undefined;
  const letGo = () => {
    from = `${src.split("#")[0]}#t=${el.currentTime.toFixed(3)}`;
    // Without its file a video is a different shape, and the page would jump under the reader.
    const { videoWidth: w, videoHeight: h } = el as HTMLVideoElement;
    if (w) el.style.aspectRatio = `${w} / ${h}`;
    el.removeAttribute("src");
    el.load();
  };
  const look = () => {
    clearTimeout(hidden);
    if (document.hidden) hidden = setTimeout(() => { if (el.paused && el.hasAttribute("src")) letGo(); }, OUT_OF_SIGHT_MS);
    else if (!el.hasAttribute("src")) el.src = from;
  };
  const play = () => {
    clearTimeout(started);
    const at = el.currentTime;
    started = setTimeout(() => {
      if (!el.paused && el.hasAttribute("src") && el.currentTime === at) el.dispatchEvent(new Event("error"));
    }, STUCK_MS);
  };
  look();
  document.addEventListener("visibilitychange", look);
  el.addEventListener("pause", look);
  el.addEventListener("play", play);
  return () => {
    clearTimeout(hidden);
    clearTimeout(started);
    document.removeEventListener("visibilitychange", look);
    el.removeEventListener("pause", look);
    el.removeEventListener("play", play);
    letGo();
  };
}
