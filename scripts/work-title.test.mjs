import assert from "node:assert/strict";
import test from "node:test";
import { workTitle } from "../src/lib/workTitle.ts";

/** What a reply that answers a card is called, from the prompt it carries. */
const answering = (prompt, kind = {}, run = {}) =>
  workTitle({ title: null, prompt, kind: { type: "reply", toRunId: "r1", label: "A colleague's answer", task: false, card: true, ...kind }, ...run }, [], []);

test("a run your answer to a card started goes by the card's question", () => {
  assert.equal(answering('Your card: "Send the spring offer?"\nChose: Go.\n'), "Your answer on “Send the spring offer?”");
  assert.equal(answering('Your report: "All done."\n\nYour card: "Send the spring offer?"\nChose: Go.\n'), "Your answer on “Send the spring offer?”");
  assert.equal(answering('Your card: "Use "Hello" as the headline?"\nChose: Go.\n'), "Your answer on “Use \"Hello\" as the headline?”");
  assert.equal(answering('Your card: "First?"\nChose: Go.\n\nYour card: "Second?"\nChose: Blue.\n'), "Your answer on “First?”");
});

test("anything else keeps the name it had", () => {
  assert.equal(answering("You did your chore."), "A colleague's answer");
  assert.equal(answering('Your card: "Send it?"\nChose: Go.\n', { card: false }), "A colleague's answer");
  assert.equal(answering('Your card: "Send it?"\nChose: Go.\n', { task: true, label: "Spring offer" }), "Spring offer");
  assert.equal(answering('Your card: "Send it?"\nChose: Go.\n', {}, { title: "Spring offer" }), "Spring offer");
});
