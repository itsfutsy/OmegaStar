import assert from "node:assert/strict";
import test from "node:test";
import { addLine, changeLine, ownParts, ownsBody, readable, retitled, steady } from "../src/lib/ownPage.ts";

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
const line = (part, text) => part.lines.find((l) => l.text === text);

test("the page reads as headings and lines, without its own title", () => {
  assert.deepEqual(parts.map((p) => [p.title, p.lines.length]), [[null, 2], ["Support inbox", 5], ["Numbers", 2]]);
  assert.deepEqual(top.lines[1], { kind: "text", depth: 0, text: "**Decides alone:** Refunds up to $50, and which ticket comes first.", nth: 0, of: 1 });
  assert.deepEqual(inbox.lines[1], { kind: "item", depth: 1, text: "Weekends count from Monday morning", nth: 0, of: 1 });
  assert.equal(numbers.lines[0].kind, "block");
  assert.match(numbers.lines[1].text, /^```sh\n# not a heading\n\n- not a line\n```$/);
});

test("changing a line leaves every other character of the page alone", () => {
  for (const part of parts) for (const line of part.lines) {
    const next = changeLine(page, page, part, line, "Something else");
    const at = next.indexOf("Something else");
    const before = next.slice(0, at), after = next.slice(at + "Something else".length);
    assert.ok(page.startsWith(before) && page.endsWith(after), `${line.text} changed more than itself`);
  }
});

test("a change keeps the line's marker, its depth and a break typed into it", () => {
  assert.match(changeLine(page, page, inbox, inbox.lines[1], "Not weekends"), /\n {2}- Not weekends\n- Keep/);
  assert.match(changeLine(page, page, inbox, inbox.lines[4], "Answer it\nthe same day"), /\n2\. Answer it {2}\n {3}the same day\n/);
  const broken = changeLine(page, page, inbox, inbox.lines[0], "One\nTwo");
  assert.equal(ownParts(broken)[1].lines[0].text, "One\nTwo");
});

test("taking a line out leaves no gap behind it", () => {
  const without = (page, text) => changeLine(page, page, ownParts(page)[0], line(ownParts(page)[0], "Two"), text);
  assert.equal(without("One\n\nTwo\n\nThree\n", ""), "One\n\nThree\n");
  assert.equal(without("- One\n- Two\n", " "), "- One\n");
  assert.equal(without("One\n\nTwo\n", ""), "One\n");
});

test("a new line joins the list above it, or starts one", () => {
  assert.match(addLine(page, page, inbox, "Close it", "Mae"), /2\. Answer it\n3\. Close it\n\n## Numbers/);
  assert.match(addLine(page, page, top, "Escalate early", "Mae"), /comes first\.\n\n- Escalate early\n\n## Support/);
  const first = (page, text) => addLine(page, page, ownParts(page)[0], text, "Mae Lin");
  assert.equal(first("## A\n- one\n  - deeper", "two"), "## A\n- one\n  - deeper\n- two\n");
  assert.equal(first("## A\n## B\n", "one"), "## A\n\n- one\n\n## B\n");
  assert.equal(first("", "The inbox"), "# What Mae Lin owns\n\n- The inbox\n");
  assert.equal(first("## A\n\n- one\n\n```\nnever closed\n", "two"), "## A\n\n- one\n- two\n\n```\nnever closed\n");
});

test("a heading is found again after the page moved, and a line that has gone is refused", () => {
  const moved = page.replace("## Support inbox", "## Hours\n\n- Nine to five\n\n## Support inbox");
  assert.match(changeLine(moved, page, inbox, inbox.lines[0], "Answer today"), /## Support inbox\n\n- Answer today\n/);
  assert.equal(changeLine(moved.replace("Answer within a day", "Answer by noon"), page, inbox, inbox.lines[0], "Answer today"), null);
  assert.equal(addLine("# Notes\n", page, inbox, "More", "Mae"), null);
});

test("of lines or headings that read the same, the one meant is changed, or none on a page that has moved on", () => {
  const twins = "## Rules\n\n- Refunds\n  - ask first\n- Discounts\n  - ask first\n\n## Money\n\n- spend\n\n## Rules\n\n- Refunds\n";
  const [rules, money, more] = ownParts(twins);
  assert.equal(changeLine(twins, twins, rules, rules.lines[3], "decide alone"), twins.replace("Discounts\n  - ask first", "Discounts\n  - decide alone"));
  assert.equal(changeLine(twins, twins, more, more.lines[0], "Credits"), twins.replace(/Refunds\n$/, "Credits\n"));
  assert.equal(addLine(twins, twins, more, "Credits", "Mae"), `${twins}- Credits\n`);
  // Refunds went and Credits came, so there are still two, and the second is no longer the one under Discounts.
  const moved = twins.replace("- Refunds\n  - ask first\n", "").replace("\n\n## Money", "\n- Credits\n  - ask first\n\n## Money");
  assert.equal(changeLine(moved, twins, rules, rules.lines[3], "decide alone"), null);
  assert.equal(addLine(moved, twins, more, "Credits", "Mae"), null);
  assert.equal(changeLine(moved, twins, money, money.lines[0], "save"), moved.replace("spend", "save"));
  // One of its kind when it was read, one of two now.
  assert.equal(changeLine(`${twins}\n## Money\n\n- spend\n`, twins, money, money.lines[0], "save"), null);
});

test("a page is drawn while a line is being typed only when it leaves that line where it is", () => {
  const was = "## Limits\n\n- one\n- two\n- three\n\n## Money\n\n- spend\n";
  const [limits, money] = ownParts(was);
  const typed = (text) => changeLine(was, was, limits, limits.lines[0], text);
  assert.ok(steady(was, typed("Uno")));
  assert.ok(steady(was, addLine(was, was, limits, "four", "Mae")) && steady(was, addLine(was, was, money, "save", "Mae")));
  assert.ok(steady("", addLine("", "", ownParts("")[0], "one", "Mae")));
  for (const text of ["", "Uno\n- half", "one\n- half"]) assert.ok(!steady(was, typed(text)), JSON.stringify(text));
  for (const text of ["## Big", "## Limits", "```"]) {
    const plain = was.replace(/- /g, "").replace(/(\w)\n(?=\w)/g, "$1\n\n"), [part] = ownParts(plain);
    assert.ok(!steady(plain, changeLine(plain, plain, part, part.lines[0], text)), text);
  }
});

test("a page keeps the line endings it has", () => {
  const windows = page.replace(/\n/g, "\r\n");
  assert.equal(changeLine(windows, windows, inbox, inbox.lines[0], "Answer today"), windows.replace("Answer within a day", "Answer today"));
  assert.equal(addLine(windows, windows, inbox, "Close it", "Mae"), windows.replace("2. Answer it\r\n", "2. Answer it\r\n3. Close it\r\n"));
  assert.equal(retitled(windows, "Zed"), windows.replace("What Mae", "What Zed"));
});

test("an empty page is one part to add to, and only a generated title is hidden or renamed", () => {
  assert.deepEqual(ownParts(""), [{ title: null, nth: 0, of: 1, lines: [] }]);
  assert.deepEqual(ownParts("# What Mae owns\n"), [{ title: null, nth: 0, of: 1, lines: [] }]);
  assert.deepEqual(ownParts("# Mae's remit\n\nTickets.\n").map((p) => p.title), ["Mae's remit"]);
  assert.equal(retitled("# What Mae owns\n\nTickets.\n", " May  Lin "), "# What May Lin owns\n\nTickets.\n");
  assert.equal(retitled("# Mae's remit\n\nTickets.\n", "May"), "# Mae's remit\n\nTickets.\n");
  assert.equal(ownsBody("# What Mae owns\r\n\r\nTickets."), "Tickets.");
});

test("a line reads as plain words", () => {
  assert.equal(readable("**Answers for:** the `*.csv` export, *daily* ([how](https://a.test/x))"), "Answers for: the *.csv export, daily (how)");
  assert.equal(readable("snake_case_name stays, 2 * 3 * 4 too, and \\*this\\*"), "snake_case_name stays, 2 * 3 * 4 too, and *this*");
});
