import type { LinePart, LineTag } from "../lib/routineLine";
import "./RoutineLine.css";

/** A routine's sentence, or its counts alone, with a failure in the failed colour. Where one line cuts it short, the
 *  whole of it shows on hover. */
export function RoutineWords({ parts, className }: { parts: LinePart[]; className?: string }) {
  return (
    <span className={className} title={parts.map((p) => p.text).join("")}>
      {parts.map((p, i) => (p.bad ? <span key={i} className="routine-bad">{p.text}</span> : p.text))}
    </span>
  );
}

/** Tags by a routine's name in Numbers: "set by Juniper", "checks first". */
export function RoutineTags({ tags }: { tags: LineTag[] }) {
  return tags.map((t) => <span key={t.text} className={`routine-tag ${t.bad ? "routine-bad" : ""}`}>{t.text}</span>);
}
