import assert from "node:assert/strict";
import test from "node:test";
import { registerEditBox, saveBox, saveEdit } from "../src/lib/cardEdits.ts";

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
