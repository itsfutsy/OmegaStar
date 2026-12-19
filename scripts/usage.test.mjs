import assert from "node:assert/strict";
import test from "node:test";
import { activeProviders, describeLimit, heldUntil, limits, poolRemaining, remainingLabel, reporterScope } from "../src/lib/usage.ts";

const now = Date.parse("2030-01-01T00:00:00Z");
const soon = "2030-01-01T01:00:00Z";
const later = "2030-01-02T00:00:00Z";
const reading = (percent, resetsAt = soon, resetsText = null) => ({ percent, resetsAt, resetsText });
const account = (name, fiveHour, sevenDay = null) => ({
  name, fiveHour, sevenDay, blockedByWeek: false, modelWeeks: [],
});
const provider = { name: "Codex", accounts: [], fiveHour: null, sevenDay: null,
  observedAt: null, note: null, missing: "unreported" };

test("queued work shows only its own provider's unexpired hold", () => {
  const usage = { heldUntil: soon, codex: { fiveHour: reading(100), sevenDay: reading(100, later) } };
  assert.equal(heldUntil("claude", usage, now), soon);
  assert.equal(heldUntil("codex", usage, now), later);
  assert.equal(heldUntil("claude", usage, Date.parse(soon)), null);
  assert.equal(heldUntil("codex", usage, Date.parse(later)), null);
  assert.equal(heldUntil("codex", { heldUntil: soon }, now), null);
});

test("a session reported by one of two accounts shows its own remaining capacity", () => {
  const a = { ...account("A", reading(100), reading(100, later)), blockedByWeek: true };
  const b = account("B", null, reading(20, later));
  const [p] = activeProviders([], "codex", {
    codex: { fiveHour: a.fiveHour, sevenDay: reading(60, later), accounts: [a, b], note: null },
  });
  const [session, week] = limits(p, now);
  assert.equal(session.remaining, 0);
  assert.equal(session.reset, a.sevenDay);
  assert.equal(poolRemaining(session), null);
  assert.equal(reporterScope(session), "1/2");
  assert.equal(poolRemaining(week), 40);
  assert.equal(session.gain, null);
  assert.match(describeLimit(session), /0% left.*1 of 2/);
  assert.equal(session.meters[1].window, null);
  assert.equal(week.label, "Weekly");
  assert.equal(week.kind, "weekly");
  assert.equal(week.remaining, 40);
  assert.equal(week.gain, 60);
});

test("direct readings preserve text resets and omit absent rows", () => {
  const sevenDay = reading(99.75, null, "Friday");
  assert.deepEqual(limits(provider, now), []);
  assert.deepEqual(limits({ ...provider, sevenDay }, now), [
    { label: "Weekly", kind: "weekly", partial: false, remaining: 0.25, meters: [], reset: sevenDay, gain: null },
  ]);
});

test("only complete model readings and fully reported accounts contribute totals", () => {
  const a = account("A", reading(40));
  const b = account("B", reading(60));
  a.modelWeeks.push({ model: "Blue", window: reading(80) }, { model: "Red", window: reading(100) });
  b.modelWeeks.push({ model: "Blue", window: reading(30, later) });
  const p = { ...provider, accounts: [a, b], fiveHour: reading(50) };
  const [, blue, red] = limits(p, now);
  assert.equal(blue.kind, "model");
  assert.equal(blue.label, "Weekly · Blue");
  assert.equal(blue.remaining, 45);
  assert.equal(blue.gain, 40);
  assert.equal(red.remaining, null);
  assert.equal(red.gain, null);
  assert.equal(red.meters[1].window, null);
  for (const row of limits({ ...p, note: "Read 2 of 3 accounts" }, now)) {
    assert.equal(row.remaining, null);
    assert.equal(row.gain, null);
    assert.equal(row.meters.length, 2);
    assert.match(describeLimit(row), /incomplete/);
  }
});

test("only the earliest simultaneous resets add percentage points", () => {
  const accounts = [account("A", reading(90, later)), account("B", reading(20)), account("C", reading(40))];
  const p = { ...provider, accounts, fiveHour: reading(50) };
  const [row] = limits(p, now);
  assert.equal(row.reset, accounts[1].fiveHour);
  assert.equal(row.gain, 20);
  assert.equal(limits(p, Date.parse(soon))[0].gain, null);
  for (const resetsAt of [null, "invalid"]) {
    accounts[0].fiveHour = reading(90, resetsAt);
    assert.equal(limits(p, now)[0].gain, null);
  }
});

test("a Claude weekly block controls the session reset and suppresses only affected gains", () => {
  const a = { ...account("A", reading(10), reading(100, later)), blockedByWeek: true };
  const b = account("B", reading(50), reading(20, later));
  const p = { ...provider, name: "Claude", accounts: [a, b], fiveHour: reading(75), sevenDay: reading(60, later) };
  const [session, week] = limits(p, now);
  assert.deepEqual(session.meters[0], { account: a, window: a.sevenDay, blocked: true });
  assert.equal(session.remaining, 25);
  assert.equal(session.gain, 25);
  assert.equal(week.gain, 60);
  a.sevenDay = reading(100);
  assert.equal(limits(p, now)[0].gain, null);
});

test("only exact endpoints display empty or full", () => {
  assert.deepEqual([0, 0.01, 1, 48.6, 99, 99.99, 100].map(remainingLabel),
    ["0%", "<1%", "1%", "49%", "99%", ">99%", "100%"]);
});

test("a single account keeps the reported total and has no pooled gain", () => {
  const fiveHour = reading(12.75, null, "Soon");
  const [row] = limits({ ...provider, fiveHour, accounts: [account("A", reading(13, null))] }, now);
  assert.equal(row.remaining, 87.25);
  assert.equal(row.reset, fiveHour);
  assert.equal(row.gain, null);
});

test("a capped Claude account cannot stand in for a missing account", () => {
  const capped = account("A", reading(100));
  const missing = account("B", null);
  const [p] = activeProviders([], "claude", { subscription: true, fiveHour: capped.fiveHour, accounts: [capped, missing] });
  const [session] = limits(p, now);
  assert.equal(session.remaining, null);
  assert.equal(session.gain, null);
  assert.equal(session.partial, true);
  assert.equal(session.meters[1].window, null);
  assert.match(describeLimit(session), /incomplete/);
});

test("weekly release restores only the usable share alongside simultaneous session resets", () => {
  const a = { ...account("A", reading(40, later), reading(100)), blockedByWeek: true, fiveHourShare: 0.8 };
  const b = { ...account("B", reading(20)), fiveHourShare: 0.2 };
  const p = { ...provider, accounts: [a, b], fiveHour: reading(84) };
  const [session] = limits(p, now);
  assert.equal(session.gain, 52);
  assert.equal(session.meters[0].window, a.sevenDay);
  assert.equal(session.remaining, 16);
  a.fiveHour = reading(40);
  assert.equal(limits(p, now)[0].gain, 84);
  a.fiveHour = reading(40, new Date(now - 1000).toISOString());
  assert.equal(limits(p, now)[0].gain, null);
  a.fiveHour = reading(40, null);
  assert.equal(limits(p, now)[0].gain, null);
});

test("mixed weekly reporting rounds the percentage left and preserves failures", () => {
  const accounts = [account("A", null, reading(62.5)), account("B", reading(0))];
  const p = { ...provider, accounts, fiveHour: reading(0), sevenDay: reading(62.5) };
  const week = limits(p, now)[1];
  assert.match(describeLimit(week), /38% left.*1 of 2/);
  assert.equal(limits({ ...p, note: "Incomplete" }, now)[1].remaining, null);
});

test("weekly gains use reporting shares and ignore accounts without a week", () => {
  const accounts = [
    { ...account("A", null, reading(80)), sevenDayShare: 0.25 },
    { ...account("B", null, reading(20, later)), sevenDayShare: 0.75 },
    account("C", reading(10)),
  ];
  const p = { ...provider, accounts, fiveHour: reading(10), sevenDay: reading(35) };
  const week = limits(p, now)[1];
  assert.equal(week.gain, 20);
  assert.equal(week.remaining, 65);
  assert.equal(reporterScope(week), "2/3");
  assert.equal(poolRemaining(week), null);
  accounts[1].sevenDay = reading(20, null);
  assert.equal(limits(p, now)[1].gain, null);
});

test("a signed-out Claude account leaves the rest of the pool readable", () => {
  const a = account("A", reading(40), reading(70, later));
  const b = account("B", reading(20), reading(50, later));
  a.modelWeeks.push({ model: "Blue", window: reading(30, later) });
  b.modelWeeks.push({ model: "Blue", window: reading(10, later) });
  const out = { ...account("C", null), signedOut: true };
  const usage = { subscription: true, fiveHour: reading(30), sevenDay: reading(60, later), accounts: [a, b, out] };
  const [p] = activeProviders([], "claude", usage);
  const [session, week, blue] = limits(p, now);
  for (const row of [session, week, blue]) {
    assert.equal(row.partial, false);
    assert.equal(row.meters[2].window, null);
    assert.equal(reporterScope(row), "2/3");
    assert.equal(poolRemaining(row), null, "the figure covers only the accounts that can work");
  }
  assert.equal(session.remaining, 70);
  assert.equal(week.remaining, 40);
  assert.equal(blue.remaining, 80);
  assert.match(describeLimit(session), /70% left on 2 of 3 accounts/);
  const [withMissing] = activeProviders([], "claude", { ...usage, accounts: [a, account("B", null), out] });
  assert.equal(limits(withMissing, now)[0].partial, true, "an unread account still leaves the pool unknown");
});
