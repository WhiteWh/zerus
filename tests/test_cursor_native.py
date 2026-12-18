"""Keyless Cursor provider contracts through the built CLI and private tmux."""
import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
import uuid

REPO = Path(__file__).resolve().parents[1]
HGS = Path(os.environ.get("HGS_TEST_BIN", REPO / "target/debug/hgs")).resolve()
TMUX = shutil.which("tmux")


@unittest.skipUnless(HGS.is_file() and TMUX, "Build hgs locally and provide tmux")
class CursorNative(unittest.TestCase):
    def setUp(self):
        cache = REPO / ".cache"
        cache.mkdir(exist_ok=True)
        self.temp = tempfile.TemporaryDirectory(prefix="c-", dir=cache)
        self.root = Path(self.temp.name)
        self.home = self.root / "home"
        self.bin = self.home / ".local/bin"
        self.bin.mkdir(parents=True)
        self.project = self.root / "project"
        self.project.mkdir()
        self.config = self.root / "config"
        self.config.mkdir()
        self.log = self.root / "frames.jsonl"
        self.env = {k: v for k, v in os.environ.items() if not k.startswith(("HGS_", "CURSOR_", "GROK_", "XAI_", "CODEX_", "CLAUDE_", "KIMI_", "ANTHROPIC_", "OPENAI_")) and k not in ("TMUX", "TMUX_PANE")}
        self.env.update(HOME=str(self.home), HGS_CONFIG_DIR=str(self.config),
                        HGS_STATE_DIR=str(self.root / "state"), HGS_SELF="fixture", HGS_TAB="0", HGS_PEERS="",
                        SHELL="/bin/sh", CURSOR_FIXTURE_LOG=str(self.log),
                        CURSOR_API_KEY="fixture", XAI_API_KEY="fixture", GROK_API_KEY="fixture", GROK_BUILD_API_KEY="fixture",
                        PATH=str(self.bin) + os.pathsep + os.defpath)
        for key in ("XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME", "XDG_STATE_HOME"):
            path = self.root / key.lower()
            path.mkdir()
            self.env[key] = str(path)
        self.script("tmux", "exec " + shlex.join([TMUX, "-S", str(self.root / "s"), "-f", "/dev/null"]) + ' "$@"\n')
        self.script("cursor-agent", "exec " + shlex.join([sys.executable, str(REPO / "tests/fixtures/cursor_agent.py")]) + ' "$@"\n')
        # Discovery of unrelated providers can never launch the owner's CLIs.
        for name in ("opencode", "codex", "claude", "kimi", "qwen", "hermes", "agy", "dsh", "ssh", "security"):
            self.script(name, "exit 99\n")
        self.name = "cursor/project/fixture"

    def script(self, name, body):
        path = self.bin / name
        path.write_text("#!/bin/sh\n" + body)
        path.chmod(0o755)

    def tearDown(self):
        # tmux can return before the pane's supervisor finishes its final
        # journal write. Wait for these exact private pane births before
        # removing the fixture directory; never signal a discovered PID.
        panes = subprocess.run([self.bin / "tmux", "list-panes", "-a", "-F", "#{pane_pid}"],
                               env=self.env, cwd=self.root, capture_output=True, text=True, timeout=10)
        def birth(pid):
            value = subprocess.run(["/bin/ps", "-p", pid, "-o", "lstart="],
                                   capture_output=True, text=True, timeout=5)
            return value.stdout.strip() if value.returncode == 0 else ""
        originals = {pid: birth(pid) for pid in panes.stdout.splitlines() if pid.isdigit()}
        subprocess.run([self.bin / "tmux", "kill-server"], env=self.env, cwd=self.root, capture_output=True, timeout=10)
        deadline = time.monotonic() + 10
        while any(stamp and birth(pid) == stamp for pid, stamp in originals.items()):
            if time.monotonic() >= deadline:
                self.fail("Private fixture supervisor did not settle; retained " + str(self.root))
            time.sleep(.05)
        self.temp.cleanup()

    def call(self, *args, data=None, ok=True):
        result = subprocess.run([HGS, *args], env=self.env, cwd=self.project, input=None if data is None else json.dumps(data),
                                text=True, capture_output=True, timeout=25)
        self.assertEqual(result.returncode == 0, ok, (args, result.stdout, result.stderr))
        return result

    def inspect(self):
        return json.loads(self.call("inspect", self.name, "--skip-processes").stdout)

    def until(self, condition):
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            row = self.inspect()
            if condition(row):
                return row
            time.sleep(.05)
        self.fail("Cursor did not reach expected state: " + json.dumps(row))

    def launch(self):
        self.call("cursor", str(self.project), "--new", "-n", "fixture", "-d", "--account", "native-cursor")
        return self.until(lambda r: r.get("cursor_transport") == "cursor_acp" and r.get("model") == "fixture-model")

    def send(self, text, row=None, request=None):
        row = row or self.inspect()
        request = request or dict(request_id=str(uuid.uuid4()), expected_run_id=row["run_id"],
                                 expected_conversation_id=row["conversation_id"], text=text)
        return self.call("send", self.name, "--json", data=request), request

    def frames(self):
        return [json.loads(line) for line in self.log.read_text().splitlines()] if self.log.exists() else []

    def answer(self, row, card, option, ok=True, text=""):
        request = dict(request_id=str(uuid.uuid4()), expected_run_id=row["run_id"], expected_conversation_id=row["conversation_id"],
                       question_id=card["question_id"], expected_question_hash=card["question_hash"],
                       answers=[dict(question_id=card["questions"][0]["id"], selected_option_ids=option if isinstance(option, list) else [option], text=text, skip=False)])
        return self.call("answer", self.name, "--json", data=request, ok=ok), request

    def test_native_account_is_separate_and_never_imports_credentials(self):
        rows = json.loads(self.call("account", "ls", "--provider", "cursor").stdout)["profiles"]
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]["id"], "native-cursor")
        self.assertEqual(rows[0]["provider"], "cursor")
        self.assertTrue(rows[0]["installed"])
        self.assertFalse(rows[0]["portable"])
        self.assertFalse(rows[0]["permission_mode_supported"])
        self.assertEqual(rows[0]["model_options"], [])
        self.call("account", "add", "copied", "--provider", "cursor", ok=False)
        self.call("account", "permissions", "native-cursor", "--mode", "bypass", ok=False)
        self.call("account", "login", "native-cursor")
        self.assertFalse(self.log.exists(), "account discovery/login must not start ACP")
        usage = json.loads(self.call("account", "inspect", "native-cursor").stdout)
        self.assertEqual(usage["auth_status"], "signed_in")
        self.assertEqual(usage["windows"], [])
        self.assertEqual((self.root / "account-calls").read_text().splitlines(), ["whoami"])
        models = json.loads(self.call("account", "model-settings", "native-cursor").stdout)
        self.assertEqual(models["models"], [])
        self.assertTrue(models["catalog_unavailable"])
        self.assertFalse(models["effort_supported"])
        self.assertFalse((self.home / ".grok").exists())
        self.assertFalse((self.home / ".cursor").exists())

    def test_unified_usage_follows_the_program_dialect_and_exposes_only_display_fields(self):
        self.env["CURSOR_FIXTURE_DIALECT"] = "grok"
        self.script("grok", (self.bin / "cursor-agent").read_text())
        listing = self.call("account", "ls", "--provider", "cursor")
        self.assertFalse((self.root / "account-calls").exists())
        self.assertNotIn("first@example.com", listing.stdout)
        for profile in ("native-cursor", "native-grok"):
            result = self.call("account", "inspect", profile, "--refresh")
            data = json.loads(result.stdout)
            self.assertEqual((data["id"], data["provider"], data["status"], data["auth_status"]),
                             (profile, "cursor", "ok", "signed_in"))
            self.assertEqual(data["identity"], {"email": "first@example.com", "plan": "Example Pro"})
            self.assertEqual(data["windows"], [dict(id="grok", label="Monthly", used_percent=37.25,
                                                     resets_at=1893456000, window_minutes=None)])
            for private in ("userId", "123456789", "payAsYouGo", "fixture-private"):
                self.assertNotIn(private, result.stdout + result.stderr)
        self.assertFalse(self.log.exists(), "inspection must not start ACP")

    def test_grok_usage_requires_a_stable_sign_in_and_survives_service_failures(self):
        self.env["CURSOR_FIXTURE_DIALECT"] = "grok"
        calls = self.root / "account-calls"
        for scenario in ("out", "offline", "malformed", "partial", "switch", "switch-offline", "logout", "changed-id"):
            with self.subTest(scenario=scenario):
                calls.unlink(missing_ok=True)
                self.env["CURSOR_FIXTURE_ACCOUNT"] = scenario
                result = self.call("account", "inspect", "native-cursor", "--refresh")
                data = json.loads(result.stdout)
                self.assertEqual(data["windows"], [])
                for private in ("userId", "123456789", "987654321", "fixture-private"):
                    self.assertNotIn(private, result.stdout + result.stderr)
                expected = ["whoami"] if scenario == "out" else ["whoami", "usage", "whoami"]
                self.assertEqual(calls.read_text().splitlines(), expected)
                if scenario in ("out", "logout"):
                    self.assertEqual(data["identity"], {})
                    self.assertEqual((data["status"], data["auth_status"]), ("signed_out", "signed_out"))
                else:
                    address = "second@example.com" if scenario in ("switch", "switch-offline") else "first@example.com"
                    self.assertEqual(data["identity"], {"email": address})
                    self.assertEqual((data["status"], data["auth_status"]), ("unavailable", "signed_in"))

    def test_launch_followup_activity_permissions_questions_and_stop(self):
        row = self.launch()
        self.assertTrue(row["tracked"])
        self.assertEqual(row["agent"], "cursor")
        self.assertEqual(row["model"], "fixture-model")
        self.assertFalse(row["attachments_supported"])
        self.send("permission", row)
        pending = self.until(lambda r: bool(r.get("pending_questions")))
        card = pending["pending_questions"][0]
        self.assertTrue(card["approval_choices"])
        self.assertEqual([o["label"] for o in card["questions"][0]["options"]], ["Allow once", "Deny"])
        self.assertFalse(any(f.get("id") == 71 and "result" in f for f in self.frames()))
        self.answer(pending, dict(card, question_hash="stale"), "choice_0", ok=False)
        _, request = self.answer(pending, card, "choice_0")
        done = self.until(lambda r: r.get("phase") == "idle" and "Permission answered" in r.get("last_message", ""))
        self.call("answer", self.name, "--json", data=request)
        self.assertEqual(sum(f.get("id") == 71 and "result" in f for f in self.frames()), 1)
        self.assertTrue(any(e.get("type") == "PreToolUse" for e in done["events"]))
        self.assertTrue(any(e.get("type") == "PostToolUse" for e in done["events"]))
        self.send("question")
        pending = self.until(lambda r: bool(r.get("pending_questions")))
        self.answer(pending, pending["pending_questions"][0], "opt_0_0")
        self.until(lambda r: r.get("phase") == "idle")
        _, request = self.send("follow-up")
        self.until(lambda r: "follow-up" in r.get("last_message", ""))
        self.send("follow-up", request=request)
        self.assertEqual(sum(f.get("method") == "session/prompt" and f["params"]["prompt"][0]["text"] == "follow-up" for f in self.frames()), 1)
        self.send("wait")
        busy = self.until(lambda r: r.get("phase") == "working")
        self.call("interrupt", self.name, "--json", data=dict(request_id=str(uuid.uuid4()), expected_run_id=busy["run_id"],
                  expected_conversation_id=busy["conversation_id"], expected_turn_started=busy["turn_started"]))
        self.until(lambda r: r.get("phase") == "interrupted")
        self.assertEqual(sum(f.get("method") == "session/cancel" for f in self.frames()), 1)

    def test_cursor_multiple_answers_use_native_ids(self):
        row = self.launch()
        self.send("multiple", row)
        pending = self.until(lambda r: bool(r.get("pending_questions")))
        card = pending["pending_questions"][0]
        self.assertTrue(card["questions"][0]["multi_select"])
        self.answer(pending, card, ["opt_0_0", "opt_0_1"])
        self.until(lambda r: "Question answered" in r.get("last_message", ""))

    def test_grok_uses_its_own_program_even_when_cursor_is_installed(self):
        self.script("grok", "export CURSOR_FIXTURE_DIALECT=grok\n" + (self.bin / "cursor-agent").read_text())
        rows = json.loads(self.call("account", "ls", "--provider", "cursor").stdout)["profiles"]
        self.assertEqual({row["id"] for row in rows}, {"native-cursor", "native-grok"})
        self.assertEqual(json.loads(self.call("account", "inspect", "native-grok").stdout)["auth_status"], "signed_in")
        self.call("account", "default", "native-grok")
        self.call("cursor", str(self.project), "--new", "-n", "fixture", "-d", "--", "--model", "fixture-model")
        row = self.until(lambda r: r.get("cursor_transport") == "cursor_acp")
        usage = json.loads(self.call("account", "inspect", "--session", self.name, "--refresh").stdout)
        self.assertEqual((usage["id"], usage["run_id"]), ("native-grok", row["run_id"]))
        self.assertEqual(usage["windows"][0]["used_percent"], 37.25)
        for text, option, other in [("question", "opt_0_0", ""), ("other", [], "Purple")]:
            self.send(text, row)
            pending = self.until(lambda r: bool(r.get("pending_questions")))
            self.answer(pending, pending["pending_questions"][0], option, text=other)
            self.until(lambda r: r.get("phase") == "idle" and "Question answered" in r.get("last_message", ""))
        self.call("pause", self.name)
        self.call("account", "default", "native-cursor")
        self.call("resume", self.name, "-d")
        resumed = self.until(lambda r: r.get("cursor_transport") == "cursor_acp" and r["run_id"] != row["run_id"])
        self.assertEqual(resumed["conversation_id"], row["conversation_id"])
        self.send("other", resumed)
        pending = self.until(lambda r: bool(r.get("pending_questions")))
        self.answer(pending, pending["pending_questions"][0], [], text="Purple")
        self.until(lambda r: r.get("phase") == "idle" and "Question answered" in r.get("last_message", ""))

    def test_models_are_scoped_to_the_reporting_cli_and_explicit_choice_wins(self):
        self.launch()
        models = json.loads(self.call("account", "model-settings", "native-cursor").stdout)
        self.assertEqual([m["id"] for m in models["models"]], ["fixture-model"])
        self.assertFalse(models["effort_supported"])
        self.call("account", "model-defaults", "native-cursor", "--model", "unknown", ok=False)
        self.call("account", "model-defaults", "native-cursor", "--model", "fixture-model")
        self.assertEqual(json.loads(self.call("account", "model-settings", "native-grok").stdout)["models"], [])
        args = ["cursor", str(self.project), "--new", "-n", "another", "-d", "--dry-run"]
        self.assertIn("fixture-model", self.call(*args).stdout)
        self.assertNotIn("fixture-model", self.call(*args, "--", "--model=auto").stdout)
        self.call(*args, "--", "--zerus-terminal", "--api-key=fixture", ok=False)

    def test_denial_uses_the_current_card_and_exact_native_choice(self):
        row = self.launch()
        self.send("permission-deny", row)
        pending = self.until(lambda r: bool(r.get("pending_questions")))
        card = pending["pending_questions"][0]
        self.assertTrue(card["approval"] and card["approval_choices"])
        choices = card["questions"][0]["options"]
        self.assertEqual([o["label"] for o in choices], ["Allow once", "Deny"])
        for invalid in ("allow", "deny", "choice_1"):
            self.answer(pending, card, invalid, ok=False)
        self.assertFalse(any(f.get("id") == 71 and "result" in f for f in self.frames()))
        _, request = self.answer(pending, card, choices[1]["id"])
        self.until(lambda r: r.get("phase") == "idle" and "Permission denied" in r.get("last_message", ""))
        self.call("answer", self.name, "--json", data=request)
        replies = [f["result"]["outcome"] for f in self.frames() if f.get("id") == 71 and "result" in f]
        self.assertEqual(replies, [dict(outcome="selected", optionId="deny")])

    def test_legacy_cli_falls_back_to_terminal_without_invented_flags(self):
        self.env["CURSOR_FIXTURE_DIALECT"] = "legacy"
        self.call("cursor", str(self.project), "--new", "-n", "fixture", "-d")
        row = self.until(lambda r: r.get("cursor_transport") == "terminal")
        self.assertIn("2026.12.10", row["cursor_version"])
        self.assertFalse(row["cursor_message_can_send"])
        self.assertIn("Terminal", row["cursor_reason"])
        self.assertFalse(self.frames())

    def test_guarded_send_selects_the_live_cursor_among_shared_labels(self):
        row = self.launch()
        # A second saved holder makes the label alone ambiguous. The request
        # must still select the live provider and keep its submission receipt.
        sessions = self.root / "state" / "sessions"
        sessions.mkdir(mode=0o700, exist_ok=True)
        twin = dict(version=1, name=self.name, agent="cursor", layout="id",
                    session_id=str(uuid.uuid4()), run_id=str(uuid.uuid4()),
                    conversation_id=str(uuid.uuid4()), cwd=str(self.project), launch_dir=str(self.project))
        path = sessions / (twin["session_id"] + ".json")
        path.write_text(json.dumps(twin) + "\n")
        path.chmod(0o600)
        ambiguous = self.call("inspect", self.name, "--json", ok=False)
        self.assertEqual(ambiguous.returncode, 5)
        self.assertEqual(json.loads(ambiguous.stdout)["total"], 2)
        sent, request = self.send("selected prompt", row)
        replay, _ = self.send("", row, request)
        self.assertEqual(json.loads(sent.stdout), json.loads(replay.stdout))
        self.assertEqual(sum(f.get("method") == "session/prompt" for f in self.frames()), 1)
        self.assertEqual(json.loads(path.read_text()), twin)

    def test_wrong_identity_disconnect_and_replay_are_not_redirected(self):
        row = self.launch()
        bad = dict(request_id=str(uuid.uuid4()), expected_run_id=row["run_id"],
                   expected_conversation_id=str(uuid.uuid4()), text="wrong target")
        self.call("send", self.name, "--json", data=bad, ok=False)
        self.assertFalse(any(f.get("method") == "session/prompt" for f in self.frames()))
        bad["expected_conversation_id"] = ""
        self.call("send", self.name, "--json", data=bad, ok=False)
        _, request = self.send("disconnect", row)
        self.until(lambda r: r.get("cursor_transport") == "closed")
        # The receipt is about delivery to this original process, never a new one.
        self.call("send", self.name, "--json", data=request)
        self.assertEqual(sum(f.get("method") == "session/prompt" for f in self.frames()), 1)

    def test_resume_keeps_exact_conversation_and_does_not_replay_prompt(self):
        first = self.launch()
        self.send("saved prompt")
        self.until(lambda r: r.get("phase") == "idle" and bool(r.get("last_message")))
        self.call("pause", self.name)
        self.call("resume", self.name, "-d")
        resumed = self.until(lambda r: r.get("cursor_transport") == "cursor_acp" and r["run_id"] != first["run_id"])
        self.assertEqual(resumed["conversation_id"], first["conversation_id"])
        self.assertEqual(sum(f.get("method") == "session/prompt" for f in self.frames()), 1)
        loads = [f for f in self.frames() if f.get("method") == "session/load"]
        self.assertEqual(loads[-1]["params"]["sessionId"], first["conversation_id"])
        self.send("after resume", resumed)
        self.until(lambda r: "after resume" in r.get("last_message", ""))
        self.call("pause", self.name)
        self.call("archive", self.name)
        archives = list((self.root / "state/archives").glob("*.json"))
        self.assertEqual(len(archives), 1)
        archived = json.loads(archives[0].read_text())
        self.call("resume", self.name, "--archive", archived["archive_id"], "-d")
        restored = self.until(lambda r: r.get("cursor_transport") == "cursor_acp" and not archives[0].exists())
        self.assertEqual(restored["conversation_id"], first["conversation_id"])
        self.send("after restore", restored)
        self.until(lambda r: "after restore" in r.get("last_message", ""))


if __name__ == "__main__":
    unittest.main()
