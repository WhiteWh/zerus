"""Synthetic OmniRoute and Responses upstream for the experimental launch tests."""
import itertools
import json
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import sys
from threading import Thread
from urllib.request import build_opener, ProxyHandler, Request

# Python -I does not put the test directory on sys.path.
sys.path.insert(0, str(Path(__file__).resolve().parent))
from model_api_fixture import (  # noqa: E402
    BASH, DONE, REPLY, anthropic_events, anthropic_message, responses_events, typed,
)

MODEL = "codex/fixture"
CREDENTIAL = "Bearer test-loopback-only"


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def reply(self, status, payload, content="application/json"):
        self.send_response(status)
        self.send_header("Content-Type", content)
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)
        self.wfile.flush()

    def body(self):
        size = int(self.headers["Content-Length"])
        assert 0 < size <= 2**20
        return json.loads(self.rfile.read(size))

    def stream(self, events):
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        for event, data in events:
            self.wfile.write(f"event: {event}\ndata: {json.dumps({'type': event, **data})}\n\n".encode())
            self.wfile.flush()


def main(root):
    offers = itertools.count(1)

    class Responses(Handler):
        def do_POST(self):
            body = self.body()
            if self.path != "/v1/responses" or body["model"] != MODEL or body["stream"] is not True:
                self.reply(400, b"{}")
                return
            item = body["input"][0]
            record = {"model": body["model"], "stream": body["stream"], "stage": "text"}
            if item.get("type") == "function_call_output":
                record.update(stage="tool_result", call_id=item["call_id"],
                              tool_output=item["output"].strip())
                answer, number = ("text", DONE), next(offers)
            elif item.get("content") == BASH:
                record["stage"] = "tool_offer"
                # Neither the tool nor its inputs can print a real secret.
                command = 'if [ "${ANTHROPIC_AUTH_TOKEN+x}" ]; then printf leaked; else printf scrubbed; fi'
                answer = ("tool", "Bash", {"command": command, "description": "Check subprocess isolation"})
                number = next(offers)
            else:
                answer, number = ("text", REPLY), 0
            with (root / "inference.jsonl").open("a", encoding="utf-8") as log:
                log.write(json.dumps(record) + "\n")
            self.stream(responses_events(body, answer, number))

    upstream = ThreadingHTTPServer(("127.0.0.1", 0), Responses)
    Thread(target=upstream.serve_forever, daemon=True).start()
    responses_url = f"http://127.0.0.1:{upstream.server_port}/v1/responses"

    class Gateway(Handler):
        def do_GET(self):
            if self.path == "/api/health/ping" and not self.headers.get("Authorization"):
                self.reply(200, b'{"status":"ok","latencyMs":0}')
            else:
                self.reply(404, b"{}")

        def do_OPTIONS(self):
            if self.path != "/v1/messages" or self.headers.get("Authorization"):
                self.reply(404, b"{}")
                return
            self.send_response(204)
            self.send_header("Access-Control-Allow-Methods", "GET, POST, OPTIONS")
            self.end_headers()

        def do_POST(self):
            body = self.body()
            if self.headers.get("Authorization") != CREDENTIAL or body.get("model") != MODEL:
                self.reply(403, b"{}")
                return
            if self.path.startswith("/v1/messages/count_tokens"):
                self.reply(200, b'{"input_tokens":100}')
                return
            if self.path.split("?")[0] != "/v1/messages" or body.get("stream") is not True:
                self.reply(400, b"{}")
                return
            result = None
            for message in reversed(body["messages"]):
                if isinstance(message.get("content"), list):
                    result = next((block for block in message["content"]
                                   if block.get("type") == "tool_result"), None)
                    if result:
                        break
                if message.get("role") == "user":
                    break
            if result:
                content = result["content"]
                if isinstance(content, list):
                    content = "".join(block.get("text", "") for block in content)
                item = {"type": "function_call_output", "call_id": result["tool_use_id"],
                        "output": content}
            else:
                item = {"role": "user", "content": typed(body) or ""}
            request = {"model": body["model"], "stream": True, "input": [item]}
            request = Request(responses_url, json.dumps(request).encode(),
                              {"Content-Type": "application/json"})
            with build_opener(ProxyHandler({})).open(request, timeout=3) as response:
                final = next(json.loads(line[6:])["response"] for line in response
                             if line.startswith(b"data: ") and b'"response.completed"' in line)
            block = final["output"][0]
            if block["type"] == "function_call":
                answer = ("tool", block["name"], json.loads(block["arguments"]))
            else:
                answer = ("text", block["content"][0]["text"])
            message = anthropic_message(body, answer, final["id"])
            if answer[0] == "tool":
                message["content"][0]["id"] = block["call_id"]
            self.stream(anthropic_events(message))

    gateway = ThreadingHTTPServer(("127.0.0.1", 0), Gateway)
    (root / "port.pending").write_text(str(gateway.server_port), encoding="utf-8")
    (root / "port.pending").replace(root / "port")
    gateway.serve_forever()


if __name__ == "__main__":
    main(Path(sys.argv[1]))
