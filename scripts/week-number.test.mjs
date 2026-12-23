import assert from "node:assert/strict";
import test from "node:test";
import { weekNumber } from "../src/lib/weekNumber.ts";

const score = (metric, value) => ({ metric, value, change: "", note: "" });
const row = (at, value, metric = "Answered within a day", employeeId = "mae") => ({ employeeId, at: `${at}T09:00:00`, metric, value, change: "" });
const change = (rows, now = score("Answered within a day", "92%")) => weekNumber(now, rows, "mae").change;

test("the number reads as a sentence", () => {
  assert.deepEqual(weekNumber(score("Tickets closed per week (net)", "-3"), undefined, "mae"), { value: "\u22123", metric: "tickets closed", change: null });
  assert.equal(weekNumber(score("NPS", "41"), [], "mae").metric, "NPS");
});

test("the change is worked out from the weeks on record, one count a week", () => {
  assert.equal(change([row("2026-11-30", "80%"), row("2026-12-07", "85%"), row("2026-12-09", "86%"), row("2026-12-14", "92%")]), "up 6 on last week");
  assert.equal(change([row("2026-12-07", "99.98%"), row("2026-12-14", "99.9%")]), "down 0.08 on last week");
  assert.equal(change([row("2026-12-07", "3 of 5"), row("2026-12-14", "3 of 5")]), "same as last week");
  assert.equal(change([row("2026-11-23", "1,200"), row("2026-12-14", "2,450")]), "up 1,250 on the last count");
});

test("weeks that don't compare are never compared", () => {
  assert.equal(change([row("2026-12-07", "40", "Tickets closed"), row("2026-12-14", "92%")]), "first week counted");
  assert.equal(change([row("2026-12-07", "9 of 12"), row("2026-12-14", "92%")]), null);
  assert.equal(change([row("2026-12-14", "92%", undefined, "otto")]), null);
});
