"""Preview model sessions with scripted agents, one local HTTP listener and a private tmux socket."""
import http.server
import json
import os
import threading
import unittest
import uuid

import test_pause


class Models(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path != "/v1/models":
            self.send_error(404)
            return
        self.server.requests += 1
        if self.headers.get("x-api-key") != self.server.key:
            self.send_error(401)
            return
        data = b'{"data":[{"id":"small"},{"id":"large"}]}'
        self.send_response(200)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, *args):
        pass


# Check the synthetic key at the native spawn boundary without recording it.
PROBE = r'''
row = json.loads((home / "cfg/model-servers.json").read_text())["servers"][0]
if agent == "claude":
    assert os.environ["ANTHROPIC_AUTH_TOKEN"] == row["key"]
    assert os.environ["ANTHROPIC_BASE_URL"] == row["base_url"]
    assert os.environ["ANTHROPIC_MODEL"] == "small"
    assert os.environ["CLAUDE_CODE_MAX_CONTEXT_TOKENS"] == str(row["contexts"]["small"])
else:
    assert os.environ["HGS_MODEL_SERVER_KEY"] == row["key"]
    assert any('base_url="' + row["base_url"] + '/v1"' in word for word in sys.argv)
    assert 'model_context_window=' + str(row["contexts"]["small"]) in sys.argv
assert not any(row["key"] in word for word in sys.argv)
assert "HGS_MODEL_SERVER_ROOT" not in os.environ
assert "HGS_MODEL_SERVER" not in os.environ
'''


@unittest.skipUnless(os.name == "posix" and test_pause.TMUX, "private tmux fixture")
class ModelSessions(unittest.TestCase):
    def setUp(self):
        self.fx = test_pause.Harness()
        self.fx.setUp()
        self.addCleanup(self.fx.tearDown)
        self.fx.env["TMUX_TMPDIR"] = str(self.fx.root)
        for name in tuple(self.fx.env):
            if name.startswith(("OPENAI_", "ANTHROPIC_", "CLAUDE_", "CODEX_")):
                self.fx.env.pop(name)
        self.http = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Models)
        self.http.requests = 0
        self.addCleanup(self.http.server_close)
        worker = threading.Thread(target=self.http.serve_forever, daemon=True)
        worker.start()
        self.addCleanup(worker.join)
        self.addCleanup(self.http.shutdown)
        self.url = "http://127.0.0.1:" + str(self.http.server_port)
        self.file = self.fx.root / "cfg/model-servers.json"
        self.file.touch(mode=0o600)
        self.keys = []

    def config(self, agent, tokens):
        self.http.key = uuid.uuid4().hex
        self.keys.append(self.http.key)
        row = dict(name="lab", base_url=self.url, key=self.http.key, contexts={"small": tokens},
                   kind="anthropic" if agent == "claude" else "openai")
        self.file.write_text(json.dumps(dict(version=1, servers=[row])))

    def lifecycle(self, agent):
        fx = self.fx
        marker = 'with open(home / "argv.jsonl", "a") as f:'
        self.assertIn(marker, test_pause.AGENT)
        fx.script(agent, test_pause.AGENT.replace(marker, PROBE + "\n" + marker))
        tag = "preview"
        args = ("--new", "--model-server", "lab", "--model", "small")
        self.config(agent, 32768)
        fx.hgs("--dry-run", agent, "p", "-n", tag, "-d", *args, rc=1)
        fx.env["HGS_MODEL_SERVERS_PREVIEW"] = "1"
        plan = fx.hgs("--dry-run", agent, "p", "-n", tag, "-d", *args)
        self.assertFalse(any(key in plan for key in self.keys))
        self.assertEqual(self.http.requests, 0)
        name = fx.start(agent, tag, *args)
        original = fx.binding(name)
        self.assertEqual(original["model_server"]["root"], self.url)
        terminal = original.get("terminal_name") or name
        pane_env = fx.t("show-environment", "-t", "=" + terminal)
        self.assertFalse(any(key in pane_env for key in self.keys))
        sessions = json.loads(fx.hgs("model-server", "sessions", "lab", "--json"))
        self.assertEqual(sessions["sessions"], [dict(name=name, model="small")])
        fx.hgs("pause", name)
        self.config(agent, 65536)
        fx.resume(name)
        self.assertEqual(fx.binding(name)["conversation_id"], original["conversation_id"])
        self.assertEqual(fx.binding(name)["model_server"]["context"], 65536)
        self.assertEqual(self.http.requests, 2 if agent == "claude" else 0)
        fx.hgs("pause", name)
        self.url += "/replaced"
        self.config(agent, 65536)
        fx.hgs("resume", name, "-d", rc=1)
        for path in fx.root.rglob("*"):
            if path == self.file or path.is_symlink() or not path.is_file():
                continue
            try:
                opened = path.open("rb")
            except FileNotFoundError:
                # A fixture helper can remove a transient SQLite sidecar.
                continue
            with opened as file:
                prefix = b""
                while chunk := file.read(65536):
                    self.assertFalse(any(key.encode() in prefix + chunk for key in self.keys), path.name)
                    prefix = chunk[-32:]

    def test_codex(self):
        self.lifecycle("codex")

    def test_claude(self):
        self.lifecycle("claude")


if __name__ == "__main__":
    unittest.main()
