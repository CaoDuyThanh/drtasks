#!/usr/bin/env bash
# Tests of scripts/codex-setup.sh (T-108): the decision as a plain function, and apply with a FAKE codex on a
# temporary PATH and a temporary CODEX_HOME. The real ~/.codex and the real codex are never touched here.
# Run it under a deadline: scripts/codex-setup-test.sh
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SETUP="$ROOT/scripts/codex-setup.sh"
# shellcheck source=codex-setup.sh
. "$SETUP"

failures=0
checks=0
expect_eq() { # expect_eq <description> <expected> <actual>
  checks=$((checks + 1))
  if [ "$2" = "$3" ]; then return 0; fi
  failures=$((failures + 1))
  echo "FAILED: $1: expected [$2] got [$3]"
}
expect_contains() { # expect_contains <description> <text> <needle>
  checks=$((checks + 1))
  case "$2" in *"$3"*) return 0 ;; esac
  failures=$((failures + 1))
  echo "FAILED: $1: [$2] does not contain [$3]"
}
check() { # check <description> <command...>
  checks=$((checks + 1))
  if "$@"; then return 0; fi
  failures=$((failures + 1))
  echo "FAILED: $1"
}

# ---- the decision: a plain function of two facts ----
expect_contains "no codex: skip, with the reason" "$(decision 0 0)" "skip: the codex command is not installed"
expect_contains "no codex and a registration: still skip (nothing to check)" "$(decision 0 1)" "skip:"
expect_eq "codex, not registered: add" "add" "$(decision 1 0)"
expect_eq "codex, already registered: keep (not added again, not changed)" "keep" "$(decision 1 1)"

# ---- apply with a fake codex: a temporary folder for the fake, its log and its state, and CODEX_HOME ----
tmp="$(mktemp -d)"
mkdir -p "$tmp/bin" "$tmp/codex-home" "$tmp/state"
cat > "$tmp/bin/codex" <<'FAKE'
#!/bin/sh
echo "$*" >> "$FAKE_LOG"
case "$1 $2" in
  "mcp get") [ -e "$FAKE_STATE/registered" ] ;;
  "mcp add")
    [ "${FAKE_ADD_EXIT:-0}" = 0 ] || exit "$FAKE_ADD_EXIT"
    : > "$FAKE_STATE/registered" ;;
  *) exit 0 ;;
esac
FAKE
chmod +x "$tmp/bin/codex"
# a run of apply with a clean environment: the fake codex first on PATH, the temporary CODEX_HOME
run_apply() { # run_apply <with codex 0|1> <drtasks command> [FAKE_ADD_EXIT]
  local path="/usr/bin:/bin"
  [ "$1" = 1 ] && path="$tmp/bin:/usr/bin:/bin"
  env -i PATH="$path" HOME="$tmp" CODEX_HOME="$tmp/codex-home" FAKE_LOG="$tmp/calls.log" FAKE_STATE="$tmp/state" \
    FAKE_ADD_EXIT="${3:-0}" timeout 30 bash "$SETUP" apply "$2" 2>"$tmp/err"
}
: > "$tmp/calls.log"

out="$(run_apply 0 /x/drtasks)"; rc=$?
expect_eq "no codex: exit 0" "0" "$rc"
expect_contains "no codex: a skip line" "$out" "not installed"
expect_eq "no codex: codex is never called" "" "$(cat "$tmp/calls.log")"

out="$(run_apply 1 /x/drtasks)"; rc=$?
expect_eq "not registered: exit 0" "0" "$rc"
expect_contains "not registered: the official command is printed" "$out" "codex mcp add drtasks -- /x/drtasks mcp"
expect_contains "the official command is run" "$(cat "$tmp/calls.log")" "mcp add drtasks -- /x/drtasks mcp"

: > "$tmp/calls.log"
out="$(run_apply 1 /x/drtasks)"; rc=$?
expect_eq "already registered: exit 0" "0" "$rc"
expect_contains "already registered: left as it is" "$out" "left as it is"
expect_eq "already registered: add is not called again" "0" "$(grep -c 'mcp add' "$tmp/calls.log")"

rm -f "$tmp/state/registered"
: > "$tmp/calls.log"
out="$(run_apply 1 /x/drtasks 1)"; rc=$?
expect_eq "a failed add is a warning, not a stop" "0" "$rc"
expect_contains "a failed add says how to register it by hand" "$(cat "$tmp/err")" "register it yourself: codex mcp add drtasks -- /x/drtasks mcp"

check test ! -e "$tmp/codex-home/AGENTS.md"
expect_eq "no note is added to AGENTS.md (the person's decision)" "0" "$(find "$tmp/codex-home" -name 'AGENTS.md*' | wc -l | tr -d ' ')"

rm -rf "$tmp"
echo "codex-setup-test: $((checks - failures)) of $checks checks passed"
[ "$failures" -eq 0 ]
