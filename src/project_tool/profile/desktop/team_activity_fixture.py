"""Model-free registered jobs and application confirmation for Team."""
import json
import os
from pathlib import Path
import sys
import time


def until(name, seconds):
    deadline = time.monotonic() + seconds
    while not Path(name).is_file() and time.monotonic() < deadline:
        time.sleep(0.025)
    return Path(name).is_file()


def write(value):
    print(json.dumps(value), flush=True)


mode = sys.argv[1]
if mode == "run":
    print("x" * 5500, flush=True)
    print("Registered remote build log", flush=True)
    until("finish-build", 35)
elif mode == "template":
    print("Scoped Team template log", flush=True)
    until("finish-template", 10)
elif mode == "application":
    Path("ready.tmp").write_text(json.dumps({
        "state": "ready", "binding": str(Path(sys.argv[2]).resolve()), "pid": os.getpid()
    }), encoding="utf-8")
    Path("ready.tmp").replace("activity-ready.json")
    until("exit-fixture", 45)
    Path("activity-ready.json").unlink(missing_ok=True)
elif mode == "probe":
    if Path("wrong-instance").is_file():
        write({"state": "wrong_project"})
    else:
        ready = Path("activity-ready.json")
        write(json.loads(ready.read_text(encoding="utf-8")) if ready.is_file() else {"state": "absent"})
elif mode == "provider":
    for line in sys.stdin:
        request = json.loads(line)
        method = request["method"]
        if "id" not in request:
            continue
        if method == "initialize":
            result = {"protocolVersion": "2025-11-25", "capabilities": {"tools": {}}}
        elif method == "tools/list":
            result = {"tools": [{"name": "close_native", "inputSchema": {"type": "object"}}]}
        else:
            assert method == "tools/call" and request["params"]["name"] == "close_native"
            token = request["params"]["_meta"]["progressToken"]
            def progress(value, step):
                write({"jsonrpc": "2.0", "method": "notifications/progress", "params": {
                    "progressToken": value, "progress": step,
                    "_meta": {"zerus/native_confirmation": "waiting"}
                }})
            progress("another-request", 1)
            Path("wrong-token-emitted").touch()
            if until("emit-confirmation", 10):
                progress(token, 2)
            accepted = until("approval-response", 12)
            result = {"isError": not accepted, "content": [{"type": "text", "text": (
                "Native fixture confirmation accepted" if accepted else "Native fixture confirmation timed out"
            )}]}
        write({"jsonrpc": "2.0", "id": request["id"], "result": result})
else:
    raise ValueError(mode)
