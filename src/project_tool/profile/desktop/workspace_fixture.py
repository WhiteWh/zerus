"""Local process and MCP fixtures for two verified Git checkouts."""
import hashlib
import json
import os
import sys
import time
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path


mode, *args = sys.argv[1:]
root = Path.cwd().resolve()


def label():
    if mode == "shared":
        return "Shared service"
    return (root / "specimen.txt").read_text(encoding="utf-8")


def reply(request):
    method = request["method"]
    if "id" not in request:
        assert method == "notifications/initialized"
        return None
    if method == "initialize":
        result = {"protocolVersion": "2025-11-25", "capabilities": {"tools": {}}}
        if mode == "app":
            result["capabilities"]["experimental"] = {"zerus/application-binding": {"version": 1}}
    elif method == "tools/list":
        names = ["identify"]
        if mode == "semantic":
            names = ["codebase_search"]
        elif mode == "app":
            names.extend(("close", "python_scan"))
        result = {"tools": [{"name": name, "inputSchema": {
            "type": "object",
            **({"properties": {"projectPath": {"type": "string"}}} if mode == "semantic" else {})
        }} for name in names]}
    elif method == "tools/call":
        name = request["params"]["name"]
        data = {"label": label()}
        content = []
        if mode == "semantic":
            selected = Path(request["params"]["arguments"]["projectPath"])
            assert selected.resolve() == root
            data["index"] = os.environ["SOCRATICODE_PROJECT_ID"]
            content = [{"type": "text", "text": "--- specimen.txt (lines 1-1) [fixture] score: 1 ---"}]
        if name == "close":
            assert mode == "app" and (root / "allow-close").is_file()
            (root / "closed").write_text(label(), encoding="utf-8")
        result = {"content": content, "structuredContent": data}
        if name == "python_scan":
            assert mode == "app"
            proof = request["params"]["_meta"]["zerus/application-binding"]
            binding = str((root / "Fixture.project").resolve())
            if os.name == "nt":
                binding = binding.replace("\\", "/").lower()
            assert proof["pid"] == os.getpid() and proof["application"] == "editor"
            assert proof["binding_sha256"] == hashlib.sha256(binding.encode()).hexdigest()
            result["_meta"] = {"zerus/application-binding": proof}
    else:
        raise ValueError(method)
    return {"jsonrpc": "2.0", "id": request["id"], "result": result}


class Http(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        assert self.path == "/mcp"
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        result = reply(request)
        if result is None:
            self.send_response(202)
            self.end_headers()
            return
        body = json.dumps(result).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


if mode == "probe":
    path = Path(args[0])
    print(path.read_text(encoding="utf-8") if path.exists() else '{"state":"absent"}', flush=True)
elif mode == "job":
    source, artifact = args
    assert Path(source).resolve() == root / "specimen.txt"
    assert Path(os.environ["FIXTURE_ROOT"]).resolve() == root
    (root / artifact).write_text(label(), encoding="utf-8")
    print("Artifact from " + label(), flush=True)
elif mode in ("stdio", "semantic"):
    if args:
        assert Path(args[0]).resolve() == root / "specimen.txt"
    for line in sys.stdin:
        result = reply(json.loads(line))
        if result is not None:
            print(json.dumps(result), flush=True)
else:
    assert mode in ("app", "shared")
    with HTTPServer(("127.0.0.1", 0), Http) as server:
        endpoint = f"http://127.0.0.1:{server.server_port}/mcp"
        if mode == "shared":
            print(endpoint, flush=True)
            server.serve_forever()
        else:
            binding = Path(args[0])
            assert binding.resolve() == root / "Fixture.project"
            ready = root / "ready.json"
            staging = root / "ready.tmp"
            staging.write_text(json.dumps({"state": "ready", "binding": str(binding),
                                           "pid": os.getpid(), "endpoint": endpoint}), encoding="utf-8")
            staging.replace(ready)
            server.timeout = 0.2
            deadline = time.monotonic() + 45
            try:
                while not (root / "closed").exists() and time.monotonic() < deadline:
                    server.handle_request()
            finally:
                ready.unlink(missing_ok=True)
