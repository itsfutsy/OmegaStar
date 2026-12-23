import assert from "node:assert/strict";
import test from "node:test";
import { addLine, changeLine, ownParts, ownsBody, readable, retitled } from "../src/lib/ownPage.ts";

const page = `# What Mae owns

Every studio gets a clear answer.

**Decides alone:** Refunds up to $50,
and which ticket comes first.

## Support inbox

- Answer within a day
  - Weekends count from Monday
    morning
- Keep the \`faq.md\` page current

1. Read it
2. Answer it

## Numbers

| Week | Answered |
| --- | --- |
| 1 | 92% |

\`\`\`sh
# not a heading

- not a line
\`\`\`
`;
const parts = ownParts(page);
const [top, inbox, numbers] = parts;

test("the page reads as headings and lines, without its own title", () => {
  assert.deepEqual(parts.map((p) => [p.title, p.lines.length]), [[null, 2], ["Support inbox", 5], ["Numbers", 2]]);
  assert.deepEqual(top.lines[1], { kind: "text", depth: 0, text: "**Decides alone:** Refunds up to $50, and which ticket comes first." });
  assert.deepEqual(inbox.lines[1], { kind: "item", depth: 1, text: "Weekends count from Monday morning" });
  assert.equal(numbers.lines[0].kind, "block");
  assert.match(numbers.lines[1].text, /^```sh\n# not a heading\n\n- not a line\n```$/);
});

test("changing a line leaves every other character of the page alone", () => {
  for (const part of parts) for (const line of part.lines) {
    const next = changeLine(page, part, line, "Something else");
    const at = next.indexOf("Something else");
    const before = next.slice(0, at), after = next.slice(at + "Something else".length);
    assert.ok(page.startsWith(before) && page.endsWith(after), `${line.text} changed more than itself`);
  }
});

test("a change keeps the line's marker, its depth and a break typed into it", () => {
  assert.match(changeLine(page, inbox, inbox.lines[1], "Not weekends"), /\n {2}- Not weekends\n- Keep/);
  assert.match(changeLine(page, inbox, inbox.lines[4], "Answer it\nthe same day"), /\n2\. Answer it {2}\n {3}the same day\n/);
  const broken = changeLine(page, inbox, inbox.lines[0], "One\nTwo");
  assert.equal(ownParts(broken)[1].lines[0].text, "One\nTwo");
});

test("taking a line out leaves no gap behind it", () => {
  assert.equal(changeLine("One\n\nTwo\n\nThree\n", { at: 0, title: null }, { kind: "text", depth: 0, text: "Two" }, ""), "One\n\nThree\n");
  assert.equal(changeLine("- One\n- Two\n", { at: 0, title: null }, { kind: "item", depth: 0, text: "Two" }, " "), "- One\n");
  assert.equal(changeLine("One\n\nTwo\n", { at: 0, title: null }, { kind: "text", depth: 0, text: "Two" }, ""), "One\n");
});

test("a new line joins the list above it, or starts one", () => {
  assert.match(addLine(page, inbox, "Close it", "Mae"), /2\. Answer it\n3\. Close it\n\n## Numbers/);
  assert.match(addLine(page, top, "Escalate early", "Mae"), /comes first\.\n\n- Escalate early\n\n## Support/);
  assert.equal(addLine("## A\n- one\n  - deeper", { at: 1, title: "A" }, "two", "Mae"), "## A\n- one\n  - deeper\n- two\n");
  assert.equal(addLine("## A\n## B\n", { at: 1, title: "A" }, "one", "Mae"), "## A\n\n- one\n\n## B\n");
  assert.equal(addLine("", { at: 0, title: null }, "The inbox", "Mae Lin"), "# What Mae Lin owns\n\n- The inbox\n");
});

test("a heading is found again after the page moved, and a line that has gone is refused", () => {
  const moved = page.replace("## Support inbox", "## Hours\n\n- Nine to five\n\n## Support inbox");
  assert.match(changeLine(moved, inbox, inbox.lines[0], "Answer today"), /## Support inbox\n\n- Answer today\n/);
  assert.equal(changeLine(moved.replace("Answer within a day", "Answer by noon"), inbox, inbox.lines[0], "Answer today"), null);
  assert.equal(addLine("# Notes\n", inbox, "More", "Mae"), null);
});

test("an empty page is one part to add to, and only a generated title is hidden or renamed", () => {
  assert.deepEqual(ownParts(""), [{ at: 0, title: null, lines: [] }]);
  assert.deepEqual(ownParts("# What Mae owns\n"), [{ at: 0, title: null, lines: [] }]);
  assert.deepEqual(ownParts("# Mae's remit\n\nTickets.\n").map((p) => p.title), ["Mae's remit"]);
  assert.equal(retitled("# What Mae owns\n\nTickets.\n", " May  Lin "), "# What May Lin owns\n\nTickets.\n");
  assert.equal(retitled("# Mae's remit\n\nTickets.\n", "May"), "# Mae's remit\n\nTickets.\n");
  assert.equal(ownsBody("# What Mae owns\r\n\r\nTickets."), "Tickets.");
});

test("a line reads as plain words", () => {
  assert.equal(readable("**Answers for:** the `*.csv` export, *daily* ([how](https://a.test/x))"), "Answers for: the *.csv export, daily (how)");
  assert.equal(readable("snake_case_name stays, 2 * 3 * 4 too, and \\*this\\*"), "snake_case_name stays, 2 * 3 * 4 too, and *this*");
});
