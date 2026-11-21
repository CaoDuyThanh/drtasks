#!/usr/bin/env bash
# Start a THROWAWAY drtasks server with a demo backlog, for looking at the UI and for screenshots.
#
#   scripts/seed-demo.sh          start it (port 8788) and fill it through the drtasks CLI
#   scripts/seed-demo.sh stop     remove the container, its volume and the background processes
#
# Like scripts/e2e.sh it uses its own container, its own random token and its own volume; it never
# touches the real server on 8787. Settings (environment):
#   PORT=8788                      host port on 127.0.0.1
#   PING_AFTER=30 PING_TIMEOUT=3   the server's ping settings (seconds): see below
#   DRTASKS_IMAGE=drtasks-server:latest   the image to run (needs the UI platform: /ui/api, /ui/events)
#   DRTASKS_BIN=drtasks            the CLI to fill it with
#   EXTRA_ITEMS=0                  that many extra todo tasks under a "Paging stress test" epic, so the backlog has more than one page (for example EXTRA_ITEMS=170 for the paging screenshots)
# If ui/dist exists (scripts/npm.sh run build) it is mounted over the image's UI, so the page you
# just built is the page you see, without rebuilding the image.
#
# The items get a history of days (see "give the items a history"), so the Gantt chart has
# something to show. The demo has two projects, 3 epics and every status a work item can have, with items that the
# person has and has not confirmed and with progress notes. A picked item is in_progress (a picked
# review reviewing) at once; `stalled` means the server pinged it after PING_AFTER seconds of
# silence and got no answer for PING_TIMEOUT seconds. So the throwaway server runs with short ping
# settings, and a background loop plays the agents: every 10 s it repeats each healthy item's
# progress note (what a real agent answers a ping with). One item never answers and turns `stalled`.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PORT="${PORT:-8788}"
IMAGE="${DRTASKS_IMAGE:-drtasks-server:latest}"
BIN="${DRTASKS_BIN:-drtasks}"
NAME="drtasks-demo"
VOLUME="drtasks-demo-data"
STATE="${TMPDIR:-/tmp}/drtasks-demo-$(id -u)"
PIDS="$STATE/background.pids"

stop_demo() {
  if [ -f "$PIDS" ]; then
    while read -r pid; do kill "$pid" 2>/dev/null || true; done <"$PIDS"
  fi
  rm -rf "$STATE"
  docker rm -f "$NAME" >/dev/null 2>&1 || true
  docker volume rm -f "$VOLUME" >/dev/null 2>&1 || true
}

if [ "${1:-}" = "stop" ]; then
  stop_demo
  echo "demo server stopped and removed"
  exit 0
fi

STEP="start"
step() { STEP="$1"; echo "== $1"; }
cleanup() {
  local rc=$?
  if [ $rc -ne 0 ]; then
    echo "seed-demo FAILED at step: $STEP" >&2
    stop_demo
  fi
  exit $rc
}
die() { echo "error: $*" >&2; exit 1; }

step "preconditions"
command -v "$BIN" >/dev/null 2>&1 || [ -x "$BIN" ] || die "the drtasks CLI is not installed (run scripts/build-cli.sh) or set DRTASKS_BIN"
docker image inspect "$IMAGE" >/dev/null 2>&1 || die "image $IMAGE not found (build it, or set DRTASKS_IMAGE)"
docker ps -a --format '{{.Names}}' | grep -qx "$NAME" && die "the demo is already running; stop it first: scripts/seed-demo.sh stop"
if curl -s -m 1 "http://127.0.0.1:$PORT/health" >/dev/null 2>&1; then
  die "port $PORT is already in use (another demo or scripts/e2e.sh?); use PORT=<other> scripts/seed-demo.sh"
fi

# From here on a failure removes what this run created (never before the checks above: a demo that
# is already running must survive a second, refused start).
trap cleanup EXIT

TOKEN="$(head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n')"
export DRTASKS_URL="http://127.0.0.1:$PORT"
export DRTASKS_TOKEN="$TOKEN"
# A demo session must never enter the host bridge or inherit the Codex shell's thread.
export DRTASKS_BRIDGE_STATE="$STATE/bridge.json"
unset CODEX_THREAD_ID
# the demo must not read the transcript of the session it is started from (the CLI counts tokens
# from CLAUDE_CODE_SESSION_ID): its costs are written below, from a plan
unset CLAUDE_CODE_SESSION_ID
mkdir -p "$STATE"
export HOME="$STATE/home"
: >"$PIDS"
printf '%s' "$TOKEN" >"$STATE/token"
chmod 600 "$STATE/token"

step "start the throwaway server on 127.0.0.1:$PORT"
MOUNT=()
[ -f "$ROOT/ui/dist/index.html" ] && MOUNT=(-v "$ROOT/ui/dist:/ui:ro")
docker volume create "$VOLUME" >/dev/null
docker run -d --name "$NAME" -p "127.0.0.1:$PORT:8787" -v "$VOLUME:/data" "${MOUNT[@]}" \
  -e DRTASKS_TOKEN \
  -e DRTASKS_PING_AFTER_SECS="${PING_AFTER:-30}" -e DRTASKS_PING_TIMEOUT_SECS="${PING_TIMEOUT:-3}" -e DRTASKS_PING_CHECK_SECS=1 \
  "$IMAGE" >/dev/null
for _ in $(seq 1 60); do
  curl -fsS "$DRTASKS_URL/health" >/dev/null 2>&1 && break
  sleep 0.5
done
curl -fsS "$DRTASKS_URL/health" >/dev/null 2>&1 || { docker logs --tail 20 "$NAME" >&2; die "the server did not answer /health"; }

d() { "$BIN" "$@"; }

# mk <create options...>  prints the new id
mk() {
  local out id args=("$@")
  # since T-53 an item needs an owner, and since the backlog status an item waits there unless it is ready
  printf "%s\n" "$@" | grep -qx -e "--owner-role" -e "--name" || args+=(--owner-role architect)
  printf "%s\n" "$@" | grep -qx -e "--ready" || args+=(--ready)
  out="$(d create "${args[@]}")" || die "create failed: $*"
  id="$(printf '%s\n' "$out" | sed -n 's/^created \(T-[0-9]*\).*/\1/p')"
  [ -n "$id" ] || die "could not read an id from: $out"
  printf '%s' "$id"
}

# A progress note: what an agent reports, and what answers a ping of the server.
note() { d progress "$2" --name "$1" --note "$3" >/dev/null; }   # <session> <item> <markdown>
# Report a note now and keep answering with it: the healthy items of the demo (see below).
KEEP_S=(); KEEP_T=(); KEEP_N=()
keep() { note "$@"; KEEP_S+=("$1"); KEEP_T+=("$2"); KEEP_N+=("$3"); }

reg() { d register --role "$2" --project "${3:-drtasks}" --name "$1" --display "${4:-$1}" >/dev/null; }   # <name> <role> [project] [display name]
claim() { timeout 30 "$BIN" wait --name "$1" >/dev/null; }          # <session>: takes its pinned item
start() { d start "$2" --name "$1" >/dev/null; }                      # <session> <item>
finish() { d complete "$2" --name "$1" --feedback "- done in the demo" >/dev/null; }

P=drtasks
# ---------- the hierarchy (containers first) ----------
step "containers"
E1=$(mk --project $P --kind epic --title "Web UI" --tag ui)
F1=$(mk --project $P --kind feature --parent "$E1" --title "Backlog view")
S1=$(mk --project $P --kind story --parent "$F1" --title "Tree table with filters")
S2=$(mk --project $P --kind story --parent "$F1" --title "Live updates")
F2=$(mk --project $P --kind feature --parent "$E1" --title "Task detail")
S3=$(mk --project $P --kind story --parent "$F2" --title "Markdown rendering")
E2=$(mk --project $P --kind epic --title "Server" --tag backend)
F3=$(mk --project $P --kind feature --parent "$E2" --title "Hierarchy and rollup")
S4=$(mk --project $P --kind story --parent "$F3" --title "Progress of containers")
S5=$(mk --project $P --kind story --parent "$F3" --title "Pinned routing")   # stays empty
F4=$(mk --project $P --kind feature --parent "$E2" --title "Reporting")      # stays empty
E3=$(mk --project $P --kind epic --title "Release 1.0 (nothing planned yet)")
W1=$(mk --project website --kind epic --title "Landing page")
WF=$(mk --project website --kind feature --parent "$W1" --title "First screen")
WS=$(mk --project website --kind story --parent "$WF" --title "Hero section")

step "sessions"
for s in dev-1 dev-2 dev-3 dev-4 dev-5 dev-6 dev-7; do reg $s dev; done
for s in rev-1 rev-2; do reg $s reviewer; done
reg web-1 dev website

# ---------- work items, each driven to its state by its own session ----------
step "done: a table, rollup work"
T=$(mk --project $P --parent "$S1" --title "Build the backlog table" --role dev --points 5 --tag ui --tag frontend --agent dev-1 --reviewer-role reviewer --reviewer-agent rev-1)
claim dev-1; start dev-1 "$T"; finish dev-1 "$T"
claim rev-1; d review-start "$T" --name rev-1 >/dev/null; d approve "$T" --name rev-1 --comment "looks good" >/dev/null
DONE1="$T"
T=$(mk --project $P --parent "$S4" --title "Sum points of the work items below" --role dev --points 3 --tag backend --agent dev-2)
claim dev-2; start dev-2 "$T"; finish dev-2 "$T"; d approve "$T" --comment "ok" >/dev/null
T=$(mk --project $P --parent "$S4" --title "Compute the container status" --role dev --points 2 --tag backend --agent dev-2)
claim dev-2; start dev-2 "$T"; finish dev-2 "$T"; d approve "$T" --comment "ok" >/dev/null

step "in review (the architect reviews)"
T=$(mk --project $P --parent "$S1" --title "Keep the filters in the URL" --role dev --points 3 --tag ui --agent dev-3)
claim dev-3; start dev-3 "$T"; finish dev-3 "$T"

step "in progress (confirmed, with a note), and the one that will never answer and stall"
T=$(mk --project $P --parent "$S1" --kind bug --title "Tags run over the edge on narrow screens" --role dev --points 1 --tag ui --tag a11y --priority 5 --agent dev-4)
claim dev-4; start dev-4 "$T"; keep dev-4 "$T" "Reproduced at 320 px; wrapping the tag chips"
T=$(mk --project $P --parent "$S4" --kind bug --title "Percent is wrong for an empty container" --role dev --points 1 --tag backend --agent dev-5)
claim dev-5; start dev-5 "$T"
note dev-5 "$T" "Looking into the empty container case"   # its last word: it never answers a ping

step "picked but not confirmed yet (in progress), and an item blocked behind it"
SSE=$(mk --project $P --parent "$S2" --title "Follow the change stream" --role dev --points 2 --tag ui --agent dev-6)
claim dev-6   # picked, not started: the person has not confirmed branch and folder
keep dev-6 "$SSE" "Picked it up; waiting for the branch to be confirmed"
mk --project $P --parent "$S2" --title "Show a banner when the stream is down" --role dev --tag ui --depends-on "$SSE" >/dev/null

step "reviewing: one review confirmed, one picked and not confirmed yet"
T=$(mk --project $P --parent "$S3" --title "Sanitise the markdown" --role dev --points 3 --tag security --tag ui --agent dev-7 --reviewer-role reviewer --reviewer-agent rev-1)
claim dev-7; start dev-7 "$T"; finish dev-7 "$T"
claim rev-1; d review-start "$T" --name rev-1 >/dev/null; keep rev-1 "$T" "Reviewing the markdown tests (3 of 5 checked)"
reg dev-8 dev
T=$(mk --project $P --parent "$S3" --title "Render the acceptance criteria as a list" --role dev --points 2 --tag ui --agent dev-8 --reviewer-role reviewer --reviewer-agent rev-2)
claim dev-8; start dev-8 "$T"; finish dev-8 "$T"
claim rev-2   # review picked, not started: not confirmed yet
keep rev-2 "$T" "Picked the review; waiting for the folder to be confirmed"

step "an item that a review sent back once (it is in progress again)"
reg dev-9 dev
T=$(mk --project $P --parent "$S2" --title "Handle a stream that drops twice" --role dev --points 3 --tag ui --tag reliability --tag backend --tag a11y --agent dev-9)
claim dev-9; start dev-9 "$T"; finish dev-9 "$T"
d reject "$T" --comment "please add a test for the second drop" >/dev/null
claim dev-9; start dev-9 "$T"
keep dev-9 "$T" $'Second drop: added the test, now **checking the backoff**\n\n- next: the banner'

step "a rich task: markdown, dependency, pin, reviewer, a review round that sent it back"
reg dev-10 dev; reg rev-3 reviewer
DESC=$(cat <<'MD'
## Goal

Show **one item in full** on its own page and in a drawer. See [the design](https://example.com/design) and [T-1](/task/T-1).

### What to build

1. A header with id, kind, status and points
2. The sections that have content, nothing else
3. A timeline of the history

```rust
fn render(task: &Task) -> Page {
    Page::new(task.title.as_str())
}
```

| Section | Shown when |
| --- | ---: |
| Description | not empty |
| Routing | a role or a pin is set |

> Agents write this text, so it is treated as untrusted.

Hostile lines that must stay harmless: <script>alert(1)</script> and [a bad link](javascript:alert(1)) and ![a remote image](https://example.com/tracker.png)
MD
)
ACC=$(cat <<'MD'
1. The page shows every section that has content
2. Markdown is rendered, raw HTML is not
3. The timeline groups each review round
MD
)
R=$(mk --project $P --parent "$S3" --title "Show the task detail page" --role dev --points 5 --priority 4 --tag ui --tag security --tag a11y --agent dev-10 --reviewer-role reviewer --reviewer-agent rev-3 --depends-on "$DONE1" --description "$DESC" --acceptance "$ACC")
claim dev-10; start dev-10 "$R"
d complete "$R" --name dev-10 --feedback $'## What I did\n\n- built the page with `react-markdown`\n- **no raw HTML**, links open in a new tab\n\n## Verification\n\n| Command | Result |\n| --- | --- |\n| `npm test` | passed |' >/dev/null
claim rev-3; d review-start "$R" --name rev-3 >/dev/null
d reject "$R" --name rev-3 --comment $'Two things to fix:\n\n1. The timeline does not group the rounds\n2. Add a test for a `<script>` in the feedback\n\nSee [the checklist](https://example.com/review).' >/dev/null
claim dev-10; start dev-10 "$R"
keep dev-10 "$R" 'Wiring the page. Also tried `<script>alert(1)</script>` and <img src=x onerror=alert(1)> in this note: it must stay text.'

step "todo: pinned, prioritised, unpointed, other roles, in the other project"
mk --project $P --parent "$S1" --title "Test the board on a phone" --role qa --points 2 --tag ui --tag a11y >/dev/null
mk --project $P --parent "$S3" --title "Choose the colours of the status badges" --role designer --points 1 --tag design >/dev/null
mk --project $P --parent "$S4" --title "Explain the rollup in the docs" --role writer --tag docs >/dev/null
mk --project $P --parent "$S2" --title "Reconnect with a backoff" --role dev --points 2 --tag ui --agent dev-6 >/dev/null
mk --project $P --parent "$S3" --title "Open links with rel=noopener" --role dev --tag security --tag ui --priority 3 >/dev/null
mk --project $P --title "Write the README for the UI" --role dev --points 1 --tag docs --priority 2 >/dev/null
mk --project $P --title "Investigate the flaky e2e" --kind bug --role dev --agent dev-5 --tag backend >/dev/null
T=$(mk --project website --parent "$WS" --title "Write the headline" --role dev --points 1 --agent web-1)
claim web-1; start web-1 "$T"; finish web-1 "$T"; d approve "$T" >/dev/null
mk --project website --parent "$WS" --title "Pick the hero image" --role dev --points 2 --tag design >/dev/null

step "cancelled: one nobody picked up, one dropped while a session worked on it, a dependent that stays blocked, a cancelled feature"
CX1=$(mk --project $P --parent "$S1" --title "Add a column picker" --role dev --points 2 --tag ui)
d cancel "$CX1" --reason $'Not needed: the table already fits on a phone.\n\nSee **the design review** and [the notes](https://example.com/review).' >/dev/null
CX2=$(mk --project $P --parent "$S1" --title "Sort by points on the server" --role dev --points 3 --tag backend --agent dev-12 --priority 100)
reg dev-12 dev; claim dev-12; start dev-12 "$CX2"
note dev-12 "$CX2" "Looking at the query."
mk --project $P --parent "$S1" --title "Show the sort arrow" --role dev --points 1 --tag ui --depends-on "$CX2" >/dev/null   # (a dependency on a cancelled item is refused, so it comes first)
d cancel "$CX2" --reason $'Replaced by sorting in the browser.\n\n- the server query stays as it is\n- nothing to migrate' >/dev/null
F5=$(mk --project $P --kind feature --parent "$E1" --title "Export to CSV")
S6=$(mk --project $P --kind story --parent "$F5" --title "Download button")
mk --project $P --parent "$S6" --title "Export the table" --role dev --points 3 --tag ui >/dev/null
mk --project $P --parent "$S6" --title "Name the file after the filters" --role dev --points 1 --tag ui >/dev/null
d cancel "$F5" --reason $'The person decided against **CSV export** for now.\n\nRevisit after release 1.0.' >/dev/null

step "blocked with a question: the developer asks, the architect answers (one note delivered, one still queued)"
BQ=$(mk --project $P --parent "$S1" --title "Choose the default sort" --role dev --points 2 --tag ui --agent dev-13 --priority 100)
reg dev-13 dev; claim dev-13; start dev-13 "$BQ"
keep dev-13 "$BQ" "BLOCKED: should the default sort use points or priority?"
d note "$BQ" --text $'Use **priority**, then points.\n\nSee the design review.' >/dev/null
reg dev-13 dev   # registering again delivers what was queued
d note "$BQ" --text "And keep the order stable when two items tie." --name dev-1 >/dev/null

if [ "${EXTRA_ITEMS:-0}" -gt 0 ]; then
  step "${EXTRA_ITEMS} extra tasks (a backlog of several pages)"
  PX=$(mk --project $P --kind epic --title "Paging stress test")
  PS=()
  for f in 1 2 3; do
    PF=$(mk --project $P --kind feature --parent "$PX" --title "Stress feature $f")
    for s in 1 2 3; do PS+=("$(mk --project $P --kind story --parent "$PF" --title "Stress story $f.$s")"); done
  done
  TAGS=(ui backend docs a11y)
  for i in $(seq 1 "$EXTRA_ITEMS"); do
    mk --project $P --parent "${PS[$(( (i - 1) % ${#PS[@]} ))]}" --title "$(printf 'Extra item %03d' "$i")" --role dev --points $(( i % 5 + 1 )) --tag "${TAGS[$(( i % ${#TAGS[@]} ))]}" >/dev/null
  done
fi

step "issues in outside trackers: GitHub, Jira, GitLab and another host (a pull request too)"
d issue "$R" "https://github.com/acme/drtasks/issues/142" >/dev/null
d issue "$DONE1" "https://acme.atlassian.net/browse/DRT-17" >/dev/null
d issue "$CX2" "https://gitlab.com/acme/platform/web/-/issues/88" >/dev/null
d issue "$BQ" "https://linear.app/acme/issue/ENG-31/choose-the-default-sort" >/dev/null
d issue "$S1" "https://github.com/acme/drtasks/pull/150" >/dev/null

step "give the items a history: days of work instead of seconds (for the Gantt chart)"
# The CLI can only make events "now", so the whole demo would be one second long. Stop the
# throwaway server, move the creation time and the history events of each item into the past with
# a small plan (hours ago, queue, run, review), and start it again. Only this demo's own database
# (the throwaway volume) is touched. Durations and the order of events stay as the plan says.
PLAN='{
 "Build the backlog table":                   {"ago": 336, "queue": 20, "run": 70, "review": 6},
 "Sum points of the work items below":        {"ago": 300, "queue": 3,  "run": 30, "review": 1},
 "Compute the container status":              {"ago": 290, "queue": 40, "run": 20, "review": 1},
 "Keep the filters in the URL":               {"ago": 216, "queue": 5,  "run": 40},
 "Tags run over the edge on narrow screens":  {"ago": 144, "queue": 8,  "run": 30},
 "Percent is wrong for an empty container":   {"ago": 120, "queue": 30, "run": 4},
 "Follow the change stream":                  {"ago": 48,  "queue": 4,  "run": 1},
 "Show a banner when the stream is down":     {"ago": 46},
 "Sanitise the markdown":                     {"ago": 168, "queue": 6,  "run": 60},
 "Render the acceptance criteria as a list":  {"ago": 144, "queue": 12, "run": 30},
 "Handle a stream that drops twice":          {"ago": 192, "queue": 10, "run": 24, "review": 8, "rework": 4},
 "Show the task detail page":                 {"ago": 168, "queue": 14, "run": 36, "review": 5, "rework": 3},
 "Test the board on a phone":                 {"ago": 96},
 "Choose the colours of the status badges":   {"ago": 72},
 "Explain the rollup in the docs":            {"ago": 30},
 "Reconnect with a backoff":                  {"ago": 60},
 "Open links with rel=noopener":              {"ago": 36},
 "Write the README for the UI":               {"ago": 120},
 "Investigate the flaky e2e":                 {"ago": 12},
 "Pick the hero image":                       {"ago": 140},
 "Write the headline":                        {"ago": 150, "queue": 2,  "run": 8},
 "Add a column picker":                       {"ago": 130, "queue": 40},
 "Sort by points on the server":              {"ago": 100, "queue": 6,  "run": 40},
 "Show the sort arrow":                       {"ago": 90},
 "Choose the default sort":                   {"ago": 30, "queue": 3, "run": 4},
 "Export the table":                          {"ago": 60, "queue": 55},
 "Name the file after the filters":           {"ago": 60, "queue": 55}
}'
docker stop "$NAME" >/dev/null
docker run --rm -i -e PLAN="$PLAN" -v "$VOLUME:/data" rust:1-bookworm python3 - <<'PY'
import datetime as dt, json, os, sqlite3

plan = json.loads(os.environ["PLAN"])
NOW = dt.datetime.now(dt.timezone.utc).replace(tzinfo=None)
fmt = lambda t: t.strftime("%Y-%m-%dT%H:%M:%S.") + f"{t.microsecond // 1000:03d}Z"
H = lambda h: dt.timedelta(hours=h)
SPREAD = 3
SETUP = {"created", "pinned", "unpinned", "tagged", "untagged", "priority", "depends", "undepends", "reviewer_role", "reviewer_agent"}
REVIEW = {"review_assigned", "review_started", "review_released"}

NO_COST = {"Compute the container status"}                                  # picked before costs were counted: n/a
NA_COUNTS = {"Render the acceptance criteria as a list", "Sort by points on the server"}   # segments without counts: n/a
con = sqlite3.connect("/data/drtasks.db")
tasks = con.execute("SELECT num, title, kind FROM tasks ORDER BY num").fetchall()
done = 0
for num, title, kind in tasks:
    p = plan.get(title)
    if kind in ("epic", "feature", "story"):
        p = {"ago": 16 * 24 - num}   # the containers were planned before the work
    elif p is None:
        p = {"ago": 20}
    # The plan above is two weeks of work; the Gantt's range control needs a longer history to be
    # meaningful, so every duration and distance is stretched by SPREAD (six weeks in all).
    queue, run, review, rework = [p.get(k, d) * SPREAD for k, d in (("queue", 1), ("run", 2), ("review", 1), ("rework", 1))]
    t0 = NOW - H(p["ago"] * SPREAD)
    cap = NOW - dt.timedelta(minutes=1)
    clock, picked, completed, verdict, first = t0, t0, t0, t0, True
    stamp = lambda t: fmt(min(t, cap))
    con.execute("UPDATE tasks SET created_at = ? WHERE num = ?", (stamp(t0), num))
    last = t0
    for i, (eid, kind_) in enumerate(con.execute("SELECT id, kind FROM task_events WHERE task_num = ? ORDER BY id", (num,)).fetchall()):
        if kind_ in SETUP:
            clock = t0 + dt.timedelta(seconds=i)
        elif kind_ == "assigned":
            clock = t0 + H(queue) if first else verdict + H(rework)
            first, picked = False, clock
        elif kind_ == "started":
            clock = picked + dt.timedelta(minutes=2)
        elif kind_ == "progress":
            clock = picked + H(run * 0.4)
        elif kind_ == "completed":
            clock = picked + H(run)
            completed = clock
        elif kind_ in REVIEW:
            clock = completed + H(0.1)
        elif kind_ in ("rejected", "approved"):
            clock = completed + H(review)
            verdict = clock
        elif kind_ == "cancelled":
            # dropped after the work ran, or after the wait; a cancelled container and the items it took along share the moment
            clock = (NOW - H(15)) if kind in ("epic", "feature", "story") else ((t0 + H(queue)) if first else (picked + H(run)))
        else:
            clock = clock + H(0.05)
        clock = max(clock, last)
        last = clock
        con.execute("UPDATE task_events SET at = ? WHERE id = ?", (stamp(clock), eid))
    con.execute("UPDATE tasks SET updated_at = ? WHERE num = ?", (stamp(last), num))
    done += 1
    # The cost (T-56): the picks above opened a segment for each pick with unknown counts. Give them
    # the times of the history and counts from a plan: most are known, one item was picked before
    # costs were counted (its segments are gone: "n/a"), two have no counts (n/a), and the open
    # segment of the rich task has not changed for 47 minutes ("no activity").
    if kind in ("task", "bug"):
        evs = con.execute("SELECT kind, at FROM task_events WHERE task_num = ? ORDER BY id", (num,)).fetchall()
        times = lambda ks: [a for k, a in evs if k in ks]
        starts = {"work": times({"assigned"}), "review": times({"review_assigned"})}
        closing = {("work", "completed"): {"completed"}, ("work", "released"): {"released"}, ("review", "completed"): {"rejected", "approved"}, ("review", "released"): {"review_released"}}
        parse = lambda a: dt.datetime.strptime(a, "%Y-%m-%dT%H:%M:%S.%fZ")
        if title in NO_COST:
            con.execute("DELETE FROM work_segments WHERE task_num = ?", (num,))
        index, seen = {"work": 0, "review": 0}, {}
        for sid, skind, reason in con.execute("SELECT id, kind, end_reason FROM work_segments WHERE task_num = ? ORDER BY id", (num,)).fetchall():
            i = index[skind]
            index[skind] += 1
            st = starts[skind][i] if i < len(starts[skind]) else stamp(t0)
            en = None
            if reason:
                kinds = {"cancelled"} if reason == "cancelled" else closing.get((skind, reason), set())
                key = (skind, reason)
                j = seen.get(key, 0)
                seen[key] = j + 1
                found = times(kinds)
                en = found[j] if j < len(found) else (found[-1] if found else stamp(NOW - dt.timedelta(minutes=5)))
            hours = max(0.2, ((parse(en) if en else NOW) - parse(st)).total_seconds() / 3600)
            f = 1.0 if skind == "work" else 0.12
            mix = 1 + (num % 5) / 5
            delta = (int(hours * f * 36000 * mix), int(hours * f * 18), int(hours * f * 52000), int(hours * f * 8500000))
            base = (num * 5000, num * 30, num * 9000, num * 700000)
            changed = en or stamp(NOW - dt.timedelta(minutes=2))
            if title == "Show the task detail page" and not en:
                changed = stamp(NOW - dt.timedelta(minutes=47))   # an open segment that has gone quiet
            if title in NA_COUNTS:
                con.execute("UPDATE work_segments SET started_at = ?, ended_at = ?, state = 'unknown' WHERE id = ?", (st, en, sid))
                continue
            con.execute(
                "UPDATE work_segments SET started_at = ?, ended_at = ?, "
                "start_output = ?, start_input = ?, start_cache_write = ?, start_cache_read = ?, "
                "last_output = ?, last_input = ?, last_cache_write = ?, last_cache_read = ?, last_changed_at = ?, state = 'ok', model = 'claude-sonnet-5-5' WHERE id = ?",
                (st, en, *base, *(b + d for b, d in zip(base, delta)), changed, sid),
            )
con.commit()
con.execute("PRAGMA wal_checkpoint(TRUNCATE)")
con.close()
# the server runs as another user: leave the files as it expects them
for name in os.listdir("/data"):
    os.chown(os.path.join("/data", name), 10001, 10001)
print(f"gave {done} items a history")
PY
docker start "$NAME" >/dev/null
for _ in $(seq 1 60); do
  curl -fsS "$DRTASKS_URL/health" >/dev/null 2>&1 && break
  sleep 0.5
done
curl -fsS "$DRTASKS_URL/health" >/dev/null 2>&1 || { docker logs --tail 20 "$NAME" >&2; die "the server did not come back after the history was written"; }

step "sessions: two that are listening (a background wait), one that is idle"
reg ops-1 ops drtasks "CI watcher"; reg ops-2 ops
reg dev-11 dev drtasks "Spare developer"   # registered, not waiting and not working: idle
for s in ops-1 ops-2; do
  "$BIN" wait --name "$s" >/dev/null 2>&1 &
  echo $! >>"$PIDS"
done

step "edit: correct a few items after the fact (the history keeps every old text)"
d edit "$R" --title "Show the task detail page, with its history" --points 8 >/dev/null
d edit "$R" --acceptance $'1. The page shows the description and the acceptance criteria as markdown\n2. The history lists every change with the old text\n3. A hostile <script>alert(1)</script> text stays text' --description $'## What changed\n\nThe detail page now keeps **every old version** of the text.\n\n- the title\n- the description\n- the acceptance criteria' >/dev/null
d edit "$DONE1" --description $'A mistake in a done task can be fixed too: the **old text** stays in the history.' >/dev/null
d edit "$S1" --title "Tree table with filters and sorting" >/dev/null

step "attachments: two real images, a log, and an html and an svg file with a script (downloads only)"
ATT="$STATE/attachments"
mkdir -p "$ATT"
python3 -I - "$ATT" <<'PY'
import struct, sys, zlib
def png(path, w, h, pixel):
    raw = b"".join(b"\x00" + b"".join(bytes(pixel(x, y)) for x in range(w)) for y in range(h))
    def chunk(tag, data):
        c = struct.pack(">I", len(data)) + tag + data
        return c + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)
    open(path, "wb").write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b""))
d = sys.argv[1]
def login(x, y):
    if y < 24: return (40, 60, 110)                       # a title bar
    if 70 <= y < 100 and 60 <= x < 260: return (235, 235, 240)   # a field
    if 120 <= y < 150 and 60 <= x < 260: return (235, 235, 240)  # another field
    if 170 <= y < 200 and 100 <= x < 220: return (30, 140, 90)   # a button
    return (250, 250, 252)
png(d + "/login-screen.png", 320, 220, login)
def bars(x, y):
    heights = [40, 90, 60, 130, 100, 150]
    i = x // 50
    if i < 6 and x % 50 < 36 and y > 180 - heights[i]: return (70, 110, 200)
    return (252, 252, 252) if y < 180 else (200, 200, 205)
png(d + "/points-per-sprint.png", 300, 190, bars)
open(d + "/test-run.log", "w").write("running 12 tests\ntest login ... ok\ntest logout ... ok\ntest result: ok. 12 passed\n")
open(d + "/page.html", "w").write("<!doctype html><html><body><script>document.title = 'hacked'</script>hello</body></html>")
open(d + "/logo.svg", "w").write("<svg xmlns='http://www.w3.org/2000/svg' width='10' height='10'><script>alert(1)</script></svg>")
PY
d attach "$R" "$ATT/login-screen.png" >/dev/null
d attach "$R" "$ATT/test-run.log" --by dev-10 >/dev/null
d attach "$R" "$ATT/page.html" >/dev/null
d attach "$R" "$ATT/logo.svg" >/dev/null
d attach "$DONE1" "$ATT/points-per-sprint.png" >/dev/null
d edit "$R" --description $'## Goal\n\nShow one item in full, with its attachments.\n\nThe login screen today:\n\n![the login screen](attachment:login-screen.png)\n\nThe test log: [test-run.log](attachment:test-run.log). A picture that is not attached yet: ![the new layout](attachment:new-layout.png). A remote picture is never loaded: ![remote](https://example.com/pixel.png)' >/dev/null

step "usage limits: a limited session with paused work and a pinned item, and a role whose only session is limited"
limit_hook() { printf '{"session_id":"%s","transcript_path":"/nonexistent","cwd":"/x","hook_event_name":"StopFailure","error":"rate_limit","last_assistant_message":"You have hit your session limit · resets %s (UTC)"}' "$1" "$2" | "$BIN" hook limit; }
CLAUDE_CODE_SESSION_ID="demo-limit-dev" d register --role dev --project $P --name dev-12 --display "Limited developer" >/dev/null
CLAUDE_CODE_SESSION_ID="demo-limit-des" d register --role design --project $P --name des-1 --display "Designer" >/dev/null
T=$(mk --project $P --title "Print stylesheet for the task page" --role dev --points 2 --tag ui --agent dev-12 --priority 9)
claim dev-12; start dev-12 "$T"
note dev-12 "$T" "Drafting the print rules"       # answered once; it is limited right after and never answers again
mk --project $P --title "Archive filter on the board" --role dev --points 2 --tag ui --agent dev-12 >/dev/null   # pinned to the limited session: waits for it, the pin drops after two hours
mk --project $P --title "Icon set for the sidebar" --role design --points 3 --tag ui >/dev/null                  # its only session is limited
limit_hook demo-limit-dev 11:59pm
limit_hook demo-limit-des 11:59pm

step "the agents answer pings (a background loop), one item never does"
(
  while true; do
    sleep 10
    for i in "${!KEEP_S[@]}"; do note "${KEEP_S[$i]}" "${KEEP_T[$i]}" "${KEEP_N[$i]}" || true; done
  done
) >/dev/null 2>&1 &
echo $! >>"$PIDS"

step "wait until the silent item is pinged and stalls (PING_AFTER ${PING_AFTER:-30} s + PING_TIMEOUT ${PING_TIMEOUT:-3} s)"
for _ in $(seq 1 180); do
  d list --project $P | grep -qE "[[:space:]]stalled[[:space:]]" && break
  sleep 1
done
out="$(d list --project $P)"
for status in todo blocked in_progress stalled in_review reviewing done cancelled; do
  grep -qE "[[:space:]]$status[[:space:]]" <<<"$out" || die "the demo has no $status item"   # a here-string: grep -q ends early and would SIGPIPE a printf under pipefail
done
curl -fsS "$DRTASKS_URL/ui/api/tasks" | python3 -c '
import json, sys
tasks = json.load(sys.stdin)
working = [t for t in tasks if t["status"] in ("in_progress", "reviewing")]
assert any(t.get("confirmed") is False for t in working), "no unconfirmed working item"
assert any(t.get("confirmed") is True for t in working), "no confirmed working item"
assert any(t.get("last_progress") for t in tasks), "no progress note"
' || die "the demo lacks unconfirmed or confirmed items or progress notes"

trap - EXIT
cat <<MSG

demo server is up:   http://127.0.0.1:$PORT/
  CLI against it:    DRTASKS_URL=http://127.0.0.1:$PORT DRTASKS_TOKEN=\$(cat $STATE/token) $BIN list
  stop and remove:   scripts/seed-demo.sh stop
MSG
