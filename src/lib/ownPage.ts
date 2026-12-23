/** An employee's page of what they own, read as headings and lines a person can change one at a time. The page is
 *  Markdown the employee also writes, so a change touches only its own line and leaves every other character alone. */

/** Which one this is of those that read the same. */
type Twin = { nth: number; of: number };
type LineWords = {
  /** A list item, a paragraph, or something kept as written (code, a table, a quote). */
  kind: "item" | "text" | "block";
  /** What you type over: the line without its marker or indent, on one row however the file wraps it. */
  text: string;
};
/** `depth` is how deep a list item sits, 0 at the edge. */
export type OwnLine = LineWords & Twin & { depth: number };
export type PartRef = Twin & { title: string | null };
export type OwnPart = PartRef & { lines: OwnLine[] };

type Row = LineWords & { depth: number; from: number; to: number; lead: string };
/** `end` is where a line added to it goes. */
type Section = { title: string | null; end: number; rows: Row[] };

const GENERATED_TITLE = /^\s*#[ \t]+What [^\n]+ owns[ \t]*(?:\r?\n|$)(?:\r?\n)*/i;
const HEADING = /^ {0,3}(#{1,6})\s+(.*?)(?:\s+#+)?\s*$/;
const ITEM = /^(\s*)([-*+]|\d+[.)])\s+/;
const FENCE = /^\s*(```+|~~~+)/;
const RULE = /^\s*(?:(?:-\s*){3,}|(?:\*\s*){3,}|(?:_\s*){3,})$/;
const TABLE_RULE = /^\s*\|?\s*:?-+:?\s*(?:\|\s*:?-+:?\s*)+\|?\s*$/;
const KEPT = /^\s*[|><]/;

/** Hide only the generated title. Keep custom headings and all section markup editable. */
export const ownsBody = (text: string): string => text.replace(GENERATED_TITLE, "");

/** The page under a new name: only a title OmegaStar wrote follows it, never one written by hand. */
export const retitled = (page: string, name: string): string =>
  GENERATED_TITLE.test(page) ? pageOf(rowsOf(`${titleFor(name)}${ownsBody(page)}`), page) : page;

const titleFor = (name: string) => `# What ${name.trim().replace(/\s+/g, " ")} owns\n\n`;
const rowsOf = (page: string) => page.replace(/\r\n/g, "\n").split("\n");
/** Rows as a page again, with the line endings `was` had. */
const pageOf = (rows: string[], was: string) => rows.join(was.includes("\r\n") ? "\r\n" : "\n");

/** A wrapped line reads as one row. A break somebody meant (two spaces or a backslash) stays a break. */
const joined = (rows: string[]) => rows.map((r, i) =>
  i === rows.length - 1 ? r.trim() : / {2,}$|\\$/.test(r) ? `${r.replace(/\\$/, "").trim()}\n` : `${r.trim()} `).join("");

function sections(rows: string[]): Section[] {
  const out: Section[] = [{ title: null, end: 0, rows: [] }];
  const own = rows.findIndex((r) => r.trim());
  for (let i = 0; i < rows.length;) {
    const part = out[out.length - 1], row = rows[i], heading = HEADING.exec(row);
    if (!row.trim()) { i++; continue; }
    if (i === own && GENERATED_TITLE.test(row)) { part.end = ++i; continue; }
    if (heading) {
      out.push({ title: heading[2], end: ++i, rows: [] });
      continue;
    }
    let to = i + 1, open = false; // Code nobody closed runs to the end of the page.
    const fence = FENCE.exec(row)?.[1], item = ITEM.exec(row);
    const starts = (r: string) => !r.trim() || HEADING.test(r) || FENCE.test(r);
    if (fence) {
      while (to < rows.length && !rows[to].trim().startsWith(fence)) to++;
      open = to === rows.length;
      if (!open) to++;
    } else if (RULE.test(row)) {
      // On its own.
    } else if (KEPT.test(row) || TABLE_RULE.test(rows[to] ?? "")) {
      while (to < rows.length && !starts(rows[to])) to++;
    } else {
      while (to < rows.length && !starts(rows[to]) && !ITEM.test(rows[to]) && !RULE.test(rows[to])) to++;
    }
    const kept = !!fence || RULE.test(row) || KEPT.test(row) || TABLE_RULE.test(rows[i + 1] ?? "");
    const lead = kept ? "" : item?.[0] ?? /^\s*/.exec(row)?.[0] ?? "";
    const body = rows.slice(i, to);
    part.rows.push({
      kind: kept ? "block" : item ? "item" : "text", from: i, to, lead,
      depth: item && !kept ? Math.floor(item[1].replace(/\t/g, "    ").length / 2) : 0,
      text: kept ? body.join("\n") : joined([body[0].slice(lead.length), ...body.slice(1)]),
    });
    if (!open) part.end = to;
    i = to;
  }
  return out;
}

const sameTitle = (a: { title: string | null }) => (b: { title: string | null }) => a.title === b.title;
const sameWords = (a: LineWords) => (b: LineWords) => a.kind === b.kind && a.text === b.text;

const twin = <T>(all: T[], one: T, same: (x: T) => boolean): Twin => {
  const twins = all.filter(same);
  return { nth: twins.indexOf(one), of: twins.length };
};
/** On a page that has moved on, undefined when more than one reads the same: it can't be told which was meant. */
const again = <T>(all: T[], { nth, of }: Twin, same: (x: T) => boolean, moved: boolean): T | undefined => {
  const twins = all.filter(same);
  return !moved || (of === 1 && twins.length === 1) ? twins[nth] : undefined;
};

/** The page's headings in order, each with its lines. What comes before the first heading has no title, and is left out
 *  when there is nothing there and a heading follows. */
export function ownParts(page: string): OwnPart[] {
  const all = sections(rowsOf(page));
  return all.filter((p) => p.title !== null || p.rows.length > 0 || all.length === 1)
    .map((p) => ({
      title: p.title, ...twin(all, p, sameTitle(p)),
      lines: p.rows.map((r) => ({ kind: r.kind, depth: r.depth, text: r.text, ...twin(p.rows, r, sameWords(r)) })),
    }));
}

/** Typed words as rows of the file: a break stays a break, and a wrapped row lines up under its marker. */
const typed = (text: string, lead: string) => text.split("\n").map((r) => r.trim()).filter(Boolean)
  .map((r, i, all) => `${i ? " ".repeat(lead.length) : lead}${r}${i < all.length - 1 ? "  " : ""}`);

/** Take rows out, and the blank row they leave doubled. */
function cut(rows: string[], from: number, to: number) {
  rows.splice(from, to - from);
  if (rows.length > 1 && !rows[from]?.trim() && !rows[from - 1]?.trim()) rows.splice(from, 1);
}

/** Whether a page can be drawn over the one before it without moving a line someone is typing in: at most one line
 *  reads differently, or new ones follow the last under a heading. */
export function steady(was: string, now: string): boolean {
  const before = ownParts(was), after = ownParts(now);
  const count = (parts: OwnPart[]) => parts.flatMap((p) => p.lines).length;
  const differ = before.flatMap((p, i) => p.lines.filter((l, j) => l.text !== after[i]?.lines[j]?.text)).length;
  return before.length === after.length && before.every((p, i) => p.title === after[i].title)
    && differ <= (count(before) === count(after) ? 1 : 0);
}

/** Change one line, or take it out with empty text. `seen` is the page `ref` and `was` were read from. Null when the
 *  page no longer has that line, or it can't be told which it is. */
export function changeLine(page: string, seen: string, ref: PartRef, was: OwnLine, text: string): string | null {
  const rows = rowsOf(page), moved = page !== seen, part = again(sections(rows), ref, sameTitle(ref), moved);
  const row = part && again(part.rows, was, sameWords(was), moved);
  if (!row) return null;
  if (!text.trim()) cut(rows, row.from, row.to);
  else rows.splice(row.from, row.to - row.from, ...(row.kind === "block" ? text.replace(/\s+$/, "").split("\n") : typed(text, row.lead)));
  return pageOf(rows, page);
}

/** Add a line at the foot of a heading, joining the list there when there is one. Null when that heading has gone, or it
 *  can't be told which it is. */
export function addLine(page: string, seen: string, ref: PartRef, text: string, name: string): string | null {
  if (!page.trim()) return `${titleFor(name)}${typed(text, "- ").join("\n")}\n`;
  const rows = rowsOf(page), part = again(sections(rows), ref, sameTitle(ref), page !== seen);
  if (!part) return null;
  const above = part.rows.filter((r) => r.to <= part.end), last = above[above.length - 1];
  const list = last?.kind === "item" ? above.filter((r) => r.kind === "item") : [];
  const edge = Math.min(...list.map((r) => r.depth));
  const lead = (list.reverse().find((r) => r.depth === edge)?.lead ?? "- ").replace(/\d+/, (n) => String(Number(n) + 1));
  const next = typed(text, lead);
  if (last?.kind !== "item") next.unshift("");
  if (part.end < rows.length && rows[part.end].trim()) next.push("");
  if (part.end === rows.length) next.push("");
  rows.splice(part.end, 0, ...next);
  return pageOf(rows, page);
}

const LINK = /!?\[([^\]]*)\]\([^)\s]*(?:\s+"[^"]*")?\)/g;
/** A line as people read it, without the marks its Markdown is written with. Words inside `code` are left alone. */
export const readable = (text: string): string => text.split(/(`+[^`]+`+)/).map((s, i) => i % 2
  ? s.replace(/^`+|`+$/g, "")
  : s.replace(LINK, "$1").replace(/<(https?:[^>\s]+)>/g, "$1")
    .replace(/(\*\*|__)(\S(?:.*?\S)?)\1/g, "$2")
    .replace(/(^|[^\w*\\])([*_])([^\s*_](?:[^*_]*[^\s*_\\])?)\2(?![\w*])/g, "$1$3")
    .replace(/\\([\\`*_{}[\]()#+\-.!|<>])/g, "$1")).join("");
