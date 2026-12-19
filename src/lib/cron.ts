// Plain-words descriptions for 5-field cron schedules (the Office runs them with croner).
import { clockHM } from "./format.ts";

const DAY_NAMES = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const pad = (n: number) => String(n).padStart(2, "0");

/** Plain words for the common patterns; null for anything else. A clock time is
 *  labelled with `city` when one is given: "Every day at 9:00 am Sydney time". */
export function describeCron(expr: string, city?: string): string | null {
  const p = expr.trim().split(/\s+/);
  if (p.length !== 5) return null;
  const [mi, h, dom, mon, dow] = p;
  const simpleTime = /^\d+$/.test(mi) && /^\d+$/.test(h);
  const time = simpleTime ? `${clockHM(Number(h), Number(mi))}${city ? ` ${city} time` : ""}` : "";
  if (dom === "*" && mon === "*") {
    if (dow === "*" && h === "*" && /^\d+$/.test(mi)) return mi === "0" ? "Every hour" : `Every hour at :${pad(Number(mi))}`;
    if (/^\*\/\d+$/.test(mi) && h === "*" && dow === "*") return `Every ${mi.slice(2)} minutes`;
    if (simpleTime) {
      if (dow === "*") return `Every day at ${time}`;
      if (dow === "1-5") return `Every weekday at ${time}`;
      if (dow === "0,6" || dow === "6,0") return `Weekends at ${time}`;
      if (/^[0-7]$/.test(dow)) return `Every ${DAY_NAMES[Number(dow) % 7]} at ${time}`;
      if (/^[0-7](,[0-7])+$/.test(dow)) return `${dow.split(",").map((d) => DAY_NAMES[Number(d) % 7].slice(0, 3)).join(", ")} at ${time}`;
    }
  }
  if (simpleTime && /^\d+$/.test(dom) && mon === "*" && dow === "*") return `Monthly on day ${dom} at ${time}`;
  return null;
}
