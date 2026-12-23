import { call } from "../../api/client";
import { useQuery } from "../../lib/hooks";

export const OWN = { skill: "@own", file: "what-you-own.md" } as const;

/** An employee's page of what they own, null while they have none. */
export const readOwnPage = (employeeId: string): Promise<string | null> =>
  call("read_skill_file", { employeeId, ...OWN }).catch((x: unknown) => {
    if (typeof x === "object" && x !== null && "code" in x && x.code === "notFound") return null;
    throw x;
  });

export const useOwnPage = (employeeId: string) => useQuery(() => readOwnPage(employeeId), [employeeId], ["run:updated", "org:changed"]);
