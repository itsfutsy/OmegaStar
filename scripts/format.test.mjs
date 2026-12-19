import assert from "node:assert/strict";
import test from "node:test";
import { decoded, initials, sameDay, whenShort } from "../src/lib/format.ts";
import { describeCron } from "../src/lib/cron.ts";
import { proxyAddressError } from "../src/lib/proxy.ts";

test("recurring times never drop a weekday restriction", () => {
  assert.equal(describeCron("0 * * * 1-5"), null);
  assert.equal(describeCron("*/15 * * * 6"), null);
  assert.equal(describeCron("0 * * * *"), "Every hour");
  assert.equal(describeCron("*/15 * * * *"), "Every 15 minutes");
  assert.equal(describeCron("0 12 * * 1-5", "London"), "Every weekday at 12:00 pm London time");
});

test("the computer's DST gap does not move a time in another zone", () => {
  const prev = process.env.TZ;
  try {
    process.env.TZ = "America/New_York";
    const now = new Date("2026-03-08T01:00:00Z");
    assert.equal(whenShort("2026-03-08T02:30:00Z", now, "UTC"), "Today 2:30 am");
    assert.equal(whenShort("2026-03-08T02:30:00Z", now), "Today 9:30 pm");
    assert.equal(whenShort("2026-03-09T00:00:00Z", now, "UTC"), "Tomorrow 12:00 am");
    assert.equal(sameDay("2026-03-08T23:00:00Z", now, "UTC"), true);
    assert.equal(sameDay("2026-03-08T23:00:00Z", now), false);
  } finally {
    if (prev === undefined) delete process.env.TZ;
    else process.env.TZ = prev;
  }
});

test("initials keep non-BMP letters intact", () => {
  assert.equal(initials("𠮷田"), "𠮷田");
  assert.equal(initials("𠮷田 Rui"), "𠮷R");
  assert.equal(initials("Rui Park"), "RP");
  assert.equal(initials("   "), "?");
});

test("links decode once and retain malformed escapes literally", () => {
  assert.equal(decoded("notes%20%231"), "notes #1");
  assert.equal(decoded("mix%2520"), "mix%20");
  assert.equal(decoded("100%"), "100%");
  assert.equal(decoded("%E0%A4"), "%E0%A4");
});

test("a new remote proxy needs HTTPS and a base URL without embedded credentials", () => {
  for (const url of ["", "http://127.0.0.2:8317", "http://[::1]", "http://localhost", "https://proxy.example/base"]) {
    assert.equal(proxyAddressError(url), undefined, url);
  }
  for (const url of ["http://", "http://proxy.example", "http://localhost.example", "https://name@proxy.example",
    "https://proxy.example?a=1", "https://proxy.example#frag", "ftp://proxy.example", "http://[::2]"]) {
    assert.ok(proxyAddressError(url), url);
  }
});
