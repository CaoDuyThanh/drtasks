#!/usr/bin/env bash
# Codex tool approvals with a fake Codex and a temporary CODEX_HOME. Never touches ~/.codex.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SETUP="$ROOT/scripts/codex-setup.sh"
TOOLS="drtasks_register drtasks_start drtasks_progress drtasks_complete drtasks_release drtasks_note drtasks_show drtasks_list drtasks_sessions drtasks_search drtasks_tags drtasks_attachments"
failures=0
checks=0

expect_eq() {
  checks=$((checks + 1))
  if [ "$2" = "$3" ]; then return 0; fi
  failures=$((failures + 1))
  echo "FAILED: $1: expected [$2] got [$3]"
}
expect_contains() {
  checks=$((checks + 1))
  case "$2" in *"$3"*) return 0 ;; esac
  failures=$((failures + 1))
  echo "FAILED: $1: [$2] does not contain [$3]"
}
expect_not_contains() {
  checks=$((checks + 1))
  case "$2" in *"$3"*) failures=$((failures + 1)); echo "FAILED: $1: unexpectedly contains [$3]" ;; *) return 0 ;; esac
}

tmp="$(mktemp -d)"
mkdir -p "$tmp/bin"
cat > "$tmp/bin/codex" <<'FAKE'
#!/bin/sh
echo "$*" >> "$FAKE_LOG"
config="$CODEX_HOME/config.toml"
case "$1 $2" in
  "mcp get") [ -f "$config" ] && grep -Fq '[mcp_servers.drtasks]' "$config" ;;
  "mcp add")
    [ "${FAKE_ADD_EXIT:-0}" = 0 ] || exit "$FAKE_ADD_EXIT"
    mkdir -p "$CODEX_HOME"
    printf '\n[mcp_servers.drtasks]\ncommand = "/x/drtasks"\nargs = ["mcp"]\n' >> "$config" ;;
  *) exit 0 ;;
esac
FAKE
chmod +x "$tmp/bin/codex"

run_apply() {
  env -i PATH="$tmp/bin:/usr/bin:/bin" HOME="$tmp/home" CODEX_HOME="$1" FAKE_LOG="$tmp/calls.log" FAKE_ADD_EXIT="${2:-0}" \
    timeout 30 bash "$SETUP" apply /x/drtasks 2>"$tmp/err"
}
approved() {
  local cfg="$1" tool
  for tool in $TOOLS; do
    grep -Fq "[mcp_servers.drtasks.tools.$tool]" "$cfg" || return 1
    awk -v table="[mcp_servers.drtasks.tools.$tool]" 'index($0, table) { in_table=1; next } /^\[/ { in_table=0 } in_table && $0 ~ /^approval_mode[[:space:]]*=[[:space:]]*"approve"[[:space:]]*$/ { found=1 } END { exit !found }' "$cfg" || return 1
  done
}

# Fresh config: add the server, then back up its pre-approval config and add only the allowlist.
fresh="$tmp/fresh"
mkdir -p "$fresh"
: > "$tmp/calls.log"
out="$(run_apply "$fresh")"; rc=$?
expect_eq "fresh setup exits successfully" 0 "$rc"
expect_contains "fresh setup adds the MCP server" "$out $(cat "$tmp/calls.log")" "mcp add drtasks -- /x/drtasks mcp"
expect_eq "fresh setup approves every agent-flow and read-only tool" 0 "$(approved "$fresh/config.toml" && echo 0 || echo 1)"
expect_eq "fresh setup leaves destructive tools unapproved" 0 "$(grep -Ec '^\[mcp_servers\.drtasks\.tools\.(drtasks_cancel|drtasks_edit|drtasks_assign|drtasks_create|drtasks_ready|drtasks_approve|drtasks_reject|drtasks_review_start|drtasks_release_review|drtasks_deregister|drtasks_rename|drtasks_depend|drtasks_tag|drtasks_attach|drtasks_detach|drtasks_issue)\]' "$fresh/config.toml" || true)"
expect_eq "fresh setup backs up server config before editing it" 1 "$(find "$fresh" -maxdepth 1 -name 'config.toml.drtasks-backup-*' | wc -l | tr -d ' ')"

# The real host's current shape: server registered, only drtasks_register approved.
register_only="$tmp/register-only"
mkdir -p "$register_only"
cat > "$register_only/config.toml" <<'TOML'
[mcp_servers.drtasks]
command = "/x/drtasks"
args = ["mcp"]

[mcp_servers.drtasks.tools.drtasks_register]
approval_mode = "approve"

[mcp_servers.other]
command = "other"
args = ["serve"]
TOML
cp "$register_only/config.toml" "$tmp/register-only.before"
: > "$tmp/calls.log"
out="$(run_apply "$register_only")"; rc=$?
expect_eq "register-only setup exits successfully" 0 "$rc"
expect_eq "register-only setup does not re-register the server" 0 "$(grep -c 'mcp add' "$tmp/calls.log" || true)"
expect_eq "register-only setup fills the allowlist" 0 "$(approved "$register_only/config.toml" && echo 0 || echo 1)"
other="$(awk 'BEGIN { found=0 } /^\[mcp_servers\.other\]$/ { found=1 } found && /^\[/ && $0 != "[mcp_servers.other]" { exit } found { print }' "$register_only/config.toml")"
expect_eq "register-only setup leaves the other server block unchanged" $'[mcp_servers.other]\ncommand = "other"\nargs = ["serve"]' "$other"
expect_eq "register-only setup writes one original-config backup" 1 "$(find "$register_only" -maxdepth 1 -name 'config.toml.drtasks-backup-*' | wc -l | tr -d ' ')"
backup="$(find "$register_only" -maxdepth 1 -name 'config.toml.drtasks-backup-*' | head -n 1)"
expect_eq "backup preserves the pre-change config" "$(cat "$tmp/register-only.before")" "$(cat "$backup")"

# Fully set config: no new backup and byte-identical output.
fully_set="$tmp/fully-set"
mkdir -p "$fully_set"
cp "$register_only/config.toml" "$fully_set/config.toml"
fully_set_before="$(sha256sum "$fully_set/config.toml" | cut -d' ' -f1)"
: > "$tmp/calls.log"
out="$(run_apply "$fully_set")"; rc=$?
expect_eq "fully configured setup exits successfully" 0 "$rc"
expect_eq "fully configured setup is byte-identical" "$fully_set_before" "$(sha256sum "$fully_set/config.toml" | cut -d' ' -f1)"
expect_eq "fully configured setup does not add a backup" 0 "$(find "$fully_set" -maxdepth 1 -name 'config.toml.drtasks-backup-*' | wc -l | tr -d ' ')"

# A failed edit must warn and return success, not break install.sh.
failed="$tmp/failed-edit"
mkdir -p "$failed"
cat > "$failed/config.toml" <<'TOML'
[mcp_servers.drtasks]
command = "/x/drtasks"
args = ["mcp"]
TOML
chmod 555 "$failed"
out="$(run_apply "$failed")"; rc=$?
chmod 755 "$failed"
expect_eq "failed config edit is not an install stop" 0 "$rc"
expect_contains "failed config edit prints a warning" "$(cat "$tmp/err")" "warning: could not update Codex tool approvals"
expect_not_contains "failed config edit leaves the file unapproved" "$(cat "$failed/config.toml")" '[mcp_servers.drtasks.tools.drtasks_register]'

rm -rf "$tmp"
echo "codex-setup-test: $((checks - failures)) of $checks checks passed"
[ "$failures" -eq 0 ]
