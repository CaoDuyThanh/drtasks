#!/usr/bin/env bash
# Checks that README.md has not drifted from the code. Pure text checks, no Docker, no network:
#   1. the configuration table lists exactly the DRTASKS_* variables that the server, the CLI,
#      the scripts, docker-compose.yml and the Dockerfile read or set (each row has a default and
#      a meaning);
#   2. every scripts/*.sh is described in the README and every script the README names exists;
#   3. every `drtasks <command>` in the README is a command the CLI has;
#   4. the sections the README must have are there.
# Run it by hand (scripts/check-readme.sh); scripts/e2e.sh runs it first.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

python3 -I - <<'PY'
import glob, os, re, sys

problems = []
readme = open("README.md", encoding="utf-8").read()

# ---- 1. configuration table vs the variables in the code ----
sources = (
    glob.glob("server/src/**/*.rs", recursive=True)
    + glob.glob("cli/src/**/*.rs", recursive=True)
    + [p for p in glob.glob("scripts/*.sh") if os.path.basename(p) != "check-readme.sh"]
    + ["docker-compose.yml", "Dockerfile"]
)
in_code = set()
for path in sources:
    in_code |= set(re.findall(r"DRTASKS_[A-Z0-9]+(?:_[A-Z0-9]+)*", open(path, encoding="utf-8").read()))

m = re.search(r"^## Configuration\s*$(.*?)(?=^## |\Z)", readme, re.M | re.S)
if not m:
    problems.append("README.md has no '## Configuration' section")
    in_table = set()
else:
    in_table = set()
    for line in m.group(1).splitlines():
        cells = [c.strip() for c in line.strip().strip("|").split("|")]
        if not line.startswith("|") or not cells or not re.fullmatch(r"`DRTASKS_[A-Z0-9_]+`", cells[0]):
            continue
        name = cells[0].strip("`")
        in_table.add(name)
        if len(cells) < 4 or not cells[2] or not cells[3]:
            problems.append(f"configuration row {name} needs the columns: variable | used by | default | meaning")
for name in sorted(in_code - in_table):
    problems.append(f"{name} is read or set in the code but is not in the README configuration table")
for name in sorted(in_table - in_code):
    problems.append(f"{name} is in the README configuration table but nothing in the code uses it")

# ---- 2. scripts ----
on_disk = {os.path.basename(p) for p in glob.glob("scripts/*.sh")}
named = set(re.findall(r"scripts/([A-Za-z0-9_.-]+\.sh)", readme))
for s in sorted(on_disk - named):
    problems.append(f"scripts/{s} exists but the README does not describe it")
for s in sorted(named - on_disk):
    problems.append(f"the README names scripts/{s}, which does not exist")

# ---- 3. drtasks commands ----
cli = open("cli/src/main.rs", encoding="utf-8").read()
enum = re.search(r"enum Cmd \{(.*?)\n\}\n", cli, re.S).group(1)
variants = re.findall(r"^    ([A-Z][A-Za-z]*)\b", enum, re.M)
commands = {re.sub(r"(?<!^)([A-Z])", r"-\1", v).lower() for v in variants}
used = set(re.findall(r"`?drtasks ([a-z][a-z-]*)", readme))
# words that follow "drtasks" in prose ("drtasks as a global MCP tool"), not commands
ignore = {"server", "command", "cli", "is", "has", "as", "tools", "tool", "commands", "task", "session"}
for c in sorted(used - commands - ignore):
    problems.append(f"the README runs `drtasks {c}`, which is not a CLI command")
for c in ("register", "wait", "hold", "start", "progress", "complete", "release", "create", "approve", "reject",
          "review-start", "release-review", "list", "show", "sessions", "tag", "tags", "depend", "assign", "rename", "mcp"):
    if c not in commands:
        problems.append(f"internal: expected CLI command {c} not found in cli/src/main.rs")
    elif c not in used:
        problems.append(f"the README never shows `drtasks {c}`")

# ---- 4. required sections ----
for heading in ("What drtasks is", "Setup", "Backup and restore", "Daily use", "The web UI", "MCP",
                "Configuration", "Troubleshooting", "Security", "Not built yet"):
    if not re.search(r"^#{2,3} .*" + re.escape(heading), readme, re.M | re.I):
        problems.append(f"the README has no section about: {heading}")
if re.search(r"known gaps", readme, re.I):
    problems.append("the obsolete 'Known gaps' list is still in the README")

if problems:
    print("README check FAILED:")
    for p in problems:
        print(" -", p)
    sys.exit(1)
print(f"README check ok: {len(in_table)} variables, {len(on_disk)} scripts, {len(used & commands)} commands")
PY
