#!/usr/bin/env bash
# Run cargo inside the rust:1-bookworm image with the repo mounted at /work.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
mkdir -p "$ROOT/.cargo-home"
exec docker run --rm \
  --user "$(id -u):$(id -g)" \
  -v "$ROOT":/work \
  -w /work \
  -e CARGO_HOME=/work/.cargo-home \
  rust:1-bookworm cargo "$@"
