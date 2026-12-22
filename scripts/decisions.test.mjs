import assert from "node:assert/strict";
import test from "node:test";
import { decisions, rowsOf } from "../src/lib/decisions.ts";

const choices = (...labels) => ({ type: "choices", choices: labels, recommended: 0, details: [] });
const card = (key, ask) => ({ message: `${key}?`, key: `ask:${key}`, ask, answer: null, brief: [], images: [], files: [] });
/** A row holding one finished run that raised `cards`. */
const row = (id, ...cards) => ({
  thread: { root: { id, employeeId: id, kind: { type: "manual" }, state: "succeeded", createdAt: "2026-11-05T01:00:00Z", endedAt: "2026-11-05T01:05:00Z", summary: "", needsYou: [], blocked: [], denials: [], cards }, replies: [], related: [] },
});

test("Later on a set takes the rows of everyone whose question shows in it", () => {
  const set = row("set", card("price", choices("Now", "In May")), card("title", choices("Short", "Long")));
  const same = row("same", card("title", choices("Short", "Long")));
  const other = row("other", card("price", choices("Now", "Never")));
  const [d, ...rest] = decisions([set, same, other]);
  assert.equal(rest.length, 0);
  assert.deepEqual(d.differ.map((c) => c.run.id), ["other"]);
  assert.deepEqual(rowsOf(d), ["set", "same", "other"]);
});

test("a row that also waits on something else stays when a set goes to Later", () => {
  const set = row("set", card("price", choices("Now", "In May")), card("title", choices("Short", "Long")));
  const busy = row("busy", card("price", choices("Now", "Never")));
  busy.thread.replies = [{ ...row("reply", card("refund", choices("Refund", "Keep"))).thread.root, employeeId: "busy" }];
  const [d, own] = decisions([set, busy]);
  assert.equal(own.run.id, "reply");
  assert.deepEqual(rowsOf(d), ["set"]);
});
