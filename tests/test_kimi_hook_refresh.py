"""Kimi hook refresh through supervised startup and resume with a private config."""
import json
import shlex
import subprocess
import tomllib
import unittest

import test_pause


BEGIN = "# BEGIN hgs session tracking"
END = "# END hgs session tracking"


@unittest.skipUnless(test_pause.TMUX and not test_pause.LEGACY_STATE, "native CLI and private tmux")
class KimiHookRefresh(test_pause.Harness):
    def config(self):
        path = self.root / ".kimi-code" / "config.toml"
        path.parent.mkdir()
        return path

    def run_supervisor(self):
        return subprocess.run(
            [str(test_pause.HGS), "--run", "0", "kimi"],
            env=dict(self.env, HGS_SESSION="kimi/p/refresh", HGS_AGENT="kimi"),
            cwd=self.project, capture_output=True, text=True, timeout=20,
        )

    def test_start_and_resume_preserve_personal_hooks(self):
        path = self.config()
        command = shlex.join([str(test_pause.HGS), "__state", "hook"])
        personal = "[[hooks]]\nevent = 'SessionHeartbeat'\ncommand = 'personal-hook'\ntimeout = 42 # keep\n"
        original = (
            f"default_model = 'fixture'\n{BEGIN}\n"
            f"[[hooks]]\nevent = 'SessionStart'\ncommand = {json.dumps(command)}\ntimeout = 19\n"
            f"{personal}{END}\n"
        ).encode()
        path.write_bytes(original)
        self.script("personal-hook", "#!/bin/sh\nexit 0\n")
        name = self.start("kimi", "hook-refresh")
        updated = path.read_bytes()
        old_body = original[original.index(b"[[hooks]]"):]
        self.assertTrue(updated.endswith(old_body), updated)
        self.assertTrue(updated.startswith(original[:original.index(b"[[hooks]]")]))
        hooks = tomllib.loads(updated.decode())["hooks"]
        for event in ("SessionStart", "SessionHeartbeat", "SessionEnd"):
            self.assertEqual(sum(h["event"] == event and h["command"] == command for h in hooks), 1, event)
        backup = path.with_suffix(".toml.pre-hgs")
        self.assertEqual(backup.read_bytes(), original)

        self.hgs("pause", name)
        updated_at = path.stat().st_mtime_ns
        self.resume(name)
        self.assertEqual(path.read_bytes(), updated)
        self.assertEqual(path.stat().st_mtime_ns, updated_at)
        self.assertEqual(backup.read_bytes(), original)

    def test_ambiguous_markers_preserve_config_and_mention_only_an_existing_backup(self):
        path = self.config()
        original = f"{BEGIN}\ndefault_model = 'fixture'\n{BEGIN}\n{END}\n".encode()
        path.write_bytes(original)
        backup = path.with_suffix(".toml.pre-hgs")
        for existing in (False, True):
            with self.subTest(existing_backup=existing):
                if existing:
                    backup.write_bytes(b"# private earlier revision\n")
                result = self.run_supervisor()
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("expected one BEGIN and END", result.stderr)
                self.assertIn(str(path), result.stderr)
                self.assertEqual(path.read_bytes(), original)
                self.assertEqual(backup.exists(), existing)
                if existing:
                    self.assertIn(str(backup), result.stderr)
                    self.assertEqual(backup.read_bytes(), b"# private earlier revision\n")
                else:
                    self.assertNotIn("Existing backup", result.stderr)
        self.assertFalse((self.root / "argv.jsonl").exists())

    def test_printing_hook_arguments_cannot_replace_managed_tracking(self):
        path = self.config()
        name = self.start("kimi", "seed")
        self.hgs("pause", name)
        generated = path.read_text()
        hooks = tomllib.loads(generated)["hooks"]
        self.assertGreater(len(hooks), 1)
        for command in ("echo hgs __state hook", "echo /fixture/hgs_state.py hook"):
            with self.subTest(command=command):
                outside = "".join(
                    f"[[hooks]]\nevent = {json.dumps(hook['event'])}\n"
                    f"command = {json.dumps(command)}\ntimeout = {hook['timeout']}\n"
                    for hook in hooks
                )
                original = (outside + generated).encode()
                path.write_bytes(original)
                self.run_supervisor()
                self.assertEqual(path.read_bytes(), original)
                self.assertFalse(path.with_suffix(".toml.pre-hgs").exists())

    def test_unmarked_config_refuses_to_add_a_tracker_beside_an_unknown_wrapper(self):
        path = self.config()
        command = shlex.join([str(test_pause.HGS), "__state", "hook"])
        original = (
            "[[hooks]]\nevent = 'SessionStart'\n"
            "command = 'hgs-unrecorded-wrapper __state hook'\ntimeout = 5\n"
            f"[[hooks]]\nevent = 'Stop'\ncommand = {json.dumps(command)}\ntimeout = 5\n"
        ).encode()
        path.write_bytes(original)
        result = self.run_supervisor()
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(path.read_bytes(), original)
        self.assertIn("ambiguous tracking commands", result.stderr)
        self.assertFalse(path.with_suffix(".toml.pre-hgs").exists())
