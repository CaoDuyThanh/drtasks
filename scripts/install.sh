#!/usr/bin/env bash
# One command for a release (T-99): runs the release scripts in their order, with the defaults.
#
#   scripts/install.sh             the whole sequence
#   scripts/install.sh --dry-run   print each step with its decision (run or skip, and why); change nothing
#
# The order: init.sh, build-cli.sh (with the Claude setup, not skipped), the database backup (when its
# volume exists; the folder is printed; then the old backup folders are removed, see prune_backups), deploy.sh,
# and bridge-service.sh install. A step with nothing to
# do, or whose tool is missing, is skipped with a line; the bridge service is refreshed on every run (its
# unit is rewritten and a running service is restarted), and is skipped only without a systemd user manager.
# Init, build, backup and deploy stop the sequence when they fail (nothing after them would be safe); the
# bridge service does not: a failure there is said and the rest is reported. Running it again takes the same
# path and changes nothing that is not new.
#
# The decisions are plain functions of facts (see `probe_facts`), so scripts/install-test.sh checks them
# without Docker or systemd. Every probe that can wait has a timeout.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VOLUME="drtasks_drtasks-data"
CONTAINER="drtasks-server-1"
IMAGE="drtasks-server:latest"
BRIDGE_UNIT="drtasks-bridge.service"

# ---- facts: what this machine has (set by probe_facts; the tests set them directly) ----
have_docker=0
volume_exists=0
have_systemd_user=0
have_codex=0

probe_facts() {
  command -v docker >/dev/null 2>&1 && timeout 10 docker info >/dev/null 2>&1 && have_docker=1
  if [ "$have_docker" = 1 ] && timeout 10 docker volume inspect "$VOLUME" >/dev/null 2>&1; then volume_exists=1; fi
  timeout 10 systemctl --user show-environment >/dev/null 2>&1 && have_systemd_user=1
  command -v codex >/dev/null 2>&1 && have_codex=1
}

# ---- the order ----
step_order() {
  printf '%s\n' init build backup deploy bridge
}

# ---- decisions: "run" or "skip: <why>", from the facts only ----
decision() {
  case "$1" in
    init)
      # idempotent: it keeps an existing token and reports what it did
      echo run ;;
    build)
      if [ "$have_docker" = 1 ]; then echo run; else echo "skip: docker is not available, so the CLI cannot be built here"; fi ;;
    backup)
      if [ "$have_docker" != 1 ]; then echo "skip: docker is not available, so the database cannot be copied"
      elif [ "$volume_exists" != 1 ]; then echo "skip: there is no database volume yet, so there is nothing to back up"
      else echo run; fi ;;
    deploy)
      if [ "$have_docker" = 1 ]; then echo run; else echo "skip: docker is not available, so the server cannot be deployed here"; fi ;;
    bridge)
      # refreshed on every run: a running service must pick up the new binary and unit
      if [ "$have_systemd_user" != 1 ]; then echo "skip: there is no systemd user manager for this login, so the bridge service cannot be installed"
      else echo run; fi ;;
    *) echo "skip: unknown step $1" ;;
  esac
}

# ---- the plan: one line per step with its decision; the same facts give the same plan on every run ----
plan() {
  local step
  while read -r step; do
    printf '%s: %s\n' "$step" "$(decision "$step")"
  done < <(step_order)
}

# ---- the summary: what was done, skipped and failed ----
DONE=()
SKIPPED=()
FAILED=()
BACKUP_DIR=""

record() { # record <list> <step> <text>
  case "$1" in
    done) DONE+=("$2: $3") ;;
    skipped) SKIPPED+=("$2: $3") ;;
    failed) FAILED+=("$2: $3") ;;
  esac
}

print_summary() {
  echo
  echo "summary"
  printf '  done (%d)\n' "${#DONE[@]}"
  for l in ${DONE[@]+"${DONE[@]}"}; do echo "    $l"; done
  printf '  skipped (%d)\n' "${#SKIPPED[@]}"
  for l in ${SKIPPED[@]+"${SKIPPED[@]}"}; do echo "    $l"; done
  printf '  failed (%d)\n' "${#FAILED[@]}"
  for l in ${FAILED[@]+"${FAILED[@]}"}; do echo "    $l"; done
  if [ -n "$BACKUP_DIR" ]; then echo "database backup: $BACKUP_DIR"; fi
}

# ---- the steps ----
# A new folder for each run: <base>/<stamp>, or <base>/<stamp>-2, -3, ... when that one exists. An existing
# folder is never reused, because it may hold the copy taken before a migration.
backup_dir_for() { # backup_dir_for <base> <stamp>
  local candidate="$1/$2" n=2
  while [ -e "$candidate" ]; do
    candidate="$1/$2-$n"
    n=$((n + 1))
  done
  printf '%s' "$candidate"
}

backup_database() {
  local dest
  dest="$(backup_dir_for "$BACKUP_BASE" "$(date +%F-%H%M%S)")"
  mkdir -p "$(dirname "$dest")" && mkdir "$dest" || return 1
  if timeout 20 docker inspect "$CONTAINER" >/dev/null 2>&1; then
    # the README's way: the three files of the WAL database, copied with docker cp (the server may run)
    timeout 300 docker cp "$CONTAINER:/data/drtasks.db" "$dest/" || return 1
    timeout 300 docker cp "$CONTAINER:/data/drtasks.db-wal" "$dest/" 2>/dev/null || true
    timeout 300 docker cp "$CONTAINER:/data/drtasks.db-shm" "$dest/" 2>/dev/null || true
  else
    # no container: the same files are read from the volume, with the server image
    timeout 600 docker run --rm -v "$VOLUME:/data:ro" -v "$dest:/backup" --entrypoint sh "$IMAGE" \
      -c 'cp /data/drtasks.db /backup/ && { cp /data/drtasks.db-wal /backup/ 2>/dev/null || true; cp /data/drtasks.db-shm /backup/ 2>/dev/null || true; }' || return 1
  fi
  BACKUP_DIR="$dest"
}

# ---- backup retention (T-105) ----
# The folders install.sh makes: <stamp> or <stamp>-<n>, with <stamp> = %F-%H%M%S (see backup_dir_for). Only
# those are ever removed. Another name (a manual or pre-migration copy), a file and a symlink are left alone.
BACKUP_BASE="$HOME/drtasks-backups"
BACKUP_NAME_RE='^[0-9]{4}-[0-9]{2}-[0-9]{2}-[0-9]{6}(-[0-9]+)?$'

# The time a backup folder was made, as epoch seconds, from its name; nothing when the name is not one of ours.
backup_stamp_epoch() { # backup_stamp_epoch <name>
  local n="$1"
  [[ $n =~ $BACKUP_NAME_RE ]] || return 0
  date -d "${n:0:10} ${n:11:2}:${n:13:2}:${n:15:2}" +%s 2>/dev/null || true
}

# The decision, as a plain function: retention_plan <now> <keep_days> <keep_min> <just_made>. Stdin has one
# "<kind>\t<name>" line per entry of the backup folder (kind as find prints it: d folder, f file, l symlink).
# It prints "remove <name>" for each backup folder to remove: never one of the newest <keep_min> backup folders,
# never <just_made>, and only one older than <keep_days> days (by the time in its name). Files, symlinks and
# names that are not ours are not counted and never removed.
retention_plan() {
  local now="$1" keep_days="$2" keep_min="$3" just="$4" kind name stamp n=0 cutoff
  cutoff=$((now - keep_days * 86400))
  while IFS=$'\t' read -r kind name; do
    [ "$kind" = d ] || continue
    stamp="$(backup_stamp_epoch "$name")"
    [ -n "$stamp" ] || continue
    # the sort key: the stamp, then the -n suffix as a number (so -10 comes after -2), the newest first
    local suffix=1
    [ "${name:17:1}" = - ] && suffix="${name:18}"
    printf '%s %08d %s %s\n' "${name:0:17}" "$suffix" "$stamp" "$name"
  done | sort -r | while read -r _ _ stamp name; do
    n=$((n + 1))
    if [ "$n" -le "$keep_min" ]; then continue; fi
    if [ "$name" = "$just" ]; then continue; fi
    if [ "$stamp" -lt "$cutoff" ]; then echo "remove $name"; fi
  done
}

# The size of a folder in megabytes, to one decimal.
megabytes() { awk -v k="$1" 'BEGIN { printf "%.1f MB", k / 1024 }'; }

# Removes the backup folders that retention_plan picks from <base>, and says what it removed and the space
# it freed. <just_made> is the folder this run made (never removed). With "dry" as the third argument it only
# says what it would remove. DRTASKS_BACKUP_KEEP_DAYS (default 30) and DRTASKS_BACKUP_KEEP_MIN (default 5)
# must be whole numbers of 1 or more; a value that is not removes nothing.
prune_backups() {
  local base="$1" just="$2" mode="${3:-run}"
  local days="${DRTASKS_BACKUP_KEEP_DAYS:-30}" min="${DRTASKS_BACKUP_KEEP_MIN:-5}"
  local now plan verb name path kb total_kb=0 count=0
  case "$days" in ''|*[!0-9]*|0) echo "warning: DRTASKS_BACKUP_KEEP_DAYS must be a whole number of days, 1 or more: no old backup is removed" >&2; return 1 ;; esac
  case "$min" in ''|*[!0-9]*|0) echo "warning: DRTASKS_BACKUP_KEEP_MIN must be a whole number, 1 or more: no old backup is removed" >&2; return 1 ;; esac
  if [ -z "$base" ] || [ "$base" = / ] || [ ! -d "$base" ]; then return 0; fi
  now="$(date +%s)"
  plan="$(find "$base" -mindepth 1 -maxdepth 1 -printf '%y\t%f\n' | retention_plan "$now" "$days" "$min" "$just")"
  while read -r verb name; do
    # an empty plan is one empty line: it must never reach rm
    [ "$verb" = remove ] && [ -n "$name" ] || continue
    [[ $name =~ $BACKUP_NAME_RE ]] || continue
    path="$base/$name"
    if [ ! -d "$path" ] || [ -L "$path" ]; then
      echo "skipped $name: it is no longer a folder"
      continue
    fi
    kb="$(du -sk -- "$path" 2>/dev/null | cut -f1)"
    kb="${kb:-0}"
    if [ "$mode" = dry ]; then
      echo "would remove $name ($(megabytes "$kb"))"
    else
      if ! rm -rf -- "$path"; then
        echo "error: could not remove $path" >&2
        return 1
      fi
      echo "removed $name ($(megabytes "$kb"))"
    fi
    total_kb=$((total_kb + kb))
    count=$((count + 1))
  done <<< "$plan"
  if [ "$mode" = dry ]; then
    echo "dry run: $count old backup folder(s) would be removed, $(megabytes "$total_kb") freed"
  elif [ "$count" -eq 0 ]; then
    echo "no old backup to remove (the newest $min and every backup newer than $days days stay)"
  else
    echo "removed $count old backup folder(s), freed $(megabytes "$total_kb")"
  fi
  return 0
}

run_step() { # run_step <step> <command...>
  local step="$1"; shift
  local why
  why="$(decision "$step")"
  case "$why" in
    run) ;;
    skip:*)
      echo "skipped $step: ${why#skip: }"
      record skipped "$step" "${why#skip: }"
      return 0 ;;
  esac
  echo "== $step"
  if "$@"; then
    record done "$step" "completed"
    return 0
  fi
  record failed "$step" "failed"
  return 1
}

step_init() { (cd "$ROOT" && scripts/init.sh); }
step_build() { (cd "$ROOT" && env -u DRTASKS_SKIP_SETUP scripts/build-cli.sh); }
step_backup() {
  if backup_database; then
    echo "database backup written to $BACKUP_DIR"
    # the last step of the backup (T-105): old folders go, and a failure here does not undo the new backup
    prune_backups "$(dirname "$BACKUP_DIR")" "$(basename "$BACKUP_DIR")" || echo "warning: the old backups were not all removed; the new backup is fine" >&2
    return 0
  fi
  echo "error: the database backup failed; the server is not deployed without it" >&2
  return 1
}
step_deploy() { (cd "$ROOT" && scripts/deploy.sh); }
step_bridge() {
  local bin="${DRTASKS_BIN:-$HOME/.local/bin/drtasks}"
  (cd "$ROOT" && DRTASKS_BIN="$bin" scripts/bridge-service.sh install)
}

main() {
  local dry=0
  case "${1:-}" in
    --dry-run) dry=1 ;;
    "") ;;
    *) echo "usage: scripts/install.sh [--dry-run]" >&2; exit 2 ;;
  esac
  probe_facts
  if [ "$dry" = 1 ]; then
    echo "dry run: nothing is changed"
    plan
    prune_backups "$BACKUP_BASE" "" dry || true
    exit 0
  fi

  local failed_critical=0
  run_step init step_init || failed_critical=1
  if [ "$failed_critical" = 0 ]; then run_step build step_build || failed_critical=1; fi
  if [ "$failed_critical" = 0 ]; then run_step backup step_backup || failed_critical=1; fi
  if [ "$failed_critical" = 0 ]; then run_step deploy step_deploy || failed_critical=1; fi
  if [ "$failed_critical" = 0 ]; then
    run_step bridge step_bridge || true
  elif [ "$(decision bridge)" = run ]; then
    record skipped bridge "not run: an earlier step failed"
  fi
  print_summary
  [ "${#FAILED[@]}" -eq 0 ]
}

# Run main only when executed, not when sourced by the tests.
if [ "${BASH_SOURCE[0]}" = "$0" ]; then
  main "$@"
fi
