#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

cargo build --features qa --bin algorave

OMUI_MANIFEST="$(cargo metadata --format-version 1 | python3 -c '
import json, sys
meta = json.load(sys.stdin)
for pkg in meta["packages"]:
    if pkg["name"] == "omui":
        print(pkg["manifest_path"])
        break
')"
OMUI_QA_SH="${OMUI_MANIFEST%/*}/dev/qa.sh"

PORT_FILE="$(mktemp)"
python3 "$ROOT/dev/fake-llm.py" 0 >"$PORT_FILE" &
FAKE_PID=$!
cleanup() {
  kill "$FAKE_PID" 2>/dev/null || true
  wait "$FAKE_PID" 2>/dev/null || true
  rm -f "$PORT_FILE"
}
trap cleanup EXIT

for _ in $(seq 1 50); do
  if [[ -s "$PORT_FILE" ]]; then
    break
  fi
  sleep 0.05
done
PORT="$(cat "$PORT_FILE")"
export ALGORAVE_LLM_URL="http://127.0.0.1:${PORT}/v1"
export ALGORAVE_OFFLINE_SAMPLES=1
export WEBKIT_DISABLE_DMABUF_RENDERER=1

SHOT_DIR="${ALGORAVE_QA_SHOT_DIR:-}"
if [[ -n "$SHOT_DIR" ]]; then
  mkdir -p "$SHOT_DIR"
  cd "$SHOT_DIR"
fi

for script in "$ROOT"/dev/qa/*.jsonl; do
  echo "==> QA: $(basename "$script")"
  "$OMUI_QA_SH" "$ROOT/target/debug/algorave" "$script"
done
