# drtasks Slice 1 (minimal usable core) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A deployed server plus a `drtasks` CLI so that a person can open a Claude Code chat, tell it "you are dev-1", have an architect (this session) create a task, and have the idle dev session wake up, confirm the branch, implement, report, and be reviewed (approve/reject) — all through the tool.

**Architecture:** One Rust workspace with three crates: `types` (shared serde structs), `server` (axum + SQLite, long-poll `wait`), `cli` (`drtasks`, blocking HTTP via ureq). Server runs in Docker (`docker compose up -d --build`), bound to `127.0.0.1:8787`. The CLI is a static host binary. Every CLI command ends with a `next:` line telling the agent what to run.

**Tech Stack:** Rust (axum 0.7, tokio 1, rusqlite with `bundled`, serde/serde_json, clap 4 derive, ureq 2 with `default-features = false`), Docker/Compose.

**Spec:** `docs/superpowers/specs/2026-11-17-drtasks-design.md` (this plan implements a subset; see "Slice scope").

## Slice scope

In: sessions (register / re-register same name), flat tasks (project, title, description, acceptance, assignee role, optional points), FIFO routing by role+project to a session with an open `wait`, branch-confirmation hand-off (`awaiting_confirmation` → `start`), `complete` → `in_review`, manual `approve`/`reject` by anyone with the token, task event history, list/show/sessions, Docker + deploy script, role prompts, e2e smoke script.

Deferred (become tasks run through the tool later): UI, Epic/Feature/Story hierarchy and rollup, Bugs, dependencies, reviewer-role routing, `hold` liveness and `stalled`, session-name auto-update, `CLAUDE_CODE_SESSION_ID` identity, per-role permissions.

## Global Constraints

- Language: Rust for server and CLI; Vite UI is out of this slice. Deployment: Docker; server reachable only on `127.0.0.1` (compose publishes `127.0.0.1:8787:8787`).
- Host Rust is 1.74.1 (too old for current crates): ALL cargo commands run through `scripts/cargo.sh` (Docker, image `rust:1-bookworm`). Do not rely on host `cargo`.
- Host is Ubuntu 20.04 (glibc 2.31): the CLI must be a static musl binary (`x86_64-unknown-linux-musl`).
- Auth: every `/api/*` request needs `Authorization: Bearer <DRTASKS_TOKEN>`; `GET /health` is open. CLI reads `DRTASKS_TOKEN` env, else file `~/.config/drtasks/token`; URL from `DRTASKS_URL`, default `http://127.0.0.1:8787`.
- Server env: `DRTASKS_TOKEN` (required), `DRTASKS_DB` (default `/data/drtasks.db`), `DRTASKS_PROMPTS` (default `/prompts`), `DRTASKS_BIND` (default `0.0.0.0:8787`), `DRTASKS_WAIT_SECS` (default `1500`).
- Task ids: JSON string `T-<n>`; statuses exactly: `todo`, `awaiting_confirmation`, `in_progress`, `in_review`, `done`.
- Session commands take `--name <session>`. Every CLI command's last output line starts with `next:`.
- A session never receives a second task while it holds one (`awaiting_confirmation` or `in_progress`).
- **Review gate before commit (person's rule):** the implementer does NOT commit. Every "Commit" step below is done by the person only after the architect has reviewed the task and approved it. The implementer stops after the verification step and reports (summary, files, last lines of verification output, deviations); commit is the last item of each task's checklist and happens after review.
- Commit messages end with the line: `Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>`.

## Review Focus

- Server restarted (redeploy) while a task is `awaiting_confirmation` or sessions are waiting: the task must be re-delivered on the session's next `wait`, never lost or given to another session. (Task 2 test)
- Two idle same-role sessions waiting, one task created: exactly one receives it. (Task 3 test)
- Task text with newlines, quotes, unicode and 20 KB length survives create → wait → CLI output intact. (Task 3 + Task 4 tests)
- `start`/`complete`/`release` by a session that does not hold the task, unknown task ids, wrong state: 4xx with a plain message, state unchanged. (Task 2 + Task 3 tests)
- Missing or wrong token, server down, unknown session name on `wait`: CLI prints a clear message and a `next:` line instead of a stack trace. (Task 4 tests)

---

### Task 1: Workspace scaffold, git, Docker-based cargo

**Files:**
- Create: `Cargo.toml` (workspace members `types`, `server`, `cli`), `types/Cargo.toml`, `types/src/lib.rs`, `server/Cargo.toml`, `server/src/main.rs`, `cli/Cargo.toml`, `cli/src/main.rs`, `.gitignore`, `scripts/cargo.sh`
- Modify: none

**Interfaces:**
- Produces: `scripts/cargo.sh <cargo args>` runs cargo in `rust:1-bookworm` with the repo mounted at `/work`, `CARGO_HOME=/work/.cargo-home`, as the host uid/gid.

- [ ] **Step 1:** `git init` in the project root; `.gitignore` ignores `target/`, `.cargo-home/`, `.env`, `spike/`. Initial commit includes `docs/`.
- [ ] **Step 2:** Create the three crates (empty `main`/`lib` that compile) and `scripts/cargo.sh` (executable).
- [ ] **Step 3: Verify** — Run: `scripts/cargo.sh build --workspace` Expected: exit 0. Run: `scripts/cargo.sh test --workspace` Expected: exit 0, 0 tests.
- [ ] **Step 4: Commit** `chore: workspace scaffold`.

### Task 2: Shared types and the database layer

**Files:**
- Create: `types/src/lib.rs`, `server/src/lib.rs` (declares `pub mod db;`), `server/src/db.rs`
- Test: `server/src/db.rs` (`#[cfg(test)] mod tests`, uses `Db::open(":memory:")`)

**Interfaces:**
- Produces in `types`: `Task { id: String /*"T-n"*/, project, title, description, acceptance, assignee_role: String, points: Option<f64>, status: String, holder: Option<String>, worker: Option<String>, branch: Option<String>, folder: Option<String>, created_at: String, updated_at: String }`, `TaskEvent { at: String, kind: String, session: Option<String>, text: Option<String> }`, `Session { name, project, role: String, last_seen: String }`, `NewTask { project, title, description, acceptance, assignee_role: String, points: Option<f64> }` — all `Serialize + Deserialize + Clone + Debug`.
- Produces in `server::db`: `pub struct Db`; `pub enum DbError { NotFound(String), Conflict(String), Invalid(String), Sql(rusqlite::Error) }` (`Display` gives the plain message); and on `Db`:
  - `open(path: &str) -> Result<Db, DbError>` (creates schema: tables `sessions`, `tasks`, `task_events`)
  - `register(&mut self, name: Option<&str>, project: &str, role: &str) -> Result<Session, DbError>` (no name → `<role>-<n>`, first unused; same name again updates project/role and keeps held tasks)
  - `create_task(&mut self, new: NewTask) -> Result<Task, DbError>` (status `todo`; empty title/project/role → `Invalid`)
  - `claim_for(&mut self, session: &str) -> Result<Option<Task>, DbError>` (unknown session → `NotFound`; returns the session's own `awaiting_confirmation` task if any; `None` if it holds an `in_progress` task; else atomically assigns the oldest `todo` task with same project and `assignee_role == session.role`, sets `holder`, `worker`, status `awaiting_confirmation`)
  - `start(&mut self, id: &str, session: &str, branch: &str, folder: &str)`, `complete(&mut self, id, session, feedback: &str)`, `release(&mut self, id, session)`, `approve(&mut self, id, comment: Option<&str>)`, `reject(&mut self, id, comment: &str)` — each `-> Result<Task, DbError>`
  - `list_tasks(&self, project: Option<&str>, status: Option<&str>) -> Result<Vec<Task>, DbError>`, `get_task(&self, id: &str) -> Result<(Task, Vec<TaskEvent>), DbError>`, `list_sessions(&self) -> Result<Vec<Session>, DbError>`
  - Transitions: `start` needs holder==session and status `awaiting_confirmation` → `in_progress` (records branch, folder); `complete` needs holder==session and `in_progress` → `in_review` (holder cleared, feedback stored as event kind `completed`); `release` needs holder==session and status `awaiting_confirmation` or `in_progress` → `todo` (holder cleared); `approve` needs `in_review` → `done`; `reject` needs `in_review` → `todo` (comment stored, kind `rejected`). Wrong holder/state → `Conflict`; unknown id → `NotFound`.

- [ ] **Step 1: Write failing tests** (names and key assertions):
  - `claim_is_fifo_per_role_and_project` — tasks A,B for dev/p1 and C for dev/p2; dev session in p1 claims A first, after `start`+`complete` claims B; never C.
  - `session_holding_a_task_gets_nothing_more` — after claim, a second `claim_for` returns the same task (re-delivery); after `start`, returns `None` even with a `todo` task waiting.
  - `two_sessions_one_task_only_one_gets_it` — dev-1 and dev-2 call `claim_for`; exactly one `Some`.
  - `redelivery_after_reopen` — claim, drop the `Db`, reopen the same temp-file path, `claim_for` returns the same task and same holder.
  - `only_holder_can_start_complete_release` — other session → `Conflict`, status unchanged.
  - `review_cycle` — complete → `in_review`; reject("fix x") → `todo` and event text kept; claim/start/complete again; approve → `done`.
  - `unknown_ids_and_empty_fields` — `NotFound("T-99")`, `Invalid` for empty title.
  - `register_same_name_keeps_held_task`, `register_without_name_generates_role_numbered_names` (`dev-1`, `dev-2`).
- [ ] **Step 2: Run to verify failure** — `scripts/cargo.sh test -p drtasks-server db::` Expected: compile error / FAIL.
- [ ] **Step 3: Implement** the types and `Db` as specified; use rusqlite transactions so claim is atomic; event rows for created/assigned/started/completed/rejected/approved/released.
- [ ] **Step 4: Run to verify pass** — same command, Expected: all PASS.
- [ ] **Step 5: Commit** `feat(server): task and session database layer`.

### Task 3: HTTP API, long-poll wait, auth, role prompts

**Files:**
- Create: `server/src/app.rs` (`pub fn router(state: AppState) -> Router`, `AppState`), `server/src/prompts.rs`, `prompts/dev.md`, `prompts/architect.md`
- Modify: `server/src/lib.rs`, `server/src/main.rs` (read env, open db, serve), `server/Cargo.toml`
- Test: `server/tests/api.rs` (drives `router` with `tower::ServiceExt::oneshot`; `AppState` built with `Db::open(":memory:")`, `wait_timeout` of 300 ms)

**Interfaces:**
- Consumes: `Db` and types from Task 2.
- Produces: `AppState { db: Arc<Mutex<Db>>, notify: Arc<tokio::sync::Notify>, token: String, prompts_dir: PathBuf, wait_timeout: Duration, listening: Arc<Mutex<HashMap<String, usize>>> }`, `AppState::new(db, token, prompts_dir, wait_timeout)`.
- Routes (JSON; `Authorization: Bearer`): `GET /health` → `ok`; `POST /api/register {name?, project, role}` → `{name, project, role, prompt}`; `GET /api/wait?name=` → `{"task": Task}` or `{"timeout": true}` (404 `{"error"}` unknown session); `POST /api/tasks NewTask` → 201 Task; `GET /api/tasks?project=&status=` → `[Task]`; `GET /api/tasks/:id` → `{task, events}`; `POST /api/tasks/:id/start {name, branch, folder}`; `POST /api/tasks/:id/complete {name, feedback}`; `POST /api/tasks/:id/release {name}`; `POST /api/tasks/:id/approve {comment?}`; `POST /api/tasks/:id/reject {comment}` → Task; `GET /api/sessions` → `[{name, project, role, last_seen, state}]`, `state` one of `listening` (open wait), `busy` (holds a task), `idle`. Errors: `DbError::NotFound`→404, `Conflict`→409, `Invalid`→400, body `{"error": "<message>"}`.
- Wait algorithm: mark session listening; loop until `wait_timeout` — create the `Notified` future and `enable()` it BEFORE calling `claim_for`; if a task is returned respond; otherwise `select!` on notified, a 5 s sleep, and the deadline. Every state-changing route calls `notify.notify_waiters()`. Unmark listening on exit (guard).
- Prompts: `prompts_dir/<role>.md` if present else `default.md` text built in; `{name}` and `{project}` replaced. `prompts/dev.md` must tell the agent: after register run `drtasks wait --name {name}` as a background command; on a task print: confirm branch and folder with the person in chat, then `drtasks start`; work; `drtasks complete` with feedback; then start `wait` again; never create branches. `prompts/architect.md`: create tasks with `drtasks create`, review with `approve`/`reject`.

- [ ] **Step 1: Write failing tests** in `server/tests/api.rs`:
  - `health_is_open_and_api_needs_token` — `/health` 200 without token; `/api/tasks` 401 without, 401 wrong token, 200 right.
  - `wait_returns_task_created_after_wait_started` — spawn wait for dev-1, create task 100 ms later, wait returns `task.id == "T-1"`.
  - `wait_times_out_with_timeout_true`.
  - `two_waiting_sessions_one_task_exactly_one_wins`.
  - `full_flow_over_http` — register, create, wait, start, complete, reject, wait again, start, complete, approve; final status `done`; `GET /api/tasks/T-1` events in order.
  - `conflict_and_not_found_codes` — complete by non-holder 409; `/api/tasks/T-99` 404; empty title 400; wait for unknown session 404.
  - `text_roundtrip_newlines_unicode_and_20kb` — description with `"quote"\nline2 ✓ ` plus 20 000 chars comes back byte-identical from `GET /api/tasks/T-1`.
  - `register_returns_prompt_with_name_substituted` — temp prompts dir with `dev.md` containing `{name}`; response prompt contains `dev-1`.
  - `sessions_state` — `listening` while a wait is open, `busy` while holding, else `idle`.
- [ ] **Step 2: Run to verify failure** — `scripts/cargo.sh test -p drtasks-server --test api` Expected: FAIL.
- [ ] **Step 3: Implement** as specified; `main.rs` reads the env vars from Global Constraints and refuses to start without `DRTASKS_TOKEN`.
- [ ] **Step 4: Run to verify pass** — Expected: all PASS; also `scripts/cargo.sh test --workspace` PASS.
- [ ] **Step 5: Commit** `feat(server): http api, long-poll wait, role prompts`.

### Task 4: The `drtasks` CLI

**Files:**
- Create: `cli/src/client.rs`, `cli/src/render.rs`, `cli/src/config.rs`
- Modify: `cli/src/main.rs`, `cli/Cargo.toml`
- Test: unit tests in `render.rs` and `config.rs`; integration test `cli/tests/against_server.rs` that starts the real server router on an ephemeral port (dev-dependency on `drtasks-server`) and runs the CLI binary via `std::process::Command`

**Interfaces:**
- Consumes: HTTP API and types from Tasks 2–3.
- Produces: `config::load() -> Result<Config { url: String, token: String }, String>` (env, then `~/.config/drtasks/token`; error text names both places). `render::task_block(&Task) -> String` (header `TASK T-3 (dev, drtasks): <title>`, then `points:`, `description:`, `acceptance:`), `render::next(line: &str) -> String` (returns `"next: "+line`).
- Commands: `register --role R --project P [--name N]` (prints name, the role prompt, `next: run in the background: drtasks wait --name N`); `wait --name N` (blocks; prints `task_block` plus `next: confirm branch <branch> and folder <pwd> with the person, then run: drtasks start T-n --name N   (or: drtasks release T-n --name N)`; on timeout prints `no task yet` + `next: run again: drtasks wait --name N`; on connection error prints `server unreachable, retry in 10 s` + same next line; exits 0 in all three cases; HTTP timeout = server wait + 60 s); `start ID --name N` (detects `git branch --show-current` and `pwd`; next: do the work, then `drtasks complete ID --name N --feedback "..."`); `complete ID --name N --feedback F` (next: `drtasks wait --name N`); `release ID --name N`; `create --project P --title T --role R [--description D] [--acceptance A] [--points X]` (reads description/acceptance from stdin when value is `-`); `approve ID [--comment C]`; `reject ID --comment C`; `list [--project P] [--status S]`; `show ID`; `sessions`. Error responses print `error: <message>` and exit 1, except `wait` (above).

- [ ] **Step 1: Write failing tests:**
  - `render::next_always_prefixed`, `render::task_block_contains_all_fields` (assert on the exact header line and that description/acceptance appear verbatim, including newlines).
  - `config::env_wins_over_file`, `config::missing_token_error_mentions_env_and_file`.
  - `against_server::wait_prints_task_and_next_line` — create via CLI, wait via CLI, stdout contains `TASK T-1` and a line starting `next: confirm`.
  - `against_server::wait_timeout_prints_run_again` (server wait 300 ms).
  - `against_server::unreachable_server_prints_retry_and_exits_zero`.
  - `against_server::wrong_token_prints_error_exit_1`.
  - `against_server::description_via_stdin_roundtrips_unicode_and_newlines`.
- [ ] **Step 2: Run to verify failure** — `scripts/cargo.sh test -p drtasks` Expected: FAIL.
- [ ] **Step 3: Implement** with clap derive and ureq (JSON). No local state files other than the token file.
- [ ] **Step 4: Run to verify pass** — `scripts/cargo.sh test --workspace` Expected: PASS.
- [ ] **Step 5: Commit** `feat(cli): drtasks command line client`.

### Task 5: Docker, compose, deploy and install scripts, e2e smoke

**Files:**
- Create: `Dockerfile` (builder `rust:1-bookworm`, runtime `debian:bookworm-slim`, copies `prompts/`, `EXPOSE 8787`), `docker-compose.yml` (service `server`, ports `127.0.0.1:8787:8787`, volume `drtasks-data:/data`, `./prompts:/prompts:ro`, env `DRTASKS_TOKEN` from `.env`, `restart: unless-stopped`, healthcheck on `/health`), `scripts/init.sh` (creates `.env` with a random token if absent and writes `~/.config/drtasks/token`, mode 600), `scripts/deploy.sh` (`docker compose up -d --build`, then waits until `/health` answers, else prints `docker compose logs` tail and exits 1), `scripts/build-cli.sh` (Docker, root, `rust:1-bookworm`: `rustup target add x86_64-unknown-linux-musl`, build `-p drtasks --release --target x86_64-unknown-linux-musl`, chown artifacts, copy to `~/.local/bin/drtasks`), `scripts/e2e.sh`, `.dockerignore` (`target/`, `.cargo-home/`, `spike/`, `.git/`)
- Test: `scripts/e2e.sh`

**Interfaces:**
- Consumes: CLI and server from Tasks 3–4.
- Produces: `scripts/e2e.sh` — runs against a THROWAWAY container, never the real database: it starts a container from the compose-built server image on `127.0.0.1:8788` with its own random token and its own temporary volume (removed at the end, also on failure), points the CLI at it with `DRTASKS_URL`/`DRTASKS_TOKEN`, then: register `e2e-dev` role dev; background `drtasks wait`; create a task with newline/unicode description; assert the wait output contains the task; start, complete, reject, wait/start/complete again, approve; assert `drtasks show` status `done`; then the redeploy check: create a second task, let `wait` deliver it (`awaiting_confirmation`), `docker restart` the throwaway container, run `drtasks wait` again and assert the same task is delivered. Exit 0 with `E2E OK`, else non-zero with the failing step.

- [ ] **Step 1:** Write the files above; `scripts/e2e.sh` first (it is the failing test).
- [ ] **Step 2: Run to verify failure** — `scripts/e2e.sh` Expected: FAIL (nothing deployed / `drtasks` missing).
- [ ] **Step 3:** Run `scripts/init.sh`, `scripts/build-cli.sh`, `scripts/deploy.sh`. Verify: `file ~/.local/bin/drtasks` says statically linked; `curl -s localhost:8787/health` prints `ok`; `docker compose ps` shows healthy; `drtasks sessions` prints `no sessions registered` (the real database must stay empty).
- [ ] **Step 4: Run to verify pass** — `scripts/e2e.sh` Expected: `E2E OK` (includes the restart re-delivery check on the throwaway container). Afterwards `drtasks sessions` and `drtasks list` against the real server must still be empty, and `docker ps` shows no leftover e2e container.
- [ ] **Step 5: Commit** `feat: docker deployment, install and e2e scripts`.

### Task 6: README and first-use handoff

**Files:**
- Create: `README.md`

- [ ] **Step 1:** README sections: one-time setup (`scripts/init.sh`, `scripts/build-cli.sh`, `scripts/deploy.sh`, PATH check for `~/.local/bin`); the permission rule to allow `Bash(drtasks:*)`; how to start a dev session (copy-paste prompt: "You are dev-1, a developer on project drtasks. Run `drtasks register --role dev --project drtasks --name dev-1` and follow its output."); how an architect creates and reviews tasks; deploy after each feature (`scripts/deploy.sh`) and the note that a redeploy drops open `wait` connections (the CLI prints a retry line and the agent re-runs `wait`); the known gaps from "Slice scope".
- [ ] **Step 2: Verify** — follow the README from "start a dev session" with a real Claude Code session in a scratch folder; Expected: the session registers, waits, wakes on a created task, asks for branch confirmation, and after `complete` and `approve` the task shows `done`.
- [ ] **Step 3: Commit** `docs: readme`. Then create the first backlog tasks through the tool (UI, hierarchy and rollup, dependencies, reviewer routing, `hold` and stalled, session-name auto-update).

---

## Self-review

- Spec coverage: G1 register (T2–T4), G2 wake (T3–T4, T5 e2e), G3 normal chats (prompt tells agent to confirm in chat), G4 partial (flat tasks, points, acceptance, review loop; hierarchy, dependencies and reviewer routing deferred and listed), G5 and G6 deferred, G7 (T5). 6.4 branch confirmation (T3 prompt, T4 `next:` line, T2 states). 6.8 token and localhost bind (T3, T5). 6.9 re-delivery and holder checks (T2). Stalled/`hold` deferred.
- Names checked across tasks: `claim_for`, `start`, `complete`, `release`, `approve`, `reject`, statuses, `DRTASKS_*` env names, route paths, `--name` flag.
- Length: plan is a fraction of the code it describes; code bodies are left to the implementer.
