"""Private, keyless UI contracts for the latest Qwen Code and Hermes Agent."""
import http.server
import json
import os
from pathlib import Path
import select
import shlex
import shutil
import signal
import subprocess
import tempfile
import threading
import time
import unittest
import uuid


QWEN = os.environ.get("ZERUS_TEST_QWEN_BIN")
HERMES = os.environ.get("ZERUS_TEST_HERMES_BIN")
DRAFT = "keep this draft"


class Model(http.server.BaseHTTPRequestHandler):
    """Reply with a fixed message over the OpenAI-compatible loopback API."""

    def log_message(self, *args):
        pass

    def send_body(self, body, mime="application/json"):
        self.send_response(200)
        self.send_header("Content-Type", mime)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        self.send_body(b'{"object":"list","data":[{"id":"fixture-model","object":"model"}]}')

    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        if length < 1 or length > 4 << 20 or not self.path.endswith("/chat/completions"):
            self.send_error(404)
            return
        request = json.loads(self.rfile.read(length))
        if "ZERUS_PING" in json.dumps(request.get("messages", [])):
            self.server.received.set()
        common = dict(id="chatcmpl-fixture", model="fixture-model", created=int(time.time()))
        answer = dict(role="assistant", content="ZERUS_PONG")
        if request.get("stream"):
            lines = []
            for delta, reason in ((answer, None), ({}, "stop")):
                obj = dict(common, object="chat.completion.chunk",
                           choices=[dict(index=0, delta=delta, finish_reason=reason)])
                lines.append("data: " + json.dumps(obj) + "\n\n")
            self.send_body(("".join(lines) + "data: [DONE]\n\n").encode(), "text/event-stream")
        else:
            obj = dict(common, object="chat.completion",
                       choices=[dict(index=0, message=answer, finish_reason="stop")])
            self.send_body(json.dumps(obj).encode())


@unittest.skipUnless(QWEN and HERMES, "Use scripts/ci/qwen-hermes.py with the official releases")
class PreviewAgents(unittest.TestCase):
    def setUp(self):
        # Keep Unix socket paths bounded, including in long source worktrees.
        root = tempfile.TemporaryDirectory(prefix="zerus-native-", dir=os.environ.get("ZERUS_TEST_SHORT_TMPDIR", "/tmp"))
        self.addCleanup(root.cleanup)
        self.home = Path(root.name)
        self.bin = self.home / ".local/bin"
        self.bin.mkdir(parents=True)
        self.project = self.home / "project"
        self.project.mkdir()
        self.state = self.home / "state"
        cfg = self.home / "config"
        cfg.mkdir()
        (cfg / "projects.local").write_text(f"p={self.project}\n")
        endpoint = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Model)
        self.addCleanup(endpoint.server_close)
        self.received = endpoint.received = threading.Event()
        threading.Thread(target=endpoint.serve_forever, daemon=True).start()
        self.addCleanup(endpoint.shutdown)
        url = f"http://127.0.0.1:{endpoint.server_port}/v1"
        self.hgs = self.bin / "hgs"
        # A short, fixture-owned path keeps the exact hook command visible.
        shutil.copyfile(Path(os.environ["HGS_TEST_BIN"]).resolve(), self.hgs)
        self.hgs.chmod(0o700)
        self.script("shell", 'shift\nexec /bin/bash -c "$@"')
        self.script("tmux", "exec " + shlex.join([shutil.which("tmux"), "-S", str(self.home / "socket"),
                                                    "-f", "/dev/null"]) + ' "$@"')
        self.env = dict(HOME=root.name, PATH=str(self.bin) + ":" + os.environ["PATH"],
                        LANG="C.UTF-8", TERM="xterm-256color", SHELL=str(self.bin / "shell"),
                        HGS_SELF="test", HGS_TAB="0", HGS_CONFIG_DIR=str(cfg), HGS_STATE_DIR=str(self.state),
                        HGS_TRACKING="1", HGS_PROVIDER_PREVIEW="qwen,hermes",
                        OPENAI_BASE_URL=url, OPENAI_MODEL="fixture-model", OPENAI_API_KEY="test-only",
                        HTTP_PROXY="http://127.0.0.1:1", HTTPS_PROXY="http://127.0.0.1:1",
                        NO_PROXY="localhost,127.0.0.1", HERMES_DISABLE_TELEMETRY="1",
                        HERMES_NO_UPDATE_CHECK="1", DISABLE_AUTOUPDATER="1")
        for provider, binary, settings in [
            ("qwen", QWEN, dict(security=dict(auth=dict(selectedType="openai")),
                               general=dict(enableAutoUpdate=False))),
            ("hermes", HERMES, dict(model=dict(provider="custom", base_url=url, default="fixture-model",
                                               context_length=131072), display=dict(interface="cli"))),
        ]:
            folder = self.home / ("." + provider)
            folder.mkdir()
            self.env[provider.upper() + "_HOME"] = str(folder)
            (folder / ("settings.json" if provider == "qwen" else "config.yaml")).write_text(json.dumps(settings))
            (self.bin / provider).symlink_to(Path(binary).resolve())
        self.addCleanup(self.stop_gateway)
        self.addCleanup(self.stop_pane)

    def script(self, name, text):
        path = self.bin / name
        path.write_text("#!/bin/sh\n" + text + "\n")
        path.chmod(0o700)

    def stop_pane(self):
        # This private server has one pane. Its hgs --run supervisor waits
        # for the agent, but kill-server can return while Qwen still flushes
        # history and usage into the temporary home. Pin before teardown.
        pane = None
        try:
            pid = self.tmux("display-message", "-p", "#{pane_pid}").strip()
            if pid:
                pane = os.pidfd_open(int(pid))
                self.addCleanup(os.close, pane)
        except ProcessLookupError:
            pass
        finally:
            self.tmux("kill-server")
        if pane is not None:
            poll = select.poll()
            poll.register(pane, select.POLLIN)
            self.assertTrue(poll.poll(10000), "The private agent pane is still exiting")

    def stop_gateway(self):
        # A detached Hermes gateway outlives its CLI. Stop only our private
        # fixture's idle-exit instance, pinned before checking its exact home.
        try:
            home = self.home / ".hermes"
            record = json.loads((home / "gateway.pid").read_text())
            self.assertEqual(record["hermes_home"], str(home))
            pid = int(record["pid"])
            fd = os.pidfd_open(pid)
            try:
                path = Path("/proc") / str(pid)
                cmd = (path / "cmdline").read_bytes().split(b"\0")
                env = (path / "environ").read_bytes().split(b"\0")
                self.assertIn(b"--idle-exit", cmd)
                self.assertIn(b"hermes_cli.main", cmd)
                self.assertIn(b"HOME=" + os.fsencode(self.home), env)
                self.assertIn(b"HERMES_HOME=" + os.fsencode(home), env)
                poll = select.poll()
                poll.register(fd, select.POLLIN)
                signal.pidfd_send_signal(fd, signal.SIGTERM)
                self.assertTrue(poll.poll(10000), "The private Hermes gateway is still exiting")
            finally:
                os.close(fd)
        except (FileNotFoundError, ProcessLookupError):
            pass

    def tmux(self, *args):
        return subprocess.run([self.bin / "tmux", *args], env=self.env, cwd=self.home, text=True,
                              capture_output=True, timeout=10).stdout

    def cli(self, *args, data=None, ok=True, env=None):
        result = subprocess.run([self.hgs, *args], cwd=self.home, env=env or self.env, text=True,
                                capture_output=True, timeout=30, input=data)
        self.assertEqual(result.returncode == 0, ok, (args, result.stderr, result.stdout))
        return result.stdout

    def screen(self):
        return self.tmux("capture-pane", "-p")

    def ready(self, provider):
        deadline = time.monotonic() + 55
        consent = set()
        while time.monotonic() < deadline:
            screen = self.screen()
            if "Allow this hook to run? [y/N]:" in screen:
                # The isolated, newly built CLI is the sole hook in this
                # fixture. No trust response is sent to any other command.
                self.assertEqual(provider, "hermes")
                entries = [line.partition("Event:")[2].strip() for line in screen.splitlines() if "Event:" in line]
                command = [line.partition("Command:")[2].strip() for line in screen.splitlines() if "Command:" in line]
                if entries and command and entries[-1] not in consent:
                    self.assertEqual(shlex.split(command[-1])[1:], ["__state", "hook"])
                    self.assertTrue(Path(shlex.split(command[-1])[0]).samefile(self.hgs))
                    consent.add(entries[-1])
                    self.tmux("send-keys", "y", "Enter")
            elif provider == "hermes" and "No thanks" in screen and "Share with Nous" in screen:
                self.tmux("send-keys", "Escape")
            elif ((provider == "qwen" and "Type your message" in screen)
                  or (provider == "hermes" and "❯ " in screen)):
                if provider == "hermes":
                    self.assertTrue(consent, "Hermes never asked for native hook consent")
                return
            time.sleep(.15)
        self.fail(f"{provider} did not reach a verified composer\n{self.screen()}")

    def wait_for_clear(self, provider):
        # send-keys returns before the application repaints. In Hermes the
        # same prompt glyph is present even while the draft is still there.
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            screen = self.screen()
            if DRAFT not in screen:
                if provider == "qwen" and "Type your message" in screen:
                    return
                if provider == "hermes":
                    x, y = map(int, self.tmux("display-message", "-p", "#{cursor_x} #{cursor_y}").split())
                    rows = screen.splitlines()
                    if x == 2 and 0 <= y < len(rows) and rows[y].startswith("❯ "):
                        return
            time.sleep(.05)
        self.fail(f"{provider} did not clear the draft\n{self.screen()}")

    def contract(self, provider):
        off = dict(self.env, HGS_PROVIDER_PREVIEW="")
        before = json.loads(self.cli("account", "ls", "--json", env=off))
        self.assertFalse(any(row["provider"] in ("qwen", "hermes") for row in before["profiles"]))
        self.cli(provider, "p", "--new", "-d", "--dry-run", env=off, ok=False)
        self.cli(provider, "p", "--dry-run", env=off, ok=False)
        self.cli(provider, "p", "--dry-run", env=dict(off, HGS_TRACKING="0"), ok=False)
        listed = json.loads(self.cli("account", "ls", "--provider", provider, "--json"))
        self.assertEqual([row["id"] for row in listed["profiles"]], ["native-" + provider])
        name = f"{provider}/p/native"
        self.cli(provider, "p", "-n", "native", "--new", "-d")
        self.ready(provider)
        snapshot = json.loads(self.cli("inspect", name))
        self.assertTrue(snapshot.get("run_id"))
        body = dict(request_id=str(uuid.uuid4()), expected_run_id=snapshot["run_id"],
                    expected_conversation_id=snapshot.get("conversation_id") or "", text="ZERUS_PING")
        stale = json.dumps(dict(body, request_id=str(uuid.uuid4()), expected_run_id=str(uuid.uuid4())))
        self.cli("send", name, "--json", data=stale, ok=False)
        self.assertFalse(self.received.is_set())
        self.tmux("send-keys", "-l", DRAFT)
        deadline = time.monotonic() + 5
        while DRAFT not in self.screen() and time.monotonic() < deadline:
            time.sleep(.1)
        self.assertIn(DRAFT, self.screen())
        self.cli("send", name, "--json", data=json.dumps(dict(body, request_id=str(uuid.uuid4()))), ok=False)
        self.assertIn(DRAFT, self.screen())
        self.assertFalse(self.received.is_set())
        self.tmux("send-keys", "C-u")
        self.wait_for_clear(provider)
        message = json.dumps(body)
        first = json.loads(self.cli("send", name, "--json", data=message))
        self.assertTrue(self.received.wait(25), self.screen())
        self.assertEqual(json.loads(self.cli("send", name, "--json", data=message)), first)
        deadline = time.monotonic() + 20
        while time.monotonic() < deadline:
            status = json.loads(self.cli("inspect", name))
            if status.get("conversation_id") and "ZERUS_PONG" in json.dumps(status.get("events", [])):
                self.assertEqual(status["run_id"], snapshot["run_id"])
                read = json.loads(self.cli("inspect", name, env=off))
                self.assertEqual(read["conversation_id"], status["conversation_id"])
                return
            time.sleep(.4)
        self.fail(f"{provider} missing its Activity reply\n{self.screen()}")

    def test_qwen(self):
        self.contract("qwen")

    def test_hermes(self):
        self.contract("hermes")
