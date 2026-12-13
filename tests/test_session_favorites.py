"""Private-socket host integration for desktop and phone stars."""
import json
import subprocess
import test_pause


class SessionFavorites(test_pause.Harness):
    def test_star_survives_rename_and_rejects_stale_device_writes(self):
        name = self.start(tag="star")
        record = self.binding(name)
        identity = {key: record[key] for key in ("run_id", "conversation_id", "session_id")}

        def change(favorite, revision, code=0, **changes):
            request = dict(identity, favorite=favorite, expected_revision=revision)
            request.update(changes)
            result = subprocess.run(
                [str(test_pause.HGS), "favorite", name, "--session-id", identity["session_id"], "--json"],
                env=self.env, input=json.dumps(request), text=True, capture_output=True, timeout=30,
            )
            self.assertEqual(result.returncode, code, result.stderr + result.stdout)
            return json.loads(result.stdout)

        def listing():
            rows = json.loads(self.hgs("ls", "--local", "--json"))["sessions"]
            return next(row for row in rows if row["session_id"] == identity["session_id"])

        before = listing()
        self.assertEqual((before["favorite"], before["favorite_revision"]), (False, 0))
        self.assertEqual(change(True, 0), dict(identity, applied=True, ok=True, favorite=True, revision=1))
        self.assertEqual(change(False, 0, 1)["error"], "conflict")
        self.assertEqual(change(False, 1, 1, run_id="different")["error"], "stale_identity")
        self.hgs("rename", name, "claude/p/renamed")
        name = "claude/p/renamed"
        after = listing()
        self.assertEqual((after["favorite"], after["favorite_revision"]), (True, 1))
        self.assertEqual(before["notification_preferences"], after["notification_preferences"])
        self.assertTrue(json.loads(self.hgs("inspect", name))["favorite"])
        self.assertFalse(change(True, 1)["applied"])
        self.assertEqual(change(False, 1)["revision"], 2)
        self.assertFalse(listing()["favorite"])
