#!/usr/bin/env bash
# Run npm inside the node:20 image with the repo mounted at /work, in the ui/ folder.
# Same idea as scripts/cargo.sh: host uid, the npm cache lives in a git-ignored folder
# (.npm-home/) and nothing is installed on the host.
#   scripts/npm.sh install          scripts/npm.sh run build          scripts/npm.sh test
#   scripts/npm.sh exec -- vite     (any other npm command works too)
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
mkdir -p "$ROOT/.npm-home" "$ROOT/ui"
exec docker run --rm --init \
  --user "$(id -u):$(id -g)" \
  -v "$ROOT":/work \
  -w /work/ui \
  -e TZ \
  -e HOME=/work/.npm-home \
  -e npm_config_cache=/work/.npm-home/cache \
  -e npm_config_update_notifier=false \
  -e CI=true \
  node:20 npm "$@"
