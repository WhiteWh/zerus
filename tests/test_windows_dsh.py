"""Opt-in real Windows DeepSeek check, with no account, keys, or model calls.

Set HGS_TEST_BIN to the candidate hgs.exe and HGS_DSH_TEST_BIN to the reviewed
fixture's npm dsh.cmd next to node.exe. Only a new temporary profile is used.
"""
import ctypes
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import time
import unittest

import test_windows_host as host


@unittest.skipUnless(os.name == "nt" and os.environ.get("HGS_TEST_BIN")
                     and os.environ.get("HGS_DSH_TEST_BIN"), "isolated Windows DeepSeek fixture required")
class NativeWindowsDeepSeek(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="hgs-test-dsh-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.state = self.root / "state"
        self.project = self.root / "work space" / "project"
        self.project.mkdir(parents=True)
        self.shim = Path(os.environ["HGS_DSH_TEST_BIN"]).resolve()
        self.node = self.shim.with_name("node.exe")
        self.assertTrue(self.node.is_file() and self.shim.is_file() and self.shim.name == "dsh.cmd")
        self.cli = self.root / "portable" / "hgs.exe"
        self.cli.parent.mkdir()
        shutil.copy2(host.HGS, self.cli)
        self.env = {key: value for key, value in os.environ.items()
                    if key.upper() in ("SYSTEMROOT", "WINDIR", "COMSPEC", "PATHEXT", "SYSTEMDRIVE")}
        self.env.update(PATH=os.pathsep.join([str(self.shim.parent), os.path.join(os.environ["SYSTEMROOT"], "System32")]),
                        HGS_SELF="test", HGS_PEERS="", HGS_TAB="0", DSH_TELEMETRY_DISABLED="1",
                        HTTP_PROXY="http://127.0.0.1:9", HTTPS_PROXY="http://127.0.0.1:9", NO_PROXY="127.0.0.1")
        for key, name in {"HGS_STATE_DIR": "state", "HGS_CONFIG_DIR": "config", "HOME": "user",
                          "USERPROFILE": "user", "DSH_HOME": "native", "APPDATA": "appdata",
                          "LOCALAPPDATA": "local", "TEMP": "tmp", "TMP": "tmp"}.items():
            (self.root / name).mkdir(exist_ok=True)
            self.env[key] = str(self.root / name)
        self.hgs("session-host", "install", "--json")
        self.started = (time.time_ns() // 100) + 116444736000000000
        self.addCleanup(self.stop_private_host)

    def owners(self):
        return [json.loads(path.read_bytes()) for path in self.state.glob("dsh/hosts/*/windows-host.json")]

    def stop_private_host(self):
        if (self.state / "listing-metadata").is_dir():
            self.hgs("listing-index", "disable")
        # Only a child created during this isolated case. Pin the original
        # process by birth, then check its exact executable before cleanup.
        from ctypes import wintypes
        query = host.KERNEL32.QueryFullProcessImageNameW
        query.argtypes = (wintypes.HANDLE, wintypes.DWORD, wintypes.LPWSTR, ctypes.POINTER(wintypes.DWORD))
        for owner in self.owners():
            self.assertGreaterEqual(int(owner["birth"]), self.started)
            handle = host.open_host(owner["pid"], owner["birth"])
            if not handle:
                continue
            try:
                if host.KERNEL32.WaitForSingleObject(handle, 0) == host.WAIT_OBJECT_0:
                    continue
                path = ctypes.create_unicode_buffer(32768)
                length = wintypes.DWORD(len(path))
                self.assertTrue(query(handle, 0, path, ctypes.byref(length)))
                self.assertTrue(os.path.samefile(path.value, self.node))
                self.assertTrue(host.KERNEL32.TerminateProcess(handle, 0))
                self.assertEqual(host.KERNEL32.WaitForSingleObject(handle, 15000), host.WAIT_OBJECT_0)
            finally:
                host.KERNEL32.CloseHandle(handle)

    def hgs(self, *args):
        with subprocess.Popen([self.cli, *args], env=self.env, cwd=self.project, stdin=subprocess.DEVNULL,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE, encoding="utf-8", errors="replace",
                              creationflags=host.HIDDEN) as child:
            try:
                out, err = child.communicate(timeout=60)
            except subprocess.TimeoutExpired:
                # A detached host inheriting either output pipe would keep
                # communicate blocked even after the launcher itself exits.
                if child.poll() is None:
                    child.kill()
                self.stop_private_host()
                child.communicate(timeout=10)
                self.fail(f"command did not release its pipes: {args}")
            self.assertEqual(child.returncode, 0, (args, re.sub(r"token=\S+", "token=<redacted>", err[:1200])))
            return out

    def test_create_inspect_list_and_reuse_one_host(self):
        self.hgs("dsh", str(self.project), "--new", "-n", "first")
        owners = self.owners()
        self.assertEqual(len(owners), 1)
        folder = next(self.state.glob("dsh/hosts/*"))
        bridge_mtime = (folder / "hgs-bridge.mjs").stat().st_mtime_ns
        # The host's inherited handle also excludes an unrecorded duplicate.
        with self.assertRaises(PermissionError):
            with (folder / "host.log").open("ab"):
                pass
        self.hgs("dsh", str(self.project), "--new", "-n", "second")
        self.assertEqual(self.owners(), owners)
        self.assertEqual((folder / "hgs-bridge.mjs").stat().st_mtime_ns, bridge_mtime)
        listed = json.loads(self.hgs("ls", "--local", "--json"))["sessions"]
        sessions = {row["name"]: row for row in listed if row["name"].startswith("dsh/")}
        self.assertEqual(set(sessions), {"dsh/project/first", "dsh/project/second"})
        self.assertEqual(len({row["conversation_id"] for row in sessions.values()}), 2)
        for name, row in sessions.items():
            self.assertEqual(row["process_state"], "running")
            detail = json.loads(self.hgs("inspect", name, "--current-read"))
            self.assertEqual(detail["conversation_id"], row["conversation_id"])
            address = json.loads(self.hgs("__dsh-ui-url", name))
            self.assertTrue(re.fullmatch(r"http://127\.0\.0\.1:\d+/\?token=[\w%.-]+", address["url"]))
        self.assertEqual(self.owners(), owners)
        self.assertFalse(list(self.state.glob("dsh/hosts/*/call-*")))
