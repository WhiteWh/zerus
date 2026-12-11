"""Fleet reads share a deadline across synthetic SSH discovery and listing."""
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest


ROOT = Path(__file__).resolve().parents[1]
HGS = Path(os.environ.get("HGS_TEST_BIN", ROOT / "target/debug/hgs")).resolve()
PEER = {"host": "peer-reported-name", "ok": True, "projects": {},
        "sessions": [{"name": "remote-saved", "state": "paused", "extra": {"kept": True}}]}
FAKE_SSH = """#!/usr/bin/env python3
import json
import os
from pathlib import Path
import subprocess
import sys
import time

root = Path(os.environ["FLEET_FIXTURE"])
host, command = sys.argv[-2:]
probe = "hgs-remote-v2|" in command
if (host, probe) in (("leaky-discovery", True), ("leaky-fetch", False)):
    # The helper is outside SSH's process group and holds both output pipes.
    helper = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(10)"],
                              start_new_session=True)
    birth = Path(f"/proc/{helper.pid}/stat").read_text().rsplit(")", 1)[1].split()[19]
    (root / f"{host}-helper").write_text(f"{helper.pid} {birth}")
if "hgs-remote-v2|" in command:
    if host == "unreachable":
        time.sleep(2.4)
        sys.exit(255)
    if host == "refused":
        print("connection refused", file=sys.stderr)
        sys.exit(255)
    if host == "slow":
        time.sleep(0.65)
    print("hgs-remote-v2|%OS%|%SystemRoot%|:OS|:SystemRoot")
else:
    (root / f"{host}-fetch").touch()
    if host == "slow":
        time.sleep(2.4)
    if "--json" in command:
        print((root / "peer.json").read_text())
    else:
        print("  remote-saved  paused (hgs resume)")
"""
LOCAL_GATE = """#!/usr/bin/env python3
import os
from pathlib import Path
import sys
import time

root = Path(os.environ["FLEET_FIXTURE"])
if sys.argv[1:2] == ["list-sessions"] and not (root / "local-start").exists():
    (root / "local-start").touch()
    deadline = time.monotonic() + 0.9
    while time.monotonic() < deadline:
        if (root / "responsive-fetch").exists():
            (root / "overlapped").touch()
            break
        time.sleep(0.01)
tmux = os.environ["FLEET_TMUX"]
os.execv(tmux, [tmux, *sys.argv[1:]])
"""


@unittest.skipUnless(sys.platform.startswith("linux") and shutil.which("tmux"),
                     "requires the Linux tmux backend")
class FleetListing(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory(prefix="zerus-fleet-listing-")
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        for directory in ("home", "state", "config", "run", "tmux-sockets", "bin"):
            (self.root / directory).mkdir()
        self.tmux = shutil.which("tmux")
        self.env = {key: value for key, value in os.environ.items()
                    if not key.startswith(("HGS_", "XDG_"))
                    and key not in ("TMUX", "TMUX_PANE", "SSH_AUTH_SOCK")}
        self.env.update(HOME=str(self.root / "home"), HGS_SELF="local-example",
                        HGS_STATE_DIR=str(self.root / "state"),
                        HGS_CONFIG_DIR=str(self.root / "config"),
                        XDG_RUNTIME_DIR=str(self.root / "run"),
                        HGS_PEERS="slow unreachable responsive refused",
                        TMUX_TMPDIR=str(self.root / "tmux-sockets"),
                        FLEET_FIXTURE=str(self.root), FLEET_TMUX=self.tmux,
                        HGS_SSH=str(self.root / "fake-ssh"))
        self.addCleanup(self.tmux_command, "kill-server")
        for name in ("local-one", "local-two"):
            self.tmux_command("new-session", "-d", "-s", name, "sleep", "30")
        (self.root / "peer.json").write_text(json.dumps(PEER))
        for path, script in (("fake-ssh", FAKE_SSH), ("bin/tmux", LOCAL_GATE)):
            (self.root / path).write_text(script)
            (self.root / path).chmod(0o700)
        self.hgs("listing-index", "disable", "--json")
        # A first listing can initialize private metadata, invalidating its cut.
        warm = subprocess.run([HGS, "ls", "--local", "--json"], env=self.env,
                              text=True, capture_output=True, timeout=12)
        if warm.returncode:
            self.assertIn("Session listing membership changed before publication", warm.stderr)
            self.hgs("ls", "--local", "--json")
        self.env["PATH"] = str(self.root / "bin") + os.pathsep + os.environ["PATH"]

    def tmux_command(self, *args):
        subprocess.run([self.tmux, "-f", "/dev/null", *args], env=self.env,
                       capture_output=True, check=True, timeout=5)

    def hgs(self, *args):
        result = subprocess.run([HGS, *args], env=self.env, text=True,
                                capture_output=True, timeout=12)
        self.assertEqual(result.returncode, 0, result.stderr)
        return result.stdout

    def fleet(self, *args):
        started = time.monotonic()
        output = self.hgs("ls", *args)
        elapsed = time.monotonic() - started
        with self.subTest(control="shared deadline"):
            self.assertLess(elapsed, 2.4)
        with self.subTest(control="discovery and fetch progress"):
            self.assertTrue((self.root / "slow-fetch").exists())
            self.assertFalse((self.root / "unreachable-fetch").exists())
        with self.subTest(control="peers start during local work"):
            self.assertTrue((self.root / "overlapped").exists())
        return output

    def test_text_fleet_keeps_local_and_responsive_rows_and_reports_timeouts(self):
        output = self.fleet()
        for alias in ("slow", "unreachable"):
            with self.subTest(peer=alias):
                self.assertRegex(output, rf"(?m)^{alias}:\n  timed out \(\d+ ms\)$")
        self.assertIn("responsive:\n  remote-saved  paused (hgs resume)\n", output)
        self.assertIn("refused:\n  offline\n", output)
        for name in ("local-one", "local-two"):
            self.assertRegex(output, rf"(?m)^  {name} +0 client\(s\)$")

    def test_json_fleet_keeps_peer_data_and_local_rows_in_order(self):
        local, slow, unreachable, responsive, refused = json.loads(self.fleet("--json"))
        self.assertEqual({row["name"] for row in local["sessions"]}, {"local-one", "local-two"})
        self.assertEqual(responsive, PEER)
        self.assertEqual(refused["error"], "offline")
        for alias, row in (("slow", slow), ("unreachable", unreachable)):
            with self.subTest(peer=alias):
                self.assertEqual((row["host"], row["ok"], row.get("error")),
                                 (alias, False, "timed_out"))
                self.assertGreaterEqual(row["elapsed_ms"], 1750)
                self.assertLess(row["elapsed_ms"], 2400)
                self.assertEqual(row["sessions"], [])

    def test_deadline_reaps_independent_helpers_in_discovery_and_fetch(self):
        hosts = ("leaky-discovery", "leaky-fetch")
        self.env["HGS_PEERS"] = " ".join(hosts)
        # A separate, pre-existing native process is outside either invocation.
        with subprocess.Popen(["sleep", "10"], start_new_session=True) as shared:
            try:
                # This control isolates SSH custody from the local overlap gate.
                self.env["PATH"] = os.environ["PATH"]
                started = time.monotonic()
                _, *peers = json.loads(self.hgs("ls", "--json"))
                self.assertLess(time.monotonic() - started, 2.4)
                self.assertIsNone(shared.poll())
                for alias, row in zip(hosts, peers, strict=True):
                    with self.subTest(peer=alias):
                        self.assertEqual((row["host"], row["error"]), (alias, "timed_out"))
                        pid, _ = (self.root / f"{alias}-helper").read_text().split()
                        self.assertFalse(Path(f"/proc/{pid}").exists(),
                                         "SSH's independent helper survived the return")
            finally:
                shared.kill()
                for alias in hosts:
                    marker = self.root / f"{alias}-helper"
                    if marker.is_file():
                        pid, birth = marker.read_text().split()
                        try:
                            pin = os.pidfd_open(int(pid))
                            try:
                                stat = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1]
                                if stat.split()[19] == birth:
                                    signal.pidfd_send_signal(pin, signal.SIGKILL)
                            finally:
                                os.close(pin)
                        except (FileNotFoundError, ProcessLookupError):
                            pass


if __name__ == "__main__":
    unittest.main()
