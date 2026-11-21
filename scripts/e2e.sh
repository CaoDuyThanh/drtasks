#!/usr/bin/env bash
# End-to-end smoke test against a THROWAWAY server container.
#
# It starts its own container from the compose-built image on 127.0.0.1:8788 with its own random
# token and its own temporary volume (both removed at the end, also on failure). It never talks to
# the real server on 127.0.0.1:8787 and never touches the real database. The ping section at the
# end replaces that container by a second throwaway one with very short ping settings.
set -euo pipefail

IMAGE="${DRTASKS_IMAGE:-drtasks-server:latest}"
PORT="${DRTASKS_E2E_PORT:-8788}"
SUFFIX="$$"
NAME="drtasks-e2e-$SUFFIX"
VOLUME="drtasks-e2e-$SUFFIX"
NAME2="drtasks-e2e-ping-$SUFFIX"
VOLUME2="drtasks-e2e-ping-$SUFFIX"
PROJECT="e2e-$(date +%s)"
SESSION="e2e-dev"
TMP="$(mktemp -d)"
# The CLI keeps a small idle-time file per session under XDG_STATE_HOME; keep the test sessions out of the real one.
export XDG_STATE_HOME="$TMP/state"
export HOME="$TMP/home"
export DRTASKS_BRIDGE_STATE="$TMP/bridge.json"
unset CODEX_THREAD_ID
STEP="start"

step() { STEP="$1"; echo "== $1"; }

cleanup() {
  local rc=$?
  set +e
  jobs -p | xargs -r kill 2>/dev/null
  docker rm -f "$NAME" "$NAME2" >/dev/null 2>&1
  docker volume rm -f "$VOLUME" "$VOLUME2" >/dev/null 2>&1
  rm -rf "$TMP"
  if [ $rc -ne 0 ]; then
    echo "E2E FAILED at step: $STEP" >&2
  fi
  exit $rc
}
trap cleanup EXIT

die() { echo "error: $*" >&2; exit 1; }

# Timing rule of this script: nothing may depend on a margin of a few seconds, because the machine
# can be busy (Docker builds, tests). Wait for a state by polling with a generous deadline, and
# assert on the output that proves the behaviour, however long it took. Never test a text with
# `printf | grep -q` under `set -o pipefail`: grep stops at the first match, printf then gets a
# SIGPIPE and the pipeline "fails" although the text was there. Use a here-string.

# $1 = text, $2 = needle, $3 = what we were checking
assert_has() {
  if ! grep -qF -- "$2" <<<"$1"; then
    echo "--- output was:" >&2
    printf '%s\n' "$1" >&2
    die "$3 (expected to find: $2)"
  fi
}

# Run a command again and again until its output contains a needle, at most $1 seconds.
# poll_has <deadline s> <needle> <what> <command...>
poll_has() {
  local deadline=$1 needle=$2 what=$3 out="" end
  shift 3
  end=$((SECONDS + deadline))
  while :; do
    out="$("$@" 2>&1 || true)"
    if grep -qF -- "$needle" <<<"$out"; then return 0; fi
    [ "$SECONDS" -ge "$end" ] && break
    sleep 0.5
  done
  echo "--- last output:" >&2
  printf '%s\n' "$out" >&2
  die "$what (not seen within ${deadline} s: $needle)"
}

# Wait for a background pid to end (max ~90 s); fail if it is still running.
wait_pid() {
  local pid=$1 i
  for i in $(seq 1 180); do
    kill -0 "$pid" 2>/dev/null || { wait "$pid" 2>/dev/null || true; return 0; }
    sleep 0.5
  done
  kill "$pid" 2>/dev/null || true
  die "a background drtasks command did not finish within 90 s"
}

wait_health() {
  local i
  for i in $(seq 1 240); do
    curl -fsS "http://127.0.0.1:$PORT/health" >/dev/null 2>&1 && return 0
    sleep 0.5
  done
  docker logs --tail 30 "$NAME" >&2 || true
  die "throwaway server did not answer /health on port $PORT within 120 s"
}

# ---------- preconditions ----------
step "preconditions"
bash "$(dirname "${BASH_SOURCE[0]}")/check-readme.sh" || die "the README does not match the code (scripts/check-readme.sh)"
DRTASKS="$(command -v drtasks || true)"
[ -n "$DRTASKS" ] || DRTASKS="$HOME/.local/bin/drtasks"
[ -x "$DRTASKS" ] || die "the drtasks CLI is not installed (run scripts/build-cli.sh)"
docker image inspect "$IMAGE" >/dev/null 2>&1 || die "image $IMAGE not found (run scripts/deploy.sh)"
if curl -s -m 1 "http://127.0.0.1:$PORT/health" >/dev/null 2>&1; then
  die "port $PORT is already in use; refusing to run"
fi

TOKEN="$(head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n')"
# The e2e must not depend on, or leak, the Claude Code session it happens to run in: the identity
# part below sets its own session ids.
unset CLAUDE_CODE_SESSION_ID
export DRTASKS_URL="http://127.0.0.1:$PORT"
export DRTASKS_TOKEN="$TOKEN"   # the CLI reads it from the environment; it is never printed
d() { "$DRTASKS" "$@"; }

# ---------- throwaway server ----------
step "start throwaway server container on 127.0.0.1:$PORT"
docker volume create "$VOLUME" >/dev/null
docker run -d --name "$NAME" \
  -p "127.0.0.1:$PORT:8787" \
  -v "$VOLUME:/data" \
  -e DRTASKS_TOKEN \
  -e DRTASKS_WAIT_SECS=20 \
  -e DRTASKS_MAX_ATTACHMENT_BYTES=65536 \
  "$IMAGE" >/dev/null
wait_health

# ---------- register ----------
step "register $SESSION"
out="$(d register --role dev --project "$PROJECT" --name "$SESSION")"
assert_has "$out" "$SESSION" "register output names the session"
assert_has "$out" "next: run in the background: drtasks wait --name $SESSION" "register ends with a next line"

# ---------- wake-up: wait first, create later ----------
step "background wait wakes up when a task is created"
d wait --name "$SESSION" >"$TMP/wait1.out" 2>&1 &
WAIT_PID=$!
sleep 1
DESC=$'line1 with "quotes"\nline2 ✓ ünï \\ backslash'
printf '%s' "$DESC" | d create --project "$PROJECT" --title "E2E first task" --role dev \
  --points 2 --description - --acceptance "it works" >"$TMP/create1.out"
wait_pid "$WAIT_PID"
out="$(cat "$TMP/wait1.out")"
assert_has "$out" "TASK T-1 (dev, $PROJECT): E2E first task" "wait delivered the task"
assert_has "$out" 'line1 with "quotes"' "description line 1 survived"
assert_has "$out" "line2 ✓ ünï \\ backslash" "description line 2 (unicode) survived"
assert_has "$out" "drtasks start T-1 --name $SESSION" "wait ends with the start hint"

# ---------- start, complete, reject, again, approve ----------
step "start, complete, reject"
d start T-1 --name "$SESSION" >/dev/null
d complete T-1 --name "$SESSION" --feedback "first try" >/dev/null
d reject T-1 --comment "please redo" >/dev/null

step "wait delivers the rejected task again"
out="$(d wait --name "$SESSION")"
assert_has "$out" "TASK T-1" "rejected task came back"

step "start, complete, approve"
d start T-1 --name "$SESSION" >/dev/null
d complete T-1 --name "$SESSION" --feedback "second try" >/dev/null
d approve T-1 --comment "good" >/dev/null
out="$(d show T-1)"
assert_has "$out" "status: done" "task is done"
assert_has "$out" "please redo" "rejection comment is in the history"
# the timeline fields for the Gantt chart (a server image and a CLI from before them print nothing)
if ! grep -qF "review rounds:" <<<"$out"; then
  echo "   skipped: the drtasks CLI or the server image in use does not know the timeline fields (run scripts/build-cli.sh, scripts/deploy.sh)"
else
  assert_has "$out" "review rounds: 1" "the rejection is counted as a review round"
  assert_has "$out" "first started: 20" "show prints when the item was first picked"
  assert_has "$out" "finished: 20" "show prints when the item was approved"
  assert_has "$out" "waited: " "show prints the queue time"
fi

# ---------- redeploy check: restart while picked but not confirmed ----------
step "second task is delivered and held (in_progress, not confirmed)"
d create --project "$PROJECT" --title "E2E second task" --role dev --description "survive a restart" >/dev/null
out="$(d wait --name "$SESSION")"
assert_has "$out" "TASK T-2" "second task delivered"
out="$(d show T-2)"
assert_has "$out" "status: in_progress" "a picked task is in progress at once"
assert_has "$out" "confirmed: no" "the person has not confirmed the branch yet"

step "restart the throwaway container"
docker restart "$NAME" >/dev/null
wait_health

step "same task is re-delivered after the restart"
out="$(d wait --name "$SESSION")"
assert_has "$out" "TASK T-2 (dev, $PROJECT): E2E second task" "T-2 re-delivered to the same session"
out="$(d show T-2)"
assert_has "$out" "holder: $SESSION" "T-2 still held by $SESSION"
assert_has "$out" "status: in_progress" "T-2 still in progress"
assert_has "$out" "confirmed: no" "T-2 is still unconfirmed, which is why it was delivered again"

# ---------- routed review: a finished item goes to an idle session of the reviewer role ----------
step "routed review"
create_help="$(d create --help 2>/dev/null || true)"
if ! grep -qF -- "--reviewer-role" <<<"$create_help"; then
  echo "   skipped: the drtasks CLI in use does not know --reviewer-role (run scripts/build-cli.sh)"
else
  out="$(d create --project "$PROJECT" --title "E2E reviewed task" --role dev --reviewer-role reviewer \
    --description "needs a routed review" --acceptance "1. a reviewer approves it")"
  RID="$(printf '%s\n' "$out" | sed -n 's/^created \(T-[0-9]*\).*/\1/p')"
  [ -n "$RID" ] || die "could not read the id of the reviewed task from: $out"
  shown="$(d show "$RID")"
  if ! grep -qF "reviewer role: reviewer" <<<"$shown"; then
    echo "   skipped: the server image in use does not know reviewer roles (run scripts/deploy.sh)"
  else
    # a second developer implements it (e2e-dev still holds the second task from the restart check)
    d register --role dev --project "$PROJECT" --name e2e-dev2 >/dev/null
    out="$(d wait --name e2e-dev2)"
    assert_has "$out" "TASK $RID" "the second developer received the reviewed task"
    d start "$RID" --name e2e-dev2 >/dev/null
    d complete "$RID" --name e2e-dev2 --feedback "- implemented for the e2e review" >/dev/null
    assert_has "$(d show "$RID")" "status: in_review" "the finished item waits for a reviewer"

    d register --role reviewer --project "$PROJECT" --name e2e-rev >/dev/null
    # the developer that implemented it is never offered its own review
    # a wait with nothing to deliver never ends by itself now: look at it for a few seconds and stop it
    out="$(timeout 4 "$DRTASKS" wait --name e2e-dev2 2>&1 || true)"
    case "$out" in *"REVIEW $RID"*) die "the implementer was offered its own review";; esac
    out="$(d wait --name e2e-rev)"
    assert_has "$out" "REVIEW $RID" "the reviewer received the review"
    assert_has "$out" "implementer feedback:" "the review shows the implementer feedback"
    assert_has "$out" "drtasks review-start $RID --name e2e-rev" "the review ends with the review-start hint"
    out="$(d show "$RID")"
    assert_has "$out" "status: reviewing" "a picked review is reviewing at once"
    assert_has "$out" "confirmed: no" "the reviewer has not confirmed the branch yet"
    d review-start "$RID" --name e2e-rev >/dev/null
    assert_has "$(d show "$RID")" "confirmed: yes" "review-start records the confirmation"
    assert_has "$(d show "$RID")" "status: reviewing" "review-start does not change the status"
    # only the reviewer that holds the review may decide
    if d approve "$RID" --name e2e-dev2 --comment "not the reviewer" >/dev/null 2>&1; then die "a non-reviewer approved"; fi
    d approve "$RID" --name e2e-rev --comment "e2e: reviewed and approved" >/dev/null
    out="$(d show "$RID")"
    assert_has "$out" "status: done" "the reviewed item is done"
    assert_has "$out" "approved [e2e-rev]" "the approval is recorded with the reviewer as session"
  fi
fi

# ---------- session identity and display name ----------
step "session identity and display name"
if ! d rename --help >/dev/null 2>&1; then
  echo "   skipped: the drtasks CLI in use does not know rename (run scripts/build-cli.sh)"
else
  KEY_A="e2e0000a-0000-4000-8000-00000000000a"
  KEY_B="e2e0000b-0000-4000-8000-00000000000b"
  # run the CLI as the Claude Code session with the given id
  d_as() { local key="$1"; shift; CLAUDE_CODE_SESSION_ID="$key" "$DRTASKS" "$@"; }
  out="$(d_as "$KEY_A" register --role dev --project "$PROJECT" --name e2e-ident --display "E2E display")"
  sessions="$(d sessions)"
  if ! grep -F "e2e-ident" <<<"$sessions" | grep -qF "E2E display"; then
    echo "   skipped: the server image in use does not know display names (run scripts/deploy.sh)"
  else
    assert_has "$out" "display name: E2E display (from --display)" "register says which display name it uses"
    # session A is listening: another Claude session cannot take the name
    CLAUDE_CODE_SESSION_ID="$KEY_A" "$DRTASKS" wait --name e2e-ident >"$TMP/ident-wait.out" 2>&1 &
    IDENT_PID=$!
    # session A is really listening (its wait has reached the server) before B tries to take the name
    ident_listening() { d sessions | grep -F "e2e-ident" || true; }
    poll_has 90 "listening" "the first session's wait is open" ident_listening
    if d_as "$KEY_B" register --role dev --project "$PROJECT" --name e2e-ident >/dev/null 2>"$TMP/ident.err"; then
      die "a second live session took the name without --takeover"
    fi
    assert_has "$(cat "$TMP/ident.err")" "in use by another live session" "the refusal says why"
    assert_has "$(cat "$TMP/ident.err")" "--takeover" "the refusal says how to take over"
    d_as "$KEY_A" register --role dev --project "$PROJECT" --name e2e-ident >/dev/null   # the same session again: fine
    d_as "$KEY_B" register --role dev --project "$PROJECT" --name e2e-ident --takeover >/dev/null
    wait_pid "$IDENT_PID"   # the old session's open wait is ended by the server
    assert_has "$(cat "$TMP/ident-wait.out")" "another session" "the taken-over wait ends with a conflict"
    # the explicit rename (with the key of the session that owns the name now)
    out="$(d_as "$KEY_B" rename --name e2e-ident --display "Renamed by e2e")"
    assert_has "$out" "e2e-ident is now shown as: Renamed by e2e" "rename reports the new name"
    assert_has "$(d sessions)" "Renamed by e2e" "the sessions list shows the display name"
    # another session's key cannot rename it
    if d_as "$KEY_A" rename --name e2e-ident --display "Hijack" >/dev/null 2>&1; then die "a session with another key renamed it"; fi
  fi
fi

# ---------- MCP: one round trip through `drtasks mcp` ----------
step "mcp: initialize, list the tools, create and list an item over stdio"
if ! d mcp --help >/dev/null 2>&1; then
  echo "   skipped: the drtasks CLI in use does not know mcp (run scripts/build-cli.sh)"
else
  mcp_out="$(printf '%s\n' \
    '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"e2e","version":"1"}}}' \
    '{"jsonrpc":"2.0","method":"notifications/initialized"}' \
    '{"jsonrpc":"2.0","id":2,"method":"tools/list"}' \
    "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"drtasks_create\",\"arguments\":{\"project\":\"$PROJECT\",\"title\":\"E2E mcp task\",\"role\":\"mcp-role\",\"description\":\"made through MCP\"}}}" \
    "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{\"name\":\"drtasks_list\",\"arguments\":{\"project\":\"$PROJECT\",\"status\":\"todo\"}}}" \
    | timeout 90 "$DRTASKS" mcp)"
  assert_has "$mcp_out" '"instructions"' "initialize carries the server instructions"
  assert_has "$mcp_out" 'drtasks_register' "tools/list names the register tool"
  assert_has "$mcp_out" 'created T-' "the create tool created an item"
  assert_has "$mcp_out" 'E2E mcp task' "the list tool shows it"
  assert_has "$mcp_out" 'next: ' "tool results end with a next line"
  case "$mcp_out" in
    *drtasks_wait*|*drtasks_hold*) die "mcp exposes a wait or hold tool";;
    *"$TOKEN"*) die "the token appeared in the mcp output";;
  esac
  assert_has "$(d list --project "$PROJECT")" "E2E mcp task" "the item created over MCP is visible to the CLI"
fi

# ---------- cancel: a reason, the holder is told, containers, points, dependents ----------
step "cancel: a todo item needs a reason, shows it, and is never handed out"
if ! d cancel --help >/dev/null 2>&1; then
  echo "   skipped: the drtasks CLI in use does not know cancel (run scripts/build-cli.sh)"
else
  # mk <create arguments>: prints the id of the new item
  mk() { d create --project "$PROJECT" "$@" | sed -n 's/^created \(T-[0-9]*\).*/\1/p'; }
  d register --role cancel-role --project "$PROJECT" --name e2e-cancel >/dev/null
  CID1="$(mk --title "E2E cancel todo" --role cancel-role --points 3)"
  [ -n "$CID1" ] || die "could not read the id of the cancel task"
  if d cancel "$CID1" >/dev/null 2>&1; then die "cancel without a reason must fail"; fi
  out="$(d cancel "$CID1" --reason $'No longer needed.\n\nSee **the plan**.')"
  assert_has "$out" "$CID1 cancelled" "cancel says what it did"
  assert_has "$out" "next: " "cancel ends with a next line"
  shown="$(d show "$CID1")"
  assert_has "$shown" "status: cancelled" "the item is cancelled"
  assert_has "$shown" "cancel reason: No longer needed." "show prints the reason"
  assert_has "$shown" "See **the plan**." "show prints the whole reason"
  if d cancel "$CID1" --reason "again" >/dev/null 2>&1; then die "a cancelled item must not be cancelled again"; fi
  # a cancelled item is never handed out (the wait would idle: stop it after a few seconds)
  out="$(timeout 5 "$DRTASKS" wait --name e2e-cancel 2>&1 || true)"
  case "$out" in *"TASK $CID1"*) die "a cancelled item was handed out";; esac

  step "cancel: an item that a session holds ends the hold and tells the session"
  CID2="$(mk --title "E2E cancel held" --role cancel-role --agent e2e-cancel)"
  out="$(d wait --name e2e-cancel)"
  assert_has "$out" "TASK $CID2" "e2e-cancel received the item"
  d start "$CID2" --name e2e-cancel >/dev/null
  "$DRTASKS" hold "$CID2" --name e2e-cancel >"$TMP/cancel-hold.out" 2>&1 &
  HOLD_PID=$!
  sleep 1
  d cancel "$CID2" --reason "e2e: dropped while held" >/dev/null
  wait_pid "$HOLD_PID"
  hold_out="$(cat "$TMP/cancel-hold.out")"
  assert_has "$hold_out" "hold ended: $CID2 was cancelled: e2e: dropped while held" "the hold ended and says why"
  assert_has "$hold_out" "drtasks wait --name e2e-cancel" "the hold says to wait again"
  if out="$(d progress "$CID2" --name e2e-cancel --note "late" 2>&1)"; then die "progress on a cancelled item must fail"; fi
  assert_has "$out" "was cancelled" "a late call is told that the item was cancelled"

  step "cancel: a container takes the work items below it, and points are left out"
  EP="$(mk --kind epic --title "E2E cancel epic")"
  FE="$(mk --kind feature --parent "$EP" --title "E2E cancel feature")"
  ST="$(mk --kind story --parent "$FE" --title "E2E cancel story")"
  K1="$(mk --parent "$ST" --title "E2E cancel a" --role cancel-role --points 2)"
  K2="$(mk --parent "$ST" --title "E2E cancel b" --role cancel-role --points 3)"
  assert_has "$(d show "$EP")" "progress: 0/5 points done" "the points count before the cancel"
  out="$(d cancel "$ST" --reason "e2e: story dropped")"
  assert_has "$out" "$ST cancelled, and 2 work items below it" "the container cancel says how many it took along"
  for id in "$K1" "$K2"; do
    shown="$(d show "$id")"
    assert_has "$shown" "status: cancelled" "$id was cancelled with its story"
    assert_has "$shown" "e2e: story dropped" "$id has the reason of the story"
  done
  assert_has "$(d show "$EP")" "progress: 0/0 points done" "cancelled points are left out of the epic"

  step "cancel: dependents stay blocked until the dependency is removed"
  DA="$(mk --title "E2E cancel dep a" --role cancel-role)"
  DB="$(mk --title "E2E cancel dep b" --role cancel-role --depends-on "$DA")"
  out="$(d cancel "$DA" --reason "e2e: dropped")"
  assert_has "$out" "$DB depends on $DA and stays blocked" "cancel names the dependents that stay blocked"
  shown="$(d show "$DB")"
  assert_has "$shown" "status: blocked" "the dependent is still blocked"
  assert_has "$shown" "dependency $DA was cancelled" "show says why"
  d depend "$DB" "-$DA" >/dev/null
  assert_has "$(d show "$DB")" "status: todo" "the architect freed it"
fi

# ---------- note: the architect answers the session that holds an item ----------
step "note: through the open hold, queued and delivered by the next hold, refused on a done item"
if ! d note --help >/dev/null 2>&1; then
  echo "   skipped: the drtasks CLI in use does not know note (run scripts/build-cli.sh)"
else
  mk() { d create --project "$PROJECT" "$@" | sed -n 's/^created \(T-[0-9]*\).*/\1/p'; }
  d register --role note-role --project "$PROJECT" --name e2e-note >/dev/null
  d register --role note-peer --project "$PROJECT" --name e2e-peer >/dev/null
  NID="$(mk --title "E2E note item" --role note-role --agent e2e-note)"
  [ -n "$NID" ] || die "could not read the id of the note task"
  out="$(d wait --name e2e-note)"
  assert_has "$out" "TASK $NID" "e2e-note received the item"
  d start "$NID" --name e2e-note >/dev/null
  # through the open hold: the hold ends with the note (the sender sees delivered, or queued when it
  # was faster than the hold's connection; the hold prints the note in both cases)
  "$DRTASKS" hold "$NID" --name e2e-note >"$TMP/note-hold1.out" 2>&1 &
  HOLD_PID=$!
  sleep 1
  out="$(d note "$NID" --text $'e2e: use **option A**\n\nsecond line')"
  assert_has "$out" "note sent to e2e-note on $NID" "note says who it went to"
  wait_pid "$HOLD_PID"
  hold_out="$(cat "$TMP/note-hold1.out")"
  assert_has "$hold_out" "note from architect on $NID: e2e: use **option A**" "the hold ended with the note"
  assert_has "$hold_out" "second line" "the whole text arrived"
  assert_has "$hold_out" "drtasks hold $NID --name e2e-note" "the note says to hold again"
  # a note sent with no connection is queued, listed by show, and delivered once by the next hold
  out="$(d note "$NID" --text "e2e: queued for the next hold" --name e2e-peer)"
  assert_has "$out" "queued" "no connection: the note is queued"
  assert_has "$(d show "$NID")" "queued notes" "show lists the queued note"
  "$DRTASKS" hold "$NID" --name e2e-note >"$TMP/note-hold2.out" 2>&1 &
  HOLD_PID=$!
  wait_pid "$HOLD_PID"
  hold_out="$(cat "$TMP/note-hold2.out")"
  assert_has "$hold_out" "note from e2e-peer on $NID: e2e: queued for the next hold" "the next hold delivered it"
  case "$(d show "$NID")" in *"queued notes"*) die "a delivered note is still listed as queued";; esac
  # refused on a done item
  d complete "$NID" --name e2e-note --feedback "- note e2e" >/dev/null
  d approve "$NID" >/dev/null
  if out="$(d note "$NID" --text "late" 2>&1)"; then die "a note on a done item must be refused"; fi
  assert_has "$out" "done" "the refusal says why"
fi

# ---------- search: words, a phrase, a prefix, a regex, the filters and the limit ----------
step "search: a word, a phrase, a prefix, a regex, a filter-only query and the limit line"
if ! d search --help >/dev/null 2>&1; then
  echo "   skipped: the drtasks CLI in use does not know search (run scripts/build-cli.sh)"
else
  mk() { d create --project "$PROJECT" "$@" | sed -n 's/^created \(T-[0-9]*\).*/\1/p'; }
  SA="$(mk --title "E2E search plan the migration" --role search-role --tag e2e-search --points 3 --description "move the e2e-database to the new host, then retire the old red apple pie recipe")"
  SB="$(mk --title "E2E search ticket ABC-4711" --role search-role --tag e2e-search --points 1 --description "nothing about databases here")"
  [ -n "$SA" ] && [ -n "$SB" ] || die "could not read the ids of the search items"
  # a word: found in the description, with the field and the excerpt
  out="$(d search e2e-database)"
  assert_has "$out" "$SA" "a word finds the item"
  assert_has "$out" "description: move the [e2e-database]" "the field and the excerpt with the match marked"
  assert_has "$out" "next: " "search ends with a next line"
  # a quoted phrase matches the words next to each other, not apart
  assert_has "$(d search '"red apple"')" "$SA" "a phrase finds the item"
  assert_has "$(d search '"apple red"')" "no items match" "a phrase is not a bag of words"
  # a prefix
  assert_has "$(d search 'migrat*' --tag e2e-search)" "$SA" "a prefix finds the item"
  # a regex, case-insensitive; an invalid one is refused
  out="$(d search --regex 'abc-[0-9]+')"
  assert_has "$out" "$SB" "a regex finds the item"
  assert_has "$out" "[ABC-4711]" "the match is marked"
  if out="$(d search --regex '(' 2>&1)"; then die "an invalid regex must be refused"; fi
  assert_has "$out" "invalid regex" "the refusal says why"
  # plain text never causes a syntax error
  for q in '"' 'AND' 'a:b' '(' '*'; do d search "$q" >/dev/null || die "search $q must not fail"; done
  # a filter-only query
  out="$(d search --tag e2e-search --points-min 2)"
  assert_has "$out" "$SA" "a filter-only query lists the item"
  case "$out" in *"$SB"*) die "--points-min 2 must leave the 1-point item out";; esac
  # the limit line: more items than the limit
  for i in 1 2 3; do mk --title "E2E search bulk $i" --role search-role --tag e2e-bulk --description "e2ebulkword" >/dev/null; done
  out="$(d search e2ebulkword --limit 2)"
  assert_has "$out" "showing 2 of 3, narrow it with --status or --tag, or raise --limit" "the limit line says there is more"
  # cancelled items are left out unless asked for, and their reason is searchable
  d cancel "$SB" --reason "e2e-search-reason zebra crossing" >/dev/null
  case "$(d search 'zebra crossing')" in *"$SB"*) die "a cancelled item must be left out";; esac
  assert_has "$(d search 'zebra crossing' --include-cancelled)" "cancel reason: e2e-search-reason" "the cancel reason is searched too"
fi

# ---------- issue: a link to an outside tracker ----------
step "issue: create with a link, change, clear, a refused scheme and the filter"
if ! d issue --help >/dev/null 2>&1; then
  echo "   skipped: the drtasks CLI in use does not know issue (run scripts/build-cli.sh)"
else
  mk() { d create --project "$PROJECT" "$@" | sed -n 's/^created \(T-[0-9]*\).*/\1/p'; }
  IA="$(mk --title "E2E issue with a link" --role issue-role --issue "https://github.com/acme/e2e-widgets/issues/123")"
  IB="$(mk --title "E2E issue without" --role issue-role)"
  [ -n "$IA" ] && [ -n "$IB" ] || die "could not read the ids of the issue items"
  assert_has "$(d show "$IA")" "issue: acme/e2e-widgets#123 (https://github.com/acme/e2e-widgets/issues/123)" "create --issue shows the label and the link"
  # change it (the item is not touched otherwise), and print it
  out="$(d issue "$IA" "https://acme.atlassian.net/browse/E2E-9")"
  assert_has "$out" "issue of $IA set: E2E-9 (https://acme.atlassian.net/browse/E2E-9)" "the issue was changed"
  assert_has "$(d issue "$IA")" "$IA issue: E2E-9" "issue without a link prints the current one"
  assert_has "$(d show "$IA")" "issue: https://github.com/acme/e2e-widgets/issues/123 -> https://acme.atlassian.net/browse/E2E-9" "the history has the old and the new value"
  # a refused scheme, and credentials: never stored, the password is never repeated
  if out="$(d issue "$IB" "javascript:alert(1)" 2>&1)"; then die "javascript: must be refused"; fi
  assert_has "$out" "https://" "the refusal says what is allowed"
  if out="$(d issue "$IB" "https://user:e2e-secret-pw@example.com/x" 2>&1)"; then die "credentials must be refused"; fi
  case "$out" in *e2e-secret-pw*) die "the password was repeated in an error message";; esac
  assert_has "$(d issue "$IB")" "$IB has no issue" "nothing was stored"
  # the filters
  assert_has "$(d list --has-issue --project "$PROJECT")" "$IA" "list --has-issue finds it"
  case "$(d list --no-issue --project "$PROJECT")" in *"$IA"*) die "--no-issue must leave the item with a link out";; esac
  assert_has "$(d search --issue "https://acme.atlassian.net/browse/E2E-9/")" "$IA" "search --issue ignores a trailing slash"
  assert_has "$(d search E2E-9)" "issue link: " "the link is part of the searched text"
  # clear it, also on a cancelled item
  d cancel "$IB" --reason "e2e issue" >/dev/null
  d issue "$IB" "https://github.com/acme/e2e-widgets/issues/5" >/dev/null
  assert_has "$(d issue "$IB")" "$IB issue: acme/e2e-widgets#5" "an issue can be set on a cancelled item"
  assert_has "$(d issue "$IA" --clear)" "issue of $IA cleared" "clear removes it"
  assert_has "$(d issue "$IA")" "$IA has no issue" "it is gone"
fi

# ---------- edit: correct an item after it was created ----------
step "edit: a todo description, a held task told through its hold, a done task, a container title, a refused role change, a move and the search"
if ! d edit --help >/dev/null 2>&1; then
  echo "   skipped: the drtasks CLI in use does not know edit (run scripts/build-cli.sh)"
else
  mk() { d create --project "$PROJECT" "$@" | sed -n 's/^created \(T-[0-9]*\).*/\1/p'; }
  d register --role edit-role --project "$PROJECT" --name e2e-edit >/dev/null
  # a todo task: the description changes, the history keeps the old text, the search follows
  EA="$(mk --title "E2E edit todo" --role edit-other --description "old quokka text" --points 2)"
  [ -n "$EA" ] || die "could not read the id of the edit task"
  assert_has "$(d search quokka)" "$EA" "the old text is found before the edit"
  out="$(d edit "$EA" --description "new axolotl text" --points 5)"
  assert_has "$out" "$EA edited: description, points" "edit says what changed"
  shown="$(d show "$EA")"
  assert_has "$shown" "edited: " "show has the edited line"
  assert_has "$shown" '"old quokka text" -> "new axolotl text"' "the history has the old and the new text"
  assert_has "$(d search axolotl)" "$EA" "a search finds the new text"
  case "$(d search quokka)" in *"$EA"*) die "the old text must not be found any more";; esac
  assert_has "$(d edit "$EA" --points 5)" "$EA unchanged" "an edit that changes nothing says so"
  # a held task: the holder's hold ends with the edit note and the new acceptance criteria
  EB="$(mk --title "E2E edit held" --role edit-role --agent e2e-edit --acceptance "1. old rule")"
  out="$(d wait --name e2e-edit)"
  assert_has "$out" "TASK $EB" "e2e-edit received the item"
  d start "$EB" --name e2e-edit >/dev/null
  "$DRTASKS" hold "$EB" --name e2e-edit >"$TMP/edit-hold.out" 2>&1 &
  HOLD_PID=$!
  sleep 1
  out="$(d edit "$EB" --title "E2E edit held (fixed)" --acceptance "1. the NEW e2e rule")"
  assert_has "$out" "$EB edited: title, acceptance" "edit says what changed"
  assert_has "$out" "told e2e-edit" "edit says who was told"
  wait_pid "$HOLD_PID"
  hold_out="$(cat "$TMP/edit-hold.out")"
  assert_has "$hold_out" "$EB was edited by the person: title, acceptance" "the hold ended with the edit note"
  assert_has "$hold_out" "1. the NEW e2e rule" "the new acceptance criteria are in the note"
  # the role of an item in progress cannot change; the refusal says how to go on
  if out="$(d edit "$EB" --role edit-other 2>&1)"; then die "a role change on an item in progress must be refused"; fi
  assert_has "$out" "role cannot be changed" "the refusal says why"
  assert_has "$out" "release" "the refusal says how to go on"
  assert_has "$(d show "$EB")" "TASK $EB (edit-role" "the role is unchanged"
  # a done task can be corrected
  d complete "$EB" --name e2e-edit --feedback "- edit e2e" >/dev/null
  d approve "$EB" >/dev/null
  assert_has "$(d edit "$EB" --title "E2E edit done (corrected)")" "$EB edited: title" "a done item can be edited"
  assert_has "$(d show "$EB")" "status: done" "it is still done"
  # a container's title, and a move under another parent
  EEP="$(mk --kind epic --title "E2E edit epic")"
  EF1="$(mk --kind feature --parent "$EEP" --title "E2E edit feature one")"
  EF2="$(mk --kind feature --parent "$EEP" --title "E2E edit feature two")"
  ES1="$(mk --kind story --parent "$EF1" --title "E2E edit story one")"
  ES2="$(mk --kind story --parent "$EF2" --title "E2E edit story two")"
  EM="$(mk --title "E2E edit moved" --role edit-other --parent "$ES1" --points 4)"
  assert_has "$(d edit "$EEP" --title "E2E edit epic (renamed)")" "$EEP edited: title" "a container title can be edited"
  assert_has "$(d edit "$EM" --parent "$ES2")" "$EM edited: parent" "an item moves under another parent"
  assert_has "$(d show "$EM")" "parent: $ES2" "it shows under its new parent"
  assert_has "$(d show "$EF2")" "progress: 0/4 points done" "the rollup of the new branch has the points"
  assert_has "$(d show "$EF1")" "progress: 0/0 points done" "the old branch lost them"
  if out="$(d edit "$EM" --parent "$EF1" 2>&1)"; then die "a task under a feature must be refused"; fi
  assert_has "$out" "must be under a story" "the refusal names the rule"
  assert_has "$(d edit "$EM" --no-parent)" "$EM edited: parent" "an item moves to the top level"
fi

# ---------- attachments: files and images that belong to an item ----------
step "attach: upload, list, download with the right headers, a refused oversize file, a refused duplicate name, detach and an image reference"
if ! d attach --help >/dev/null 2>&1; then
  echo "   skipped: the drtasks CLI in use does not know attach (run scripts/build-cli.sh)"
else
  mk() { d create --project "$PROJECT" "$@" | sed -n 's/^created \(T-[0-9]*\).*/\1/p'; }
  AD="$TMP/attach"
  mkdir -p "$AD"
  { printf '\211PNG\r\n\032\n'; head -c 300 /dev/zero; } >"$AD/login screen.png"
  printf '<!doctype html><html><body><script>alert(1)</script></body></html>' >"$AD/page.html"
  { printf '\211PNG\r\n\032\n'; printf 'this is really a png'; } >"$AD/really-a-png.html"
  printf 'not an image at all' >"$AD/not-a-png.png"
  head -c 70000 /dev/zero >"$AD/too-big.bin"
  AT="$(mk --title "E2E attach item" --role attach-role)"
  [ -n "$AT" ] || die "could not read the id of the attach task"
  out="$(d attach "$AT" "$AD/login screen.png")"
  assert_has "$out" "attached login screen.png to $AT (image/png, 308 B)" "attach says what it stored"
  assert_has "$out" "markdown: ![login screen](attachment:login%20screen.png)" "attach prints the markdown for an image"
  d attach "$AT" "$AD/page.html" >/dev/null
  d attach "$AT" "$AD/really-a-png.html" >/dev/null
  d attach "$AT" "$AD/not-a-png.png" >/dev/null
  listed="$(d attachments "$AT")"
  assert_has "$listed" "$AT has 4 attachments" "list says how many"
  assert_has "$listed" "login screen.png" "list has the name"
  # the download address of each file is in the list: take the one of the image and of the html file
  IMG_URL="$(sed -n 's/.*login screen.png .* \(http[^ ]*\)$/\1/p' <<<"$listed")"
  HTML_URL="$(sed -n 's/.* page.html .* \(http[^ ]*\)$/\1/p' <<<"$listed")"
  PNGHTML_URL="$(sed -n 's/.*really-a-png.html .* \(http[^ ]*\)$/\1/p' <<<"$listed")"
  TXTPNG_URL="$(sed -n 's/.*not-a-png.png .* \(http[^ ]*\)$/\1/p' <<<"$listed")"
  for u in "$IMG_URL" "$HTML_URL" "$PNGHTML_URL" "$TXTPNG_URL"; do
    [ -n "$u" ] || die "an attachment has no download address in: $listed"
  done
  # an image: its detected type, inline, hardened, cacheable; the bytes come back unchanged (no token needed)
  headers="$(curl -fsS -D - -o "$TMP/dl-image.bin" "$IMG_URL" | tr -d '\r')"
  assert_has "$headers" "content-type: image/png" "an image is served with its image type"
  assert_has "$headers" "content-disposition: inline" "an image is served inline"
  assert_has "$headers" "x-content-type-options: nosniff" "nosniff"
  assert_has "$headers" "content-security-policy: default-src 'none'; sandbox" "the sandbox policy"
  assert_has "$headers" "etag: \"" "an etag"
  assert_has "$headers" "immutable" "a long immutable cache lifetime"
  cmp -s "$AD/login screen.png" "$TMP/dl-image.bin" || die "the downloaded image differs from the uploaded one"
  # an html file is only ever a download
  headers="$(curl -fsS -D - -o "$TMP/dl-html.bin" "$HTML_URL" | tr -d '\r')"
  assert_has "$headers" "content-type: application/octet-stream" "html is served as octet-stream"
  assert_has "$headers" "content-disposition: attachment; filename" "html is served as an attachment"
  assert_has "$headers" "x-content-type-options: nosniff" "nosniff on a download"
  cmp -s "$AD/page.html" "$TMP/dl-html.bin" || die "the downloaded html differs from the uploaded one"
  # the type comes from the bytes: a png named .html is an image, a text file named .png is a download
  assert_has "$(curl -fsS -D - -o /dev/null "$PNGHTML_URL" | tr -d '\r')" "content-type: image/png" "a png renamed .html is still an image"
  assert_has "$(curl -fsS -D - -o /dev/null "$TXTPNG_URL" | tr -d '\r')" "content-type: application/octet-stream" "a text file named .png is not an image"
  # a conditional request is answered 304
  etag="$(curl -fsS -D - -o /dev/null "$IMG_URL" | tr -d '\r' | sed -n 's/^etag: //Ip')"
  [ "$(curl -s -o /dev/null -w '%{http_code}' -H "If-None-Match: $etag" "$IMG_URL")" = "304" ] || die "a matching If-None-Match must be answered 304"
  # refused: an oversize file (the throwaway server allows 64 KiB), a duplicate name, an empty file
  if out="$(d attach "$AT" "$AD/too-big.bin" 2>&1)"; then die "an oversize file must be refused"; fi
  assert_has "$out" "DRTASKS_MAX_ATTACHMENT_BYTES" "the refusal names the limit"
  if out="$(d attach "$AT" "$AD/page.html" 2>&1)"; then die "a duplicate name must be refused"; fi
  assert_has "$out" "already has an attachment named page.html" "the refusal says why"
  assert_has "$out" "drtasks detach $AT page.html" "the refusal says how to go on"
  : >"$AD/empty.txt"
  if out="$(d attach "$AT" "$AD/empty.txt" 2>&1)"; then die "an empty file must be refused"; fi
  assert_has "$out" "empty" "the refusal says the file is empty"
  assert_has "$(d attachments)" "attachments stored" "the overview says how much is stored"
  # detach: gone from the list, the download is a 404, the history keeps both events
  out="$(d detach "$AT" page.html)"
  assert_has "$out" "removed page.html from $AT" "detach says what it did"
  assert_has "$(d attachments "$AT")" "$AT has 3 attachments" "one fewer"
  [ "$(curl -s -o /dev/null -w '%{http_code}' "$HTML_URL")" = "404" ] || die "a detached file must be a 404"
  shown="$(d show "$AT")"
  assert_has "$shown" " attached: page.html" "the history keeps that it was attached"
  assert_has "$shown" " removed: page.html" "the history has the removal"
  # an image reference in a description, written before the file is attached (create --attach)
  AR="$(mk --title "E2E attach reference" --role attach-role --description "see ![the screen](attachment:login%20screen.png) here" --attach "$AD/login screen.png")"
  [ -n "$AR" ] || die "could not read the id of the reference task"
  assert_has "$(d show "$AR")" "see ![the screen](attachment:login%20screen.png) here" "the description keeps the reference as written"
  assert_has "$(d show "$AR")" "attachments: login screen.png (image, 308 B)" "the item lists the image"
  # the UI payload has the list (names and types, never bytes)
  payload="$(curl -fsS "$DRTASKS_URL/ui/api/tasks/$AR")"
  assert_has "$payload" '"name":"login screen.png"' "the UI payload has the attachments"
  assert_has "$payload" '"kind":"image"' "the UI payload says the kind"
fi

# ---------- cost: tokens counted by the CLI from a fake Claude Code transcript ----------
step "cost: a segment's totals after complete, a rejection round, the review and the container sum"
if ! d show --help 2>/dev/null | grep -q "DRTASKS_COUNT_SECS"; then
  echo "   skipped: the drtasks CLI in use does not count tokens (run scripts/build-cli.sh)"
else
  CH="$TMP/cost-home"
  CDEV="aaaaaaaa-1111-4111-8111-aaaaaaaaaaaa"
  CREV="bbbbbbbb-2222-4222-8222-bbbbbbbbbbbb"
  mkdir -p "$CH/.claude/projects/-e2e"
  # one assistant message as Claude Code writes it: id, model and usage; the text must never be read
  tmsg() { printf '{"type":"assistant","message":{"id":"%s","model":"claude-e2e-1","content":[{"type":"text","text":"E2E-SECRET-TEXT"}],"usage":{"output_tokens":%s,"input_tokens":%s,"cache_creation_input_tokens":%s,"cache_read_input_tokens":%s}}}\n' "$1" "$2" "$3" "$4" "$5"; }
  tmsg b0 900 9 9000 90000 >"$CH/.claude/projects/-e2e/$CDEV.jsonl"
  tmsg r0 40 1 400 4000 >"$CH/.claude/projects/-e2e/$CREV.jsonl"
  as_dev() { HOME="$CH" CLAUDE_CODE_SESSION_ID="$CDEV" DRTASKS_COUNT_SECS=0.5 "$DRTASKS" "$@"; }
  as_rev() { HOME="$CH" CLAUDE_CODE_SESSION_ID="$CREV" DRTASKS_COUNT_SECS=0.5 "$DRTASKS" "$@"; }
  as_dev register --role cost-dev --project "$PROJECT" --name e2e-cost-dev >/dev/null
  as_rev register --role cost-rev --project "$PROJECT" --name e2e-cost-rev >/dev/null
  CS="$(d create --project "$PROJECT" --kind story --title "E2E cost story" | sed -n 's/^created \(T-[0-9]*\).*/\1/p')"
  CT="$(d create --project "$PROJECT" --parent "$CS" --title "E2E cost item" --role cost-dev --reviewer-role cost-rev | sed -n 's/^created \(T-[0-9]*\).*/\1/p')"
  [ -n "$CT" ] || die "could not read the id of the cost task"
  assert_has "$(d show "$CT")" "cost: n/a (not picked yet)" "an unpicked item is n/a"
  out="$(as_dev wait --name e2e-cost-dev)"
  assert_has "$out" "TASK $CT" "the dev received the item"
  # the start snapshot: what the session spent before the pick is not the task's
  assert_has "$(d show "$CT")" "work 0 out, 0 in, 0 cache write, 0 cache read" "the item starts at zero"
  as_dev start "$CT" --name e2e-cost-dev >/dev/null
  as_dev hold "$CT" --name e2e-cost-dev >"$TMP/cost-hold.out" 2>&1 &
  HOLD_PID=$!
  sleep 1
  tmsg b1 200 2 2000 20000 >>"$CH/.claude/projects/-e2e/$CDEV.jsonl"
  tmsg b1 200 2 2000 20000 >>"$CH/.claude/projects/-e2e/$CDEV.jsonl"   # the same message on a second line counts once
  poll_has 30 "work 200 out, 2 in, 2.0K cache write, 20.0K cache read" "the hold reported the growth by itself" d show "$CT"
  tmsg b2 50 1 500 5000 >>"$CH/.claude/projects/-e2e/$CDEV.jsonl"
  as_dev complete "$CT" --name e2e-cost-dev --feedback "- cost e2e" >/dev/null
  wait_pid "$HOLD_PID"
  assert_has "$(d show "$CT")" "work 250 out, 3 in, 2.5K cache write, 25.0K cache read" "complete sent the last counts before it closed the segment"
  # review round 1, rejected
  as_rev wait --name e2e-cost-rev >/dev/null
  tmsg r1 70 2 300 9000 >>"$CH/.claude/projects/-e2e/$CREV.jsonl"
  as_rev reject "$CT" --name e2e-cost-rev --comment "cost e2e: again" >/dev/null
  assert_has "$(d show "$CT")" "review 70 out, 2 in, 300 cache write, 9.0K cache read" "the review segment has the reviewer's counts"
  # round 2: another pick, a new segment
  as_dev wait --name e2e-cost-dev >/dev/null
  tmsg b3 30 1 100 1000 >>"$CH/.claude/projects/-e2e/$CDEV.jsonl"
  as_dev complete "$CT" --name e2e-cost-dev --feedback "- cost e2e round 2" >/dev/null
  as_rev wait --name e2e-cost-rev >/dev/null
  tmsg r2 20 1 50 500 >>"$CH/.claude/projects/-e2e/$CREV.jsonl"
  as_rev approve "$CT" --name e2e-cost-rev --comment "ok" >/dev/null
  shown="$(d show "$CT")"
  assert_has "$shown" "work 280 out, 4 in, 2.6K cache write, 26.0K cache read" "two rounds of work add up"
  assert_has "$shown" "review 90 out, 3 in, 350 cache write, 9.5K cache read" "two reviews add up"
  assert_has "$shown" "segment work round 1 by e2e-cost-dev (ok, completed)" "segment 1"
  assert_has "$shown" "segment review round 1 by e2e-cost-rev (ok, completed)" "segment 2"
  assert_has "$shown" "segment work round 2 by e2e-cost-dev (ok, completed)" "segment 3"
  assert_has "$shown" "segment review round 2 by e2e-cost-rev (ok, completed)" "segment 4"
  case "$shown" in *E2E-SECRET-TEXT*) die "the text of the transcript leaked into an output";; esac
  # the container sums what is below it, and the UI payload has the cost without a token
  assert_has "$(d show "$CS")" "work 280 out, 4 in, 2.6K cache write, 26.0K cache read" "the story sums its item"
  assert_has "$(curl -fsS "$DRTASKS_URL/ui/api/tasks/$CT/segments")" '"output":280' "the read route of the UI has the sums"
  # an item picked by a session that has no transcript is n/a, never 0
  d register --role cost-none --project "$PROJECT" --name e2e-cost-none >/dev/null
  CN="$(d create --project "$PROJECT" --title "E2E cost n/a" --role cost-none | sed -n 's/^created \(T-[0-9]*\).*/\1/p')"
  d wait --name e2e-cost-none >/dev/null
  out="$(d show "$CN")"
  assert_has "$out" "cost: n/a (no counts for 1 segment)" "no transcript: n/a"
  case "$out" in *" 0 out"*) die "an unknown count was shown as 0";; esac
fi

# ---------- usage limits: the StopFailure hook, routing, paused, taken back ----------
step "usage limit: a hook payload on stdin limits a session; it is offered nothing, its work is paused, a pick goes back"
if ! "$DRTASKS" hook --help >/dev/null 2>&1; then
  echo "   skipped: the drtasks CLI in use has no hook command (run scripts/build-cli.sh)"
elif ! curl -s -X POST -H "Authorization: Bearer $DRTASKS_TOKEN" -H "Content-Type: application/json" -d '{"session_key":"e2e-no-such-key"}' "$DRTASKS_URL/api/limits" | grep -qF "no session has that key"; then
  echo "   skipped: the server image in use has no /api/limits (build a fresh image)"
else
  LKA="eeeeeeee-5555-4555-8555-eeeeeeeeee01"
  LKB="eeeeeeee-5555-4555-8555-eeeeeeeeee02"
  LKC="eeeeeeee-5555-4555-8555-eeeeeeeeee03"
  CLAUDE_CODE_SESSION_ID="$LKA" "$DRTASKS" register --role lim-role --project "$PROJECT" --name e2e-lim-a >/dev/null
  CLAUDE_CODE_SESSION_ID="$LKB" "$DRTASKS" register --role lim-role --project "$PROJECT" --name e2e-lim-b >/dev/null
  CLAUDE_CODE_SESSION_ID="$LKC" "$DRTASKS" register --role lim-role2 --project "$PROJECT" --name e2e-lim-c >/dev/null
  # the hook payload as Claude Code sends it
  payload() { printf '{"session_id":"%s","transcript_path":"/nonexistent","cwd":"/x","hook_event_name":"StopFailure","error":"%s","last_assistant_message":"You have hit your session limit · resets 11:59pm (UTC)"}' "$1" "$2"; }
  # garbage, another error type and an unknown session: silent, exit 0, nothing limited
  out="$(printf 'not json' | "$DRTASKS" hook limit 2>&1)" || die "the hook failed on garbage input"
  [ -z "$out" ] || die "the hook printed something for garbage input: $out"
  out="$(payload "$LKA" authentication_failed | "$DRTASKS" hook limit 2>&1)" || die "the hook failed on another error type"
  [ -z "$out" ] || die "the hook printed something: $out"
  out="$(payload "no-such-session" rate_limit | "$DRTASKS" hook limit 2>&1)" || die "the hook failed for an unknown session"
  [ -z "$out" ] || die "the hook printed something for an unknown session: $out"
  case "$(d sessions)" in *"limit reached"*) die "a session was limited by something that is not a rate limit";; esac
  # A works on LT1 (acknowledged), then reaches its limit: the task is paused, not taken away
  LT1="$(d create --project "$PROJECT" --title "E2E limit item 1" --role lim-role | sed -n 's/^created \(T-[0-9]*\).*/\1/p')"
  [ -n "$LT1" ] || die "could not read the id of the limit task"
  out="$(d wait --name e2e-lim-a)"
  assert_has "$out" "TASK $LT1" "the first limit session received the item"
  d start "$LT1" --name e2e-lim-a >/dev/null
  out="$(payload "$LKA" rate_limit | "$DRTASKS" hook limit 2>&1)" || die "the hook failed"
  [ -z "$out" ] || die "the hook printed something: $out"
  payload "$LKA" rate_limit | "$DRTASKS" hook limit   # the same report again changes nothing
  out="$(d sessions)"
  assert_has "$out" "limit reached, resets " "the sessions list shows the limit"
  out="$(d show "$LT1")"
  assert_has "$out" "paused by limit until " "a working item is paused"
  assert_has "$out" "status: in_progress" "the paused item stays in progress"
  # the second session gets the next item; the limited one is offered nothing
  LT2="$(d create --project "$PROJECT" --title "E2E limit item 2" --role lim-role | sed -n 's/^created \(T-[0-9]*\).*/\1/p')"
  out="$(timeout 4 "$DRTASKS" wait --name e2e-lim-a 2>&1 || true)"
  [ -z "$out" ] || die "a limited session was offered something: $out"
  out="$(d wait --name e2e-lim-b)"
  assert_has "$out" "TASK $LT2" "the other session got the item"
  # B acknowledges it, then reaches its limit too: both are limited, a new item waits with a reason
  d start "$LT2" --name e2e-lim-b >/dev/null
  payload "$LKB" rate_limit | "$DRTASKS" hook limit
  LT3="$(d create --project "$PROJECT" --title "E2E limit item 3" --role lim-role | sed -n 's/^created \(T-[0-9]*\).*/\1/p')"
  out="$(d show "$LT3")"
  assert_has "$out" "status: todo" "with every session limited the item stays in the queue"
  assert_has "$out" "waiting: every lim-role session is limited, first reset " "the reason is computed"
  assert_has "$(d list --project "$PROJECT")" "limited until " "list shows it too"
  # the next answer of A (it can only answer when its limit is over) clears the limit
  d progress "$LT1" --name e2e-lim-a --note "e2e: back after the limit" >/dev/null
  out="$(d show "$LT1")"
  case "$out" in *"paused by limit"*) die "the pause was not cleared by the next answer";; esac
  # A recovers: the waiting item goes to it through its wait, exactly once
  d complete "$LT1" --name e2e-lim-a --feedback "- limit e2e" >/dev/null
  out="$(d wait --name e2e-lim-a)"
  assert_has "$out" "TASK $LT3" "the recovered session got the waiting item"
  [ "$(grep -c "TASK $LT3" <<<"$out")" = "1" ] || die "the waiting item was delivered more than once: $out"
  # a pick that was not acknowledged goes back at once when the limit is reported, and its late start is refused
  LT4="$(d create --project "$PROJECT" --title "E2E limit item 4" --role lim-role2 | sed -n 's/^created \(T-[0-9]*\).*/\1/p')"
  out="$(d wait --name e2e-lim-c)"
  assert_has "$out" "TASK $LT4" "the third session received its item"
  payload "$LKC" rate_limit | "$DRTASKS" hook limit
  out="$(d show "$LT4")"
  assert_has "$out" "status: todo" "an unacknowledged pick went back at once"
  assert_has "$out" "taken_back [e2e-lim-c]" "the history says it was taken back"
  if out="$(d start "$LT4" --name e2e-lim-c 2>&1)"; then die "a late start on a taken back item must be refused"; fi
  assert_has "$out" "$LT4 was taken back: it was not acknowledged; run drtasks wait again" "the refusal text"
  assert_has "$out" "next: " "the refusal has a next line"
fi

# ---------- setup: the usage-limit hook in a TEMPORARY Claude settings folder ----------
step "setup: dry run, apply, again, with other settings around, and remove (temporary folders only)"
if ! "$DRTASKS" setup --help >/dev/null 2>&1; then
  echo "   skipped: the drtasks CLI in use has no setup command (run scripts/build-cli.sh)"
else
  SETUP_ROOT="$TMP/setup"
  mkdir -p "$SETUP_ROOT/home" "$SETUP_ROOT/claude"
  # nothing here may touch the real ~/.claude: HOME and CLAUDE_CONFIG_DIR are temporary, and no claude is on the PATH
  setup() { HOME="$SETUP_ROOT/home" CLAUDE_CONFIG_DIR="$SETUP_ROOT/claude" PATH=/usr/bin:/bin "$DRTASKS" setup "$@"; }
  SF="$SETUP_ROOT/claude/settings.json"
  printf '{"model":"e2e-model","hooks":{"Stop":[{"hooks":[{"type":"command","command":"echo e2e-stop"}]}]},"permissions":{"allow":["Bash(ls:*)"]}}\n' >"$SF"
  before="$(cat "$SF")"
  out="$(setup)"
  assert_has "$out" "dry run: nothing is written" "the dry run says so"
  [ "$(cat "$SF")" = "$before" ] || die "the dry run changed the settings file"
  case "$out" in *e2e-model*|*e2e-stop*) die "setup printed other settings: $out";; esac
  out="$(setup --apply)"
  assert_has "$out" "installed:" "apply installs the hook"
  assert_has "$out" "backup of the old file" "apply backs the old file up first"
  python3 - "$SF" "$DRTASKS" <<'PYEOF' || die "the settings file is not as expected after setup --apply"
import json, sys
d = json.load(open(sys.argv[1]))
assert d["model"] == "e2e-model" and d["permissions"] == {"allow": ["Bash(ls:*)"]}, d
assert d["hooks"]["Stop"][0]["hooks"][0]["command"] == "echo e2e-stop", d
h = d["hooks"]["StopFailure"]
assert len(h) == 1 and h[0]["matcher"] == "rate_limit", h
cmd = h[0]["hooks"][0]["command"]
assert cmd.startswith("/") and cmd.endswith("drtasks hook limit"), cmd
PYEOF
  out="$(setup --apply)"
  assert_has "$out" "nothing to change" "a second apply changes nothing"
  [ "$(ls "$SETUP_ROOT/claude" | grep -c 'drtasks-backup')" = "1" ] || die "the second apply made another backup"
  out="$(setup --apply --allow-tools)"
  assert_has "$(cat "$SF")" "mcp__drtasks" "--allow-tools adds the permission rule"
  setup --remove --apply --allow-tools >/dev/null
  python3 - "$SF" <<'PYEOF' || die "remove did not leave the original settings"
import json, sys
d = json.load(open(sys.argv[1]))
assert d == {"model": "e2e-model", "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "echo e2e-stop"}]}]}, "permissions": {"allow": ["Bash(ls:*)"]}}, d
PYEOF
  # a broken file is left alone and the lines to add are printed
  printf '{ not json' >"$SF"
  if out="$(setup --apply 2>&1)"; then die "setup must fail for a file that is not JSON"; fi
  assert_has "$out" "\"matcher\": \"rate_limit\"" "the lines to add by hand are printed"
  [ "$(cat "$SF")" = "{ not json" ] || die "setup changed a file that is not JSON"
fi

# ---------- wait and hold retry and reconnect inside the CLI ----------
step "wait/hold: a restart under an open wait and an open hold wakes nobody, the give-up, config and keep-warm"
if ! d config >/dev/null 2>&1; then
  echo "   skipped: the drtasks CLI in use does not retry by itself (run scripts/build-cli.sh)"
else
  # a wait that is open while the server restarts goes on by itself and delivers the next task once
  d register --role poll-role --project "$PROJECT" --name e2e-poll >/dev/null
  DRTASKS_RETRY_SECS=0.5 "$DRTASKS" wait --name e2e-poll >"$TMP/poll-wait.out" 2>&1 &
  POLL_PID=$!
  sleep 2
  docker restart "$NAME" >/dev/null
  wait_health
  sleep 1
  kill -0 "$POLL_PID" 2>/dev/null || die "the restart ended the open wait (it must go on by itself): $(cat "$TMP/poll-wait.out")"
  PT="$(d create --project "$PROJECT" --title "E2E poll task" --role poll-role | sed -n 's/^created \(T-[0-9]*\).*/\1/p')"
  wait_pid "$POLL_PID"
  out="$(cat "$TMP/poll-wait.out")"
  assert_has "$out" "TASK $PT" "the wait delivered the task after the restart"
  case "$out" in *unreachable*|*"no task yet"*) die "the wait printed something about the outage: $out";; esac
  [ "$(grep -c "TASK $PT" <<<"$out")" = "1" ] || die "the task was printed more than once: $out"
  # a hold that is open while the server restarts goes on and ends with the completion
  d start "$PT" --name e2e-poll >/dev/null
  DRTASKS_RETRY_SECS=0.5 "$DRTASKS" hold "$PT" --name e2e-poll >"$TMP/poll-hold.out" 2>&1 &
  POLL_PID=$!
  sleep 2
  docker restart "$NAME" >/dev/null
  wait_health
  sleep 1
  kill -0 "$POLL_PID" 2>/dev/null || die "the restart ended the open hold: $(cat "$TMP/poll-hold.out")"
  d complete "$PT" --name e2e-poll --feedback "- poll e2e" >/dev/null
  wait_pid "$POLL_PID"
  assert_has "$(cat "$TMP/poll-hold.out")" "hold ended: $PT was completed" "the hold ended for the completion, not for the restart"
  # the give-up: a server that never answers ends the command with one clear line
  out="$(DRTASKS_URL=http://127.0.0.1:1 DRTASKS_GIVE_UP_SECS=2 DRTASKS_RETRY_SECS=0.2 "$DRTASKS" wait --name e2e-poll)"
  assert_has "$out" "server unreachable for 2 s" "the give-up line"
  assert_has "$out" "tell the person" "the give-up next line"
  # a 401 ends at once
  if out="$(DRTASKS_TOKEN=wrong-token DRTASKS_GIVE_UP_SECS=3600 "$DRTASKS" wait --name e2e-poll 2>&1)"; then die "a wrong token must end the wait with an error"; fi
  assert_has "$out" "next:" "a refusal has a next line"
  # settings: the file, the environment over it, and never the token
  CFG="$TMP/e2e-config"
  printf '# e2e\nDRTASKS_GIVE_UP_SECS=7200\nDRTASKS_WARM_MARGIN_SECS=300\nthis is not a setting\n' >"$CFG"
  out="$(DRTASKS_CONFIG="$CFG" DRTASKS_WARM_MARGIN_SECS=90 "$DRTASKS" config 2>&1)"
  assert_has "$out" "DRTASKS_GIVE_UP_SECS=7200  (file, line 2)" "a value from the file"
  assert_has "$out" "DRTASKS_WARM_MARGIN_SECS=90  (environment)" "the environment wins over the file"
  assert_has "$out" "line 4" "a bad line is reported with its number"
  case "$out" in *"$TOKEN"*) die "the token was printed by drtasks config";; esac
  # keep-warm: an idle wait whose prompt cache (1 hour) was last used 55 minutes ago ends on purpose
  KH="$TMP/warm-home"
  KS="dddddddd-4444-4444-8444-dddddddddddd"
  mkdir -p "$KH/.claude/projects/-e2e"
  old_ts="$(date -u -d "55 minutes ago" +%Y-%m-%dT%H:%M:%S.000Z)"
  printf '{"type":"assistant","timestamp":"%s","message":{"id":"k1","model":"claude-e2e-1","content":[{"type":"text","text":"E2E-SECRET-TEXT"}],"usage":{"output_tokens":5,"input_tokens":1,"cache_creation_input_tokens":900,"cache_read_input_tokens":9000,"cache_creation":{"ephemeral_1h_input_tokens":900,"ephemeral_5m_input_tokens":0}}}}\n' "$old_ts" >"$KH/.claude/projects/-e2e/$KS.jsonl"
  HOME="$KH" CLAUDE_CODE_SESSION_ID="$KS" "$DRTASKS" register --role warm-role --project "$PROJECT" --name e2e-warm >/dev/null
  out="$(HOME="$KH" CLAUDE_CODE_SESSION_ID="$KS" "$DRTASKS" wait --name e2e-warm)"
  assert_has "$out" "keep-warm: nothing arrived; run drtasks wait again (this only keeps your prompt cache warm)" "keep-warm ended the idle wait on purpose"
  case "$out" in *E2E-SECRET-TEXT*) die "the transcript text leaked into the keep-warm output";; esac
  out="$(HOME="$KH" CLAUDE_CODE_SESSION_ID="$KS" DRTASKS_WARM=0 timeout 4 "$DRTASKS" wait --name e2e-warm 2>&1 || true)"
  [ -z "$out" ] || die "with DRTASKS_WARM=0 the wait must stay silent: $out"
fi

# ---------- ping: an unanswered ping makes an item stalled, progress answers it ----------
# The first container keeps the default settings (an hour); this section replaces it by a second one
# with a ping after 6 s and a timeout of 6 s. Nothing here may depend on a few seconds of margin
# (see the timing rule at the top): states are polled with generous deadlines, and every assertion
# is on output that proves the behaviour however late it came. Expected time on a quiet machine:
# about 25 s.
step "ping: start a second throwaway server with short ping settings"
if ! d progress --help >/dev/null 2>&1; then
  echo "   skipped: the drtasks CLI in use does not know progress (run scripts/build-cli.sh)"
else
  docker rm -f "$NAME" >/dev/null
  docker volume create "$VOLUME2" >/dev/null
  docker run -d --name "$NAME2" \
    -p "127.0.0.1:$PORT:8787" \
    -v "$VOLUME2:/data" \
    -e DRTASKS_TOKEN \
    -e DRTASKS_WAIT_SECS=20 \
    -e DRTASKS_PING_AFTER_SECS=6 \
    -e DRTASKS_PING_TIMEOUT_SECS=6 \
    -e DRTASKS_PING_CHECK_SECS=1 \
    "$IMAGE" >/dev/null
  wait_health
  d register --role dev --project "$PROJECT" --name e2e-ping >/dev/null
  d register --role dev --project "$PROJECT" --name e2e-quiet >/dev/null
  # create_pinned <title> <session>: prints the id of a new task pinned to that session
  create_pinned() {
    local made
    made="$(d create --project "$PROJECT" --title "$1" --role dev --agent "$2")"
    printf '%s\n' "$made" | sed -n 's/^created \(T-[0-9]*\).*/\1/p'
  }
  PID1="$(create_pinned "E2E answered ping" e2e-ping)"
  PID2="$(create_pinned "E2E ignored ping" e2e-quiet)"
  [ -n "$PID1" ] && [ -n "$PID2" ] || die "could not read the ids of the ping tasks"

  step "ping: a picked item is in progress at once"
  out="$(d wait --name e2e-ping)"
  assert_has "$out" "TASK $PID1" "e2e-ping received its task"
  assert_has "$(d show "$PID1")" "status: in_progress" "picked means in progress"
  out="$(d start "$PID1" --name e2e-ping)"
  assert_has "$out" "drtasks hold $PID1 --name e2e-ping" "start tells the agent to run hold"
  if ! d progress "$PID1" --name e2e-ping --note "e2e: first note" >/dev/null 2>&1; then
    echo "   skipped: the server image in use does not know progress (run scripts/deploy.sh)"
  else
    assert_has "$(d show "$PID1")" "last progress:" "show prints the last progress note"

    step "ping: the second item is picked and then ignored (no hold, no answer)"
    out="$(d wait --name e2e-quiet)"
    assert_has "$out" "TASK $PID2" "e2e-quiet received its task"
    d start "$PID2" --name e2e-quiet >/dev/null

    step "ping: two pings on the first item, each answered with progress"
    for round in 1 2; do
      "$DRTASKS" hold "$PID1" --name e2e-ping >"$TMP/ping-hold$round.out" 2>&1 &
      HOLD_PID=$!
      wait_pid "$HOLD_PID"
      hold_out="$(cat "$TMP/ping-hold$round.out")"
      assert_has "$hold_out" "PING $PID1: the server asks whether you are still working on it." "round $round: the hold ended with a PING"
      assert_has "$hold_out" "next: run drtasks progress $PID1 --name e2e-ping --note" "round $round: the PING says how to answer"
      d progress "$PID1" --name e2e-ping --note "e2e: answer $round" >/dev/null
      # an answer clears a stalled state at once, whatever the timing was
      assert_has "$(d show "$PID1")" "status: in_progress" "round $round: an answered item is in progress"
    done

    step "ping: the ignored item becomes stalled (the ping had nobody to receive it)"
    poll_has 90 "status: stalled" "an unanswered ping makes the item stalled" d show "$PID2"
    out="$(d show "$PID2")"
    assert_has "$out" "ping: asked e2e-quiet" "the ping is in the history"
    assert_has "$(d sessions)" "stalled" "the sessions list shows the quiet session as stalled"
    # any call with its name clears it
    d progress "$PID2" --name e2e-quiet --note "e2e: back" >/dev/null
    assert_has "$(d show "$PID2")" "status: in_progress" "progress clears stalled at once"
    # nothing is reassigned automatically: the person releases it
    d release "$PID2" --name e2e-quiet >/dev/null
    assert_has "$(d show "$PID2")" "status: todo" "released: back in the queue"
    # the first item is finished without a hold, so the next one can be picked
    d complete "$PID1" --name e2e-ping --feedback "- ping e2e" >/dev/null

    step "ping: a hold ends by itself on complete"
    # Only a late machine can make a PING end the hold before the complete (the ping is 6 s away
    # from the start): then that attempt proves nothing, and a new item is tried.
    ended=""
    for attempt in 1 2 3 4 5; do
      NEXT="$(create_pinned "E2E hold item $attempt" e2e-ping)"
      out="$(d wait --name e2e-ping)"
      assert_has "$out" "TASK $NEXT" "attempt $attempt: e2e-ping received its task"
      d start "$NEXT" --name e2e-ping >/dev/null
      "$DRTASKS" hold "$NEXT" --name e2e-ping >"$TMP/ping-hold3.out" 2>&1 &
      HOLD_PID=$!
      sleep 1
      d complete "$NEXT" --name e2e-ping --feedback "- ping e2e" >/dev/null
      wait_pid "$HOLD_PID"
      if grep -qF "hold ended" "$TMP/ping-hold3.out"; then ended=1; break; fi
      echo "   attempt $attempt: a PING ended the hold first (slow machine), trying again"
    done
    [ -n "$ended" ] || die "the hold never ended by itself on complete in 5 attempts: $(cat "$TMP/ping-hold3.out")"
    assert_has "$(cat "$TMP/ping-hold3.out")" "next: " "the hold ends with a next line"
  fi
fi

echo "E2E OK"
