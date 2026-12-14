import json
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
import sys

mode, directory = sys.argv[1:]
root = Path(directory)

def request(message):
    method = message["method"]
    if "id" not in message:
        assert method == "notifications/initialized"
        return None
    params = message.get("params", {})
    cursor = params.get("cursor")
    if method == "initialize":
        assert params["capabilities"] == {}
        result = {"protocolVersion": "2025-11-25", "capabilities": {
            "tools": {"listChanged": True}, "resources": {}, "prompts": {}}}
    elif method == "tools/list":
        assert cursor in (None, "next-page")
        names = ["sample"] if cursor is None else ["another.tool"]
        if cursor and (root / "refresh").is_file():
            names.append("new_symbol")
        result = {"tools": [{"name": name, "title": "Fixture title",
                             "inputSchema": {"type": "object", "properties": {"data": {"type": "object"}}},
                             "outputSchema": {"type": "object"},
                             "annotations": {"destructiveHint": True},
                             "_meta": {"test/marker": 7}} for name in names]}
        if cursor is None:
            result["nextCursor"] = "next-page"
    elif method == "tools/call":
        with (root / (mode + "-calls")).open("a", encoding="utf-8") as stream:
            stream.write(params["name"] + "\n")
        if params["arguments"].get("rpcError"):
            return {"jsonrpc": "2.0", "id": message["id"], "error": {
                "code": -32055, "message": "fixture rpc", "data": {"retry": False}}}
        result = {"structuredContent": params["arguments"], "isError": params["arguments"].get("fail", False),
                  "content": [{"type": "resource_link", "uri": "file:///fixture/sample",
                               "name": "code", "mimeType": "text/plain"}], "_meta": {"fixture/method": mode}}
    elif method == "resources/list":
        result = {"resources": [{"name": "fixture", "uri": "file:///fixture/sample",
                                 "description": "Fixture resource"}]}
    elif method == "resources/templates/list":
        result = {"resourceTemplates": [{"name": "fixture_template", "uriTemplate": "test://fixture/{id}"}]}
    elif method == "resources/read":
        uri = params["uri"]
        assert uri in ("file:///fixture/sample", "test://fixture/42")
        result = {"contents": [{"uri": uri, "mimeType": "text/plain", "text": "selected resource"}]}
    elif method == "prompts/list":
        result = {"prompts": [{"name": "sample", "arguments": [{"name": "who", "required": True}]}]}
    elif method == "prompts/get":
        assert params["name"] == "sample"
        result = {"messages": [{"role": "user", "content": {"type": "text", "text": params["arguments"]["who"]}}]}
    else:
        raise ValueError(method)
    return {"jsonrpc": "2.0", "id": message["id"], "result": result}

class Http(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        assert self.path == "/mcp"
        assert self.headers["X-Mcp-Fixture"] == "synthetic"
        assert self.headers["Accept"] == "application/json, text/event-stream"
        value = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        initialize = value["method"] == "initialize"
        if not initialize:
            assert self.headers["Mcp-Session-Id"] == "fixture-session"
            assert self.headers["MCP-Protocol-Version"] == "2025-11-25"
        reply = request(value)
        if reply is None:
            self.send_response(202)
            self.end_headers()
            return
        self.send_response(200)
        sse = value["method"] in ("tools/call", "prompts/get")
        self.send_header("Content-Type", "text/event-stream; charset=utf-8" if sse else "application/json")
        if initialize:
            self.send_header("Mcp-Session-Id", "fixture-session")
        raw = json.dumps(reply).encode()
        if sse:
            raw = b": heartbeat\r\n\r\nevent: message\r\ndata: " + raw + b"\r\n\r\n"
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

if mode == "stdio":
    for line in sys.stdin:
        response = request(json.loads(line))
        if response is not None:
            print(json.dumps(response), flush=True)
elif mode == "http":
    server = HTTPServer(("127.0.0.1", 0), Http)
    print(server.server_port, flush=True)
    server.serve_forever()
