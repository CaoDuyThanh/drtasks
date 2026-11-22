#!/usr/bin/env bash
# Register Codex's drtasks MCP server and pre-approve its routine agent/read-only tools.
# scripts/init.sh runs this on every install. Repeated runs keep an already-correct config byte-identical.
#
#   scripts/codex-setup.sh apply <drtasks command>
#   scripts/codex-setup.sh decision <codex 0|1> <registered 0|1>
#
# It changes only CODEX_HOME/config.toml's drtasks server and tool tables. It never writes AGENTS.md.
# Owner/architect and destructive tools are intentionally not allowlisted and continue to ask.
# Undo: `codex mcp remove drtasks` removes the server and its tool settings, or delete the
# `[mcp_servers.drtasks.tools.<tool>]` tables from config.toml.
set -uo pipefail

AGENT_TOOLS=(
  drtasks_register drtasks_start drtasks_progress drtasks_complete drtasks_release drtasks_note
  drtasks_show drtasks_list drtasks_sessions drtasks_search drtasks_tags drtasks_attachments
)

# The decision, as a plain function of two facts: "skip: <why>", "keep" or "add".
decision() { # decision <codex 0|1> <registered 0|1>
  if [ "$1" != 1 ]; then
    echo "skip: the codex command is not installed, so Codex is not set up for drtasks"
  elif [ "$2" = 1 ]; then
    echo keep
  else
    echo add
  fi
}

backup_config() { # backup_config <config.toml>
  local config="$1" stamp backup suffix=0
  [ -f "$config" ] || return 0
  stamp="$(date -u +%Y%m%dT%H%M%SZ)"
  backup="$config.drtasks-backup-$stamp"
  while [ -e "$backup" ]; do
    suffix=$((suffix + 1))
    backup="$config.drtasks-backup-$stamp-$suffix"
  done
  if ! cp -p "$config" "$backup"; then
    echo "warning: could not back up Codex config.toml; it was not changed" >&2
    return 1
  fi
  echo "backed up Codex config.toml to $backup"
}

update_tool_approvals() { # update_tool_approvals <config.toml> <backup already made 0|1>
  local config="$1" backup_done="$2" codex_home stage result
  codex_home="$(dirname "$config")"
  if [ ! -f "$config" ] || [ -L "$config" ]; then
    echo "warning: could not update Codex tool approvals; config.toml is missing or is a symlink" >&2
    return 0
  fi
  stage="$(mktemp "$codex_home/.config.toml.drtasks.XXXXXX" 2>/dev/null)" || {
    echo "warning: could not update Codex tool approvals; cannot stage the config edit" >&2
    return 0
  }
  python3 - "$config" "$stage" "${AGENT_TOOLS[@]}" <<'PY'
import os
import re
import stat
import sys

source, staged, *tools = sys.argv[1:]
try:
    with open(source, "r", encoding="utf-8", newline="") as f:
        original = f.read()
    lines = original.splitlines(keepends=True)
    header = re.compile(r"^\s*\[([^\]]+)\]\s*(?:#.*)?(?:\r?\n)?$")
    key = re.compile(r"^(\s*)approval_mode\s*=.*(?:\r?\n)?$")
    sections = []
    for i, line in enumerate(lines):
        match = header.match(line)
        if match:
            sections.append((i, match.group(1).strip()))

    changed = False
    for tool in tools:
        target = f"mcp_servers.drtasks.tools.{tool}"
        found = next((i for i, path in sections if path == target), None)
        if found is None:
            if lines and not lines[-1].endswith(("\n", "\r")):
                lines[-1] += "\n"
            if lines and lines[-1].strip():
                lines.append("\n")
            lines.extend([f"[{target}]\n", 'approval_mode = "approve"\n'])
            sections.append((len(lines) - 2, target))
            changed = True
            continue

        end = next((i for i, _ in sections if i > found), len(lines))
        value_line = next((i for i in range(found + 1, end) if key.match(lines[i])), None)
        if value_line is None:
            lines.insert(found + 1, 'approval_mode = "approve"\n')
            sections = [(i + 1 if i > found else i, path) for i, path in sections]
            changed = True
        elif lines[value_line].strip() != 'approval_mode = "approve"':
            ending = "\r\n" if lines[value_line].endswith("\r\n") else "\n"
            lines[value_line] = 'approval_mode = "approve"' + ending
            changed = True

    if not changed:
        sys.exit(10)
    staged_text = "".join(lines)
    with open(staged, "w", encoding="utf-8", newline="") as f:
        f.write(staged_text)
    os.chmod(staged, stat.S_IMODE(os.stat(source).st_mode))
except Exception:
    sys.exit(1)
sys.exit(0)
PY
  result=$?
  if [ "$result" = 10 ]; then
    rm -f "$stage"
    echo "the drtasks Codex tool approvals are already set; left config.toml unchanged"
    return 0
  elif [ "$result" != 0 ]; then
    rm -f "$stage"
    echo "warning: could not update Codex tool approvals; config.toml was left unchanged" >&2
    return 0
  fi
  if [ "$backup_done" != 1 ]; then
    if ! backup_config "$config"; then
      rm -f "$stage"
      return 0
    fi
  fi
  if mv -f "$stage" "$config"; then
    echo "pre-approved ${#AGENT_TOOLS[@]} drtasks agent and read-only tools for Codex"
  else
    rm -f "$stage"
    echo "warning: could not update Codex tool approvals; config.toml was left unchanged" >&2
  fi
  return 0
}

apply() { # apply <drtasks command>
  local bin="${1:-}" codex=0 registered=0 d config codex_home backup_done=0
  command -v codex >/dev/null 2>&1 && codex=1
  if [ "$codex" = 1 ] && codex mcp get drtasks >/dev/null 2>&1; then registered=1; fi
  d="$(decision "$codex" "$registered")"
  case "$d" in
    skip:*)
      echo "${d#skip: }"
      return 0 ;;
  esac

  codex_home="${CODEX_HOME:-${HOME:-}/.codex}"
  config="$codex_home/config.toml"
  if [ "$d" = add ]; then
    if [ -z "$bin" ]; then
      echo "warning: no drtasks command given to register for Codex" >&2
      return 0
    fi
    if [ -f "$config" ]; then
      if ! backup_config "$config"; then return 0; fi
      backup_done=1
    fi
    if codex mcp add drtasks -- "$bin" mcp >/dev/null 2>&1; then
      echo "registered the MCP server drtasks for Codex (codex mcp add drtasks -- $bin mcp)"
    else
      echo "warning: codex mcp add failed; register it yourself: codex mcp add drtasks -- $bin mcp" >&2
      return 0
    fi
  fi
  update_tool_approvals "$config" "$backup_done"
  return 0
}

if [ "${BASH_SOURCE[0]}" = "$0" ]; then
  case "${1:-}" in
    apply) apply "${2:-}" ;;
    decision) decision "${2:-0}" "${3:-0}" ;;
    *) echo "usage: scripts/codex-setup.sh apply <drtasks command> | decision <codex 0|1> <registered 0|1>" >&2; exit 1 ;;
  esac
fi
