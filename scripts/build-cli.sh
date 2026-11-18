#!/usr/bin/env bash
# Build the drtasks CLI as a static musl binary (the host is Ubuntu 20.04 / glibc 2.31) in Docker
# and install it to ~/.local/bin/drtasks. Then it runs `drtasks setup --apply`, which adds the
# usage-limit hook to your Claude Code settings (a backup is written first; undo it with
# `drtasks setup --remove --apply`). DRTASKS_SKIP_SETUP=1 skips that step. A failure of setup is
# a warning: it never fails the build.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET=x86_64-unknown-linux-musl
mkdir -p "$ROOT/.cargo-home" "$HOME/.local/bin"

# Runs as root in the container (rustup needs to write its toolchain); files it creates in the
# repo are chowned back to the host user afterwards, also when the build fails.
docker run --rm \
  -v "$ROOT":/work \
  -w /work \
  -e CARGO_HOME=/work/.cargo-home \
  -e CARGO_TARGET_DIR=/work/target/musl-build \
  -e HOST_UID="$(id -u)" -e HOST_GID="$(id -g)" \
  rust:1-bookworm bash -c "
    rc=0
    rustup target add $TARGET && cargo build --locked -p drtasks --release --target $TARGET || rc=\$?
    chown -R \"\$HOST_UID:\$HOST_GID\" /work/target /work/.cargo-home 2>/dev/null || true
    exit \$rc
  "

BIN="$ROOT/target/musl-build/$TARGET/release/drtasks"
install -m 755 "$BIN" "$HOME/.local/bin/drtasks"
echo "installed $HOME/.local/bin/drtasks"
case ":$PATH:" in
  *":$HOME/.local/bin:"*) ;;
  *) echo "note: $HOME/.local/bin is not on your PATH" ;;
esac

# Install the usage-limit hook into the user's Claude Code settings (idempotent, with a backup).
if [ "${DRTASKS_SKIP_SETUP:-}" = "1" ]; then
  echo "skipped the Claude hook setup (DRTASKS_SKIP_SETUP=1); install it later with: drtasks setup --apply"
else
  if setup_out="$("$HOME/.local/bin/drtasks" setup --apply 2>&1)"; then
    # what it did, without the next: line
    printf '%s\n' "$setup_out" | grep -v '^next:' | head -n 2
  else
    echo "warning: drtasks setup failed; the usage-limit hook is not installed (the build is fine). Details:" >&2
    printf '%s\n' "$setup_out" | sed 's/^/  /' >&2
    echo "  run it yourself later: drtasks setup --apply" >&2
  fi
fi
