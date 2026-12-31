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

TMP_QA="$(mktemp -d)"
PORT_FILE="$TMP_QA/port"
python3 "$ROOT/dev/fake-llm.py" 0 >"$PORT_FILE" &
FAKE_PID=$!
BW_PID=""
APP_PID=""
cleanup() {
  kill "$APP_PID" 2>/dev/null || true
  kill "$BW_PID" 2>/dev/null || true
  kill "$FAKE_PID" 2>/dev/null || true
  wait "$APP_PID" 2>/dev/null || true
  wait "$BW_PID" 2>/dev/null || true
  wait "$FAKE_PID" 2>/dev/null || true
  rm -rf "$TMP_QA"
}
trap cleanup EXIT

for _ in $(seq 1 50); do
  if [[ -s "$PORT_FILE" ]]; then
    break
  fi
  sleep 0.05
done
PORT="$(cat "$PORT_FILE")"

export ALGORAVE_OFFLINE_SAMPLES=1
export WEBKIT_DISABLE_DMABUF_RENDERER=1
export ALGORAVE_SLEEP_SCALE=0.01

SHOT_DIR="${ALGORAVE_QA_SHOT_DIR:-}"
if [[ -n "$SHOT_DIR" ]]; then
  mkdir -p "$SHOT_DIR"
  cd "$SHOT_DIR"
fi

echo "==> QA: tour.jsonl (Tier 1: local model + live sleep DJ loop)"
ALGORAVE_SOCKET="$TMP_QA/tour.sock" ALGORAVE_LLM_URL="http://127.0.0.1:${PORT}/v1" ALGORAVE_DEFAULT_AGENT="none" \
  "$OMUI_QA_SH" "$ROOT/target/debug/algorave" "$ROOT/dev/qa/tour.jsonl"

echo "==> QA: default-agent.jsonl (Tier 2: no local model -> Omarchy default agent fallback)"
chmod +x "$ROOT/dev/mock-omarchy-agent.sh"
ALGORAVE_SOCKET="$TMP_QA/default-agent.sock" ALGORAVE_LLM_URL="none" \
  ALGORAVE_DEFAULT_AGENT="agy" ALGORAVE_DEFAULT_AGENT_CMD="$ROOT/dev/mock-omarchy-agent.sh" \
  ALGORAVE_QA_BIN="$ROOT/target/debug/algorave" \
  "$OMUI_QA_SH" "$ROOT/target/debug/algorave" "$ROOT/dev/qa/default-agent.jsonl"

echo "==> QA: offline.jsonl (Tier 3: no local model, no default agent -> offline preset fallback)"
ALGORAVE_SOCKET="$TMP_QA/offline.sock" ALGORAVE_LLM_URL="none" ALGORAVE_DEFAULT_AGENT="none" \
  "$OMUI_QA_SH" "$ROOT/target/debug/algorave" "$ROOT/dev/qa/offline.jsonl"

echo "==> QA: external CLI + Unix control socket (status, skill, play, sleep, state, stop)"
BIN="$ROOT/target/debug/algorave"
CLI_HOME="$TMP_QA/cli-env"
mkdir -p "$CLI_HOME"/{home,config,state,data,cache,runtime}
chmod 700 "$CLI_HOME/runtime"
CLI_SOCK="$CLI_HOME/runtime/cli.sock"
BW_PORT=$((22000 + RANDOM % 10000))
BW_DISP=":96"
XDG_RUNTIME_DIR="$CLI_HOME/runtime" gtk4-broadwayd --address=127.0.0.1 --port="$BW_PORT" "$BW_DISP" >/dev/null 2>&1 &
BW_PID=$!
sleep 0.3

cli_env() {
  env -u WAYLAND_DISPLAY -u DISPLAY -u DBUS_SESSION_BUS_ADDRESS -u GTK_THEME -u HYPRLAND_INSTANCE_SIGNATURE \
    HOME="$CLI_HOME/home" XDG_CONFIG_HOME="$CLI_HOME/config" XDG_STATE_HOME="$CLI_HOME/state" \
    XDG_DATA_HOME="$CLI_HOME/data" XDG_CACHE_HOME="$CLI_HOME/cache" XDG_RUNTIME_DIR="$CLI_HOME/runtime" \
    ALGORAVE_SOCKET="$CLI_SOCK" "$@"
}

cli_env GDK_BACKEND=broadway BROADWAY_DISPLAY="$BW_DISP" ALGORAVE_LLM_URL="none" \
  "$BIN" >/dev/null 2>&1 &
APP_PID=$!

for _ in $(seq 1 60); do
  if [[ -S "$CLI_SOCK" ]]; then
    break
  fi
  sleep 0.05
done
[[ -S "$CLI_SOCK" ]] || { echo "QA CLI socket did not appear" >&2; exit 1; }

cli_env ALGORAVE_LLM_URL="none" "$BIN" status | python3 -c '
import json, sys
d = json.load(sys.stdin)
assert d["running"] is True, d
assert d["localModel"]["available"] is False, d
'
cli_env "$BIN" skill | grep -q "algorave sleep"
cli_env "$BIN" skill install >/dev/null
grep -q "Warehouse Techno" "$CLI_HOME/home/.agents/skills/algorave/references/genres.md"
grep -q "Acid 303 Basement" "$CLI_HOME/home/.agents/skills/algorave/references/presets.md"

cli_env "$BIN" play --title "CLI Acid" --transition cut \
  'stack(s("bd*4").bank("RolandTR909").gain(.85), note("c2 eb2").s("sawtooth")).cpm(132/4)' | python3 -c '
import json, sys
d = json.load(sys.stdin)
assert "CLI Acid" in d["message"], d
assert d["state"]["clock"]["beatsPerBar"] == 4, d
assert "localTime" in d["state"]["clock"], d
'

cli_env "$BIN" sleep --bars 8 --note "QA CLI wait" | python3 -c '
import json, sys
d = json.load(sys.stdin)
assert d["wokenBy"] == "elapsed", d
assert d["bars"] == 8, d
assert d["state"]["playbackState"] == "playing", d
'

cli_env ALGORAVE_LLM_URL="none" ALGORAVE_DEFAULT_AGENT="none" "$BIN" dj --once "calm drumless ambient piano" | python3 -c '
import json, sys
d = json.load(sys.stdin)
assert d["backend"] == "preset", d
assert d["preset"]["id"] == "ambient-drift-keys", d
'

cli_env "$BIN" stop | python3 -c '
import json, sys
d = json.load(sys.stdin)
assert "Stopped" in d["message"], d
'

kill "$APP_PID" 2>/dev/null || true
wait "$APP_PID" 2>/dev/null || true
APP_PID=""
kill "$BW_PID" 2>/dev/null || true
wait "$BW_PID" 2>/dev/null || true
BW_PID=""
echo "cli qa: passed"
