"""Private Windows voice delivery over the local speech bridge and a real ConPTY host."""
import base64
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
from pathlib import Path
import shutil
import subprocess
import sys
import threading
import time
import unittest
from unittest.mock import patch
import uuid
import wave

from test_windows_host import FAKE_AGENT, HGS, HIDDEN
from test_windows_lifecycle import LifecycleCase, read_json, read_events

SPEECH = Path(__file__).resolve().parents[1] / "services/speech"


class SpeechFixture:
    def configure_speech(self):
        config = self.home / ".config" / "hgs"
        config.mkdir(parents=True, exist_ok=True)
        self.settings = config / "speech.json"
        self.settings.write_text(json.dumps({"schema": 1, "state_dir": str(self.root / "asr"), "profiles": [
            {"id": "fixture", "name": "Fixture", "adapter": "fixture", "model": "fixture",
             "language": "en", "text": "Private voice transcript"},
            {"id": "slow", "name": "Slow", "adapter": "fixture", "model": "fixture",
             "language": "en", "delay": 8, "text": "Cancelled transcript"}]}))
        self.start_service()

    def start_service(self, test_mode=True):
        args = [sys.executable, "-m", "zerus_speech", "--windows-hgs", str(HGS), "--exit-on-eof"]
        if test_mode:
            args.append("--test-mode")
        service = subprocess.Popen(args, env=self.env, cwd=SPEECH, creationflags=HIDDEN, stdin=subprocess.PIPE)
        self.service = service
        def finish():
            if service.stdin.closed:
                return
            service.stdin.close()
            try:
                self.assertEqual(service.wait(timeout=25), 0)
            except subprocess.TimeoutExpired:
                service.terminate()
                service.wait(timeout=5)
                raise
        self.addCleanup(finish)
        self.finish_service = finish
        def ready():
            self.assertIsNone(service.poll())
            return self.speech(action="providers")["available"]
        self.wait_for("the private speech service", ready)

    def call_json(self, argv, payload, refused=False):
        result = subprocess.run([str(HGS), *argv, "--json"], env=self.env, cwd=self.work,
                                input=json.dumps(payload).encode(), timeout=20, creationflags=HIDDEN,
                                capture_output=True)
        if refused:
            self.assertNotEqual(result.returncode, 0)
            return
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads(result.stdout)

    def speech(self, **payload):
        return self.call_json(["speech"], payload)

    def audio(self):
        return dict(format="pcm_s16le", sample_rate=16000, channels=1,
                    data_base64=base64.b64encode(b"\x10\x01" * 16000).decode())


class WindowsSpeech(SpeechFixture, LifecycleCase):
    def setUp(self):
        super().setUp()
        self.state = self.state / "voice-fixture"
        self.env["HGS_STATE_DIR"] = str(self.state)
        self.configure_speech()

    def test_speech_restart_cancel_and_local_route(self):
        original = dict(action="submit", request_id=str(uuid.uuid4()), profile_id="fixture", audio=self.audio())
        first = self.speech(**original)
        def completed():
            status = self.speech(action="status", job_id=original["request_id"])
            return status if status["state"] == "completed" else None
        self.assertEqual(first["job_id"], original["request_id"])
        done = self.wait_for("the transcript", completed)
        self.assertEqual(done["text"], "Private voice transcript")
        self.finish_service()
        self.start_service()
        duplicate = self.speech(**original)
        self.assertEqual(duplicate["state"], "completed")
        self.assertEqual(duplicate["job_id"], original["request_id"])
        self.assertNotIn("text", duplicate)
        self.assertEqual(completed(), done)
        self.assertEqual(self.speech(action="stats")["totals"]["submitted"], 1)
        slow = self.speech(**{**original, "request_id": str(uuid.uuid4()), "profile_id": "slow"})
        self.assertEqual(self.speech(action="cancel", job_id=slow["job_id"])["state"], "cancelled")
        self.call_json(["speech"], {**original, "action": "draft_submit", "machine_id": str(uuid.uuid4())},
                       refused=True)

    def test_abrupt_recognizer_exit_does_not_repeat_a_pending_job(self):
        request = dict(action="submit", request_id=str(uuid.uuid4()), profile_id="slow", audio=self.audio())
        accepted = self.speech(**request)
        self.assertIn(accepted["state"], ("queued", "running"))
        # Terminate only the synthetic Python recognizer through its original
        # handle. Its private bridge closes when the anonymous pipes break.
        self.service.terminate()
        self.service.wait(timeout=10)
        self.service.stdin.close()
        self.wait_for("the bridge to stop", lambda: not self.speech(action="providers")["available"])
        self.start_service()
        recovered = self.speech(**request)
        self.assertEqual(recovered["state"], "uncertain")
        self.assertEqual(recovered["error_code"], "service_restarted")
        self.assertEqual(self.speech(action="stats")["totals"]["submitted"], 1)

    def test_provider_reopens_and_releases_a_short_private_wav(self):
        with patch.object(sys, "path", [str(SPEECH), *sys.path]):
            from zerus_speech.providers.gigaam import GigaAM
        adapter = GigaAM(self.root / "asr")

        class Model:
            def transcribe(self, name):
                with wave.open(name, "rb") as wav:
                    return str(wav.getnframes())

        adapter._key = ("v3_ctc", "cpu", str(self.root))
        adapter._model = Model()
        profile = dict(model="v3_ctc", download_root=str(self.root))
        with patch.dict(sys.modules, gigaam=object()), patch.object(adapter, "available", return_value=(True, "")):
            text = adapter.transcribe(profile, b"\x10\x01" * 16000, lambda: False)
        self.assertEqual(text, "16000")
        self.assertFalse(list((self.root / "asr").glob("*.wav")))

    def test_local_http_adapter_without_test_mode(self):
        self.finish_service()
        received = []

        class Endpoint(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_POST(self):
                received.append((self.path, b"RIFF" in self.rfile.read(int(self.headers["Content-Length"]))))
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                self.wfile.write(b'{"text":"Loopback transcript"}')

        with HTTPServer(("127.0.0.1", 0), Endpoint) as server:
            thread = threading.Thread(target=server.serve_forever, daemon=True)
            thread.start()
            try:
                profile = dict(id="http", name="Loopback", adapter="openai_http", model="fixture",
                               language="en", base_url=f"http://127.0.0.1:{server.server_port}/v1",
                               allow_insecure_http=True)
                settings = json.loads(self.settings.read_text())
                self.settings.write_text(json.dumps({**settings, "profiles": [profile]}))
                self.start_service(test_mode=False)
                request = dict(action="submit", request_id=str(uuid.uuid4()), profile_id="http", audio=self.audio())
                self.speech(**request)
                def complete():
                    job = self.speech(action="status", job_id=request["request_id"])
                    return job if job["state"] not in ("running", "queued") else None
                done = self.wait_for("HTTP adapter", complete)
                self.assertEqual(done.get("text"), "Loopback transcript", done)
                self.assertEqual(self.speech(**request)["state"], "completed")
                self.assertEqual(received, [("/v1/audio/transcriptions", True)])
            finally:
                server.shutdown()
                thread.join(timeout=5)

    def test_local_voice_and_duplicate_receipt(self):
        shutil.copy2(FAKE_AGENT, self.bin / "codex.exe")
        home = self.root / "codex-home"
        home.mkdir()
        self.env.update(CODEX_HOME=str(home), FAKE_AGENT_PROBE_TEXT="codex-cli 0.162.0",
                        FAKE_AGENT_READY=str(self.ready), FAKE_AGENT_RECORD=str(self.record),
                        FAKE_AGENT_PROMPT="\x1b[2J\x1b[H\x1b[?2004h› ", FAKE_AGENT_TRANSCRIPT_DIR=str(self.root / "transcripts"))
        self.hgs("codex", str(self.project), "--new", "-n", "voice", "-d")
        self.wait_for("the private Codex agent", lambda: read_json(self.ready))
        self.status()
        name = "codex/project/voice"
        detail = self.wait_for("native identity", lambda: (lambda v: v if v.get("conversation_id") else None)(
            json.loads(self.hgs("inspect", name).stdout)))
        identity = dict(expected_run_id=detail["run_id"], expected_conversation_id=detail["conversation_id"])
        def voice(action, **fields):
            return self.call_json(["voice", name],
                                  {**identity, "request_id": str(uuid.uuid4()), "action": action, **fields})
        computers = voice("profiles")["computers"]
        self.assertEqual(len(computers), 1)
        machine = computers[0]["machine_id"]
        request = dict(request_id=str(uuid.uuid4()), audio=self.audio(),
                       speech=dict(machine_id=machine, profile_id="fixture"))
        message = voice("submit", **request)["message"]["id"]
        self.assertEqual(voice("submit", **request)["message"]["id"], message)
        def received():
            return "".join(row.get("text", "") for row in read_events(self.record)
                           if row.get("kind") in ("text", "paste"))
        until = time.monotonic() + 40
        while time.monotonic() < until:
            current = voice("status", message_id=message)["message"]
            if current["state"] in ("failed", "uncertain", "submitted"):
                break
            time.sleep(.5)
        self.assertEqual(current["state"], "submitted", current)
        self.wait_for("voice input", lambda: "Private voice transcript" in received())
        self.assertEqual(voice("submit", **request)["message"]["state"], "submitted")
        self.assertEqual(received().count("Private voice transcript"), 1)
        slow = voice("submit", audio=self.audio(), speech=dict(machine_id=machine, profile_id="slow"))
        cancelled = voice("cancel", message_id=slow["message"]["id"])
        self.assertEqual(cancelled["message"]["state"], "cancelled")
        self.assertTrue(self.pane(name))


if __name__ == "__main__":
    unittest.main()
