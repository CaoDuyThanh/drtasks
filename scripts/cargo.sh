#!/usr/bin/env bash
# Run cargo inside the rust:1-bookworm image with the repo mounted at /work.
# --init: docker runs a small init as PID 1 that forwards signals to cargo. Without it cargo is
# PID 1, ignores SIGTERM, and `timeout N scripts/cargo.sh ...` cannot stop a hung run. To stop a
# stuck run by hand: docker ps, then docker kill <that container> (never pkill -f on a command line).
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
mkdir -p "$ROOT/.cargo-home"
DOCKER_ARGS=(--rm --init \
  --user "$(id -u):$(id -g)" \
  -v "$ROOT":/work \
  -w /work \
  -e CARGO_HOME=/work/.cargo-home)
if [[ "${1:-}" == "test" ]]; then
  DOCKER_ARGS+=(-e CARGO_INCREMENTAL=0)
fi
exec docker run "${DOCKER_ARGS[@]}" rust:1-bookworm cargo "$@"
