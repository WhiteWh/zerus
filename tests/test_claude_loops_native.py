"""Claude-owned schedules through the real hgs hooks and a private loopback model."""
from http.server import ThreadingHTTPServer
from itertools import count
import json
import os
import re
import shlex
import subprocess
import threading
import time
import unittest
from urllib.parse import urlsplit

import model_api_fixture as api
import test_pause

CLAUDE = os.environ.get("HGS_CLAUDE_TEST_BIN")


@unittest.skipUnless(CLAUDE and test_pause.TMUX, "Set HGS_CLAUDE_TEST_BIN for isolated native loop coverage")
class NativeClaudeLoops(unittest.TestCase):
    tearDown = test_pause.Harness.tearDown
    remove_fixture_root = test_pause.Harness.remove_fixture_root
    script = test_pause.Harness.script
    hgs = test_pause.Harness.hgs
    binding = test_pause.Harness.binding
    tmux = test_pause.Harness.t

    def setUp(self):
        test_pause.Harness.setUp(self)
        self.name = "claude/p/loops"
        self.operation = None
        self.completed = "startup"
        self.lock = threading.Lock()
        serial = count()
        fixture = self

        class Loopback(api.Handler):
            def do_POST(self):
                body = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or "{}")
                path = urlsplit(self.path).path
                if path.endswith("/count_tokens"):
                    return self.reply(200, {"input_tokens": 100})
                if not path.endswith("/messages"):
                    return self.reply(200, {})
                tools = {tool.get("name") for tool in body.get("tools", [])}
                with fixture.lock:
                    answer = ("text", "Fixture loop stage " + fixture.completed)
                    if fixture.operation and fixture.operation[1] in tools:
                        fixture.completed, tool, fields = fixture.operation
                        fixture.operation = None
                        answer = ("tool", tool, fields)
                reply = api.anthropic_message(body, answer, next(serial))
                if body.get("stream"):
                    return self.stream(api.anthropic_events(reply))
                return self.reply(200, reply)

        server = ThreadingHTTPServer(("127.0.0.1", 0), Loopback)
        worker = threading.Thread(target=server.serve_forever, daemon=True)
        worker.start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        self.env = {k: v for k, v in self.env.items() if not k.startswith(("ANTHROPIC_", "CLAUDE", "XDG_"))}
        self.env.update(
            ANTHROPIC_API_KEY="fixture-key",
            ANTHROPIC_BASE_URL=f"http://127.0.0.1:{server.server_port}",
            CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1",
            CLAUDE_CODE_DISABLE_OFFICIAL_MARKETPLACE_AUTOINSTALL="1",
            DISABLE_AUTOUPDATER="1", ENABLE_TOOL_SEARCH="false",
            TERM="xterm-256color", NO_PROXY="127.0.0.1,localhost",
        )
        self.script("claude", "#!/bin/sh\nexec " + shlex.quote(CLAUDE) + ' "$@"\n')
        trusted = {"hasTrustDialogAccepted": True, "hasCompletedProjectOnboarding": True}
        (self.root / ".claude.json").write_text(json.dumps({
            "hasCompletedOnboarding": True, "hasSeenAutoDefaultNudge": True, "theme": "dark",
            "customApiKeyResponses": {"approved": ["fixture-key"], "rejected": []},
            "projects": {str(self.project): trusted, str(self.project.resolve()): trusted},
        }))
        (self.root / ".claude").mkdir(exist_ok=True)
        (self.root / ".claude/settings.json").write_text(json.dumps({"permissions": {"allow": [
            "CronCreate", "CronList", "CronDelete", "ScheduleWakeup",
        ]}}))

    def wait_for(self, read, name):
        until = time.monotonic() + 20
        while time.monotonic() < until:
            if seen := read():
                return seen
            time.sleep(0.15)
        self.fail(f"No {name}\n" + self.screen() + "\n" + repr(self.binding(self.name)))

    def screen(self):
        pane = self.binding(self.name).get("pane")
        try:
            return self.tmux("capture-pane", "-p", "-t", pane) if pane else ""
        except subprocess.CalledProcessError as error:
            return error.stderr

    def turn(self, tag, prompt, tool, fields):
        self.wait_for(lambda: re.search(r"(?m)^❯\s*$", self.screen()), "blank private prompt")
        pane = self.binding(self.name)["pane"]
        with self.lock:
            self.operation = (tag, tool, fields)
        self.tmux("send-keys", "-t", pane, "-l", "--", prompt)
        time.sleep(0.25)
        self.tmux("send-keys", "-t", pane, "Enter")
        def stopped():
            row = json.loads(self.hgs("inspect", self.name))
            return row if row.get("phase") == "idle" and row.get("last_message") == "Fixture loop stage " + tag else None
        return self.wait_for(stopped, tag + " Stop hook")

    def test_two_fixed_jobs_and_exact_dynamic_cancellation(self):
        self.hgs("claude", "p", "-n", "loops", "-d", "--", "--permission-mode", "default")
        self.wait_for(lambda: self.binding(self.name).get("conversation_id"), "native SessionStart")
        self.turn("fixed", "/loop 12h fixture fixed", "CronCreate",
                  {"cron": "17 3,15 * * *", "prompt": "fixture fixed", "recurring": True, "durable": False})
        self.turn("durable", "/loop 12h fixture durable", "CronCreate",
                  {"cron": "23 4,16 * * *", "prompt": "fixture durable", "recurring": True, "durable": True})
        created = self.turn("dynamic", "/loop fixture dynamic", "ScheduleWakeup",
                            {"delaySeconds": 600, "reason": "fixture", "prompt": "fixture dynamic", "noop": False})
        self.assertEqual(sorted(job["mode"] for job in created["claude_loops"]), ["dynamic_wakeup", "fixed", "fixed"])
        # Ask Claude for its complete inventory so every checked timestamp
        # comes from the current native scheduler, even between hook samples.
        state = self.turn("listed", "List the fixture loops", "CronList", {})
        native_file = self.project / ".claude/scheduled_tasks.json"
        saved_schedule = native_file.read_bytes()
        jobs = state["claude_loops"]
        self.assertEqual({(job["id"], job["mode"]) for job in jobs},
                         {(job["id"], job["mode"]) for job in created["claude_loops"]})
        self.assertTrue(all(isinstance(job["next_at"], (int, float)) and job["next_at"] > time.time() for job in jobs),
                        repr((jobs, self.binding(self.name).get("claude_loop_evidence"))))
        listed = next(row for row in json.loads(self.hgs("ls", "--local", "--json"))["sessions"] if row["name"] == self.name)
        self.assertEqual(listed["schedules"], {"count": 3, "next_at": min(job["next_at"] for job in jobs)})
        wakeup = next(job["id"] for job in jobs if job["mode"] == "dynamic_wakeup")
        # The fixture person types the instruction. Zerus only reads the result.
        remaining = self.turn("cancelled", "Ask Claude to cancel job " + wakeup, "CronDelete", {"id": wakeup})
        self.assertEqual(remaining["run_id"], state["run_id"])
        self.assertEqual(remaining["conversation_id"], state["conversation_id"])
        self.assertEqual(remaining["claude_loops"], [job for job in jobs if job["id"] != wakeup])
        self.assertEqual(native_file.read_bytes(), saved_schedule)
