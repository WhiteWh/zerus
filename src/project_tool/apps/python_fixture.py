"""A disposable application serving its own live Python state over MCP."""
import ctypes
import hashlib
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import sys
import time

kind, selection = sys.argv[1:]
if kind == "probe":
    marker = Path(selection)
    print(marker.read_text(encoding="utf-8") if marker.exists() else '{"state":"absent"}', flush=True)
    raise SystemExit(0)

root = Path.cwd()
binding = Path(selection).resolve(strict=True)
text = str(binding)
if os.name == "nt":
    from ctypes import wintypes
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.GetCurrentProcess.restype = wintypes.HANDLE
    kernel.GetProcessTimes.argtypes = [wintypes.HANDLE, *([ctypes.POINTER(wintypes.FILETIME)] * 4)]
    times = [wintypes.FILETIME() for _ in range(4)]
    assert kernel.GetProcessTimes(kernel.GetCurrentProcess(), *(ctypes.byref(epoch) for epoch in times))
    birth = str((times[0].dwHighDateTime << 32) | times[0].dwLowDateTime)
    text = text.replace("\\", "/").translate(str.maketrans("ABCDEFGHIJKLMNOPQRSTUVWXYZ","abcdefghijklmnopqrstuvwxyz"))
else:
    birth = Path("/proc/self/stat").read_text().rsplit(") ", 1)[1].split()[19]

pid = os.getpid()
expected = {
    "version": 1, "application": "workbench", "pid": pid, "birth": birth,
    "binding_sha256": hashlib.sha256(text.encode()).hexdigest(),
}
marker = (root / "fixture-marker.txt").read_text(encoding="utf-8").strip()
live_scope = {"answer": 42, "marker": marker}
binding_key = "zerus/application-binding"


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        message = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if "id" not in message:
            self.send_response(202)
            self.end_headers()
            return
        method = message["method"]
        envelope = {"jsonrpc": "2.0", "id": message["id"]}
        params = message.get("params", {})
        if method == "initialize":
            capabilities = {"tools": {}}
            if self.path == "/mcp":
                capabilities["experimental"] = {binding_key: {"version": 1}}
            envelope["result"] = {"protocolVersion": "2025-11-25", "capabilities": capabilities,
                                  "serverInfo": {"name": "synthetic workbench", "version": "1"}}
        elif method == "tools/list":
            envelope["result"] = {"tools": [{
                "name": "query_python", "description": "Read a value from the synthetic editor",
                "inputSchema": {"type": "object", "properties": {"expression": {"type": "string"}},
                                "required": ["expression"]}
            }]}
        elif method == "tools/call":
            with (root / "received.log").open("a", encoding="utf-8") as log:
                log.write("call\n")
            proof = params.get("_meta", {}).get(binding_key)
            if proof != expected or self.path != "/mcp":
                envelope["error"] = {"code": -32007, "message": "Wrong Python application instance"}
            else:
                # This fixture accepts one harmless expression in the
                # application's own live scope. It marks actual evaluation.
                expression = params["arguments"]["expression"]
                assert expression == "answer + 1"
                evidence = {"value": eval(expression, {"__builtins__": {}}, live_scope),
                            "marker": live_scope["marker"]}
                with (root / "evaluated.log").open("a", encoding="utf-8") as log:
                    log.write("evaluated\n")
                envelope["result"] = {"content": [], "structuredContent": evidence,
                                      "_meta": {binding_key: proof}, "isError": False}
        else:
            raise ValueError(method)
        raw = json.dumps(envelope).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)


with HTTPServer(("127.0.0.1", 0), Handler) as server:
    server.timeout = 0.1
    temporary = root / "python-ready.tmp"
    temporary.write_text(json.dumps({"state": "ready", "pid": pid, "binding": str(binding),
                                     "port": server.server_port}), encoding="utf-8")
    temporary.replace(root / "python-ready.json")
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline and not (root / "stop-python-app").exists():
        server.handle_request()
