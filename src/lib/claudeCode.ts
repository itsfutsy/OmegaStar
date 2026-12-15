const WINDOWS = /^Win/.test(navigator.platform);
const LINUX = /Linux/.test(navigator.platform);

export const SHELL = WINDOWS ? "PowerShell" : "a terminal";

/** Claude Code's own installer. Linux fetches it with wget: Ubuntu's desktop ships wget but not curl, and the script
 *  downloads with whichever it finds. */
export const INSTALL_CLAUDE = WINDOWS
  ? "irm https://claude.ai/install.ps1 | iex"
  : LINUX
    ? "wget -qO- https://claude.ai/install.sh | bash"
    : "curl -fsSL https://claude.ai/install.sh | bash";

/** `args` run with the program the app found, by its full path (`bare` when none): a new terminal may not have its
 *  folder on PATH yet. */
function withPath(path: string | null, bare: string, args: string): string {
  if (!path) return `${bare} ${args}`;
  // PowerShell reads the curly quotes as single quotes too, so they are doubled like the straight one.
  if (WINDOWS) return /^[\w:\\.-]+$/.test(path) ? `${path} ${args}` : `& '${path.replace(/['\u2018-\u201b]/g, "$&$&")}' ${args}`;
  return /^[\w@%+=:,./-]+$/.test(path) ? `${path} ${args}` : `'${path.replace(/'/g, `'\\''`)}' ${args}`;
}

/** Sign in with the Claude Code the app found. */
export const signInCommand = (path: string | null): string => withPath(path, "claude", "auth login");

/** Sign in with the Codex the app found. */
export const codexSignInCommand = (path: string | null): string => withPath(path, "codex", "login");
