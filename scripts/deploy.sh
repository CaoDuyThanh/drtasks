#!/usr/bin/env bash
# Build and (re)start the server container, then wait until /health answers.
# A redeploy drops open `drtasks wait` connections; the CLI prints a retry line and the agent re-runs it.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

docker compose up -d --build

for _ in $(seq 1 60); do
  if curl -fsS "http://127.0.0.1:8787/health" >/dev/null 2>&1; then
    echo "server is up: http://127.0.0.1:8787/health answers ok"
    exit 0
  fi
  sleep 1
done

echo "error: the server did not answer /health within 60 s; last log lines:" >&2
docker compose logs --tail 50 server >&2 || true
exit 1
