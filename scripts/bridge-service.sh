#!/usr/bin/env bash
# Run the host bridge (`drtasks bridge`) as a systemd USER service: started on login, restarted on failure.
#
#   scripts/bridge-service.sh render              print the unit file (nothing is written)
#   scripts/bridge-service.sh install             write ~/.config/systemd/user/drtasks-bridge.service,
#                                                 reload the user manager, enable and start it
#   scripts/bridge-service.sh uninstall           stop and disable it, remove the unit file
#   scripts/bridge-service.sh status              systemctl --user status for the unit
#
# What it changes: only ~/.config/systemd/user/drtasks-bridge.service (install writes it, uninstall
# removes it) and the enabled state of that unit. It never touches the repository, the server or the
# bridge state file. `DRTASKS_BIN` names the drtasks command (default: the one on the PATH) and
# `DRTASKS_CODEX_BIN` the codex command (default: codex on the PATH, resolved at install time).
# Without a user manager (no systemd --user session, e.g. in a container) the systemctl steps fail
# and say so; `render` still works.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TEMPLATE="$ROOT/systemd/drtasks-bridge.service"
UNIT="drtasks-bridge.service"
UNIT_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
UNIT_PATH="$UNIT_DIR/$UNIT"

die() { echo "error: $*" >&2; exit 1; }

drtasks_bin() {
  local bin="${DRTASKS_BIN:-}"
  if [ -z "$bin" ]; then
    bin="$(command -v drtasks || true)"
  fi
  [ -n "$bin" ] || die "no drtasks command on the PATH: install it first, or set DRTASKS_BIN=/path/to/drtasks"
  case "$bin" in /*) ;; *) bin="$(cd "$(dirname "$bin")" && pwd)/$(basename "$bin")" ;; esac
  [ -x "$bin" ] || die "$bin is not an executable file"
  printf '%s' "$bin"
}

# The codex command the bridge runs: DRTASKS_CODEX_BIN, else `codex` on the PATH, as an absolute path.
# Prints nothing when there is none. A systemd user service has the systemd PATH, not the shell's, so
# an nvm install (~/.nvm/.../bin/codex) is not found there unless the unit names it (T-100).
codex_bin() {
  local bin="${DRTASKS_CODEX_BIN:-}"
  [ -n "$bin" ] || bin="codex"
  case "$bin" in */*) ;; *) bin="$(command -v "$bin" || true)" ;; esac
  case "$bin" in /*) ;; *) return 0 ;; esac
  if [ -x "$bin" ]; then
    printf '%s' "$bin"
  fi
  return 0
}

# The Environment= lines of the unit for the codex command: its path, and its directory first on PATH,
# so that codex (a node script, `#!/usr/bin/env node`) finds node as well. Nothing is written for a
# missing codex (a warning says so) or for a path with a character systemd could misread.
codex_env() {
  local bin="$1" dir
  if [ -z "$bin" ]; then
    echo "warning: codex was not found (set DRTASKS_CODEX_BIN, or put codex on the PATH, and install again): the bridge under systemd cannot run it" >&2
    return 0
  fi
  case "$bin" in
    *[!A-Za-z0-9/._+@:-]*)
      echo "warning: the codex path $bin has a character systemd could misread, so the unit does not set it (use a plain path)" >&2
      return 0 ;;
  esac
  dir="$(dirname "$bin")"
  printf 'Environment=DRTASKS_CODEX_BIN=%s\n' "$bin"
  printf 'Environment=PATH=%s:/usr/local/bin:/usr/bin:/bin\n' "$dir"
}

# The unit text: the template with the drtasks path and the codex lines put in as literals.
render() {
  local bin codex line
  bin="$(drtasks_bin)"
  codex="$(codex_bin)"
  while IFS= read -r line || [ -n "$line" ]; do
    case "$line" in
      *@CODEX_ENV@*) codex_env "$codex" ;;
      *) printf '%s\n' "${line//@DRTASKS_BIN@/"$bin"}" ;;
    esac
  done < "$TEMPLATE"
}

need_user_manager() {
  systemctl --user show-environment >/dev/null 2>&1 \
    || die "no systemd user manager is running for this login: run this from a login session (or enable lingering with loginctl enable-linger \"$USER\")"
}

case "${1:-}" in
  render)
    render
    ;;
  install)
    need_user_manager
    mkdir -p "$UNIT_DIR"
    # the temp file must end in .service: systemd 245 refuses to verify a unit whose name does not (T-98)
    tmp="$(mktemp --suffix=.service "$UNIT_DIR/.$UNIT.XXXXXX")"
    render > "$tmp"
    if command -v systemd-analyze >/dev/null 2>&1; then
      systemd-analyze --user verify "$tmp" || { rm -f "$tmp"; die "the unit file does not verify; nothing was installed"; }
    fi
    mv "$tmp" "$UNIT_PATH"
    echo "wrote $UNIT_PATH"
    systemctl --user daemon-reload
    systemctl --user enable "$UNIT"
    # a running unit keeps the old binary and the old unit: restart it so the new ones run (enable --now would not)
    if systemctl --user is-active --quiet "$UNIT"; then
      systemctl --user restart "$UNIT"
      echo "restarted $UNIT (it was running: it now runs the new binary and unit)"
    else
      systemctl --user start "$UNIT"
      echo "started $UNIT (it starts on login; stop it with: scripts/bridge-service.sh uninstall)"
    fi
    ;;
  uninstall)
    need_user_manager
    systemctl --user disable --now "$UNIT" 2>/dev/null || true
    rm -f "$UNIT_PATH"
    systemctl --user daemon-reload
    echo "stopped, disabled and removed $UNIT_PATH"
    ;;
  status)
    need_user_manager
    systemctl --user status "$UNIT" --no-pager || true
    ;;
  *)
    die "usage: scripts/bridge-service.sh render | install | uninstall | status"
    ;;
esac
