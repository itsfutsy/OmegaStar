import assert from "node:assert/strict";
import test from "node:test";
import { modelChoices } from "../src/lib/harness.ts";

const models = { claude: [{ id: "claude-a", name: "Model A" }], codex: [{ id: "codex-b", name: "Model B" }] };
const picked = (e, office = "claude", lists = models) => {
  const { choices, now } = modelChoices(e, office, lists);
  return { choices, at: choices.find((c) => c.id === now), of: (label) => choices.find((c) => c.label === label)?.runsOn };
};

test("someone on the office default keeps following it when they pick one of its models", () => {
  const { at, of } = picked({ harness: null, model: null });
  assert.equal(at.label, "Office default");
  assert.deepEqual(of("Model A"), { harness: null, model: "claude-a" });
  assert.deepEqual(of("Model B"), { harness: "codex", model: "codex-b" });
});

test("someone set to one harness stays set to it, whatever the office uses", () => {
  const { at, of } = picked({ harness: "claude", model: "claude-a" }, "claude");
  assert.equal(at.label, "Model A");
  assert.deepEqual(of("Model A"), { harness: "claude", model: "claude-a" });
  assert.deepEqual(of("Office default"), { harness: null, model: null });
});

test("a saved model the lists lack still shows as theirs, also before the lists load", () => {
  assert.equal(picked({ harness: null, model: "old-model" }).at.label, "old-model");
  assert.equal(picked({ harness: "codex", model: "codex-b" }, "claude", { claude: undefined, codex: undefined }).at.label, "codex-b");
});

test("every choice has its own id, so one is ever marked as theirs", () => {
  const { choices } = picked({ harness: "codex", model: null });
  assert.equal(new Set(choices.map((c) => c.id)).size, choices.length);
});
