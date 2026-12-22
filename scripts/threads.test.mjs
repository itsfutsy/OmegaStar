import assert from "node:assert/strict";
import test from "node:test";
import { asks } from "../src/lib/threads.ts";

// The same cases as the Rust test of `asks_back` in `office/inbox.rs`.
test("a question mark anywhere in your own words asks something, except inside a link", () => {
  const cases = [
    ["What did the last boost get us? I liked it.", true],
    ["Fine by me.\nBut why now? Friday is busy", true],
    ["Really?! Go ahead then.", true],
    ["Go (or is it too soon?).", true],
    ["Is it like https://example.com/a?b=1 or not? Go if so.", true],
    ["Did you mean https://example.com/a?b=1?", true],
    ["Use https://example.com/a?b=1 for it.", false],
    ["Use (www.example.com/a?b=1&c=é), please.", false],
    ["Use example.com/a?b=1", false],
    ["Go ahead.", false],
  ];
  for (const [text, waits] of cases) assert.equal(asks(text), waits, text);
});
