import assert from "node:assert/strict";
import test from "node:test";
import { inOrder } from "../src/lib/inOrder.ts";

test("a slow answer shows even though newer reads have started", () => {
  const reads = inOrder();
  const [first, second] = [reads.ask(), reads.ask()];
  assert.equal(reads.take(first), true);
  assert.equal(reads.newest(first), false);
  assert.equal(reads.take(second), true);
  assert.equal(reads.newest(second), true);
});

test("an answer a newer one beat is dropped", () => {
  const reads = inOrder();
  const [first, second] = [reads.ask(), reads.ask()];
  assert.equal(reads.take(second), true);
  assert.equal(reads.take(first), false);
});

test("a failure is said only when no newer read may still answer", () => {
  const reads = inOrder();
  const [first, second] = [reads.ask(), reads.ask()];
  assert.equal(reads.fail(first), false);
  assert.equal(reads.fail(second), true);
});

test("a change drops the reads already on their way, not the next one", () => {
  const reads = inOrder();
  const before = reads.ask();
  reads.drop();
  assert.equal(reads.take(before), false);
  assert.equal(reads.take(reads.ask()), true);
});
