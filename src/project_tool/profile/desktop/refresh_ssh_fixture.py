"""Process-backed loopback stand-in for the SSH command in the broker smoke."""
import base64
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import threading
import time


root = Path(os.environ["HGS_REFRESH_SMOKE_ROOT"])
if "hgs-remote-v2" in " ".join(sys.argv[1:]):
    print("hgs-remote-v2|%OS%|%SystemRoot%|:OS|:SystemRoot", flush=True)
    sys.exit(0)

if not (sys.argv[-2] == "agent" and "__peer" in sys.argv[-1] and "serve" in sys.argv[-1]):
    (root / "unexpected-ssh").write_text("an ordinary request fell back to SSH", encoding="ascii")
    sys.exit(1)
env = {**os.environ, "HGS_CONFIG_DIR": str(root / "agent-config"),
       "HGS_STATE_DIR": str(root / "agent-state"), "HGS_SELF": "agent", "HGS_PEERS": "",
       "HOME": str(root / "agent-home"), "USERPROFILE": str(root / "agent-home")}
agent = root / "agent-home" / ".local" / "bin" / "hgs.exe"
with (root / "connections").open("a", encoding="ascii") as stamp:
    stamp.write(f"{os.getpid()}\n")
delay = root / "delay-greeting"
if delay.exists():
    time.sleep(float(delay.read_text(encoding="ascii")))

with subprocess.Popen([str(agent), "__peer", "serve"], env=env, stdin=subprocess.PIPE,
                      stdout=subprocess.PIPE) as child:
    def forward():
        while data := child.stdout.read1(65536):
            sys.stdout.buffer.write(data)
            sys.stdout.buffer.flush()

    worker = threading.Thread(target=forward, daemon=True)
    worker.start()
    while header := sys.stdin.buffer.read(4):
        size, = struct.unpack("<I", header)
        assert size <= 96 << 20
        payload = sys.stdin.buffer.read(size)
        assert len(payload) == size
        frame = json.loads(payload)
        if frame.get("args", [])[:1] == ["send"]:
            receipt = json.loads(base64.b64decode(frame["stdin"]))
            with (root / "pending").open("a", encoding="utf-8") as log:
                log.write(json.dumps(receipt) + "\n")
            continue
        if frame.get("args", [])[:1] == ["ls"]:
            with (root / "broker-lists").open("a", encoding="ascii") as log:
                log.write(f"{os.getpid()}\n")
        child.stdin.write(header + payload)
        child.stdin.flush()
    child.stdin.close()
    worker.join(5)
