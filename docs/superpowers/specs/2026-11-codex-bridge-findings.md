# Codex bridge: findings from the app-server spike (T-65)

Written for: the architect and developers who will build the Codex bridge.
Status: spike result. The protocol is experimental and was observed on this machine only.

## Summary

- **Recommendation: use the app-server (JSON-RPC over WebSocket on the daemon's Unix socket), not the CLI fallback.**
  The app-server gives a turn id on start, `turn/started` and `turn/completed` events with a status, per-turn token usage, and approval requests. Together these are enough to prove that a delivery started a turn. `codex queue` cannot prove that.
- Biggest trap: **`turn/start` on a busy thread is not rejected or queued. It is injected into the running turn and returns that turn's id.** The bridge must check thread status before sending and must treat "returned turn id equals the already-running turn id" as *not started*.
- Biggest blocker: **`thread/resume` is refused when another client is already the writer of the thread** (`already has an active writer`). The bridge can only deliver to threads no other Codex client has open. This needs an architect decision (see Blockers).
- The protocol is marked experimental, and the installed CLI (0.166.0) differs from the running daemon (0.170.0). Pin versions and check the schema at startup.

## Environment observed

- `codex-cli 0.166.0` on PATH (`~/.nvm/.../bin/codex`).
- Managed daemon running: `codex app-server daemon version` →
  `{"status":"running","managedCodexVersion":"0.170.0","socketPath":"/home/singularity/.codex/app-server-control/app-server-control.sock","cliVersion":"0.166.0","appServerVersion":"0.170.0"}`
- The socket path is a symlink to `/tmp/codex-daemon-1000/<hash>`. The daemon also has a `daemon-updater.sock`.
- Other Codex clients are running on the same home (the VS Code extension runs its own `codex app-server` processes, and a TUI is open). This matters for the writer conflict below.
- Protocol schema generated with `codex app-server generate-json-schema --out <dir>` (into the scratchpad, not the repo).

## 1. How a host connects

- Transport: the control socket speaks **WebSocket**, not raw JSON lines. A raw JSON line sent to the socket closes the connection with no reply. A plain HTTP GET gets no reply. A WebSocket upgrade gets `101 Switching Protocols`.
- `codex app-server proxy --sock <path>` is documented as "proxy stdio bytes to the control socket". Sending a valid upgrade request plus one frame into it returned **no bytes** within 3 s. It is not usable from this check, so the prototype connects to the socket directly.
- `codex app-server daemon version` reports whether the daemon is `running` and the `socketPath`. `daemon start|restart|stop|bootstrap` exist; **not run** (they would disturb the running daemon).
- Handshake that works (observed):
  ```
  → {"jsonrpc":"2.0","id":1,"method":"initialize","params":{"clientInfo":{"name":"drtasks-spike","title":"x","version":"0.0.1"},"capabilities":{"experimentalApi":true}}}
  ← {"id":1,"result":{"userAgent":"codex-tui/0.170.0 ...","codexHome":"/home/singularity/.codex","platformFamily":"unix","platformOs":"linux"}}
  → {"jsonrpc":"2.0","method":"initialized","params":{}}
  ```
- Prototype: `spike/wsclient.py` (stdlib only, masks client frames, answers pings) and `spike/lifecycle*.py`.

## 2. List, resume, start a turn

- `thread/loaded/list` → `{"data":["<id>", ...],"nextCursor":null}` (threads loaded in the daemon).
- `thread/list {"limit":3,"sortKey":"updated_at"}` → entries with `id`, `cwd`, `model` (e.g. `gpt-6.1-terra`), `reasoningEffort` (e.g. `high`), `status` (`{"type":"idle"}` or `notLoaded`), `preview`, `name`, `gitInfo` (null on the listed threads), `environments`.
- `thread/read {"threadId", "includeTurns"}` works for persisted threads. It **fails for ephemeral threads when `includeTurns` is true**: `ephemeral threads do not support includeTurns`.
- `thread/start {"cwd","ephemeral":true,"approvalPolicy","sandbox"}` → `{"thread":{"id",...,"status":{"type":"idle"}}}`, and emits `thread/started`.
- `thread/resume {"threadId", "excludeTurns"}` on a real thread that is `notLoaded` **failed** with `thread <id> already has an active writer`. See Blockers.
- `turn/start {"threadId","input":[{"type":"text","text":"...","text_elements":[]}]}` on an **idle** thread → `{"turn":{"id":"<uuid>","status":"inProgress",...}}` immediately, then `turn/started`, `item/started` (userMessage), agent deltas, `item/completed`, `thread/tokenUsage/updated`, `thread/status/changed` (idle), `turn/completed`.
  Observed: the turn id returned by the response equals the `turn.id` in `turn/started` and `turn/completed`.
- `turn/start` on a thread that is not loaded or does not exist: `thread not found: <id>` (no rollout). Not tested on an existing not-loaded persisted thread (see Not tested).

## 3. Events that tell us what happened

| Event | What it tells us |
|---|---|
| `turn/started` `{threadId, turn{id,status:"inProgress"}}` | A turn really started. Its `turn.id` must match the id returned by `turn/start`. |
| `thread/status/changed` `{threadId, status}` | `status.type` is `notLoaded`, `idle`, `active` (with `activeFlags`), or `systemError`. `activeFlags` includes `waitingOnApproval` and `waitingOnUserInput`. Observed `active` with `[]` at turn start, `active` with `["waitingOnApproval"]` during an approval, and `idle` at the end. |
| `turn/completed` `{threadId, turn{id,status,error,durationMs,...}}` | `status` is `completed`, `interrupted`, `failed` or `inProgress`. Observed `completed` and `interrupted` (after `turn/interrupt`). `failed` is in the schema (`TurnError{message, codexErrorInfo, additionalDetails}`) but was **not triggered**. |
| `error` `{error: TurnError, threadId, turnId, willRetry}` | Errors during a turn. `willRetry` tells us whether it continues. Not triggered in the spike. |
| `serverRequest/resolved` `{threadId, requestId}` | An approval request was answered. |

Ack rule: a delivery is confirmed when `turn/started` arrives for the **turn id returned by `turn/start`** and that turn id was not already running before the send.

## 4. Busy, down, and accepted-but-failed cases

**Busy thread (tested twice, consistent):**
- Thread `active` (a turn `Count from 1 to 40` running). A second `turn/start` ("Say BETA.") returned `err: null` and **the running turn's id**. `same_as_running: true`.
- The second message appeared as a `userMessage` item under that **same running turn**. It was injected into the running turn. No new turn started and no `turn/started` was sent for it.
- Consequence: `turn/start` is not a safe "deliver if idle" call. Use the status check first. To steer on purpose use `turn/steer {threadId, expectedTurnId, input, clientUserMessageId}` (schema only; not exercised).
- `thread/queue/changed` exists (schema: only `threadId`). It was not observed during the spike.

**Interrupt (tested):** `turn/interrupt {threadId, turnId}` → response `{}`. Then `thread/status/changed` idle and `turn/completed` with `status: "interrupted"`. Use it to end a runaway turn.

**Daemon down (tested, the cases a bridge will see):**
- Socket file missing: `FileNotFoundError` (ENOENT) on connect.
- Socket file exists with no listener (stale): `ConnectionRefusedError` (ECONNREFUSED).
- Real daemon stopped mid-turn: **not tested** (would stop the user's daemon). Treat as "unreachable"; the bridge must reconnect and re-read thread status.

**Errors seen (JSON-RPC `error.code -32600`):**
- `no rollout found for thread id <id>` for `thread/resume` on an unknown id.
- `thread not found: <id>` for `turn/start` on an unknown id.
- `thread not loaded: <id>` for `thread/read` on an unknown id.
- `thread <id> already has an active writer` for `thread/resume` on a persisted thread that another client holds.

**Accepted but resume fails:** not observed as a separate case. In every test the thread was already loaded or the id was unknown. The writer-conflict error on resume is the closest case; treat it as "accepted: no, not delivered".

## 5. Approvals and working directory / branch

**Approvals (tested with `approvalPolicy: "on-request"`, `sandbox: "read-only"`):**
- The server sends a **request** (it has an `id`) `item/commandExecution/requestApproval` with params: `threadId`, `turnId`, `itemId`, `approvalId`, `command` (e.g. `/usr/bin/zsh -lc 'echo hi > approval_probe.txt'`), `cwd`, `commandActions`, `reason`, `kind`, `environmentId`, `startedAtMs`, plus optional `networkApprovalContext`, `proposedExecpolicyAmendment`.
- Thread status showed `active` with `activeFlags: ["waitingOnApproval"]` while it waited.
- The bridge answered `{"id":<same id>,"result":{"decision":"decline"}}`. The command item became `status: "declined"`, `serverRequest/resolved` came, the model reported the command was rejected, and the turn completed normally. The file was not created.
- Other decisions in the schema: `accept`, `acceptForSession`, `acceptWithExecpolicyAmendment`, and more. The bridge can surface the request to drtasks (it has the command and cwd) and answer later. Our server has to keep the JSON-RPC request id until the person answers.
- Dynamic/user-input requests also exist: `item/tool/requestUserInput`, `mcpServer/elicitation/request`, `item/permissions/requestApproval`. Not exercised.

**Working directory and branch:**
- The working directory is chosen at `thread/start {"cwd"}` (and per turn with `turn/start {"cwd"}`, schema only). Thread objects report `cwd` and `environments: [{environmentId, cwd, runtimeWorkspaceRoots}]`.
- `gitInfo` is on the thread object. It was `null` on every thread listed in `thread/list`; none of those cwds was checked as a git repo, so this does not prove the field stays empty for repos.
- **Not verified:** the branch name for a thread inside a real git repo (`gitInfo` in a repo). The bridge should check this before delivering work, since drtasks requires the person to confirm folder and branch.

## 6. Usage and model

- `thread/tokenUsage/updated {threadId, turnId, tokenUsage{ total, last, modelContextWindow }}`. Each breakdown has `inputTokens`, `cachedInputTokens`, `cacheWriteInputTokens`, `outputTokens`, `reasoningOutputTokens`, `totalTokens`.
  Observed for a short turn: `last` = input 17663, cached 17408, output 17, reasoning 0; `modelContextWindow` = 475000.
- Model and effort: `thread` objects carry `model` and `reasoningEffort`. `thread/resume` also returns `model`, `reasoningEffort`, `modelProvider`, `cwd` and `sandbox`.
- `account/rateLimits/updated` arrives with each turn (`primary`, `secondary` windows with `usedPercent`). The bridge can show these too.

## 7. The CLI fallback `codex queue --thread <id> --message <text> [--resume]`

- Per its help: queues a message for an existing session, "queued messages use the thread's model", and `--resume` "tries to resume the thread on the local daemon. A failed resume produces a warning and the command still succeeds."
- **Conclusion: the exit status does not tell us a turn is running.** A `--resume` failure is only a warning. The only event that might show a queue change is `thread/queue/changed`, which carries only `threadId`.
- **Not tested** against a real thread, to avoid writing a message into the user's sessions. It is not usable for ack. The fallback is not recommended.

## Recommended message flow for the bridge

1. **Reachable / register.** Read `socketPath` from `codex app-server daemon version`. Open the WebSocket to it, send `initialize` and `initialized`. Success = reachable. `ENOENT`/`ECONNREFUSED`/a daemon status other than `running` = unreachable (report it, retry).
2. **Find the session's thread.** Use the thread id stored for the drtasks session. Check it with `thread/read {includeTurns:false}` (or `thread/loaded/list`) for `status` and `cwd`.
3. **Wait for work.** Keep the connection open. Do not poll. Watch `thread/status/changed` for idle/busy.
4. **Deliver** only when `status.type == "idle"`. Send `turn/start {threadId, input:[text], cwd?}` and keep the returned `turn.id` as the delivery id.
5. **Ack.** The delivery started when `turn/started` arrives with that `turn.id` (and it was not the already-active turn). If `turn/start` returns an id that was already active, the message was injected: record it as not started and retry after idle.
6. **Track.** Until `turn/completed` with the same `turn.id`, the status is `completed`, `interrupted`, or `failed`. Show `thread/tokenUsage/updated` if wanted. Approvals arrive as server requests: surface them, answer with `decision`, and wait for `serverRequest/resolved`.
7. **Report reachable** again on reconnect and on every thread change.

Message flow with two clients in play: the bridge is one writer among several. The writer conflict below is what it must handle.

## Blockers and risks

1. **Writer conflict (blocker for delivery to open threads).** `thread/resume` on a persisted thread returned `already has an active writer`, while the thread was listed as `notLoaded`. Another Codex client (VS Code or a TUI on this machine) holds it. Options for the architect: deliver only to threads that are not open elsewhere; ask the person to close the other client; or have the bridge own its own threads only. Not resolved by this spike.
2. **Injection on busy threads.** Sending to a busy thread silently joins the running turn. Handled by the status check and by the id rule above. A bug here causes lost or merged work.
3. **Experimental protocol.** The protocol and the app-server are marked experimental. Method names and fields changed between versions in the schema (for example `thread/turns/list` replacing full hydration, `excludeTurns`). Pin the version and fail with a clear message when the schema differs.
4. **Version skew.** CLI 0.166.0 generated the schema; the daemon runs 0.170.0. The probes worked on 0.170.0, but the bridge should use the schema from the same version as the daemon (`codex app-server generate-json-schema` after an upgrade).
5. **Ephemeral threads are not resumable and reject `includeTurns`.** The bridge threads must be persisted (`ephemeral: false`) to survive a daemon restart. **Not tested** (see below).
6. **Side effects of the spike.** Four throwaway ephemeral threads were started in the running daemon, and about a dozen short model turns ran on the person's account (several were the deliberate busy/interrupt/approval probes). No rollout files were written to `~/.codex/sessions` (checked). The ephemeral threads stay in the daemon's memory until it restarts.

## Not tested (and why)

- `turn/start` on an existing persisted thread that is `notLoaded` (would run a real turn on a user session).
- A turn that ends with `status: "failed"` and an `error` notification with `willRetry`.
- Daemon stopped while a turn runs.
- Persisted (`ephemeral: false`) thread creation and resume after a daemon restart.
- `turn/steer`, `thread/queue/changed` with real data, `item/tool/requestUserInput`.
- Branch reported in `gitInfo` inside a git repo.
- `codex queue --resume` on a real thread.

## Evidence

Logs and prototype in the gitignored `spike/` folder:

- `spike/lifecycle1.log`: first lifecycle run (idle turn, injected turn, error cases).
- `spike/lifecycle2.log`: approval request, decline, error messages, writer conflict, daemon-down error. Note: the busy and interrupt parts of this log are incomplete (the client dropped notifications). `lifecycle3.log` replaces them.
- `spike/lifecycle3.log`: clean idle, busy-injection and interrupt run with turn-specific checks.
- `spike/wsclient.py`: the stdlib WebSocket client used by all probes. Set `CODEX_APP_SERVER_SOCK` to override the socket path.

No production code or dependency was added to the repo. The only tracked change is this note.
