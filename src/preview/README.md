# Browser preview

Every screen of OmegaStar in a plain browser, without Tauri, so it can be seen and screenshotted. Dev only.

`npm run dev`, then open `http://localhost:1420/`. Outside Tauri, `src/api/client.ts` loads `transport.ts` here instead
of the desktop bridge. That branch sits behind `import.meta.env.DEV`, so `npm run build` drops it, and inside Tauri
(`npm run tauri dev` or a real build) nothing changes.

The office is invented: Fernbrook, a small company that makes booking software for fitness studios, run by Maren Holt
with six AI employees and three real people. Every name, figure and address is made up. Times are relative to when
the page loads.

## The URL

```
http://localhost:1420/?preview=<state>&theme=<theme>[&sidebar=collapsed][&toasts=1][&dictated=1][&chrome=mac][&backup=stale-long]#<route>
```

`?preview=parts` is not an office: it is every shared part on one page, from the real components (`Parts.tsx`; add
`&theme=dark`).

| Parameter | Values | Default |
|---|---|---|
| `preview` | a state below | `full` |
| `theme` | `light`, `dark`, `system` (saved, like the app's own setting) | unchanged |
| `sidebar` | `collapsed` (the rail at every size), `expanded` (the full sidebar at every size); saved | the app's rule: the rail below 1180 px |
| `toasts` | `1`: three toasts show once the office loads (the two that report something done leave after 4 seconds; the failure stays until dismissed) | off |
| `dictated` | `1`: every message you send counts as just dictated with Vibe Typer, so its reward plays as it goes | off: every message counts as typed |
| `chrome` | `mac`: the macOS overlay title bar's room at the top of the sidebar (no traffic lights are drawn) | the browser's |
| `backup` | `stale-long`: automatic backups have failed for longer than the copies they keep cover (the last good one 4 days ago, its drive not connected), so the Inbox leads with OmegaStar's alert; `never`: the same with no backup yet | backups working |

### States

| State | What it shows |
|---|---|
| `full` | A busy office: two employees working (one streaming), one waiting to start, two needing a look, a full Inbox, an update available |
| `empty` | A company with nobody hired yet |
| `first-run` | No company: onboarding, with Claude Code found and signed in |
| `first-run-no-claude` | Onboarding, Claude Code not found |
| `first-run-signed-out` | Onboarding, Claude Code found but signed out |
| `loading` | The office opens, then nothing else ever answers: every screen's loading state |
| `loading-boot` | Nothing answers: the startup screen |
| `error` | The office opens, then every call fails: every screen's error state |
| `error-boot` | The office can't open |
| `update-failed` | `full`, and Restart to update fails |
| `usage-limit` | `full` at the 5-hour limit: work waits for the reset |
| `rate-limit` | `full` while Claude turns requests away, with room in both windows: work waits for the rate limit to ease |
| `api-key` | Claude only with an API key. The sidebar counts runs today. |
| `mixed-api-key` | Claude uses an API key and Codex still reports its limits. |
| `first-run-recheck` | Onboarding with Claude Code not found; Check again (from half a second after load) finds it, signed in |
| `first-run-opening` | Onboarding; Open your office never answers ("Opening…") |
| `first-run-error` | Onboarding; Open your office fails, and so does the start-at-login switch |
| `slow-saves` | `full`; every Settings save (`save_settings`, `set_background`, `backup_now`) answers after 1.5 seconds |
| `failed-saves` | `full`; those saves fail: "Couldn't save: the office folder is read-only." |
| `quiet` | `full` with everything finished: nobody working, waiting or failing |
| `large-org` | `full` plus 14 employees and 2 people (25 members): `wren` (Data Analyst) was hired today and has no runs; Kofi has two open requests |
| `inbox-more` | `full` plus Inbox cases: three runs failing on one error (`smoke-1`, `links-1`, `widget-1`), Theo's two cards about the launch (`launch-1`, `launch-2`), Mae's question asked by Ines with other choices (`annual-1`), a three-line title (`dns-1`), a blocked MCP tool (`issues-1`) |
| `live-more` | `full` with three runs going on Juniper's thread (her reply, Otto's `billing-1` and Mae's `help-1`, both delegated); `billing-1` finishes 6 seconds in; `slow-1` has 22 steps; Otto is looking again at a check of his (`chk-6`, its run `upgrade-check`), which his page's list of checks says |
| `thread-error` | `full`, but every conversation fails to load (`thread` errors) |
| `notes-gone` | `full`, but the notes files replies name are gone: the reader beside a conversation says so |
| `live-arrives` | `full`; 3 seconds in, Juniper asks Mae to update the help centre (`help-1`, delegated from `plan-2`), and Mae starts on it: live work arriving |
| `live-ends` | `full`; everything live finishes in turn (the sub-agent at 2.5 s, `billing-1` at 4 s, `plan-2` at 6.5 s, the runs waiting to start by 8 s), so nothing is live after that |
| `phone-paired` | `full` with a phone paired and connected (Maren's iPhone). In every other state no phone is paired, and Settings' pairing card shows a code once you click it |
| `phone-error` | `full`; clicking the pairing code in Settings fails: the relay can't be reached |
| `claude-missing` | `full`, but Claude Code is not found: Settings' Claude Code line says Not found |
| `phone-ask` | `full` with no update waiting and both one-time asks due: the sidebar's card for the phone app (a phone button on the rail); either of its buttons answers it, and it goes (the star card waits for the app's next start, one ask a session) |
| `star-ask` | `full` with no update waiting and only the one-time ask for a GitHub star due: the sidebar's star card (a star button on the rail); either of its buttons answers it, and it goes |
| `review-cards` | `full` plus Theo's cards to review in place: a video to approve (`video-1`), two cuts side by side (`cut-1`), three clips to tick, each with its own video (`clips-1`), and three voiceovers to step through (`voice-1`). The clips are tiny test patterns in `clips/` |
| `team-week` | `full` with the team's week in the Inbox: Ines's Friday review asks to stop her failing Reconcile payouts (`review-ines`), so the six reviews wait as one row (`review-juniper`). Answering it files the row |
| `team-week-two` | `team-week` with Rafi's review asking too (pause his Nightly regression sweep, `review-rafi`), so the week is two items, each saying where the other ask is |
| `team-week-shared` | `team-week` with Rafi's review asking the same as Ines under the same key, so the week is one decision and says Rafi asks the same |
| `team-week-news` | `team-week` with Ines's review bringing news in place of a question, so the week says nothing needs a yes |
| `team-week-long` | `team-week` with Ines's review holding a to-do and then four long choices that each say what they do, to check the bar at 960 |
| `team-week-answered` | `team-week` with Ines's question already answered (Stop until it's back), so the row is back in the Archive and says so |
| `team-week-first` | `full` with Ines's review her first: no number yet, one proposed in her report, nothing to ask |
| `owns-change` | `full` plus Mae's card, still waiting: from a run nobody watched she wrote into what she owns that she decides refunds up to $100 alone (`owns-1`), so the page was put back and her version is on the card |
| `claude-office` | Everyone uses Claude. The sidebar ignores cached Codex readings. |
| `codex-office` | Everyone uses Codex. In `full`, only Rafi uses Codex. |
| `codex-provider` | `codex-office`, with Codex routed through a custom model provider: no ChatGPT sign-in, and no usage limits to show |
| `codex-missing` | `full`, but Codex is not found: Settings' Codex line says Not found |

### Routes

The app's own hash routes (`src/lib/router.ts`), with these ids:

- Employees: `juniper` (Chief of Staff), `otto` (Cloud Engineer, reports to Juniper), `rafi` (QA, reports to Otto),
  `mae` (Support Lead), `theo` (Growth Marketer), `ines` (Bookkeeper). People: `harriet`, `kofi`, `lena`. You: `you`.
- An employee's page: `#/org/<id>`, with Details, responsibilities and recent skills.
  `/skills` opens the full list, `/profile` edits Details and `/work` opens routines and follow-ups. See a routine at `#/org/otto/work/sched~o-backups`.
  A skill's file and one change to it: `#/org/juniper/skills/file~price-changes~SKILL.md`, `#/org/juniper/skills/rev~rev-weekly`.
  The history of what someone owns: `#/org/mae/skills/file~@own~what-you-own.md`.
- Conversations: `#/chat/<employee>/thread~<root run>`, or `#/chat/<employee>` for a new one. A run's
  old link, `#/run/<run>`, opens its conversation.
- Usage: `#/usage`. Older links still land somewhere: `#/analytics` and `#/activity/numbers` on Usage, any other
  `#/activity` on the Inbox's Archive.
- The Inbox: `#/inbox/<view>/<item>`, view `inbox`, `snoozed` or `archive`, item the id the Inbox gives an
  entry (`openInbox` in `src/lib/router.ts`). It opens that item once the Inbox reads the route.

| Thread or run | What it is |
|---|---|
| `plan-1` (Juniper) | Conversation; its reply `plan-2` streams live with tools, a hand-off to Otto, a sub-agent and a page |
| `billing-1` (Otto) | The hand-off, running |
| `slow-1` (Otto) | Conversation he answered: a reply waiting on you, naming a notes file that opens beside it |
| `refund-1` (Mae) | Conversation with a card proposing a company-page line |
| `pg-1` (Otto) | Report with a choice card and a link |
| `flaky-1` (Rafi) | Report with a list card, naming a plain-text log and a folder |
| `news-1` (Theo) | Report with two cards, a draft file and images |
| `triage-1`, `summary-1` (Mae) | A question card; news |
| `stats-1` (Theo), `close-1` (Ines) | A chore (sign in); a task only you can do |
| `mail-1` (Theo) | Blocked on a tool |
| `tidy-1` (Juniper) | A tidy proposing bigger changes |
| `tidy-2` (Theo) | A tidy whose proposal his reply `tidy-3` revised, back for your OK |
| `recon-3` (Ines) | A routine failing three times in a row |
| `board-1` (Juniper) | Snoozed until tomorrow |
| `welcome-1` (Mae) | Archived |
| `widget-2` (Rafi) | Waiting to start |

Sheets, the command menu and Inbox tabs open the way they do in the app (a click, or Ctrl+K).

What you do mostly works: replies, new conversations and Run now answer with a short streamed reply, cards are
answered, threads archive, approvals and settings save. It all resets on reload.

## Screenshots

```
node scripts/preview-shots.mjs [--out <dir>] [--only <text>] [--url <dev server>]
```

Every screen in the list at the top of the script, in light and dark, at 980 x 640 and 1600 x 1000, at 2x, named
`<area>--<screen>-<state>--<theme>--<w>x<h>.png`, with a `manifest.json` giving each shot's URL. `--only` reshoots the
shots whose file name contains the text and updates just those in the manifest. The browser clock is held at
Thursday 5 November 2026, 2:30 pm Sydney time (en-AU), so two runs pair up as before and after.

Beyond one shot per screen and state, the list covers onboarding pressed with a name
missing, the re-check passing, "Opening…", the create failing and the hand-off (its fields are found by label);
Settings' middle sections, the proxy, the phone not paired, pairing and paired, and a save in progress, saved and failed; the quiet, large, Inbox and live-work
states; the sidebar expanded at every size and with the macOS title bar's room; the update's confirm and the rail's
armed button; the palette finding nothing.

It reuses a dev server already serving this folder on port 1420, or starts one. It needs Google Chrome and
`playwright-core`: set `PLAYWRIGHT_CORE` to a `playwright-core` folder, or install it here with
`npm install --no-save playwright-core`. Nothing is added to this project's dependencies.

### In a pull request

A description can't show a picture that is only on your computer. Once the PR has a number:

```
scripts/pr-shots.sh <pr number> <image>...
```

It adds the pictures to the `pr-screenshots` branch of `origin` (never merged, created on first use) and prints a
Markdown image line for each one: paste those into the description. Name a pair so it reads as one
(`today-inbox.png`, `after-inbox.png`) and crop each to the part that changed. Shoot this preview only, never a real
office: the pictures stay in the repository.
