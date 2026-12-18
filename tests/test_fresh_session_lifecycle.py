"""First-turn lifecycle with real hgs/tmux and private supervised fake agents."""
import json
import subprocess
import sys
import unittest
import uuid

import test_pause


@unittest.skipUnless(test_pause.TMUX, "tmux is required for isolated lifecycle tests")
class FreshLifecycle(test_pause.Harness):
    def setUp(self):
        super().setUp()
        # Use ordinary supported launch arguments. Only this fixture's hooks
        # are withheld, as in a TUI which has not emitted its first event yet.
        before = 'if "--no-hook" in args:'
        self.assertEqual(test_pause.AGENT.count(before), 1)
        source = test_pause.AGENT.replace(before, 'if (home / "hold-hooks").exists():')
        for agent in ("codex", "claude", "kimi"):
            self.script(agent, source)
        (self.root / "hold-hooks").touch()

    def cold(self, agent, tag):
        name = f"{agent}/p/{tag}"
        self.hgs(agent, "p", "-n", tag, "-d")
        self.wait(lambda: self.binding(name).get("pid") not in
                  (None, self.binding(name).get("supervisor", {}).get("pid")))
        record = self.binding(name)
        self.assertIsNone(record["conversation_id"])
        self.assertFalse(record.get("last_event_at"))
        self.assertEqual(record["activity"], "unknown")
        return name, record

    def request(self, record, action):
        return dict(request_id=str(uuid.uuid4()), action=action,
                    expected_run_id=record["run_id"], expected_conversation_id="")

    def scoped(self, name, request):
        result = subprocess.run([str(test_pause.HGS), "session-action", name, "--json"],
                                input=json.dumps(request), env=self.env,
                                text=True, capture_output=True, timeout=20)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        return json.loads(result.stdout)

    def test_clean_codex_exit_before_any_hook_keeps_a_nonrestorable_archive(self):
        name, original = self.cold("codex", "early-exit")
        self.t("send-keys", "-t", "=" + name + ":", "quiet-exit", "Enter")
        test_pause.Archive.wait_stopped(self, name)
        rows = test_pause.Archive.rows(self, name)
        self.assertEqual(len(rows), 1)
        row = rows[0]
        self.assertEqual(row["state"], "archived")
        self.assertEqual(row["session_id"], original["session_id"])
        self.assertEqual(row["run_id"], original["run_id"])
        self.assertFalse(row.get("conversation_id"))
        self.assertFalse(row["resumable"])
        self.assertNotIn("restore", row["allowed_actions"])
        self.assertIn("before its first message", row["action_reasons"]["restore"])
        self.assertFalse(self.binding(name))
        self.hgs("resume", name, "--archive", row["archive_id"], "-d", rc=1)
        self.assertEqual(test_pause.Archive.rows(self, name)[0]["archive_id"], row["archive_id"])

    def test_an_unconfirmed_crash_or_another_agent_does_not_create_an_archive(self):
        for agent, command in (("codex", "crash"), ("claude", "quiet-exit"), ("kimi", "quiet-exit")):
            with self.subTest(agent=agent):
                name, original = self.cold(agent, "early-exit")
                self.t("send-keys", "-t", "=" + name + ":", command, "Enter")
                test_pause.Archive.wait_stopped(self, name)
                self.assertEqual(test_pause.Archive.rows(self, name), [])
                self.assertEqual(self.binding(name)["run_id"], original["run_id"])

    def test_only_the_supervised_codex_can_supply_a_missing_conversation_at_exit(self):
        name, original = self.cold("codex", "foreign-end")
        foreign = str(uuid.uuid4())
        self.send_event(name, "SessionEnd", session_id=foreign, reason="other",
                        cwd=str(self.project), transcript_path=str(self.root / f"rollout-{foreign}.jsonl"))
        self.assertIsNone(self.binding(name)["conversation_id"])
        self.assertNotIn("session_end", self.binding(name))
        self.assertEqual(self.binding(name)["run_id"], original["run_id"])

    def test_early_exit_archive_retries_after_a_publication_failure(self):
        name, original = self.cold("codex", "interrupted-archive")
        blocked = self.root / "state" / "archives"
        blocked.write_text("blocked archive directory")
        self.t("send-keys", "-t", "=" + name + ":", "quiet-exit", "Enter")
        test_pause.Archive.wait_stopped(self, name)
        pending = self.binding(name)
        self.assertEqual(pending["run_id"], original["run_id"])
        self.assertEqual(pending["completion_reason"], "exit_before_first_message")
        blocked.unlink()
        self.hgs("ls", "--local", "--json", "--no-archives")
        if sys.platform in ("darwin", "linux"):
            # The resident worker can finish on either side of the first
            # display response. Observe its retry before any further command.
            def settled():
                try:
                    return any(blocked.glob("*.json")) and not self.binding(name)
                except FileNotFoundError:
                    # The worker unlinked the binding between glob and read.
                    return False

            self.wait(settled)
            archives = list(blocked.glob("*.json"))
            self.assertEqual(len(archives), 1)
            saved = json.loads(archives[0].read_bytes())
            for key in ("name", "session_id", "run_id", "completion_reason"):
                self.assertEqual(saved[key], pending[key], key)
        rows = test_pause.Archive.rows(self, name)
        self.assertEqual([(row["state"], row["run_id"]) for row in rows],
                         [("archived", original["run_id"])])
        self.assertFalse(self.binding(name))

    def test_pause_before_any_native_event_keeps_the_original_binding(self):
        for agent in ("codex", "claude", "kimi"):
            with self.subTest(agent=agent):
                name, original = self.cold(agent, "fresh-pause")
                request = self.request(original, "pause")
                result = self.scoped(name, request)
                self.assertEqual(result["status"], "completed", result)
                paused = self.binding(name)
                self.assertEqual(paused["run_id"], original["run_id"])
                self.assertIsNone(paused["conversation_id"])
                self.assertTrue(paused["paused"])
                self.assertFalse(paused.get("last_event_at"))
                self.assertEqual(self.scoped(name, request), result)
                terminal = subprocess.run([str(self.bin / "tmux"), "has-session", "-t", "=" + name],
                                          env=self.env, capture_output=True)
                self.assertNotEqual(terminal.returncode, 0)
                self.assertTrue(self.project.is_dir())

    def test_terminate_without_a_first_event_archives_once_and_keeps_the_folder(self):
        name, original = self.cold("codex", "fresh-terminate")
        request = self.request(original, "terminate")
        result = self.scoped(name, request)
        self.assertEqual(result["status"], "completed", result)
        self.assertEqual(result["run_id"], original["run_id"])
        self.assertEqual(result["conversation_id"], "")
        archive = self.root / "state/archives" / (result["result_target"]["archive_id"] + ".json")
        before = archive.read_bytes()
        archived = json.loads(before)
        self.assertEqual(archived["run_id"], original["run_id"])
        self.assertIsNone(archived["conversation_id"])
        self.assertFalse(self.binding(name))
        self.assertEqual(self.scoped(name, request), result)
        self.assertEqual(archive.read_bytes(), before)
        self.assertEqual(len(list((self.root / "state/archives").glob("*.json"))), 1)
        self.assertTrue(self.project.is_dir())
        self.assertFalse((self.project / ".git").exists())

    def test_a_first_native_event_refuses_the_old_empty_binding_before_any_stop(self):
        name, original = self.cold("codex", "first-event-race")
        conversation = str(uuid.uuid4())
        history = self.root / "history" / (conversation + ".jsonl")
        history.parent.mkdir(exist_ok=True)
        history.write_text(json.dumps({"session_id": conversation}) + "\n")
        self.send_event(name, "SessionStart", session_id=conversation, source="startup",
                        cwd=str(self.project), transcript_path=str(history))
        self.assertEqual(self.binding(name)["conversation_id"], conversation)
        for action in ("pause", "terminate"):
            result = self.scoped(name, self.request(original, action))
            self.assertEqual(result["status"], "failed", result)
            after = self.binding(name)
            self.assertEqual((after["pid"], after["process_start"]),
                             (original["pid"], original["process_start"]))
            self.t("has-session", "-t", "=" + name)
        self.assertTrue(self.project.is_dir())

    def test_plain_pause_accepts_the_original_unconfirmed_fresh_run(self):
        name, original = self.cold("codex", "plain-pause")
        self.hgs("pause", name)
        paused = self.binding(name)
        self.assertTrue(paused["paused"])
        self.assertEqual(paused["run_id"], original["run_id"])
        self.assertIsNone(paused["conversation_id"])

    def test_a_launch_prompt_is_not_treated_as_a_pre_input_idle_session(self):
        name = "codex/p/launch-prompt"
        self.hgs("codex", "p", "-n", "launch-prompt", "-d", "--", "Original launch prompt")
        self.wait(lambda: self.binding(name).get("pid") not in
                  (None, self.binding(name).get("supervisor", {}).get("pid")))
        original = self.binding(name)
        self.assertIsNone(original["conversation_id"])
        result = self.scoped(name, self.request(original, "pause"))
        self.assertEqual(result["status"], "failed", result)
        self.t("has-session", "-t", "=" + name)
        self.assertEqual(self.binding(name)["pid"], original["pid"])


if __name__ == "__main__":
    unittest.main()
