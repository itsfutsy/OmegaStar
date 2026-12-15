import assert from "node:assert/strict";
import test from "node:test";
import { applyEvents, emptyLiveRun, liveRunOf } from "../src/lib/runs.ts";
import { closingOf, diagnosticsOf, partsOf, toItems } from "../src/lib/transcript.ts";

const start = { type: "taskStarted", taskId: "child", name: "Totals", toolUseId: "agent" };
const tool = { type: "toolCall", tool: "Bash", id: "call", brief: "check" };

for (const harness of ["claude", "codex"]) {
  const attempt = { type: "attempt", number: 1, harness, session: "session" };
  test(`${harness} keeps progress and warnings visible around work and steering`, () => {
    const events = [
      attempt, { type: "init", model: "test", skills: ["unused"] },
      { type: "skillLoaded", skill: "audit", file: "SKILL.md" }, tool, start,
      { type: "text", text: "The totals differ." }, { type: "user", id: "u", text: "Recheck." },
      { type: "taskEnded", taskId: "child", outcome: "failed" },
      { type: "heard", id: "u" }, { type: "text", text: "One charge is duplicated." },
      { type: "stderr", text: "private diagnostic" }, { type: "user", id: "late", text: "Wait" },
      { type: "result", ok: true, text: "One charge is duplicated." },
    ];
    const detail = liveRunOf({ run: {}, events, children: [] });
    assert.deepEqual(events.reduce((run, ev) => applyEvents(run, [ev]), emptyLiveRun({})), detail);
    assert.equal(detail.tasks[0].state, "failed");
    const items = toItems(detail.events);
    const parts = partsOf(items);
    assert.deepEqual(parts[0].items.map((i) => i.kind), ["loaded", "tools", "task", "text"]);
    assert.equal(parts[0].items.at(-1).text, "The totals differ.");
    assert.equal(parts[1].said, "Recheck.");
    assert.equal(parts[1].items[0].text, "One charge is duplicated.");
    assert.equal(items.at(-1).waiting, true);
    const diagnostics = diagnosticsOf(events).join(" ");
    assert.match(diagnostics, /Attempt 1.*Model test/);
    assert.doesNotMatch(diagnostics, /private|unused/);
  });

  test(`${harness} separates reused ids, stale deltas and errors on retry`, () => {
    const run = applyEvents(emptyLiveRun({}), [
      attempt, start, tool, { type: "result", ok: false, text: "Limit" }, { type: "textDelta", text: "stale" },
      { ...attempt, number: 2 }, start, tool, { type: "toolResult", id: "call", ok: true, brief: "done" },
    ]);
    assert.equal(run.live, "");
    assert.deepEqual(run.tasks.map((t) => t.state), ["stopped", "running"]);
    const items = toItems(run.events);
    assert.equal(items.some((i) => i.kind === "result"), false);
    const calls = items.flatMap((i) => i.tools ?? []);
    assert.equal(calls[0].interrupted, true);
    assert.equal(calls[0].result, null);
    assert.equal(calls[1].result.ok, true);
  });
}

test("a failure is shown once alongside a distinct partial report", () => {
  const items = toItems([{ type: "result", ok: false, text: "Disconnected" }]);
  const one = closingOf(items, "Disconnected", "Disconnected");
  assert.equal(one.report, null);
  assert.equal(one.error, null);
  assert.equal(one.showResult("Disconnected"), true);
  const two = closingOf(items, "Draft saved", "Disconnected");
  assert.equal(two.report, "Draft saved");
  assert.equal(two.error, null);
});
