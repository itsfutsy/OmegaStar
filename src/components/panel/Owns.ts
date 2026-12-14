import { call } from "../../api/client";
import { useQuery } from "../../lib/hooks";

export const OWN = { skill: "@own", file: "what-you-own.md" } as const;

/** Hide only the generated title. Keep custom headings and all section markup editable. */
export function ownsBody(text: string): string {
  return text.replace(/^\s*#[ \t]+What [^\n]+ owns[ \t]*(?:\r?\n|$)(?:\r?\n)*/i, "");
}

export function useOwnPage(employeeId: string) {
  return useQuery(
    () => call("read_skill_file", { employeeId, ...OWN }).catch((x: unknown) => {
      if (typeof x === "object" && x !== null && "code" in x && x.code === "notFound") return null;
      throw x;
    }),
    [employeeId],
    ["run:updated", "org:changed"],
  );
}
