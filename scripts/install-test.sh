#!/usr/bin/env bash
# Tests of scripts/install.sh (T-99): the order, the skip rules, the summary, and that a skipped step is
# never run. The decisions are plain functions of the facts, so these tests set the facts and need no Docker,
# no systemd and no network. Run it under a deadline: scripts/install-test.sh (the whole run is quick).
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=install.sh
. "$ROOT/scripts/install.sh"

failures=0
checks=0
check() { # check <description> <command...>
  checks=$((checks + 1))
  if "$@"; then
    return 0
  fi
  failures=$((failures + 1))
  echo "FAILED: $1"
}
expect_eq() { # expect_eq <description> <expected> <actual>
  checks=$((checks + 1))
  if [ "$2" = "$3" ]; then
    return 0
  fi
  failures=$((failures + 1))
  echo "FAILED: $1: expected [$2] got [$3]"
}
expect_contains() { # expect_contains <description> <text> <needle>
  checks=$((checks + 1))
  case "$2" in
    *"$3"*) return 0 ;;
  esac
  failures=$((failures + 1))
  echo "FAILED: $1: [$2] does not contain [$3]"
}

set_facts() { # set_facts <docker> <volume> <systemd> <codex>
  have_docker=$1; volume_exists=$2; have_systemd_user=$3; have_codex=$4
}

# ---- the order ----
expect_eq "the order is init, build, backup, deploy, bridge" "init build backup deploy bridge" "$(step_order | tr '\n' ' ' | sed 's/ $//')"

# ---- a machine with everything: every step runs ----
set_facts 1 1 1 1
expect_eq "everything present: init runs" "run" "$(decision init)"
expect_eq "everything present: build runs" "run" "$(decision build)"
expect_eq "everything present: backup runs" "run" "$(decision backup)"
expect_eq "everything present: deploy runs" "run" "$(decision deploy)"
expect_eq "everything present: bridge runs" "run" "$(decision bridge)"

# ---- no docker: the docker steps are skipped with the reason, init still runs ----
set_facts 0 0 1 1
expect_eq "no docker: init still runs (it is idempotent)" "run" "$(decision init)"
expect_contains "no docker: build is skipped and says why" "$(decision build)" "docker is not available"
expect_contains "no docker: backup is skipped and says why" "$(decision backup)" "docker is not available"
expect_contains "no docker: deploy is skipped and says why" "$(decision deploy)" "docker is not available"
expect_eq "no docker: the bridge still runs" "run" "$(decision bridge)"

# ---- docker, but no database volume yet: nothing to back up, deploy still runs ----
set_facts 1 0 1 1
expect_contains "no volume: backup is skipped and says there is nothing to back up" "$(decision backup)" "no database volume"
expect_eq "no volume: deploy runs" "run" "$(decision deploy)"

# ---- the bridge: refreshed on every run with a systemd user manager; skipped only without one ----
set_facts 1 1 0 1
expect_contains "no systemd user manager: the bridge is skipped and says why" "$(decision bridge)" "systemd user manager"
set_facts 1 1 1 0
expect_eq "no codex: the bridge is still refreshed (its agents show unreachable)" "run" "$(decision bridge)"
set_facts 1 1 1 1
expect_eq "an installed bridge is refreshed on every run, not skipped" "run" "$(decision bridge)"

# ---- the backup folder: a new one for each run, never an existing one ----
tmp_base="$(mktemp -d)"
first="$(backup_dir_for "$tmp_base" "2026-11-20-101010")"
mkdir "$first"
second="$(backup_dir_for "$tmp_base" "2026-11-20-101010")"
expect_eq "the first run gets the stamped folder" "$tmp_base/2026-11-20-101010" "$first"
expect_eq "a second run in the same second gets a different folder" "$tmp_base/2026-11-20-101010-2" "$second"
mkdir "$second"
third="$(backup_dir_for "$tmp_base" "2026-11-20-101010")"
expect_eq "a third run gets another folder, and the first is never reused" "$tmp_base/2026-11-20-101010-3" "$third"
check test -d "$first"
rm -rf "$tmp_base"

# ---- a second run takes the same path: the same facts give the same plan, and nothing is asked ----
set_facts 1 1 1 1
first_plan="$(plan)"
second_plan="$(plan)"
expect_eq "a second run with the same facts takes the same path" "$first_plan" "$second_plan"
expect_eq "the plan has one line per step" "5" "$(printf '%s\n' "$first_plan" | wc -l | tr -d ' ')"
set_facts 1 1 1 1
expect_contains "an installed bridge is refreshed on the second run" "$(plan)" "bridge: run"
check bash -c "! grep -q 'read -p' '$ROOT/scripts/install.sh'"
# the backup before the deploy is never skipped while docker and the volume are there, whatever else is missing
set_facts 1 1 0 0
expect_eq "the backup is taken even when the bridge and codex are missing" "run" "$(decision backup)"

# ---- the bridge service with a fake systemctl: the first run starts it, a second run restarts it ----
fake_dir="$(mktemp -d)"
mkdir -p "$fake_dir/bin" "$fake_dir/config" "$fake_dir/state"
cat > "$fake_dir/bin/systemctl" <<'FAKE'
#!/usr/bin/env bash
echo "$*" >> "$FAKE_LOG"
case "$*" in
  "--user is-active --quiet drtasks-bridge.service") [ -e "$FAKE_STATE/active" ] ;;
  "--user start drtasks-bridge.service" | "--user restart drtasks-bridge.service") : > "$FAKE_STATE/active" ;;
  *) exit 0 ;;
esac
FAKE
printf '#!/usr/bin/env bash\nexit 0\n' > "$fake_dir/bin/systemd-analyze"
printf '#!/usr/bin/env bash\nexit 0\n' > "$fake_dir/bin/drtasks"
chmod +x "$fake_dir/bin/systemctl" "$fake_dir/bin/systemd-analyze" "$fake_dir/bin/drtasks"
run_bridge() {
  env PATH="$fake_dir/bin:/usr/bin:/bin" XDG_CONFIG_HOME="$fake_dir/config" DRTASKS_BIN="$fake_dir/bin/drtasks" \
    FAKE_LOG="$fake_dir/log" FAKE_STATE="$fake_dir/state" timeout 30 "$ROOT/scripts/bridge-service.sh" install 2>&1
}
out1="$(run_bridge)"; rc1=$?
expect_eq "the first bridge install succeeds" "0" "$rc1"
expect_contains "the first run starts the service" "$out1" "started drtasks-bridge.service"
check test -f "$fake_dir/config/systemd/user/drtasks-bridge.service"
out2="$(run_bridge)"; rc2=$?
expect_eq "the second bridge install succeeds" "0" "$rc2"
expect_contains "the second run restarts the running service" "$out2" "restarted drtasks-bridge.service"
check grep -q -- "--user restart drtasks-bridge.service" "$fake_dir/log"
rm -rf "$fake_dir"

# ---- a skipped step is never run; a run step is ----
ran=""
fake_build() { ran="build"; return 0; }
set_facts 0 0 1 1
DONE=(); SKIPPED=(); FAILED=()
run_step build fake_build >/dev/null
expect_eq "a skipped step does not run its command" "" "$ran"
expect_eq "a skipped step is recorded as skipped" "1" "${#SKIPPED[@]}"
set_facts 1 1 1 1
run_step build fake_build >/dev/null
expect_eq "a run step runs its command" "build" "$ran"
expect_eq "a run step that succeeds is recorded as done" "1" "${#DONE[@]}"

# ---- a failing step is recorded as failed, and main reports it ----
fake_fail() { return 1; }
DONE=(); SKIPPED=(); FAILED=()
run_step deploy fake_fail >/dev/null
expect_eq "a failing step is recorded as failed" "1" "${#FAILED[@]}"
expect_contains "the failed step is named in the summary" "$(print_summary)" "deploy: failed"

# ---- the summary lists what was done, skipped and failed ----
DONE=("init: completed"); SKIPPED=("bridge: no codex"); FAILED=()
out="$(print_summary)"
expect_contains "the summary counts done" "$out" "done (1)"
expect_contains "the summary lists the skipped step" "$out" "bridge: no codex"
expect_contains "the summary counts failed" "$out" "failed (0)"

# ---- backup retention (T-105): the decision is a plain function of the names and the time ----
export TZ=UTC
NOW="$(date -d "2026-12-01 12:00:00" +%s)"
plan_of() { # plan_of <keep_days> <keep_min> <just_made> <"kind name" entries...>
  local days="$1" min="$2" just="$3"; shift 3
  printf '%s\n' "$@" | tr ' ' '\t' | retention_plan "$NOW" "$days" "$min" "$just" | sort | paste -sd' ' -
}
expect_eq "all backups new: nothing is removed" "" "$(plan_of 30 5 "" "d 2026-11-30-100000" "d 2026-11-25-100000" "d 2026-11-20-100000")"
expect_eq "no backups at all: nothing is removed" "" "$(printf '' | retention_plan "$NOW" 30 5 "")"
expect_eq "some old above the minimum: the older ones go, the newest 3 stay" \
  "remove 2026-08-10-100000 remove 2026-09-10-100000 remove 2026-10-10-100000" \
  "$(plan_of 30 3 "" "d 2026-11-30-100000" "d 2026-11-25-100000" "d 2026-10-20-100000" "d 2026-10-10-100000" "d 2026-09-10-100000" "d 2026-08-10-100000")"
expect_eq "fewer than the minimum: old backups are kept" "" "$(plan_of 30 5 "" "d 2026-10-20-100000" "d 2026-10-10-100000" "d 2026-09-10-100000")"
expect_eq "the folder just made is never removed, even when old" \
  "remove 2026-08-10-100000" \
  "$(plan_of 30 1 "2026-09-10-100000" "d 2026-11-30-100000" "d 2026-09-10-100000" "d 2026-08-10-100000")"
expect_eq "unknown names are neither counted nor removed (the minimum counts ours only)" "" \
  "$(plan_of 30 2 "" "d 2026-11-30-100000" "d manual-pre-migration" "d 2026-10-10-100000")"
expect_eq "with a minimum of 1, an old backup goes and the unknown name stays" "remove 2026-10-10-100000" \
  "$(plan_of 30 1 "" "d 2026-11-30-100000" "d manual-pre-migration" "d 2026-10-10-100000")"
expect_eq "files and symlinks are never removed, and do not count" "" \
  "$(plan_of 30 1 "" "d 2026-11-30-100000" "f 2026-08-10-100000" "l 2026-08-10-100000-2")"
expect_eq "a file or symlink does not stand in for a folder in the minimum" "remove 2026-10-10-100000" \
  "$(plan_of 30 1 "" "d 2026-11-30-100000" "d 2026-10-10-100000" "f 2026-08-10-100000")"
expect_eq "a -n suffix sorts after its folder, and -10 after -2: the newest of a stamp is kept" \
  "remove 2026-10-10-100000 remove 2026-10-10-100000-2" \
  "$(plan_of 30 1 "" "d 2026-10-10-100000" "d 2026-10-10-100000-2" "d 2026-10-10-100000-10")"
expect_eq "exactly keep_days old is kept; one second older goes" "remove 2026-10-31-115959" \
  "$(plan_of 30 1 "" "d 2026-11-30-100000" "d 2026-11-01-120000" "d 2026-10-31-115959")"

# ---- prune_backups on a temporary base (real dates): removes the old folders, keeps the rest ----
retention_base="$(mktemp -d)"
retention_target="$(mktemp -d)"
echo keep > "$retention_target/marker"
new_name="$(date +%F-%H%M%S)"
old_name="$(date -d '-40 days' +%F-%H%M%S)"
older_name="$(date -d '-41 days' +%F-%H%M%S)-2"
mkdir -p "$retention_base/$new_name" "$retention_base/$old_name" "$retention_base/$older_name" "$retention_base/manual-pre-migration"
echo copy > "$retention_base/$old_name/drtasks.db"
echo file > "$retention_base/2026-01-01-000000"
ln -s "$retention_target" "$retention_base/2026-01-01-000000-3"
dry_out="$(DRTASKS_BACKUP_KEEP_DAYS=30 DRTASKS_BACKUP_KEEP_MIN=1 prune_backups "$retention_base" "" dry)"
expect_contains "a dry run says what it would remove" "$dry_out" "would remove $old_name"
expect_contains "a dry run gives the count" "$dry_out" "dry run: 2 old backup folder(s) would be removed"
check test -d "$retention_base/$old_name"
out="$(DRTASKS_BACKUP_KEEP_DAYS=30 DRTASKS_BACKUP_KEEP_MIN=1 prune_backups "$retention_base" "$new_name")"
expect_contains "the run says what it removed and the space it freed" "$out" "removed 2 old backup folder(s), freed"
check test ! -e "$retention_base/$old_name"
check test ! -e "$retention_base/$older_name"
check test -d "$retention_base/$new_name"
check test -d "$retention_base/manual-pre-migration"
check test -f "$retention_base/2026-01-01-000000"
check test -L "$retention_base/2026-01-01-000000-3"
check test -f "$retention_target/marker"
out="$(DRTASKS_BACKUP_KEEP_DAYS=30 DRTASKS_BACKUP_KEEP_MIN=1 prune_backups "$retention_base" "$new_name")"
expect_contains "a second run with nothing old changes nothing and says so" "$out" "no old backup to remove"
mkdir -p "$retention_base/$old_name"
out="$(DRTASKS_BACKUP_KEEP_DAYS=30 DRTASKS_BACKUP_KEEP_MIN=0 prune_backups "$retention_base" "$new_name" 2>&1)"; rc=$?
expect_eq "a minimum of 0 is refused" "1" "$rc"
check test -d "$retention_base/$old_name"

# a successful backup prunes (the last step of the backup); a failed one removes nothing
out="$( (backup_database() { BACKUP_DIR="$retention_base/$new_name"; return 0; }; DRTASKS_BACKUP_KEEP_DAYS=30 DRTASKS_BACKUP_KEEP_MIN=1 step_backup) 2>&1)"
expect_contains "a successful backup says where it is and prunes" "$out" "database backup written to"
check test ! -e "$retention_base/$old_name"
mkdir -p "$retention_base/$old_name"
(backup_database() { return 1; }; DRTASKS_BACKUP_KEEP_DAYS=30 DRTASKS_BACKUP_KEEP_MIN=1 step_backup) >/dev/null 2>&1
check test -d "$retention_base/$old_name"
rm -rf "$retention_base" "$retention_target"

echo "install-test: $((checks - failures)) of $checks checks passed"
[ "$failures" -eq 0 ]
