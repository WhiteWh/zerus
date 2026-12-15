"""Public analytics CLI, entirely in private synthetic homes; no native agents."""
import hashlib
import json
import os
import shlex
import sqlite3
from pathlib import Path
import subprocess
import tempfile
import unittest

REPO = Path(__file__).resolve().parents[1]
HGS = Path(os.environ.get("HGS_TEST_BIN", REPO / "target/debug/hgs")).resolve()
MACHINE = "11111111-1111-4111-8111-111111111111"
NIL = "00000000-0000-0000-0000-000000000000"
READ = dict(schema=1, action="summary", **{"from": "2026-10-01", "through": "2026-10-18"})


class AnalyticsCli(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory(prefix="zerus-analytics-cli-")
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.config = self.root / "config"
        self.state = self.root / "state"
        self.config.mkdir()
        self.state.mkdir()
        bin_dir = self.root / "bin"
        bin_dir.mkdir()
        # Any accidental session/native dispatch fails and leaves an explicit marker.
        tmux = bin_dir / "tmux"
        tmux.write_text("#!/bin/sh\ntouch \"$HGS_CONFIG_DIR/native-called\"\nexit 99\n")
        tmux.chmod(0o755)
        self.env = {key: value for key, value in os.environ.items()
                    if not key.startswith("HGS_") and key not in {"TMUX", "TMUX_PANE"}}
        self.env.update(HOME=str(self.root), HGS_CONFIG_DIR=str(self.config),
                        HGS_STATE_DIR=str(self.state), PATH=str(bin_dir) + os.pathsep + os.environ["PATH"])
        self.addCleanup(lambda: self.assertFalse((self.config / "native-called").exists()))

    def identity(self):
        (self.config / "swarm").mkdir()
        (self.config / "swarm/catalog.json").write_text(json.dumps(dict(node_id=MACHINE)))

    def call(self, payload, ok=True, flags=()):
        result = subprocess.run([str(HGS), "analytics", "--json", *flags], input=json.dumps(payload),
                                env=self.env, text=True, capture_output=True, timeout=10)
        self.assertEqual(result.returncode == 0, ok, result.stderr)
        return json.loads(result.stdout) if ok else result.stderr

    def files(self):
        return {str(path.relative_to(self.root)): hashlib.sha256(path.read_bytes()).hexdigest()
                for path in self.root.rglob("*") if path.is_file()}

    def test_read_without_identity_does_not_initialize_a_computer(self):
        before = self.files()
        self.assertIn("identity unavailable", self.call(READ, ok=False))
        self.assertEqual(self.files(), before)

    def test_disabled_read_is_pure_and_rejects_unbounded_or_unknown_fields(self):
        self.identity()
        before = self.files()
        for _ in range(2):
            reply = self.call(READ)
            self.assertEqual(reply["machine_id"], MACHINE)
            self.assertFalse(reply["collection"]["enabled"])
            self.assertEqual(reply["source_epoch"], NIL)
            self.assertEqual(reply["buckets"], [])
        for invalid in [dict(READ, prompt="PRIVATE_MARKER"), dict(READ, through="2027-10-18")]:
            self.call(invalid, ok=False)
        self.assertEqual(self.files(), before)

    def test_only_local_desktop_initialization_sets_defaults_and_honors_opt_out(self):
        help_text = subprocess.check_output([str(HGS), "--help"], env=self.env, text=True, timeout=10)
        self.assertTrue(any("hgs analytics --json --token-usage" in line and "usage-defaults-v1" in line
                            for line in help_text.splitlines()))
        detail = ("--token-usage",)
        before = self.files()
        self.assertFalse(self.call(dict(action="status"), flags=detail)["enabled"])
        init = dict(action="initialize")
        self.call(init, ok=False)
        self.call(init, ok=False, flags=("--read-only",))
        self.call(init, ok=False, flags=("--read-only", *detail))
        self.assertEqual(self.files(), before)
        initial = self.call(init, flags=detail)
        self.assertTrue(initial["daily"] and initial["enabled"])
        self.assertEqual((initial["days"], initial["mib"], initial["entries"]), (14, 64, 0))
        self.assertEqual(self.call(init, flags=detail)["epoch"], initial["epoch"])
        off = self.call(dict(action="configure", epoch=initial["epoch"], enabled=False,
                             days=7, mib=16, confirm=True), flags=detail)
        after = self.call(init, flags=detail)
        self.assertFalse(after["enabled"])
        self.assertTrue(after["daily"])
        self.assertEqual((after["epoch"], after["days"], after["mib"]), (off["epoch"], 7, 16))

    def test_token_reports_are_read_only_binned_and_paginated(self):
        report = ("--token-report", "--read-only")
        local = ("--token-usage",)
        self.identity()
        before = self.files()
        for action in ["initialize", "purge", "configure", "status", "clear", "read"]:
            self.call(dict(action=action), ok=False, flags=report)
        self.assertEqual(self.files(), before)
        initial = self.call(dict(action="initialize"), flags=local)
        for limit in [0, 1025, 1, 257, 1024]:
            valid = 1 <= limit <= 1024
            reply = self.call(dict(action="configure", days=14, enabled=True, confirm=True,
                                   mib=limit, epoch=initial["epoch"]), ok=valid, flags=local)
            if valid:
                self.assertEqual(reply["mib"], limit)
                initial = reply
        now = initial["now"]
        req = {"action": "read", "from": now-1000, "until": now+1, "bins": [now-1000, now, now+1]}
        for bins in [[now], [now-1000, now, now, now+1], [now-1, now+1], list(range(now-1000, now+2))]:
            self.call(dict(req, bins=bins), ok=False, flags=report)
        db = sqlite3.connect(self.state / "analytics/analytics.sqlite3")
        self.addCleanup(db.close)
        insert = "INSERT INTO detail(at,provider,session,account,model,input,output,hit,written,reasoning) VALUES(?, 'kimi', ?, '', 'kimi-k2', 1, 3, 5, 2, ?)"
        db.executemany(insert, ((now-1, 'f'*64, i % 2 or None) for i in range(8200)))
        db.executemany(insert, ((now, f"{i:064x}", None) for i in range(1025)))
        db.commit()
        first = self.call(req, flags=report)
        self.assertEqual(first["machine_id"], MACHINE)
        self.assertNotIn("bytes", first)
        self.assertEqual(len(first["rows"]), 1)
        self.assertEqual(first["rows"][0], [now-1000, "kimi", 'f'*64, "", "kimi-k2", 8192, 24576, 40960, 16384, 4096, None, 12288])
        db.execute(insert, (now, 'e'*64, 1))
        db.commit()
        second = self.call(dict(req, cursor=first["next"]), flags=report)
        self.assertEqual(len(second["rows"]), 1024)
        third = self.call(dict(req, cursor=second["next"]), flags=report)
        self.assertNotIn("next", third)
        self.assertEqual(sum(r[5] for part in (first, second, third) for r in part["rows"]), 9225)
        db.execute("DELETE FROM detail WHERE id=1")
        db.commit()
        self.call(dict(req, cursor=first["next"]), ok=False, flags=report)
        dry = subprocess.run([str(HGS), "--dry-run", "@fixture.invalid", "analytics", "--json", "--token-report"],
                             env=self.env, text=True, capture_output=True, timeout=10)
        self.assertEqual(dry.returncode, 0, dry.stderr)
        self.assertIn("token-report-v1", dry.stdout)
        self.assertIn("--read-only", dry.stdout)

    def test_local_configuration_and_purge_have_exact_epoch_guards_and_preserve_receipts(self):
        self.identity()
        native = self.state / "input_receipts"
        native.mkdir()
        receipt = native / "synthetic-receipt.json"
        receipt.write_text('{"request_id":"synthetic","status":"submitted"}')
        content = receipt.read_bytes()
        enabled = self.call(dict(schema=1, action="configure", expected_epoch=NIL, enabled=True, retention_days=30))
        self.assertTrue(enabled["collection"]["enabled"])
        epoch = enabled["source_epoch"]
        self.assertNotEqual(epoch, NIL)
        self.call(dict(schema=1, action="configure", expected_epoch=NIL, enabled=False, retention_days=30), ok=False)
        self.call(dict(schema=1, action="purge", expected_epoch=epoch, confirm=False), ok=False)
        purged = self.call(dict(schema=1, action="purge", expected_epoch=epoch, confirm=True))
        self.assertTrue(purged["collection"]["enabled"])
        self.assertNotEqual(purged["source_epoch"], epoch)
        self.call(dict(schema=1, action="purge", expected_epoch=epoch, confirm=True), ok=False)
        disabled = self.call(dict(schema=1, action="configure", expected_epoch=purged["source_epoch"],
                                  enabled=False, retention_days=30))
        self.assertFalse(disabled["collection"]["enabled"])
        self.assertEqual(receipt.read_bytes(), content)
        before = self.files()
        self.call(READ)
        self.assertEqual(self.files(), before)

    def test_remote_read_boundary_rejects_configuration_before_state_access(self):
        before = self.files()
        payload = dict(schema=1, action="configure", expected_epoch=NIL, enabled=True, retention_days=30)
        result = subprocess.run([str(HGS), "analytics", "--json", "--read-only"], input=json.dumps(payload),
                                env=self.env, text=True, capture_output=True, timeout=10)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("only permits summary reads", result.stderr)
        self.assertEqual(self.files(), before)
        dry = subprocess.run([str(HGS), "--dry-run", "@fixture.invalid", "analytics", "--json"],
                             env=self.env, text=True, capture_output=True, timeout=10)
        self.assertEqual(dry.returncode, 0, dry.stderr)
        self.assertIn("analytics --json --dry-run --read-only", dry.stdout)
        # The probe runs under sh whatever the peer's login shell is.
        remote = shlex.split(dry.stdout)[-3:]
        self.assertEqual(remote[:2], ["sh", "-c"])
        self.assertIn("grep -qF 'hgs [@host] analytics --json'", remote[2])


if __name__ == "__main__":
    unittest.main()
