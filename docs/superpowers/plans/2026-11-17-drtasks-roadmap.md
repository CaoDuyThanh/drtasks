# drtasks roadmap (architect's backlog)

Source of truth for scope: `docs/superpowers/specs/2026-11-17-drtasks-design.md`. Slice 1 (server, CLI, Docker, README) is done. Work items are queued through the tool itself, in waves, so each wave is reviewed (approve/reject) before the next builds on it. `dev-1` takes them in FIFO order; a rejected task returns to the front. After each approved server or CLI change the architect runs `scripts/deploy.sh` / `scripts/build-cli.sh`.

Rules for every task: failing test first; `scripts/cargo.sh test --workspace` and `scripts/e2e.sh` green; no commit (the person commits when the product is stable); report with `drtasks complete`.

## Wave 0 (in flight)
- T-1 README (done, 2 pts)
- T-2 CLI must not panic on broken pipe (1 pt)

## Wave 1 — hierarchy backend core
- T-3 Friendly defaults and agent-oriented help: optional `--project` (git folder name), "how to join" in `--help` (2 pts)
- T-4 Item kinds (epic, feature, story, task, bug), parent links, DB migrations via `PRAGMA user_version` (3 pts)
- T-5 Rollup: computed container status and done/total points (3 pts)
- T-6 Markdown convention for task text: prompts, `create --help`, README (1 pt)
- T-7 Project default must be the main repo folder, not the worktree folder (found by dev-1 in T-3; host git is 2.25.1, no `--path-format`) (1 pt)
- T-9 Routing controls: optional `agent` pin (only that session gets the task), `assign` command, `priority` (3 pts) — person's requirement, needed for parallel agents (backend vs frontend). Until it ships, queue order is creation order and any idle session of the role takes the next task.
- T-8 Tags on items: labels (not inherited, no routing effect), `task_tags` table via the migration runner, `tag` command, filters, history events (2 pts) — person's requirement. UI follow-up: tag chips on cards and rows, tag filter in the tree, kanban and Gantt views.

## Wave 2 — workflow rules
- Bugs under stories: counts in rollup, open bug blocks parent done (2 pts)
- Dependencies and `blocked` state, cycle rejection, reopen rules (3 pts)
- Reviewer role routing: reviewer sessions receive in-review items, confirm branch, approve/reject; not the assignee session; rejection goes back to the same session if listening (5 pts)
- `hold` heartbeat, `stalled` state, same-name re-register takeover (5 pts)
- Session identity (`CLAUDE_CODE_SESSION_ID`), session-name auto-update from the session title, rename command (3 pts)
- (moved into T-9: agent pin + priority.) Remaining: flag roles that have no registered session in list/UI (1 pt)
- `wait` keeps polling inside the CLI instead of waking the agent every ~25 minutes (investigate how long background commands live first) (2 pts)

## Wave 3 — global tool and UI
- `drtasks mcp`: MCP server (stdio) wrapping the API for non-blocking commands, with `instructions`; `wait` stays a background CLI command (5 pts)
- UI backend: read-only endpoints for the UI without token (server is localhost-only; writes still need the token), SSE `/events` stream, static file serving, Docker multi-stage build with a Node stage (5 pts)
- UI: tree table Epic → Feature → Story → Task with status, points, progress bars (5 pts)
- UI: task detail (acceptance, assignee/reviewer, dependencies, holder, feedback per review round) (3 pts). Description, acceptance, feedback and review comments are rendered as MARKDOWN (person's requirement) with a markdown library plus sanitising: task text is untrusted agent input, so no raw HTML, no scripts, links open with rel="noopener noreferrer"; test it with a `<script>`/`onerror` payload. Convention for writing markdown is set earlier by the "Markdown convention" task (wave 1).
- UI: sessions panel, total done points, live updates (3 pts)
- Backend: timeline fields for the Gantt (first_started_at, completed_at derived from the event history; optionally planned start_date/due_date, pending the person's answer) (2 pts)
- UI: kanban view, read-only: columns by status (todo, awaiting_confirmation, in_progress, in_review, done, blocked), cards with kind/title/points/holder/review rounds, filters by project/role/epic, grouping by role or session; plain components, no dnd library (3 pts) — person's requirement
- UI: Gantt view: rows follow the tree (container rows span their children), bars from first start to completion (or now), dependency arrows, optional planned bars; open-source MIT/Apache chart component (evaluate frappe-gantt vs gantt-task-react: maintained? tree + dependencies?) (5 pts) — person's requirement
- Docs, e2e coverage of hierarchy/dependencies/review, final cleanup (3 pts)

## Status (updated 2026-11-17, after T-9)
Done: T-1 to T-9 (slice 1, README, broken pipe, friendly defaults, kinds + parents + migrations, rollup, markdown convention, worktree-safe project default, tags, agent pin + priority). Bugs under stories are covered by T-4 (kind `bug`, parent story) and T-5 (counted in rollup, an open bug keeps its parent from `done`); only the `found_in` reference is added in T-11.

Queued and pinned (parallel, backend vs UI):
- `dev-1` backend: T-10 dependencies + computed `blocked` (3), T-11 reviewer routing (5), T-12 liveness: hold, stalled, takeover (5), T-13 session identity + auto display name (3).
- `dev-2` UI (all in `ui/` plus `server/src/ui.rs`): T-14 platform: read-only API, SSE, static serving, Vite app in Docker (5), T-15 backlog tree (5), T-16 kanban (3), T-17 task detail with markdown (3), T-18 sessions panel, header, resilient live connection (3).

Update (after T-20): done also T-16 kanban, T-17 task detail, T-19 status/stalled v2 (pick = in_progress, ping + `drtasks progress`, stalled only after an unanswered ping), T-20 `drtasks mcp`. Deployment changed: the UI is mounted from `ui/dist` and released with `scripts/deploy-ui.sh`; the server image no longer builds the UI. Queued: T-18 sessions panel (dev-2), T-21 UI adapts to status v2 (dev-2), T-22 timeline fields for the Gantt (dev-1), T-23 Gantt view (dev-2, depends on T-22), T-24 documentation (dev-1, depends on T-22). Gantt shows ACTUAL timeline only (planned dates not requested; design leaves room).

Still to queue / open: `wait` keeps polling inside the CLI instead of waking the agent every ~25 min (2; needs an investigation of how long background commands live), flag roles without a session in the CLI (1; the UI shows it in T-18), restyle per the person's UI example, anything the person asks for.

Open input from the person: a UI example (look and layout); planned dates for the Gantt (yes/no).

Update (2026-11-18): all of T-1 to T-28 done. New requirement from the person: optional `branch` field on every item. Queued T-29 (dev-1: migration 9, create/branch command, API, MCP, prompts, docs) and T-30 (dev-2: UI show and filter, depends on T-29). Migration 9 needs a database backup before deploy.

Update (2026-11-18, person's rule): the container is self-contained. The Dockerfile has a Node stage that builds the UI and copies `prompts/` into the image; compose mounts only the database volume. `scripts/deploy-ui.sh` is gone: every release is `scripts/deploy.sh`. This replaces the earlier bind mounts of `ui/dist` and `prompts/`. Also queued: T-29/T-30 (branch field) turned out to exist already (`branch` = confirmed at start) and are to be cancelled once T-31 (cancel feature) ships.

Update (2026-11-18): the person closed both open inputs: the current UI look is good (no example will be sent, no restyle task), and the Gantt shows the ACTUAL timeline only (no planned dates). Done since the last update: T-29/T-30 cancelled (branch already existed), T-31 cancel, T-32 notes and always-listening prompts, T-33 paging, T-39 column chooser, T-40 search, T-41 sorting, T-42 issue link, T-43 edit, T-51 attachments (migration 12). Open: T-55 (flaky timing test); the person's own steps (commit, MCP registration).
