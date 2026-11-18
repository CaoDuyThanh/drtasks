# drtasks — design

Status: draft for approval · Date: 2026-11-17 · Owner: thach.hoang@robo-hi.vn

## 1. Intent

One person runs several interactive Claude Code chat sessions on one machine, each acting in a **role** (architect, designer, dev, tester, reviewer, …). drtasks is the coordination layer between them: a server that holds an agile-style backlog and **routes each work item to an idle session of the right role, waking that session automatically**. The person stays in each chat and can watch and talk to a session while it works.

Why: today every role session needs the person to copy tasks between chats by hand. The person wants to say "you are the dev" once, then let an architect session create work and have the right sessions pick it up on their own, without losing the ability to observe and steer.

The tool will be used to build itself (dogfooding). Success is judged by the points it completes, compared by the person against what they imagined.

## 2. Goals

- G1. Register an already-open interactive Claude Code session under a role, a name and a project, by telling it so in chat.
- G2. An idle registered session starts working by itself when a matching item is routed to it.
- G3. The person can read and talk to any session while it works (these are normal interactive chats, not headless workers).
- G4. Agile hierarchy and flow: Epic → Feature → User Story → Task, plus Bug; work items move todo → in progress → in review → done, with dependencies, an assignee role, a reviewer role, points and acceptance criteria.
- G5. Progress is shown as done points over total points, rolled up from Task/Bug to Story, Feature and Epic.
- G6. A read-only web UI shows everything, updating live.
- G7. Runs as a Rust server in Docker on the same machine as the sessions.

## 3. Non-goals and anti-goals

Non-goals:
- UI editing: the UI never creates, edits or assigns anything.
- Agents never create git branches or worktrees. The person creates and manages branches and working folders.
- No automatic reassignment of a stalled work item.
- Single machine only. No user accounts, no multi-user, no remote sessions.
- No permission-prompt relay. Each session's permission mode (for example auto mode) handles tool approvals.
- No fresh headless agents spawned by the server. Every worker is an interactive session the person opened.
- No dependence on Claude Code's "channels" preview feature in v1.

Anti-goals (would make it a failure even if it technically works):
- A session that silently stops listening and the person does not notice.
- A work item that is lost, silently dropped or double-assigned.
- A points total that does not match reality.
- Setup or babysitting that costs more than doing the work by hand.

What would make the person drop it is not known yet; learn by building.

## 4. Constraints

- Backend: Rust. Frontend: Vite. Deployment: Docker. (Fixed by the person.)
- Server and sessions run on the same machine; the server is reachable on localhost.
- Agents act only through Claude Code's normal tools. A wake-up works through a background command whose exit re-invokes the session (see 6.2). Verified by spike on 2026-11-17: a background wait wakes a fully idle interactive session.
- Claude Code exposes `CLAUDE_CODE_SESSION_ID` to subprocesses it launches (reported in Claude Code issues; to be verified in the first slice). No supported way found for a subprocess to read a session's display name (see 6.5).
- Open-source reuse is welcome for the UI. Vibe Kanban (Apache-2.0) was evaluated and rejected as a base: its core is spawning agents and creating worktrees itself and it has no hierarchy, points, reviewer or roles. Its UI packages may be read for ideas or have pieces copied.

## 5. Approaches considered

1. **Own server + background-wait CLI (chosen).** Rust server (axum, SQLite) and a Rust CLI, `drtasks`, that agents run. A session registers, then runs `drtasks wait` as a background command; when a task arrives the command exits and prints it, which re-invokes the session. Every CLI command ends its output with the next step to run, so the agent keeps re-arming. No flags, no org settings, no preview features. Trade-off: relies on the agent following the printed next step.
2. **Own server + TypeScript channel shim.** An MCP server launched with each session pushes tasks in via Claude Code channels. Sturdier push, but needs a launch flag and confirmation dialog each time, an org switch on Team/Enterprise plans, and depends on a research-preview API. Not chosen for v1; the server API is the same, so a channel client can be added later.
3. **Fork or reuse an existing project** (Vibe Kanban, MCP Agent Mail). Rejected: none model the hierarchy, points, reviewer flow or wake-up of an existing session, and Vibe Kanban's centre (spawning agents, creating worktrees) is the opposite of this design.

Decision (person's): approach 1; do not fork.

## 6. Design

### 6.1 Parts

- **Server** (Rust, axum, SQLite in a Docker volume). Single source of truth. HTTP API for the CLI and the UI, plus a live-update stream (SSE) for the UI.
- **CLI `drtasks`** (Rust, single binary). The only thing agents touch. Talks to the server on localhost, authenticated by one shared token read from an env var or config file.
- **UI** (Vite + React + TypeScript). Read-only. Reuses open-source building blocks (shadcn/ui, TanStack Table for the tree table, TanStack Query for data, a small chart library). Look and layout of the UI: the person will supply an example later; until then the three views in 6.7 are an assumption.
- **Role prompts**: editable files on the server host, one per role. `register` returns the role's prompt so a session learns its job without the person explaining it.

### 6.2 Waking an idle session

1. The person opens Claude Code in the right working folder and says, for example, "you are dev-1, a developer on project drtasks".
2. The agent runs `drtasks register --role dev --project drtasks [--name dev-1]`. The server records the session and returns the role prompt.
3. The agent runs `drtasks wait` as a background command (`run_in_background`). It holds a long-poll connection to the server and blocks.
4. When an item is routed to this session, the server answers the long-poll; the command prints the item and exits; Claude Code re-invokes the idle session with that output.
5. The agent confirms the branch with the person (6.4), works the item, reports with `drtasks complete`, and starts `drtasks wait` again.

Rules:
- The open `wait` connection is the server's signal that a session is alive and listening. A session with no open `wait` is shown as not listening.
- `wait` returns "no task, run wait again" after a bounded time (about 25 minutes) so the loop survives long idle periods; the agent re-runs it.
- Delivery is at-least-once with the server as the authority: an item is only considered started when the session calls `drtasks start` after the person's confirmation. An item pushed while no `wait` is open stays queued.
- Every CLI command prints a final line telling the agent what to run next (for example "now run: drtasks wait"). This is the main defence against an agent forgetting to re-arm.
- The CLI commands need to be pre-allowed in the session's permission settings (for example a `Bash(drtasks:*)` rule), otherwise a permission prompt stalls the pipeline. Exact rule syntax to be verified.

### 6.3 Work items and flow

Hierarchy: Epic → Feature → User Story → Task. Bug is a separate type, linked to the item it was found in.

- **Containers** (Epic, Feature, Story): have no assignee and are never routed to a session. Status and progress roll up from children. An epic is done when all children are done.
- **Work items** (Task, Bug): fields — title, description, parent, assignee role, reviewer role, **points** (number, the "evaluation point"/estimate), **acceptance criteria** (text, what the reviewer checks), dependencies (other work items), feedback per round, and the session currently holding it.
- **States**: `blocked` (has unfinished dependencies), `todo`, `awaiting confirmation`, `in progress`, `in review`, `done`, `stalled` (see 6.6).
- **Flow**: when the last dependency is `done`, a blocked item becomes `todo` and is routed to an idle session of its assignee role. `drtasks complete` (with feedback) moves it to `in review` and routes it to an idle session of the reviewer role. The reviewer approves (`done`) or rejects with comments (back to the assignee; the review round is counted and shown). An item waits in the queue when no idle session of the role exists.
- **Who creates what**: an architect session (or the person via an agent) creates containers and work items with `drtasks create`. A reviewer or tester creates Bugs. The UI creates nothing.
- Sessions of the same role may run in parallel. Each handles one item at a time; the next item goes to whichever same-role session is idle.
- **Progress**: done points / total points per container, rolled up through the hierarchy. Items with no points count as zero and are flagged in the UI.

### 6.4 Branch confirmation

The person creates branches and working folders and starts each dev session inside its own folder (one checked-out branch per folder, so parallel devs use separate folders or worktrees the person made). Before starting each item, the session checks the current branch (`git branch --show-current`) and asks the person in the chat to confirm, naming the branch and folder. Only after the person says yes does the agent call `drtasks start`, which moves the item to `in progress`. If the person says no, the agent calls `drtasks release` and the item returns to the queue for another session. The person can tell a session "no need to confirm anymore" for the rest of that session. This is a chat instruction to the agent; the server holds no state for it. After a restart the session asks again.

### 6.5 Session identity and names

- A session's identity is its Claude Code session ID (`CLAUDE_CODE_SESSION_ID`, to be verified), not its name.
- The display name defaults to the name the person gives at register, else the Claude Code session title if the CLI can read it, else a server-assigned name such as `dev-2`. The title lives in the session's transcript file as a `custom-title` entry; there is no documented API. The CLI may read and watch that file so a `/rename` updates the UI without action by the person (best-effort; the format is undocumented and may change). If reading the title fails, the server keeps the last known name. A name can also be changed explicitly with a CLI command.
- A restarted or resumed session that registers again under the same name takes over that identity, including its stalled item (6.6). Whether a resumed session keeps the same session ID must be tested in the first slice.

### 6.6 Stalled items

If a session holding an item disconnects (terminal closed, crash), the server marks the item `stalled` and shows which session held it and when the connection dropped. Nothing is reassigned automatically: the person decides, in chat, to tell a session to take it over or release it. The UI always shows the name of the session holding each in-progress or stalled item so the person knows whom to ask to continue. A session re-registering under the same name reattaches to its stalled item, ready for the person to say "continue".

### 6.7 UI (read-only, live)

Assumed until the person provides an example: (1) a tree/table of Epic → Feature → Story → Task with status, points and progress; (2) an item detail page with acceptance criteria, assignee/reviewer, dependencies, holder session, feedback and review rounds; (3) a sessions panel with role, project, name, state (idle / busy / awaiting confirmation / not listening) and held item; plus a total of done points. Live updates over SSE. No editing controls.

### 6.8 Security

The server listens on localhost only. The CLI sends a shared token so that no other local process can inject tasks (a pushed task goes straight to an agent that can run commands). Treat all task text as untrusted input inside the agents' context, as with any instruction source.

### 6.9 Routing, liveness and rules (calls made after the builder check — author's calls, open to correction)

**Liveness.** A session always has exactly one background `drtasks` command open: `wait` when idle, `hold <item>` while working an item (started because `drtasks start` prints "now run: drtasks hold T-42"). `hold` is a silent connection that the server treats as a heartbeat; `complete`/`release` ends it. If a holder's connection drops and does not return within a short grace period (about 60 s), the item becomes `stalled`. Unverified cost: `hold` ending may itself re-invoke the session with a no-op turn; if that is too noisy, fall back to an activity timeout (no CLI call from the holder for N minutes). A session with no open connection and no held item shows as "not listening" in the UI.

**Review.** Review uses the same path as work: the reviewer session gets the item, confirms the branch with the person (the reviewer reads the assignee's branch), calls `start`, then `approve` or `reject` with comments. `done` is reached only by approval. Every work item must have a reviewer role. A session cannot review an item it did itself. A rejected item goes back to the session that did the work if that session is listening; otherwise to any idle session of the assignee role. The review round count is stored and shown.

**Routing.** Every item belongs to a project (containers too; children inherit). Sessions only receive items from the project they registered for. Within a role the queue is FIFO by creation time, with an optional integer priority (higher first). If a role has no registered session, items for it stay queued and the UI flags "no session for role X".

**Dependencies.** Only within one project; cycles are rejected at creation. If a dependency is reopened (for example rejected after approval), dependents not yet started return to `blocked`; dependents already in progress are left running and flagged in the UI.

**Bugs and rollup.** A Bug is a child of the Story (or Task's Story) it was found in. It counts toward points and progress like a Task, so a Story's total can grow after it looked complete; an open Bug keeps its parent from being done. A container's status comes only from its children.

**Authorisation.** Trust-based in v1: one shared token, no per-role permission layer. The server enforces only integrity rules: only the holder can `complete`/`release`, a reviewer cannot be the assignee session, an item cannot be started by two sessions.

**Folders and branches.** `start` records the branch and folder the person confirmed, for display. The server flags two in-progress items on the same folder but does not block them. It does not manage folders.

**Networking and install.** The server container publishes one port bound to `127.0.0.1`. The `drtasks` CLI is a host binary that sessions run directly (not inside Docker). If `CLAUDE_CODE_SESSION_ID` is missing, the CLI falls back to a per-register random ID stored in a small file keyed by working folder; this is weaker for restart takeover, so name-based takeover (6.5) stays the main mechanism.

**Scale.** Assumed: dozens to a few hundred items, under 10 sessions, one machine.

## 7. Build order (dogfooding)

The first slice must be small enough to build by hand, then the tool runs its own backlog:

1. Server + SQLite + CLI with: register, wait, start, complete, create (Task/Bug and containers), review (approve/reject), dependencies, points and the rollup; Docker.
2. Minimal read-only UI: tree table with status and points, sessions panel.
3. From here the remaining work is tasks run through the tool itself: stalled handling, session-name auto-update, full UI views, role prompt editing, polish.

Task 0 (before building on the wake-up design): finish the spike tests — wake-up while the session is mid-turn (queued vs interrupting), typing to a session during a task, the Monitor tool as an alternative to re-arming, and the cost of `hold` ending. If the mid-turn wake-up is lost or interrupts badly, the fallback is approach 2 (channel shim) as a second client of the same server API; the server design does not change.

Other early verification tasks (first slice): session ID availability and behaviour on resume; the exact permission-rule syntax for allowing the CLI; behaviour when a task arrives while a session is mid-turn (queued vs interrupting) and whether typing to the session during a task works; the Monitor tool as an alternative to re-arming `wait`.

## 8. Left to the builder

Database schema and migrations; HTTP and CLI command shapes; exact wording of the printed next-step lines and of the role prompts; project and repo structure; the specific chart and tree libraries; UI visual design (pending the person's example); how to read and watch the session title file; wait timeout and token configuration details.

## 9. Open items

- Person to supply a UI example (look and layout).
- What would make the person drop the tool is unknown; revisit after the first week of use.
- The throwaway test code in `spike/` is not part of the build and should be deleted once the first slice replaces it.

## Addendum 2026-11-18

- **Self-contained image.** The server image contains the binary, the built web UI (Node build stage) and the role prompts. The only mount is the database volume at `/data`. Every release is `scripts/deploy.sh`; the architect deploys, developers never do.
- **Cancel.** `cancelled` is a terminal status. `POST /api/tasks/:id/cancel {reason, name?}` moves any not-done item to it, records a `cancelled` event (text = the reason, session = who) and answers `{task, cancelled: [ids]}`. A holder or reviewer loses the hold (`hold` ends with `cancelled`); the item is never handed out; cancelled work items are excluded from points and rollups; containers cancel their not-done descendants in one transaction; dependents stay blocked until their dependency is removed; there is no reopen. No migration (status is plain text; the reason lives in the event).
- **Branch.** The item field `branch` is the branch the implementer confirmed at `start` (`review_branch` for reviews). A "planned branch" set at creation was considered and dropped (T-29/T-30 cancelled): one field, one meaning.
