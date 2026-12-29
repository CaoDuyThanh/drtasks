# drtasks

## What drtasks is

drtasks is a small task server that routes work items to your interactive Claude Code sessions. You open a chat, tell it "register to drtasks as role dev", and it waits; when an architect session creates a task for the `dev` role, the idle dev session wakes up by itself, asks you to confirm the folder and branch, works, and reports. You can read and talk to every session while it works, and a read-only web UI shows the whole backlog live.

```
  architect / dev / reviewer sessions (Claude Code, one chat each)
        │  drtasks CLI  ·  or MCP tools (`drtasks mcp`)          browser
        │  (token)                                                  │ (read-only,
        ▼                                                           ▼  no token)
  ┌──────────────────────────────────────────────────────────────────────────┐
  │ drtasks server  (Rust, axum + SQLite, Docker, 127.0.0.1:8787)            │
  │  /api/...  work and control (bearer token)    /ui/...  UI + read-only API │
  └──────────────────────────────────────────────────────────────────────────┘
                     │
        Docker volume `drtasks-data`:  /data/drtasks.db   (all state)
```

- Server: Rust (axum + SQLite) in Docker, bound to `127.0.0.1:8787`. It owns all state and routes work: by role and project, oldest first (or by priority), to one idle session.
- CLI: `drtasks`, a static host binary. It is what agents touch; every command ends with a `next:` line that tells the agent what to run. `drtasks mcp` offers the same commands as MCP tools (see [the MCP section](#drtasks-as-a-global-mcp-tool)).
- UI: a React page served by the server at `/`, read-only (see [The web UI](#the-web-ui)).
- **The wake-up**: an idle Claude Code session is only woken up when a background command it started finishes. So a session runs `drtasks wait --name <name>` as a background shell command (`run_in_background`) and says "listening". `wait` blocks on the server and exits when a task arrives; that exit re-invokes the session with the task. While a session works it runs `drtasks hold` the same way. This is why `wait` and `hold` are never MCP tools: a blocking tool call would freeze the chat.

Design: [docs/superpowers/specs/2026-11-17-drtasks-design.md](docs/superpowers/specs/2026-11-17-drtasks-design.md).

## Setup

```bash
scripts/install.sh     # THE command for setup, every release and every deploy; it runs the steps below in this order
```

The steps that `scripts/install.sh` runs, in order (run it instead of any of them):

- `scripts/init.sh`: creates `.env` (random token), `~/.config/drtasks/token` (mode 600) and registers the MCP server for all your projects.
- **Codex (T-108, T-160)**: `init.sh` runs `scripts/codex-setup.sh apply` on every install, after the Claude step. It registers the drtasks MCP server if missing, then sets `approval_mode = "approve"` under `[mcp_servers.drtasks.tools.<tool>]` for the routine agent tools (`drtasks_register`, `drtasks_start`, `drtasks_progress`, `drtasks_complete`, `drtasks_release`, `drtasks_note`) and read-only tools (`drtasks_show`, `drtasks_list`, `drtasks_sessions`, `drtasks_search`, `drtasks_tags`, `drtasks_attachments`). This lets headless Codex resume calls acknowledge a delivery and progress it without an approval click. The script backs up `config.toml` before changing it (`config.toml.drtasks-backup-<UTC timestamp>`), edits only these tool entries for drtasks, and makes no further file change when the approvals already match. The owner/architect and destructive tools (`cancel`, `edit`, `assign`, `create`, `ready`, `approve`, `reject`, `review_start`, `release_review`, `deregister`, `rename`, `depend`, `tag`, `attach`, `detach`, `issue`) intentionally remain unapproved: they can cancel work or change its ownership, routing, or external-facing data and need a person to approve each call. Nothing else in `config.toml` is changed, and `AGENTS.md` is never written. If `codex` is missing or registration/editing fails, setup prints a skip or warning and continues. To undo all drtasks config, run `codex mcp remove drtasks`; to keep the server, remove the `[mcp_servers.drtasks.tools.<tool>]` tables from `config.toml`.
- `scripts/build-cli.sh`: builds the static CLI in Docker, installs the binary in `~/.local/bin`, then runs `drtasks setup --apply` (the usage-limit hook in your Claude settings).
- the database backup (see Backup and restore), when the database volume exists.
- `scripts/deploy.sh`: `docker compose up -d --build`, waits for `/health`.
- `scripts/bridge-service.sh install`: the host bridge as a systemd user service.

Check that it works, including that `~/.local/bin` is on your `PATH`:

```bash
command -v drtasks              # must print .../.local/bin/drtasks; if empty, add ~/.local/bin to PATH
drtasks --version
curl -s localhost:8787/health   # prints: ok
drtasks sessions
```

The order matters and `install.sh` keeps it: `init.sh` (token, MCP server), then `build-cli.sh` (the binary must exist before it can install its hook), then the backup, then `deploy.sh`, then the bridge service.

**What `drtasks setup` changes.** `scripts/build-cli.sh` runs `drtasks setup --apply` right after it installs the binary (unless `DRTASKS_SKIP_SETUP=1`; a failure of setup is only a warning). It adds ONE hook to your user settings file (`$CLAUDE_CONFIG_DIR/settings.json`, else `~/.claude/settings.json`): a `StopFailure` hook with the matcher `rate_limit` that runs `<absolute path of drtasks> hook limit` (see "Usage limits"). Nothing else is added: not a permission, and the MCP server is registered by `init.sh`, never by `setup`. The command is careful with your file: without `--apply` it is a dry run that prints what it would change; it keeps every other key, hook, matcher and rule (and their order); it writes a timestamped backup `settings.json.drtasks-backup-<time>` next to the file before every change and replaces the file atomically with its mode kept (a symlinked file is edited where it really lives); running it again changes nothing and says so (a hook of another path is updated in place, never duplicated); a file that is not valid JSON or has an unexpected shape is left alone and the exact lines to add by hand are printed; the contents of your other settings are never printed. Options: `drtasks setup --allow-tools` ALSO adds the permission rule `mcp__drtasks` (every tool of the drtasks MCP server) to `permissions.allow`, which is a permission grant and is therefore never done unless you ask. **Undo:** `drtasks setup --remove --apply` removes only the hook (add `--allow-tools` to remove the rule too); without `--apply` it only shows what it would remove. Start a new Claude Code session after a change: hooks are read at start.

Rust and Node are not needed on the host: everything builds in Docker through `scripts/cargo.sh` (cargo in `rust:1-bookworm`) and `scripts/npm.sh` (npm in `node:20`). Never run host cargo.

### Releases

`scripts/install.sh` is the standard release script: run it for every release and every deploy, whatever changed. It runs, in this order: `scripts/init.sh` (token and MCP server), `scripts/build-cli.sh` (the CLI, with the Claude setup), the database backup (a new folder for each run, printed at the end, taken whenever the database volume exists), `scripts/deploy.sh` (the server image, the web UI and the prompts), and `scripts/bridge-service.sh install` (the host bridge as a user service). A step is skipped with a line when it has nothing to do or its tool is missing (no Docker; no systemd user manager for the bridge service). The bridge service is refreshed on every run: its unit is rewritten and a running service is restarted, so it runs the new binary. A failed backup, build or deploy stops it, because nothing after it would be safe; a failed bridge service is reported and the rest is done. It never asks a question, and running it again takes the same path without errors. At the end it prints what was done, what was skipped and what failed, and where the backup is. `scripts/install.sh --dry-run` prints each decision and changes nothing.

Do not run one of its steps by itself for a release: the sequence and the backup belong together. The image is self-contained: the server binary, the built web UI and the role prompts are all inside it, and the only mount is the database volume (`drtasks-data` at `/data`). Nothing else on the host is needed to run it, and a fresh checkout is released with `scripts/install.sh` too. Releases ship the whole working tree, so do not release while someone is half-way through a change (the UI build fails on a type error).

Test before releasing:

```bash
scripts/cargo.sh test --workspace   # unit and integration tests
scripts/install-test.sh             # the release script's order, skip rules and summary (no Docker, no systemd)
scripts/codex-setup-test.sh        # the Codex MCP step: the decision and apply with a fake codex and a temporary CODEX_HOME
scripts/e2e.sh                      # smoke test on a throwaway container, never touches the real database
scripts/check-readme.sh             # this README against the code: variables, scripts, commands
```

`scripts/e2e.sh` needs an installed CLI and a built image (both come from `scripts/install.sh`), starts its own containers on port 8788 (`DRTASKS_E2E_PORT` changes it) with a random token and a temporary volume, and removes them at the end.

### Migrations

All state is one SQLite file. Its schema version is stored in the file (`PRAGMA user_version`); `server/src/db.rs` has the numbered migrations. At start the server applies every migration the file has not seen, in order, each in one transaction, and a shipped migration is never edited. Two rules follow:

- **A migration is a one-way door.** Never put an older server image back onto a database that a newer one has migrated: the old code does not understand the new columns and statuses. If a release has to be undone, restore the backup taken before it (below).
- An older server refuses a newer database instead of corrupting it: it exits with `the database is at schema version N, which is newer than this server understands (version M); upgrade the server` (see Troubleshooting).

### Backup and restore

The database lives in the Docker volume `drtasks_drtasks-data` (compose project `drtasks`, volume `drtasks-data`), mounted at `/data` in the container `drtasks-server-1` (check with `docker compose ps` and `docker volume ls`). SQLite runs in WAL mode, so a copy is the three files `drtasks.db`, `drtasks.db-wal` and `drtasks.db-shm` taken together.

Backup (the server may keep running):

```bash
mkdir -p ~/drtasks-backups/$(date +%F) && cd ~/drtasks-backups/$(date +%F)
docker cp drtasks-server-1:/data/drtasks.db .
docker cp drtasks-server-1:/data/drtasks.db-wal .
docker cp drtasks-server-1:/data/drtasks.db-shm .
```

For a copy that is consistent beyond doubt, run `docker compose stop server` before the three `docker cp` commands and `docker compose start server` after them (the container does not need to run for `docker cp`). Always take a backup before a release that adds a migration.

**Old backups are removed.** `scripts/install.sh` removes them as the last step of its backup: a folder under `~/drtasks-backups` whose name is one it makes (`2026-11-20-215208`, or `-2`, `-3` for a second run in the same second) and that is older than `DRTASKS_BACKUP_KEEP_DAYS` (30) goes, but the newest `DRTASKS_BACKUP_KEEP_MIN` (5) always stay, and the folder just made never goes. Other names (for example a copy you made by hand, `2026-11-20-pre-schema20`), files and symlinks are never touched, and a symlink is not followed. The run says what it removed and the space it freed. `scripts/install.sh --dry-run` says what it would remove and changes nothing. A failed backup removes nothing.

Restore (from the folder that holds the three files):

```bash
docker compose stop server
docker run --rm --user root --entrypoint sh -v drtasks_drtasks-data:/data -v "$PWD":/backup:ro drtasks-server:latest \
  -c 'rm -f /data/drtasks.db /data/drtasks.db-wal /data/drtasks.db-shm && cp /backup/drtasks.db* /data/ && chown 10001:10001 /data/drtasks.db*'
docker compose start server
drtasks list      # the restored items
```

The server runs as user 10001 inside the container, hence the `chown`.

## Daily use

### Permission rules

Without a rule, Claude Code asks before every `drtasks` command, and a permission prompt stalls the pipeline. Allow them in `~/.claude/settings.json` (all projects) or `.claude/settings.local.json` (one project, not shared):

```json
{
  "permissions": {
    "allow": [
      "Bash(drtasks *)",
      "mcp__drtasks"
    ]
  }
}
```

`Bash(drtasks *)` covers the CLI (and stays needed with MCP, because `wait` and `hold` are shell commands); `mcp__drtasks` covers the MCP tools. The space before `*` is part of the rule: it matches `drtasks wait --name dev-1` and a bare `drtasks`, not a program called `drtasksfoo`. Run each `drtasks` command on its own: a chained command such as `cd x && drtasks wait` is only auto-allowed when every part of it is allowed. `/status` in Claude Code shows whether the settings file loaded.

### Starting sessions

Open Claude Code in the folder and on the git branch where the session should work (you create branches and folders; agents never do) and say one line:

> Register to drtasks as role dev.

The agent finds the rest in `drtasks --help` (the HOW TO JOIN block) and in the `next:` lines the CLI prints. `drtasks register --role dev` prints the role prompt (from `prompts/<role>.md`), the readable session name (`dev-1`, then `dev-2` for the next developer), and the server-issued session ID. It then sends the session to `drtasks wait`. The project defaults to the name of the main git repository folder (`drtasks` here), also in a git worktree or a subfolder.

To pin the project or the name:

> You are dev-1, a developer on project drtasks. Run `drtasks register --role dev --project drtasks --name dev-1` and follow its output.

Other roles work the same way: `Register to drtasks as role reviewer.` and `Register to drtasks as role architect.` A role is just a word; `prompts/dev.md`, `prompts/reviewer.md` and `prompts/architect.md` ship with the server and any other role gets a generic prompt. See who is there:

```bash
drtasks sessions       # state: listening, busy, stalled or idle; what each holds; model and effort; when last seen
```

### Roles

- **dev** takes tasks and bugs of its role and project, one at a time, oldest (or highest priority) first, and completes them.
- **reviewer** takes finished items whose reviewer role is `reviewer` (the role set with `--reviewer-role`, which defaults to the item's owner role), checks them against the acceptance criteria and approves or rejects them. It never gets an item it implemented itself.
- **architect** creates and organises work (epics, features, stories, tasks, bugs), follows it with `list` and `show`, and approves or rejects what has no reviewer role. Items it creates wait in `backlog` until they are released (see [Creating work](#creating-work-architect)).

### The task lifecycle

| Status | Meaning |
| --- | --- |
| `backlog` | created or returned, not released yet: no session takes it until `drtasks ready` (or `create --ready`); a container is in backlog while all of its work is |
| `todo` | in the queue |
| `blocked` | `todo` with dependencies that are not `done` yet (computed); it is not handed out |
| `in_progress` | a session picked it up. **Picking means in progress**: the status changes the moment `wait` hands the task over |
| `stalled` | computed, never stored: `in_progress` or `reviewing`, and the server's ping went unanswered for 10 minutes (see below) |
| `in_review` | the dev completed it; waiting for a reviewer (or for the architect) |
| `reviewing` | a reviewer picked it up |
| `done` | approved |
| `cancelled` | dropped with `drtasks cancel` and a reason. **Final**: cancelled items cannot be reopened. They count for nothing: not in the points, not as done, never handed out |

Epics, features and stories are containers: their status (`todo`, `in_progress`, `done`, or `cancelled`) and points progress are computed from the tasks and bugs below them. Cancelled work items are left out of that: a container whose remaining children are all done is `done`, and one whose children were all cancelled shows `cancelled`.

The loop of a dev session, as its prompt tells it:

1. `drtasks wait --name dev-1` in the background; the session says "listening".
2. A task arrives. It is `in_progress` already, but the session first tells you the folder and the git branch it will change and **waits for your yes** in the chat (say "no need to confirm anymore" to stop being asked). A no is `drtasks release T-n --name dev-1`.
3. After the yes: `drtasks start T-n --name dev-1`. This records that you confirmed (`confirmed: yes` in `drtasks show`); it does not change the status. A task that was handed over but not confirmed yet is delivered again by the next `wait`, also after a server restart.
4. `drtasks hold T-n --name dev-1` in the background while it works, and `drtasks progress` notes now and then.
5. `drtasks complete T-n --name dev-1 --feedback "<markdown>"`: the task goes to review; the session waits again. A problem the owner can settle is handed in as a question instead: `drtasks complete T-n --name dev-1 --blocked --feedback "<question>"` (see [Blocked: a question goes to review](#blocked-a-question-goes-to-review)).

```bash
drtasks wait --name dev-1
drtasks start T-1 --name dev-1
drtasks hold T-1 --name dev-1
drtasks progress T-1 --name dev-1 --note "reading the code, then the tests"
drtasks complete T-1 --name dev-1 --feedback "- what I did\n- how I verified it"
drtasks complete T-1 --name dev-1 --blocked --feedback "Which table holds the users? Tried the schema file; two candidates."
drtasks release T-1 --name dev-1     # give a held task back to the queue
```

(The feedback text is markdown; in a real call write real newlines.)

### hold, the ping and progress

`drtasks hold` is the other background command: it prints nothing while the session works and ends by itself, with one line and a `next:` line, when the item is completed, released or cancelled, or when a note arrives for the session (see [Notes](#notes-answering-a-blocked-developer)). The server also uses it to ask whether the agent is still alive: after `DRTASKS_PING_AFTER_SECS` (an hour) without any call from the session that carries its name (`progress`, `start`, `complete`, ...), the hold ends with

```
PING T-1: the server asks whether you are still working on it.
next: run drtasks progress T-1 --name dev-1 --note "<one line: what you are doing now>", then run drtasks hold T-1 --name dev-1 again
```

Because the hold ended, Claude Code re-invokes the idle session, which answers with `drtasks progress` and starts `hold` again. If nothing answers within `DRTASKS_PING_TIMEOUT_SECS` (ten minutes) the item shows as **`stalled`**, in `list`, `show`, the UI and `sessions`; any call by that session clears it at once, and a pinged, answered item never stalls. The silent `wait` and `hold` connections themselves do not count as an answer. A stalled item stays with its holder; the person decides: `drtasks release T-n --name dev-1` (or `release-review`) gives it back to the queue. `drtasks show T-n` prints the last progress note and when the holder was last heard from.

### Waiting for work

`drtasks wait` (and `drtasks hold`) do their own retrying, so the agent is woken only for real work and not once per timeout or per blip. Each wake-up of an idle session is a full model turn, and re-reading a large context is what costs.

- **`wait` ends only** when a task, a review, a CONTINUE block or notes are delivered; when the session is refused (401, 403, 404 for an unknown session, 409 for another live session of that name: the error and its `next:` line); when the server could not be reached for a whole hour (`server unreachable for 1 h`, then a `next:` line that tells the agent to tell the person and run `drtasks wait` again); or with a `keep-warm:` line (below). After the server's wait window (`DRTASKS_WAIT_SECS`, 1500 s) says "no task yet", the CLI asks again at once inside the same process and prints nothing; it never prints "no task yet" while the server is reachable (an older server that still answers it is handled the same way). The start snapshot of the cost counting is taken once per delivered item, not once per poll.
- **Outages are ridden out silently.** A refused connection, a timeout, a dropped connection, an answer cut off and a 5xx answer are retried with pauses of `DRTASKS_RETRY_SECS` (10 s), then three times and six times that (30 s, then 60 s at most), until `DRTASKS_GIVE_UP_SECS` (3600 s, ONE HOUR) of continuous unreachability have passed; any contact restarts the clock. A 401 or another 4xx that retrying cannot fix ends at once with the error and a `next:` line. A server restart or a deploy therefore never wakes the agent, and the session stays registered through it.
- **`hold` reconnects the same way:** a dropped connection is re-established silently, the open segment and the cost reporter go on across it, and the same give-up rule applies (`server unreachable for 1 h` with a `next:` line that says you still hold the item and to run `hold` again). It still ends for the reasons it always ended: complete, release, a lost task, cancel, a note, a PING (the server's own very long timeout no longer wakes the agent).
- **No task is lost.** A task the server handed to a connection that broke before the CLI printed it is delivered again by the next poll (an item that is held but not confirmed is delivered again); notes are marked delivered only when the connection that took them is answered. `GET /api/wait` takes an optional `secs` (a window shorter than the server's, never longer) so the CLI can end an idle wait at a moment of its own without abandoning a connection.
- **Keep the prompt cache warm.** A wake-up of an idle session is a cheap cache read while its prompt cache is alive and a full rewrite of the context (about twice the normal price) after it expired. So an idle `wait` ends on purpose, shortly before the cache of ITS OWN session expires, with `keep-warm: nothing arrived; run drtasks wait again (this only keeps your prompt cache warm)` and a `next:` line (exit 0): the agent runs `wait` again, which refreshes the cache. The remaining time is worked out from the session's own Claude Code transcript, numbers only, never text: the lifetime from the cache-write split of the latest message that wrote to the cache (`ephemeral_1h_input_tokens` above 0 is 3600 s, `ephemeral_5m_input_tokens` is 300 s; a message that only read the cache says nothing about the tier), the time of the last model call from the `timestamp` of the latest assistant message; remaining = lifetime - (now - that time). `wait` asks the server for a shorter window so that it looks again exactly at the margin. It ends when at most `DRTASKS_WARM_MARGIN_SECS` (600 s) are left; it stays silent when the cache is already expired (a wake-up would pay the full rewrite anyway), when the lifetime is 5 minutes (it would cost more than it saves) or unknown, and with `DRTASKS_WARM=0`. After `DRTASKS_WARM_MAX_IDLE_SECS` (28800 s, 8 hours) without any work for the session it stops waking the agent and lets the cache expire (it still ends for real work, a refusal and the outage give-up). **The idle time is kept in a small state file per session**, `$XDG_STATE_HOME/drtasks/<name>.idle` (else `~/.local/state/drtasks/<name>.idle`, the time as a number), because the server does not know when a session last registered; it is written when the session registers, when `wait` delivers work and when a `hold` ends, so it survives the restarts of `wait`; a missing file starts the clock at the first `wait`. The role prompts say that a `keep-warm` line is not an error and not worth mentioning to the person.

### Usage limits

A Claude session that reached its usage limit (the "5-hour limit", "You've hit your session limit") cannot work: its background `drtasks wait` would still hand it tasks that then sit in progress with nobody. The server learns about the limit from Claude Code itself and stops offering that session work until the limit has passed.

- **What is detected.** Claude Code's `StopFailure` hook ("fires instead of Stop when an API error ended the turn") with the error type `rate_limit`. Its JSON on stdin has `session_id`, `transcript_path`, `cwd`, `error` and `last_assistant_message` (the short system text, for example `You've hit your session limit · resets 6:10pm (Asia/Ho_Chi_Minh)`). Authentication, billing and server errors are ignored. A user-level hook applies to every session on the machine. Add this to `~/.claude/settings.json` (`scripts/build-cli.sh` does it for you through `drtasks setup --apply`, see Setup):

```json
{"hooks": {"StopFailure": [{"matcher": "rate_limit", "hooks": [{"type": "command", "command": "drtasks hook limit"}]}]}}
```

- **The hook command.** `drtasks hook limit` reads that JSON and reports the limit to the server (`POST /api/limits {session_key, until}`; the session is found by its Claude session id, the `session_key` it registered with). It prints nothing, always exits 0 within about two seconds, even when the server is down or the input is not JSON, and reports the same limit again without changing anything. The end of the limit is the exact `quotaLimits.resetsAt` of the error line in the transcript; if that is not there it is the NEXT such clock time in the IANA zone of the text (`resets 6:10pm (Asia/Ho_Chi_Minh)` is the next 18:10 in Ho Chi Minh, also after midnight and across a daylight-saving change); if neither can be read, the session counts as limited for `DRTASKS_LIMIT_DEFAULT_SECS` (one hour) and is checked again. An end that is more than two weeks away is not believed (the default applies); an end that has passed means no limit.
- **Routing.** A session is offered a task or a review only if it is listening AND not limited. An unpinned task goes to another eligible session of the role. When every eligible session is limited the task STAYS `todo` and shows a computed reason (never stored): `waiting: every dev session is limited, first reset 2026-11-18 11:10 UTC`, or `waiting: no dev session is listening`. The server re-checks the queue when a limit passes (its 30-second timer) and when a session starts listening, so the long-polling `wait` of the first recovered session receives the task, exactly once. Nothing is ever handed to a limited session and taken back, so a task cannot move between limited sessions. Reviews follow the same rule for reviewer sessions. A session is reachable while it has an open `wait` or `hold`. A review that no reviewer can take says why too, computed and never stored: `waiting: no reviewer of role qa is connected`; `waiting: all reviewers of role qa are busy` (a connected reviewer that holds other work keeps the review waiting, without alarm); `waiting: pinned agent rev-1 is not connected` (or `is busy`) for a review pinned with `reviewer_agent`; or `waiting: only reviewer is the implementer (dev-1)` when the implementer is the only eligible session. The reason goes as soon as a reviewer starts listening, and the review is handed to it. The limit also ends when the session next sends any command that carries its name successfully (it can only do so when the limit is over).
- **Work in progress is never taken away.** A task the session is already working on stays `in_progress`, shows `paused by limit until ...`, is not pinged and is not marked `stalled` while the limit lasts; the ping and stalled timers count again after the reset and the open cost segment stays open. A task the session had just picked and not acknowledged yet goes back to the queue at once (cost segment `released`, history event `taken_back`).
- **Acknowledgement (safety net).** A pick that gets no `hold`, `start` or `progress` from its session within `DRTASKS_ACK_SECS` (600 s) goes back to the queue (cost segment `released`) and its session's later `start`, `hold` or `progress` on it is refused with `T-n was taken back: it was not acknowledged; run drtasks wait again` and a `next:` line. The role prompts therefore tell the agent to run `drtasks hold` IMMEDIATELY after a delivery, before it asks the person to confirm branch and folder (waiting for the person then happens with the connection already open). A task that was already in progress or under review when the server was updated counts as acknowledged.
- **Pins.** A todo task pinned to a LIMITED agent (and a review pinned with `reviewer_agent`) waits for it. After `DRTASKS_PIN_WAIT_SECS` (7200 s, TWO HOURS) of waiting for that limited agent the pin is dropped (history event `pin_dropped`: `pin dropped: dev-2 was limited for 2 h`, the same effect as `drtasks assign <id> --any`) and the task goes to the shared queue: the first eligible session takes it, the original agent included if its limit passes first. A limit that ends and starts again counts the wait anew. A pin on an agent that is simply not listening is not touched by this rule.
- **Where it shows.** `drtasks sessions` (state `limited`, with the end of the limit in UTC), `drtasks show` and `drtasks list` (the waiting reason or `paused by limit until ...`), the same through the MCP tools, and the web UI (read-only): the Sessions panel and page say `Limit reached, resets 18:10` in the browser's time zone, a to-do item says why it waits on its backlog row, board card and detail, an item in progress says `Paused by limit until 18:10`, and the history shows `Taken back` and `Pin dropped`.

### Settings

Every `DRTASKS_*` setting of the CLI (see the table under Configuration) can be set in the environment, in the file `~/.config/drtasks/config` (`DRTASKS_CONFIG` names another file), or left at its default. **The environment wins over the file, the file wins over the default.** Claude Code's own `env` block in `~/.claude/settings.json` sets environment variables too, so it works as well.

```
# ~/.config/drtasks/config: KEY=VALUE per line, # starts a comment, blank lines are fine
DRTASKS_GIVE_UP_SECS=7200
DRTASKS_WARM_MARGIN_SECS=300
```

A line that is not understood, an unknown key or an invalid value is reported once on stderr with its line number and ignored (the default is used): the CLI never fails because of the file. **The token is never read from the file** (a `DRTASKS_TOKEN` line is reported and ignored): use the environment or `~/.config/drtasks/token`. `drtasks config` prints every effective setting with where its value comes from (`default`, `file, line N` or `environment`), the problems found in the file, and whether a token is set, and never prints the token.

### Creating work (architect)

A new task or bug starts in `backlog`: no session takes it until it is released, with `drtasks ready T-5 [T-6 ...]` (by its owner role, with `--name`, or by the person) or created released with `--ready`. Releasing moves it to `todo`; only then is it handed out.

The whole path, from creating an item to a developer taking it, as the commands and their answers show it (the architect is `architect-2`, the developer `dev-1`, both on project `drtasks`):

```bash
# 1. the architect creates the item: it waits in backlog, nobody takes it
drtasks create --name architect-2 --title "Add the thing" --role dev --points 3 \
    --acceptance "1. The thing works
2. Tests pass" --description "What to build and how to verify it."
#    -> created T-5 in backlog ... waits in backlog until it is released: drtasks ready T-5

drtasks list --status backlog          # T-5 is listed here until it is released

# 2. the architect (the owner role of T-5) releases it: it is todo now, and it is handed out at once
drtasks ready T-5 --name architect-2
#    -> T-5 is todo now

# 3. the developer session, which runs this in the background all the time, receives it
drtasks wait --name dev-1
#    -> TASK T-5 (dev, drtasks): Add the thing ... next: confirm the branch and folder with the person ...
```

Released when it is created: `drtasks create ... --ready` (the same item goes straight to `todo`, and an idle developer picks it up at once). Released by the person: `drtasks ready T-5` without `--name`. A session of another role is refused.

If a task or bug was released too early, return it with `drtasks unready T-5 [T-6 ...] [--name architect-2]`. It goes back to `backlog`, where no session can pick it up; `drtasks ready` releases it again. Only the person or a same-project session of its owner role may do this. It is allowed only when nobody holds it and its history has no `started`, `completed` or `blocked` event; a task that was picked and released before it started is still eligible. A task with unfinished dependencies may show `blocked` before it is returned. Containers follow their children and cannot be returned directly. The command keeps the item's other fields and history and records a `Returned to backlog` event; the web UI remains read-only.

```bash
drtasks create --title "Add the thing" --role dev --points 3 --acceptance "1. The thing works
2. Tests pass" --description - <<'EOF'
What to build, which files to touch,
and how to verify it.
EOF
```

Every item needs an owner role (see [Owner role](#owner-role)): pass `--name <your session>` (its role becomes the owner) or `--owner-role <role>`. The examples in this README leave both out for brevity; an item created under a parent that has an owner needs neither.

`--project` is optional (default: the repository folder name). Text (`--description`, `--acceptance`, feedback, comments) is markdown, rendered by the UI; only one of `--description` and `--acceptance` can be `-` (read from stdin), and the server stores the text exactly as given. Follow and decide:

```bash
drtasks list --project drtasks --status in_review
drtasks show T-1
drtasks approve T-1 --comment "looks good"
drtasks reject T-1 --comment "exactly what to fix"
```

An approved task is `done`. A rejected task goes back to the queue with your comment, and to the session that implemented it first if that one is listening. A reject that answers a [blocked hand-in](#blocked-a-question-goes-to-review) is the same command, but it is recorded as `answered` and is not a review round.

### Link an item to an outside issue

An item can carry **one optional link** to the problem it tracks in an outside system (a GitHub issue, a Jira ticket, GitLab, anything). The person tells the architect which issue a task belongs to, and the architect records it:

```bash
drtasks create --title "Fix the login" --role dev --issue https://github.com/acme/widgets/issues/123
drtasks issue T-7 https://acme.atlassian.net/browse/PROJ-9     # set or change it (any status, also done and cancelled)
drtasks issue T-7                                              # print the current one
drtasks issue T-7 --clear                                      # remove it
```

- **Only a label with a link:** the outside system is never called and no status is ever synced. The issue is not inherited by children and has no effect on routing, status or points. Every change is a history event (`issue: <old> -> <new>`).
- **Validation (server):** trimmed, an absolute `https://` or `http://` URL with a host, no spaces or control characters, **no user name or password** (it would leak into the UI and the history), at most 500 characters; `javascript:`, `data:`, `file:` and every other scheme are refused. The link is stored as given.
- **The label** is made by the server from the link, one source of truth (`issue_label`): `org/repo#123` for a GitHub `.../issues/123` or `.../pull/123`, `group/project#12` for a GitLab `.../-/issues/12`, `KEY-123` for a Jira `.../browse/KEY-123`, otherwise the host name; a trailing slash, a query string and a fragment do not matter. `drtasks show` prints `issue: <label> (<url>)`; `list` has no new column; the Task payload (token API, `/ui/api`, MCP, `list --json`) has `issue` and `issue_label`.
- **Find by it:** `drtasks list` and `drtasks search` take `--issue <url>` (exact, a trailing slash ignored), `--has-issue` and `--no-issue`, and the link is part of the text `drtasks search` looks through. MCP: `drtasks_create` takes `issue`, the tool `drtasks_issue` sets, clears and prints it.
- **The web UI** shows the label as a link (a new tab, `rel="noopener noreferrer"`, the full URL as its title) in the task detail, in an **Issue** column of the backlog (off by default, sortable by label, empty last) and small on the kanban card; a click on the link opens the issue and not the task. Only http and https values become links (anything else is plain text), and the label is text, never markdown. The filter bar has **Issue: has an issue / has none** (`?issue=has`). The Gantt tooltip says the label as text.
- **Migration 11** adds the nullable `issue` column and rebuilds the search index with an `issue` column; a database made by migration 10 keeps its data.

### Correct an item after it was created

An item can be changed after it exists, so a missing requirement is fixed in the item and not sent as a note (notes are for questions and answers). It is the architect's command: the shared token means a developer could run it, so the prompts say that only the architect does.

```bash
drtasks edit T-7 --title "Fix the login redirect" --points 5
drtasks edit T-7 --acceptance - <<'EOF'      # "-" reads the text from stdin (description or acceptance, one per call)
1. The redirect keeps the query string
2. Tests pass
EOF
drtasks edit T-7 --parent T-3                # move it under another parent (the rules of create)
drtasks edit T-7 --no-parent --kind bug      # to the top level, and switch task <-> bug
```

- **Options** (give at least one): `--title`, `--description`, `--acceptance`, `--points`, `--role`, `--reviewer-role`, `--owner-role`, `--priority`, `--kind task|bug`, `--parent T-m` or `--no-parent`, and `--name <session>` for the session that edits (leave it out for the person). Tags, dependencies, pins and the issue link keep their own commands (`drtasks tag`, `drtasks depend`, `drtasks assign`, `drtasks issue`) and are not repeated here.
- **Any kind, any status:** an epic, feature or story (title, description, acceptance, parent) and a task or bug in `todo`, `in_progress`, `in_review`, `done` or `cancelled`: a mistake in a done item is fixable too. An item that is being worked on keeps its holder.
- **The checks of `create`:** the title is not empty; a container takes no role, points, priority or reviewer role; a task or bug without `--reviewer-role` takes its owner role as reviewer role (and cannot later be left without one, see the reviews below); `--kind` only switches between `task` and `bug`; the parent kind rules (a feature under an epic, a story under a feature, a task or bug under a story, or no parent), the same project, nothing under a cancelled parent, and nothing becomes its own ancestor. **The role of an item that is in progress or in review cannot change** (release or cancel it first; the other fields of the same call are not applied either). A pinned session or reviewer must still fit a new role. Every refusal has a message and a `next:` line, and nothing is applied unless everything passes. An edit that changes nothing says `T-7 unchanged` and writes no event.
- **Nothing is lost:** one call is one `edited` history event that lists each changed field with the **old and the new text in full** (and who edited). `drtasks show` prints `edited: <time> (<fields>)` and, in the history, the old and the new value of each field (a long text cut to its first line; the whole old text is in the event, and the UI shows it as a collapsed "Previous version"). The Task payload (token API, `/ui/api`, MCP, `list --json`) has `edited_at`, derived from the last such event (`null` if never edited). Token API: `PATCH /api/tasks/:id` with the same fields (`assignee_role` for the role, `no_parent: true` for `--no-parent`); it answers `{task, changed, told}`.
- **The session is told:** the holder of an item in progress, the reviewer of an item under review, the pinned reviewer of an item waiting for review, and the pinned session of an item nobody holds get a note through the notes channel above: `T-7 was edited by the person: title, acceptance`, with the new acceptance criteria in it when they changed. It ends the open `hold` at once (`told dev-1: delivered`) or waits for the next `hold`, `wait` or `register` (`queued`). No note when the editor is the holder itself, or for a done, cancelled or container item.
- **The rest follows:** the search index is updated in the same transaction (a search finds the new text, not the old; the old text is only in the history), and rollups, points totals, the Gantt and the board read the item again, so a moved item shows under its new parent. The web UI announces it through the change stream.
- **The web UI stays read-only:** the history shows `Edited` with the changed fields (a title, number or id as `changed from ... to ...`; for a description or acceptance criteria a collapsed "Previous version" as markdown), and the header says `Edited <time ago>`. MCP: the tool `drtasks_edit` takes the same options (text as the argument itself) and prints what the command prints.
- **No migration:** the old and new values live in the event text (JSON), so a database from before keeps working unchanged.

### Attach files and images

Any item (any kind, any status) can have files: a screenshot, a mock-up, a log, a PDF. The person gives an image to the architect, who attaches it to the task; a developer attaches evidence when completing.

```bash
drtasks attach T-7 ~/Pictures/login.png                  # the name is the file's base name (--name gives another)
drtasks create --title "Fix the login" --role dev --attach mock.png --attach notes.pdf
drtasks complete T-7 --name dev-1 --feedback "done" --attach after.png --attach test.log
drtasks attachments T-7                                  # name, kind, type, size, who, when, download address
drtasks attachments                                      # how much the server stores in all, and the limits
drtasks detach T-7 login.png                             # remove one; the stored bytes are deleted
```

`drtasks attach` prints the markdown to use. Refer to an image in any markdown text of the item (description, acceptance criteria, feedback, comments, notes, cancel reason) with `![login screen](attachment:login.png)` (a name with a space or a non-ASCII character is percent-encoded, as the command prints it): it resolves, **by name, against the attachments of that item only**, so no id is needed and the text can be written before the file is attached. `attachment:` is understood only in the markdown of the item itself (a search excerpt or another item's text shows just the alt text), and remote images are still never loaded.

- **Names:** unique per item; 1 to 120 characters, no `/`, `\`, control characters or leading dot (surrounding spaces are trimmed). An existing name is refused with a message that suggests `--name` or `drtasks detach`; nothing is overwritten.
- **Limits** (a message and a `next:` line say which one refused): `DRTASKS_MAX_ATTACHMENT_BYTES` per file (default 10 MiB), `DRTASKS_MAX_ATTACHMENTS_PER_ITEM` (20) and `DRTASKS_MAX_ATTACHMENT_TOTAL_BYTES` for everything the server stores (1 GiB: the data volume may be nearly full). An empty file is refused. The CLI checks the size on disk before it reads the file (the server announces its limits at `GET /api/attachments`); the server enforces them again, and the larger body limit applies to the upload route only.
- **Storage:** in the SQLite database (migration 12: `attachment_blobs` for the bytes with their sha256 and size, `attachments` for the names), so the one volume and the existing backup cover everything; list and show queries never load the bytes, and identical bytes attached twice are stored once. `drtasks detach` deletes the bytes with the last attachment that uses them. SQLite reuses that room for later files but the database file does not shrink by itself; to give the disk space back run `VACUUM` on a backup copy (it needs free space as big as the database).
- **Types come from the bytes** (magic numbers), never from the extension or the request: png, jpeg, gif and webp are `image`; everything else (pdf, text, zip, svg, html, an executable...) is a `file`. A png renamed `.html` is still an image; a text file renamed `.png` is a file.
- **Serving, `GET /ui/files/<id>`** (no token, like the other read-only UI routes, localhost only): an image is served with its detected image type and `Content-Disposition: inline`; **every other file is `application/octet-stream` with `Content-Disposition: attachment; filename*=...`**, so an uploaded html or svg file can never run script on the UI origin. All responses carry `X-Content-Type-Options: nosniff` and `Content-Security-Policy: default-src 'none'; sandbox`, an `ETag` (the sha256, `If-None-Match` answers 304) and an immutable one-year cache lifetime.
- **API:** the Task payload (token API, `/ui/api`, MCP) has `attachments: [{id, name, size, mime, kind, created_at, by}]` (never bytes). Token API: `POST /api/tasks/:id/attachments?name=...&by=...` with the raw file as the body, `GET /api/tasks/:id/attachments`, `DELETE /api/tasks/:id/attachments/:name`, `GET /api/attachments` (total and limits; `/ui/api/overview` has the total too). Every change is a history event (`attached`, `removed`). MCP: `drtasks_attach` (takes a local file path), `drtasks_attachments`, `drtasks_detach`, and `attach` on `drtasks_create` and `drtasks_complete`; output identical to the CLI.
- **The web UI** (read-only): the task detail has an **Attachments** section (images as thumbnails that open the full image in a new tab, other files as a download link with name, size and type), images inside the markdown are shown at most as wide as the text with lazy loading (a broken image falls back to its alt text, an unresolved reference shows `attachment not found`), the history shows `Attached` and `Attachment removed`, and the backlog and the board show a small paperclip with the count ("3 attachments" for a screen reader).
- **Untrusted:** the contents of an attachment are untrusted input like task text; the role prompts say so.

### Cost per task

`drtasks show T-7` says how many tokens an item took:

```
cost: work 1.5M out, 1.8K in, 2.4M cache write, 368.0M cache read; review 40 out, 2 in, 300 cache write, 9.0K cache read
  segment work round 1 by dev-1 (ok, completed): 1.2M out, ...
  segment review round 1 by rev-1 (ok, completed): ...
```

- **What is counted:** the tokens of the Claude Code sessions and Codex threads that worked on or reviewed the item, in **four kinds kept apart**: `out` (written by the model), `in` (fresh input), `cache write` and `cache read`. Nearly all the volume is the model re-reading its context (cache reads), so one total would mostly measure how long a session ran. Only token counts and the model; **no money estimate**.
- **Segments:** one row (`work_segments`, migration 13) per period in which a session worked on or reviewed an item, with the review round (1, then one more after each rejection): a task worked in two rounds and reviewed twice has four. A task's total is the sum of its segments, computed when read and never stored; a container (epic, feature, story) sums the work items below it. The server opens a segment when an item is picked (`wait`) and closes it only when the session completes, releases or is cancelled (`completed`, `released`, `cancelled`), or when an item is picked again while an old segment is still open (`crashed`, with its last counts). A `hold` that ends for a ping or a note and is started again stays in the same segment; a rejection and the next pick open a new one, also when another session takes it. A session never has two open segments: if two ever overlap both are marked `shared` and the counts are split evenly.
- **Who counts:** only the drtasks command, never the agent, and the agent runs nothing new. The CLI reads the Claude Code transcript of its own session (`~/.claude/projects/*/<CLAUDE_CODE_SESSION_ID>.jsonl`, and the work of sub-agents in `<session id>/subagents/`; the id is checked as a UUID so no path can leave that folder; the server in Docker cannot see the file and has no new mount). It reads only the bytes added since its last read, only complete lines, never the message text, and counts each API message once (a message can be on several lines; `<synthetic>` messages are skipped). `wait` takes the start snapshot as the item arrives; `hold` sends the growth about once a minute (`DRTASKS_COUNT_SECS`, default 60) and only when it changed, and once more when it ends; `progress` (a ping answer) and `complete`, `release`, `approve`, `reject` and `release-review` send the current counts with the call. The MCP tools use the same path. An unnamed approve or reject (the CLI or MCP owner override) also sends its Claude native session key; the server applies that final snapshot only if the key resolves to the session that owns the open segment, so a stale or mismatched identity cannot update another session's cost. The server takes a count only if it is the same or higher than what it has (a lower one is ignored), a repeated snapshot changes nothing, and a closed segment accepts no more. What a segment spent is its last counts minus its start counts.
- **Codex bridge counts:** the host bridge reads the registered thread's rollout file under `$CODEX_HOME/sessions/` (default `~/.codex/sessions/`); the Docker server cannot see it. `event_msg` records of type `token_count` and `token_usage_record` carry per-response/per-turn usage plus cumulative `total_token_usage` or `thread_token_usage`; the bridge uses the cumulative thread snapshot. It maps `output_tokens` to `out`, `input_tokens - cached_input_tokens` to fresh `in`, `cached_input_tokens` to `cache read`, and `cache_write_input_tokens` to `cache write` (which is zero or absent in the sampled records; absence means zero because this Codex field defaults to zero). `reasoning_output_tokens` is already included in `output_tokens` and is not added again. The model comes from Codex `thread/read`. At delivery the bridge sends the thread snapshot as the segment start, then changed growth about once a minute (`DRTASKS_COUNT_SECS`, default 60), and the final MCP or CLI task action sends one last snapshot. Each update is an absolute snapshot; the server subtracts the fixed start, and repeated snapshots after a bridge restart do not add growth twice. The bridge persists its report state and rereads the thread snapshot after restart. A thread without a readable token record stays `n/a`; pre-pick tokens and tokens from other tasks are excluded by that segment's start snapshot.

Both Codex token and activity readers share one cached rollout lookup. It matches the thread id after the timestamp with an optional `_<id>` filename suffix, checks only each candidate's first-line `payload.id`, and chooses the newest matching `.jsonl`. Compressed `.jsonl.zst` siblings are archives and are ignored for live reads. The found path is cached per Codex home and thread id; a directory search runs again only after that path disappears.
- **`n/a` is unknown and is never 0:** no transcript, an unreadable or unknown format, no session id, or a segment whose start was never reported is stored as NULL and shown as `n/a`; a total that includes an unknown segment is `at least`, and the line says `n/a for 1 segment`. An item picked before this existed has no segments and stays `n/a`; they cannot be backfilled. **`partial` is decided per pick, not per item:** an item is partial when it has more work picks (`assigned` events) than work segments, more review picks (`review_assigned` events) than review segments, or any segment with unknown counts, so a review segment that exists later does not hide a work pick that has none (`cost: at least review 6.4K out, ...; n/a for the work picked before the cost was counted`). A pick delivered again by `wait` is not a pick, and a release followed by a new pick is one more pick with one more segment, so a normal item is never flagged. The payload has `uncounted_work` and `uncounted_review` next to `unknown_segments`; a container adds up those of the items below it.
- **Known limits:** the numbers are a lower bound. A context compaction is not recorded as a message of its own in the transcript (the summarising call is missing), the tokens a session spends between its last report and its end are caught only if the session ends through `complete`, `release`, `approve`, `reject`, a ping answer or a hold that ends, and what a session spends before the pick is not the task's. An unnamed owner-override decision records its final snapshot only when the server can verify the caller's native key against the open segment; otherwise the action still completes but the segment keeps its last report. Existing zero-count segments from decisions made before this was fixed cannot be backfilled. A session that never runs `wait` has no start and so no counts.
- **API:** the Task payload (token API, `/ui/api`, MCP `drtasks_show`) has `cost`: `segments` (id, round, kind, session, state, started_at, ended_at, end_reason, model, last_changed_at, the four totals or null), `work`, `review` and `total` sums, `partial`, `unknown_segments`, `uncounted_work` and `uncounted_review`. Token API: `GET /api/tasks/:id/segments` (the same cost), `POST /api/tasks/:id/segments/start` and `/update` with `{name, usage: {output, input, cache_write, cache_read, model}}`; `/ui/api/tasks/:id/segments` is the read route without the token; there is no write route under `/ui`. **The web UI** shows it read-only, as plain text from the data (never markdown or a link): the **Cost** section of the task detail, an optional **Tokens** column of the backlog, and, in the header next to the points, **points per million tokens** over the done work items whose cost is complete (output + cache writes + fresh input; an item with an unknown segment is left out, never counted as 0) with the number of items it is based on, `n/a` when there is none. Counts are shown short with **one decimal and the unit K, M or B** (`512`, `1.0K`, `340.5K`, `1.2M`, `368.0M`, `1.4B`; a count that rounds up to 1000 of a unit moves to the next one: 999,960 is `1.0M`), the same rule in the CLI and the UI (one table of cases, `ui/src/lib/tokenCases.json`, tested on both sides), and the exact number is in the title; `n/a` has the text alternative "not available".
- **Provider breakdown:** hovering, focusing or tapping the backlog Tokens number or the Cost section's billable-token total opens a small popup. It groups billable segment totals (output + fresh input + cache writes) by the segment session's account provider, Codex thread, then model; if the session is not available, it uses the segment model. A segment that is still unknown shows `n/a`, never 0; a partial provider total has `≥`. Account subtotals appear only when a provider has multiple accounts. The popup does not split work and review, to keep the summary compact. Container totals group the segments of their child work items. The popup uses the existing provider logos and a fixed-position portal, so it stays visible inside the scrollable table without a new dependency.

### Search old items

`drtasks list` filters; `drtasks search` finds an item by what was written about it, so a decision made weeks ago is not made again:

```bash
drtasks search migration                        # all the words, best match first
drtasks search '"red apple"' --tag ui           # a quoted phrase: the words next to each other
drtasks search 'migrat*' --status in_review     # a trailing * is a prefix: migrate, migration, migrating
drtasks search --regex 'ABC-\d+'                # Rust regex syntax, case-insensitive unless it starts with (?-i)
drtasks search --tag ui --points-min 3          # no text: only the filters
drtasks search database --limit 100 --json      # the raw result
```

- **Where it looks:** the title, the description, the acceptance criteria, the implementer's feedback, the review comments and reopen reasons, the cancel reasons, the notes and the progress notes. All the words must be there (in any of the fields). Case and accents do not matter. Anything that is not a quoted phrase or a trailing `*` is plain text: quotes, `-`, `:`, `AND`, `OR` are searched literally and never cause a syntax error.
- **The result:** one hit per item, best match first, with the id, the status, the title, the field that matched and an excerpt (about 80 characters either side, the match in `[brackets]`), then a `next:` line. Cancelled items are left out unless `--include-cancelled` (or `--status cancelled`). At most `--limit` hits are shown (default 20, up to 200), and the last line says `showing 20 of 87, narrow it with --status or --tag, or raise --limit`.
- **`--regex`** uses the Rust `regex` crate (no backtracking, so no pattern can run for exponential time; a pattern that compiles to something huge is refused), is evaluated in the server over at most 16 MiB of text per request (the result says when it stopped early), and an invalid pattern is refused with the parse message. Use text or a regex, not both.
- **Filters,** alone or with either: `--project`, `--status`, `--kind`, `--tag` (repeat for all), `--role`, `--agent` (pinned), `--holder` (a session that worked on it, from the history), `--reviewer`, `--branch` (exact), `--priority-min`, `--points-min`, `--points-max`, `--created-after`, `--created-before`, `--updated-after`, `--finished-after`, `--finished-before` (a date, `2026-11-01`, or an RFC 3339 time), `--found-in T-n`, `--parent T-n` (everything below it). `drtasks list` takes the same filters (it still lists cancelled items).
- **Token API and MCP:** `GET /api/search` with the same parameters (`q`, `regex`, `limit`, the filters; `tag` may be repeated), and the tool `drtasks_search`, whose result is the command's output. `GET /api/tasks` takes the filters too.
- **How it works:** migration 10 adds an SQLite FTS5 table (`task_search`, one row per item, one column per kind of text) that triggers keep in sync with the items and their history, and indexes what is already there; a database made by migration 9 keeps its data. The bundled SQLite has FTS5 (a test fails clearly if it ever does not).
- **The web UI:** the search box of the backlog, the board and the Gantt chart searches the same text through `/ui/api/search` (no token, read-only) instead of only the titles; a match outside the title shows its field and excerpt as plain text. Until the answer arrives, or if it fails, the titles are searched.

### Blocked: a question goes to review

A developer that cannot go on without an answer hands the item in as **blocked** instead of as finished work. The question is the feedback, and the item goes to review like any hand-in, marked as needing an answer:

```bash
drtasks complete T-7 --name dev-1 --blocked --feedback "Which table holds the users? What I tried: ... What I need: ..."
```

- **Who is asked.** The reviewer of the item (the reviewer role, as for any review) is woken with `REVIEW T-7 ... BLOCKED, NEEDS AN ANSWER`; the implementer feedback is the question. `drtasks show` says `status: in_review (blocked: needs an answer)`, and the web UI marks the item "Blocked, needs an answer" (on the board, in the backlog and in the detail). With no reviewer role the architect answers it.
- **The answer.** `drtasks reject T-7 --name rev-1 --comment "<the answer>"` sends the item back to the **same developer**, and its next `wait` prints `ANSWER to your blocked question on T-7 (from the reviewer; ...)` with the answer before the task. The history says `blocked` and `answered`, not `completed` and `rejected`. `drtasks approve` is for a question that needs no more work.
- **Not a review round.** Neither the question nor its answer counts as a review round (`review rounds` and the review numbers of the segments only count rejections). A second blocked hand-in works the same way.
- **Confirmation unchanged.** Folder and branch confirmation with the person is not a blocked case: the developer still asks for the yes in the chat. The developers' and reviewers' prompts say to ask the person only for what the owner cannot give (a permission or a login, a decision that is the person's).
- **Codex.** A Codex developer hands the item in with the MCP tool `drtasks_complete` (`blocked` set to true); the answer comes back into its thread as a delivery message.
- **MCP.** `drtasks_complete` takes the optional `blocked` flag (the same words as the command).

The old `BLOCKED:` progress note is no longer the way to ask: a note written by an older session still shows as before (see below).

### Notes: answering a blocked developer

A session always keeps a connection open: `drtasks hold <id>` in the background while it has an item, `drtasks wait` while it has none. It never ends a turn without one, also when it has a question for the person: it keeps the connection open and asks in the chat. A question for the owner goes through a [blocked hand-in](#blocked-a-question-goes-to-review). A `hold` can only end or ping, so any other answer goes through a note:

```bash
drtasks note T-7 --text "Use **table A**; see the design."          # as the architect
drtasks note T-7 --text "Check the tests too" --name rev-1          # as a session
```

`drtasks note` sends markdown text to the session that holds the item (its implementer, or its reviewer while it is being reviewed; an item nobody holds yet takes it for the session it is pinned to). Delivery:

- **Through the open connection.** The holder's `drtasks hold` ends at once with `note from architect on T-7: <text>` and a `next:` line that says to act on it and run `hold` again. The sender sees `delivered`.
- **Queued.** A note sent while the session has no connection is stored and printed, exactly once, the next time it runs `hold`, `wait` (before any new task) or `register`; the sender sees `queued`. `drtasks show T-7` lists notes that are still queued, and every note is an event of the history (sender, recipient, delivered or queued or dropped).
- **Refused** for a done or cancelled item, a container, and an item that nobody holds and that is not pinned (with a message and a `next:` line). A cancel, or a change of the pin, drops the notes of that item that were not delivered yet.
- A note is untrusted text for the receiving agent, like task text. MCP: the tool `drtasks_note` (`id`, `text`, optional `name`) prints what the command prints. Migration 9 adds the `task_notes` table (a database made by migration 8 keeps its data).

The web UI marks an item whose last progress note starts with `BLOCKED` with "Blocked, waiting for an answer" (text, not a status) in the backlog, on the board and in the detail, and shows the notes in the history. An item handed in as blocked is marked "Blocked, needs an answer" (see above).

### Cancel an item

```bash
drtasks cancel T-7 --reason "Replaced by T-12: the **design** changed."
```

`drtasks cancel` drops an item that is no longer wanted. The reason (markdown) is required and is kept in the history with who cancelled; `drtasks show` prints it. Any item that is not done (`todo`, `blocked`, `in_progress`, `stalled`, `in_review`, `reviewing`) becomes `cancelled`; a `done` or an already cancelled item is refused. Cancelling a container (epic, feature, story) cancels it and every work item below it that is not done, with the same reason, in one transaction.

- **Final.** A cancelled item cannot be reopened; create a new task instead.
- **The holder is told.** A session that holds the item (or its review) loses the hold: its `drtasks hold` ends with `hold ended: T-7 was cancelled: <reason>` and a `next:` line that says to stop and run `drtasks wait` again. A cancelled item is never handed out, also not to a session it is pinned to, and calls on it (`start`, `progress`, `complete`) are refused with `was cancelled`.
- **No points.** Cancelled items are left out of total points, done points, container progress and the unpointed count, and never count as done.
- **Dependents are not unblocked.** An item that depends on a cancelled one stays `blocked`, and `drtasks show` says `dependency T-7 was cancelled`; remove the dependency yourself with `drtasks depend T-9 -T-7` (or cancel the dependent too). `drtasks cancel` lists the dependents that stay blocked. A new dependency on a cancelled item is refused, and nothing can be added under a cancelled container.
- **No migration.** The status is plain text in the same column; a database from before keeps working unchanged. MCP: the tool `drtasks_cancel` (`id`, `reason`, optional `name`) prints what the command prints.

### Reopen completed work

When a done task or bug needs corrective work, reopen the same item with a required markdown reason:

```bash
drtasks reopen T-7 --reason "The regression still occurs on the latest release."
drtasks reopen T-8 --reason "Needs a follow-up pass." --backlog
```

By default it returns to `todo` and is eligible for work immediately. `--backlog` parks it until the owner role or the person runs `drtasks ready`. The title, text, points, tags, hierarchy, dependencies, role, pins and reviewer settings stay the same; the last worker is preferred while listening, cost segments and review rounds keep accumulating, and the rating remains until a later approval changes it. Each reopen records its reason and actor. Dependents still in `todo` become computed `blocked`; dependents already in progress, in review or done are left alone and listed in the output. Containers follow their children. Only the person or a same-project session of the item's owner role may reopen it. Cancelled items remain final, and containers or items in any status other than done are refused.

Token API: `POST /api/tasks/:id/reopen` with `{"reason":"...","backlog":false,"name":"owner-session"}` (`name` is optional for the person). It returns `{task, unchanged_dependents}`. MCP: `drtasks_reopen` accepts `id`, `reason`, optional `backlog` and optional `name`; its output matches the command. The server wakes waiting sessions after the change. Migration 26 adds a search trigger for reopen reasons; no database column was added.

### Hierarchy and points

`epic > feature > story > task or bug`. Give the level with `--kind` and the item above with `--parent`; containers need no role and take no points, and are never handed to a session:

```bash
drtasks create --kind epic --title "Big goal"
drtasks create --kind feature --parent T-1 --title "Part of it"
drtasks create --kind story --parent T-2 --title "A slice"
drtasks create --parent T-3 --title "Do it" --role dev --points 2
drtasks list --tree
drtasks show T-1        # a container shows its points progress, a summary of its children and its time span
```

A container's progress is the points of its done tasks and bugs over all of them, at any depth; items without points count as 0 and are reported. `drtasks show` also prints `first started`, `finished`, `waited` and `review rounds` for a work item (the data a Gantt chart needs).

### Bugs

A bug is a work item like a task, under a story. Record one you found during a review with `--found-in`:

```bash
drtasks create --kind bug --parent T-3 --found-in T-7 --role dev --title "Percent is wrong for an empty container"
```

### Tags, dependencies, pins and priority

```bash
drtasks create --title "Add X" --role dev --tag backend --tag area:auth          # tags: a-z 0-9 - _ : .
drtasks tag T-5 +ui -sprint-1       # add and remove
drtasks tags                        # every tag with its count
drtasks list --tag ui --tag backend # items with all of these tags

drtasks create --title "Use X" --role dev --depends-on T-3 --depends-on T-4      # waits until both are done (tasks or bugs, not containers)
drtasks depend T-5 +T-3 -T-2        # change them later; no changes shows them

drtasks create --title "Add X" --role dev --agent dev-2 --priority 5   # only dev-2 gets it; higher priority first
drtasks assign T-5 --agent dev-2    # pin later
drtasks assign T-5 --any            # unpin
drtasks assign T-5 --priority 10
drtasks list --agent dev-2
```

Tags are labels only. A task with an open dependency shows `blocked` and is not handed out until every dependency is `done`. A pinned task goes only to that session (and waits when it is not listening). `assign` works on `todo` items.

### Owner role

Every item has an **owner role**: the role responsible for it. It is set with `--owner-role` on create, or left out. Then the item takes its parent's owner, shown as inherited (`owner: lead (from T-1)`); without a parent owner it takes the role of the session named with `--name`, which is also recorded as the creator (`created by:`). With none of these the create is refused, and the next line says what to add. The owner is shown in `drtasks show`, as the Owner column of the backlog (hidden until you show it) and in the task drawer.

```bash
drtasks create --kind epic --title "Big goal" --owner-role lead        # owner: lead
drtasks create --kind feature --parent T-1 --title "Part of it"         # owner: lead (from T-1)
drtasks create --title "Add X" --role dev --name architect-2            # owner: architect, created by architect-2
drtasks edit T-2 --owner-role qa                                        # one edited event in the history
drtasks list --owner-role qa                                            # an inherited owner counts
```

The owner does not change routing: reviews are still routed as described below.

### Reviewer routing and the architect override

A new task or bug always has a reviewer role: without `--reviewer-role` it is the item's owner role (its own, or the one it inherits), so its review goes to a session of that role through `wait`, and `drtasks show` says `reviewer role: architect (default: owner)`. Its reviewer role can be changed to another role but not cleared: `drtasks assign T-5 --no-reviewer` is refused with a `next:` line. Items from before this rule have no reviewer role and keep the manual review: the architect decides them with `approve` and `reject` without `--name`. They are not announced; find the ones waiting with `drtasks list --status in_review`. With `--reviewer-role` a finished task is routed to an idle session of that role instead (`--reviewer-agent` pins the review to one session):

```bash
drtasks create --title "Add X" --role dev --reviewer-role reviewer
drtasks assign T-5 --reviewer-role reviewer       # or: --no-reviewer, --reviewer-agent rev-1, --any-reviewer
```

The reviewer session runs `drtasks wait` like a dev and gets a REVIEW block (the work, who implemented it, the implementer's feedback). The review is `reviewing` at once; it confirms folder and branch with you, runs `drtasks review-start T-5 --name rev-1`, then `hold`, checks every acceptance criterion, and decides:

```bash
drtasks review-start T-5 --name rev-1
drtasks approve T-5 --name rev-1 --comment "criteria 1-4 verified by running the tests"
drtasks reject T-5 --name rev-1 --comment "- fix A
- fix B"
drtasks release-review T-5 --name rev-1     # give the review back so another reviewer can take it
```

**Unanswered-work digests.** These server-wide settings apply to every project. After `DRTASKS_REVIEW_WAIT_SECS` (1800 s), the owner role gets one digest per project for unattended work, with a section for reviews waiting, todo items nobody has picked up, stalled work, blocked hand-ins waiting for an answer, and items waiting on a limited agent. Each section is oldest first and includes the age and reason. Reviews with no available reviewer, busy reviewers, or a missing/busy/limited pinned reviewer are included; a newly waiting item triggers an earlier digest once it reaches its first-wait threshold. The server checks every 30 seconds. Repeats back off by `DRTASKS_REVIEW_BACKOFF_FACTOR` (2) up to `DRTASKS_REVIEW_BACKOFF_CAP_SECS` (86400 s). A newer digest replaces an unread one, and a group with no unattended work stops its schedule and drops its unread digest. The digest is delivered at the owner's next `wait` or `register` and never interrupts a busy `hold`. Scheduling is kept in memory: a server restart starts the first-wait schedule again. A rejected item that is completed again counts as a new review. `DRTASKS_REVIEW_WAIT_SECS=0` switches reminders off.

**The architect override**: `drtasks approve T-5` and `drtasks reject T-5` without `--name` always work on an item that is in review, at any stage and with or without a reviewer role. `--name` is only for the reviewer session that holds the review.

**The owner override.** The owner role of an item (its `owner_role`, see [Owner role](#owner-role)) can decide a review that another session holds, or that nobody holds yet, but only as `drtasks approve T-5 --name <owner session> --override --comment "<why>"` (or `reject`): the flag and a non-empty comment are both required, and the history records it as `approved (override)`. A session of another role is refused, and so is any owner session without `--override`; the refusal names what to add. `DRTASKS_REVIEW_OVERRIDE=0` switches the owner override off: then only the reviewer that holds the review decides it. The person (no `--name`) keeps the architect override as before.

**Reassigning a waiting review.** While a review waits (in review and held by nobody), the owner role can give it to another reviewer: `drtasks assign T-5 --name <owner session> --reviewer-role <role>` or `--reviewer-agent <session>`. The person can do the same without `--name`. The item pin and its priority stay the person's to set, and a held review cannot be reassigned. The history records who made the change (`reviewer_role` with the session).

### Overall quality ratings

A finished task or bug has one optional overall quality rating: a whole number from 1 to 10, with an optional comment of at most 500 characters. A task done by several sessions still has one rating on the task. Only `done` tasks and bugs can be rated; cancelled items and containers cannot. Rate as the person with no `--name`, or as a session of the task's owner role in the same project. The rating can be changed by setting it again.

Set it while approving, in the same transaction, or later:

```bash
drtasks approve T-5 --rating 9 --rating-comment "all acceptance criteria verified"
drtasks rate T-5 --rating 8 --comment "good result"
```

Each change adds a `rated` history event with the old and new value and the actor. The Task payload from the token API, `/ui/api`, MCP, `show`, `list` and search hits includes `rating` and `rating_comment` (null when unrated). `POST /api/tasks/:id/rate` takes `{rating, comment, name}`; `POST /api/tasks/:id/approve` also accepts optional `rating` and `rating_comment`. MCP exposes `drtasks_rate` and the same optional rating fields on `drtasks_approve`.

An epic, feature or story shows a computed average of rated tasks and bugs below it at any depth, rounded to one decimal, plus the count used; unrated and cancelled work is excluded. No rated work means no average. Container ratings are calculated when read and are never stored. The web UI shows the rating and comment on task detail and has an optional sortable **Rating** Backlog column, off by default.

### Takeover, display names and resuming

A session gets a server-issued id on first registration. The Claude Code session id or Codex thread id maps to that stable id; the session name remains a unique label for people and CLI commands. Registering the same native id under a free new name renames the label without creating another session. A name held by another session cannot be used for that rename. A different native id using a live name is refused unless `--takeover` is given. When the old session is no longer live, its row is archived under a generated `[retired …]` label; its task, review, note and event references keep the old id and name snapshot, and do not move to the new session.

```bash
drtasks register --role dev --name dev-1 --takeover     # replace the live session; its open wait ends
```

The same native id registering again resolves to its existing session even when the label changed. A resumed session runs `drtasks register --role dev --name dev-1` and then `drtasks wait --name dev-1`, which prints a CONTINUE block for an item it was working on (the same hold command, no new start). A client without a native id receives a server id and saves it under `$XDG_STATE_HOME/drtasks/session_ids` (or `~/.local/state/drtasks/session_ids`), in a file keyed by the canonical working folder; it survives shell restarts and stays outside the project and `~/.config`.

Claude MCP registration does not trust `CLAUDE_CODE_SESSION_ID` inherited when the MCP process started, because `--continue` can make that value stale. If the caller's native ID is not yet known, MCP creates a pending server-issued identity for the supplied label and does not use the shared per-folder identity file. The first CLI or hook registration with the active Claude session ID binds it to that same session. Statusline and limit hooks resolve their native id through the server's exact native-id mapping. A Claude fork is a new native session; CLI registration reads the `derived-from` fork record from that session's transcript and links its parent. Claude subagents share the parent's native id and do not register. Codex fork metadata is recorded as `derived_from`; a registration explicitly marked as a spawned subagent is refused.

Sessions are shown by a display name that follows the Claude Code session title, including a later `/rename`; the running `wait` and `hold` pass changes on by themselves. Set one explicitly:

```bash
drtasks register --role dev --name dev-1 --display "Dev One"
drtasks rename --name dev-1 --display "Dev One"
```

### Codex sessions and the host bridge

A Codex session joins drtasks as any other session does, with its Codex thread: `drtasks register --role dev --codex-thread <thread id>` (or the same field of the MCP tool). The server stores the thread and `drtasks sessions` shows it. Storing a thread does not make the session reachable: a Codex session is reachable only while the host bridge heartbeats for it. Run `drtasks bridge` in the background on the host (the server can stay in Docker). For each registered thread the bridge opens a connection to the Codex app-server (over `DRTASKS_CODEX_SOCKET`), checks that the thread can be read (`thread/read`), and sends the server a heartbeat for each reachable one. Before it waits for or delivers work, it checks that the saved thread matches the thread in the server's session record; on mismatch it warns once for that session and skips it. Entries absent from the server are also warned about once and ignored. A session whose heartbeats stop shows `unreachable` after `DRTASKS_CODEX_HEARTBEAT_SECS` (30 s); a new heartbeat restores it, with no registration again. The bridge keys its state by the internal session id. On first use of a name-keyed state file it matches names and threads against the server, writes a `.json.bak` backup, then saves the migrated id-keyed state.

`drtasks register` saves a Codex thread in the host bridge file only when using the default host server URL (`http://127.0.0.1:8787`). When registering against another URL, it skips that write; set `DRTASKS_BRIDGE_STATE` to an explicit isolated file if a separate bridge should serve that server. Demo and throwaway-server scripts use temporary bridge state and clear `CODEX_THREAD_ID`.

While a Codex agent holds an item, the bridge keeps a hold open on its behalf. Task-assignment messages put a `drtasks_progress` call with note `received` first; that holder call records `received_at` separately from the later branch/folder confirmation. The UI and `drtasks show` report `queued in the thread, not received yet`, `received, waiting for your confirmation`, or `started`. The bridge treats successful `codex queue` as transport acceptance only and keeps its acknowledgement timer alive with periodic transport notes. It never reads the thread history or searches message content. When an item ends, its hold ends; a cancelled or reassigned item is queued as a message. A note may be lost if the bridge stops after the hold returns it but before queueing it, since the server has already handed it over.

The bridge also reads the Codex account's rate limits (read-only, so it never takes a writer slot): on start, on each `account/rateLimits/updated` notification, and every `DRTASKS_BRIDGE_QUOTA_SECS`. The account is named from the Codex `accountId` (`codex-<id>`, provider `openai`); its 5-hour and weekly windows are posted as readings (`source` `codex_app_server`), and the Codex sessions of this bridge that have no account are linked to it. A window of another length (not about 5 hours or a week: the server stores only `5h` and `weekly`) is not posted; the bridge logs it, and the stored readings are left as they are. A failed read posts nothing: the stored reading goes stale and is never deleted. The bridge also reports the model and the reasoning effort that each readable thread reports, through the same app-server read: they are stored on the session with their time, and a value the app-server does not report is left as it is (never guessed). `drtasks sessions` shows them like any other session's values.

**The prompt of a Codex session, and when it is reachable (T-111).** `drtasks register --codex-thread <id>` prints `prompts/codex.md` instead of the role prompt. It says that the host bridge listens and holds on the agent's behalf, that the first action of every delivery is to call `drtasks_progress` with note `received`, and that the agent must not run `drtasks wait` or `drtasks hold`. A session registered again without the flag keeps its stored thread, so it keeps this prompt. The bridge uses a light `thread/read` without turns for reachability, model and effort. That read is not proof that a client has the thread open: real-client findings from T-111/T-113 showed that the daemon can read a stored thread nobody holds, and its `notLoaded` status cannot distinguish a thread open in VS Code or a terminal from one not open.

**The thread is found by itself (T-113).** A Codex agent does not need to pass its thread when it registers. Checked against the real Codex (0.166.0, a throwaway thread, deleted afterwards): the MCP server process that Codex starts has no `CODEX_THREAD_ID` in its environment (it starts once, before a thread exists), but Codex puts the thread in every MCP tool call, as `_meta.threadId` (and `_meta["x-codex-turn-metadata"].thread_id`). So `drtasks_register` takes the thread from the call when the `codex_thread` argument is not given. The shell commands the agent runs do have `CODEX_THREAD_ID` (with `CODEX_SANDBOX_NETWORK_DISABLED=1`), so `drtasks register` uses it when `--codex-thread` is not given. An explicit thread always wins; a blank one counts as not given; a Claude session sends neither and registers without a thread, with the normal prompt. The choice is the plain functions `codex::thread_in_call` and `codex::thread_for_register`. The `next:` line that `register` prints for a session with a thread says not to run `drtasks wait` or `drtasks hold`: the bridge does it. The MCP server is the installed `drtasks` command, so it takes effect after `scripts/install.sh` has installed the new CLI and Codex has restarted its MCP server (a new Codex session does).

A reachable Codex session counts as a connected reviewer, and an unreachable one as not connected (`waiting: no reviewer of role <r> is connected`). The Codex app-server protocol is experimental; see `docs/superpowers/specs/2026-11-codex-bridge-findings.md`. `drtasks bridge --once` runs one pass and exits, as a check.

**Delivery of work to a Codex session (T-155).** The bridge queues each message with `codex queue --thread <id> --message <text>` and includes a delivery id so a repeated message can be ignored. A successful queue command means only that transport accepted the message. If a thread is running, delivery waits. If the bounded activity read says idle and the holder has not called the server after `DRTASKS_DELIVERY_TIMEOUT_SECS` (120 s by default), the bridge queues the same id once more with `--resume`; after the second timeout it tells the owner role once. Before every queue, retry, waiting refresh or owner notice, the bridge re-reads the task through the compact `GET /api/tasks/:id/delivery` endpoint and verifies it is still `in_progress` or `reviewing` and held by the same session. A completed, released, cancelled, reassigned or already-received delivery is dropped. The separate endpoint returns only status, holder ids and receipt time. Startup and later passes reconcile persisted deliveries and task markers against that endpoint, so stale records cannot block a new wait. Duplicate task arrivals collapse to one delivery per currently held task, and a process lock on the bridge state prevents concurrent bridge instances from queueing the same arrival. Once `received_at` is set, the task delivery is removed and never retried or reported as not started. Bridge state preserves attempts across restarts. A transport refresh every 300 s keeps the server's acknowledgement timer alive without recording receipt.

The activity signal comes from at most the last 16 KiB of the thread's rollout file, sought from the end; the bridge does not read its history or message content. A trailing `task_started` without a later `task_complete` is treated as running, and the latest completion as idle. An unreadable or unrecognized tail is unknown, so delivery waits without retry. An approval wait looks like a running turn. The developer could not check live Codex clients: the light `thread/read` values during running and idle turns, or for VS Code-open, terminal-open and closed threads, were not tested here. Earlier T-113 checks found `status.type: notLoaded` for open threads in VS Code/terminal and for a stored thread that was not open, so that status does not distinguish them. The selected activity signal is the bounded rollout tail. Its signal can be unknown if start/completion events fall outside the tail.

For a server ping, a running turn gets a bridge progress note; an idle turn gets one queued nudge asking the agent to call `drtasks_progress`. If no agent response arrives by the server timeout, the item shows stalled. An unknown activity signal gets neither a synthetic answer nor a nudge.

**Live-check runbook (architect).** With a disposable real Codex thread and isolated server/bridge state, verify: (1) an assignment queues one message whose first action is `drtasks_progress` note `received`; (2) receipt stops retries and is separate from branch/folder confirmation; (3) an idle unreceived thread retries once with the same delivery id and then notifies the owner; (4) a running thread waits without retry; (5) an idle ping queues one nudge, a running ping gets a bridge progress note, and an unanswered ping becomes stalled; (6) repeat after restarting the bridge; (7) compare light `thread/read` with the rollout-tail signal while the thread is running, idle, open in VS Code, open in a terminal, and closed. Approval waits count as running. Use temporary `DRTASKS_BRIDGE_STATE` and unset `CODEX_THREAD_ID`; do not use the real database or `~/.config`.
- **Version check:** at start the bridge reports `codex --version` and checks that `codex queue` exists. Without it, every Codex session shows `unreachable` and nothing is sent. `DRTASKS_CODEX_BIN` names the `codex` command (default `codex` on the PATH).
- **Notes, reviews and items still held** use the same queued delivery path. Each gets its own delivery id and the same repeat instruction; no marker is read to infer receipt. A note can be lost if the bridge stops after the server returns it and before the queue accepts it.
- **Listening:** the bridge keeps one long `wait` open for each reachable Codex agent that may take work. While the agent holds a work item no wait is open for it. The wait ends within 30 s when the agent leaves the bridge state or the bridge stops; a failed wait is tried again every 2 s, and in-progress deliveries remain in bridge state meanwhile.

### Leaving drtasks (deregister)

`drtasks deregister --name <session>` ends a session on purpose (T-112). What the session holds goes back to the queue, as `release` and `release-review` put it there. Its Codex thread (if it has one) is cleared, and its open `wait` ends with a line that says so. The session stays in the list, idle, until it registers again; deregistering twice is not an error. The MCP tool is `drtasks_deregister`, with the same words.

For a Codex session the same command also removes its entry from the bridge state (`~/.config/drtasks/bridge.json`, or `DRTASKS_BRIDGE_STATE`), so the bridge stops checking the thread at its next pass and queues nothing more into it, even while the Codex thread is still open in VS Code or a terminal. A bridge that is not running does not make the command fail. The bridge keeps its own pass in mind: the entry is removed before the server is told, and the bridge reads the file again before it delivers, so a delivery already queued before the command is not repeated.

**Undo:** register the session again, with its thread for a Codex session: `drtasks register --role <role> --project <project> --name <name> --codex-thread <thread id>`. The bridge checks the thread again at its next pass.

### Model and effort of a session

A session can show the model it runs on and its reasoning effort, each with the time it was last set. Set them when you register: `drtasks register --role dev --model <name> --effort <level>` (the MCP tool takes the same fields). Change them later with `drtasks sessions set --name <session> --effort <level> [--model <name>]`; the value you do not give stays as it is, and its time does not move. `drtasks sessions` shows them as `high (2 h ago)`, `high (just now)`, or `unknown` when nothing was ever set (nothing is guessed). A value set more than 24 hours ago is shown as `stale`, in the session payload (`model_stale`, `effort_stale`) and on the Sessions page. A model or effort is 1 to 40 characters.

**The model is reported by itself.** Each `wait` and `hold` reads the model of the latest assistant message from the session's own Claude Code transcript (the model name only: the text is never read or kept) and sends it to the server, which stores it with the time it was reported. If the transcript cannot be read, or names no model, the stored model is left alone and nothing is guessed. The effort is never read: set it with `register --effort` or `sessions set --effort`.

### Provider accounts and quota

A session can name the **provider account** it uses, so that the quota of that account (its 5-hour and weekly windows) is shown once for all the sessions on it: `drtasks register --role dev --account <label> --provider anthropic` (or `--provider openai`; without `--provider`, a session with a Codex thread is openai and any other is anthropic). The label is yours to choose, 1 to 40 characters; the account is created on first use, and every session that names the same label shares it. Change it later with `drtasks sessions set --name <session> --account <label> [--provider <p>]`.

```bash
drtasks accounts                                  # every account: its provider, its sessions, the 5h and weekly windows
drtasks accounts set home --window 5h --used 42   # a reading by hand (the manual fallback)
drtasks accounts set home --window weekly --used 55 --resets 2026-11-25T00:00:00Z
```

A window is `5h` or `weekly`; the used percent is a number from 0 to 100; a reset time is UTC. A window with no reading shows `unknown`: it is never shown as 0. A reading is `fresh` while it is younger than `DRTASKS_ACCOUNT_STALE_SECS` (900 s by default), `stale` once it is older, and `reset` once its reset time has passed (then the old percent is not shown as current, and the window waits for a new reading). The server stores numbers only; it never holds a provider credential. The readings are pushed from the host (a Claude Code status line, the Codex bridge) or by hand as above. `GET /api/accounts` (token) and `GET /ui/api/accounts` (read-only, no token) give the same data; the sessions payload carries the `account` of each session. **The Claude status line reports the numbers.** Claude Code passes the 5-hour and weekly usage of the account to a status line command on stdin, for claude.ai Pro, Max and Ultra after the first API response of a session. `drtasks statusline` reads that JSON, reports the windows that are there for the session's account (its own account, else the label in `DRTASKS_ACCOUNT`, which also links the session to it; without either, the reading is dropped and the answer says why), and prints a short text for the status bar, such as `5h 23% · wk 41%`. The same values are reported once a minute at most; a changed value is reported at once. A window that is absent is not sent as 0. A bad input, an unknown session, no token or an unreachable server prints nothing and exits 0.

`drtasks setup` adds the status line only when Claude Code has none (a dry run unless `--apply`, with a backup of the settings file first, and `--remove` undoes it). A status line of your own is never changed: the command prints how to chain the usage report after it. Set `DRTASKS_ACCOUNT` in the environment of the Claude Code session to name its account before it has one.

The MCP tools are the same: `drtasks_register` and `drtasks_sessions_set` take `account` and `provider`, and `drtasks_accounts` and `drtasks_accounts_set` print what the commands print.

## The web UI

The header order is Dashboard, Backlog, Kanban, Gantt, Sessions. The logo and `/` open the Dashboard; old `/` Backlog bookmarks now show the Dashboard, and the Backlog is at `/backlog`. The header's shared time range (Today, This week, This month, This year, All time or custom dates) scopes the summary and the Backlog, Kanban and Gantt filters; its `range`, `range_from` and `range_to` query values travel with those views. The header controls (Time range, Project and the custom From and To dates) are one family: the label to the left of the field, the same field height, border and focus ring, on one row that wraps on a phone (`ui/src/components/headerControl.ts`). Weeks start on Monday and boundaries use local calendar days. Done items count by `finished_at`, cancelled items by `cancelled_at`, and all unfinished items by `created_at` (a missing finish/cancel date falls back to creation). The summary's points per million tokens uses only done items in the chosen range.

Open **http://127.0.0.1:8787/**. The Dashboard opens first. The UI is read-only and never changes work (every change goes through the CLI or the MCP tools with the token). It updates live through a change stream, so an open view follows the work.

The Backlog Columns menu has 23 choices. Project follows ID and is on by default only for All projects; its explicit choice is stored separately, so existing saved columns and the ten-column single-project default stay unchanged. Reset to default clears that override and restores the contextual default. Rating is optional and off by default.

The closed Status, Kind, Role and Agent multi-choice controls use the same native select appearance as the header; opening one shows tickable rows.

- **Backlog** (`/backlog`): every item in a table (id, kind, title, status, points, role, pinned agent, holder, priority, tags), with Status, Kind, Role and Agent multi-choice dropdowns (any selected value within a field matches, fields combine with AND), an Issue selector, tags and text search (everything written about an item, not only the title). Tags are ranked from items in the selected project, or all items with no project: the row shows up to ten tags, with the six used by the most items first (ties by newest item, then tag name), followed by the four newest from the rest (ties by tag name). The row is alphabetical. **More tags (N)** opens a searchable list for the remaining tags. Selected tags stay visible even when a shared link's tag is absent from the selected project. All selected tags must match; URLs keep the existing `tag=` parameter. The header's project selector is the only Project control; its `project` query filters Backlog, Kanban, Gantt and Sessions, and no project means all projects. Filters live in the address (`?status=in_review&status=todo&tag=ui`), so repeated values can be shared; old single-value links still work. Cancelled items are shown dimmed with a struck-through title. The table lists **one page of rows at a time** (25, 50 or 100 rows; 50 by default): the rows that are visible count, so an open parent's children are on the page and a closed one's are not, and a page can start inside a subtree (each row keeps its indentation, and its parents are named in the tooltip of its title). Under the table are first, previous, next and last, "Page 2 of 5" and "Rows 51 to 100 of 230" (said politely to screen readers). `page` and `size` are in the address (`?page=2&size=25`), an invalid or out-of-range value becomes the nearest valid one, and changing a filter or the search starts again at page 1; "Expand all" and "Collapse all" act on the whole tree and a live update never moves you off your page. The **Columns** button above the table chooses which columns it shows (a checkbox per column and a count out of 23): the ten of today, and Branch, Reviewer, Dependencies, Review rounds, Created, Updated, First started, Finished, Issue, **Rating** and **Tokens**, which are off by default. **Tokens** is the cost of an item as one short figure (output + cache writes + fresh input, `1.2M`; cache reads are left out because they would drown the real work; the title has the four exact counts; `n/a` while unknown, `at least` while a segment is; a container shows the sum below it) and sorts by that figure, empty last. The Title cannot be hidden; "Reset to default" brings the ten back. The choice is a view preference kept in this browser (localStorage, not in the address; "Clear filters" leaves it alone), and the table works with the defaults where the storage is blocked. **Every column header is a button that sorts the table** (the arrow shows the direction, `aria-sort` says it, and a polite message says "Sorted by Points, descending"): one click is ascending, a second is descending, a third goes back to the default order, one column at a time. ID sorts by the number (T-9 before T-10), Kind by the hierarchy, Status by the workflow, Points, Rating, Priority and Review rounds as numbers, Tags by how many, Dependencies by count, the date columns chronologically, the text columns alphabetically (case-insensitive); an empty value (no points, no agent, no date) is always last, whichever way the sort goes, and ties are ordered by id. By default the sort orders the **siblings under each parent**, so the tree stays a tree (indentation, parents, expand and collapse); the **Flat list** switch, shown while a sort is active, sorts all rows together without indentation (each row names its parents in the tooltip of its title). The sort is in the address (`?sort=points&dir=desc&flat=1`; the default order writes nothing), starts again at page 1 when it changes, survives a reload and a live update, is cleared by "Clear filters" and by hiding the sorted column, and is not stored in the browser. On a phone, where the rows are stacked cards without headers, a **Sort by** select offers the same choices.
- **Kanban** (`/kanban`): the tasks and bugs as cards in columns by status, with a **Backlog** column before To do for the items nobody has released yet (`backlog`, hidden while empty), optionally in swimlanes (epic, feature, story, role, agent or holder). Uses the same multi-choice filters and header project as Backlog. Cancelled items are hidden until the **Cancelled** filter is on (`?cancelled=1`).
- **Gantt** (`/gantt`): the actual timeline of the work as a tree, with a free time range (zoom, pan, From/To, an overview strip). Uses the same multi-choice filters and header project as Backlog. A cancelled item is a neutral bar that ends when it was cancelled; cancelled items are hidden until the **Cancelled** filter is on.
- **Sessions** (`/sessions`): who is registered, what each session holds, and what is stalled or not getting work. The project chosen in the header (`?project=`) filters it, and the side panel and the "roles without a session" warning too: a session belongs to the project it registered with. Above the cards, the **Accounts** strip shows the accounts of the project (a project's accounts are those its sessions name): each with its provider and label, how many sessions use it, and its 5-hour and weekly windows, each as text (the percent, the reset time in your time zone, the age of the reading, and `stale`, `reset` or `unknown`) with a bar that is never drawn for an unknown or reset window. A session with no account says `no account (quota unknown)` on its card, and the strip says how many sessions have none. The strip is left out when there are no accounts and no sessions.

Session filters on `/sessions` cover name, display name and model search, role, listening/busy/idle/stalled/limited state, Claude/Codex provider and account label. Role, state, provider and account use the shared multi-choice dropdown: choose several rows, with any selected value matching within a field and different fields combining with AND. The closed control shows All, its one selected value, or the number selected; repeated `session_role`, `session_state`, `session_provider` and `session_account` query values are shareable, and old single-value links still work. The header project selector is the only project control and remains in the shared `project` query parameter; Clear filters keeps that project selection. The Account dropdown is hidden if no session provides an account label. The compact side panel is an independent cross-view list, and Dashboard Agents come from the dashboard API projection, so neither uses these page filters.

The UI remembers the time range across Dashboard, Backlog, Kanban, Gantt and Sessions. Backlog, Kanban and Gantt share their filters; each page remembers its own view settings, and Sessions remembers its filters. These preferences are stored in browser local storage and restored when you return to a page or open its plain address. If a URL includes any key from a preference group, that URL controls the whole group and updates the remembered choice. Project selection, table columns and theme keep their existing storage behavior.
- **Dashboard** (`/`, first in the header; `/dashboard` remains an alias): one page for the overview of a project (`?project=`, or all projects): **work by status** (a count and a bar per status, each linking to the backlog filtered by it), **needs attention** (reviews waiting with their reason and age, blocked items, stalled items, items waiting on a limited agent; each with its item link; and an account window at or above `DRTASKS_QUOTA_WARN_PERCENT`, named with its account and reset time), **agents** (state as a chip with its text, what each holds, the project when all projects are shown) and **quota** (the accounts of the project with their 5-hour and weekly windows, the same text and bars as the Accounts strip of the sessions page; `No account reports a quota.` when there are none), **tokens** (the range of the page: 7, 30 or 90 days, chosen with the buttons and kept in the address as `?days=`): the totals (billable, work, review, completed items), the five items that cost most (each linking to its item), and a graph of the range: work and review stacked per day, with the average billable tokens per completed task as a line; hover or focus a day for its exact numbers, or switch to a table of the same data. Unknown counts are never drawn as 0: an item with an unknown count is left out of the sums and the note says how many there are (`N items without cost`). Dollars are not shown. Counts use the short form (K, M, B) of the rest of the UI. The colours of the two series are `--chart-work` and `--chart-review` in the theme; they were checked with the palette validator. The architect and reviewer prompts do not describe the dashboard, so they are unchanged. It refetches when the change stream reports a change, works in light and dark themes and at phone width. The side panel of sessions is left out on this page, since the agents are on it. Its data is `GET /ui/api/dashboard` (see below for the figures it shows); the accounts come from `GET /ui/api/accounts` and the sessions from `GET /ui/api/sessions`, so the quota follows the project in the same way. **Provider logos (T-104).** Every account and session shows its provider's logo (`ui/public/provider-logos/*.svg`, plain files, no network) with the provider name as visible text: Claude for `anthropic`, Codex for `openai` and a neutral mark with the provider's own name for any other provider. Sessions use the account provider first, then a Codex thread, then a recognizable model name; when none identifies the provider, the UI shows a question mark labelled `provider unknown`. The logos are simple marks made for this UI, not the official brand logos.
- **Dashboard data** (`GET /ui/api/dashboard?project=<p>&days=7|30|90`, no token, read-only, live through the change stream): the counts per status (backlog, todo, blocked, in progress, in review, done; cancelled left out, a stalled item counts as in progress and a reviewing one as in review), the needs-attention lists (reviews waiting with reason and age, blocked, stalled, items waiting on a limited agent), the agents with a state (`listening`, `busy`, `limited`, `stalled`, or `offline` when none of these apply), the last ten history events, and the tokens of the range: totals (billable = output, fresh input and cache writes; cache reads apart), the five items with the most billable tokens, and one entry per day with work and review tokens, the completed tasks and the average billable tokens per completed task. An item with an unknown count in the range is left out of the sums and counted in `without_cost`; an unknown count is never shown as 0. A `days` other than 7, 30 or 90 is refused (400).
- **The drawer**: click an item and its detail opens beside the page (`?task=T-5`): text as rendered markdown, status, who holds it, dependencies, the attachments (images as thumbnails, files as downloads), a **Cost** section (a table with one row per segment: round, work or review, session, the four token counts, started and ended with the end reason, `so far` for an open segment and `no activity for N min` once its counts have not changed for more than 10 minutes; below it the sums for work, review and both, `at least` and the number of `n/a` segments when a segment is unknown), the history (a cancelled item shows its reason as markdown; notes show their sender, text and whether they were delivered; an edited item shows what changed with a collapsed "Previous version" of each long text, and `Edited <time ago>` in its header). Escape or a click outside closes it. `/task/T-5` is the same detail as a page.
- Light and dark themes (a toggle in the header).


**Releasing a UI change**: `scripts/install.sh` (the UI is built inside the image; the same release command as for everything else). For looking at the UI without touching real data, `scripts/seed-demo.sh` starts a throwaway server with a demo backlog (`scripts/seed-demo.sh stop` removes it), `scripts/screenshot.sh` takes screenshots with a headless browser, and `scripts/npm.sh` runs npm for `ui/` (`scripts/npm.sh test`).

## drtasks as a global MCP tool

Besides the CLI, `drtasks mcp` is an MCP server on stdio. Register it once at user scope and every Claude Code session in every folder has drtasks as native tools (`drtasks_register`, `drtasks_create`, `drtasks_cancel`, `drtasks_note`, `drtasks_list`, `drtasks_progress`, ...), without a pasted prompt:

```bash
claude mcp add --scope user drtasks -- drtasks mcp
```

The syntax is `claude mcp add [options] <name> -- <command> [args...]`: Claude's own options come before the name, everything after `--` is the server command. `--scope user` makes the server available in all your projects (the default `local` scope is one project, `project` writes a shared `.mcp.json`). The server reads the same `DRTASKS_URL` / `DRTASKS_TOKEN` / `~/.config/drtasks/token` as the CLI and never prints the token; if you need to pass a URL, use `--env DRTASKS_URL=http://127.0.0.1:8787 --transport stdio` before the name. `drtasks` must be on `PATH` (see Setup).

Check it:

```bash
claude mcp list          # drtasks: drtasks mcp - ✔ Connected
claude mcp get drtasks   # details of the entry
```

and `/mcp` inside a session shows the server and its tools. To remove it: `claude mcp remove drtasks`.

Allow the tools with the permission rule `mcp__drtasks` (see Permission rules above); it matches every tool of the `drtasks` server (`mcp__drtasks__*` is the same, `mcp__drtasks__drtasks_list` allows one tool).

**`wait` and `hold` stay background commands.** There is no tool for them on purpose: a blocking tool call runs in the foreground of the agent's turn and would stop you from chatting with an idle session, while the exit of a background shell command is what wakes the session up. So the agent still runs `drtasks wait --name <name>` (and `drtasks hold <id> --name <name>` while it works) with `run_in_background`; that is why the `Bash(drtasks *)` rule stays. `drtasks_register` warns when `drtasks` is not on `PATH`. Every tool result is the CLI's output, including the final `next:` line, so the role prompts work for both.

`drtasks_deregister` (see "Leaving drtasks") is one of them: it lets a session leave the task server on purpose.

Notes: the tools act in the folder Claude Code started the MCP server in (the project default of `drtasks_register` / `drtasks_create` and the default branch and folder of `drtasks_start`); pass `branch` and `folder` to `drtasks_start` / `drtasks_review_start` when they differ. Tools that act as a session always need your session name in `name`; nothing is inferred. Text arguments cannot be `-` (stdin is the protocol).

### Running the bridge on the host

The bridge (`drtasks bridge`) is the part of the system that runs **on the host**, next to the Codex app-server, not in Docker: the server can stay in its container and the bridge talks to Codex over the app-server's control socket (`DRTASKS_CODEX_SOCKET`) and to the server over HTTP with the same token as the CLI. It does three things for each registered Codex session: it checks that the thread can be read, sends the server a heartbeat for each reachable one, and delivers the work (tasks, reviews, notes) into the thread with `codex queue`.

**Requirements.** The `codex` command with `queue` (Codex 0.166.0 is the version this was built against; `queue` may change in a later version), a running Codex app-server daemon (`codex app-server daemon version` says `running`), and the `drtasks` command on the PATH, configured with the token as for any session. At start the bridge reports the Codex version and checks that `codex queue` exists; without it, every Codex session shows `unreachable` and nothing is sent. `DRTASKS_CODEX_BIN` names another `codex` command.

**Start it by hand** (foreground; stop with Ctrl-C):

```bash
drtasks bridge               # one pass every DRTASKS_BRIDGE_TICK_SECS (10 s)
drtasks bridge --once        # one pass and exit: a check that prints what it sees
```

**Start it on login** as a systemd user service (started on login, restarted after a failure with a ten-second pause):

```bash
scripts/bridge-service.sh render      # print the unit file, writes nothing
scripts/bridge-service.sh install     # writes ~/.config/systemd/user/drtasks-bridge.service, enables and starts it
scripts/bridge-service.sh status      # systemctl --user status drtasks-bridge.service
scripts/bridge-service.sh uninstall   # stops and disables it, removes that unit file
```

`install` writes only that unit file and enables it; it uses the `drtasks` on the PATH (or `DRTASKS_BIN`). It also resolves the `codex` command at install time (`DRTASKS_CODEX_BIN`, else `codex` on the PATH) and writes it into the unit as `Environment=DRTASKS_CODEX_BIN=<absolute path>`, with the directory of codex first on the unit's `PATH` (codex is a node script, and an nvm install keeps both in that folder). A systemd user service does not have your shell's PATH, so without this it reports codex as not found. When codex is not found, `install` warns and still installs the unit with no codex line; set `DRTASKS_CODEX_BIN` and run `install` again. A path with a space or another character systemd could misread is warned about and left out, so use a plain path. It needs a running systemd user manager (a login session); on a machine where you log in only over SSH without one, run `loginctl enable-linger "$USER"` once. The unit is `systemd/drtasks-bridge.service` in the repository; `systemd-analyze --user verify` checks it. Logs are in the journal: `journalctl --user -u drtasks-bridge.service`.

**Register a Codex agent.** Give the session the Codex thread it works in, with the same role and project as any other session:

```bash
drtasks register --role dev --project drtasks --name codex-1 --codex-thread <thread id>
```

The server stores the thread; the bridge stores the agent (name, project, thread) in `~/.config/drtasks/bridge.json` (`DRTASKS_BRIDGE_STATE`), so it needs no registration again after a restart. Registering against the default server stores the thread there; a different server URL does not write to that default file. An explicitly set `DRTASKS_BRIDGE_STATE` selects a separate state file. Registering again with the same name and thread keeps the delivery in progress.

**See reachability.** `drtasks sessions` shows a Codex session with `codex thread <id>, reachable` while the bridge heartbeats for it, and `unreachable` once the heartbeats stop (after `DRTASKS_CODEX_HEARTBEAT_SECS`, 30 s). A registered thread alone is never reachable. `drtasks bridge --once` says, for each agent, whether its thread can be read right now.

**Delivery and the client that runs the turn.** A message is queued with `codex queue` and runs as a turn in the Codex client that holds the thread. Approvals and the branch and folder confirmation of the work happen in that client (VS Code or a terminal), not in drtasks. A thread that nobody holds does not run anything by itself: the person has to open it in Codex. The bridge tells the owner role of the task when a message does not start in time (`DRTASKS_DELIVERY_TIMEOUT_SECS`, 120 s, after one retry).

## Configuration

Every `DRTASKS_*` environment variable the server, the CLI and the scripts read. `scripts/check-readme.sh` compares this table with the source, so a variable that is added to the code has to be added here. Server variables are set in `.env` (next to `DRTASKS_TOKEN`, one `NAME=value` per line): the compose file passes the whole file to the container (`env_file`), so no change to `docker-compose.yml` is needed; apply a change with `docker compose up -d`. CLI variables can be set in the environment or in `~/.config/drtasks/config` (see "Settings").

| Variable | Used by | Default | Meaning |
| --- | --- | --- | --- |
| `DRTASKS_TOKEN` | server, CLI, MCP | none (required; the server refuses to start without it) | The shared bearer token. The CLI also reads `~/.config/drtasks/token`, but the variable wins. `scripts/init.sh` creates `.env` and the file. |
| `DRTASKS_URL` | CLI, MCP, scripts | `http://127.0.0.1:8787` | Where the server is. |
| `DRTASKS_DB` | server | `/data/drtasks.db` | Path of the SQLite file inside the container (the volume is mounted at `/data`). |
| `DRTASKS_BIND` | server | `0.0.0.0:8787` in the container | Address the server listens on inside the container; compose publishes it on `127.0.0.1:8787` only. |
| `DRTASKS_PROMPTS` | server | `/prompts` | Folder with the role prompts (`<role>.md`), copied into the image from `./prompts`. |
| `DRTASKS_UI_DIR` | server | `/ui` | Folder with the built web UI (built into the image). |
| `DRTASKS_WAIT_SECS` | server, CLI | `1500` | How long one `wait` call blocks before the server answers "no task yet" (server); the CLI uses it plus 60 s as its HTTP timeout and asks again at once, so this never wakes an agent. |
| `DRTASKS_PING_AFTER_SECS` | server | `3600` | How long an `in_progress` or `reviewing` item may run without a call by its holder that carries its name before the server pings the holder; also the interval between repeated pings. |
| `DRTASKS_PING_TIMEOUT_SECS` | server | `600` | How long a ping may stay unanswered before the item shows as `stalled`. |
| `DRTASKS_PING_CHECK_SECS` | server | `30` | How often the server looks for items that need a ping. |
| `DRTASKS_MAX_ATTACHMENT_BYTES` | server | `10485760` (10 MiB) | The largest file one attachment may be, in bytes. |
| `DRTASKS_MAX_ATTACHMENTS_PER_ITEM` | server | `20` | How many files one item may have. |
| `DRTASKS_MAX_ATTACHMENT_TOTAL_BYTES` | server | `1073741824` (1 GiB) | Everything the server stores as attachments, in bytes (identical contents count once). The data volume may be nearly full, so this is the brake. |
| `DRTASKS_ACK_SECS` | server | `600` | How long a picked task or review may stay without a `hold`, `start` or `progress` of its session before it goes back to the queue (see Usage limits). |
| `DRTASKS_PIN_WAIT_SECS` | server | `7200` | How long a task waits for its pinned agent while that agent is limited, before the pin is dropped (two hours). |
| `DRTASKS_LIMIT_DEFAULT_SECS` | server | `3600` | How long a session counts as limited when the end of its limit is not known. |
| `DRTASKS_REVIEW_WAIT_SECS` | server | `1800` | First wait before an owner-role digest of unattended work; `0` switches reminders off (see Reviewer routing). |
| `DRTASKS_REVIEW_BACKOFF_FACTOR` | server | `2` | Whole-number multiplier (at least 2) for each repeat digest delay. |
| `DRTASKS_REVIEW_BACKOFF_CAP_SECS` | server | `86400` | Maximum seconds between repeat digests; when reminders are on, it must be at least `DRTASKS_REVIEW_WAIT_SECS`. |
| `DRTASKS_CODEX_HEARTBEAT_SECS` | server | `30` | How long a Codex session stays reachable after its last heartbeat from the host bridge (a number above 0, at most 3600). See Codex sessions. |
| `DRTASKS_REVIEW_OVERRIDE` | server | `1` | `1`: the owner role of an item may decide a review it does not hold, with `--override` and a comment (see Reviewer routing); `0`: only the reviewer that holds a review decides it. |
| `DRTASKS_STALL_SECS` | server | none | Deprecated alias of `DRTASKS_PING_AFTER_SECS`, used only when that one is not set (the server logs a notice). |
| `DRTASKS_COUNT_SECS` | CLI | `60` | How often a running `hold` re-reads the token counts of its session and sends them to the server when they changed (fractions allowed, at least 0.05). |
| `DRTASKS_RETRY_SECS` | CLI | `10` | The first pause between attempts while the server is unreachable (`wait` and `hold`); the next ones are three and six times as long (30 s, 60 s). Fractions allowed. |
| `DRTASKS_GIVE_UP_SECS` | CLI | `3600` | How long `wait` and `hold` retry a server that cannot be reached before they give up with `server unreachable for ...` and wake the agent (one hour). Any contact restarts the clock. |
| `DRTASKS_BRIDGE_TICK_SECS` | CLI | `10` | How often `drtasks bridge` checks the Codex sessions and reports the reachable ones (at least 0.5). |
| `DRTASKS_BRIDGE_QUOTA_SECS` | CLI | `300` | How often `drtasks bridge` reads the Codex account's rate limits from the app-server, as a backstop to the `account/rateLimits/updated` notifications (at least 10). |
| `DRTASKS_ACCOUNT` | CLI | (none) | The account label a Claude Code session reports its status line usage under, when the session has no account yet (`drtasks statusline`). |
| `DRTASKS_QUOTA_WARN_PERCENT` | server | `90` | An account's 5-hour or weekly window at or above this percent is a warning: the dashboard lists it under Needs attention, and the Accounts strip marks it. A number above 0 and at most 100. |
| `DRTASKS_ACCOUNT_STALE_SECS` | server | `900` | How old a reading of an account's 5-hour or weekly window may be before it is `stale` (a number above 0). See Provider accounts and quota. |
| `DRTASKS_BRIDGE_STATE` | CLI | `~/.config/drtasks/bridge.json` | The state file of the bridge: the Codex sessions it looks after (name, project, thread); set a temporary path for isolated servers and tests. |
| `DRTASKS_CODEX_SOCKET` | CLI | `~/.codex/app-server-control/app-server-control.sock` | The control socket of the Codex app-server daemon that the bridge connects to. |
| `DRTASKS_CODEX_BIN` | CLI | `codex` | The `codex` command the bridge runs for `codex queue` and `codex --version` (a path, or a name on the PATH). |
| `DRTASKS_DELIVERY_TIMEOUT_SECS` | CLI | `120` | How long an idle Codex thread may go without a holder receipt before the queued message is retried once and then the owner role is told (a number above 0). |
| `DRTASKS_WARM` | CLI | `1` | `0` turns keep-warm off: an idle `wait` is then never ended on purpose to keep the prompt cache of the session warm. |
| `DRTASKS_WARM_MARGIN_SECS` | CLI | `600` | Keep-warm ends an idle `wait` when at most this many seconds of the prompt cache of its session are left. |
| `DRTASKS_WARM_MAX_IDLE_SECS` | CLI | `28800` | After this many seconds without any work for the session (8 hours) keep-warm stops waking the agent and lets the cache expire. |
| `DRTASKS_CONFIG` | CLI | `~/.config/drtasks/config` | The settings file of the CLI (see Settings). It cannot be set inside the file itself. |
| `DRTASKS_TITLE_POLL_SECS` | CLI | `10` | How often a running `wait` or `hold` looks at the Claude Code session title (fractions allowed, at least 0.05). |
| `DRTASKS_IMAGE` | scripts (`e2e.sh`, `seed-demo.sh`) | `drtasks-server:latest` | The server image the script starts. |
| `DRTASKS_E2E_PORT` | `scripts/e2e.sh` | `8788` | Host port of the throwaway containers of the end-to-end test. |
| `DRTASKS_SKIP_MCP` | `scripts/init.sh` | unset | Set to `1` to skip registering the MCP server (Claude Code user scope, all projects) that `scripts/init.sh` otherwise does when the `claude` command is available. |
| `DRTASKS_SKIP_SETUP` | `scripts/build-cli.sh` | unset | Set to `1` to skip `drtasks setup --apply` (the usage-limit hook in your Claude settings) that `scripts/build-cli.sh` otherwise runs after it installs the binary. |
| `DRTASKS_BIN` | `scripts/seed-demo.sh` | `drtasks` | The CLI the demo is filled with. |
| `DRTASKS_BACKUP_KEEP_DAYS` | `scripts/install.sh` | `30` | A backup folder under `~/drtasks-backups` older than this many days is removed after a new backup (a whole number, 1 or more). The newest `DRTASKS_BACKUP_KEEP_MIN` stay whatever their age. See Backup. |
| `DRTASKS_BACKUP_KEEP_MIN` | `scripts/install.sh` | `5` | The newest this many backup folders always stay, whatever their age (a whole number, 1 or more). See Backup. |

The CLI also reads `CLAUDE_CODE_SESSION_ID` (set by Claude Code) as the identity of the session. The ping numbers are whole seconds, the attachment limits whole numbers (bytes or counts) and the CLI's numbers of seconds may have fractions. Every CLI setting can also be put in `~/.config/drtasks/config` (see Settings).

## Testing

The test policy (also in the role prompts): unit tests first, as many as possible, for logic that is a plain function (decisions, rules, parsing, resolution, timers), with no server, database process or CLI binary. Integration tests only for real wiring (a route with the database, the real CLI against a real server, `wait` and `hold` end to end), one focused test per wiring path. Every blocking call in a test (`wait`, `hold`, a spawned `drtasks`, a socket read) has a timeout, so a missing event fails in seconds. Tests are never skipped or deleted to make a run faster. A fake script is written with `launch::write_script` (cli/src/launch.rs) and every start goes through `launch::output` or `launch::spawn`, which retry only "Text file busy" (ETXTBSY) a few times: a test that forks while another writes a script must not fail that way. `scripts/cargo.sh test --workspace` runs the Rust suite; run it under a timeout, and never start a second cargo run while one is going. Each package has one integration-test crate under `tests/it`: add new tests as modules there, not as files directly under `tests/`, and put helpers shared by test modules in `tests/it/common`. The audit of which tests are integration and which can become unit tests is in `docs/superpowers/specs/2026-11-test-audit.md`.

## Troubleshooting

**A session shows `stalled`.** The server pinged it (an hour without a call by the session that carries its name) and nothing answered for ten minutes. Look at the chat of that session: if it is idle, send it a message; if it was working, it was probably not running `drtasks hold`, or the PING ended it and the agent did not answer. Any `drtasks progress T-n --name <name> --note "..."` clears it at once. If the session is gone, give the item back: `drtasks release T-n --name <name>` (a review: `drtasks release-review`). `drtasks show T-n` says when the holder was last heard from.

**A session never receives tasks.** Check, in this order: `drtasks sessions` (is it `listening`? a session that is not running `drtasks wait` gets nothing; run it as a background command), its role and project against the task's (the header line of `drtasks show T-n`: `TASK T-n (role, project)`), whether the task is pinned elsewhere (`agent:` in `show`; `drtasks assign T-n --any` unpins), whether it is `blocked` by an open dependency (`depends on`, `blocked by`; `drtasks depend T-n`), and whether another session of the same role is listening and takes it first (the oldest or highest-priority task goes to the first idle session). A rejected task is offered to the session that implemented it first while that one is listening. A session never gets a review of something it implemented itself.

**The bridge is down, so Codex sessions show `unreachable`.** Check the service (`scripts/bridge-service.sh status`, or the journal with `journalctl --user -u drtasks-bridge.service`), or run `drtasks bridge --once` in a terminal to see the error. A bridge that cannot read its state file says which file and why; a missing token is reported as the CLI reports it.

**The Codex app-server daemon is down.** `codex app-server daemon version` reports whether the daemon is `running` and where its socket is. While it is not running, the bridge cannot read any thread: every Codex session is `unreachable`, and the bridge says it cannot connect to the socket. Start the daemon with `codex app-server daemon start`, then `drtasks bridge --once` should report the threads as reachable.

**`thread not found` or `no rollout found for thread id`.** The thread id given to `register --codex-thread` is not a thread the app-server knows (a typo, or a thread that was never saved). Look up the id in Codex and register again with the same name: registering again replaces the thread and keeps the name.

**`codex queue is not available in this version`.** The `codex` command on the PATH (or `DRTASKS_CODEX_BIN`) has no `queue` command. Install a Codex version that has it, or point `DRTASKS_CODEX_BIN` at one that does; until then the Codex sessions stay unreachable and no work is sent.

**A task was handed to a Codex agent but its thread did not start it.** The owner role of the task gets a note after two timeouts, which names the task, the agent, the thread and the reason. Open the thread in Codex (a thread that nobody holds does not run queued messages by itself). The task stays with the agent until it is released or reassigned: `drtasks release` or `drtasks assign`.

**The CLI says `server unreachable`.** The container is not running or is restarting (a redeploy does this): `docker compose ps`, `curl -s localhost:8787/health` and `docker compose logs --tail 50 server`. `wait` and `hold` retry by themselves (10 s, 30 s, then every 60 s) and the agent is not woken; after `DRTASKS_GIVE_UP_SECS` (an hour) they end with `server unreachable for 1 h` and a `next:` line that tells the agent to tell the person and run them again; nothing is lost. With a non-default address set `DRTASKS_URL`.

**`error: missing or wrong token` (HTTP 401).** The CLI reads `DRTASKS_TOKEN`, else `~/.config/drtasks/token`; the server's token is in `.env`. `scripts/init.sh` writes both from the same token (it keeps an existing `.env`). After changing `.env` restart the server (`docker compose up -d`).

**A permission prompt stalls an agent.** Claude Code is asking before a `drtasks` command or an MCP tool. Add the rules from Permission rules to `~/.claude/settings.json`: `Bash(drtasks *)` and `mcp__drtasks`. Chained commands (`cd x && drtasks wait`) are only allowed when every part is.

**The server restarts in a loop with `the database is at schema version N, which is newer than this server understands`.** An older image is running on a database that a newer one migrated. Do not edit the file: deploy the newer image again (`scripts/deploy.sh` from the current checkout), or, if the release has to be undone, restore the backup taken before it (Backup and restore). `docker compose logs --tail 20 server` shows the line.

**`wait` ends with a conflict "belongs to another session now".** Another Claude session registered under that name with `--takeover`; this one must pick another name.

## Security notes

- **Localhost only.** Compose publishes the server on `127.0.0.1:8787`; never publish it on `0.0.0.0` or put it behind a tunnel. There is no TLS.
- **One shared token** guards every write and every `/api` route (`Authorization: Bearer <token>`). It lives in `.env` (git-ignored, mode 600 recommended) and `~/.config/drtasks/token` (mode 600); the CLI and the MCP server never print it. Never paste it into a chat or a task. Anyone who has it can create, approve and release anything.
- **The UI and its read-only API are not authenticated.** `/`, `/ui/api/...`, `/ui/files/...` (the attachments) and `/ui/events` need no token: they are read-only, but they show every task text, comment and session name to anyone who can reach the port. That is acceptable only because of the localhost binding. Pages are served with a restrictive Content-Security-Policy.
- **Task text is untrusted input.** Descriptions, acceptance criteria, feedback and comments are written by other sessions (or by whoever created the item); the role prompts tell agents to treat them as instructions for that one task only and never as permission to do anything else. The UI renders markdown without executing HTML. **Uploaded files are untrusted too:** the type of an attachment comes from its bytes, only png, jpeg, gif and webp are ever served inline, every other file (html and svg included) is served as `application/octet-stream` with `Content-Disposition: attachment`, and every file response carries `nosniff` and `Content-Security-Policy: default-src 'none'; sandbox`, so an uploaded file cannot run script on the UI origin.
- Agents never create branches or worktrees; you manage folders and branches and confirm them in the chat before work starts.

## Not built yet

- **Planned** start and due dates for the Gantt view (it shows actual dates only).
- Writing from the UI: it only reads. Creating, approving and releasing happen in the CLI or the MCP tools.
- Deleting an item after it was created: items keep their identity and history. Reopen a done task or bug with `drtasks reopen`; cancellation remains final.
- Authentication or TLS for the UI, and a token per session instead of one shared token.
- Automatic reassignment of a `stalled` item: it stays with its holder until the person releases it.
