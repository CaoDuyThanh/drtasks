#!/usr/bin/env bash
# Take a headless screenshot of a page with Playwright (Chromium) in Docker.
#   [WIDTH=1000] [HEIGHT=640] [SCHEME=light|dark] [FULL=1] scripts/screenshot.sh <url> <out.png> [wait-for-text]
# WIDTH/HEIGHT set the viewport, SCHEME the prefers-color-scheme, FULL=1 captures the whole page.
# The container shares the host network, so 127.0.0.1:<port> is the server you started. The output
# path must be inside the repo. Example (used for ui/screenshots/platform.png):
#   scripts/screenshot.sh http://127.0.0.1:8790/ ui/screenshots/platform.png "points done"
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
STATE_TMP="$(mktemp -d)"
trap 'rm -rf "$STATE_TMP"' EXIT
export DRTASKS_BRIDGE_STATE="$STATE_TMP/bridge.json"
unset CODEX_THREAD_ID
URL="${1:?usage: scripts/screenshot.sh <url> <out.png> [wait-for-text]}"
OUT="${2:?usage: scripts/screenshot.sh <url> <out.png> [wait-for-text]}"
WAIT_TEXT="${3:-}"
case "$OUT" in /*) OUT="${OUT#"$ROOT"/}" ;; esac
mkdir -p "$ROOT/$(dirname "$OUT")"
PW_VERSION=1.48.0
docker run --rm --network host --ipc=host \
  --user "$(id -u):$(id -g)" \
  -v "$ROOT":/work -w /tmp \
  -e HOME=/tmp -e URL="$URL" -e OUT="/work/$OUT" -e WAIT_TEXT="$WAIT_TEXT" \
  -e DRTASKS_BRIDGE_STATE=/tmp/drtasks-bridge.json \
  -e WIDTH="${WIDTH:-1000}" -e HEIGHT="${HEIGHT:-640}" -e SCHEME="${SCHEME:-light}" -e FULL="${FULL:-}" \
  "mcr.microsoft.com/playwright:v$PW_VERSION-jammy" bash -c '
    set -e
    npm init -y >/dev/null && npm install --silent playwright-core@'"$PW_VERSION"'
    cat > shot.mjs <<JS
import { chromium } from "playwright-core";
const browser = await chromium.launch();
const page = await browser.newPage({
  viewport: { width: Number(process.env.WIDTH), height: Number(process.env.HEIGHT) },
  colorScheme: process.env.SCHEME,
  deviceScaleFactor: 1,
});
await page.goto(process.env.URL, { waitUntil: "load" });
if (process.env.WAIT_TEXT) await page.getByText(process.env.WAIT_TEXT).first().waitFor({ timeout: 10000 });
await page.getByRole("status").getByText("Live").waitFor({ timeout: 10000 });
await page.screenshot({ path: process.env.OUT, fullPage: !!process.env.FULL });
await browser.close();
JS
    node shot.mjs
  '
echo "saved $OUT"
