// The invented office the browser preview serves: Fernbrook, a small company that makes booking software for
// fitness studios, run by Maren Holt with six AI employees and three real people. Every name, figure and address
// here is made up. Times are relative to when the page loaded, so "2h ago" stays "2h ago" from one load to the next.
import type {
  AccountUsage, AppSettings, BackupStatus, Card, CardAsk, CardRoutine, Channel, Check, Company, Employee, EmployeeStatus, HireProposal, HumanRequest,
  OriginalSkill, OwnSkill, Person, Responsibility, Run, RunBuild, RunEvent, RoutineLine, RunKind, Schedule, Score, SetupStatus, SkillHealth, SkillInfo,
  SkillRevision, StagedImport, Thread, UsageLimits, Watch, WorkPartState, WorkPiece,
} from "../api/types";
import { blocked, blockedNow, broken, flags, lastReply, latestFinished, proposalWaits } from "../lib/threads";

// ---------------------------------------------------------------- time

const MIN = 60_000;
export const NOW = Date.now();
export const iso = (ms: number) => new Date(ms).toISOString();
/** `minutes` before the page loaded. */
const ago = (minutes: number) => iso(NOW - minutes * MIN);
/** `minutes` after the page loaded. */
export const ahead = (minutes: number) => iso(NOW + minutes * MIN);
/** A local clock time `days` from today (negative: before today). */
export function onDay(days: number, h: number, m = 0): string {
  const d = new Date(NOW);
  d.setDate(d.getDate() + days);
  d.setHours(h, m, 0, 0);
  return d.toISOString();
}
/** The latest h:m that has passed: today's, else yesterday's. */
const lastAt = (h: number, m = 0) => (Date.parse(onDay(0, h, m)) <= NOW ? onDay(0, h, m) : onDay(-1, h, m));
/** The next h:m to come: today's, else tomorrow's. */
const nextAt = (h: number, m = 0) => (Date.parse(onDay(0, h, m)) > NOW ? onDay(0, h, m) : onDay(1, h, m));
/** The latest past `dow` (0 is Sunday) at h:m. */
function lastDow(dow: number, h: number, m = 0): string {
  for (let i = 0; i < 8; i++) {
    const t = onDay(-i, h, m);
    if (new Date(t).getDay() === dow && Date.parse(t) <= NOW) return t;
  }
  return onDay(-7, h, m);
}
/** The next `dow` at h:m. */
function nextDow(dow: number, h: number, m = 0): string {
  for (let i = 0; i < 8; i++) {
    const t = onDay(i, h, m);
    if (new Date(t).getDay() === dow && Date.parse(t) > NOW) return t;
  }
  return onDay(7, h, m);
}

// ---------------------------------------------------------------- the world

/** Everything the preview's Office holds. Handlers read and change it; nothing else does. */
export type World = {
  setup: SetupStatus;
  company: Company | null;
  employees: Employee[];
  people: Person[];
  status: Record<string, EmployeeStatus>;
  schedules: Schedule[];
  runs: Run[];
  events: Record<string, RunEvent[]>;
  /** Thread roots that are open: Inbox rows and conversations going on. */
  open: string[];
  /** The open roots that lead an Inbox row. */
  inbox: string[];
  /** Reports that reached you and need nothing: the Archive, beside whatever you archived. */
  archive: string[];
  /** A row's other threads, by the root that leads it. */
  related: Record<string, string[]>;
  requests: HumanRequest[];
  proposals: HireProposal[];
  catalog: SkillInfo[];
  skills: Record<string, OwnSkill[]>;
  /** Skill files by `<employee>/<skill>/<file>`. */
  files: Record<string, string>;
  revisions: Record<string, SkillRevision[]>;
  health: Record<string, SkillHealth>;
  checks: Check[];
  /** The pieces of work the Activity page lists, as Rust `work_list` reads them from `runs` and `checks`. */
  work: WorkPiece[];
  staged: Record<string, StagedImport[]>;
  originals: Record<string, OriginalSkill[]>;
  /** What a text file holds, by its full path: a card's file, or a notes file a reply names. */
  textFiles: Record<string, string>;
  /** Where a video or recording plays from, by its full path: one of the invented clips beside this file. */
  media: Record<string, string>;
  companyPage: string;
  settings: AppSettings;
  usage: UsageLimits;
  backup: BackupStatus;
  update: string | null;
  /** What each routine did before the runs kept here, by schedule id: its counts since it began, as `routine_lines`
   *  answers them. A routine without one is counted from its runs. */
  routineSince?: Record<string, Partial<RoutineLine>>;
  /** The routine each card on a weekly review names, as the computer picks it (`threads::review_routines`). */
  cardRoutines?: CardRoutine[];
};

export const HOME = "/Users/maren";
const BUILD: RunBuild = { version: "0.5.1", commit: "a41c2e9", channel: "release", claude: "2.3.8", org: "Fernbrook" };

/** What setup_status answers: Claude Code found (and signed in) unless `claude` (or `signedIn`) says otherwise. */
export function setupStatus(company: Company | null, claude = true, signedIn = true): SetupStatus {
  return {
    claude: claude ? { found: true, path: `${HOME}/.local/bin/claude`, version: "2.3.8" } : { found: false, path: null, version: null },
    account: claude ? (signedIn ? { loggedIn: true, email: "maren@fernbrook.app", orgName: "Fernbrook", plan: "Max" } : { loggedIn: false, email: null, orgName: null, plan: null }) : null,
    company,
    background: !!company,
    build: { version: BUILD.version, commit: BUILD.commit, channel: BUILD.channel },
    sandbox: false,
  };
}

const SETTINGS: AppSettings = {
  maxConcurrentRuns: 3, claudePath: null, dataDir: `${HOME}/Library/Application Support/OmegaStar`, paused: false,
  backup: { frequency: "daily", dir: `${HOME}/Backups/OmegaStar`, keep: 14 },
  watch: { hours: { startMinute: 9 * 60, endMinute: 17 * 60 + 30, days: [1, 2, 3, 4, 5] }, frequency: "normal", nudgeAfterDays: 2, giveUpAfterDays: 5 },
  proxy: { url: "", apiKey: "", managementKey: "" },
  transcriptDays: 90,
  notifications: { mode: "batched", quiet: { startMinute: 22 * 60, endMinute: 7 * 60 } },
  timeZone: Intl.DateTimeFormat().resolvedOptions().timeZone,
};

const CATALOG: SkillInfo[] = [
  { id: "user:brand-voice", name: "brand-voice", description: "Fernbrook's voice: plain, warm, short sentences.", source: "user" },
  { id: "user:meeting-notes", name: "meeting-notes", description: "Turn a call transcript into decisions, owners and dates.", source: "user" },
  { id: "user:incident-runbook", name: "incident-runbook", description: "What to check first when the booking app is down or slow.", source: "user" },
  { id: "user:release-notes", name: "release-notes", description: "Write release notes studios actually read.", source: "user" },
  { id: "user:sql-reports", name: "sql-reports", description: "Read-only queries against the reporting replica.", source: "user" },
  { id: "synced:spreadsheets", name: "spreadsheets", description: "Read and write .xlsx and .csv files.", source: "synced" },
  { id: "plugin:chart-kit", name: "chart-kit", description: "Small, clean charts for reports.", source: "plugin", skills: ["bar-chart", "line-chart"] },
];

function emptyUsage(): UsageLimits {
  return {
    fiveHour: { percent: 4, resetsAt: ahead(287), resetsText: null },
    sevenDay: { percent: 9, resetsAt: nextDow(2, 10), resetsText: null },
    observedAt: ago(3), subscription: true, heldUntil: null, heldForRateLimit: false, accountIssue: null, proxyIssue: null, accounts: [],
  };
}

function backupStatus(): BackupStatus {
  return {
    running: false, lastAt: lastAt(3, 0), lastFile: `${HOME}/Backups/OmegaStar/omega-star-backup.zip`, lastBytes: 48_300_000,
    skipped: 0, lastAttemptAt: lastAt(3, 0), lastError: null, nextAt: nextAt(3, 0), fingerprint: "c0ffee12", checkedAt: null, leftOut: 2,
  };
}

export const emptyCompanyPage = (name: string) => `# ${name}\n\n## What we sell\n\n## What we use\n\n## How things work here\n\n## Voice and style\n`;

/** No company yet: onboarding. `claude` and `signedIn` choose how far setup has got. */
export function firstRunOffice(claude = true, signedIn = true): World {
  const w = emptyOffice();
  w.company = null;
  w.setup = setupStatus(null, claude, signedIn);
  w.companyPage = "";
  return w;
}

/** A company with nobody hired yet. */
export function emptyOffice(): World {
  const company: Company = { name: "Fernbrook", ceoName: "Maren Holt", title: "Founder", email: "maren@fernbrook.app", reportsTo: null };
  return {
    setup: setupStatus(company), company, employees: [], people: [], status: {}, schedules: [], runs: [], events: {},
    open: [], inbox: [], archive: [], related: {}, requests: [], proposals: [], catalog: CATALOG, skills: {}, files: {},
    revisions: {}, health: {}, checks: [], work: [], staged: {}, originals: {}, textFiles: {}, media: {}, companyPage: emptyCompanyPage(company.name),
    settings: structuredClone(SETTINGS), usage: emptyUsage(), backup: backupStatus(), update: null,
  };
}

// ---------------------------------------------------------------- builders

type RunOpts = Partial<Run> & {
  /** When it ended (or, live, when it started). */
  end?: string;
  /** How long it took, in minutes. */
  mins?: number;
};

export function mk(id: string, employeeId: string, kind: RunKind, prompt: string, o: RunOpts = {}): Run {
  const { end, mins = 3, ...rest } = o;
  const state = rest.state ?? "succeeded";
  const live = state === "running" || state === "queued";
  const endMs = end ? Date.parse(end) : NOW;
  const startedAt = state === "queued" ? null : iso(live ? endMs : endMs - mins * MIN);
  const createdAt = iso((startedAt ? Date.parse(startedAt) : endMs) - 6000);
  const cards = rest.cards ?? [];
  return {
    id, employeeId, kind, prompt, omegaWrote: false, state, createdAt, startedAt, endedAt: live ? null : iso(endMs),
    turns: live ? null : 6 + (id.length % 9), durationMs: live ? null : mins * MIN, summary: null, error: null, denials: [],
    skillChanges: [], cards: [], score: null, archivedAt: null, title: null, repliedAt: null, steered: false,
    deliveredAt: null, check: null, allowOnce: [], proposed: null, approvedAt: null, attachments: [], build: BUILD,
    limitRetries: 0, limited: false, contextTokens: live ? null : 21_000 + mins * 2_400, costUsd: live ? null : Math.round(mins * 9 + (id.length % 7) * 3) / 100,
    ...rest,
    needsYou: [...cards.map((c) => c.message), ...(rest.needsYou ?? [])],
  };
}

function card(message: string, ask: CardAsk, extra: Partial<Card> = {}): Card {
  return { message, why: null, key: null, file: null, files: [], ask, answer: null, link: null, images: [], backAt: null, timesBack: 0, parked: false, proposal: null, brief: [], edited: false, ...extra };
}

const sched = (s: Schedule, slot: string): RunKind => ({ type: "scheduled", scheduleId: s.id, slot, label: s.label, quiet: s.quiet, ...(s.review ? { review: true } : {}) });
export const init = (n: number): RunEvent => ({ type: "init", model: "claude-sonnet-4-5", skills: Array.from({ length: n }, (_, i) => `skill-${i}`) });
export const tool = (id: string, name: string, brief: string, result: string, ok = true): RunEvent[] =>
  [{ type: "toolCall", id, tool: name, brief }, { type: "toolResult", id, ok, brief: result }];
const said = (text: string): RunEvent => ({ type: "text", text });
const done = (r: Run): RunEvent => ({ type: "result", ok: r.state === "succeeded", text: r.summary ?? r.error ?? "", turns: r.turns ?? 1, durationMs: r.durationMs ?? 0 });

function schedule(id: string, employeeId: string, label: string, cron: string, instruction: string, nextFire: string | null, o: Partial<Schedule> = {}): Schedule {
  return { id, employeeId, label, cron, instruction, enabled: true, quiet: false, model: null, effort: null, activeHours: false, nextFire, ...o };
}
export const review = (employeeId: string): Schedule =>
  schedule(`${employeeId}-review`, employeeId, "Weekly review", "0 16 * * 5", "Your weekly review: how the week went against your objective, one number, and what you'd change.", nextDow(5, 16), { review: true });

function employee(id: string, name: string, title: string, o: Partial<Employee>): Employee {
  return {
    id, slug: name.toLowerCase().replace(/[^a-z]+/g, "-"), name, title, description: "", objective: "", managerId: null,
    skills: { builtins: true, keys: [] }, clearance: "supervised", allowRules: [], model: null, effort: null, browser: false,
    autoTidy: true, workspaces: [], hue: 210, chatSession: "", hiredAt: onDay(-40, 10), ...o,
  };
}

/** One of an employee's responsibilities, begun `sinceDays` from today. */
const duty = (id: string, name: string, outcome: string, sinceDays: number, o: Partial<Responsibility> = {}): Responsibility =>
  ({ id, name, outcome, skills: [], routines: [], since: onDay(sinceDays, 9), ...o });
/** Mae's one responsibility, every field set; the responsibility-change preview proposes a change to it. */
export const MAE_SUPPORT = duty("support-inbox", "Support inbox", "Every studio gets a clear answer within a day.", -46, {
  measure: "Answered within a day", skills: ["ticket-triage", "refunds"], routines: ["m-triage"],
  decides: "Refunds up to $50.", asksFirst: "Anything about a chargeback." });

const skillDoc = (name: string, description: string, body: string) => `---\nname: ${name}\ndescription: ${description}\n---\n\n${body.trim()}\n`;
export const own = (name: string, description: string, updatedAt: string, files = ["SKILL.md"], o: Partial<OwnSkill> = {}): OwnSkill =>
  ({ name, description, role: false, managed: false, files, updatedAt, ...o });
export const CRAFT = (at: string) => own("omega-skill-craft", "How to write and tidy your own skills. OmegaStar keeps this one up to date.", at, ["SKILL.md"], { managed: true });

// ---------------------------------------------------------------- Fernbrook, busy

/** A busy Thursday at Fernbrook: two employees working, one waiting to start, two needing a look, and a full Inbox. */
export function fullOffice(): World {
  const w = emptyOffice();
  w.update = "0.6.0";
  w.company = { name: "Fernbrook", ceoName: "Maren Holt", title: "Founder", email: "maren@fernbrook.app", reportsTo: "harriet" };
  w.setup = setupStatus(w.company);
  // Four accounts behind a CLI proxy; the windows average them.
  const week = nextDow(2, 10);
  const later = (hours: number) => new Date(Date.parse(week) + hours * 3_600_000).toISOString();
  const account = (name: string, five: [number, string], wk: [number, string], fable: number): AccountUsage => ({
    name, fiveHour: { percent: five[0], resetsAt: five[1], resetsText: null }, sevenDay: { percent: wk[0], resetsAt: wk[1], resetsText: null },
    blockedByWeek: false, modelWeeks: [{ model: "Fable", window: { percent: fable, resetsAt: wk[1], resetsText: null } }],
  });
  w.usage = {
    fiveHour: { percent: 38, resetsAt: ahead(134), resetsText: null },
    sevenDay: { percent: 61, resetsAt: week, resetsText: null },
    observedAt: ago(4), subscription: true, heldUntil: null, heldForRateLimit: false, accountIssue: null, proxyIssue: null,
    accounts: [
      account("maren@fernbrook.app", [72, ahead(134)], [88, week], 30),
      account("ops@fernbrook.app", [41, ahead(185)], [64, later(20)], 12),
      account("studio@fernbrook.app", [23, ahead(280)], [52, later(31)], 8),
      account("spare@fernbrook.app", [16, ahead(298)], [40, later(44)], 2),
    ],
  };

  // ---- people
  const ch = (id: string, kind: Channel["kind"], address: string, whenToUse: string): Channel => ({ id, kind, address, whenToUse });
  w.people = [
    {
      id: "harriet", name: "Harriet Cole", title: "Chair", hue: 4, addedAt: onDay(-60, 11),
      description: "Chairs the board and backs Fernbrook. Wants a short update before each board meeting.",
      strengths: "Pricing, fundraising, hiring", responsibilities: "Board meetings and investor updates",
      channels: [ch("h-mail", "email", "harriet@colehollow.vc", "The monthly update and board papers"), ch("h-phone", "phone", "+61 491 570 156", "Only if it can't wait a day")],
      notes: "Prefers one email a month to many small ones.", manager: { type: "top" },
    },
    {
      id: "kofi", name: "Kofi Mensah", title: "Product Designer", hue: 192, addedAt: onDay(-55, 9),
      description: "Designs the booking app and the marketing site. Contract, three days a week.",
      strengths: "Interface design, illustration, help-centre screenshots", responsibilities: "App design and the marketing site",
      channels: [ch("k-slack", "slack", "@kofi", "Quick questions, screenshots, design reviews"), ch("k-mail", "email", "kofi@mensah.studio", "Anything with a deadline more than a week out")],
      notes: "Works Tuesday to Thursday.", manager: { type: "you" },
    },
    {
      id: "lena", name: "Lena Fischbach", title: "Accountant", hue: 104, addedAt: onDay(-48, 14),
      description: "Does Fernbrook's tax and year-end accounts, at a small outside firm.",
      strengths: "Tax codes, payroll, year-end", responsibilities: "Quarterly tax returns and the year-end accounts",
      channels: [ch("l-teams", "teams", "lena.fischbach@fischbach-partners.com.au", "Quick questions in business hours"), ch("l-mail", "email", "lena.fischbach@fischbach-partners.com.au", "Documents and anything formal")],
      notes: "", manager: { type: "you" },
    },
  ];

  // ---- employees
  w.employees = [
    employee("juniper", "Juniper Hale", "Chief of Staff", { project: "Operations",
      description: "Keeps the week on track: plans, follow-ups and the Monday report.",
      objective: "Make sure nothing important slips: every open loop has an owner, a date and a next step.",
      skills: { builtins: true, keys: ["user:meeting-notes", "user:brand-voice"] }, hue: 212,
      allowRules: ["Read(~/Fernbrook/**)", "Bash(git log:*)"], workspaces: ["~/Fernbrook/ops"], hiredAt: onDay(-58, 10),
    }),
    employee("otto", "Otto Lindqvist", "Cloud Engineer", { project: "Booking app",
      description: "Runs the servers, the database and the deploys.",
      objective: "Keep Fernbrook up, fast and cheap to run, and say so before anything expires.",
      managerId: "juniper", skills: { builtins: true, keys: ["user:incident-runbook", "user:sql-reports"] }, hue: 18, effort: "high", clearance: "autonomous",
      allowRules: ["Bash(kubectl get:*)", "Bash(terraform plan:*)", "Read(~/Fernbrook/infra/**)"], workspaces: ["~/Fernbrook/infra"], hiredAt: onDay(-51, 9),
    }),
    employee("rafi", "Rafi Mendel", "QA Engineer", {
      description: "Tests every release and keeps the test suite honest.",
      objective: "Catch booking bugs before a studio does.",
      managerId: "otto", skills: { builtins: true, keys: ["user:release-notes"] }, hue: 160,
      allowRules: ["Bash(npm test:*)", "Bash(npx playwright test:*)"], workspaces: ["~/Fernbrook/web"], hiredAt: onDay(-30, 9),
    }),
    employee("mae", "Mae Okonkwo", "Support Lead", {
      description: "Answers studios, spots patterns in tickets and keeps the help centre current.",
      objective: "Every studio gets a clear answer within a day, and nobody has to ask the same question twice.",
      managerId: "juniper", skills: { builtins: true, keys: ["user:brand-voice", "synced:spreadsheets"] }, hue: 335, browser: true,
      allowRules: ["Edit(~/Fernbrook/help-centre/**)"], workspaces: ["~/Fernbrook/help-centre"], hiredAt: onDay(-45, 9),
    }),
    employee("theo", "Theo Marchetti", "Growth Marketer", { project: "Growth",
      description: "Writes the newsletter, runs the blog and watches trial signups.",
      objective: "Grow trial signups from studios without discounting.",
      skills: { builtins: true, keys: ["user:brand-voice", "plugin:chart-kit"] }, hue: 46,
      workspaces: ["~/Fernbrook/marketing"], hiredAt: onDay(-38, 9),
    }),
    employee("ines", "Ines Duarte", "Bookkeeper", { project: "Finance",
      description: "Reconciles payouts, chases receipts and keeps the books ready for Lena.",
      objective: "Close every month within five working days, with nothing for Lena to chase.",
      managerId: "juniper", skills: { builtins: true, keys: ["synced:spreadsheets"] }, hue: 282, effort: "medium",
      workspaces: ["~/Fernbrook/finance"], hiredAt: onDay(-21, 9),
    }),
  ];

  // ---- schedules
  const S = {
    monday: schedule("j-monday", "juniper", "Monday report", "0 8 * * 1", "Write the Monday report: one status line, then what moved, what's stuck and what needs Maren.", nextDow(1, 8)),
    certs: schedule("o-certs", "otto", "Certificate and uptime check", "0 7 * * *", "Check every certificate and domain expiry date, and the last 24 hours of uptime.", nextAt(7), { quiet: true, condition: "./expiring-soon.sh", conditionLog: { lastAt: lastAt(7), lastOutcome: "nothing", lastFailure: null, saved: 23, failures: 0 } }),
    backups: schedule("o-backups", "otto", "Nightly backup check", "30 2 * * *", "Restore last night's database backup on the test server and check it.", nextAt(2, 30), { quiet: true, condition: "./newer-backup.sh", conditionLog: { lastAt: lastAt(2, 30), lastOutcome: "failed", lastFailure: "it stopped with exit code 3", saved: 9, failures: 1 } }),
    regress: schedule("r-regress", "rafi", "Nightly regression sweep", "0 1 * * *", "Run the full test suite against staging and sort failures into real and flaky.", nextAt(1), { quiet: true, condition: "./new-release.sh" }),
    triage: schedule("m-triage", "mae", "Morning ticket triage", "0 9 * * 1-5", "Read the overnight tickets, answer what you can and pass bugs to Rafi.", nextAt(9), { activeHours: true, setByManager: true }),
    summary: schedule("m-summary", "mae", "Weekly support summary", "0 15 * * 5", "Summarise the week's tickets: volume, first-reply time, and what studios kept asking.", nextDow(5, 15)),
    news: schedule("t-news", "theo", "Newsletter draft", "0 10 * * 2", "Draft this month's newsletter and the two questions Maren needs to answer about it.", nextDow(2, 10)),
    ideas: schedule("t-ideas", "theo", "Blog ideas", "0 11 1 * *", "Five blog ideas from last month's tickets and searches.", null, { enabled: false }),
    recon: schedule("i-recon", "ines", "Reconcile payouts", "0 6 * * *", "Match yesterday's card payouts against the bank export and flag anything that doesn't match.", nextAt(6)),
    close: schedule("i-close", "ines", "Month-end close", "0 9 2 * *", "Close last month: reconcile, chase missing receipts, and send Lena the pack.", onDay(27, 9)),
    booking: schedule("j-booking", "juniper", "Check each studio's booking page loads and the deposit link still takes payment", "30 7 * * *", "Open each studio's booking page, book a test class and pay the deposit, then refund it.", nextAt(7, 30), { quiet: true, condition: "./studio-changes.sh" }),
    invoices: schedule("j-invoices", "juniper", "Supplier invoice check", "0 11 * * 5", "Check this week's supplier invoices against the orders and pass them to Ines.", nextDow(5, 11)),
  };
  // Each routine's record since it began: longer than the runs kept here, so the Work tab's sentences read as an office
  // a few months in. Juniper added the supplier invoice check this morning.
  w.routineSince = {
    "j-monday": { runs: 9, reachedYou: 8, costUsd: 6.8 },
    "j-booking": { runs: 22, reachedYou: 2, handedOn: 5, costUsd: 11.4 },
    "j-invoices": { runs: 0, costUsd: 0, createdAt: iso(Math.max(Date.parse(onDay(0, 0, 1)), NOW - 95 * MIN)) },
    "o-certs": { runs: 133, reachedYou: 1, costUsd: 1.37 },
    "o-backups": { runs: 64, reachedYou: 0, handedOn: 2, costUsd: 38.6 },
    "r-regress": { runs: 30, reachedYou: 4, failed: 2, costUsd: 97.4 },
    "m-triage": { runs: 84, reachedYou: 3, handedOn: 19, costUsd: 58.9 },
    "m-summary": { runs: 12, reachedYou: 12, costUsd: 14.6 },
    "t-news": { runs: 14, reachedYou: 14, asked: 14, approvedInARow: 5, costUsd: 33.1 },
    "t-ideas": { runs: 6, reachedYou: 6, costUsd: 5.4 },
    "i-recon": { runs: 47, reachedYou: 2, failed: 1, lastFailed: true, costUsd: 22.1 },
    "i-close": { runs: 3, reachedYou: 3, costUsd: 12.9 },
  };
  w.schedules = [...Object.values(S), ...w.employees.map((e) => review(e.id))];

  // ---- responsibilities: one for Mae and Ines, three for Juniper, five for Theo, Otto's long one; Rafi has none yet
  const board = schedule("j-board", "juniper", "Board update draft", "0 9 1 * *", "Draft the one-page board update for Harriet, numbers first.", onDay(18, 9));
  const costs = schedule("o-costs", "otto", "Server cost check", "30 7 * * 1", "Compare last week's server bill with the week before, and turn off anything idle for a week.", nextDow(1, 7, 30));
  w.schedules.push(board, costs);
  const duties: Record<string, Responsibility[]> = {
    mae: [MAE_SUPPORT],
    juniper: [
      duty("monday-report", "Monday report", "Maren starts each week knowing what moved, what's stuck and what needs her.", -132, {
        measure: "Mondays sent by 8:30 am", skills: ["weekly-report"], routines: ["j-monday"],
        decides: "What goes in, and in what order.", asksFirst: "Anything that goes to Harriet or the board." }),
      duty("open-loops", "Open loops", "Every open loop has an owner, a date and a next step.", -132, {
        measure: "Open loops", skills: ["planning"],
        decides: "When to chase, who to ask, and how to word a reminder.", asksFirst: "Anything sent to every studio, and anything about money." }),
      duty("board-update", "Board update", "Harriet gets a one-page update before each board meeting, numbers first.", -55, {
        skills: ["planning", "price-changes"], routines: ["j-board"],
        decides: "The layout, and which numbers lead.", asksFirst: "Every word, before it goes to Harriet." }),
    ],
    ines: [
      duty("books-ready", "Books ready for Lena", "Every month closes within five working days, with nothing for Lena to chase.", -22, { measure: "Payouts reconciled" }),
      // The longest a measure gets is 100 characters: it must give way to the outcome, never run over it.
      duty("supplier-bills", "Supplier bills", "Every supplier is paid on time, and nobody pays a bill twice.", -9, {
        measure: "Supplier bills matched to a purchase order and paid on their due date, with no late fee this month" }),
    ],
    theo: [
      duty("trial-signups", "Trial signups", "More studios start a free trial each month, without discounts.", -38, {
        measure: "Trial signups", skills: ["pricing-page"], decides: "Which page to test next.", asksFirst: "Any discount, coupon or free month." }),
      duty("newsletter", "Newsletter", "One newsletter a month that studio owners open and click.", -38, {
        measure: "Newsletter opens", skills: ["newsletter"], routines: ["t-news"],
        decides: "The lead story and the subject line.", asksFirst: "The send date, and anything about price." }),
      duty("blog", "Blog", "Two posts a month that bring studios in from search.", -38, { skills: ["newsletter"], routines: ["t-ideas"] }),
      duty("pricing-page", "Pricing page", "The pricing page shows one plan and one price, with no small print.", -26, {
        skills: ["pricing-page"], asksFirst: "Any change to a price or a plan's name." }),
      duty("social-posts", "Social posts", "Five posts a week on the Fernbrook accounts, in Fernbrook's voice.", -12, {
        measure: "Posts a week", decides: "What to post and when, from the approved list.", asksFirst: "Replies to anyone upset, and anything about a competitor." }),
    ],
    otto: [duty("booking-app-up", "Keep the booking app up, fast and cheap to run at every hour",
      "Studios can book a class at any hour: the app stays up, pages open in under a second, last night's backup restores, and no certificate or domain ever lapses, for less than last quarter's server bill.", -51, {
        measure: "Uptime", skills: ["certificates", "first-checks", "paging"], routines: ["o-certs", "o-backups", "o-costs"],
        decides: "Restart a stuck server, roll back a deploy that breaks booking, renew a certificate or domain on the account we already have, add servers for a busy evening and remove them after, and turn off anything idle for a week. He says what he did, why, and what it cost in the next Monday report, every time.",
        asksFirst: "Anything that adds more than $200 a month, deleting any data or backup, a new hosting company or other vendor, changing who can sign in to the servers, downtime a studio would notice, and any change to how card payments run. He asks on a card with the cost, the risk, and what happens if you say no." })],
  };
  for (const e of w.employees) if (duties[e.id]) e.responsibilities = duties[e.id];

  const runs: Run[] = [];
  const add = (r: Run, events: RunEvent[] = []) => {
    runs.push(r);
    w.events[r.id] = events.length || r.state === "queued" ? events : [init(9), ...(r.summary ? [said(r.summary)] : []), done(r)];
    return r;
  };

  // ---- Juniper: the March price change, a conversation with a turn streaming now
  const planAnswer = [
    "Here's the plan. One rule I've written down for next time: studios always get 30 days' notice, so the email goes out by **30 January**.",
    "",
    "**Who needs to hear**",
    "",
    "| Who | What | State | When | Studios |",
    "|---|---|---|---|--:|",
    "| Studio customers | An email with the new price, the date, and a plain line that annual plans keep the old price | Drafting | 30 Jan | 212 |",
    "| Harriet | One line in the January board update | Ready | 24 Jan | |",
    "| Mae | Help-centre changes and a reply template | To do | 27 Jan | 3 |",
    "",
    "**What changes in the app**",
    "",
    "- The new price in billing, with annual plans kept at the old price until renewal",
    "- The pricing page and the upgrade screen",
    "",
    "**What could go wrong**",
    "",
    "1. Annual customers read it as a rise for them. The email should say plainly that it isn't.",
    "2. Three help articles quote $29. Mae can update them the same day.",
    "",
    "Shall I draft the email and check the billing side with Otto?",
  ].join("\n");
  const plan = add(mk("plan-1", "juniper", { type: "task", label: "March price change plan", from: null, context: "" },
    "We're moving the Studio plan from $29 to $34 a month on 1 March. Can you plan it? Who needs to hear, what changes in the app, and what could go wrong. Studios always get 30 days' notice of a price change.",
    { end: ago(31), mins: 4, title: "March price change plan", summary: planAnswer, skillChanges: [{ skill: "price-changes", file: "SKILL.md", change: "added" }] }));
  w.events[plan.id] = [
    init(11), said("I'll check the last price change and who it touched, then plan this one."),
    ...tool("p1", "Skill", "planning", "Loaded"),
    ...tool("p2", "Read", "notes/pricing-history.md", "48 lines"),
    ...tool("p3", "Grep", "\"$29\" in help-centre/", "3 files"),
    ...tool("p4", "mcp__omega__people", "who owns billing and the help centre", "Otto, Mae"),
    ...tool("p5", "Write", "skills/price-changes/SKILL.md", "Created"),
    { type: "skillChanged", skill: "price-changes", file: "SKILL.md", change: "added" },
    said(planAnswer), done(plan),
  ];
  const planLive = add(mk("plan-2", "juniper", { type: "reply", toRunId: "plan-1", label: "March price change plan", task: true, card: false },
    "Yes, go ahead. Draft the email and check the billing side with Otto.", { state: "running", end: ago(3) }));
  w.events[planLive.id] = [
    init(11), said("On it. I'll ask Otto about the billing side while I draft the email."),
    ...tool("q1", "mcp__omega__delegate", "Otto: which price IDs change on 1 March, and does anything hard-code $29?", "Delegated to Otto"),
    { type: "delegated", childRunId: "billing-1", employeeId: "otto", task: "Check which price IDs change on 1 March and whether anything in the app hard-codes $29. Report back by the end of the day." },
    { type: "toolCall", id: "q2", tool: "Agent", brief: "Find every help-centre article that quotes the Studio price" },
    { type: "taskStarted", taskId: "task-help", toolUseId: "q2", name: "Find help-centre articles that quote $29" },
    { type: "toolResult", id: "q2", ok: true, brief: "Launched" },
    { type: "taskProgress", taskId: "task-help", activity: "Reading billing/annual-plans.md", lastTool: "Read", toolUses: 7, tokens: 18_400, durationMs: 64_000 },
    ...tool("q3", "Read", "templates/customer-email.md", "62 lines"),
    ...tool("q4", "mcp__omega__show", "Rollout timeline", "Shown"),
    { type: "visual", id: "timeline", title: "Rollout timeline" },
  ];
  const billing = add(mk("billing-1", "otto", { type: "delegated", parentRunId: "plan-2" },
    "Check which price IDs change on 1 March and whether anything in the app hard-codes $29. Report back by the end of the day.", { state: "running", end: ago(2) }));
  w.events[billing.id] = [
    init(8), said("Starting with the billing module and the pricing page."),
    ...tool("b1", "Bash", "grep -rn \"29\" web/src/billing", "4 matches"),
    ...tool("b2", "Read", "web/src/billing/prices.ts", "91 lines"),
    { type: "toolCall", id: "b3", tool: "Bash", brief: "terraform plan -target=module.billing" },
  ];

  // ---- Otto: queued, a card from a quiet routine, a conversation he answered, quiet nights
  add(mk("certs-now", "otto", sched(S.certs, lastAt(7)), S.certs.instruction, { state: "queued", end: ago(6) }));
  const pgSummary = "Backups ran and restored cleanly on the test server (3.1 GB, 4 minutes).\n\nOne thing for you: staging still runs Postgres 14, which stops getting security fixes next week. Production is already on 16.";
  add(mk("pg-1", "otto", sched(S.backups, lastAt(2, 30)), S.backups.instruction, {
    end: lastAt(2, 41), mins: 11, summary: pgSummary,
    cards: [card("Upgrade the staging database to Postgres 16 this weekend?", {
      type: "choices", choices: ["Upgrade Saturday night", "Wait until after the price change"], recommended: 0,
      details: ["Staging is down about 20 minutes while nobody books. Production isn't touched.", "Staging runs a week without security fixes."],
    }, {
      why: "Postgres 14 stops getting security fixes next week. Staging would be down for about 20 minutes.", key: "ask:staging-db:upgrade",
      link: "https://code.fernbrook.app/fernbrook/infra/pulls/88",
      brief: [
        { label: "The problem", text: "Staging still runs Postgres 14, which stops getting security fixes next week. Production is already on 16.", shows: null },
        { label: "The fix", text: "Upgrade staging to 16 on Saturday night, when nobody books classes. The change is ready to merge.", shows: "link" },
        { label: "If you go ahead", text: "Staging is down for about 20 minutes. Production and bookings aren't touched.", shows: null },
        { label: "Checked", text: "- Last night's backup restored cleanly on the test server (3.1 GB, 4 minutes)\n- The upgrade ran on that restored copy with no errors", shows: null },
      ],
    })],
  }), [init(8), ...tool("g1", "Bash", "pg_restore --list nightly.dump", "Restored to test-db"), ...tool("g2", "Bash", "psql -c 'select version()'", "PostgreSQL 14.13"), said(pgSummary)]);
  const slowAnswer = "One slow query made the booking page drag on Tuesday evening. It's fixed: the page opens in 310 ms again, down from 2.3 s.\n\n- The class list counted every past booking, with no index to help.\n- I added the index and limited the count to the last 90 days.\n- Three studios noticed. Mae has answered all three.\n\nThe timings and what's still open: `~/Fernbrook/ops/slow-booking-tuesday.md`";
  w.textFiles[`${HOME}/Fernbrook/ops/slow-booking-tuesday.md`] = [
    "# Slow booking page, Tuesday 3 November",
    "Between 6 and 7 pm the booking page took **2.3 s** to open, against 310 ms on a normal evening. The cause was one query, and it is fixed.",
    "## What happened",
    "Tuesday evening is when studios open next week's classes, so it is the busiest hour of the week. The page that lists a studio's classes also counted every past booking for each class, and that count had no index to use.",
    "## What I timed",
    "| Query | Before | After |\n|---|---:|---:|\n| Bookings per class, all time | 1.9 s | 40 ms |\n| Classes for the week | 120 ms | 118 ms |\n| Waitlist places | 85 ms | 84 ms |\n| Whole page, median | 2.3 s | 310 ms |",
    "## What I changed",
    "1. Added an index on `bookings.starts_at`. It took 4 seconds to build and locked nothing.\n2. Limited the count to the last 90 days, which is all the page shows.\n3. Put the slow-query alert back at 500 ms. It had been raised to 5 s in August and never lowered.",
    "## Who noticed",
    "Three studios wrote to Mae between 6:10 and 6:40 pm. She has answered all three.",
    "## Still open",
    "- The same count runs on the monthly report. It is slow too, but nobody waits on it.\n- I look at Tuesday evening again next week, when the same rush comes round.",
  ].join("\n\n");
  const slow = add(mk("slow-1", "otto", { type: "task", label: "Why was the site slow on Tuesday?", from: null, context: "" },
    "The booking page felt slow on Tuesday evening. What happened?", { end: ago(118), mins: 9, title: "Slow booking page on Tuesday evening, between six and seven, while studios opened next week's classes", summary: slowAnswer }));
  w.events[slow.id] = [init(8), said("Looking at Tuesday evening's traces."), ...tool("s1", "Bash", "kubectl logs deploy/web --since=48h | grep slow", "212 slow requests"), ...tool("s2", "Bash", "psql -f explain-bookings.sql", "Seq scan on bookings"), ...tool("s3", "Edit", "infra/migrations/0142_bookings_starts_at.sql", "Added"), said(slowAnswer), done(slow)];
  // Juniper's booking page check, most mornings this week: quiet, each one fine.
  for (let d = 0; d <= 6; d++) {
    if (Date.parse(onDay(-d, 7, 34)) < NOW) add(mk(`booking-${d}`, "juniper", sched(S.booking, onDay(-d, 7, 30)), S.booking.instruction, { end: onDay(-d, 7, 34), mins: 4, costUsd: 0.3, summary: "Every studio's booking page loads and each deposit went through and was refunded." }));
  }
  for (let d = 1; d <= 4; d++) {
    add(mk(`backups-${d}`, "otto", sched(S.backups, onDay(-d, 2, 30)), S.backups.instruction, { end: onDay(-d, 2, 39), mins: 9, summary: "Backups restored cleanly. Nothing to report." }));
  }
  add(mk("certs-1", "otto", sched(S.certs, onDay(-1, 7)), S.certs.instruction, { end: onDay(-1, 7, 3), mins: 3, summary: "All 6 certificates are valid for 30 days or more. Uptime 100% over the last 24 hours." }));
  add(mk("deploy-1", "otto", { type: "manual" }, "Check staging after this morning's deploy.", {
    state: "failed", end: ago(96), mins: 1, error: "Network error: couldn't reach staging.fernbrook.app (timed out after 30s)",
  }));
  add(mk("organize-1", "otto", { type: "organize", imported: [{ id: "user:incident-runbook", name: "incident-runbook" }, { id: "user:sql-reports", name: "sql-reports" }], settled: false },
    "Organize the skills Maren imported for you.", { end: onDay(-4, 11, 20), mins: 6, summary: "Split incident-runbook into first-checks and paging, and kept sql-reports as it was.",
    skillChanges: [{ skill: "first-checks", file: "SKILL.md", change: "added" }, { skill: "paging", file: "SKILL.md", change: "added" }] }));

  // ---- Rafi: waiting to start, a list to tick, a failure like Otto's, an answer for Mae
  add(mk("widget-2", "rafi", { type: "manual" }, "Check the booking widget on the new Safari release.\nScreenshots of anything that looks off.", { state: "queued", end: ago(9) }));
  const flakySummary = "412 tests, 405 passed. The other 7 are flaky: they pass on a second try.\n\nThe booking flow itself is fine. The whole run is in `~/Fernbrook/qa/regression-run.txt`, and screenshots of the 7 in `~/Fernbrook/qa/flaky/`.";
  w.textFiles[`${HOME}/Fernbrook/qa/regression-run.txt`] = [
    "Regression run, Thursday 5 November, 1:00 am",
    "412 tests in 38 min 12 s: 405 passed, 7 passed on a second try.",
    "",
    "Flaky (passed on retry)",
    "booking/waitlist-promotes-next-in-line: 2 tries, 1.8 s",
    "calendar/drag-across-midnight: 2 tries, 0.9 s",
    "checkout/apple-pay-sheet-closes: 3 tries, 2.4 s",
    "classes/copy-week-keeps-instructors: 2 tries, 1.1 s",
    "members/merge-duplicate-emails: 2 tries, 0.7 s",
    "reminders/sms-24h-before: 2 tries, 3.2 s",
    "studio/switch-keeps-filters: 2 tries, 1.3 s",
    "",
    "Slowest",
    "checkout/full-flow-with-pass: 41.2 s",
    "booking/waitlist-full-week: 33.9 s",
  ].join("\n");
  add(mk("flaky-1", "rafi", sched(S.regress, lastAt(1)), S.regress.instruction, {
    end: lastAt(1, 38), mins: 38, summary: flakySummary,
    cards: [card("Quarantine these flaky tests until I fix them?", {
      type: "items", verb: "Quarantine", items: [
        { id: "t1", text: "booking/waitlist-promotes-next-in-line", about: "Fails when two people cancel within a second", when: null, recommended: true, file: null },
        { id: "t2", text: "calendar/drag-across-midnight", about: "A time-zone edge case on the test machines", when: null, recommended: true, file: null },
        { id: "t3", text: "payments/partial-refund", about: "Waits on a slow test card service", when: null, recommended: false, file: null },
        { id: "t4", text: "reminders/sms-24h-before", about: "Clock drift on the test machines", when: null, recommended: true, file: null },
      ],
    }, { why: "They fail about one run in five and hide real failures.", link: "https://ci.fernbrook.app/runs/2291" })],
  }));
  const posts = `${HOME}/Fernbrook/social/next-week`;
  const waitlistPost = "Your 6 am class filled up? Join the waitlist and we'll text you the moment a spot opens.";
  w.textFiles[`${posts}/waitlists.txt`] = waitlistPost;
  w.textFiles[`${posts}/story.md`] = "# Studio story: Harbour Yoga\n\nHarbour Yoga runs 40 classes a week with two people on the desk.\n\n- Waitlists filled 31 spots in October\n- No-shows fell by a third after reminders moved to the day before\n\nPhoto: the front desk at 6 am, from their shared folder.";
  add(mk("posts-1", "theo", { type: "manual" }, "Draft next week's posts for the Fernbrook accounts.", {
    end: ago(25), mins: 17, summary: "Five posts for next week, one a day.",
    cards: [
      card("Schedule next week's posts?", {
        type: "items", verb: "Schedule", items: [
          { id: "Waitlists", when: "Mon 9:00 am", text: waitlistPost, about: "Join the waitlist and get a text when a spot opens", recommended: true, file: `${posts}/waitlists.txt` },
          { id: "Moving a class", when: "Tue 12:30 pm", text: "Move a class and only the people booked hear about it. Nobody else gets an email.", about: "Only the people booked hear about it", recommended: true, file: null },
          { id: "Studio story", when: "Wed 9:00 am", text: "Harbour Yoga runs 40 classes a week with two people on the desk. Here's how waitlists filled 31 spots for them in October.", about: "How one studio filled 31 spots with waitlists", recommended: true, file: `${posts}/story.md` },
          { id: "Reminders", when: "Thu 5:00 pm", text: "Reminders now go out a day before class. Fewer no-shows, no extra work.", about: "Reminders a day before, fewer no-shows", recommended: true, file: null },
          { id: "Pricing FAQ", when: "Fri 10:00 am", text: "Can I pay yearly? Yes. Ask us and we'll set it up.", about: "Yes, you can pay yearly", recommended: false, file: null },
        ],
      }, { key: "ask:posts:next-week", why: "One a day keeps the accounts growing. Pricing waits until the price change is out." }),
      card("Send the studio photo for Wednesday's post", { type: "task", after: "Studio story", url: "https://drive.example.com/fernbrook/social", steps: "Drop the front-desk photo into the social folder." }),
    ],
  }));
  add(mk("widget-1", "rafi", { type: "manual" }, "Check the booking widget on staging.", {
    state: "failed", end: ago(82), mins: 1, error: "Network error: couldn't reach staging.fernbrook.app (timed out after 30s)",
  }));
  const askAnswer = "Reproduced it: two bookings 300 ms apart both pass the capacity check, so the last spot goes twice. The fix is a row lock in `book_slot()`. I've written it up for Otto.";
  add(mk("ask-1", "rafi", { type: "asked", parentRunId: "triage-1", askedBy: "mae", task: false },
    "Can you reproduce the double booking from ticket #4127? A studio says two people got the last spot in the 6 pm class.", { end: ago(64), mins: 14, summary: askAnswer }));

  // ---- Mae: a question, news, a proposal for the company page, a conversation done
  const triageSummary = "14 new tickets overnight. 11 answered, 2 passed to Rafi as bugs, 1 needs you.\n\n- Most asked: how to move a class without emailing everyone (4)\n- Two studios asked about paying yearly";
  add(mk("triage-1", "mae", sched(S.triage, lastAt(9)), S.triage.instruction, {
    end: ago(150), mins: 22, summary: triageSummary,
    cards: [card("Can Riverbend Pilates pay for a year by bank transfer?", { type: "question" }, { why: "They want one invoice for the year. We've only ever taken cards.", key: "ask:annual-bank-transfer" })],
  }), [
    init(10), ...tool("m1", "mcp__helpdesk__list_tickets", "status:new since yesterday", "14 tickets"),
    ...tool("m2", "mcp__omega__ask_colleague", "Rafi: reproduce the double booking from #4127", "Asked Rafi"),
    { type: "asked", childRunId: "ask-1", employeeId: "rafi", question: "Can you reproduce the double booking from ticket #4127?", task: false },
    ...tool("m3", "mcp__omega__request", "Kofi: new booking-widget screenshot", "Sent on Slack"),
    { type: "requested", requestId: "req-kofi", personId: "kofi", kind: "question", message: "Could you send the new booking-widget screenshot for the help centre? The article still shows the old button." },
    said(triageSummary),
  ]);
  add(mk("summary-1", "mae", sched(S.summary, lastDow(5, 15)), S.summary.instruction, {
    end: lastDow(5, 15, 14), mins: 14, summary: "61 tickets this week, 9 fewer than last week. Median first reply 2h 10m.\n\nDouble-booking tickets: 4, down from 9.",
    cards: [card("Double-booking tickets are down by half since the waitlist fix.", { type: "news" })],
  }));
  const refundRoot = add(mk("refund-1", "mae", { type: "task", label: "Refund policy wording", from: null, context: "" },
    "Can you rewrite the refund policy on the help centre? It's long and reads like a contract.", { end: onDay(-1, 15, 12), mins: 7, title: "Refund policy wording",
    summary: "Here's a shorter version. Two paragraphs instead of seven, and it says what happens before the fine print:\n\n> If a class is cancelled, you get your credit back straight away. For anything else, reply to your booking email within 14 days and we'll sort it out.\n\nIt's live as a draft on the help centre. Want me to publish it?" }));
  w.events[refundRoot.id] = [init(9), ...tool("f1", "Read", "help-centre/policies/refunds.md", "71 lines"), ...tool("f2", "Write", "help-centre/drafts/refunds.md", "Saved"), said(refundRoot.summary ?? ""), done(refundRoot)];
  // Ends as a turn often does: a line that it is updating its skill, the skill edit, then the answer.
  const refundAnswer = "Published. I've written the $50 rule into my refunds skill.\n\nOne question, since it affects everyone who talks to studios:";
  add(mk("refund-2", "mae", { type: "reply", toRunId: "refund-1", label: "Refund policy wording", task: true, card: false },
    "Publish it. And you can approve refunds under $50 yourself from now on.", { end: ago(40), mins: 3,
    summary: refundAnswer,
    skillChanges: [{ skill: "refunds", file: "SKILL.md", change: "modified" }],
    cards: [card("Add this to the company page so everyone follows it?", { type: "choices", choices: ["Add it", "Keep it to support"], recommended: 0, details: [] }, {
      key: "ask:refund-rule", proposal: { type: "companyLine", section: "How things work here", line: "- Refunds under $50 are approved without asking. Anything bigger goes to Maren.", replaces: [] },
    })],
  }), [
    init(9), ...tool("f3", "Bash", "help-centre publish drafts/refunds.md", "Published"),
    said("It's live. Adding the $50 rule to my refunds skill, then I'll reply."),
    ...tool("f4", "Read", "skills/refunds/SKILL.md", "38 lines"), ...tool("f5", "Edit", "skills/refunds/SKILL.md", "1 rule added"),
    { type: "skillChanged", skill: "refunds", file: "SKILL.md", change: "modified" }, said(refundAnswer),
  ]);
  // A line that rewrites the one it changes: the card shows the old line out and the new one in.
  const priceAnswer = "Done, the help centre says $34 from 1 March. The company page still says the price is moving, so:";
  add(mk("price-line-1", "mae", { type: "manual" }, "The Studio price change is confirmed for 1 March. Update the help centre's pricing article.", {
    end: ago(32), mins: 4, title: "Studio price in the help centre", summary: priceAnswer,
    cards: [card("Update the company page?", { type: "choices", choices: ["Update it"], recommended: 0, details: [] }, {
      why: "Everyone quotes the price from the page, and it still reads as a change on the way.", key: "company:what-we-sell:studio-price",
      proposal: { type: "companyLine", section: "What we sell", line: "Fernbrook Studio, $34 a month per studio from 1 March, $29 until then", replaces: ["Fernbrook Studio, $29 a month per studio (moving to $34 on 1 March)"] },
    })],
  }));
  const welcome = add(mk("welcome-1", "mae", { type: "task", label: "Welcome email for new studios", from: null, context: "" },
    "Write a welcome email for studios that just signed up. Short, and it should get them to add their first class.", { end: onDay(-2, 11, 5), mins: 5, title: "Welcome email for new studios",
    summary: "Done. Three short paragraphs and one button, **Add your first class**. It's in the onboarding sequence from today.", archivedAt: onDay(-2, 11, 30) }));
  add(mk("welcome-2", "mae", { type: "reply", toRunId: welcome.id, label: "Welcome email for new studios", task: true, card: false }, "Perfect, thanks.", { end: onDay(-2, 11, 20), mins: 1, summary: "Thanks! I'll watch how many studios add a class in their first day." }));
  add(mk("followup-1", "mae", { type: "followUp", requestId: "req-kofi-old", personId: "kofi" }, "Kofi replied to your request.", {
    end: onDay(-2, 14, 40), mins: 4, summary: "Kofi sent the new screenshots. Updated 3 help articles.", omegaWrote: true,
  }));
  // Finished, but Claude Code cut off two of her helpers: the run says so, and one card offers to finish their work.
  const cutOff = ["Rewrite the waitlist article", "Check the help-centre links"];
  add(mk("loose-1", "mae", { type: "manual" }, "Update the help centre for waitlists: the article, the FAQ and the links to them.", {
    end: ago(18), mins: 11, looseEnds: cutOff,
    summary: "The FAQ answers waitlists now, and the settings page links to it.\n\nClaude Code stopped 2 helpers that had not finished when the run ended: \"Rewrite the waitlist article\", \"Check the help-centre links\".",
    cards: [card("Mae's helpers were cut off. Resume what's left?", { type: "choices", choices: ["Resume what's left"], recommended: 0, details: [] }, {
      why: "Resume has Mae finish only that work, checking first what is already done.", key: "loose-ends:loose-1",
      proposal: { type: "resume", helpers: cutOff },
      brief: [
        { label: "Cut off", text: `Claude Code stopped these before they finished: ${cutOff.map((n) => `"${n}"`).join(", ")}.`, shows: null },
        { label: "Resume", text: "Mae finishes only that work, and checks first what is already done, so nothing is sent, merged or paid twice.", shows: null },
      ],
    })],
  }));

  // ---- Theo: blocked, two newsletter questions, a pair of pricing-page decisions, a chore, a hire proposal
  const mailSummary = "I wrote the campaign and picked the Studio customers segment (212 studios), but I couldn't create the draft: I'm not allowed to use the newsletter tool yet.";
  add(mk("mail-1", "theo", { type: "manual" }, "Set up the March price-change email as a draft campaign so it's ready to schedule.", {
    end: ago(48), mins: 6, summary: mailSummary,
    denials: [{ tool: "mcp__newsletter__create_campaign", brief: "Create the draft campaign \"Your Studio plan from 1 March\"", suggestedRule: "mcp__newsletter__create_campaign" }],
  }), [init(9), ...tool("n1", "Read", "marketing/segments.md", "4 segments"), ...tool("n2", "mcp__newsletter__create_campaign", "Your Studio plan from 1 March", "Blocked: not allowed", false), said(mailSummary)]);
  const draftPath = `${HOME}/Fernbrook/marketing/drafts/november-newsletter.md`;
  w.textFiles[draftPath] = "# The waitlists are here\n\nHi {first name},\n\nWhen a class fills up, people can now join a waitlist. If someone cancels, the next person gets the spot and a text, without you lifting a finger.\n\nStudios that tried it in October filled **31 more spots** on average.\n\n[Turn on waitlists](https://app.fernbrook.app/settings/waitlists)\n\n## Also this month\n\n- Move a class without emailing everyone: Fernbrook tells only the people booked\n- SMS reminders now go out 24 hours before, not 2\n\nThanks for running your studio with us,\nThe Fernbrook team";
  const newsSummary = "The November newsletter is drafted. Two questions before it goes:";
  add(mk("news-1", "theo", sched(S.news, lastDow(2, 10)), S.news.instruction, {
    end: lastDow(2, 10, 26), mins: 26, summary: newsSummary,
    cards: [
      card("Lead with the waitlists or with the price change?", { type: "choices", choices: ["Waitlists first", "Price change first"], recommended: 0, details: [] }, {
        why: "Leading with something new usually gets more clicks; the price change gets its own email in January.", key: "ask:newsletter:lead", file: draftPath,
        images: [`${HOME}/Fernbrook/marketing/hero-waitlist.png`, `${HOME}/Fernbrook/marketing/hero-reminders.png`],
        brief: [
          { label: "The draft", text: "The November newsletter, ready to send. It opens with the waitlists.", shows: "file" },
          { label: "Why waitlists", text: "Something new usually gets more clicks. Studios that tried waitlists in October filled 31 more spots on average.", shows: "images" },
          { label: "The price change", text: "It gets its own email in January, so it needs no more than a line here.", shows: null },
        ],
      }),
      card("Send it Tuesday or Thursday morning?", { type: "choices", choices: ["Tuesday 7 am", "Thursday 7 am"], recommended: 1, details: [] }, {
        why: "Thursday sends got 9% more opens over the last six issues.", key: "ask:newsletter:day",
        brief: [
          { label: "The numbers", text: "Thursday sends got 9% more opens over the last six issues.", shows: null },
          { label: "If Thursday", text: "It goes out at 7 am on Thursday. Nothing else is due to studios that week.", shows: null },
        ],
      }),
    ],
  }), [
    init(10), ...tool("w1", "Read", "marketing/newsletter/october.md", "40 lines"), ...tool("w2", "Write", "marketing/drafts/november-newsletter.md", "Saved"),
    ...tool("w3", "mcp__omega__propose_hire", "Noor Haddad, Content Writer", "Proposed"),
    { type: "proposedHire", proposalId: "prop-noor", name: "Noor Haddad", title: "Content Writer" },
    said(newsSummary),
  ]);
  add(mk("pp-1", "theo", { type: "manual" }, "Rework the pricing page for the new price.", {
    end: ago(185), mins: 12, summary: "The pricing page is ready on staging with the new price. One choice for you.",
    cards: [card("Headline: \"Simple pricing for busy studios\" or \"One plan. Everything included.\"?", { type: "choices", choices: ["Simple pricing for busy studios", "One plan. Everything included."], recommended: 1, details: [] }, { key: "ask:pricing-page:headline" })],
  }));
  add(mk("pp-2", "theo", { type: "manual" }, "Write the pricing FAQ.", {
    end: ago(170), mins: 8, summary: "Eight questions, most of them from Mae's tickets.",
    cards: [card("Keep \"Can I pay yearly?\" now that yearly is by request?", { type: "choices", choices: ["Keep it", "Take it out"], recommended: 0, details: [] }, { key: "ask:pricing-page:faq", why: "Two studios asked this week." })],
  }));
  add(mk("stats-1", "theo", { type: "manual" }, "Pull October's signup numbers for the board update.", {
    end: ago(410), mins: 2, summary: "I need you to sign in first; the analytics session ran out.",
    cards: [card("Sign in to the analytics dashboard so I can pull October's numbers", { type: "chore", subject: "sign-in:analytics.fernbrook.app", url: "https://analytics.fernbrook.app/login" }, { key: "chore:sign-in:analytics.fernbrook.app" })],
  }));
  add(mk("referral-1", "theo", { type: "manual" }, "Ideas to grow signups without discounting.", {
    end: onDay(-9, 11, 10), mins: 9, summary: "Five ideas. The referral one needs your call.",
    cards: [card("Try a free month for studios that bring another studio?", { type: "choices", choices: ["Try it for a month", "Wait until after March"], recommended: 0, details: [] }, { parked: true, timesBack: 1, backAt: onDay(-2, 9) })],
  }));

  // ---- Ines: three failures in a row, a task only you can do, a reply she's waiting on
  const reconError = "Couldn't find yesterday's payouts export in ~/Fernbrook/finance/exports. The bank's nightly export may not have run.";
  const today6 = Date.parse(onDay(0, 6)) <= NOW ? 0 : -1;
  for (let d = 0; d < 3; d++) {
    const r = mk(`recon-${3 - d}`, "ines", sched(S.recon, onDay(today6 - d, 6)), S.recon.instruction, { state: "failed", end: onDay(today6 - d, 6, 1), mins: 1, error: reconError });
    add(r, [init(6), ...tool(`x${d}`, "Bash", "ls ~/Fernbrook/finance/exports", "Empty folder", false), done(r)]);
  }
  add(mk("close-1", "ines", sched(S.close, onDay(-3, 9)), S.close.instruction, {
    end: onDay(-3, 9, 48), mins: 48, summary: "October is closed apart from one thing only you can do. Everything else is in the pack for Lena.",
    cards: [card("Pay Lena's October invoice", {
      type: "task", url: "https://bank.example.com/payments/new", after: null,
      steps: "1. Sign in to the business account\n2. Pay $1,180 to Fischbach & Partners\n3. Use the reference INV-2291 so Lena can match it\n4. Tap I've done it here. It's due on Friday.",
    }, { why: "It's the last thing holding up October's close." })],
  }));
  add(mk("nudge-1", "ines", { type: "nudge", requestId: "req-lena", personId: "lena" }, "Nudge Lena about the annual-plan question.", {
    end: ago(185), mins: 1, summary: "Sent Lena a short reminder on Teams.", omegaWrote: true,
  }));
  add(mk("check-1", "ines", { type: "replyCheck", requestId: "req-lena", personId: "lena" }, "Check whether Lena replied.", {
    end: ago(26), mins: 1, summary: "No reply yet.", omegaWrote: true,
  }));

  // ---- Juniper: a tidy waiting on your OK, a board update put off till tomorrow, last Monday's report
  add(mk("tidy-1", "juniper", { type: "tidy", reason: "auto", signature: ["looseNotes", "repeatedEntries"], plan: null }, "Tidy your skills and notes.", {
    end: ago(205), mins: 5, summary: "Merged two rules about the Monday report that said the same thing, and moved 3 loose notes into skills. Two bigger changes need your OK.",
    proposed: "Split **weekly-report** in two:\n\n- **weekly-report** keeps the format and the status line\n- **board-update** gets the investor version, which has grown rules of its own\n\nAnd retire **old-launch-checklist**, which nothing has used since the spring launch.",
    needsYou: ["Approve Juniper's skill changes?"], skillChanges: [{ skill: "weekly-report", file: "SKILL.md", change: "modified" }],
  }));
  // ---- Juniper: tidying the company page, two lines on the same subject merged into one, shown as the change
  const pagePath = `${HOME}/OmegaStar/employees/juniper/workspace/proposals/company-page.md`;
  w.textFiles[pagePath] = PROPOSED_PAGE;
  add(mk("tidy-page-1", "juniper", { type: "tidy", reason: "auto", signature: ["saidTwice"], plan: null }, "Tidy your skills and notes, and the company page.", {
    end: ago(95), mins: 6, summary: "My skills were already in order. The company page said the draft rule twice, so I've proposed one line for it.",
    cards: [card("Use Juniper's change to the company page?", { type: "choices", choices: ["Use it"], recommended: 0, details: [] }, {
      why: "Two lines about drafts for every studio become one.", key: "company-page:juniper", file: pagePath, proposal: { type: "companyPage" },
    })],
  }));
  // ---- Theo: a tidy whose proposal a reply revised, back for your OK
  add(mk("tidy-2", "theo", { type: "tidy", reason: "auto", signature: ["looseNotes"], plan: null }, "Tidy your skills and notes.", {
    end: ago(150), mins: 4, repliedAt: ago(70), summary: "Moved 4 loose notes into skills and dropped a rule the company page already says. Bigger changes need your OK.",
    proposed: "Merge **launch-posts** into **social-posts**: the launch rules become one section, and the two posting checklists become one.\n\nRetire **ad-copy-2023**, which nothing has used since the summer.",
    needsYou: ["Proposes bigger changes that need your OK."],
  }));
  add(mk("tidy-3", "theo", { type: "reply", toRunId: "tidy-2", label: "Tidy", task: false, card: false },
    "Leave the newsletter skill whole. The questions for Maren only make sense next to the draft.", { end: ago(66), mins: 2,
    summary: "Fair point. I've taken the newsletter split out, so the plan is now the merge and the retirement. Nothing has changed yet.",
    needsYou: ["Revised the changes it proposes. They wait for your OK."],
  }));
  add(mk("board-1", "juniper", { type: "manual" }, "Draft the January board update.", {
    end: onDay(-1, 16, 20), mins: 14, summary: "The board update is drafted: one page, numbers first.",
    cards: [card("Put the churn numbers in the update, or keep them for the meeting?", { type: "choices", choices: ["Put them in", "Keep them for the meeting"], recommended: 1, details: [] }, { why: "Churn rose in October for a reason we've fixed; it reads better with the story." })],
  }));
  add(mk("monday-1", "juniper", sched(S.monday, lastDow(1, 8)), S.monday.instruction, {
    end: lastDow(1, 8, 9), mins: 9,
    summary: "**On track.** One open item: the staging database upgrade (Otto).\n\n- Moved: waitlists shipped to every studio; 9 fewer support tickets than the week before\n- Stuck: the bank's payouts export (Ines is on it)\n- Needs Maren: nothing this week",
  }));
  add(mk("hired-ines", "juniper", { type: "hireDecided", proposalId: "prop-ines", approved: true }, "Maren approved your proposal to hire Ines Duarte.", {
    end: onDay(-21, 9, 30), mins: 2, omegaWrote: true, summary: "Introduced myself to Ines and handed over the receipts backlog.",
  }));

  // ---- weekly reviews: everyone's last Friday, one row in the Archive
  const scores: [string, Score, string][] = [
    ["juniper", {
      metric: "Open loops", value: "4", change: "-3", note: "Three closed: the waitlist launch, the DNS move, the bank form.",
      worked: "The waitlist launch, the DNS move and the bank form all closed this week. Each had one owner and a date from the start, and I checked in with each owner on Tuesday and Thursday mornings.",
      didntWork: "The staging database upgrade sat five days waiting on your yes, and I only raised it again on Thursday. Rafi's flaky tests are still open with no date because they wait on that upgrade.",
      nextChange: "Put any card that has waited more than two days into the Monday report, with what it holds up, so a slow yes shows up early in the week instead of at the end when it's already late.",
      stop: "Stop chasing Rafi's flaky tests as their own loop. They wait on the staging upgrade, so I'll track them as one loop with it and you'll get one card about it a week instead of two.",
      lastChange: "Give every open loop a date by Wednesday, and say in the Monday report which ones slipped.",
    }, "A good week. The waitlist launch closed out, and every open loop has a date."],
    ["otto", { metric: "Uptime", value: "99.98%", change: "+0.02", note: "Eight minutes down during the DNS move.", nextChange: "Keep things as they are." }, "Quiet week apart from the DNS move, which went to plan."],
    ["rafi", {
      metric: "Flaky tests", value: "7", change: "-2", note: "Fixed two; seven to go.",
      worked: "Running each flaky test fifty times overnight found the two timing bugs.", didntWork: "The other seven only fail on the shared staging database.",
      nextChange: "Quarantine the worst three so they stop hiding real failures.", lastChange: "Run every flaky test fifty times overnight to find the real cause.",
    }, "Fixed two flaky tests; the suite is more honest than it was."],
    ["mae", {
      metric: "Answered within a day", value: "92%", change: "+6", note: "The new FAQ answers the most common question.",
      worked: "The FAQ on moving a class took a third of the week's tickets off the queue.", didntWork: "Weekend tickets still wait until Monday.",
      nextChange: "Answer weekend tickets on Saturday at noon.", lastChange: "Write the FAQ on moving a class.",
    }, "Fewer tickets and faster replies."],
    ["theo", {
      metric: "Trial signups", value: "214", change: "+31", note: "The waitlist post did most of it.",
      worked: "The waitlist post brought in 90 signups on its own.", didntWork: "The pricing page test ended even, so it told us nothing.",
      nextChange: "Send the waitlist post to the newsletter list on Tuesday.", lastChange: "Post the waitlist launch on the blog on Monday.",
    }, "Best week for signups since launch."],
    ["ines", {
      metric: "Payouts reconciled", value: "3 of 5", change: "-2", note: "The bank export stopped on Wednesday.",
      worked: "Monday and Tuesday matched in full.", didntWork: "The bank export stopped on Wednesday, so Wednesday and Thursday couldn't be matched.",
      nextChange: "Ask the bank to turn the export back on, then match the two missing days.", stop: "Turn off the daily Reconcile payouts until the bank export is back.",
      lastChange: "Match refunds as well as payouts.",
    }, "Two days I couldn't reconcile; the bank export is missing."],
  ];
  for (const [emp, score, summary] of scores) {
    const s = w.schedules.find((x) => x.employeeId === emp && x.review)!;
    add(mk(`review-${emp}`, emp, sched(s, lastDow(5, 16)), s.instruction, { end: lastDow(5, 16, 7 + emp.length), mins: 7, score, summary }));
  }

  w.runs = runs.sort((a, b) => b.createdAt.localeCompare(a.createdAt));

  // ---- where each thread is
  w.open = ["plan-1", "slow-1", "refund-1", "loose-1", "pg-1", "posts-1", "flaky-1", "triage-1", "summary-1", "mail-1", "news-1", "pp-1", "pp-2", "stats-1", "recon-3", "close-1", "tidy-1", "tidy-2", "board-1", "deploy-1", "widget-1"];
  w.inbox = ["pg-1", "posts-1", "loose-1", "flaky-1", "triage-1", "summary-1", "mail-1", "news-1", "pp-1", "pp-2", "stats-1", "recon-3", "close-1", "tidy-1", "tidy-2", "board-1", "deploy-1", "widget-1"];
  w.related = { "recon-3": ["recon-2", "recon-1"], "review-juniper": ["review-otto", "review-rafi", "review-mae", "review-theo", "review-ines"] };
  w.archive = ["monday-1", "review-juniper", "certs-1", "welcome-1", "followup-1", "hired-ines"];

  // ---- people and requests
  const watching = (o: Partial<Watch> = {}): Watch => ({
    phase: { type: "watching" }, resumedAt: null, lastCheckedAt: ago(20), failures: 0, lastError: null, seen: null, heard: null, nudgedAt: null,
    plan: { nextCheckAt: ahead(40), nudgeAt: onDay(2, 10), giveUpAt: onDay(5, 17) }, ...o,
  });
  w.requests = [
    {
      id: "req-kofi", personId: "kofi", employeeId: "mae", runId: "triage-1", kind: "question", channelId: "k-slack", state: "open", response: null,
      message: "Could you send the new booking-widget screenshot for the help centre? The article still shows the old button.",
      dueAt: onDay(1, 17), createdAt: ago(146), resolvedAt: null,
      delivery: { locator: { type: "other", text: "#design, thread with Kofi" }, senderId: null, sentAt: ago(146), via: "team-chat MCP", source: "employee", watch: watching() },
    },
    {
      id: "req-lena", personId: "lena", employeeId: "ines", runId: "close-1", kind: "question", channelId: "l-teams", state: "open", response: null,
      message: "Should payments for the new annual plan go to income received in advance, or straight to sales?",
      dueAt: onDay(1, 12), createdAt: onDay(-2, 10, 15), resolvedAt: null,
      delivery: {
        locator: { type: "teamsChat", chatId: "19:fernbrook-lena", messageId: "1730700000000", server: "ms365" }, senderId: null, sentAt: onDay(-2, 10, 15), via: "ms365 MCP", source: "employee",
        watch: watching({ nudgedAt: ago(185), lastCheckedAt: ago(26), plan: { nextCheckAt: ahead(34), nudgeAt: null, giveUpAt: onDay(3, 17) } }),
      },
    },
    {
      id: "req-kofi-old", personId: "kofi", employeeId: "theo", runId: null, kind: "task", channelId: "k-slack", state: "answered",
      message: "Could you export the new hero image in a wide and a square crop for the newsletter?",
      response: "Uploaded to the shared drive: hero-wide.png and hero-square.png.", dueAt: null, createdAt: onDay(-3, 10), resolvedAt: onDay(-2, 14, 30),
      delivery: { locator: { type: "other", text: "Direct message" }, senderId: null, sentAt: onDay(-3, 10), via: "team-chat MCP", source: "employee", watch: { ...watching(), phase: { type: "stopped", at: onDay(-2, 14, 30) }, plan: null } },
    },
    {
      id: "req-harriet", personId: "harriet", employeeId: "juniper", runId: "plan-1", kind: "info", channelId: "h-mail", state: "done", response: null,
      message: "For your notes: the Studio plan moves to $34 a month on 1 March. Studios hear on 30 January.",
      dueAt: null, createdAt: ago(29), resolvedAt: ago(29),
      delivery: { locator: { type: "other", text: "Email to harriet@colehollow.vc" }, senderId: null, sentAt: ago(29), via: "mail MCP", source: "employee", watch: null },
    },
  ];

  // ---- hire proposals
  const noorDraft = {
    name: "Noor Haddad", title: "Content Writer",
    description: "Writes the blog, help articles and the newsletter's longer pieces.",
    objective: "Publish one useful post a week that studios find through search.",
    managerId: "theo", skills: { builtins: true, keys: ["user:brand-voice"] }, clearance: "supervised" as const, allowRules: [],
    model: null, effort: null, browser: true, autoTidy: true, workspaces: ["~/Fernbrook/marketing/blog"], hue: 24,
  };
  w.proposals = [
    {
      id: "prop-noor", employeeId: "theo", runId: "news-1", draft: noorDraft, missingSkills: ["seo-briefs"], state: "open", note: null, hiredId: null,
      reason: "Most of my runs go on writing help articles and blog posts, so the newsletter and the signup work wait. A writer would take the posts and I'd keep the numbers.",
      extend: {
        employeeId: "mae", pick: "hire", close: false, applied: false,
        why: "Mae takes the help articles. Theo keeps the blog, so it frees only part of his week.",
        hireWhy: "A writer takes the blog, help articles and newsletter pieces, so Theo keeps the numbers.",
        after: {
          id: "resp-articles", name: "Help articles", outcome: "Help articles answer what studio owners ask, so fewer tickets need a reply.",
          measure: "Tickets answered by an article", skills: ["ticket-triage", "help-centre"], routines: [],
          decides: "Writing and updating help articles.", asksFirst: "Anything on the blog or in the newsletter.", since: lastDow(2, 10, 24),
        },
      },
      createdAt: lastDow(2, 10, 24), resolvedAt: null,
    },
    {
      id: "prop-ines", employeeId: "juniper", runId: null, draft: { ...noorDraft, name: "Ines Duarte", title: "Bookkeeper", managerId: "juniper", description: "Reconciles payouts and chases receipts.", objective: "Close every month within five working days." },
      missingSkills: [], state: "approved", note: "Yes, and give her the receipts backlog first.", hiredId: "ines",
      reason: "Receipts and reconciliations take a day of my week.", createdAt: onDay(-22, 15), resolvedAt: onDay(-21, 9),
    },
  ];

  // ---- how each is doing
  const R = (id: string) => w.runs.find((r) => r.id === id)!;
  // As Rust's status: the weekly number as recorded, and joined as the strip reads it.
  const scored = (metric: string, value: string, change: string) =>
    ({ number: `${metric} ${value} (${change})`, score: { metric, value, change, note: "" } });
  w.status = {
    juniper: { ...scored("Open loops", "4", "-3"), lastReport: { text: "On track. One open item: the staging database upgrade.", at: R("monday-1").endedAt! }, next: { text: "Weekly review", at: nextDow(5, 16) } },
    otto: { ...scored("Uptime", "99.98%", "+0.02"), lastReport: { text: "Backups restored cleanly; staging needs Postgres 16.", at: R("pg-1").endedAt! }, next: { text: "Certificate and uptime check", at: nextAt(7) } },
    rafi: { ...scored("Flaky tests", "7", "-2"), lastReport: { text: "405 of 412 passed; 7 flaky.", at: R("flaky-1").endedAt! }, next: { text: "Nightly regression sweep", at: nextAt(1) } },
    mae: { ...scored("Answered within a day", "92%", "+6"), lastReport: { text: "14 new tickets overnight, 1 needs you.", at: R("triage-1").endedAt! }, next: { text: "Morning ticket triage", at: nextAt(9) } },
    theo: { ...scored("Trial signups", "214", "+31"), lastReport: { text: "The November newsletter is drafted.", at: R("news-1").endedAt! }, next: { text: "Newsletter draft", at: nextDow(2, 10) } },
    ines: { ...scored("Payouts reconciled", "3 of 5", "-2"), lastReport: { text: "October is closed apart from one payment.", at: R("close-1").endedAt! }, next: { text: "Check whether Lena replied", at: ahead(34) } },
  };

  // ---- skills
  const craft = CRAFT(onDay(-1, 4));
  w.skills = {
    juniper: [
      own("juniper-hale", "Juniper's role: keep Maren's week on track.", ago(205), ["SKILL.md"], { role: true }),
      own("old-launch-checklist", "The checklist from the spring launch.", onDay(-61, 10)),
      own("planning", "How Juniper plans a change: owners, dates, who hears, what could go wrong.", onDay(-6, 14), ["SKILL.md", "checklists.md"]),
      own("price-changes", "Price changes: the notice period, who to tell, and the email.", ago(31)),
      own("weekly-report", "The Monday report: status line first, then what moved, what's stuck, what needs Maren.", ago(205), ["SKILL.md", "examples.md"]),
      craft,
    ],
    otto: [
      own("otto-lindqvist", "Otto's role: keep Fernbrook up, fast and cheap to run.", onDay(-4, 11), ["SKILL.md"], { role: true }),
      own("certificates", "Where every certificate and domain lives, and when each renews.", onDay(-12, 7)),
      own("first-checks", "The first five things to check when the booking app is slow or down.", onDay(-4, 11, 20)),
      own("paging", "When to wake Maren, and how.", onDay(-4, 11, 20)),
      own("sql-reports", "Read-only queries against the reporting replica.", onDay(-4, 11, 20), ["SKILL.md", "queries/bookings.sql"]),
      craft,
    ],
    rafi: [own("rafi-mendel", "Rafi's role: catch booking bugs before a studio does.", onDay(-9, 9), ["SKILL.md"], { role: true }), own("flaky-tests", "How to tell a flaky test from a real failure.", onDay(-2, 1, 40)), own("release-checks", "What to test before every release.", onDay(-15, 10)), craft],
    mae: [own("mae-okonkwo", "Mae's role: clear answers within a day.", onDay(-7, 9), ["SKILL.md"], { role: true }), own("refunds", "Refunds: what Mae approves alone, and how to word them.", ago(40)), own("ticket-triage", "Sorting the overnight tickets: answer, pass on, or ask Maren.", onDay(-3, 9, 20), ["SKILL.md", "macros.md"]), own("help-centre", "Writing and updating help articles.", onDay(-5, 14)), craft],
    theo: [own("theo-marchetti", "Theo's role: grow signups without discounting.", onDay(-8, 10), ["SKILL.md"], { role: true }), own("newsletter", "The monthly newsletter: one lead story, two short items, one button.", lastDow(2, 10, 26)), own("pricing-page", "The pricing page's rules: one plan, no asterisks.", ago(185)), craft],
    ines: [own("ines-duarte", "Ines's role: close every month within five working days.", onDay(-20, 9), ["SKILL.md"], { role: true }), own("payouts", "Matching card payouts against the bank export.", onDay(-6, 6)), own("month-end", "The month-end close and the pack for Lena.", onDay(-3, 9, 48), ["SKILL.md", "pack-checklist.md"]), craft],
  };
  w.staged = { theo: [{ name: "release-notes", description: "Write release notes studios actually read.", files: ["SKILL.md", "examples.md"] }] };
  w.originals = {
    "organize-1": [
      { id: "user:incident-runbook", name: "incident-runbook", source: "user", present: true, removable: true, notes: [] },
      { id: "user:sql-reports", name: "sql-reports", source: "user", present: true, removable: true, notes: ["Mae's reports read it too"] },
    ],
  };

  const priceAfter = skillDoc("price-changes", "Price changes: the notice period, who to tell, and the email.",
    "# Price changes\n\n## Rules\n\n- Studios always get 30 days' notice of a price change. Count back from the change date; the email goes on that day.\n- Annual plans keep their price until renewal. Say so in the first paragraph.\n\n## Who hears, in order\n\n1. Harriet, in the board update before the email\n2. Mae, with the help-centre changes, three days before\n3. Every studio on the plan, by email\n\n## The email\n\nSubject line names the plan and the date. Lead with what changes and when; then what it pays for; then how to ask.");
  const weeklyBefore = skillDoc("weekly-report", "The Monday report.", "# Monday report\n\nEvery Monday at 8 am.\n\n- What moved last week\n- What's stuck, and who it's waiting on\n- What needs Maren\n\nKeep it to one page.");
  const weeklyAfter = skillDoc("weekly-report", "The Monday report: status line first, then what moved, what's stuck, what needs Maren.", "# Monday report\n\nEvery Monday at 8 am.\n\nStart with one status line: **On track**, **At risk** or **Off track**, and why in a few words.\n\n- What moved last week\n- What's stuck, and who it's waiting on\n- What needs Maren\n\nKeep it to one page. Evidence after the status, never before.");
  w.revisions = {
    juniper: [
      { id: "rev-price", runId: "plan-1", at: ago(31), skill: "price-changes", file: "SKILL.md", change: "added", before: null, after: priceAfter },
      { id: "rev-weekly", runId: "tidy-1", at: ago(205), skill: "weekly-report", file: "SKILL.md", change: "modified", before: weeklyBefore, after: weeklyAfter },
      { id: "rev-plan", runId: null, at: onDay(-6, 14), skill: "planning", file: "checklists.md", change: "modified", before: "# Checklists\n\n- Owner\n- Date\n", after: "# Checklists\n\n- Owner\n- Date\n- Who hears, and when\n- What could go wrong\n" },
    ],
    mae: [{ id: "rev-refunds", runId: "refund-2", at: ago(40), skill: "refunds", file: "SKILL.md", change: "modified", before: skillDoc("refunds", "Refunds.", "# Refunds\n\nAsk Maren before any refund."), after: skillDoc("refunds", "Refunds: what Mae approves alone, and how to word them.", "# Refunds\n\n- Refunds under $50: approve them yourself and tell the studio the same day.\n- Anything bigger: ask Maren, with the booking and the reason.") }],
    otto: [{ id: "rev-first", runId: "organize-1", at: onDay(-4, 11, 20), skill: "first-checks", file: "SKILL.md", change: "added", before: null, after: skillDoc("first-checks", "The first five things to check when the booking app is slow or down.", "# First checks\n\n1. Status page and the last deploy\n2. Database connections and slow queries\n3. Error rate by endpoint\n4. Queue depth for reminders\n5. Certificates and DNS") }],
  };
  for (const [emp, skills] of Object.entries(w.skills)) {
    for (const s of skills) {
      for (const f of s.files) {
        const rev = w.revisions[emp]?.find((r) => r.skill === s.name && r.file === f && r.after);
        w.files[`${emp}/${s.name}/${f}`] = rev?.after ?? (f === "SKILL.md"
          ? skillDoc(s.name, s.description, `# ${s.name.replace(/-/g, " ").replace(/^./, (c) => c.toUpperCase())}\n\n${s.description}\n\n## How\n\n- Start from what changed since the last run\n- Write down anything Maren corrects, the same day\n- Ask before doing anything that can't be undone`)
          : `# ${f}\n\n- Kept up to date by ${w.employees.find((e) => e.id === emp)?.name.split(" ")[0]}\n`);
      }
    }
  }
  const limits = (answers: string, never: string, pronoun: string) => `**Answers for:** ${answers}\n\n**Never on ${pronoun} own:** ${never}`;
  w.files["mae/@own/what-you-own.md"] = limits("tickets answered within a day.", "money beyond a refund, anything legal, or closing a studio's account.", "her");
  w.files["ines/@own/what-you-own.md"] = limits("payouts reconciled.", "paying anyone, or anything that goes to Lena.", "her");
  w.files["theo/@own/what-you-own.md"] = limits("trial signups.", "a price, a discount, or a post that isn't on the approved list.", "his");
  w.files["otto/@own/what-you-own.md"] = limits("uptime.", "deleting data, a new vendor, or changing who can sign in.", "his");
  w.files["juniper/@own/what-you-own.md"] = "# What Juniper owns\n\n- The Monday report, and its format\n- Every plan that touches more than one person\n- Following up on anything Maren asks for in a conversation\n\nJuniper decides alone: when to chase, who to ask, how to word a reminder.\nJuniper asks first: anything sent to every studio, anything about money.";
  w.health = {
    juniper: { findings: [
      { kind: "looseNotes", skill: null, file: "notes/scratch.md", detail: "3 notes sit outside any skill." },
      { kind: "unused", skill: "old-launch-checklist", file: null, detail: "old-launch-checklist hasn't been used in 60 days." },
      { kind: "oldFiles", skill: null, file: "workspace/", detail: "1.8 GB of files in workspace/ have not changed in 14 days, and every backup copies them. Biggest: builds/booking-widget (1.1 GB), exports/january-bookings.csv (420 MB), renders/promo (180 MB). Delete what finished work left that can be rebuilt or fetched again; keep notes, scripts and finished work." },
    ] },
  };
  w.checks = [
    { id: "chk-5", employeeId: "juniper", what: "The App Store review result for the new booking app version", how: "Open App Store Connect; if it was rejected, read why and fix it", dueAt: ago(25), state: "open", createdAt: onDay(-2, 10), runId: null, closedAt: null, result: null, wait: { arrived: { at: ago(25), by: "Mae Okonkwo", found: "Apple approved version 2.4 this morning; the email is in help@fernbrook.app." } } },
    { id: "chk-4", employeeId: "juniper", what: "Reply from the Northgate studio owner to the annual plan quote, to help@fernbrook.app", how: "Look in the support inbox; if nothing came, email them again", dueAt: onDay(4, 9), state: "open", createdAt: ago(60 * 26), runId: "plan-1", closedAt: null, result: null, wait: { arrived: null } },
    { id: "chk-1", employeeId: "juniper", what: "Look at trial-to-paid again after the price email goes out", how: "Compare February's rate with January's", dueAt: onDay(9, 9), state: "open", createdAt: ago(31), runId: "plan-1", closedAt: null, result: null },
    { id: "chk-2", employeeId: "otto", what: "Look at Tuesday evening's booking times again", how: "p50 and p95 for 6 to 7 pm", dueAt: nextDow(2, 19), state: "open", createdAt: ago(118), runId: "slow-1", closedAt: null, result: null },
    { id: "chk-3", employeeId: "otto", what: "Re-check the staging certificate", how: "Expiry date after renewal", dueAt: onDay(-3, 7), state: "done", createdAt: onDay(-10, 7), runId: null, closedAt: onDay(-3, 7, 2), result: "Renewed, valid for 89 days." },
  ];

  w.companyPage = COMPANY_PAGE;
  return w;
}

/** The busy office's company page. It says the draft rule twice, the way a page that only grows ends up. */
const COMPANY_PAGE = "# Fernbrook\n\nFernbrook makes booking software for small fitness studios: classes, waitlists, payments and reminders.\n\n## What we sell\n\n- Fernbrook Studio, $29 a month per studio (moving to $34 on 1 March)\n- Annual plans, by request\n\n## What we use\n\n- The web app is in ~/Fernbrook/web, the infrastructure in ~/Fernbrook/infra\n- Support tickets come in to help@fernbrook.app\n- Kofi owns design; ask him on Slack\n\n## How things work here\n\n- Show Maren a draft before anything goes to every studio\n- Studios get 30 days' notice of any price change\n- Anything that goes to every studio waits until Maren has seen a draft (Maren, 2 Oct)\n\n## Voice and style\n\n- Plain and warm. Short sentences. No exclamation marks.\n- Sign messages to people as Maren's AI assistant\n";

/** Juniper's tidied company page: the two draft lines merged into one. */
const PROPOSED_PAGE = COMPANY_PAGE
  .replace("- Show Maren a draft before anything goes to every studio\n", "- Anything that goes to every studio waits until Maren has seen and approved a draft\n")
  .replace("- Anything that goes to every studio waits until Maren has seen a draft (Maren, 2 Oct)\n", "");

/** What the preview's employees say back to anything you send them. */
export function cannedAnswer(prompt: string): string {
  if (prompt.startsWith("Where are we?")) {
    return "- **Done:** the plan and the customer email draft\n- **Next:** fold in Otto's billing check, then send the email to Harriet on Friday\n- **Waiting on:** Otto, for the price IDs";
  }
  return "Got it. I've written that into my skills so it sticks, and I'll report back here when it's done.";
}

// ---------------------------------------------------------------- variations on the busy office

/** Adds `r` to the world as an open Inbox row, newest first. */
function addOpen(w: World, r: Run, events: RunEvent[] = [init(9), ...(r.summary ? [said(r.summary)] : []), done(r)]) {
  w.runs.unshift(r);
  w.events[r.id] = events;
  w.open.unshift(r.id);
  w.inbox.unshift(r.id);
}

/** The busy office after everything has finished and nothing needs a look: nobody working, waiting or failing. */
export function quietOffice(): World {
  const w = fullOffice();
  for (const r of w.runs) {
    if (r.state === "running" || r.state === "queued") {
      Object.assign(r, { state: "succeeded", startedAt: r.startedAt ?? ago(9), endedAt: ago(4), durationMs: 5 * MIN, turns: 6, summary: r.summary ?? "Done. Nothing else to report." });
      w.events[r.id] = [init(9), said(r.summary!), done(r)];
    } else if (r.state === "failed" || r.state === "lost") {
      Object.assign(r, { state: "succeeded", error: null, summary: r.summary ?? "Done. Nothing else to report." });
    }
    r.denials = [];
  }
  return w;
}

/** A large org: the busy office plus 14 more employees and 2 more people (25 members), one of them hired today with no
 *  runs yet, and Kofi with two open requests. Every name is invented. */
export function largeOffice(): World {
  const w = fullOffice();
  const more: [string, string, string, string | null, number, string][] = [
    ["wren", "Wren Adeyemi", "Data Analyst", "juniper", 130, "Builds the weekly numbers and answers questions about them."],
    ["sol", "Sol Varga", "Security Engineer", "otto", 4, "Reviews access, patches and the yearly audit."],
    ["ilse", "Ilse Brandt", "Release Manager", "otto", 250, "Plans each release and writes its notes."],
    ["tomas", "Tomas Reyes", "Test Automation Engineer", "rafi", 96, "Writes the end-to-end tests for booking and payments."],
    ["noa", "Noa Lindgren", "Mobile QA Engineer", "rafi", 300, "Tests the iOS and Android apps on real devices."],
    ["kit", "Kit Okafor", "Support Specialist", "mae", 28, "Answers billing and account tickets."],
    ["bea", "Bea Moreau", "Support Specialist", "mae", 340, "Answers class and calendar tickets."],
    ["arlo", "Arlo Petrov", "Help Centre Writer", "mae", 60, "Keeps the help centre's articles and screenshots current."],
    ["remy", "Remy Castell", "Content Writer", "theo", 20, "Writes the blog and the longer newsletter pieces."],
    ["iris", "Iris Nakamura", "Social Media Manager", "theo", 320, "Runs Fernbrook's social accounts and replies."],
    ["dev", "Dev Kapoor", "SEO Specialist", "theo", 180, "Keeps the marketing site findable."],
    ["oona", "Oona Ferris", "Accounts Payable Clerk", "ines", 270, "Pays suppliers and chases invoices."],
    ["hal", "Hal Sorensen", "Payroll Assistant", "ines", 210, "Prepares payroll for Maren to approve."],
    ["mira", "Mira Solano", "Partnerships Lead", null, 150, "Finds studio chains and gyms to partner with."],
  ];
  more.forEach(([id, name, title, managerId, hue, description], i) => {
    w.employees.push(employee(id, name, title, { managerId, hue, description, objective: description, hiredAt: id === "wren" ? ago(40) : onDay(-20 + i, 9) }));
    if (id !== "wren") w.schedules.push(review(id));
  });
  w.people.push(
    { id: "ada", name: "Ada Quist", title: "Lawyer", hue: 230, addedAt: onDay(-30, 10), description: "Reviews Fernbrook's contracts and terms.", strengths: "Contracts, privacy", responsibilities: "Terms of service and studio contracts", channels: [{ id: "a-mail", kind: "email", address: "ada@quist.law", whenToUse: "Anything contractual" }], notes: "", manager: { type: "you" } },
    { id: "hugo", name: "Hugo Brandt", title: "Investor", hue: 70, addedAt: onDay(-58, 10), description: "Fernbrook's first investor; sits beside Harriet on the board.", strengths: "Growth, hiring", responsibilities: "Board meetings", channels: [{ id: "u-mail", kind: "email", address: "hugo@brandtventures.vc", whenToUse: "Board papers" }], notes: "", manager: { type: "member", id: "harriet" } },
  );
  const first = w.requests.find((r) => r.id === "req-kofi")!;
  w.requests.push({ ...first, id: "req-kofi-2", employeeId: "theo", runId: null, message: "Could you mock up the pricing page's hero for the new $34 price?", dueAt: onDay(2, 17), createdAt: ago(55), delivery: { ...first.delivery!, sentAt: ago(55) } });
  return w;
}

/** More for the Inbox: runs failing together on one error, one employee's two choice cards on the same thing, the same
 *  question asked by another employee with other choices, a three-line title, and a blocked MCP tool. */
export function inboxMoreOffice(): World {
  const w = fullOffice();
  const offline = "Network error: couldn't reach staging.fernbrook.app (timed out after 30s)";
  // Two more runs break on staging within the hour, so with Rafi's widget check they are one entry.
  addOpen(w, mk("smoke-1", "otto", { type: "manual" }, "Smoke-test staging after this morning's deploy.", { state: "failed", end: ago(70), mins: 1, error: offline }));
  addOpen(w, mk("links-1", "mae", { type: "manual" }, "Check the help-centre links against staging.", { state: "failed", end: ago(61), mins: 1, error: offline }));
  // Theo's two cards about the launch, asked from two runs: listed together.
  addOpen(w, mk("launch-1", "theo", { type: "manual" }, "Plan the waitlist launch post.", {
    end: ago(35), mins: 8, summary: "The launch post is drafted. Two choices about the launch:",
    cards: [card("Publish the launch post on Tuesday or Thursday?", { type: "choices", choices: ["Tuesday 3 March", "Thursday 5 March"], recommended: 0, details: [] }, { key: "ask:launch:day", why: "Tuesday gets the most opens; Thursday gives Kofi time for the screenshots." })],
  }));
  addOpen(w, mk("launch-2", "theo", { type: "manual" }, "Plan where the launch goes first.", {
    end: ago(33), mins: 4, summary: "One more launch choice:",
    cards: [card("Send the launch email first, or post on the blog first?", { type: "choices", choices: ["Email first", "Blog post first"], recommended: 0, details: [] }, { key: "ask:launch:channel" })],
  }));
  // The question Mae asked (annual plans by bank transfer), asked again by Ines with choices of her own.
  addOpen(w, mk("annual-1", "ines", { type: "manual" }, "Work out how annual plans would be paid.", {
    end: ago(44), mins: 6, summary: "If studios pay a year up front, we need to choose how.",
    cards: [card("Can Riverbend Pilates pay for a year by bank transfer?", { type: "choices", choices: ["Yes, by bank transfer", "Cards only, as now"], recommended: 1, details: [] }, { key: "ask:annual-bank-transfer", why: "Bank transfers take three days to clear and need matching by hand." })],
  }));
  // A decision whose title runs to three lines.
  addOpen(w, mk("dns-1", "otto", { type: "manual" }, "Plan the move to the new DNS provider.", {
    end: ago(27), mins: 12, summary: "The new provider is set up and tested. Ready when you are.",
    cards: [card("Move fernbrook.app's DNS to the new provider on Saturday night, while bookings are quietest, and keep the old records for a week in case anything still points at them?", { type: "choices", choices: ["Move it Saturday", "Wait a week"], recommended: 0, details: [] })],
  }));
  // Blocked on a tool from an MCP server.
  const filed = "I sorted the 7 flaky tests and wrote each one up, but I'm not allowed to create Linear issues yet.";
  addOpen(w, mk("issues-1", "rafi", { type: "manual" }, "File the flaky tests as Linear issues so they're tracked.", {
    end: ago(22), mins: 5, summary: filed,
    denials: [{ tool: "mcp__linear__create_issue", brief: "Create \"Flaky: booking/waitlist-promotes-next-in-line\" in Fernbrook QA", suggestedRule: "mcp__linear__create_issue" }],
  }), [init(9), ...tool("l1", "Read", "test-results/flaky.json", "7 tests"), ...tool("l2", "mcp__linear__create_issue", "Flaky: booking/waitlist-promotes-next-in-line", "Blocked: not allowed", false), said(filed)]);
  return w;
}

/** The team's week: everyone's Friday review as one row. `ask` puts Ines's question about her failing routine on her
 *  review, so the row waits in the Inbox; `two` adds Rafi asking to pause his own routine, so the week is two items;
 *  `shared` has Rafi asking the same as Ines under the same key, so the week is one decision; `news` gives Ines news
 *  in place of a question, so nothing needs a yes; `long` gives Ines a to-do before four long choices that each say
 *  what they do; `answered` has Ines's answered, so the row is back in the Archive; `first` gives Ines no number yet,
 *  her first review, with nothing to ask. */
export function teamWeekOffice(how: "ask" | "two" | "shared" | "news" | "long" | "answered" | "first"): World {
  const w = fullOffice();
  const ines = w.runs.find((r) => r.id === "review-ines")!;
  if (how === "first") {
    Object.assign(ines, {
      score: null,
      summary: "I propose one: payouts reconciled by the next morning, out of all the week's payouts.\n\nI took over the receipts backlog and filed all of it. There's no bank feed yet, so I matched payouts by hand from the exports you sent.",
    });
    return w;
  }
  const stop = card("Turn off the daily Reconcile payouts until the bank export is back?", { type: "choices", choices: ["Stop until it's back", "Keep it running"], recommended: 0, details: [] },
    { why: "It has failed its last 3 runs, and each failure is another row here.", key: "ask:stop-reconcile-payouts" });
  if (how === "answered") stop.answer = { at: lastDow(1, 8, 2), how: "tapped", text: "Chose: Stop until it's back.", held: false };
  Object.assign(ines, { cards: [stop], needsYou: how === "answered" ? [] : [stop.message] });
  w.cardRoutines = [{ runId: "review-ines", card: 0, label: "Reconcile payouts", ownerId: "ines" }];
  if (how === "news") {
    const back = card("The bank export is back, so Reconcile payouts ran clean on Thursday and Friday.", { type: "news" },
      { why: "Nothing to change: it matched every payout both days." });
    Object.assign(ines, { cards: [back], needsYou: [] });
    w.cardRoutines = [];
  }
  if (how === "long") {
    const send = card("Send me this week's payout exports", { type: "task", steps: "Drop the Monday to Friday exports into the payouts folder.", url: null, after: null });
    const four = card("What should happen to the daily Reconcile payouts while the bank export is down?", {
      type: "choices", recommended: 0,
      choices: ["Stop it until the bank export is back", "Keep it running on the manual exports", "Move it to once a week on Fridays", "Hand it to Otto with the billing checks"],
      details: [
        "No more failed runs. I turn it back on the morning the export returns.",
        "It keeps matching from the files you send, so it needs them by 9 am each day.",
        "One run a week from Friday's export, so a mismatch can sit for up to six days.",
        "Otto runs it beside his billing checks, so it moves off my desk and onto his.",
      ],
    }, { why: "It has failed its last 3 runs, and each failure is another row here.", key: "ask:stop-reconcile-payouts" });
    Object.assign(ines, { cards: [send, four], needsYou: [send.message, four.message] });
    w.cardRoutines = [{ runId: "review-ines", card: 1, label: "Reconcile payouts", ownerId: "ines" }];
  }
  if (how === "shared") {
    // Rafi's QA run trips on the same failing routine, so he asks the same thing under the same key: one decision.
    const same = card(stop.message, { ...stop.ask }, { why: "Its failures fill the QA board every morning.", key: "ask:stop-reconcile-payouts" });
    Object.assign(w.runs.find((r) => r.id === "review-rafi")!, { cards: [same], needsYou: [same.message] });
    w.cardRoutines.push({ runId: "review-rafi", card: 0, label: "Reconcile payouts", ownerId: "ines" });
  }
  if (how === "two") {
    const pause = card("Pause the Nightly regression sweep until the worst three flaky tests are quarantined?", { type: "choices", choices: ["Pause it", "Keep it running"], recommended: 0, details: [] },
      { why: "Every night it flags the same 7 tests, so nobody reads its report.", key: "ask:pause-regression-sweep" });
    Object.assign(w.runs.find((r) => r.id === "review-rafi")!, { cards: [pause], needsYou: [pause.message] });
    w.cardRoutines.push({ runId: "review-rafi", card: 0, label: "Nightly regression sweep", ownerId: "rafi" });
  }
  if (how !== "answered") {
    w.archive = w.archive.filter((id) => id !== "review-juniper");
    w.open.unshift("review-juniper");
    w.inbox.unshift("review-juniper");
  }
  return w;
}

/** Mae proposes, from a run nobody watched, to decide refunds up to $100 alone: one responsibility card waiting, with
 *  the rows the card's brief gets from Rust `duty_brief`. Her Profile tab shows it in Support inbox. */
export function responsibilityChangeOffice(): World {
  const w = fullOffice();
  const after = { ...MAE_SUPPORT, decides: "Refunds up to $100." };
  const why = "Most refund asks are $50 to $100, and each waits a day for you now.";
  addOpen(w, mk("duty-1", "mae", { type: "manual" }, "Look at last month's refund asks.", {
    end: ago(48), mins: 6, summary: "Most refund asks last month were between $50 and $100. I'd like to approve those myself.",
    cards: [card(`Use Mae's responsibility "Support inbox"?`, { type: "choices", choices: ["Use it"], recommended: 0, details: [] }, {
      key: "responsibility:mae-okonkwo:support-inbox", why, proposal: { type: "responsibility", before: MAE_SUPPORT, after },
      brief: [
        { label: "Responsibility", text: after.outcome, shows: null },
        { label: "Decides alone now", text: MAE_SUPPORT.decides!, shows: null },
        { label: "Decides alone, proposed", text: after.decides, shows: null },
        { label: "Asks first now", text: MAE_SUPPORT.asksFirst!, shows: null },
        { label: "Asks first, proposed", text: after.asksFirst!, shows: null },
      ],
    })],
  }));
  return w;
}

/** More live work for conversations: three runs going at once on Juniper's thread (her reply, Otto's billing check
 *  and Mae's help-centre update, both delegated), and a finished answer of Otto's with 22 steps. Otto's check finishes a
 *  few seconds after the page loads (the transport times it). */
export function liveMoreOffice(): World {
  const w = fullOffice();
  const help = mk("help-1", "mae", { type: "delegated", parentRunId: "plan-2" }, "Update the three help-centre articles that quote $29 so they say $34 from 1 March.", { state: "running", end: ago(1) });
  w.runs.unshift(help);
  w.events[help.id] = [init(9), said("Three articles quote the Studio price. Starting with choose-a-plan."), ...tool("h1", "Read", "help-centre/billing/choose-a-plan.md", "48 lines"), { type: "toolCall", id: "h2", tool: "Edit", brief: "help-centre/billing/choose-a-plan.md" }];
  w.events["plan-2"].splice(5, 0, ...tool("q1b", "mcp__omega__delegate", "Mae: update the help-centre articles that quote $29", "Delegated to Mae"), { type: "delegated", childRunId: "help-1", employeeId: "mae", task: help.prompt });
  const slow = w.runs.find((r) => r.id === "slow-1")!;
  const steps: RunEvent[] = [];
  const reads = ["traces/tuesday-18.json", "traces/tuesday-19.json", "web/src/pages/book.tsx", "web/src/api/bookings.ts", "infra/db/indexes.sql", "infra/db/slow-queries.log"];
  for (let i = 0; i < 22; i++) {
    const [name, brief, result] = i % 3 === 0 ? ["Bash", `kubectl logs deploy/web --since=48h | grep -c slow # pass ${i / 3 + 1}`, `${200 + i} lines`] : i % 3 === 1 ? ["Read", reads[i % reads.length], `${40 + i * 3} lines`] : ["Grep", `"bookings" in web/src (${i})`, `${i} matches`];
    steps.push(...tool(`s${i}`, name, brief, result));
  }
  w.events[slow.id] = [init(8), said("Looking at Tuesday evening's traces."), ...steps, said(slow.summary ?? ""), done(slow)];
  return w;
}

const latestOf = (times: (string | null)[]) => times.filter((t): t is string => !!t).sort().pop();
/** The first run of the conversation `r` is a turn of, or `r` itself. Mirrors Rust `Run::reply_to`. */
const rootOf = (r: Run) => (r.kind.type === "reply" ? r.kind.toRunId : r.kind.type === "answered" && r.kind.thread ? r.kind.thread : r.id);
/** A later turn of the thread is queued or running. Mirrors Rust `threads::on_its_way`. */
const onItsWay = (t: Thread) => { const r = lastReply(t); return !!r && !r.endedAt; };
/** Some turn of the thread left a card you have not answered. Mirrors Rust `threads::holds_card`. */
const holdsCard = (t: Thread) => [t.root, ...t.replies].some((r) => r.cards.some((c) => !c.answer));
/** The thread asks you something. Mirrors Rust `threads::asks_you`. */
const asksYou = (t: Thread) => holdsCard(t) || proposalWaits(t) || flags(latestFinished(t)).length > 0 || blockedNow(t);
/** Since when the thread has asked you. Mirrors Rust `asked_at` in office/work.rs. */
const askedAt = (t: Thread) => latestOf([t.root, ...t.replies].filter((r) => r.cards.some((c) => !c.answer)).map((r) => r.endedAt ?? r.createdAt))
  ?? latestFinished(t).endedAt ?? latestFinished(t).createdAt;
/** What one employee's part is doing by its newest run, a block or failure counting until its thread is marked done
 *  (`done`). Mirrors Rust `part_state` in office/work.rs. */
function partState(r: Run, done: boolean): WorkPartState {
  if (r.state === "queued" || ((r.state === "failed" || r.state === "lost") && r.limited)) return "queued";
  if (r.state === "running") return "working";
  if (r.state === "cancelled") return "cancelled";
  return done ? "reported" : blocked(r) ? "blocked" : broken(r) ? "failed" : "reported";
}

/** The turns of `t` that belong to piece `id`, as a thread of their own, and whether a later turn belongs to another
 *  piece. Turns before any piece belong to the first piece the thread reaches. Mirrors Rust `turns_in` in
 *  office/work.rs. */
function turnsIn(t: Thread, id: string): [Thread, boolean] | null {
  const turns = [t.root, ...t.replies];
  const first = turns.find((r) => r.work)?.work ?? null;
  let piece: string | null = null, movedOn = false;
  const kept: Run[] = [];
  for (const r of turns) {
    piece = r.work ?? piece;
    const of = piece ?? first;
    if (of === null || of === id) {
      kept.push(r);
      movedOn = false;
    } else movedOn = kept.length > 0;
  }
  return kept.length ? [{ root: kept[0], replies: kept.slice(1), related: [] }, movedOn] : null;
}

/** Sample piece of work `id`, read from the runs and checks of `w` that carry its id, each run's thread judged as the
 *  Inbox judges it until marked done, as Rust `piece` reads it. */
function piece(w: World, id: string, title: string, owner: string, closed?: { at: string; result: string }): WorkPiece {
  const runs = w.runs.filter((r) => r.work === id).sort((a, b) => a.createdAt.localeCompare(b.createdAt));
  const checks = w.checks.filter((c) => c.work === id && c.state === "open").sort((a, b) => a.dueAt.localeCompare(b.dueAt));
  const done = (r: Run) => !!w.runs.find((x) => x.id === rootOf(r))?.archivedAt;
  const parts: WorkPiece["parts"] = [];
  for (const r of runs.filter((x) => x.employeeId !== owner)) {
    const at = parts.findIndex((p) => p.employeeId === r.employeeId);
    if (at < 0) parts.push({ employeeId: r.employeeId, runId: r.id, state: partState(r, done(r)) });
    else parts[at] = { employeeId: r.employeeId, runId: r.id, state: partState(r, done(r)) };
  }
  const open = [...new Set(runs.map(rootOf))].flatMap((root) => {
    const first = w.runs.find((r) => r.id === root);
    const replies = w.runs.filter((r) => r.id !== root && rootOf(r) === root).sort((a, b) => a.createdAt.localeCompare(b.createdAt));
    const mine = first && !first.archivedAt ? turnsIn({ root: first, replies, related: [] }, id) : null;
    return mine ? [mine] : [];
  });
  const current = open.filter(([, movedOn]) => !movedOn).map(([t]) => t);
  const blockedAt = latestOf(current.filter(blockedNow).map((t) => latestFinished(t).endedAt));
  const asksAt = latestOf(open.filter(([t, movedOn]) => (movedOn ? holdsCard(t) : asksYou(t))).map(([t]) => askedAt(t)));
  const failedAt = latestOf(current.filter((t) => broken(latestFinished(t)) && !onItsWay(t)).map((t) => latestFinished(t).endedAt));
  const wait = checks.find((c) => c.wait && !c.wait.arrived), check = checks.find((c) => !c.wait);
  const [stands, since]: [WorkPiece["stands"], string | undefined] = blockedAt ? ["blocked", blockedAt]
    : asksAt ? ["asks", asksAt]
    : closed ? ["done", closed.at]
    : failedAt ? ["failed", failedAt]
    : runs.some((r) => r.state === "queued" || r.state === "running") ? ["working", undefined]
    : wait ? ["waits", wait.createdAt]
    : check ? ["checks", check.dueAt]
    : ["idle", undefined];
  return {
    id, title, owner, state: closed ? "done" : "open", createdAt: runs[0]?.createdAt ?? ago(60), runId: runs[0]?.id ?? "", closedAt: closed?.at ?? null,
    result: closed?.result ?? null, stands, ...(since ? { since } : {}), ...(stands === "waits" && wait ? { waitsOn: wait.what } : {}), parts, runs: runs.length,
  };
}

/** What needs you first, then the newest, then the closed ones, as Rust `work_list` orders them. */
function workOrder(pieces: WorkPiece[]): WorkPiece[] {
  const rank = (p: WorkPiece) => (p.state !== "open" ? 2 : ["blocked", "asks", "failed"].includes(p.stands) ? 0 : 1);
  return [...pieces].sort((a, b) => rank(a) - rank(b) || (a.state === "open" ? b.createdAt.localeCompare(a.createdAt) : (b.closedAt ?? "").localeCompare(a.closedAt ?? "")));
}

/**
 * The busy office with pieces of work: the March price change held up by Theo's blocked run, the new app version
 * waiting on Apple, the payouts failing, the reminders move with four hand-offs and one failed, and the waitlist
 * launch done yesterday. With `twelve`, eight more open pieces, so the list runs past what the menu shows at once, and
 * a newsletter done today whose card is still open.
 */
export function workOffice(twelve = false): World {
  const w = fullOffice();
  const tag = (id: string, ...runIds: string[]) => { for (const r of w.runs) if (runIds.includes(r.id)) r.work = id; };
  const put = (r: Run, events: RunEvent[] = [init(8), ...(r.summary ? [said(r.summary)] : []), ...(r.state === "running" || r.state === "queued" ? [] : [done(r)])]) => {
    w.runs.push(r);
    w.events[r.id] = events;
  };
  tag("w-price", "plan-1", "plan-2", "billing-1", "mail-1", "price-line-1");
  put(mk("app-1", "juniper", { type: "manual" }, "Send the new booking app version to Apple for review.", {
    end: onDay(-1, 15, 40), mins: 6, summary: "Sent version 2.5 to Apple for review. I'll watch for their answer.", work: "w-app",
  }));
  w.checks.push({
    id: "chk-w1", employeeId: "juniper", what: "Apple's review of booking app version 2.5", how: "Look in App Store Connect; if it was rejected, read why and fix it",
    dueAt: onDay(2, 9), state: "open", createdAt: onDay(-1, 15, 46), runId: "app-1", closedAt: null, result: null, wait: { arrived: null }, work: "w-app",
  });
  tag("w-recon", "recon-1", "recon-2", "recon-3");
  const move = "Move every studio's booking reminders from the old SMS provider to the new one";
  put(mk("sms-1", "otto", { type: "task", label: move, from: null, context: "" }, `${move}. No reminder should go missing during the switch.`, {
    end: onDay(-3, 10, 40), mins: 24, title: move, work: "w-sms",
    summary: "Planned the move in four parts and handed them out: delivery tests to Rafi, the texts to Theo, the notice to Mae and the budget line to Ines.",
  }));
  const from = { type: "delegated", parentRunId: "sms-1" } as const;
  put(mk("sms-mae", "mae", from, "Tell studios their reminders come from a new sender name.", {
    end: onDay(-1, 11, 15), mins: 9, work: "w-sms", summary: "Done: the notice is in tomorrow's studio newsletter and on the help centre.",
  }));
  put(mk("sms-rafi", "rafi", from, "Test reminder delivery on the new provider in every time zone.", {
    state: "failed", end: ago(64), mins: 2, work: "w-sms", error: "Network error: couldn't reach the provider's test API (timed out after 30s)",
  }));
  put(mk("sms-theo", "theo", from, "Rewrite the reminder texts so each fits in one message.", { state: "running", end: ago(12), work: "w-sms" }),
    [init(8), ...tool("r1", "Read", "reminders/templates.yml", "9 texts"), said("Working on it: 6 of the 9 texts are under 160 characters so far.")]);
  put(mk("sms-ines", "ines", from, "Add the new provider's monthly cost to the budget.", { state: "queued", end: ago(5), work: "w-sms" }));
  tag("w-waitlist", "followup-1");
  const pieces = [
    piece(w, "w-price", "March price change", "juniper"),
    piece(w, "w-app", "New booking app version", "juniper"),
    piece(w, "w-recon", "Reconcile payouts", "ines"),
    piece(w, "w-sms", move, "otto"),
    piece(w, "w-waitlist", "Waitlist launch", "juniper", { at: onDay(-1, 16, 5), result: "Waitlists are on for every studio, with the help articles and screenshots up to date." }),
  ];
  if (twelve) {
    tag("w-refund", "refund-1", "refund-2");
    tag("w-widget", "widget-1", "widget-2");
    tag("w-welcome", "welcome-2");
    tag("w-pricing", "pp-1", "pp-2");
    tag("w-deploy", "deploy-1");
    tag("w-slow", "slow-1");
    tag("w-lena", "nudge-1", "check-1");
    tag("w-board", "board-1", "stats-1");
    w.checks = w.checks.map((c) => (c.id === "chk-2" ? { ...c, work: "w-slow" } : c));
    w.checks.push({
      id: "chk-w3", employeeId: "ines", what: "Lena's answer on the annual-plan question", how: "Look in the inbox for her reply.",
      dueAt: onDay(1, 9), state: "open", createdAt: onDay(-2, 10, 20), runId: "nudge-1", closedAt: null, result: null, wait: { arrived: null }, work: "w-lena",
    });
    put(mk("newsletter-1", "mae", { type: "manual" }, "Send the March studio newsletter.", {
      end: onDay(0, 9, 20), mins: 7, work: "w-news", summary: "Sent the March newsletter to every studio.",
      cards: [card("Send a short follow-up to the studios that didn't open it?", { type: "choices", choices: ["Send it Friday", "Leave it"], recommended: 0, details: [] }, { key: "ask:newsletter:follow-up" })],
    }));
    pieces.push(
      piece(w, "w-news", "March studio newsletter", "mae", { at: onDay(0, 9, 30), result: "The March newsletter went to every studio." }),
      piece(w, "w-refund", "Refund policy rewrite", "mae"),
      piece(w, "w-widget", "Booking widget on the new Safari", "rafi"),
      piece(w, "w-welcome", "Welcome email for new studios", "mae"),
      piece(w, "w-pricing", "Pricing page for the new price", "theo"),
      piece(w, "w-deploy", "Staging after this morning's deploy", "otto"),
      piece(w, "w-slow", "Slow booking page on Tuesday evenings", "otto"),
      piece(w, "w-lena", "Annual-plan question for Lena", "ines"),
      piece(w, "w-board", "January board update", "juniper"),
    );
  }
  w.runs.sort((a, b) => b.createdAt.localeCompare(a.createdAt));
  w.work = workOrder(pieces);
  return w;
}

/** Cards to review in place: Theo's video to approve, two cuts of an ad side by side, three clips to tick each with
 *  its own video, and three voiceovers to step through. The clips are tiny invented test patterns and a tone. */
export function reviewCardsOffice(clips: { count: string; bars: string; colours: string; tone: string }): World {
  const w = fullOffice();
  const videos = `${HOME}/Fernbrook/marketing/videos`;
  const at = (name: string, clip: string) => { w.media[`${videos}/${name}`] = clip; return `${videos}/${name}`; };
  addOpen(w, mk("video-1", "theo", { type: "manual" }, "Make a 30-second video of the waitlists for Instagram.", {
    end: ago(12), mins: 18, summary: "The waitlist video is cut: 30 seconds, captions burned in.",
    cards: [card("Post the waitlist video on Thursday?", { type: "choices", choices: ["Post it Thursday", "Hold it a week"], recommended: 0, details: [] }, {
      key: "ask:waitlist-video", why: "It shows a full class, a cancel, and the next person getting the spot.", file: at("waitlist-30s.mp4", clips.count),
    })],
  }));
  addOpen(w, mk("cut-1", "theo", { type: "manual" }, "Recut the reminders ad so the point lands sooner.", {
    end: ago(26), mins: 22, summary: "The new cut opens on the text message itself.",
    cards: [card("Which cut of the reminders ad goes out?", { type: "choices", choices: ["Use the new cut", "Keep the old cut"], recommended: 0, details: [] }, {
      key: "ask:reminders-ad-cut", why: "The new cut opens on the reminder text, so the point lands in the first second.",
      files: [{ label: "Before", path: at("reminders-ad-old.mp4", clips.bars) }, { label: "After", path: at("reminders-ad-new.mp4", clips.colours) }],
    })],
  }));
  addOpen(w, mk("clips-1", "theo", { type: "manual" }, "Cut three short clips from the studio shoot for this week.", {
    end: ago(40), mins: 31, summary: "Three clips are cut, one for each day.",
    cards: [card("Post these clips this week?", {
      type: "items", verb: "Post", items: [
        { id: "Mon", text: "Your 6 am class just filled up. Join the waitlist and we'll text you.", about: "The full-class moment", when: null, recommended: true, file: at("clip-monday.mp4", clips.count) },
        { id: "Wed", text: "Move a class and only the people booked hear about it.", about: "Moving a class", when: null, recommended: true, file: at("clip-wednesday.mp4", clips.bars) },
        { id: "Fri", text: "Reminders go out a day before. Fewer no-shows, no extra work.", about: "Reminders", when: null, recommended: false, file: at("clip-friday.mp4", clips.colours) },
      ],
    }, { key: "ask:week-clips", why: "One a day keeps the account growing without repeating the same clip." })],
  }));
  const voice = (name: string) => { w.media[`${videos}/voiceovers/${name}`] = clips.tone; return `${videos}/voiceovers/${name}`; };
  addOpen(w, mk("voice-1", "theo", { type: "manual" }, "Record three takes of the voiceover for the reminders ad.", {
    end: ago(55), mins: 9, summary: "Three takes, same words, different reads.",
    cards: [card("Which voiceover goes on the reminders ad?", { type: "choices", choices: ["Calm", "Bright", "Warm"], recommended: 2, details: [] }, {
      key: "ask:ad-voiceover", why: "Same words, three reads. Warm tested best with two studio owners.",
      files: [{ label: "Calm", path: voice("calm.m4a") }, { label: "Bright", path: voice("bright.m4a") }, { label: "Warm", path: voice("warm.m4a") }],
    })],
  }));
  return w;
}
