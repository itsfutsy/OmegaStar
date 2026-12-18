import { useState } from "react";
import { call, errorMessage } from "../../api/client";
import type { Check, EmployeeView } from "../../api/types";
import { capitalize, firstName, relTime } from "../../lib/format";
import { useQuery } from "../../lib/hooks";
import { openWork } from "../../lib/router";
import { checkOf } from "../../lib/threads";
import { toast } from "../../lib/toasts";
import { Icon } from "../Icon";
import { ConfirmButton } from "../ui";
import "./Checks.css";

const DAY_MS = 86_400_000;

/** "2 days overdue", "due today", "in 4 days"; for a wait, the day to chase or drop it, or who saw it turn up. */
function dueLabel(c: Check, now = Date.now()): { text: string; late: boolean } {
  const ms = Date.parse(c.dueAt) - now;
  if (c.wait?.arrived) return { text: `${firstName(c.wait.arrived.by)} saw it turn up ${relTime(c.wait.arrived.at, now)}`, late: false };
  if (c.wait) return { text: `chase or drop on ${new Date(c.dueAt).toLocaleDateString(undefined, { weekday: "short", day: "numeric", month: "short" })}`, late: ms <= 0 };
  if (ms <= 0) {
    const late = Math.floor(-ms / DAY_MS);
    return { text: late === 0 ? "due today" : late === 1 ? "a day overdue" : `${late} days overdue`, late: true };
  }
  const days = Math.floor(ms / DAY_MS);
  return { text: days === 0 ? "due later today" : days === 1 ? "due tomorrow" : `due in ${days} days`, late: false };
}

/**
 * What an employee said they would look at again, under their schedules: one line that opens the list, each with when
 * it is due and a way to drop it. A check they are looking at now, or are about to, says so and opens that run: it has
 * no row of its own anywhere else while it works. The list starts open when something is overdue or being looked at;
 * nothing shows when they promised nothing.
 */
export function Checks({ e }: { e: EmployeeView }) {
  const name = firstName(e.name);
  const checks = useQuery(() => call("checks", { employeeId: e.id }), [e.id], ["org:changed", "run:updated"]);
  const [chosen, setChosen] = useState<boolean | null>(null);
  const list = (checks.data ?? []).filter((c) => c.state === "open");
  if (!list.length) return null;
  const overdue = list.filter((c) => dueLabel(c).late).length;
  const runOf = (c: Check) => e.live.find((r) => checkOf(r) === c.id);
  const checking = list.filter((c) => runOf(c)?.state === "running").length;
  const open = chosen ?? (overdue > 0 || list.some(runOf));
  const drop = async (id: string) => {
    try {
      await call("drop_check", { checkId: id });
      checks.reload();
    } catch (x) {
      toast(errorMessage(x), "err");
    }
  };
  return (
    <div className="checks">
      <button type="button" className="checks-summary" aria-expanded={open} onClick={() => setChosen(!open)}>
        <Icon name="chevronRight" size={12} className="checks-chev" />
        <span>{list.length === 1 ? `1 thing ${name} will check again` : `${list.length} things ${name} will check again`}{overdue ? <span className="checks-late"> · {overdue} overdue</span> : null}{checking ? ` · checking ${checking} now` : null}</span>
      </button>
      <div className="collapse" data-open={open} inert={!open}>
        <div>
          <ul className="checks-list">
            {list.map((c) => {
              const due = dueLabel(c);
              const run = runOf(c);
              return (
                <li key={c.id} className="checks-row">
                  <div className="checks-body">
                    <span className="checks-what">{c.wait ? `Waiting for: ${c.what}` : c.what}</span>
                    <span className="checks-detail"><span className={due.late ? "checks-late" : ""}>{capitalize(due.text)}</span> · {c.how}</span>
                  </div>
                  <div className="checks-acts">
                    {run ? (
                      <button type="button" className={`status ${run.state === "running" ? "status-live" : "status-wait"} checks-run`} onClick={() => openWork(run)} data-tip={run.state === "running" ? `See ${name} check it` : "See what it waits for"}>
                        {run.state === "running" ? "Working" : "Up next"}
                      </button>
                    ) : null}
                    <ConfirmButton label="Drop" className="btn btn-ghost" size="btn-sm" question="Stop tracking it?" confirmLabel="Drop it" onConfirm={() => drop(c.id)} />
                  </div>
                </li>
              );
            })}
          </ul>
        </div>
      </div>
    </div>
  );
}
