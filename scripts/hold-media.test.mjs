import assert from "node:assert/strict";
import { afterEach, beforeEach, mock, test } from "node:test";
import { holdMedia } from "../src/lib/holdMedia.ts";

/** A player as the page has it: it says when it pauses, plays and has a file's details. */
class Player extends EventTarget {
  src = "film.mp4";
  style = {};
  paused = true;
  currentTime = 0;
  videoWidth = 1920;
  videoHeight = 1080;
  loads = 0;
  hasAttribute() { return this.src !== null; }
  removeAttribute() { this.src = null; }
  load() { this.loads += 1; this.currentTime = 0; }
  say(what) { this.dispatchEvent(new Event(what)); }
  play() { this.paused = false; this.say("play"); }
  pause() { this.paused = true; this.say("pause"); }
}

const turn = (hidden) => {
  document.hidden = hidden;
  document.dispatchEvent(new Event("visibilitychange"));
};

beforeEach(() => {
  mock.timers.enable({ apis: ["setTimeout"] });
  globalThis.document = Object.assign(new EventTarget(), { hidden: false });
});
afterEach(() => {
  mock.timers.reset();
  delete globalThis.document;
});

test("a paused film lets its file go after a minute out of sight, and is back where it was", () => {
  const el = new Player();
  holdMedia(el, "film.mp4#t=0.001");
  el.currentTime = 7;
  turn(true);
  mock.timers.tick(59_000);
  assert.equal(el.src, "film.mp4");
  mock.timers.tick(1_000);
  assert.equal(el.src, null);
  assert.equal(el.loads, 1);
  assert.equal(el.style.aspectRatio, "1920 / 1080");
  turn(false);
  assert.equal(el.src, "film.mp4#t=7.000");
});

test("a window away for less than a minute changes nothing", () => {
  const el = new Player();
  holdMedia(el, "film.mp4");
  turn(true);
  mock.timers.tick(30_000);
  turn(false);
  mock.timers.tick(600_000);
  assert.equal(el.loads, 0);
});

test("a film playing out of sight keeps its file until a minute after it stops", () => {
  const el = new Player();
  holdMedia(el, "film.mp4");
  el.play();
  el.currentTime = 1;
  turn(true);
  mock.timers.tick(600_000);
  assert.equal(el.src, "film.mp4");
  el.pause();
  mock.timers.tick(60_000);
  assert.equal(el.src, null);
});

test("a player taken off the page lets its file go at once, and has it again when put back", () => {
  const el = new Player();
  const leave = holdMedia(el, "film.mp4");
  leave();
  assert.equal(el.src, null);
  turn(true);
  turn(false);
  assert.equal(el.src, null);
  holdMedia(el, "film.mp4");
  assert.equal(el.src, "film.mp4");
});

test("a film that stands still for 30 seconds after play says it cannot play, and a slow one does not", () => {
  const el = new Player();
  let errors = 0;
  el.addEventListener("error", () => { errors += 1; });
  holdMedia(el, "film.mp4");
  el.play();
  mock.timers.tick(29_000);
  assert.equal(errors, 0);
  el.currentTime = 1;
  mock.timers.tick(1_000);
  assert.equal(errors, 0);
  el.pause();
  el.play();
  mock.timers.tick(30_000);
  assert.equal(errors, 1);
});

test("a film played after it let its file go is not called broken", () => {
  const el = new Player();
  let errors = 0;
  el.addEventListener("error", () => { errors += 1; });
  holdMedia(el, "film.mp4");
  turn(true);
  mock.timers.tick(60_000);
  el.play();
  mock.timers.tick(30_000);
  assert.equal(errors, 0);
});
