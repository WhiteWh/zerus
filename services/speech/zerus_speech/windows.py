"""Private Windows transport. The matching CLI owns the local named pipe."""
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import threading

from .config import load
from .jobs import Jobs
from .response import response


def receive(stream):
    header = stream.read(4)
    if not header:
        return None
    size, = struct.unpack("<I", header)
    if not 0 < size <= 5_130_000:
        raise ValueError("Invalid request size from speech bridge")
    data = stream.read(size)
    if len(data) != size:
        raise ValueError("Incomplete speech request")
    return data


def serve(config_path: Path, cli: Path, test_mode=False, exit_on_eof=False):
    if not cli.is_absolute() or cli.name.lower() != "hgs.exe" or not cli.is_file():
        raise ValueError("Select the installed hgs.exe by absolute path")
    config_path = config_path.absolute()
    if config_path.name.lower() != "speech.json":
        raise ValueError("Use the local speech.json configuration")
    config = load(config_path)
    if config["socket_path"] != config["state_dir"] / "service.sock":
        raise ValueError("Windows speech uses a named pipe for the selected state directory")
    if config["managed_store"].exists():
        raise ValueError("Managed speech profiles are not available on Windows")
    config.pop("managed_store")
    env = dict(os.environ, HGS_CONFIG_DIR=str(config_path.parent))
    with subprocess.Popen([str(cli), "speech", "--windows-bridge"], env=env,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          creationflags=subprocess.CREATE_NO_WINDOW) as bridge:
        try:
            ready = receive(bridge.stdout)
            if not ready:
                raise RuntimeError("The private Windows speech bridge could not start")
            hello = json.loads(ready)
            if (hello.get("schema") != 1 or Path(hello["state_dir"]) != config["state_dir"]
                    or Path(hello["config"]) != config_path):
                raise ValueError("Windows speech bridge configuration mismatch")
            jobs = Jobs(config, test_mode=test_mode, windows_bridge=bridge)
            if exit_on_eof:
                def stop():
                    while sys.stdin.buffer.read(1):
                        pass
                    bridge.stdin.close()
                threading.Thread(target=stop, daemon=True).start()
            try:
                while (data := receive(bridge.stdout)) is not None:
                    result = response(jobs, data)
                    if len(result) > 1_048_576:
                        raise ValueError("Speech service response is too large")
                    bridge.stdin.write(struct.pack("<I", len(result)) + result)
                    bridge.stdin.flush()
            finally:
                jobs.close()
        finally:
            bridge.stdin.close()
            try:
                bridge.wait(timeout=10)
            except subprocess.TimeoutExpired:
                bridge.terminate()
                bridge.wait(timeout=5)
        if bridge.returncode:
            raise RuntimeError("The private Windows speech bridge stopped")
