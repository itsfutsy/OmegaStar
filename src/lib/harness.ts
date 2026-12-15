import type { Employee, Harness } from "../api/types";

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
