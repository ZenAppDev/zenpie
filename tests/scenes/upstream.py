"""A model vendor on this machine: lists models and answers slowly, so live states are visible."""
import json, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

FULL = ["low", "medium", "high", "max"]
def model(id, name, ctx, efforts, images=True):
    return {"id": id, "type": "model", "display_name": name, "name": name, "limit": {"context": ctx},
            "reasoning_efforts": efforts, "capabilities": {"vision": images}}
CATALOG = {
    "anthropic": [model("claude-opus-5-6", "Opus 5.6", 1_000_000, FULL), model("claude-sonnet-5-6", "Sonnet 5.6", 1_000_000, FULL[:3]),
                  model("claude-haiku-5-5", "Haiku 5.5", 200_000, [])],
    "openai": [model("gpt-6.3-astra", "GPT 6.3 Astra", 400_000, FULL[:3]), model("gpt-6.3-astra-mini", "GPT 6.3 Astra mini", 400_000, ["low", "medium"])],
}

class H(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def vendor(self): return self.path.strip("/").split("/")[0]
    def do_GET(self):
        if "wrong" in (self.headers.get("x-api-key") or "") + (self.headers.get("authorization") or ""):
            body = b'{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}'
            self.send_response(401); self.send_header("content-type", "application/json"); self.send_header("content-length", str(len(body))); self.end_headers()
            self.wfile.write(body); return
        body = json.dumps({"object": "list", "data": CATALOG.get(self.vendor(), []), "has_more": False}).encode()
        self.send_response(200); self.send_header("content-type", "application/json"); self.send_header("content-length", str(len(body))); self.end_headers()
        self.wfile.write(body)
    def do_POST(self):
        req = json.loads(self.rfile.read(int(self.headers.get("content-length", 0))) or b"{}")
        time.sleep(2)
        self.send_response(200); self.send_header("content-type", "text/event-stream"); self.end_headers()
        def ev(kind, **d): self.wfile.write(f"event: {kind}\ndata: {json.dumps({'type': kind, **d})}\n\n".encode()); self.wfile.flush()
        ev("message_start", message={"id": "msg_1", "type": "message", "role": "assistant", "model": req.get("model"), "content": [], "usage": {"input_tokens": 1200, "output_tokens": 0}})
        block = 0
        if any(t.get("name") == "mcp__lab__lookup" for t in req.get("tools", [])):
            ev("content_block_start", index=0, content_block={"type": "thinking", "thinking": ""})
            ev("content_block_delta", index=0, delta={"type": "thinking_delta", "thinking": "private-marker"})
            time.sleep(1)
            ev("content_block_stop", index=0)
            ev("content_block_start", index=1, content_block={"type": "tool_use", "id": "t2", "name": "mcp__lab__lookup", "input": {}})
            ev("content_block_delta", index=1, delta={"type": "input_json_delta", "partial_json": '{"q":"new-record"}'})
            time.sleep(2)
            ev("content_block_stop", index=1)
            block = 2
        ev("content_block_start", index=block, content_block={"type": "text", "text": ""})
        for w in range(40):
            ev("content_block_delta", index=block, delta={"type": "text_delta", "text": f"word{w} "}); time.sleep(0.1)
        ev("content_block_stop", index=block); ev("message_delta", delta={"stop_reason": "end_turn"}, usage={"output_tokens": 40}); ev("message_stop")

ThreadingHTTPServer(("127.0.0.1", 4700), H).serve_forever()
