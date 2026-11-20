#!/usr/bin/env bash
# Codex knows drtasks (T-108): the drtasks MCP server is registered for Codex, so a Codex thread has its tools.
# scripts/init.sh runs this on every install; a second run changes nothing that is already right.
#
#   scripts/codex-setup.sh apply <drtasks command>   register the MCP server for Codex, when it is not yet
#   scripts/codex-setup.sh decision <codex 0|1> <registered 0|1>   print what apply would do, changing nothing
#
# What it changes: the MCP server list of Codex (codex mcp add drtasks -- <drtasks command> mcp, which writes
# [mcp_servers.drtasks] to CODEX_HOME/config.toml), and only when `codex mcp get drtasks` fails. It never writes
# AGENTS.md: no note about drtasks is added to the Codex instructions (the person's decision). Without the codex
# command it prints a skip line. A failure is a warning, not an error: apply exits 0.
# Undo: codex mcp remove drtasks.
set -uo pipefail

# The decision, as a plain function of two facts: "skip: <why>", "keep" (already registered) or "add".
decision() { # decision <codex 0|1> <registered 0|1>
  if [ "$1" != 1 ]; then
    echo "skip: the codex command is not installed, so Codex is not set up for drtasks"
  elif [ "$2" = 1 ]; then
    echo keep
  else
    echo add
  fi
}

apply() { # apply <drtasks command>
  local bin="${1:-}" codex=0 registered=0 d
  command -v codex >/dev/null 2>&1 && codex=1
  if [ "$codex" = 1 ] && codex mcp get drtasks >/dev/null 2>&1; then registered=1; fi
  d="$(decision "$codex" "$registered")"
  case "$d" in
    skip:*)
      echo "${d#skip: }"
      return 0 ;;
    keep)
      echo "the MCP server drtasks is already registered for Codex; left as it is"
      return 0 ;;
  esac
  if [ -z "$bin" ]; then
    echo "warning: no drtasks command given to register for Codex" >&2
    return 0
  fi
  if codex mcp add drtasks -- "$bin" mcp >/dev/null 2>&1; then
    echo "registered the MCP server drtasks for Codex (codex mcp add drtasks -- $bin mcp)"
  else
    echo "warning: codex mcp add failed; register it yourself: codex mcp add drtasks -- $bin mcp" >&2
  fi
  return 0
}

if [ "${BASH_SOURCE[0]}" = "$0" ]; then
  case "${1:-}" in
    apply) apply "${2:-}" ;;
    decision) decision "${2:-0}" "${3:-0}" ;;
    *) echo "usage: scripts/codex-setup.sh apply <drtasks command> | decision <codex 0|1> <registered 0|1>" >&2; exit 1 ;;
  esac
fi
