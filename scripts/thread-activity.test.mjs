// When a conversation last moved: what orders the Inbox, dates a row and marks it unread.
import assert from "node:assert/strict";
import { test } from "node:test";
import { activityAt } from "../src/lib/threads.ts";

const run = (endedAt, cards = []) => ({ createdAt: "2026-03-01T09:00:00Z", endedAt, cards });

test("a line put on an old turn moves its conversation, wherever the turn is", () => {
  const line = { saidAt: "2026-03-04T10:00:00Z" };
  const [old, newer] = ["2026-03-01T09:10:00Z", "2026-03-02T11:00:00Z"];
  assert.equal(activityAt({ root: run(old), replies: [run(newer)], related: [] }), newer);
  assert.equal(activityAt({ root: run(old), replies: [run(newer, [{ saidAt: null }, line])], related: [] }), line.saidAt);
  assert.equal(activityAt({ root: run(old, [line]), replies: [run(newer)], related: [] }), line.saidAt);
});
