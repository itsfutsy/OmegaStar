// The frontend/backend contract. Mirrors the Rust types in src-tauri/src/model/.

export type Company = {
  name: string; ceoName: string;
  title: string;                            // your title, "CEO" unless you set another
  email: string | null;
  image?: string | null;                    // your display image as a data: URL, shown in place of your initials
  reportsTo: string | null;                 // the PERSON you report to; null = you are the top of the company
};

export type Clearance = "supervised" | "autonomous";
export type Effort = "low" | "medium" | "high" | "xhigh" | "max";
/** The agent program an employee's runs go through. */
export type Harness = "claude" | "codex";

export type Employee = {
  id: string; slug: string; name: string; title: string; description: string;
  objective: string;                        // empty on a saved employee: what they own is their page (what-you-own.md). A hire's draft carries what you wrote they own here, and it starts that page
  managerId: string | null;                 // any member id below you (employee or person); null = you
  skills: { builtins: boolean; keys: string[] };   // catalog ids
  clearance: Clearance; allowRules: string[];
  harness: Harness | null;                  // null: the office's default (AppSettings.harness)
  model: string | null; effort: Effort | null;   // model: an ID from the harness's own list; null: its default
  browser: boolean;                         // may drive your Chrome (Claude in Chrome, or Codex's Computer Use); on unless you turn it off
  autoTidy: boolean;                        // tidies their own skills and notes when OmegaStar finds something to tidy; on unless you turn it off
  workspaces: string[]; hue: number;        // 0-359, avatar colour
  image?: string | null;                    // display image as a data: URL, shown in place of their initials
  voice?: string | null;                    // the voice they have on calls, one of src/lib/voices.json; null: its default
  project?: string | null;                  // groups their cards in the Inbox; unset: their manager's project
  chatSession: string;                      // retained for compatibility with older offices and the phone API
  hiredAt: string;
  starters?: Starter[];                     // at most four, set by them alone; unset: none yet
};
/** A job a new conversation offers: its row's words, and the message a tap starts. A text that ends in a space waits for
 *  the rest to be typed; any other can be sent as it is. */
export type Starter = { label: string; text: string };
export type EmployeeDraft = Omit<Employee, "id" | "slug" | "chatSession" | "hiredAt" | "starters">;
/** One section of what an employee owns, as a proposal to widen someone's role shows it (`HireExtend`): its name is the
 *  section's heading. routines: the schedules it names. decides: what they may decide alone in it. */
export type Responsibility = {
  id: string; name: string; outcome: string; measure?: string;
  skills: string[]; routines: string[];
  decides?: string; asksFirst?: string; since: string;
};

export type Presence = "idle" | "working" | "queued" | "attention";
export type EmployeeView = Employee & {
  presence: Presence;
  live: Run[];                        // what they are working on: queued and running runs, running first, oldest first within each
  working: number;                    // runs they have going at once
  nextFire: string | null;
  lastRun: Run | null;                // their latest work-lane run; "attention" is decided from it
  lastWorkedAt: string | null;        // when they last finished anything, in either lane
  status: EmployeeStatus;
};
/** How an employee is doing at a glance: number is their latest weekly review's, as "metric value (change)", and score
 *  that number as recorded; lastReport is the first line of their last finished report; next is their next schedule
 *  slot or soonest open check. */
export type EmployeeStatus = { number: string | null; score: Score | null; lastReport: Dated | null; next: Dated | null };
/** A line of text and the time it is about. */
export type Dated = { text: string; at: string };

export type Person = {
  id: string; name: string; title: string; description: string;
  strengths: string; responsibilities: string;
  channels: Channel[]; notes: string;
  manager: PersonManager;
  hue: number; addedAt: string;
  image?: string | null;                    // display image as a data: URL, shown in place of their initials
};
/** Who a person reports to. Only people can sit above you, so only a person can be `top`. */
export type PersonManager =
  | { type: "you" }                         // you, the user
  | { type: "member"; id: string }          // an employee or another person
  | { type: "top" };                        // nobody: the top of the company, above you
export type PersonDraft = Omit<Person, "id" | "addedAt">;
export type ChannelKind = "teams" | "slack" | "email" | "jira" | "asana" | "azureDevOps" | "github" | "linear" | "phone" | "other";
export type Channel = {
  id: string; kind: ChannelKind;
  address: string;          // handle, email address, project key or URL
  whenToUse: string;        // your guidance
};
export type PersonView = Person & { openRequests: number };

export type RequestKind = "question" | "task" | "info";
export type RequestState = "open" | "answered" | "done" | "cancelled";
export type HumanRequest = {
  id: string; personId: string; employeeId: string; runId: string | null;
  kind: RequestKind; message: string; dueAt: string | null; channelId: string | null;
  state: RequestState; response: string | null;
  createdAt: string; resolvedAt: string | null;
  delivery: Delivery | null;
};

export type Locator =
  | { type: "teamsChat"; chatId: string; messageId: string; server: string | null }
  | { type: "other"; text: string };
export type Verdict = "answered" | "done" | "askedBack" | "acknowledged" | "noReply";
export type WatchPhase = { type: "watching" } | { type: "stopped"; at: string } | { type: "gaveUp"; at: string };
export type WatchPlan = { nextCheckAt: string; nudgeAt: string | null; giveUpAt: string };
export type Seen = { id: string; at: string };
export type Heard = { at: string; from: string; text: string; verdict: Verdict; note: string };
export type Watch = {
  phase: WatchPhase; resumedAt: string | null; lastCheckedAt: string | null;
  failures: number; lastError: string | null;
  seen: Seen | null;
  heard: Heard | null;
  nudgedAt: string | null;
  plan: WatchPlan | null;
};
export type DeliverySource = "employee" | "transcript";
export type Delivery = {
  locator: Locator; senderId: string | null; sentAt: string; via: string;
  source: DeliverySource;
  watch: Watch | null;
};
export type WatchAction = "check" | "nudge" | "stop" | "resume";

export type ProposalState = "open" | "approved" | "declined" | "withdrawn";   // withdrawn: the proposer took it back or left
/** A hire an employee proposed. Approving it (as proposed or changed) hires them; either way the proposer hears back. */
export type HireProposal = {
  id: string; employeeId: string; runId: string | null;   // employeeId: who proposed it
  reason: string;              // the gap the hire fills, in the proposer's words
  draft: EmployeeDraft;        // supervised, reporting to the proposer or one of their reports
  missingSkills: string[];     // legacy proposals only
  state: ProposalState;
  note: string | null;         // your note to the proposer when you decided
  hiredId: string | null;      // the employee hired when approved
  createdAt: string; resolvedAt: string | null;
  extend?: HireExtend;         // the other way: give the work to someone already on the team. Absent for a plain hire
};
export type HireWay = "extend" | "hire";
/** Where a Hire sheet ask stands: its run still working, the proposal it made, the run's last line when it ended
 *  without one (someone already covers it), or failed when the run errored or was stopped. */
export type HireAsk =
  | { at: "working" }
  | { at: "proposed"; proposal: HireProposal }
  | { at: "answered"; line: string | null }
  | { at: "failed" };
/** Widening someone's role instead of hiring, offered beside a hire. `extend_proposal` writes `after` into what they own
 *  as a section, in place of `before` when it widens one they have. why / hireWhy: one line for each way. close: either way works about as well. applied: you chose it, so nobody was hired. */
export type HireExtend = {
  employeeId: string; before?: Responsibility; after: Responsibility;
  why: string; hireWhy: string; pick: HireWay; close: boolean; applied: boolean;
};

/** `asks`: the sidebar's one-time asks that are due (after enough messages of your own, until you answer), in the order
 *  it shows them. */
export type OrgSnapshot = { company: Company; employees: EmployeeView[]; people: PersonView[]; asks: SidebarAsk[] };
/** A one-time ask in the sidebar: get the OmegaStar phone app, or star OmegaStar on GitHub. */
export type SidebarAsk = "phone" | "star";

export type SkillSource = "user" | "synced" | "plugin";
export type SkillInfo = {
  id: string; name: string; description: string;
  source: SkillSource; skills?: string[];
};
/** Where the catalog is read from, and what the last scan could not read. */
export type ImportableSkills = {
  skillsDir: string;
  catalog: SkillInfo[];
  unreadable: number;         // skill folders that exist but could not be read
  error: string | null;       // the first I/O error, with its path
};

export type Schedule = {
  id: string; employeeId: string; label: string; cron: string; instruction: string;
  enabled: boolean;
  quiet: boolean;            // reports reach you only when the run calls notify or fails
  model: string | null; effort: Effort | null;   // null: the employee's own
  review?: boolean;          // the weekly review OmegaStar seeds for every employee
  activeHours: boolean;      // only during business hours (watch.hours): a time outside them is skipped
  urgent?: boolean;          // its run starts even at the limit on runs at once, one such run at a time
  condition?: string;        // a command OmegaStar runs at each slot; the run starts only when it prints something or fails
  setByManager?: boolean;    // the employee's manager set it; saving keeps it as it was
  unattended?: boolean;      // the manager set or last changed it with nobody watching; saving keeps it as it was
  office?: boolean;          // the monthly office review OmegaStar seeds on the steward; saving keeps it as it was
  nextFire: string | null;
  conditionLog?: ConditionLog; // what the condition came to since it was last set; absent without one, or before it first ran
};
/** What a routine's condition came to at its last slot: printed nothing (no run), printed something (the run started), or failed (the run started and was told why). */
export type ConditionOutcome = "nothing" | "started" | "failed";
/** What a routine's condition came to since it was last set or changed. Never holds what it printed. */
export type ConditionLog = {
  lastAt: string;             // when it last finished
  lastOutcome: ConditionOutcome;
  lastFailure: string | null; // why it failed the last time it failed, e.g. "it stopped with exit code 3"
  saved: number;              // slots it printed nothing at, so no run started
  failures: number;           // slots it failed at
};

export type RunKind =
  | { type: "manual" }
  | { type: "chat" }   // a turn of the one long chat older builds had; nothing starts one now
  | { type: "scheduled"; scheduleId: string; slot: string; label: string; quiet: boolean; model?: string | null; effort?: Effort | null; review?: boolean; office?: boolean }
  | { type: "delegated"; parentRunId: string }
  | { type: "asked"; parentRunId: string; askedBy: string; task: boolean }   // a colleague's question or task; askedBy = their employee id
  | { type: "answered"; askedRunId: string; from: string; task: boolean; chat: boolean; thread?: string | null }    // brings an answer or report to an asker whose run had ended; thread: the conversation it came back into, as its next turn; chat: an older build's chat
  | { type: "followUp"; requestId: string; personId: string }
  | { type: "replyCheck"; requestId: string; personId: string }
  | { type: "nudge"; requestId: string; personId: string }
  | { type: "unanswered"; requestId: string; personId: string }
  | { type: "waitLook"; checkId: string }   // OmegaStar's own short look for something an open wait is waiting for
  | { type: "organize"; imported: ImportedSkill[]; settled: boolean }
  | { type: "reply"; toRunId: string; label: string; task: boolean; card: boolean }    // your reply to a report or in a conversation (task); label = what it was; card: OmegaStar wrote it from your answer on a card
  | { type: "task"; label: string; from: string | null; context: string }   // a conversation you started; from and context: an older build's chat it began in
  | { type: "hireDecided"; proposalId: string; approved: boolean }   // you approved or declined their hire proposal
  | { type: "tidy"; reason: TidyReason; signature: string[]; plan: string | null };   // they tidy their own skills and notes
/** auto: OmegaStar saw something to tidy. manual: you asked. approved: you approved the changes an earlier tidy proposed. */
export type TidyReason = "auto" | "manual" | "approved";
/** A catalog skill copied into an employee's imports/ folder. */
export type ImportedSkill = { id: string; name: string };
/** An imported skill waiting in imports/ to be organized. */
export type StagedImport = { name: string; description: string; files: string[] };
/** One of your originals behind an Organize run, as offered for removal. */
export type OriginalSkill = {
  id: string; name: string; source: SkillSource;
  present: boolean;            // still in your Claude Code skills
  removable: boolean;          // OmegaStar can move it to the Recycle Bin (user skills only)
  notes: string[];             // why removing it could hurt
};
export type RunState = "queued" | "running" | "succeeded" | "failed" | "cancelled" | "lost";
export type Denial = { tool: string; brief: string; suggestedRule: string };
export type SkillChangeKind = "added" | "modified" | "removed";
export type SkillChange = { skill: string; file: string; change: SkillChangeKind };
/** What a run asks you with the answer built in. A run can ask several; each message is also in needsYou. */
/** One thing on a list to tick. text: what goes out; about: one line on what it answers; when: a short time for it,
 *  e.g. "Mon 7 Dec, 2 am"; file: its own draft, video or recording, shown inside it (`card_file` or `omega-media` at
 *  slot `item/<its index>`); edited: its text is your own words, from Edit (`save_card_item`). */
export type CardItem = { id: string; text: string; about: string | null; when: string | null; recommended: boolean; file: string | null; edited: boolean };
export type CardAsk =
  // recommended: the index of the one they recommend; details: one line per choice by index, empty when none has one
  | { type: "choices"; choices: string[]; recommended: number; details: (string | null)[] }
  | { type: "items"; verb: string; items: CardItem[] }            // verb: what a tick means, e.g. "Post"
  | { type: "chore"; subject: string; url: string | null }        // subject: "chrome" or "sign-in:<site>"; url: the page to open
  // a to-do only you can do; after: the id of the item, in a list card of the same run, it belongs under
  | { type: "task"; steps: string; url: string | null; after: string | null }
  | { type: "question" }                                          // a fact only you know, answered in your own words
  | { type: "news" };                                             // something you should know that needs no decision
export type AnswerHow = "tapped" | "typed" | "dismissed" | "rejected" | "replaced" | "withdrawn" | "settled";   // dismissed: Not now; rejected: No; settled: its chat was settled while you were talking it over
// held: not sent yet, since its run still asks something else; it goes with the rest once nothing is left open
export type CardAnswer = { at: string; how: AnswerHow; text: string; held: boolean };   // text: the fixed answer sent, empty when nothing was
/** What a card proposes to change for everyone: a line for the company page under one of its headings (replaces: the
 *  bullets already on the page it takes the place of, without their leading "- ", empty when it only adds), or a new
 *  version of what the employee owns or of the company page, which the card's file holds. reference: a new shared
 *  reference, whose text the card's file holds, kept by the employee who proposed it. profile: the employee's own
 *  title or description, each given one replacing theirs; the card's file shows each now and proposed (objective: only on
 *  a card an older build raised, and it goes onto what they own). responsibility: a card an older build raised, which
 *  now writes that section of what they own from before (none: new) to exactly after (none: dropped). resume: one run that
 *  finishes what the run's stopped helpers left (`Run.looseEnds`); its No reads Dismiss. skill: a page of one of their
 *  own skills, rewritten as the principles behind it; the card's files are the page before and after, and files names
 *  the others it writes beside it. */
export type Proposal =
  | { type: "companyLine"; section: string; line: string; replaces: string[] } | { type: "owns" } | { type: "companyPage"; references?: string[]; id?: string }
  | { type: "reference"; name: string }
  | { type: "referenceChange"; name: string; old: string; new: string }
  | { type: "resume"; helpers: string[] }
  | { type: "skill"; skill: string; page: string; files?: string[]; id: string }
  | { type: "profile"; title?: string; description?: string; objective?: string }
  | { type: "responsibility"; before?: Responsibility; after?: Responsibility };
/** message: the question. why: its one text: what a yes does and the catch. key: what it is about (`ask:<name>` or
 *  `chore:<subject>`), so the same question from anyone is one Inbox item; null on cards asked before keys. file: the
 *  file it is about, as a full path: a draft (`card_file` reads it) or a video or recording (it plays from
 *  `omega-media`). files: two to four labelled files to compare, in place of file (slot `files/<n>`). link: a web address it
 *  is about, such as a pull request. images: up to 3 full local image paths. backAt: when a card you put off comes
 *  back; timesBack: how often it has; parked: you put it off again once it came back, so it waits in Later, marked
 *  parked, and never comes back by itself. edited: you changed its file yourself with Edit before answering
 *  (`save_card_file`). saidAt: when OmegaStar put this line on a turn that had
 *  already ended; null on a card its own run raised. askedAt: when its run put it to you, or last revised it;
 *  null or absent on one OmegaStar raised or kept from an older version. */
export type Card = {
  message: string; why: string | null; key: string | null; file: string | null; files: LabelledFile[]; ask: CardAsk; answer: CardAnswer | null;
  link: string | null; images: string[];
  backAt: string | null; timesBack: number; parked: boolean;
  proposal: Proposal | null;
  brief: BriefRow[];
  discussing?: boolean;
  edited: boolean;
  saidAt: string | null;
  askedAt?: string | null;
};
/** One of the files a card compares: a short label (Before, After) and its full path. */
export type LabelledFile = { label: string; path: string };
/** A row of a card's brief: a short label, its text (simple markdown), and which of the card's attachments it shows
 *  under the text. */
export type BriefRow = { label: string; text: string; shows: "images" | "file" | "link" | null };
/** A weekly review's one number, for the Inbox's team week, with the review's lines:
 *  what worked, what didn't, the change it proposes, the work to stop, and the change the review before proposed
 *  (lastChange, which OmegaStar found). Each line is absent when the review gave none. */
export type Score = {
  metric: string; value: string; change: string; note: string;
  nextChange?: string; stop?: string; worked?: string; didntWork?: string; lastChange?: string;
};
/** Your answer on a card. */
export type ItemPick = { id: string; tick: boolean; note?: string | null };
/** text: your own words, answering this card only. ask: a question that goes now and leaves the card open. later: it
 *  comes back by itself at `until` (an ISO time), or is parked if it came back already. cant: a task you can't do.
 *  seen: you read the news, which sends nothing. */
export type CardReply =
  | { type: "choice"; index: number } | { type: "items"; picks: ItemPick[] } | { type: "done" } | { type: "dismiss" } | { type: "reject" }
  | { type: "text"; text: string } | { type: "ask"; text: string }
  | { type: "later"; until: string } | { type: "cant" } | { type: "seen" };
export type ChatPlan = { steps: string[]; completed: number; evidence: string[]; question: string | null };
export type Run = {
  chatPlan?: ChatPlan;
  id: string; employeeId: string; kind: RunKind; prompt: string;
  omegaWrote: boolean;         // OmegaStar wrote the prompt (an approval, a returned report), not you
  urgentAtStart?: boolean;    // the routine was urgent when this attempt started
  state: RunState;
  createdAt: string; startedAt: string | null; endedAt: string | null;
  turns: number | null; durationMs: number | null;
  summary: string | null; error: string | null; denials: Denial[];
  skillChanges: SkillChange[];
  needsYou: string[];          // every card's question, and what OmegaStar flagged
  cards: Card[];               // what the run asked you, each with your answer
  score: Score | null;         // a weekly review's number, from report_number
  archivedAt: string | null;   // archived reports leave the Inbox for the Archive
  title: string | null;        // a thread's first run: the name the employee gave the thread with name_thread
  linked?: string[];           // a thread's first run: the first runs of the chats you linked to it
  repliedAt: string | null;    // when you last replied to this report
  steered: boolean;            // you wrote into it while it worked; on a thread's first run, its report waits for you in the Inbox
  aboutCard?: boolean;         // a question about a card, which stays open until you answer it
  deliveredAt: string | null;  // asked and delegated runs: when the answer or report reached whoever handed it over
  check: string | null;        // a due check that came back into the conversation it was set in: the check's id
  allowOnce: string[];         // rules you granted this run only ("Allow once", which retries)
  proposed: string | null;     // a tidy's bigger changes, waiting for your approval
  approvedAt: string | null;   // a tidy: when you approved what it proposed (a reply to it is no decision)
  attachments: string[];       // file names you attached to a message
  build: RunBuild | null;      // the build that ran it, and the Claude Code organisation around it
  limitRetries: number;        // times it went back to the queue after the usage limit
  limited: boolean;            // it failed on the usage limit, which OmegaStar waits out itself
  contextTokens: number | null; // the context size after its last top-level message
  costUsd: number | null;      // what it cost in US dollars as Claude Code reckons it, over all its attempts; null when unknown
  looseEnds?: string[] | null; // it succeeded, but these helpers were stopped still working (empty: it named none)
  work?: string; // the id of the piece of work it belongs to
};
export type NewAttachment = { name: string; data: string /* base64 */ };

/** A report and the replies you exchanged on it, oldest first. A conversation you started is one too, and an answer
 *  a colleague brought back into it is one of its replies. In the Inbox and the Archive a thread leads a row,
 *  and `related` holds the row's other threads, oldest first: the rest of a hand-off, or a schedule's earlier
 *  failures in a row. Empty elsewhere. */
export type Thread = { root: Run; replies: Run[]; related: Thread[] };
/** Every conversation across the office, for the Inbox and the sidebar. */
export type Conversations = {
  threads: Thread[];           // open threads of every employee, one per root, most recently active first
  inbox: string[];             // root ids of the threads that lead an Inbox row: what needs you
  routines?: CardRoutine[];    // the routine each open card on a weekly review names; left out when none does
};
/** The routine an open card on a weekly review names: the card (`runId`, `card` index), the routine's name and whose
 *  it is. The computer picks it once for both apps. */
export type CardRoutine = { runId: string; card: number; label: string; ownerId: string };
/** What an employee is working on. `jobs`: every run working or waiting to start, working ones first, then the oldest
 *  first. `next`: their next routines and checks, soonest first. `recent`: the last conversations to finish, newest first. */
export type Work = { jobs: Job[]; next: ComingUp[]; recent: Finished[] };
/** `startedAt`: null while it waits. `said`: the start of the last message they wrote in it, in their markdown. */
export type Job = { runId: string; what: string; state: RunState; startedAt: string | null; said: string | null };
export type ComingUp = { what: string; at: string };
export type Finished = { runId: string; what: string; at: string; state: RunState };
/** The Archive: its threads, newest first, and the routine each card you answered on a weekly review named, so a
 *  filed week can say which routine you said yes to stop. */
export type Archive = { threads: Thread[]; routines?: CardRoutine[] };
export type OwnSkill = {
  name: string; description: string; role: boolean; managed: boolean;
  files: string[]; updatedAt: string;
};
/** Worst first: broken structure, then housekeeping. */
export type HealthKind =
  | "overdueCheck" | "dangling" | "unreachable" | "looseNotes" | "churn" | "repeatedEntries"
  | "tooLong" | "unused" | "datedLines" | "history" | "saidTwice" | "descriptionsHeavy" | "description" | "junk" | "oldFiles" | "nameMismatch";
export type HealthFinding = { kind: HealthKind; skill: string | null; file: string | null; detail: string };
/** The page every employee reads at the start of every run. */
export type CompanyPage = { text: string; findings: HealthFinding[] };
/** Something an employee said they would look at again; open ones come back when they are due. */
export type CheckState = "open" | "done" | "dropped";
export type Check = {
  id: string; employeeId: string; what: string; how: string;
  dueAt: string; state: CheckState; createdAt: string; runId: string | null;
  closedAt: string | null; result: string | null;
  /** A wait for something from outside the office: its dueAt is the day to chase or drop it, and arrived is set once a colleague handed it over or OmegaStar's look found it. */
  wait?: { arrived: { at: string; by: string; found: string } | null };
  work?: string; // the id of the piece of work the run it brings back joins
};
/** What a chat is about: the pieces of work it is in (open first), what was handed on for them, what is still to come,
 *  the runs elsewhere whose cards about them wait on you, and your other chats about them. */
export type ChatWork = {
  /** `routines`: those that keep the piece going, on or off, each with when it runs in words. */
  pieces: { id: string; title: string; owner: string; state: WorkState; result: string | null; closedAt: string | null; parkedUntil: string | null; routines: { id: string; label: string; when: string; enabled: boolean }[] }[];
  handoffs: { runId: string; employeeId: string; what: string; state: RunState; createdAt: string }[];
  checks: Check[];
  asking: Run[];
  /** `linked`: you linked it, so you can unlink it; the rest share a piece of work. */
  chats: { runId: string; employeeId: string; what: string; settled: boolean; linked: boolean }[];
};
export type WorkState = "open" | "done" | "dropped";
/** What undoing a run did: files put back, and files left as they are because the place it changed, in them or in a file changed together with them, has changed again since. */
export type RunUndone = { undone: number; kept: { skill: string; file: string }[] };
export type SkillRevision = SkillChange & {
  id: string; runId: string | null; at: string; before: string | null; after: string | null;
};

export type RunEvent =
  | { type: "attempt"; number: number; harness: Harness; session: string }
  | { type: "skillLoaded"; skill: string; file: string }
  | { type: "init"; model: string; skills: string[] }
  | { type: "user"; text: string; id?: string }    // a message you sent into the run while it worked
  | { type: "heard"; id: string }                  // the employee took that message, at their next step
  | { type: "text"; text: string }
  | { type: "textDelta"; text: string }
  | { type: "toolCall"; id: string; tool: string; brief: string }
  | { type: "toolResult"; id: string; ok: boolean; brief: string }
  | { type: "delegated"; childRunId: string; employeeId: string; task: string }
  | { type: "asked"; childRunId: string; employeeId: string; question: string; task: boolean }
  | { type: "requested"; requestId: string; personId: string; kind: RequestKind; message: string }
  | { type: "proposedHire"; proposalId: string; name: string; title: string }
  | { type: "skillChanged"; skill: string; file: string; change: SkillChangeKind }
  | { type: "heldBack" }                           // the message just written did not go out: they write it again
  | { type: "visual"; id: string; title: string }   // a page the employee showed (show), served on omega-visual
  // A sub-agent's lifecycle. The start marks its position in the transcript. Later events update its row.
  | { type: "taskStarted"; taskId: string; toolUseId: string; name: string }
  | { type: "taskProgress"; taskId: string; activity: string; lastTool: string | null; toolUses: number; tokens: number; durationMs: number }
  | { type: "taskEnded"; taskId: string; outcome: TaskOutcome; toolUses: number; tokens: number; durationMs: number }
  // A turn ended. notice: it answered a helper's notice that came after the run's turn, not a message.
  | { type: "result"; ok: boolean; text: string; turns: number; durationMs: number; notice?: boolean }
  | { type: "stderr"; text: string };
export type TaskOutcome = "done" | "failed" | "stopped";
export type RunDetail = { run: Run; events: RunEvent[]; children: Run[] };

/** What the Usage page reads, all time: who works here, what each person asked you, every weekly number reported and
 *  the tokens each person used. */
export type TeamStats = {
  /** Everyone ever hired, including those who have left. */
  staff: { employeeId: string; name: string; departedAt: string | null }[];
  /** Every card that asked you something (never news), oldest first: who asked, when its run ended (or began, while it
   *  works), when you answered, and whether it still waits. */
  asks: { employeeId: string; at: string; answeredAt: string | null; open: boolean }[];
  /** Every weekly number ever reported, oldest first, `at` being when the weekly review that reported it was made. */
  numbers: { employeeId: string; at: string; metric: string; value: string; change: string }[];
  /** Tokens finished runs used, per local day (`YYYY-MM-DD`) and employee (who did the work). Re-reads of the prompt
   *  cache are left out. Runs from before tokens were kept add none. */
  tokens: { day: string; employeeId: string; tokens: number }[];
};

/** What runs did and used since a time. Usage (costUsd) is what runs cost at API list price, as Claude Code reckons it. */
export type RunUsage = { employees: EmployeeUsage[]; routines: RoutineUsage[] };
/** An employee's finished runs: decisions are the cards they raised, handoffs the work they handed to colleagues. */
export type EmployeeUsage = { employeeId: string; runs: number; decisions: number; handoffs: number; failed: number; costUsd: number };
/** A routine's finished runs (weekly reviews and due checks are not routines). reached: notified you or handed work on;
 *  skillChanged: changed one of their skills; useful: reached someone, changed a skill or failed, each run once. */
export type RoutineUsage = {
  scheduleId: string; employeeId: string; label: string; quiet: boolean;
  runs: number; reached: number; skillChanged: number; failed: number; useful: number; costUsd: number;
};

/** One routine and what its runs did since it began, for the sentence under it (weekly reviews too, due checks never).
 *  reachedYou: runs that reached your Inbox; handedOn: runs that handed work to a colleague; failed: runs that failed,
 *  not counting the usage limit; asked: runs with a card of choices or a list to approve; approvedInARow: set only for a
 *  routine that asked you every run, its newest runs in a row you approved as recommended; setBy: the agent manager who
 *  set it. */
export type RoutineLine = {
  scheduleId: string; employeeId: string; label: string; quiet: boolean; enabled: boolean; review: boolean;
  createdAt: string | null; checksFirst: boolean;
  runs: number; reachedYou: number; handedOn: number; failed: number; lastFailed: boolean;
  asked: number; approvedInARow?: number; costUsd: number; setBy?: string;
  conditionLog?: ConditionLog; // what its condition came to since it was last set; absent without one, or before it first ran
};

/** A model a harness offers: the exact ID it takes, and the name its own picker shows. */
export type ModelOption = { id: string; name: string };
export type Account = { loggedIn: boolean; email: string | null; orgName: string | null; plan: string | null };
/** How this copy of OmegaStar was built: a published release, a test build, or a developer's own. */
export type BuildChannel = "release" | "dogfood" | "dev";
export type Build = { version: string; commit: string; channel: BuildChannel };
export type RunBuild = Build & { claude: string | null; org: string | null };
export type SetupStatus = {
  claude: { found: boolean; path: string | null; version: string | null };
  account: Account | null;
  company: Company | null;
  background: boolean;
  build: Build;
  codex: CodexStatus;
  /** A test copy that never starts Claude Code, backs up or watches anyone. */
  sandbox: boolean;
};
/** Codex as setup_status found it. */
export type CodexStatus = {
  found: boolean; path: string | null; version: string | null; account: CodexAccount | null;
  /** Whether Ubuntu lets Supervised employees work. null where there is nothing to allow, or Codex didn't say. */
  ubuntuAllows: boolean | null;
};
/** provider: the custom model provider Codex's config routes through, which needs no ChatGPT sign-in; signedIn then
 *  says the provider is configured. */
export type CodexAccount = { signedIn: boolean; email: string | null; plan: string | null; provider: string | null };
export type AppSettings = {
  /** The harness employees run on unless their own `harness` picks another. */
  harness: Harness; codexPath: string | null;
  maxConcurrentRuns: number; claudePath: string | null; dataDir: string; paused: boolean; backup: BackupSettings; watch: WatchSettings; proxy: ProxySettings;
  transcriptDays: number | null;   // days a finished run's transcript is kept; null: forever
  notifications: NotificationSettings;
  /** The office's IANA time zone ("Australia/Sydney"): schedules, checks and business hours follow it. null: not set
   *  yet, so the office keeps to UTC. */
  timeZone: string | null;
  quickAsk: boolean;               // a shortcut opens a small box over any app, to message someone
  calls: CallSettings;
};

/** all: each as it comes. batched: an employee's decisions in the 90 seconds after their first show as one. off: none. */
export type NotifyMode = "all" | "batched" | "off";
/** Local minutes since midnight, under 1440; a start later than the end runs overnight. */
export type QuietHours = { startMinute: number; endMinute: number };
/** quiet: no notification shows then, and one summary of what came in shows when they end; null: never quiet. */
export type NotificationSettings = { mode: NotifyMode; quiet: QuietHours | null };

/** Employees may ring your phone, which needs one paired. quiet: no call rings then unless you ask for it; null: at any hour. */
export type CallSettings = { on: boolean; quiet: QuietHours | null };
/** Where the files that hear you and speak on a call stand on this computer, in bytes. */
export type CallVoice =
  | { state: "missing"; total: number }
  | { state: "fetching"; done: number; total: number }
  | { state: "ready" }
  | { state: "failed"; message: string };

/** A CLI proxy (CLIProxyAPI) that runs go through; an empty url means none. */
export type ProxySettings = { url: string; apiKey: string; managementKey: string };

export type CheckFrequency = "eager" | "normal" | "relaxed";
export type IsoWeekday = 1 | 2 | 3 | 4 | 5 | 6 | 7;
export type BusinessHours = { startMinute: number; endMinute: number; days: IsoWeekday[] };
export type WatchSettings = { hours: BusinessHours; frequency: CheckFrequency; nudgeAfterDays: number; giveUpAfterDays: number };

export type BackupFrequency = "off" | "hourly" | "daily" | "weekly";
export type BackupSettings = { frequency: BackupFrequency; dir: string; keep: number };   // keep 1-100
export type BackupStatus = {
  running: boolean;
  lastAt: string | null;          // the last successful backup
  lastFile: string | null;
  lastBytes: number | null;
  skipped: number;                // files the last backup couldn't read
  lastAttemptAt: string | null;
  lastError: string | null;       // the last attempt failed
  nextAt: string | null;          // null when automatic backups are off
  fingerprint: string | null;     // the office at the last successful backup
  checkedAt: string | null;       // the last time a backup was due but nothing had changed
  leftOut: number;                // installers and build folders the last backup left out
};

/** Something OmegaStar itself needs you for: a row in the Inbox from OmegaStar, until what caused it clears or you archive it. */
export type Alert =
  /** Automatic backups have failed for longer than the copies they keep cover. */
  | { kind: "backup"; since: string; lastAt: string | null; error: string };

/** The phone link: `off` with no phone, `pairing` while a code shows, then for a paired phone `connecting` to the relay,
 *  `online` there with no phone, and `session` while the phone is connected. */
export type RemoteState = "off" | "pairing" | "connecting" | "online" | "session";
export type RemoteStatus = {
  state: RemoteState;
  deviceName: string | null;   // the paired phone; null when none is
  pairedAt: string | null;
  lastSeenAt: string | null;   // the last time the phone connected
  pushOn: boolean;             // phone notifications
  canRing: boolean;            // the phone has said where its calls ring
  error: string | null;        // why the relay can't be reached; cleared once it can
  code: PairCode | null;       // the code showing while pairing
  activity: RemoteActivity[];  // what the paired phone did lately, newest first
};
/** Something the paired phone did: `connected` when it started a session, else the change it made, by its remote
 *  command (`answer_card`, `reply_to_run`, …, `push_register` or `ring_register` for a new place its
 *  notifications or calls go, and `ring_forget` once it takes no more calls). */
export type RemoteActivity = { at: string; what: string };
/** A code for a phone to scan: the QR as a data URL, the link it holds, and when it stops working. */
export type PairCode = { qr: string; link: string; expiresAt: string };

export type UsageWindow = { percent: number; resetsAt: string | null; resetsText: string | null };   // percent 0-100
export type UsageLimits = {
  fiveHour: UsageWindow | null; sevenDay: UsageWindow | null; observedAt: string | null; subscription: boolean;
  heldUntil: string | null;    // no run starts until then, when the usage limit resets or a rate limit eases
  heldForRateLimit: boolean;   // the hold is a rate limit's, which eases then
  accountIssue: { message: string; signedInAs: string | null } | null;   // routines wait for the right account
  proxyIssue: string | null;   // why the CLI proxy could not report its accounts' usage
  accounts: AccountUsage[];    // each CLI proxy account's reported readings, empty without a proxy
  codex: CodexLimits | null;   // Codex's own windows; null until read
};
/** Codex's windows and any reason for missing readings. */
export type CodexLimits = Pick<UsageLimits, "fiveHour" | "sevenDay" | "accounts"> & { note: string | null };
/** One CLI proxy account's own windows; `modelWeeks` are weekly limits on one model, such as Fable. */
export type AccountUsage = {
  name: string; fiveHour: UsageWindow | null; sevenDay: UsageWindow | null;
  /** Normalized shares of the reporting accounts for each pooled window. */
  fiveHourShare?: number;
  sevenDayShare?: number;
  blockedByWeek: boolean;   // the 7-day limit determines the effective 5-hour usage and reset
  signedOut: boolean;       // the proxy lost its sign-in: no windows and no usable capacity until it signs in again
  modelWeeks: { model: string; window: UsageWindow }[];
};

export type ApiError = { code: string; message: string };

/** Every command: its argument object and its result. */
export type Commands = {
  setup_status: { args: Record<string, never>; ret: SetupStatus };
  complete_setup: { args: { companyName: string; ceoName: string; title: string | null; harness: Harness }; ret: Company };
  update_company: { args: { name: string; ceoName: string; title: string; reportsTo: string | null; image: string | null }; ret: Company };
  set_background: { args: { enabled: boolean }; ret: SetupStatus };
  /** The harness's own model list for the signed-in account. */
  models: { args: { harness: Harness }; ret: ModelOption[] };
  org: { args: Record<string, never>; ret: OrgSnapshot };
  /** You took the sidebar's ask up or said no thanks: it never comes back. */
  answer_ask: { args: { ask: SidebarAsk }; ret: null };
  importable_skills: { args: Record<string, never>; ret: ImportableSkills };
  hire: { args: { draft: EmployeeDraft }; ret: Employee };
  update_employee: { args: { employeeId: string; before: EmployeeDraft; draft: EmployeeDraft; owns: { base: string | null; text: string } | null }; ret: Employee };
  let_go: { args: { employeeId: string }; ret: null };
  schedules: { args: { employeeId: string }; ret: Schedule[] };
  run_now: { args: { employeeId: string; instruction: string | null }; ret: Run };
  cancel_run: { args: { runId: string }; ret: null };
  /** A new conversation (a task under the hood), run at the same time as everything else. Every next message is `reply_to_run`. */
  start_task: { args: { employeeId: string; text: string; attachments: NewAttachment[] }; ret: Run };
  open_attachment: { args: { runId: string; name: string }; ret: null };
  read_image: { args: { path: string }; ret: string };
  open_image: { args: { path: string }; ret: null };
  /** A path an agent mentioned: documents and folders open, anything else is shown in Finder. */
  open_report_path: { args: { path: string }; ret: null };
  /** The text of a notes file (.md or .txt) a path in a report names, to read beside the conversation. */
  report_file: { args: { path: string }; ret: string };
  /** The newest runs, of one employee or everyone. */
  runs: { args: { employeeId: string | null; limit: number }; ret: Run[] };
  /** The newest runs whose instruction, report or a card's question contains `query`, ignoring case. */
  search_runs: { args: { query: string; limit: number }; ret: Run[] };
  /** Each routine of one employee, or with no id everyone's, and what its runs did since it began. */
  routine_lines: { args: { employeeId?: string }; ret: RoutineLine[] };
  queue_hold: { args: { runId: string }; ret: { until: string; rateLimit: boolean } | null };
  /** Pass seven local midnights, newest first. Daily costs follow the same order. */
  usage_week: { args: { starts: string[] }; ret: { today: EmployeeUsage[]; week: RunUsage; costs: number[] } };
  team_stats: { args: { includeNumbers?: boolean }; ret: TeamStats };
  /** Weekly reviews from the last eight days, oldest first. */
  week_reviews: { args: Record<string, never>; ret: Run[] };
  run_detail: { args: { runId: string }; ret: RunDetail };
  /** Every row that reached you and needs nothing from you now, what you archived, and the conversations you marked
   *  done, newest first, with the routine each card you answered on a weekly review named. */
  archived: { args: Record<string, never>; ret: Archive };
  /** Every open thread, and which of them lead an Inbox row. */
  conversations: { args: Record<string, never>; ret: Conversations };
  /** The thread any of its runs belongs to. */
  thread: { args: { runId: string }; ret: Thread };
  /** Archives a thread (any run in it) with the rest of its row, leaving what still needs you, or moves it back.
   *  `settle` also closes the cards you are talking over in it, which hold up archiving otherwise. Returns the ids of the runs it
   *  moved. */
  set_archived: { args: { runId: string; archived: boolean; settle?: boolean }; ret: string[] };
  /** Moves exactly these runs back out of the Archive: Done's Undo. */
  unarchive_runs: { args: { runIds: string[] }; ret: null };
  /** Tries a run that failed, was lost or was stopped again: a hand-off runs again for whoever handed it over, anything
   *  else carries on in its thread. Returns the new run. */
  retry_run: { args: { runId: string }; ret: Run };
  /** Your reply in a report's thread (`runId`: any run in it). `archive` means "don't bring the answer back unless it needs me". */
  reply_to_run: { args: { runId: string; text: string; archive: boolean; attachments: NewAttachment[] }; ret: Run };
  /** Allow what a finished run was blocked on and send it back to retry. `rules` must come from its denials
   *  (a denial's suggestedRule, or `mcp__<server>__*` for an MCP tool). `always` saves them to the employee;
   *  otherwise they apply to the retry only. Archives the blocked report. Returns the retry run. */
  approve_blocked: { args: { runId: string; rules: string[]; always: boolean }; ret: Run };
  /** You are talking the open cards on a run over in their chat, or no longer. They can be answered all along. */
  set_discussion: { args: { runId: string; discussing: boolean }; ret: Run };
  /** Your answer on a run's card (`card`: its index in `cards`). It goes to every run asking the same thing. Returns the replies it started.
   *  A question (`ask`) answers nothing: it returns the one reply that carries it. */
  answer_card: { args: { runId: string; card: number; answer: CardReply }; ret: Run[] };
  /** The text of the file a run's card shows (`card`: its index in `cards`), as it is now. `slot`: which of its files
   *  (`file`, `files/<n>` or `item/<n>`); `file` when not given. */
  card_file: { args: { runId: string; card: number; slot?: string }; ret: string };
  /** Saves your change to a card's one file, made with Edit before answering, and marks the card edited, so your answer tells the
   *  employee to use it as it is now. `base`: the text you started from; a file changed since is refused, never overwritten. */
  save_card_file: { args: { runId: string; card: number; base: string; text: string }; ret: null };
  /** Saves your words for one item (`item`: its id) of a list card, made with Edit before answering, and marks it edited, so your
   *  answer gives the employee those words to use exactly. `base` as in `save_card_file`: an item changed since is refused. */
  save_card_item: { args: { runId: string; card: number; item: string; base: string; text: string }; ret: null };
  card_media: { args: { runId: string; card: number; slot: string }; ret: ArrayBuffer };
  /** Runs with a card you parked: put off again after it came back, so it never comes back by itself. */
  parked_runs: { args: Record<string, never>; ret: Run[] };
  /** What the chat `runId` is in is about (`runId`: any run in it). */
  chat_work: { args: { runId: string }; ret: ChatWork };
  /** Links two chats about the same thing, both ways, or unlinks them. */
  link_chats: { args: { runId: string; other: string; linked: boolean }; ret: null };
  /** Close a piece of work as done or dropped, or open it again. Dropping it drops its checks too. */
  set_work_state: { args: { id: string; state: WorkState }; ret: null };
  employee_work: { args: { employeeId: string }; ret: Work };
  employee_skills: { args: { employeeId: string }; ret: OwnSkill[] };
  checks: { args: { employeeId: string }; ret: Check[] };
  drop_check: { args: { checkId: string }; ret: Check };
  tidy: { args: { employeeId: string }; ret: Run };
  approve_tidy: { args: { runId: string }; ret: Run };
  read_skill_file: { args: { employeeId: string; skill: string; file: string }; ret: string };
  save_skill_file: { args: { employeeId: string; skill: string; file: string; base: string | null; text: string }; ret: SkillRevision | null };
  company_page: { args: Record<string, never>; ret: CompanyPage };
  /** Your own edit: saved as is, with no revision. */
  save_company_page: { args: { text: string; before?: string }; ret: CompanyPage };
  skill_history: { args: { employeeId: string }; ret: SkillRevision[] };
  revert_revision: { args: { revisionId: string }; ret: SkillRevision };
  promote_skill: { args: { employeeId: string; skill: string }; ret: SkillInfo };
  import_skills: { args: { employeeId: string; skillIds: string[] }; ret: Run };
  staged_imports: { args: { employeeId: string }; ret: StagedImport[] };
  organize: { args: { employeeId: string }; ret: Run };
  revert_run: { args: { runId: string }; ret: RunUndone };
  import_originals: { args: { runId: string }; ret: OriginalSkill[] };
  remove_originals: { args: { runId: string; names: string[] }; ret: string[] };
  settle_originals: { args: { runId: string }; ret: Run };
  add_person: { args: { draft: PersonDraft }; ret: Person };
  update_person: { args: { person: Person }; ret: Person };
  remove_person: { args: { personId: string }; ret: null };
  requests: { args: { personId: string | null; employeeId: string | null; state: RequestState | null }; ret: HumanRequest[] };
  resolve_request: { args: { requestId: string; state: Exclude<RequestState, "open">; response: string | null }; ret: HumanRequest };
  watch_request: { args: { requestId: string; action: WatchAction }; ret: HumanRequest };
  proposals: { args: Record<string, never>; ret: HireProposal[] };
  approve_proposal: { args: { proposalId: string; draft: EmployeeDraft; note: string | null }; ret: Employee };
  decline_proposal: { args: { proposalId: string; note: string | null }; ret: HireProposal };
  extend_proposal: { args: { proposalId: string; note: string | null }; ret: Employee };
  /** The Hire sheet's question: starts the steward's run, which answers with a proposal. null when nobody is on the team. */
  ask_hire: { args: { want: string }; ret: Run | null };
  hire_ask: { args: { runId: string }; ret: HireAsk };
  settings: { args: Record<string, never>; ret: AppSettings };
  save_settings: { args: { settings: AppSettings; keepPaused?: boolean }; ret: AppSettings };
  open_data_dir: { args: Record<string, never>; ret: null };
  backup_status: { args: Record<string, never>; ret: BackupStatus };
  backup_now: { args: Record<string, never>; ret: BackupStatus };
  alerts: { args: Record<string, never>; ret: Alert[] };
  /** Hides the alert of this kind until it comes up again; returns the alerts left. */
  archive_alert: { args: { kind: Alert["kind"] }; ret: Alert[] };
  pick_backup_dir: { args: Record<string, never>; ret: string | null };
  open_backup_dir: { args: Record<string, never>; ret: null };
  remote_status: { args: Record<string, never>; ret: RemoteStatus };
  /** Starts pairing a phone; pairing again replaces the paired one once the new phone pairs. */
  remote_pair_start: { args: Record<string, never>; ret: PairCode };
  remote_pair_cancel: { args: Record<string, never>; ret: null };
  /** Forgets the paired phone, telling it first if it is connected. */
  remote_unpair: { args: Record<string, never>; ret: null };
  remote_set_push: { args: { on: boolean }; ret: RemoteStatus };
  calls_status: { args: Record<string, never>; ret: CallVoice };
  /** Fetches the voice for calls again after it failed. Turning calls on starts the first fetch. */
  calls_fetch: { args: Record<string, never>; ret: null };
  usage_limits: { args: Record<string, never>; ret: UsageLimits };
  refresh_usage: { args: Record<string, never>; ret: UsageLimits };
  use_signed_in_account: { args: Record<string, never>; ret: Company };
  /** When Vibe Typer last put dictated words into OmegaStar (milliseconds since the epoch); null when it never has or cannot be read. */
  last_dictation: { args: Record<string, never>; ret: number | null };
  check_update: { args: Record<string, never>; ret: string | null };
  install_update: { args: Record<string, never>; ret: null };
};
export type CommandName = keyof Commands;

/** Every event: its payload. */
export type Events = {
  "org:changed": null;
  "settings:paused": null;
  "run:updated": Run;
  "run:event": { runId: string; events: RunEvent[] };
  "request:updated": HumanRequest;
  "proposal:updated": HireProposal;
  "usage:updated": UsageLimits;
  "backup:updated": BackupStatus;
  /** What `alerts` returns may have changed. */
  "alerts:updated": null;
  "remote:updated": RemoteStatus;
  "calls:updated": CallVoice;
  /** An employee's `open` of a notes file: show it beside the conversation whose first run is `rootId`. */
  "reader:open": { rootId: string; path: string };
};
export type EventName = keyof Events;
