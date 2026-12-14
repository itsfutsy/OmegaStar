import { Fragment } from "react";
import type { LinePart, LineTag } from "../lib/routineLine";
import "./RoutineLine.css";

/** A routine's sentence, or its counts alone, with a failure in the failed colour. It wraps, never cut short. */
export function RoutineWords({ parts, className }: { parts: LinePart[]; className?: string }) {
  return (
    <span className={className}>
      {parts.map((p, i) => (p.bad ? <span key={i} className="routine-bad">{p.text}</span> : p.text))}
    </span>
  );
}

/** Tags by a schedule's name on the Usage page: "set by Juniper", "reports only when needed". A space leads each, so a tag
 *  that does not fit moves under the name whole instead of breaking the name. */
export function RoutineTags({ tags }: { tags: LineTag[] }) {
  return tags.map((t) => <Fragment key={t.text}> <span className={`routine-tag ${t.bad ? "routine-bad" : ""}`}>{t.text}</span></Fragment>);
}
