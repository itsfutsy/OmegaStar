import type { Employee, Harness, ModelOption } from "../api/types";

export const HARNESSES: Harness[] = ["claude", "codex"];

export const HARNESS_NAME: Record<Harness, string> = { claude: "Claude Code", codex: "Codex" };

/** The harness an employee's runs go through: their own pick, else the office's default. Mirrors Rust `harness_for`. */
export const harnessFor = (e: Pick<Employee, "harness">, office: Harness): Harness => e.harness ?? office;

/** What earlier versions of OmegaStar saved. Claude Code resolves these to whatever is newest, so they are only offered
 *  while an employee still has one; picking a specific version replaces it. */
export const CLAUDE_ALIASES: { value: string; label: string }[] = [
  { value: "fable", label: "Fable (whatever is newest)" }, { value: "opus", label: "Opus (whatever is newest)" },
  { value: "sonnet", label: "Sonnet (whatever is newest)" }, { value: "haiku", label: "Haiku (whatever is newest)" },
];

const CLAUDE_NAMES = ["default", "best", "opus", "sonnet", "haiku", "fable", "opusplan"];

/** Whether a run on `harness` asks for `model`: Codex ignores a Claude model and Claude Code ignores an OpenAI one, as
 *  a model picked before a switch. Mirrors Rust `is_claude_model` and `is_codex_model`. */
export const modelApplies = (harness: Harness, model: string): boolean => {
  const m = model.trim().toLowerCase();
  if (harness === "codex")
    return !(m.startsWith("claude") || m.startsWith("anthropic") || CLAUDE_NAMES.some((a) => m === a || m.startsWith(`${a}[`)));
  return !(m.startsWith("gpt") || m.startsWith("codex") || /^o\d/.test(m));
};

type RunsOn = Pick<Employee, "harness" | "model">;
export type ModelChoice = { id: string; label: string; note?: string; group?: string; runsOn: RunsOn };

/** Everything an employee can run on, as one list: the office's default, then each harness with its own default and its
 *  models. `now` is the id of what they run on, and a saved model the lists lack is added so it still shows. A model of
 *  the office's harness leaves an employee who follows the office following it. */
export function modelChoices(e: RunsOn, office: Harness, models: Record<Harness, ModelOption[] | undefined>): { choices: ModelChoice[]; now: string } {
  const current = harnessFor(e, office);
  const choices: ModelChoice[] = [{ id: "", label: "Office default", note: HARNESS_NAME[office], runsOn: { harness: null, model: null } }];
  for (const h of HARNESSES) {
    const group = HARNESS_NAME[h];
    const add = (model: string, label: string) => choices.push({ id: `${h}:${model}`, label, group, runsOn: { harness: e.harness === null && h === office ? null : h, model } });
    choices.push({ id: `${h}:`, label: `${group} default`, note: `Whatever ${group} is set to`, group, runsOn: { harness: h, model: null } });
    for (const m of models[h] ?? []) add(m.id, m.name);
    if (h === current && e.model !== null && !models[h]?.some((m) => m.id === e.model)) add(e.model, (h === "claude" && CLAUDE_ALIASES.find((a) => a.value === e.model)?.label) || e.model);
  }
  return { choices, now: e.harness === null && e.model === null ? "" : `${current}:${e.model ?? ""}` };
}
