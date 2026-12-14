import type { EmployeeView, HireExtend, HireProposal, HireWay, OrgSnapshot } from "../api/types";
import { firstName } from "../lib/format";
import "./ProposalCard.css";

/** Who answers "What do you want done?" in the Hire sheet: whoever has reported to you longest, as OmegaStar picks
 *  them. None when there is nobody to ask. */
export function stewardOf(snap: OrgSnapshot | null): EmployeeView | undefined {
  const all = [...(snap?.employees ?? [])].sort((a, b) => a.hiredAt.localeCompare(b.hiredAt));
  return all.find((e) => !e.managerId) ?? all[0];
}

/** The way a proposal's proposer recommends: hire, unless they offered extending someone's role and picked it. */
export const pickedWay = (p: HireProposal): HireWay => p.extend?.pick ?? "hire";

/** A proposal's ways as choice rows, the proposer's pick first and tagged with their name: two when it offers
 *  extending someone's role, else the hire alone. Never more than two. */
export function wayOptions(p: HireProposal, { who, extending, hire, hireDetail }: {
  /** The proposer's first name, for "Theo's pick". */
  who: string;
  /** The first name of the person whose role would grow. */
  extending: string;
  /** The hire's label: "Hire someone new" in the sheet, "Hire Noor Haddad" on a proposal. */
  hire: string;
  /** The hire's line when the proposal has no hireWhy of its own. */
  hireDetail?: string;
}): { key: number; way: HireWay; label: string; detail: string | null; tag: string | null }[] {
  const x = p.extend;
  if (!x) return [{ key: 0, way: "hire", label: hire, detail: hireDetail || null, tag: `${who}'s pick` }];
  const tag = `${who}'s pick${x.close ? ", a close call" : ""}`;
  const ways = [
    { way: "extend" as const, label: `Extend ${extending}'s role`, detail: x.why || null },
    { way: "hire" as const, label: hire, detail: x.hireWhy || hireDetail || null },
  ];
  if (x.pick === "hire") ways.reverse();
  return ways.map((w, i) => ({ ...w, key: i, tag: w.way === x.pick ? tag : null }));
}

/** The person whose role an extend grows, from the team. */
export function extendee(x: HireExtend, snap: OrgSnapshot | null): EmployeeView | undefined {
  return snap?.employees.find((e) => e.id === x.employeeId);
}

/**
 * What extending someone's role adds to what they own, said once: the new section's name, outcome, measure, skills,
 * what they decide alone and what they ask first. Approving writes it onto their page, where you can edit it like the
 * rest. When it widens a section they have already, each line that changes shows how it reads now under it.
 */
export function TakesOn({ x, who, bare = false }: {
  x: HireExtend; who: string;
  /** Only the list, under a heading of the caller's own. */
  bare?: boolean;
}) {
  const a = x.after;
  const b = x.before;
  const now = (was: string | undefined, is: string | undefined) => (b && (was ?? "") !== (is ?? "") ? <span className="takes-now">Now: {was?.trim() || "nothing yet"}</span> : null);
  const row = (dt: string, dd: string | undefined, was?: string) => (dd?.trim() ? <><dt>{dt}</dt><dd>{dd}{b ? now(was, dd) : null}</dd></> : null);
  const list = (
      <dl className="hire-dl">
        <dt>{b ? "Widens" : "Adds"}</dt>
        <dd><b>{a.name}</b>{b && b.name !== a.name ? <span className="takes-now">Now: {b.name}</span> : null}</dd>
        {row("Outcome", a.outcome, b?.outcome)}
        {row("Measure", a.measure, b?.measure)}
        {a.skills.length ? (
          <>
            <dt>Skills</dt>
            <dd className="takes-skills">{a.skills.map((s) => <span key={s} className="hire-skill mono" title={s}><span className="hire-skill-name">{s}</span></span>)}</dd>
          </>
        ) : null}
        {row("Decides alone", a.decides, b?.decides)}
        {row("Asks first", a.asksFirst, b?.asksFirst)}
      </dl>
  );
  if (bare) return list;
  return (
    <section className="takes-on" aria-label={`Added to what ${who} owns`}>
      <h3 className="field-label">{b ? `Changes what ${who} owns` : `Added to what ${who} owns`}</h3>
      {list}
    </section>
  );
}

/** "Mae", the first name of whoever an extend would grow, or "them" when they have left. */
export const extendeeName = (x: HireExtend, snap: OrgSnapshot | null) => {
  const e = extendee(x, snap);
  return e ? firstName(e.name) : "them";
};
