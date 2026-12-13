"""Claude's background jobs over a private tmux socket; never real user sessions."""
import hashlib, json, os, signal, subprocess, sys, time, unittest, uuid
from concurrent.futures import ThreadPoolExecutor
import hook_caller_fixtures
import test_input

# Claude's background process runs the hook; it descends from no session's agent,
# and neither does this test process.
BACKGROUND = os.getpid()


class BackgroundContinuation(unittest.TestCase):
    """Claude runs background jobs in processes that inherited the run token of
    whichever session started Claude's background service; a job's hooks belong
    to the session whose agent window moved it to the background."""
    write_record = test_input.InputTransport.write_record
    tmux = test_input.InputTransport.tmux
    wait_for = test_input.InputTransport.wait_for
    script = test_input.InputTransport.script
    screen = test_input.InputTransport.screen
    received = test_input.InputTransport.received
    tearDown = test_input.InputTransport.tearDown

    def setUp(self):
        test_input.InputTransport.setUp(self, agent_name="claude")
        self.record.update(agent="claude", agent_home=str(self.root / ".claude"), transcript=self.transcript(self.conversation_id))
        self.write_record()
        # The session sent to the background: its pane now shows the background job.
        name = "claude/meadow"
        target = "=" + name + ":"
        self.tmux("new-session", "-d", "-s", name, "-x", "100", "-y", "30", "sleep", "600")
        pid = int(self.tmux("display-message", "-p", "-t", target, "#{pane_pid}"))
        start = subprocess.check_output(["ps", "-p", str(pid), "-o", "lstart="],
                                        env=dict(self.env, LC_ALL="C", TZ="UTC"), text=True).strip()
        self.other = dict(version=1, name=name, agent="claude", agent_home=str(self.root / ".claude"), run_id=str(uuid.uuid4()),
                          conversation_id=str(uuid.uuid4()), pid=pid, process_start=start,
                          pane=self.tmux("display-message", "-p", "-t", target, "#{pane_id}").strip(),
                          activity="busy", phase="input", main_done=False, active_tools={}, subagents={},
                          prompt="Previous request", last_message="Previous answer",
                          last_event_at=time.time(), created=time.time())
        self.other["transcript"] = self.transcript(self.other["conversation_id"])
        self.tmux("set-option", "-t", target, "@hgs_run", self.other["run_id"])
        self.other_path = self.state / (hashlib.sha256(name.encode()).hexdigest() + ".json")
        self.other_path.write_text(json.dumps(self.other))
        self.job = str(uuid.uuid4())

    def registry(self, pid, **entry):
        """Claude's session registry entry for a live Claude process."""
        path = self.root / ".claude/sessions" / f"{pid}.json"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(dict(entry, pid=pid)))

    def background(self, conversation, window=None, *, pid=BACKGROUND):
        """The job runs `conversation`; `window` is the agent that moved it there."""
        self.registry(pid, kind="bg", sessionId=conversation, jobId=self.job)
        if window:
            self.registry(window["pid"], kind="interactive", sessionId=window["conversation_id"], parkedJobId=self.job)

    def transcript(self, conversation, continued_in=None, closed=False):
        path = self.root / ".claude/projects/-fixture" / (conversation + ".jsonl")
        path.parent.mkdir(parents=True, exist_ok=True)
        lines = [dict(type="user", uuid=str(uuid.uuid4()), sessionId=conversation,
                      message=dict(role="user", content="Previous request"))]
        if continued_in:
            lines.append(dict(type="continued-in", sessionId=conversation, continuedInSessionId=continued_in))
        if closed:
            # Claude's own bookkeeping after the mark, as when the foreground process exits.
            lines += [dict(type="last-prompt", sessionId=conversation), dict(type="cost-state", sessionId=conversation)]
        path.write_text("".join(json.dumps(line) + "\n" for line in lines))
        return str(path)

    def hook(self, claude=None, expected=0, *, token=None, **event):
        """`claude` is the Claude process that runs the hook; Claude names it
        and the hook's conversation in the hook's environment."""
        token = self.record if token is None else token
        env = dict(self.env, HGS_SESSION=token["name"], HGS_RUN_ID=token["run_id"], HGS_AGENT="claude")
        for variable in ("CLAUDE_PID", "CLAUDE_CODE_SESSION_ID", "CLAUDE_CONFIG_DIR"):
            env.pop(variable, None)
        if claude:
            env.update(CLAUDE_PID=str(claude), CLAUDE_CODE_SESSION_ID=event["session_id"])
        if claude in (None, self.record["pid"], getattr(self, "clear_job_pid", None)):
            result = hook_caller_fixtures.run(self, dict(event, cwd="/fixture"), env)
        else:
            result = subprocess.run([str(test_input.HGS), "__state", "hook"], env=env, input=json.dumps(dict(event, cwd="/fixture")),
                                    text=True, capture_output=True, timeout=12)
        self.assertEqual(result.returncode, expected, result.stderr)

    def saved(self, path):
        return json.loads(path.read_text())

    def cleared(self, name):
        result = subprocess.run([str(test_input.HGS), "inspect", name], env=self.env, text=True, capture_output=True, timeout=12)
        self.assertEqual(result.returncode, 0, result.stderr)
        return sum(event["type"] == "SessionCleared" for event in json.loads(result.stdout)["events"])

    def tool(self, conversation, path, event="PreToolUse"):
        self.hook(BACKGROUND, hook_event_name=event, session_id=conversation, transcript_path=path, tool_name="Bash",
                  tool_use_id="toolu_fixture", tool_input=dict(command="true"))

    def test_a_background_conversation_reports_to_the_session_that_moved_it(self):
        new = str(uuid.uuid4())
        path = self.transcript(new)
        self.transcript(self.other["conversation_id"], continued_in=new)
        self.background(new, window=self.other)
        self.tool(new, path)
        other = self.saved(self.other_path)
        self.assertEqual((other["conversation_id"], other["transcript"]), (new, path))
        self.assertEqual((other["activity"], other["phase"]), ("busy", "tool"))
        # The same conversation goes on: nothing of it is cleared.
        self.assertEqual((other["prompt"], other["last_message"]), ("Previous request", "Previous answer"))
        self.tool(new, path, "PostToolUse")
        self.hook(BACKGROUND, hook_event_name="Stop", session_id=new, transcript_path=path)
        other = self.saved(self.other_path)
        self.assertEqual((other["activity"], other["phase"]), ("idle", "idle"))
        self.assertEqual(self.cleared(self.other["name"]), 0)
        # The session whose token the background process inherited keeps its own conversation.
        own = self.saved(self.record_path)
        self.assertEqual((own["conversation_id"], own["transcript"], own["phase"]),
                         (self.conversation_id, self.record["transcript"], "idle"))
        self.assertEqual(self.cleared(self.name), 0)

    def test_claude_bookkeeping_after_the_mark_keeps_the_continuation(self):
        new = str(uuid.uuid4())
        path = self.transcript(new)
        self.transcript(self.other["conversation_id"], continued_in=new, closed=True)
        self.background(new, window=self.other)
        self.tool(new, path)
        other = self.saved(self.other_path)
        self.assertEqual((other["conversation_id"], other["prompt"]), (new, "Previous request"))

    @unittest.skipUnless(sys.platform in ("linux", "darwin"),
                         "Unix Terminate fence")
    def test_pending_terminate_keeps_background_continuations_on_the_original_binding(self):
        # A background job inherits another session's token. Admission must
        # inspect its actual owner, not just the record named by that token.
        for owner_path, owner in ((self.other_path, self.other), (self.record_path, self.record)):
            for marker in (None, False, "damaged", {"request_id": str(uuid.uuid4())}):
                with self.subTest(owner=owner["name"], marker=marker):
                    self.job = str(uuid.uuid4())
                    new = str(uuid.uuid4())
                    path = self.transcript(new)
                    original = dict(owner, terminating=marker,
                                    transcript=self.transcript(owner["conversation_id"], continued_in=new))
                    owner_path.write_text(json.dumps(original))
                    self.background(new, window=original)
                    before = owner_path.read_bytes()
                    for kind in ("SessionStart", "PreToolUse", "PostToolUse", "Stop", "SessionEnd"):
                        self.hook(BACKGROUND, expected=2 if kind in ("SessionStart", "PreToolUse") else 0,
                                  hook_event_name=kind, session_id=new, transcript_path=path, source="resume")
                        self.assertEqual(owner_path.read_bytes(), before, kind)
                    # Completion from the original held conversation still
                    # commits without adopting a new transcript or identity.
                    self.background(original["conversation_id"], window=original)
                    self.hook(BACKGROUND, hook_event_name="SessionEnd", session_id=original["conversation_id"],
                              transcript_path=path, reason="prompt_input_exit")
                    current = self.saved(owner_path)
                    self.assertEqual(current["session_end"]["reason"], "prompt_input_exit")
                    self.assertEqual(current["session_end"]["conversation_id"], original["conversation_id"])
                    for key in ("terminating", "name", "run_id", "conversation_id", "transcript",
                                "pid", "process_start", "pane"):
                        self.assertEqual(current.get(key), original.get(key), key)
                    # Synthetic data only; reset before the next fixture case.
                    owner_path.write_text(json.dumps(owner))

    def test_only_an_issued_clear_can_rebind_the_session_holding_the_background_job(self):
        self.check_background_clear(expects_start=True)

    def test_a_submitted_clear_cannot_authorize_a_later_background_start(self):
        self.check_background_clear(expects_start=False)

    def check_background_clear(self, *, expects_start):
        self.record.update(prompt="Previous request")
        self.write_record()
        new = str(uuid.uuid4())
        path = self.transcript(new)
        event = dict(hook_event_name="SessionStart", session_id=new, source="clear", transcript_path=path)
        # This stand-in is an independent native-shaped process. It retains
        # the other window's token, as a real Claude background service does.
        job = self.root / "held" / "claude"
        job.parent.mkdir()
        # A hook subprocess can wake pause() with SIGCHLD on macOS.
        # Only the owner's termination below ends this held producer.
        job.write_text(hook_caller_fixtures.scripted_source() + "import signal\nwhile True: signal.pause()\n")
        with subprocess.Popen([sys.executable, str(job)],
                              env=dict(self.env, HGS_RUN_ID=self.other["run_id"])) as process:
            try:
                self.clear_job_pid = process.pid
                socket = hook_caller_fixtures.scripted_path(self.root, self.other["run_id"])
                self.wait_for(socket.exists)
                self.run_background_clear(new, path, event, expects_start=expects_start)
            finally:
                process.terminate()

    def run_background_clear(self, new, path, event, *, expects_start):
        job = self.clear_job_pid
        self.background(new, window=self.record, pid=job)
        self.hook(job, token=self.other, **event)
        self.assertEqual(self.saved(self.record_path)["conversation_id"], self.conversation_id)

        self.background(self.conversation_id, window=self.record, pid=job)
        request = self.prepare_clear()

        if not expects_start:
            # Missing the original hook cannot authorize a later change, even
            # when the same held Claude process emits it.
            result = self.clear_context(request)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(json.loads(result.stdout)["status"], "submitted")
            self.assertEqual(self.received(), b"/clear\r")
            self.background(new, window=self.record, pid=job)
            self.hook(job, token=self.other, **event)
            self.assertEqual(self.saved(self.record_path)["conversation_id"], self.conversation_id)
            return

        child = self.bin / "claude"
        child.write_text(
            "import json, os, pathlib, subprocess\n"
            "env = dict(os.environ, CLAUDE_PID=str(os.getpid()))\n"
            "result = subprocess.run([env['HGS_TEST_BIN'], '__state', 'hook'], "
            "input=env['FIXTURE_HOOK'], env=env, text=True, capture_output=True, timeout=10)\n"
            "pathlib.Path(env['INPUT_FIXTURE'], 'child-hook-result').write_text("
            "json.dumps([result.returncode, result.stderr]))\n"
        )
        child_path = self.root / ".claude" / "projects" / "-child" / f"{new}.jsonl"
        child_path.parent.mkdir()
        child_path.write_text("")
        child_event = dict(event, transcript_path=str(child_path))
        child_env = dict(self.env, HGS_TEST_BIN=str(test_input.HGS), HGS_SESSION=self.name,
                         HGS_RUN_ID=self.run_id, HGS_AGENT="claude", CLAUDE_CODE_SESSION_ID=new,
                         FIXTURE_HOOK=json.dumps(child_event))
        (self.root / "nested-launch.json").write_text(json.dumps(
            dict(argv=[sys.executable, str(child)], env=child_env)))

        with ThreadPoolExecutor(max_workers=1) as workers:
            clear = workers.submit(self.clear_context, request)
            self.wait_for(lambda: self.received().endswith(b"\r") or clear.done())
            if clear.done():
                self.fail(f"Clear ended before its hook: {clear.result()}")
            self.assertEqual(self.received(), b"/clear\r")

            # The child presents the same new conversation while the issued
            # Clear is outstanding. Only the held job can complete it.
            self.background(new, window=self.record, pid=job)
            os.kill(self.record["pid"], signal.SIGUSR2)
            child_result = self.root / "child-hook-result"
            self.wait_for(lambda: child_result.exists() and child_result.stat().st_size > 0)
            code, stderr = self.saved(child_result)
            self.assertEqual(code, 0, stderr)
            pending = self.saved(self.record_path)
            self.assertEqual((pending["conversation_id"], pending["transcript"]),
                             (self.conversation_id, self.record["transcript"]))
            self.assertEqual(pending["clear_context_request"]["request_id"], request["request_id"])

            self.hook(job, token=self.other, **event)
            result = clear.result(timeout=12)

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(json.loads(result.stdout)["status"], "confirmed")
        own = self.saved(self.record_path)
        self.assertEqual((own["run_id"], own["conversation_id"], own["transcript"]), (self.run_id, new, path))
        self.assertNotIn("prompt", own)
        self.assertNotIn("clear_context_request", own)
        self.assertEqual(self.saved(self.other_path)["conversation_id"], self.other["conversation_id"])
        self.hook(job, token=self.other, hook_event_name="PreToolUse", session_id=new,
                  transcript_path=path, tool_name="Bash", tool_use_id="toolu_fixture",
                  tool_input=dict(command="true"))
        own = self.saved(self.record_path)
        self.assertEqual((own["activity"], own["phase"]), ("busy", "tool"))

    def prepare_clear(self):
        rule = "─" * 34

        def frame(text):
            return f"\x1b[2J\x1b[25;1H{rule}\r\n❯ {text}\r\n{rule}\x1b[26;{3 + len(text)}H"

        self.screen(frame(""), "2:25")
        (self.root / "replies").write_text(json.dumps([[b"/clear".hex(), frame("/clear")]]))
        return dict(request_id=str(uuid.uuid4()), expected_run_id=self.run_id,
                    expected_conversation_id=self.conversation_id)

    def clear_context(self, request):
        return subprocess.run([str(test_input.HGS), "clear-context", self.name, "--json"],
                              env=self.env, input=json.dumps(request), text=True,
                              capture_output=True, timeout=12)

    def test_clear_finalization_observes_a_binding_committed_across_the_timeout(self):
        import fcntl

        self.background(self.conversation_id, window=self.record)
        request = self.prepare_clear()
        receipt = self.state / "clear_receipts" / (request["request_id"] + ".json")
        new = str(uuid.uuid4())
        transcript = self.transcript(new)
        with ThreadPoolExecutor(max_workers=1) as workers:
            clear = workers.submit(self.clear_context, request)
            self.wait_for(lambda: self.received().endswith(b"\r") or clear.done())
            self.assertEqual(self.received(), b"/clear\r")

            # Model an admitted SessionStart paused under Root just before
            # committing its binding. Dispatch must wait for that write even
            # when the observation window ends while the hook holds Root.
            with (self.state / ".lock").open("rb") as root_lock:
                fcntl.flock(root_lock, fcntl.LOCK_EX)
                current = self.saved(self.record_path)
                entered_at = current["clear_context_request"]["background_clear"]["entered_at"]
                self.assertEqual(self.saved(receipt)["status"], "in_progress")
                time.sleep(max(0, entered_at + 4.25 - time.time()))
                self.assertFalse(clear.done())
                current.update(conversation_id=new, transcript=transcript)
                current.pop("clear_context_request")
                staged = self.record_path.with_suffix(".fixture")
                staged.write_text(json.dumps(current))
                staged.replace(self.record_path)
            result = clear.result(timeout=12)

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(json.loads(result.stdout)["status"], "confirmed")
        self.assertEqual(json.loads(result.stdout), self.saved(receipt))

    def test_a_session_sent_to_the_background_keeps_its_conversation(self):
        new = str(uuid.uuid4())
        path = self.transcript(new)
        self.record.update(prompt="Previous request", last_message="Previous answer",
                           transcript=self.transcript(self.conversation_id, continued_in=new))
        self.write_record()
        self.background(new, window=self.record)
        self.hook(BACKGROUND, hook_event_name="SessionStart", session_id=new, source="resume", transcript_path=path)
        own = self.saved(self.record_path)
        self.assertEqual((own["conversation_id"], own["transcript"]), (new, path))
        self.assertEqual((own["prompt"], own["last_message"]), ("Previous request", "Previous answer"))
        self.assertEqual(self.cleared(self.name), 0)

    def test_a_job_taken_by_the_token_session_goes_to_the_session_that_moved_it(self):
        # Before hgs knew background jobs, the token's session took this conversation.
        new = str(uuid.uuid4())
        path = self.transcript(new)
        self.record.update(conversation_id=new, transcript=path)
        self.write_record()
        self.transcript(self.other["conversation_id"], continued_in=new)
        self.background(new, window=self.other)
        self.tool(new, path)
        other = self.saved(self.other_path)
        self.assertEqual((other["conversation_id"], other["activity"], other["phase"]), (new, "busy", "tool"))
        self.assertEqual(self.saved(self.record_path)["phase"], "idle")

    def test_a_background_process_no_live_session_holds_leaves_every_session_alone(self):
        self.record.update(prompt="Previous request")
        self.write_record()
        gone = dict(pid=2 ** 22 + 7, conversation_id=str(uuid.uuid4()))
        # A spare process not yet given a job, a job no window holds, and one whose window is no session.
        for window, registered in ((None, False), (None, True), (gone, True)):
            new = str(uuid.uuid4())
            path = self.transcript(new)
            self.job = str(uuid.uuid4())
            registry = self.root / ".claude/sessions" / f"{BACKGROUND}.json"
            registry.unlink(missing_ok=True)
            if registered:
                self.background(new, window=window)
            self.hook(BACKGROUND, hook_event_name="SessionStart", session_id=new, source="startup", transcript_path=path)
            self.tool(new, path)
            own = self.saved(self.record_path)
            self.assertEqual((own["conversation_id"], own["prompt"], own["phase"]),
                             (self.conversation_id, "Previous request", "idle"))
            other = self.saved(self.other_path)
            self.assertEqual((other["conversation_id"], other["phase"]), (self.other["conversation_id"], "input"))
        self.assertEqual(self.cleared(self.name), 0)

    def test_a_conversation_that_went_on_after_the_mark_is_not_continued_in_the_job(self):
        new = str(uuid.uuid4())
        path = self.transcript(new)
        mark = self.transcript(self.other["conversation_id"], continued_in=new)
        with open(mark, "a") as transcript:
            transcript.write(json.dumps(dict(type="user", uuid=str(uuid.uuid4()), sessionId=self.other["conversation_id"])) + "\n")
        self.background(new, window=self.other)
        self.tool(new, path)
        self.assertEqual(self.saved(self.other_path)["conversation_id"], self.other["conversation_id"])
        self.assertEqual(self.saved(self.record_path)["conversation_id"], self.conversation_id)

    def test_a_new_conversation_of_the_session_agent_is_still_a_clear(self):
        self.record.update(prompt="Previous request")
        self.write_record()
        for claude in (self.record["pid"], None):
            new = str(uuid.uuid4())
            self.hook(claude, hook_event_name="SessionStart", session_id=new, source="clear", transcript_path=self.transcript(new))
            own = self.saved(self.record_path)
            self.assertEqual(own["conversation_id"], new)
            self.assertNotIn("prompt", own)
        self.assertEqual(self.saved(self.other_path)["conversation_id"], self.other["conversation_id"])

if __name__ == "__main__":
    unittest.main()
