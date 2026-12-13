import { useId, useState } from "react";
import type { EmployeeView, Thread } from "../../api/types";
import { firstName } from "../../lib/format";
import { openChat } from "../../lib/router";
import { threadFocus } from "../../lib/threads";
import { changeWords, reviewOf } from "../../lib/teamWeek";
import { Icon } from "../Icon";
import { Markdown } from "../Markdown";
import { Avatar } from "../ui";

/**
 * The team's week as one list: a row per review, oldest first, with who, what they count, the number and its change
 * in one column, and next week's change under it. `asks`: by a review thread's root id, the line saying what that
 * review asks you in the card above, in rust. One row opens at a time, in place: its note and five lines (the
 * objective, what worked, what didn't, next week and any work to stop), then last week's change, each said once. A
 * review that recorded none of those lines shows its report instead.
 */
export function WeekRows({ week, employees, asks }: { week: Thread[]; employees: EmployeeView[]; asks: Record<string, string> }) {
  const [open, setOpen] = useState<string | null>(null);
  const base = useId();
  return (
    <ul className="wk">
      {week.map((t) => {
        const id = t.root.id;
        const e = employees.find((x) => x.id === t.root.employeeId) ?? null;
        const who = e ? firstName(e.name) : "Former employee";
        const { run, score } = reviewOf(t);
        const on = open === id;
        const change = score ? changeWords(score.change) : "";
        const ask = asks[id];
        const lines: [string, string | undefined][] = [
          ["Objective", e?.objective],
          ["What worked", score?.worked],
          ["What didn't", score?.didntWork],
          ["Next week", score?.nextChange],
          ["Stop", score?.stop],
          ["Last week", score?.lastChange],
        ];
        const said = lines.filter(([, text]) => text?.trim());
        const fielded = !!(score?.worked || score?.didntWork);
        const panel = `${base}-${id}`;
        return (
          <li key={id} className={`wk-row ${on ? "wk-row-on" : ""}`}>
            <button type="button" className="wk-head" aria-expanded={on} aria-controls={panel} onClick={() => setOpen(on ? null : id)}>
              <span className="wk-who">
                {e ? <Avatar name={e.name} hue={e.hue} image={e.image} size={24} /> : <span className="irow-noav" />}
                <b>{who}</b>
              </span>
              <span className="wk-metric">{score?.metric || "No number yet"}</span>
              <span className="wk-value num">{score?.value}</span>
              <span className="wk-change num">{change}</span>
              <Icon name={on ? "chevronDown" : "chevronRight"} size={14} />
              {!on && (score?.nextChange || ask) ? (
                <span className="wk-sub">
                  {score?.nextChange ? <span className="wk-next">Next week: {score.nextChange}</span> : null}
                  {ask ? <span className="wk-ask">{ask}, in the card above</span> : null}
                </span>
              ) : null}
            </button>
            {on ? (
              <div id={panel} className="wk-open">
                {score?.note ? <p className="wk-note">{score.note}</p> : null}
                {said.length ? (
                  <dl className="wk-lines">
                    {said.map(([label, text]) => (
                      <div key={label} className="wk-line"><dt>{label}</dt><dd>{text}</dd></div>
                    ))}
                  </dl>
                ) : null}
                {!fielded && run.summary?.trim() ? <div className="wk-report"><Markdown text={run.summary} /></div> : null}
                {e ? (
                  <button type="button" className="btn btn-ghost btn-sm wk-go" onClick={() => openChat(e.id, threadFocus(id))}>
                    <Icon name="chat" size={14} /> Open {who}'s review
                  </button>
                ) : null}
              </div>
            ) : null}
          </li>
        );
      })}
    </ul>
  );
}
