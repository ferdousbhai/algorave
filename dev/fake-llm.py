#!/usr/bin/env python3
"""Deterministic local OpenAI-compatible SSE stand-in server for headless Broadway QA.

Exercises the 1-tool time-aware live DJ loop:
  1. play("Sub Opening", transition="cut", hold_bars=16, note="Locking in the opening pocket")
  2. play("Acid Lift", transition="blend", hold_bars=0)
  3. concise summary reply
"""
import http.server
import json
import sys


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, format, *args):
        pass

    def do_GET(self):
        if self.path.endswith("/models"):
            body = json.dumps({
                "data": [{
                    "id": "qa-local-dj",
                    "name": "QA Local DJ",
                    "architecture": {"output_modalities": ["text"]},
                    "meta": {"n_ctx": 32768},
                }]
            }).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        self.send_response(404)
        self.end_headers()

    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        raw = self.rfile.read(length)
        payload = json.loads(raw.decode("utf-8"))
        messages = payload.get("messages") or []
        tools = payload.get("tools") or []
        assert len(tools) == 1 and tools[0]["function"]["name"] == "play", f"unexpected tools: {tools}"
        tool_msgs = [m for m in messages if m.get("role") == "tool"]

        if len(tool_msgs) == 0:
            tc = [{
                "index": 0,
                "id": "call_play_1",
                "function": {
                    "name": "play",
                    "arguments": json.dumps({
                        "title": "Sub Opening",
                        "transition": "cut",
                        "hold_bars": 16,
                        "note": "Locking in the opening pocket",
                        "code": 'stack(s("bd*4").bank("RolandTR909").gain(.85), note("<c1 c1 eb1 g1>*2").s("sawtooth").lpf(420)).cpm(132/4)',
                    }),
                },
            }]
            sse = f"data: {json.dumps({'choices': [{'delta': {'tool_calls': tc}}]})}\n\ndata: [DONE]\n\n"
        elif len(tool_msgs) == 1:
            tc = [{
                "index": 0,
                "id": "call_play_2",
                "function": {
                    "name": "play",
                    "arguments": json.dumps({
                        "title": "Acid Lift",
                        "transition": "blend",
                        "hold_bars": 0,
                        "code": 'stack(s("bd*4, [~ hh]*4").bank("RolandTR909").gain(.8), n("0 0 12 3 ~ 7 5 10").scale("C1:minor").s("sawtooth").ftype("ladder").lpf(800).lpenv(4).lpq(12)).cpm(132/4)',
                    }),
                },
            }]
            sse = f"data: {json.dumps({'choices': [{'delta': {'tool_calls': tc}}]})}\n\ndata: [DONE]\n\n"
        else:
            sse = (
                f"data: {json.dumps({'choices': [{'delta': {'content': 'Live 132 BPM Berlin acid session: Sub Opening -> Acid Lift.'}}]})}\n\n"
                "data: [DONE]\n\n"
            )

        body = sse.encode("utf-8")
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def main():
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 0
    server = http.server.HTTPServer(("127.0.0.1", port), Handler)
    actual_port = server.server_address[1]
    print(actual_port, flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()
