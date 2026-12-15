# Employee harnesses

An assignment starts when the office claims a queued run. A steer or a live card answer joins that assignment. A new task or a separate ordinary reply uses the employee settings in effect when the office claims it. Changing an employee's harness never migrates a running process.

## Execution settings

The claim transaction saves the harness, configured CLI override, selected model and effort (including routine overrides), and a ceiling on permissions in `run_execution`. A restart or limit retry keeps the row and advances its attempt number. Explicit Retry, retrying an approved block and automatic redelivery copy the settings to the new run ID. A held retry keeps its place ahead of subsequent turns of the same session.

The office intersects the saved permissions with current grants when launching, serving office tool calls and recovering. A new approval applies only in its stated scope. Credentials, provider login, automatic CLI discovery, provider defaults, employee instructions and skill contents are resolved when needed. A running CLI keeps the sandbox it launched with. A run from before this feature has no saved settings and captures them on its next claim.

## Provider boundary

The shared Rust harness module defines launch inputs, message encoding, normalized updates, the attempt lifecycle, skill receipts and the durable journal. Claude Code uses stream-json. The Codex bridge binds the parent using the response to turn/start and emits OmegaStar frames. Subagents contribute activity, file auditing and usage. Only a parent result can finish a turn.

A result can be followed by more work. The office checks pending message IDs and the process exit before declaring success. Recovery replays the current attempt from the saved byte offset and retains usage from completed segments. Both legacy transcripts and new frames are readable. Historical provider sessions remain with their provider. If Codex cannot validate a rollout, the opening message uses persisted office history and asks the employee to verify the state of irreversible actions.

## Skills and presentation

The employee role is supplied on every assignment. Claude receives it in its appended system prompt. Codex receives a native skill input or the full text if discovery cannot resolve the employee's file. Both providers can request nested instructions and referenced files with the authenticated office read_skill tool.

A delivery record means the role was supplied, a native skill invocation succeeded, or one agent received a contiguous set of pages of one file version. The last page must report a null next offset. Discovery, shell commands and incomplete reads provide no such evidence. Delivery alone cannot establish that the employee performed the procedure. Test the required outputs separately.

Conversation text keeps progress, warnings, decisions and answers in order. Expand the work line to see tool activity, subagents and loaded procedures. Run diagnostics inside it lists attempts, harnesses, sessions and reported models. Provider stderr remains in the local run directory.

## Verification

Run the deterministic gates from the repository root with Node 24 or later and the project's Rust toolchain.

```sh
npm ci
npm test
npm run lint
npm run build
cd src-tauri
cargo test --locked
cargo clippy --all-targets --locked -- -D warnings
cargo build --locked
```

The optional acceptance test uses real model calls and creates a temporary office per provider. Use isolated authenticated CLI profiles. Set CODEX_HOME and CLAUDE_CONFIG_DIR to those test profiles. OMEGASTAR_TEST_CODEX and OMEGASTAR_TEST_CLAUDE can select specific CLI executables. From the Rust directory after building, run the following on macOS or Linux.

```sh
OMEGASTAR_TEST_BRIDGE="$PWD/target/debug/omega-star" \
  cargo test --locked isolated_live_procedures -- --ignored --nocapture
```

The test checks the nested routing codes, an instruction beyond the first page, the saved calculation, a separate progress update, the thread title and the absence of the procedure body from the activity transcript. Use synthetic data for new fixtures and keep CLI profiles, transcripts and office databases out of source control.
