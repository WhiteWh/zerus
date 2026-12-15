"""Single-document JSON from a PowerShell pipe, in a private CLI fixture."""
import json
import subprocess

import test_tasks


BOM = "\ufeff"


class JsonStdin(test_tasks.Fixture):
    def test_only_the_json_transport_prefix_is_removed(self):
        text = BOM + "Keep this " + BOM + " in the task"
        self.assertEqual(self.add(text, session="codex/api")["text"], text)
        body = json.dumps({"text": text}, ensure_ascii=False)
        self.assertEqual(self.add(BOM + body, "--content-json", session="codex/api")["text"], text)

    def test_advisor_counts_the_bom_toward_the_wire_limit(self):
        command = ("advisor-binding", "--json")
        body = '{"op":"status"}'
        maximum = BOM + body.ljust(16 * 1024 - len(BOM.encode()))
        self.assertIsNone(self.hgs(*command, text=maximum)["binding"])
        self.assertIn("byte limit", self.hgs(*command, text=maximum + " ", ok=False))
        self.hgs(*command, text=BOM + BOM + body, ok=False)

    def test_json_reaches_gateway_and_desktop_validation(self):
        # Reject the port and ownership identity before any write or network request.
        cases = [
            (["account", "claude-gateway", "set"],
             dict(selection=dict(enabled=False, port=0, model="codex/example")),
             "Choose a loopback port"),
            (["desktop", "ownership-result"],
             dict(op="desktop_ownership_result", request_id="", configuration="",
                  original_request_id="", fingerprint="", revision=0),
             "invalid ownership query"),
        ]
        for args, body, message in cases:
            with self.subTest(args=args):
                result = subprocess.run([str(test_tasks.HGS), *args, "--json"],
                                        input=(BOM + json.dumps(body)).encode(),
                                        env=self.env, capture_output=True, timeout=15)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(message, result.stderr.decode())
