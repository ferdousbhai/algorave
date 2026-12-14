#!/usr/bin/env bash
# Deterministic mock Omarchy default agent (`agy` stream-json format) for headless QA.
# Proves end-to-end Tier 2 fallback: no local model -> spawns Omarchy default agent ->
# drives the live studio window via `algorave play` + `algorave sleep` over ALGORAVE_SOCKET.
set -euo pipefail

BIN="${ALGORAVE_QA_BIN:-algorave}"

echo '{"event":"step_update","step_update":{"conversation_id":"qa-fallback-1","step_index":1,"step_type":"tool","tool_name":"run_command","tool_info":{"parameters":{"CommandLine":"algorave play --title Fallback Opening"}},"state":"RUNNING"}}'
"$BIN" play --title "Fallback Opening" --transition cut \
  'stack(s("bd*4").bank("RolandTR909").gain(.85), note("<c1 c1 eb1 g1>*2").s("sawtooth").lpf(480)).cpm(132/4)' >/dev/null
echo '{"event":"step_update","step_update":{"conversation_id":"qa-fallback-1","step_index":1,"step_type":"tool","tool_name":"run_command","tool_info":{"parameters":{"CommandLine":"algorave play --title Fallback Opening"}},"state":"DONE"}}'

echo '{"event":"step_update","step_update":{"conversation_id":"qa-fallback-1","step_index":2,"step_type":"tool","tool_name":"run_command","tool_info":{"parameters":{"CommandLine":"algorave sleep --bars 8"}},"state":"RUNNING"}}'
"$BIN" sleep --bars 8 --note "Fallback DJ letting opening breathe" >/dev/null
echo '{"event":"step_update","step_update":{"conversation_id":"qa-fallback-1","step_index":2,"step_type":"tool","tool_name":"run_command","tool_info":{"parameters":{"CommandLine":"algorave sleep --bars 8"}},"state":"DONE"}}'

echo '{"event":"step_update","step_update":{"conversation_id":"qa-fallback-1","step_index":3,"step_type":"tool","tool_name":"run_command","tool_info":{"parameters":{"CommandLine":"algorave play --title Fallback Acid"}},"state":"RUNNING"}}'
"$BIN" play --title "Fallback Acid" --transition blend \
  'stack(s("bd*4, [~ hh]*4").bank("RolandTR909").gain(.82), n("0 0 12 3 ~ 7 5 10").scale("C1:minor").s("sawtooth").ftype("ladder").lpf(900).lpenv(4).lpq(12)).cpm(132/4)' >/dev/null
echo '{"event":"step_update","step_update":{"conversation_id":"qa-fallback-1","step_index":3,"step_type":"tool","tool_name":"run_command","tool_info":{"parameters":{"CommandLine":"algorave play --title Fallback Acid"}},"state":"DONE"}}'

echo '{"event":"step_update","step_update":{"conversation_id":"qa-fallback-1","step_index":4,"step_type":"agent_response","text_delta":"Dropped Fallback Opening then blended into Fallback Acid at 132 BPM."}}'
echo '{"event":"result","result":{"conversation_id":"qa-fallback-1","response":"Dropped Fallback Opening then blended into Fallback Acid at 132 BPM."}}'
