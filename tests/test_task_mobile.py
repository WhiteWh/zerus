#!/usr/bin/env python3
"""`hgs task mobile-send`, `mobile-cancel` and `mobile-done`: the phone's Send
now, Cancel and Done list as the connector runs them, through the real CLI."""
import fcntl
import hashlib
import json
import os
import subprocess
import time
import unittest
import uuid

from tests import test_tasks

HGS = test_tasks.HGS


class Mobile(test_tasks.DeliveryFixture):
    def mobile(self, action, request, ok=True):
        result = subprocess.run([str(HGS), "task", action, "--json"], input=json.dumps(request),
                                env=self.env, text=True, capture_output=True, timeout=60)
        if ok:
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            return json.loads(result.stdout)
        self.assertEqual(result.returncode, 1, result.stdout)
        refusal = json.loads(result.stdout)
        self.assertEqual((refusal["schema"], refusal["ok"]), (1, False))
        return refusal

    def send_request(self, task, session=None):
        return {"schema": 1, "project": "project-1", "task": task["uuid"], "session": session or self.name}

    def plain_refusal(self, *args):
        """What `hgs task …` itself says, without its prefix."""
        result = subprocess.run([str(HGS), "task", *args], env=self.env, text=True, capture_output=True, timeout=60)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        return result.stderr.strip().removeprefix("hgs: ")

    def accept(self, task):
        self.hgs("review-owner", task["ref"], "person", text="Review before accepting")
        sent = self.hgs("send", task["ref"])
        origin = sent["task"]["execution"]["current"]["id"]
        self.assertEqual(origin, sent["receipt"]["request_id"])
        self.wait_received(task["text"])
        self.confirm()
        result = json.loads(self.as_agent("report-attempt", task["ref"], "--attempt", origin, "--json", text="Done."))
        self.assertTrue(result["moved_to_review"])
        self.hgs("stage", task["ref"], "done")

    def test_a_phone_sends_a_task_to_a_session_here(self):
        task = self.add("Add rate limiting")
        answer = self.mobile("mobile-send", self.send_request(task))
        self.assertEqual((answer["ok"], answer["task"], answer["stage"]), (True, task["uuid"], "active"))
        self.assertEqual(answer["session"]["session"], self.name)
        self.assertLessEqual(set(answer), {"schema", "ok", "task", "stage", "session", "receipt"})
        self.wait_received("Add rate limiting")
        self.assertEqual(self.hgs("get", task["ref"])["task"]["stage"], "active")

    def test_identity_bound_send_uses_the_original_even_with_a_stale_name(self):
        help_text = subprocess.check_output([str(HGS), "--help"], env=self.env, text=True, timeout=30)
        self.assertIn("Mobile task identity ABI: task-session-identity-v2", [line.strip() for line in help_text.splitlines()])
        task = self.add("Send to the selected original")
        request = dict(self.send_request(task, "codex/stale-label"), schema=2,
                       session_id="run_id:" + self.run_id)
        answer = self.mobile("mobile-send", request)
        self.assertEqual(answer["session"]["session_id"], request["session_id"])
        self.assertEqual(answer["receipt"]["run_id"], self.run_id)
        self.wait_received(task["text"])
        self.assertEqual(self.received().count(task["text"]), 1)

    def test_identity_bound_send_never_falls_back_to_a_reused_name(self):
        task = self.add("Never send this to a replacement")
        request = dict(self.send_request(task), schema=2,
                       session_id="run_id:" + str(uuid.uuid4()))
        refused = self.mobile("mobile-send", request, ok=False)
        self.assertIn("session", refused["error"])
        self.assertNotIn("unknown request schema", refused["error"])
        self.assertNotIn("uncertain", refused)
        self.assertEqual(self.received(), "")
        self.assertEqual(self.hgs("get", task["ref"])["task"]["stage"], "todo")

    def test_identity_bound_send_requires_a_nonempty_string_identity(self):
        task = self.add("Keep the exact selection")
        base = dict(self.send_request(task), schema=2)
        for extra in ({}, {"session_id": ""}, {"session_id": "   "}, {"session_id": 7},
                      {"session_id": "run_id:a\nb"}, {"session_id": "x" * 1025}):
            with self.subTest(extra=extra):
                refusal = self.mobile("mobile-send", dict(base, **extra), ok=False)
                self.assertIn("session_id", refusal["error"])
        self.assertEqual(self.received(), "")

    def test_legacy_send_keeps_ignoring_an_extra_identity_field(self):
        task = self.add("Legacy host selection")
        # Schema 1 has always ignored extra fields; it still selects by name.
        self.mobile("mobile-send", dict(self.send_request(task), session_id={"unknown": True}))
        self.wait_received(task["text"])

    def test_a_person_can_review_and_accept_active_managed_work_without_an_agent_report(self):
        task = self.add("Explicit human review", "--target", self.name)
        sent = self.hgs("send", task["ref"])["task"]
        self.assertEqual(sent["stage"], "active")
        self.assertGreater(sent["execution"]["attempts"], 0)
        reviewed = self.hgs("report", task["ref"], text="The person verified this work.")
        self.assertTrue(reviewed["moved_to_review"])
        self.assertEqual(self.hgs("stage", task["ref"], "done")["task"]["stage"], "done")

    def test_a_send_refused_before_the_paste_says_why(self):
        task = self.add("Add rate limiting")
        missing = self.mobile("mobile-send", self.send_request(task, "codex/nowhere"), ok=False)
        self.assertEqual(missing["error"], self.plain_refusal("send", task["ref"], "--session", "codex/nowhere"))
        self.assertNotIn("uncertain", missing)
        self.mobile("mobile-send", self.send_request(task))
        self.wait_received("Add rate limiting")
        again = self.mobile("mobile-send", self.send_request(task), ok=False)
        self.assertIn("already In progress", again["error"])
        self.assertNotIn("uncertain", again)
        unknown = dict(self.send_request(task), task=str(uuid.uuid4()))
        self.assertIn("no task", self.mobile("mobile-send", unknown, ok=False)["error"])

    def test_a_held_project_never_pastes_a_legacy_send(self):
        self.hgs("cutover", "--project", "orchard", "--hold", "on")
        task = self.add("Add rate limiting")
        answer = self.mobile("mobile-send", self.send_request(task), ok=False)
        self.assertNotIn("uncertain", answer)
        self.assertEqual(answer["error"], "the project's cutover is held")
        self.assertEqual(self.received(), "")

    def test_a_send_without_a_durable_input_receipt_is_uncertain(self):
        warm = self.add("Initialise private input receipts")
        self.mobile("mobile-send", self.send_request(warm))
        self.wait_received("Initialise private input receipts")
        self.confirm()
        task = self.add("Add rate limiting")
        receipts = self.state / "input_receipts"
        receipts.chmod(0o500)
        try:
            answer = self.mobile("mobile-send", self.send_request(task), ok=False)
        finally:
            receipts.chmod(0o700)
        self.assertTrue(answer.get("uncertain"), answer)
        self.assertTrue(answer["error"].startswith("delivery uncertain"), answer)
        current = self.hgs("get", task["ref"])["task"]["execution"]
        self.assertEqual(current["attempts"], 1)
        self.assertIn(current["current"]["id"], current["unknown"])

    def test_a_send_whose_attempt_cannot_be_saved_sends_nothing(self):
        # The first cutover can atomically replace the updates file. Finish
        # it with the same stale-plan fixture as TaskDelivery, then deny the
        # append that must persist a new attempt before any native input.
        task = self.add("Add rate limiting", "--target", self.name)
        plan = test_tasks.TaskDelivery.start_plan(self, task)
        self.hgs("rename", task["ref"], text="Add rate limiting now")
        stale = self.hgs("start-deliver", task["ref"], text=json.dumps(plan))
        self.assertEqual(stale["state"], "refused")
        self.assertEqual(self.hgs("cutover", "--project", "orchard")["cut_over_tasks"], 1)
        self.assertEqual(self.received(), "")
        tasks = self.state / "replica" / hashlib.sha256(b"project-1").hexdigest() / "tasks"
        updates = tasks / (task["uuid"] + ".updates")
        mark = updates.with_suffix(".managed")
        prior_mark, prior_updates = mark.read_bytes(), updates.read_bytes()
        updates.chmod(0o400)
        try:
            answer = self.mobile("mobile-send", self.send_request(task), ok=False)
        finally:
            updates.chmod(0o600)
        # fence::Admission::Uncertain covers a reservation entered without
        # confirmed persistence, even when this fixture can observe zero input.
        self.assertIs(answer.get("uncertain"), True, answer)
        self.assertTrue(answer["error"].startswith("delivery uncertain:"), answer)
        self.assertIn("Permission denied", answer["error"])
        self.assertNotEqual(mark.read_bytes(), prior_mark)
        self.assertEqual(updates.read_bytes(), prior_updates)
        self.assertEqual(self.received(), "")
        listing = self.hgs("list", "--project", "orchard")
        damaged = next(item for item in listing["damaged"] if item["uuid"] == task["uuid"])
        self.assertTrue(damaged["kept"])
        self.assertEqual(damaged["kept_reason"], "marked")
        self.assertNotIn(task["uuid"], [item["uuid"] for item in listing["tasks"]])

    def test_a_phone_cancels_a_task(self):
        task = self.add("Add rate limiting")
        self.mobile("mobile-send", self.send_request(task))
        self.wait_received("Add rate limiting")
        self.confirm()
        answer = self.mobile("mobile-cancel", {"schema": 1, "project": "project-1", "task": task["uuid"],
                                               "reason": "Wrong approach"})
        self.assertEqual((answer["ok"], answer["stage"]), (True, "review"))
        self.assertLessEqual(set(answer), {"schema", "ok", "task", "stage", "cancel_message"})
        got = self.hgs("get", task["ref"])["task"]
        self.assertEqual(got["stage"], "review")
        self.assertIn("Wrong approach", [e.get("text") for e in got["log"]])
        refused = self.mobile("mobile-cancel", {"schema": 1, "project": "project-1", "task": task["uuid"]}, ok=False)
        self.assertIn("In progress", refused["error"])

    def test_done_pages(self):
        tasks = [self.add(f"Task {n}", "--target", self.name) for n in range(3)]
        for task in tasks:
            self.accept(task)
        first = self.mobile("mobile-done", {"schema": 1, "project": "project-1", "limit": 2})
        self.assertEqual((first["total"], first["recent"], len(first["tasks"])), (3, 3, 2))
        self.assertEqual([row["text"] for row in first["tasks"]], ["Task 2", "Task 1"])
        row = first["tasks"][0]
        self.assertEqual(set(row), {"uuid", "id", "text", "session", "accepted_at"})
        self.assertEqual(row["session"]["session"], self.name)
        rest = self.mobile("mobile-done", {"schema": 1, "project": "project-1", "limit": 2, "before": first["next"]})
        self.assertEqual(([r["text"] for r in rest["tasks"]], rest["next"], rest["damaged"]), (["Task 0"], None, 0))

    def test_done_for_one_session(self):
        task = self.add("Task 0", "--target", self.name)
        self.accept(task)
        mine = self.mobile("mobile-done", {"schema": 1, "project": "project-1", "limit": 50})["tasks"][0]["session"]
        only = self.mobile("mobile-done", {"schema": 1, "project": "project-1", "limit": 50, "session": mine})
        self.assertEqual((only["total"], only["recent"], [r["text"] for r in only["tasks"]]), (1, 1, ["Task 0"]))
        renamed = dict(mine, session="codex/renamed")
        same = self.mobile("mobile-done", {"schema": 1, "project": "project-1", "limit": 50, "session": renamed})
        self.assertEqual(same["total"], 1)
        other = dict(mine, session="codex/elsewhere", session_id="run_id:another")
        none = self.mobile("mobile-done", {"schema": 1, "project": "project-1", "limit": 50, "session": other})
        self.assertEqual((none["total"], none["recent"], none["tasks"]), (0, 0, []))
        legacy = {k: v for k, v in mine.items() if k != "session_id"}
        old_client = self.mobile("mobile-done", {"schema": 1, "project": "project-1", "limit": 50, "session": legacy})
        self.assertEqual(old_client["total"], 1)
        broken = {"schema": 1, "project": "project-1", "limit": 50, "session": {"session": self.name}}
        self.assertIn("invalid request", self.mobile("mobile-done", broken, ok=False)["error"])

    def test_identity_bound_done_keeps_the_selected_original(self):
        task = self.add("An original Done task", "--target", self.name)
        self.accept(task)
        session = {"machine": self.hgs("get", task["ref"])["task"]["session"]["machine"],
                   "session": "codex/stale-label", "session_id": "run_id:" + self.run_id}
        request = {"schema": 2, "project": "project-1", "limit": 50, "session": session}
        page = self.mobile("mobile-done", request)
        self.assertEqual([row["uuid"] for row in page["tasks"]], [task["uuid"]])
        request["session"] = dict(session, session=self.name, session_id="run_id:replacement")
        self.assertEqual(self.mobile("mobile-done", request)["tasks"], [])
        for selected in (dict(session, session_id=""), {k: v for k, v in session.items() if k != "session_id"}, None):
            refusal = self.mobile("mobile-done", dict(request, session=selected), ok=False)
            self.assertIn("session_id", refusal["error"])

    def test_mobile_answers_stay_small(self):
        # Either field alone exceeds the reply limit. Keep the task history
        # small enough to exercise the successful managed admission path.
        prompt = "Add rate limiting " + hashlib.sha256(b"prompt").hexdigest() * 128
        comment = hashlib.sha256(b"comment").hexdigest() * 128
        task = self.add(prompt)
        self.hgs("comment", task["ref"], text=comment)
        result = subprocess.run([str(HGS), "task", "mobile-send", "--json"], input=json.dumps(self.send_request(task)),
                                env=self.env, text=True, capture_output=True, timeout=60)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertLess(len(result.stdout), 4096)
        self.assertNotIn(prompt[20:80], result.stdout)
        self.assertNotIn(comment[:60], result.stdout)
        self.assertNotIn("submitted_text", result.stdout)

    def test_a_busy_project_refuses_a_send_before_anything_happens(self):
        task = self.add("Add rate limiting")
        lock = self.state / "replica" / hashlib.sha256(b"project-1").hexdigest() / ".lock"
        with lock.open("a") as held:
            fcntl.flock(held, fcntl.LOCK_EX)
            started = time.monotonic()
            refused = self.mobile("mobile-send", self.send_request(task), ok=False)
            self.assertLess(time.monotonic() - started, 10)
        self.assertEqual(refused["error"], "the project's tasks are busy; try again")
        self.assertNotIn("uncertain", refused)
        self.assertNotIn("Add rate limiting", self.received())

    def test_phone_strings_that_look_like_options_are_refused(self):
        task = self.add("Add rate limiting")
        refused = self.mobile("mobile-send", self.send_request(task, "--host"), ok=False)
        self.assertIn("is not a session name", refused["error"])
        cancel = {"schema": 1, "project": "project-1", "task": task["uuid"], "reason": "--agent"}
        self.assertIn("cannot look like an option", self.mobile("mobile-cancel", cancel, ok=False)["error"])
        # A reason with words may start with a dash.
        self.mobile("mobile-send", self.send_request(task))
        self.wait_received("Add rate limiting")
        self.confirm()
        cancel["reason"] = "- not needed after all"
        self.assertEqual(self.mobile("mobile-cancel", cancel)["stage"], "review")

    def test_invalid_mobile_requests_are_refused_in_json(self):
        task = self.add("Add rate limiting")
        base = self.send_request(task)
        self.assertIn("unknown request schema 3", self.mobile("mobile-send", dict(base, schema=3), ok=False)["error"])
        self.assertIn("no project", self.mobile("mobile-send", dict(base, project="nowhere"), ok=False)["error"])
        self.assertIn("not a task UUID", self.mobile("mobile-send", dict(base, task="T-a1b2c3"), ok=False)["error"])
        self.assertIn("invalid request", self.mobile("mobile-cancel", {"schema": 1}, ok=False)["error"])
        page = {"schema": 1, "project": "project-1", "limit": 51}
        self.assertIn("1 to 50", self.mobile("mobile-done", page, ok=False)["error"])
        cursor = dict(page, limit=2, before={"at": 1, "uuid": "x"})
        self.assertIn("not a task UUID", self.mobile("mobile-done", cursor, ok=False)["error"])


if __name__ == "__main__":
    unittest.main()
