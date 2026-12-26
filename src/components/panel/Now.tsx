import type { ReactNode } from "react";
import { call } from "../../api/client";
import type { EmployeeView, Job, Run } from "../../api/types";
import { firstName, whenShort } from "../../lib/format";
import { useNow, useOrg, useQuery } from "../../lib/hooks";
import { openRun } from "../../lib/router";
import { didNotFinish } from "../../lib/threads";
import { workTitle } from "../../lib/workTitle";
import { lines } from "../conversation/RowHistory";
import { minutes } from "../conversation/work";
import { ErrorNote, Skeleton } from "../ui";

/** What an employee is working on: a run of theirs that needs you, every job with the last thing they wrote in it, what is
 *  up next, and what they finished last. A part with nothing in it is left out. */
export function Now({ e }: { e: EmployeeView }) {
  // The whole messages of their own jobs are worth a read, never each word as it is typed.
  const work = useQuery(() => call("employee_work", { employeeId: e.id }), [e.id], ["org:changed", "run:updated", "run:event"], {
    keep: "employee_work",
    only: {
      "run:updated": (run) => run.employeeId === e.id,
      "run:event": ({ runId, events }) => e.live.some((r) => r.id === runId) && events.some((x) => x.type === "text" || x.type === "heldBack"),
    },
  });
  const now = useNow(15_000);
  const running = work.data?.jobs.filter((j) => j.state === "running") ?? [];
  const waiting = work.data?.jobs.filter((j) => j.state !== "running") ?? [];
  const at = (time: string) => whenShort(time, new Date(now));
  return (
    <>
      {e.presence === "attention" && e.lastRun ? <NeedsALook e={e} run={e.lastRun} /> : null}
      {work.error ? <ErrorNote text={work.error} onRetry={work.reload} /> : null}
      {!work.data && !work.error ? <div className="stack" style={{ gap: 12 }}><Skeleton h={44} /><Skeleton h={44} /><Skeleton h={44} /></div> : null}
      {running.length ? <ul className="now-jobs">{running.map((j) => <li key={j.runId}><Working job={j} now={now} /></li>)}</ul> : null}
      {work.data && !running.length ? <p className="now-idle">Nothing running right now</p> : null}
      {work.data && waiting.length + work.data.next.length ? (
        <Part title="Up next">
          {waiting.map((j) => <Row key={j.runId} what={j.what} when="Waiting" runId={j.runId} />)}
          {work.data.next.map((n, i) => <Row key={i} what={n.what} when={Date.parse(n.at) <= now ? "Due now" : at(n.at)} />)}
        </Part>
      ) : null}
      {work.data?.recent.length ? (
        <Part title="Recently finished">
          {work.data.recent.map((r) => <Row key={r.runId} what={r.what} when={at(r.at)} failed={didNotFinish(r)} runId={r.runId} />)}
        </Part>
      ) : null}
    </>
  );
}

/** How long a job with no words yet counts as just started. */
const JUST_STARTED_MS = 2 * 60_000;

/** A job they are on: what it is, how long it has run and the last thing they wrote. Opens its conversation. */
function Working({ job, now }: { job: Job; now: number }) {
  const ran = job.startedAt ? now - Date.parse(job.startedAt) : 0;
  const said = lines(job.said).join(" ");
  return (
    <button type="button" className="now-job" onClick={() => openRun(job.runId)}>
      <i aria-hidden />
      <span className="now-what">{job.what}</span>
      <span className="now-for num">{minutes(ran)}</span>
      <span className={`now-said ${said ? "" : "now-none"}`}>{said || (ran < JUST_STARTED_MS ? "Just started" : "No update yet")}</span>
    </button>
  );
}

/** A headed list of rows. */
function Part({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section className="now-part">
      <h3>{title}</h3>
      <ul className="pf-rows">{children}</ul>
    </section>
  );
}

/** One line of a part: what it is and when. With `runId` it opens that conversation; a routine still to come has none. */
function Row({ what, when, failed = false, runId }: { what: string; when: string; failed?: boolean; runId?: string }) {
  const words = (
    <>
      <span className="pf-row-name">{what}</span>
      {failed ? <span className="now-fail">Didn't finish</span> : null}
      <span className="pf-row-when num">{when}</span>
    </>
  );
  return <li>{runId ? <button type="button" className="pf-row" onClick={() => openRun(runId)}>{words}</button> : <span className="pf-row">{words}</span>}</li>;
}

/** The run that failed, was interrupted or is blocked: what it was, what went wrong, and one way to act. */
function NeedsALook({ e, run }: { e: EmployeeView; run: Run }) {
  const { snap } = useOrg();
  const what = workTitle(run, snap?.employees ?? [], snap?.people ?? []);
  const blocked = run.denials.length > 0;
  const title = blocked ? `${what} is blocked` : run.state === "lost" ? `${what} was interrupted` : `${what} failed`;
  const text = blocked
    ? `${firstName(e.name)} needs your OK to use ${run.denials.map((d) => d.tool).filter((t, i, a) => a.indexOf(t) === i).join(", ")}. Allow it in the conversation, and it retries.`
    : run.error ?? "It stopped before it finished.";
  return (
    <div className="pf-look">
      <ErrorNote title={title} text={text} action={<button className="btn btn-sm" onClick={() => openRun(run.id)}>Open conversation</button>} />
    </div>
  );
}
