import assert from "node:assert/strict";
import test from "node:test";
import { applyEvents, emptyLiveRun, liveRunOf, loadTurns, updateTurn } from "../src/lib/runs.ts";
import { closingOf, diagnosticsOf, holds, partsOf, toItems, unsaid } from "../src/lib/transcript.ts";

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

test("answers to helpers' notices are progress once a later one follows, and the report says only what is new", () => {
  const init = { type: "init", model: "test", skills: [] };
  const said = (text) => ({ type: "text", text });
  const ended = (text, notice = false, ok = true) => ({ type: "result", ok, text, turns: 1, durationMs: 1, notice });
  const events = [
    init, said("Drafted it. Two reviews are running."), ended("Drafted it. Two reviews are running."),
    init, said("Revised it with the first review's fixes."), ended("Revised it with the first review's fixes.", true),
    init, said("One of two judges is done."), ended("One of two judges is done.", true),
    init, ended("", true),
    init, said("Both judges are done."), ended("Both judges are done.", true),
  ];
  const items = toItems(events);
  const words = (list) => list.filter((i) => i.kind === "text" || i.kind === "progress");
  assert.deepEqual(words(items).map((i) => [i.kind, i.text]), [
    ["text", "Drafted it. Two reviews are running."],
    ["progress", "Revised it with the first review's fixes."],
    ["progress", "One of two judges is done."],
    ["text", "Both judges are done."],
  ]);
  const note = "\"Score the panel\" finished before the helpers it started, so nothing collected what they found.";
  // As the run reports it now, and as an older build joined every answer: either way only OmegaStar's note is new.
  for (const summary of [
    `Drafted it. Two reviews are running.\n\nBoth judges are done.\n\n${note}`,
    `Drafted it. Two reviews are running.\n\nRevised it with the first review's fixes.\n\nOne of two judges is done.\n\nBoth judges are done.\n\n${note}`,
  ]) assert.equal(closingOf(items, summary, null).report, note);
  assert.equal(closingOf(items, "Drafted it. Two reviews are running.\n\nBoth judges are done.", null).report, null);

  // A message's answer ends the run of notices: what came before it stays in the reply.
  const steered = toItems([...events.slice(0, 6), { type: "user", text: "Send it." }, said("Sent."), ended("Sent.")]);
  assert.deepEqual(steered.filter((i) => i.kind === "progress"), []);
  // While the latest answer is all there is, it is the reply.
  assert.deepEqual(words(toItems(events.slice(0, 6))).map((i) => i.kind), ["text", "text"]);
  // A failed answer to a notice stands in for nothing.
  assert.deepEqual(toItems([...events.slice(0, 6), init, ended("API Error: 529", true, false)]).filter((i) => i.kind === "progress"), []);
});

test("a message held back goes with the work, and the one that replaces it is the reply", () => {
  const items = toItems([
    { type: "text", text: "Looking." }, tool, { type: "text", text: "All of it." }, { type: "heldBack" },
    { type: "text", text: "The gist." }, { type: "result", ok: true, text: "The gist." },
  ]);
  assert.deepEqual(items.map((i) => [i.kind, i.text]), [["text", "Looking."], ["tools", undefined], ["progress", "All of it."], ["text", "The gist."], ["result", "The gist."]]);
});

test("a report is cut only at whole blocks it shares with what was said", () => {
  assert.equal(holds("Done.\n\nThe totals match.", "The totals match."), true);
  assert.equal(holds("Done. The totals match.", "The totals match."), false, "part of a sentence is not a block");
  assert.equal(holds("Done.", ""), false);
  assert.equal(unsaid("Done.\n\nChrome did not load.", ["Done."]), "Chrome did not load.");
  assert.equal(unsaid("Done. The totals match.", ["Done."]), "Done. The totals match.");
  assert.equal(unsaid("Report.\n\nMore.\n\nReport.", ["Report.", "More."]), null);
});

test("transcript reads stay bounded and preserve reply order", async () => {
  const ids = Array.from({ length: 13 }, (_, i) => String(i));
  let active = 0, peak = 0;
  const turns = await loadTurns(ids, async (id) => {
    peak = Math.max(peak, ++active);
    await new Promise((resolve) => setTimeout(resolve, 4 - Number(id) % 4));
    active--;
    return emptyLiveRun({ id });
  });
  assert.deepEqual(turns.map((t) => t.run.id), ids);
  assert.equal(peak, 4);
  await assert.rejects(loadTurns(ids, async () => { throw new Error("unreadable"); }), /unreadable/);
});

test("turns arriving during loading join once and keep their children", () => {
  const reply = { id: "b", kind: { type: "reply", toRunId: "a" }, state: "running" };
  const child = { id: "c", kind: { type: "asked", parentRunId: "b" } };
  let turns = [emptyLiveRun({ id: "a" })];
  for (const run of [reply, child, reply, child]) turns = updateTurn(turns, "a", run);
  assert.deepEqual(turns.map((t) => t.run.id), ["a", "b"]);
  assert.deepEqual(turns[1].children, [child]);
  assert.equal(updateTurn(turns, "a", { ...reply, id: "d", kind: { type: "reply", toRunId: "z" } }), turns);
});
