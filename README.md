<p align="center">
  <img src=".github/assets/banner.png" alt="OmegaStar" width="80%">
</p>

<h3 align="center">Build your $1B one-person company on the Claude Code you've already set up.</h3>

<p align="center">OmegaStar turns your Claude Code into a team of AI employees who work on a schedule and come to you only when they need you. I run my own company on it.</p>

<p align="center">
  <strong>Download:</strong>
  <a href="https://github.com/itsfutsy/OmegaStar/releases/latest">Mac</a> &middot;
  <a href="https://github.com/itsfutsy/OmegaStar/releases/latest">Windows</a> &middot;
  <a href="https://github.com/itsfutsy/OmegaStar/releases/latest">Linux</a>
  <br><sub>Free, open source and still in alpha. You'll need <a href="https://code.claude.com/docs">Claude Code</a> installed and signed in with a paid Claude plan or an API account.</sub>
</p>

<p align="center"><img src=".github/assets/hero.jpg" alt="The OmegaStar org chart: the owner at the top, and AI employees below with what each one is doing or when they work next" width="100%"></p>

## See it work

In this 71-second video a florist hires Juno to do sales and teaches them how to quote. Next morning Juno drafts a $720 wedding quote and asks if they can send it. The florist says yes from their phone.

I made up the shop and animated the app screens instead of recording them.

https://github.com/user-attachments/assets/a79dfbc0-bd3c-41ed-8a0c-51a515da93e0

## How it works

My AI CMO planned the whole OmegaStar launch inside OmegaStar. It handed the listings to the AI employee who does my SEO. I just approved what went out.

I tell them what I'd be happy with, then if something comes back a bit off I explain how I'd do it right there in the conversation.

Say you tell them refunds under $50 are fine from now on. They write that down in their refunds skill, which is just a file of instructions.

<p align="center"><img src=".github/assets/teach.jpg" alt="The owner says refunds under $50 are fine from now on, and the employee writes the rule into its refunds skill" width="100%"></p>

The files use the open [Agent Skills](https://agentskills.io) format so other coding agents can use them too.

Put people you work with on the org chart so your employees know who to ask about what. Nobody you add needs to install or sign up for anything.

Tell them what needs doing, how often and when to check with you first. They keep their own schedules, hand work to each other and bring questions and decisions to your Inbox.

Everyone starts on Supervised with Claude Code running in the background under your login with `claude -p`. When a command or tool needs permission you can choose Allow once or Always allow in your Inbox.

Browser control is on from the start and even on Supervised they can use Chrome without asking. That's your Chrome, signed in as you, so your bank and your email are in there too. You can turn it off under Settings on each employee's page.

After setup you can switch to Codex if you've installed its command line tool and signed in. If you want to approve things first, stick with Supervised on Claude Code. Autonomous never asks and neither does Codex.

## Quickstart

1. Install Claude Code and sign in, even if you plan to use Codex. Run `claude auth status` in a terminal and look for `loggedIn: true`.

2. Download the [latest release](https://github.com/itsfutsy/OmegaStar/releases/latest) for your computer.

   - **Mac:** `_aarch64.dmg` for Apple Silicon, M1 onwards, or `_x64.dmg` for Intel.
   - **Windows:** `-setup.exe`. I haven't signed it yet. If Edge says it "isn't commonly downloaded", hover over the download, click **...** and choose **Keep**. Click the arrow next to **Delete**, then **Keep anyway**. If you see "Windows protected your PC", click **More info**, then **Run anyway**.
   - **Linux:** `.AppImage`, tested on Ubuntu 24.04.

3. Open OmegaStar, fill in your company name, your name and your title, and turn on "Start OmegaStar at login". Expect a few permission requests at first.

4. Hire someone from a template like Chief of Staff. A conversation opens with an example task ready to edit and send.

I'd start with one employee and one job.

## On your phone

<p align="center"><img src=".github/assets/phone.jpg" alt="Two phone screens: the Inbox list, and a decision waiting for a yes" width="100%"></p>

The phone app needs a subscription, and that's basically how you support the project.

When someone needs you it'll come up on your phone. You can answer a question, let them use a tool or approve a hire.

To pair an iPhone or Android phone, scan the QR code in **Settings** on your computer. You get one phone per computer and the computer needs to be awake with OmegaStar running.

<a href="https://apps.apple.com/app/id6840424445"><img alt="Download on the App Store" src="https://toolbox.marketingtools.apple.com/api/badges/download-on-the-app-store/black/en-us?size=250x83" height="40" align="middle"></a>
<a href="https://play.google.com/store/apps/details?id=com.abramindustries.omegastar.phone"><img alt="Get it on Google Play" src="https://play.google.com/intl/en_us/badges/static/images/badges/en_badge_web_generic.png" height="60" align="middle"></a>

## FAQ

<details>
<summary><b>How is this different from OpenClaw, Hermes Agent or Paperclip?</b></summary>

OpenClaw and Hermes Agent are personal agents, each with their own runtime, tools and chat app connections for you to look after. Hermes Agent learns skills too. In OmegaStar you can open a skill, see each change and undo it.

Paperclip is a server with a dashboard for running an organisation of agents. OmegaStar is an app you open on your computer. Both work with Claude Code and Codex.

</details>

<details>
<summary><b>Is it safe to let them loose on my computer?</b></summary>

They run as you, so it's only as safe as what you let them do. OmegaStar doesn't sandbox employees on Claude Code.

Everyone has their own folder. If someone's Settings list extra folders, those count too. Even on Supervised, someone on Claude Code can read, change or delete anything in any of those folders without asking.

On Claude Code they can use tools you've already allowed in OmegaStar or Claude Code and your Chrome while browser control is on. OmegaStar's own tools never ask, so they can change their skills and schedules and hand work to someone else.

On Codex they never ask. Commands can read any file you can and use the internet. On Supervised they can only change files in their own folder, folders listed in Settings and temporary folders. Commands you've already allowed in Codex itself, MCP servers you've set up there and browser control can all get around that limit.

On either one, Autonomous lets them run commands anywhere on your computer without asking, including ones that delete data.

Browser control on Claude Code needs the Claude in Chrome extension and a paid Claude plan. An API account won't do. On Codex it needs the ChatGPT app and can also drive other apps on your Mac.

Under Settings on their page you can take back folders and tools you allowed in OmegaStar and turn off automatic skill cleanup. Anything you allowed in Claude Code or Codex itself you take back there.

</details>

<details>
<summary><b>What do I pay for? Can I use my existing plan?</b></summary>

The desktop app is free and open source. The phone app needs a subscription. And yes, you use the Claude or Codex plan you already pay for, on its terms.

For Claude Code see [Using it responsibly](#using-it-responsibly). For Codex check the terms of the account you're signed in with.

The sidebar shows how much of your limit you have left. When usage is high, employees put off cleaning up their skills.

</details>

<details>
<summary><b>Can I use my own Anthropic API key, Bedrock or Vertex?</b></summary>

Yes, for employees on Claude Code. Set it in Claude Code's own settings file, `~/.claude/settings.json`:

```json
{
  "env": {
    "ANTHROPIC_API_KEY": "your-key"
  }
}
```

For Bedrock or Vertex, put the variables from Claude Code's [Amazon Bedrock](https://code.claude.com/docs/en/amazon-bedrock) or [Google Vertex AI](https://code.claude.com/docs/en/google-vertex-ai) guide in the same `env` block. OmegaStar ignores a key or provider set only in your shell.

Those employees then use it instead of your Claude subscription, and usage is billed to that key or cloud account. Your own Claude Code sessions read the same file. Claude in Chrome and claude.ai connectors stop working, even if you stay signed in to Claude.

</details>

<details>
<summary><b>Can they use Slack, Jira, email or Teams?</b></summary>

Yes, through your command line tools and user-level MCP servers. On Claude Code with a Claude plan they get your claude.ai connectors too.

I've told them to only message people when they're stuck and follow up once at most. I can't promise they'll always stick to it.

If you want to approve messages first, put everyone on Supervised with Claude Code, turn off browser control and take back any permission that could send one, in OmegaStar and in Claude Code itself. Do it for everyone because they hand work to each other and someone on Autonomous or Codex could still send it. You approve the tool, not the exact message. Inbox only shows the start, so ask to see the draft first.

</details>

<details>
<summary><b>Will it touch my setup or send my data anywhere?</b></summary>

OmegaStar only changes your skills folder if you ask, and what employees read and write goes to Anthropic or OpenAI, or to your cloud provider if you use Bedrock or Vertex. On Vertex, some Claude models also require sharing it with Anthropic.

There's no OmegaStar account or telemetry. The app checks GitHub for updates.

If you pair a phone, it talks to your computer through my relay. Everything between them is encrypted end to end except the short title of each notification. That's the only part of your messages the relay can read. The relay also gets your phone's push token. Apple or Google can see the title too.

For employees on Claude Code, OmegaStar leaves out your personal skills and plugins by default. Employees on Codex can use yours.

To bring skills in, open **Skills** on an employee's page and choose **Import skills**. Your own skills folder only changes if you click **Make a company skill** or ask OmegaStar to move the originals you imported to the Trash.

</details>

<details>
<summary><b>Who shouldn't bother?</b></summary>

I built this for one person on one computer. I'd skip it if you want a general chatbot, sandboxed agents or something the whole team signs into.

Close the window and everyone keeps working from the tray. They stop if you quit OmegaStar or your computer sleeps or shuts down.

</details>

## Using it responsibly

Claude Code runs under your login, API key or cloud account, so the terms for that account and Anthropic's [Usage Policy](https://www.anthropic.com/legal/aup) apply. Use your own account. Don't share a login or run OmegaStar for other people on your subscription.

You're responsible for what your employees do with their tools, including messages they send to real people. If you want them to say they're AI, write that on your company page in the app.

Pro and Max limits assume ordinary individual use. For heavy or round-the-clock schedules I'd use Claude Code with API billing or a Team or Enterprise plan.

OmegaStar is an independent project. Neither Anthropic nor OpenAI is affiliated with it or endorses it. Claude and Claude Code are trademarks of Anthropic.

## Development

OmegaStar is a native desktop app. I used Rust and Tauri 2 for the backend. The React frontend runs in your operating system's own webview.

<details>
<summary><b>Build it yourself</b></summary>

You'll need stable Rust and Node.js 24 or later. On macOS install the Xcode Command Line Tools. On Windows get the MSVC C++ Build Tools with a Windows SDK and use PowerShell or cmd because the build fails in Git Bash.

```
git clone https://github.com/itsfutsy/OmegaStar.git
cd OmegaStar
npm ci
npm run tauri dev
```

`npm run tauri build` makes installers for your platform.

`npm run dev` runs a browser preview with a made-up office. Open http://localhost:1420 to see it.

To run the tests and build checks, start in the repo root.

```
npm test
npm run lint
npm run build

cd src-tauri
cargo test --locked
cargo clippy --all-targets --locked -- -D warnings
cargo build --locked
```

Your office is the folder where OmegaStar keeps its data. It's `~/Library/Application Support/OmegaStar` on macOS, `%APPDATA%\OmegaStar` on Windows or `~/.local/share/OmegaStar` on Linux.

Dev and dogfood builds use `OmegaStar-dev` and `OmegaStar-dogfood` alongside it, so they never touch your real office. Set `OMEGASTAR_DATA_DIR` to use another folder. Errors go to `omega.log` in there.

</details>

## Support and license

If OmegaStar saves you time, you can [buy me a coffee](https://buymeacoffee.com/futsy). Starring the repo and telling a friend helps too.

Copyright (C) 2026 Abram Industries Pty Ltd. Licensed under the [GNU Affero General Public License v3.0](LICENSE). Commercial licences without the AGPL's terms are available from Abram Industries ([abramindustries.com](https://abramindustries.com)).

<p align="center">
  <sub>Proudly sponsored by <a href="https://vibetyper.com/?utm_source=omegastar&utm_medium=readme&utm_campaign=sponsor"><img src="https://vibetyper.com/images/vibe-typer-logo.png" alt="" width="16" height="16" align="absmiddle"> <strong>Vibe Typer</strong></a></sub>
</p>

[![As seen on Open Source Alternatives](https://www.opensourcealternatives.to/badge-osa.svg)](https://www.opensourcealternatives.to)
