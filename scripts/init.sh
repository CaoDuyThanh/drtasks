#!/usr/bin/env bash
# One-time setup: create .env with a random token (if absent) and write the same token to
# ~/.config/drtasks/token (mode 600) for the CLI, and register the drtasks MCP server for ALL your
# projects (Claude Code user scope) when the `claude` command is available. The token is never printed.
#   DRTASKS_SKIP_MCP=1 scripts/init.sh    skips the Claude MCP step (Codex is set up by scripts/codex-setup.sh)
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

if [ ! -f .env ]; then
  token="$(head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n')"
  (umask 077; printf 'DRTASKS_TOKEN=%s\n' "$token" > .env)
  echo "created $ROOT/.env with a new random token"
else
  echo "$ROOT/.env already exists; keeping its token"
fi

token="$(sed -n 's/^DRTASKS_TOKEN=//p' .env | head -n 1)"
if [ -z "$token" ]; then
  echo "error: .env has no DRTASKS_TOKEN= line" >&2
  exit 1
fi

dir="$HOME/.config/drtasks"
mkdir -p "$dir"
(umask 077; printf '%s\n' "$token" > "$dir/token")
chmod 600 "$dir/token"
echo "wrote $dir/token (mode 600)"

# Register the MCP server globally (user scope: every project, only you). It is safe to run again.
# The full path is used because Claude Code starts the program itself and ~/.local/bin may not be on
# its PATH; the file may not exist yet (scripts/build-cli.sh installs it), it is only used at launch.
bin="$HOME/.local/bin/drtasks"
if [ "${DRTASKS_SKIP_MCP:-}" = "1" ]; then
  echo "skipped the MCP registration (DRTASKS_SKIP_MCP=1)"
elif ! command -v claude >/dev/null 2>&1; then
  echo "note: the claude command was not found, so the MCP server was not registered; run this in a terminal where it works:"
  echo "  claude mcp add --scope user drtasks -- $bin mcp"
elif claude mcp get drtasks >/dev/null 2>&1; then
  echo "the MCP server drtasks is already registered; left as it is (remove it with: claude mcp remove drtasks --scope user)"
elif claude mcp add --scope user drtasks -- "$bin" mcp >/dev/null 2>&1; then
  echo "registered the MCP server drtasks for all your projects (user scope); start a new Claude Code session to use its tools"
else
  echo "warning: claude mcp add failed; register it yourself: claude mcp add --scope user drtasks -- $bin mcp" >&2
fi

# Codex (T-108): the MCP server for Codex (no note in its instructions); skipped with a line without codex
"$ROOT/scripts/codex-setup.sh" apply "$bin"
echo "next: scripts/build-cli.sh installs the drtasks command and the usage-limit hook in your Claude settings (DRTASKS_SKIP_SETUP=1 skips the hook; undo it with: drtasks setup --remove --apply)"
echo "optional: to stop permission prompts for the drtasks tools, allow the rule mcp__drtasks in ~/.claude/settings.json"
echo "next: scripts/build-cli.sh, then scripts/deploy.sh"
