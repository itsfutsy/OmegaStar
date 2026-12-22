import assert from "node:assert/strict";
import test from "node:test";
import { registerEditBox, saveBox, saveEdit, saveEdits } from "../src/lib/cardEdits.ts";

/** An open box whose saves are settled by hand, and stay registered after one, as a box does until it closes. */
function openBox(run, slot) {
  const saves = [];
  const close = registerEditBox(run, 0, slot, () => new Promise((settle) => saves.push(settle)));
  return { saves, close };
}

const settled = () => new Promise((done) => setTimeout(done));

test("an answer sent as Save finishes never saves that box twice", async () => {
  const [first, second] = [openBox("twice", "item:first"), openBox("twice", "item:second")];
  const pressed = saveBox("twice", 0, "item:second");
  const answer = saveEdit("twice", 0);
  first.saves[0](true);
  second.saves[0](true);
  assert.equal(await pressed, true);
  await settled();
  assert.equal(second.saves.length, 1);
  assert.equal(await answer, true);
  first.close();
  second.close();
});

test("a box whose save failed is saved again by the next answer", async () => {
  const box = openBox("failed", "file");
  const refused = saveEdit("failed", 0);
  box.saves[0](false);
  assert.equal(await refused, false);
  const answer = saveEdit("failed", 0);
  box.saves[1](true);
  assert.equal(await answer, true);
  box.close();
});

test("leaving a card while its answer saves the first box still saves the second", async () => {
  const [first, second] = [openBox("left", "item:first"), openBox("left", "item:second")];
  const answer = saveEdit("left", 0);
  first.close();
  second.close();
  first.saves[0](true);
  await settled();
  assert.equal(second.saves.length, 1);
  second.saves[0](false);
  assert.equal(await answer, false);
});

test("leaving a row of cards while Later saves the first card still saves the next", async () => {
  const [first, second] = [openBox("one", "file"), openBox("two", "file")];
  const later = saveEdits([{ run: { id: "one" }, index: 0 }, { run: { id: "two" }, index: 0 }]);
  first.close();
  second.close();
  first.saves[0](true);
  await settled();
  assert.equal(second.saves.length, 1);
  second.saves[0](true);
  assert.equal(await later, true);
});
