#!/usr/bin/env python3
"""Restore source controls with private state, fake agents and a private tmux."""
from contextlib import closing, contextmanager
import hashlib
import json
import os
import sqlite3
import subprocess
import sys
import time
import unittest
import uuid

if os.name == "posix":
    import fcntl

import test_pause as pause

ROLLBACK_LISTING_MODES = ((), ("--no-archives",), ("--no-archives", "--paged"))


# Replace the selected archive from the existing terminal read, while the CLI
# holds its state writer. Ordinary resume first reconciles (read 1), then
# checks pre-restore (2) and pre-start (3). Scoped restore skips reconciliation.
# No sleeps, production hooks or owner's state involved.
TERMINAL = r'''#!/usr/bin/env python3
import fcntl, json, os, pathlib, sys
root = pathlib.Path.home()
plan_path = root / "archive-replace.json"
if sys.argv[1:2] == ["list-panes"] and plan_path.exists():
    with (root / "state/.lock").open("a") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            plan = json.loads(plan_path.read_text())
            plan["seen"] += 1
            if plan["seen"] == plan["at"]:
                archive = pathlib.Path(plan["archive"])
                before = archive.read_text()
                if plan["replacement"] is None:
                    archive.unlink()
                else:
                    archive.write_text(plan["replacement"])
                (root / "archive-replaced.json").write_text(json.dumps({"before": before, "at": plan["at"]}))
            plan_path.write_text(json.dumps(plan))
os.execv(__TMUX__, [__TMUX__, "-S", __SOCKET__, "-f", "/dev/null", *sys.argv[1:]])
'''


@unittest.skipUnless(os.name == "posix" and pause.TMUX, "requires private Unix tmux")
class ArchiveRestoreSource(pause.Harness):
    save_archive = pause.Archive.save_archive

    def archived(self, name):
        # Restore selects an archive, so use its own bounded catalog. The
        # ordinary listing's asynchronous session index has a separate test.
        self.hgs("__state", "archive-catalog-worker")
        result = subprocess.run([str(pause.HGS), "archives", "--json", "--bounded"],
                                input="{}", env=self.env, capture_output=True,
                                text=True, timeout=20)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        page = json.loads(result.stdout)
        self.assertIsNot(page.get("catalog_complete"), False, page)
        return [row for row in page["sessions"] if row["name"] == name]

    def replace_on_writer_read(self, archive, replacement, at):
        (self.root / "archive-replace.json").write_text(json.dumps({
            "archive": str(archive), "replacement": replacement, "at": at, "seen": 0,
        }))
        self.script("tmux", TERMINAL.replace("__TMUX__", repr(pause.TMUX))
                    .replace("__SOCKET__", repr(self.socket)))

    def assert_restore_hint_tracks_name_reuse(self, indexed):
        _, _, unused = self.save_archive(tag="unused")
        reused, _, occupied = self.save_archive(tag="reused")
        self.assertEqual(self.start(tag="reused"), reused)
        # A saved occupant has no terminal. The listing must see its binding.
        self.hgs("pause", reused)
        self.assertTrue(self.binding(reused))
        if indexed:
            self.hgs("listing-index", "enable", "--json")
            self.wait(lambda: json.loads(self.hgs("listing-index", "status", "--json"))["state"] == "ready")
        else:
            self.hgs("listing-index", "disable", "--json")
        page = self.ready_listing()
        self.assertIsNot(page["archive_page"].get("catalog_complete"), False, page)
        rows = {row["archive_id"]: row for row in page["sessions"] if row.get("state") == "archived"}
        self.assertEqual(set(rows), {unused["archive_id"], occupied["archive_id"]})
        self.assertIn("restore", rows[unused["archive_id"]]["allowed_actions"])
        self.assertNotIn("restore", rows[occupied["archive_id"]]["allowed_actions"])

    @unittest.skipUnless(sys.platform.startswith("linux"), "indexed listing is qualified on Linux")
    def test_archive_listing_restore_hint_tracks_name_reuse(self):
        self.assert_restore_hint_tracks_name_reuse(indexed=True)

    def test_canonical_archive_listing_restore_hint_tracks_name_reuse(self):
        self.assert_restore_hint_tracks_name_reuse(indexed=False)

    def archived_with_legacy_shadow(self):
        name, record, archived = self.save_archive(tag="renamed")
        old_name = name.rsplit("/", 1)[0] + "/original"
        state = self.root / "state"
        filename = hashlib.sha256(old_name.encode()).hexdigest() + ".json"
        shadow = state / filename
        routes = state / "name_routes"
        routes.mkdir(mode=0o700, exist_ok=True)
        route = routes / filename
        route.write_text(json.dumps(dict(version=1, name=old_name, run_id=record["run_id"])))
        shadow.write_text(json.dumps(dict(
            record, name=old_name, rename_shadow=True, rename_target=name,
            legacy_shadow=dict(name=old_name, run_id=record["run_id"]),
        )))
        self.assertFalse(self.binding(name))
        return archived, [shadow, route, state / "archives" / f'{archived["archive_id"]}.json']

    def assert_retained_legacy_shadow_allows_archive_preview(self, indexed):
        archived, paths = self.archived_with_legacy_shadow()
        before = [path.read_bytes() for path in paths]
        generation = 0

        def newer_generation():
            nonlocal generation
            status = json.loads(self.hgs("listing-index", "status", "--json"))
            if status["state"] != "ready" or status["generation"] <= generation:
                return False
            generation = status["generation"]
            return True

        self.hgs("listing-index", "enable" if indexed else "disable", "--json")
        if indexed:
            self.wait(newer_generation)
        page = self.ready_listing()
        self.assertIsNot(page["archive_page"].get("catalog_complete"), False, page)
        [row] = [row for row in page["sessions"] if row["state"] == "archived"]
        self.assertEqual(row["archive_id"], archived["archive_id"])
        self.assertIn("restore", row["allowed_actions"])
        self.assertEqual([path.read_bytes() for path in paths], before)

        self.assertEqual(self.start(tag="renamed"), archived["name"])
        self.hgs("pause", archived["name"])
        replacement_run = self.binding(archived["name"])["run_id"]
        if indexed:
            # Name reuse invalidates the pre-reuse certified generation.
            self.wait(newer_generation)
        page = self.ready_listing()
        [replacement] = [
            row for row in page["sessions"]
            if row["name"] == archived["name"] and row["state"] != "archived"
        ]
        self.assertEqual(replacement["run_id"], replacement_run)
        [row] = [row for row in page["sessions"] if row.get("archive_id") == archived["archive_id"]]
        self.assertNotIn("restore", row["allowed_actions"])
        self.assertEqual([path.read_bytes() for path in paths], before)

    @unittest.skipUnless(sys.platform.startswith("linux"), "indexed listing is qualified on Linux")
    def test_indexed_archive_preview_keeps_a_shadow_whose_target_was_archived(self):
        self.assert_retained_legacy_shadow_allows_archive_preview(indexed=True)

    def test_canonical_archive_preview_keeps_a_shadow_whose_target_was_archived(self):
        self.assert_retained_legacy_shadow_allows_archive_preview(indexed=False)

    @contextmanager
    def indexed_database(self):
        self.hgs("listing-index", "enable", "--json")
        self.wait(lambda: json.loads(self.hgs("listing-index", "status", "--json"))["state"] == "ready")
        self.ready_listing()
        directory = self.root / "state/listing-metadata"
        enabled = directory / "enabled"
        held = directory / "fixture-held-enabled"
        with (self.root / "state/listing-coverage-v1/certified-worker.lock").open("rb") as lease:
            def acquire():
                try:
                    fcntl.flock(lease, fcntl.LOCK_EX | fcntl.LOCK_NB)
                except BlockingIOError:
                    return False
                return True

            enabled.rename(held)
            try:
                self.wait(acquire)
            finally:
                held.rename(enabled)
            try:
                yield directory / "certified/index.sqlite3"
            finally:
                self.hgs("listing-index", "disable", "--json")

    def ordinary_listing(self, *extra):
        return subprocess.run([str(pause.HGS), "ls", "--local", "--json", *extra],
                              env=self.env, capture_output=True, text=True, timeout=12)

    def ready_listing(self):
        page = {}

        def ready():
            result = self.ordinary_listing()
            stale = {
                "hgs: Session listing is building, stale or unavailable; no complete body returned",
                "hgs: Session listing changed before publication; no complete body returned",
                "hgs: Session listing changed before publication",
                "hgs: Session listing membership changed before publication",
            }
            if result.returncode == 1 and not result.stdout and result.stderr.strip() in stale:
                return False
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            page.update(json.loads(result.stdout))
            return True

        self.wait(ready)
        return page

    def archive_actions(self, archive_id):
        body = self.ready_listing()
        self.assertIsNot(body["archive_page"].get("catalog_complete"), False, body)
        [row] = [row for row in body["sessions"] if row.get("archive_id") == archive_id]
        return row["allowed_actions"]

    @unittest.skipUnless(sys.platform.startswith("linux"), "indexed listing is qualified on Linux")
    def test_index_error_withholds_the_archive_restore_hint(self):
        name, _, selected = self.save_archive()
        with self.indexed_database() as path:
            archive_id = selected["archive_id"]
            self.assertIn("restore", self.archive_actions(archive_id))
            # Damage only the advisory label lookup in the otherwise valid generation.
            with closing(sqlite3.connect(path)) as db:
                db.execute("DROP INDEX sources_name")
                with self.assertRaisesRegex(sqlite3.OperationalError, "no such index: sources_name"):
                    db.execute("SELECT 1 FROM sources INDEXED BY sources_name")
            self.assertFalse(self.binding(name))
            self.assertNotIn("restore", self.archive_actions(archive_id))

    def test_untracked_terminal_withholds_the_archive_restore_hint(self):
        name, _, selected = self.save_archive()
        self.hgs("listing-index", "disable", "--json")
        archive_id = selected["archive_id"]
        self.assertIn("restore", self.archive_actions(archive_id))
        self.t("new-session", "-d", "-s", name, "sleep 30")
        self.assertFalse(self.binding(name))
        self.assertNotIn("restore", self.archive_actions(archive_id))

    @unittest.skipUnless(sys.platform.startswith("linux"), "indexed listing is qualified on Linux")
    def test_unavailable_index_explains_the_failure_without_a_partial_body(self):
        self.save_archive()
        with self.indexed_database() as path:
            def assert_failure(reason):
                result = self.ordinary_listing()
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertEqual(result.stdout, "")
                self.assertEqual(result.stderr.strip(), "hgs: " + reason)

            with self.subTest("busy"), closing(sqlite3.connect(path, isolation_level=None)) as db:
                db.execute("PRAGMA journal_mode=DELETE")
                db.execute("BEGIN EXCLUSIVE")
                assert_failure("The session listing is busy. Try again shortly.")
            backup = path.with_suffix(".held")
            path.rename(backup)
            try:
                with self.subTest("missing"):
                    assert_failure("The session listing index is still being built. Try again shortly.")
                with self.subTest("unreadable"):
                    path.write_bytes(b"Invalid SQLite header in a private test.")
                    path.chmod(0o600)
                    assert_failure("The session listing index cannot be read. Rebuild it and try again.")
            finally:
                backup.replace(path)

    @unittest.skipUnless(sys.platform.startswith("linux"), "indexed listing is qualified on Linux")
    def test_ordinary_listing_retries_past_the_sqlite_admission_wait(self):
        self.save_archive()
        with self.indexed_database() as path, closing(sqlite3.connect(path, isolation_level=None)) as db:
            db.execute("PRAGMA journal_mode=DELETE")
            db.execute("BEGIN EXCLUSIVE")
            command = [str(pause.HGS), "ls", "--local", "--json", "--no-archives"]
            with subprocess.Popen(command, env=self.env, stdout=subprocess.PIPE,
                                  stderr=subprocess.PIPE, text=True) as listing:
                try:
                    time.sleep(.35)
                    db.execute("ROLLBACK")
                    stdout, stderr = listing.communicate(timeout=5)
                finally:
                    if listing.poll() is None:
                        listing.kill()
            self.assertEqual(listing.returncode, 0, stdout + stderr)
            self.assertEqual(json.loads(stdout)["sessions"], [])

    @contextmanager
    def rolled_back_certified_listing(self):
        name, _, archive = self.save_archive(tag="rollback")
        self.hgs("listing-index", "enable", "--json")

        def listing_with(saved=None, extra=()):
            result = self.ordinary_listing(*extra)
            if result.returncode:
                self.assertEqual(result.stdout, "")
                return None
            page = json.loads(result.stdout)
            archives = [row for row in page["sessions"]
                        if row["state"] == "archived" or row.get("archive_id")]
            if extra:
                self.assertEqual(archives, [])
            else:
                archived = next((row for row in archives
                                 if row.get("archive_id") == archive["archive_id"]), None)
                if archived is None or ("restore" in archived["allowed_actions"]) == (saved is not None):
                    return None
                self.assertEqual(archived["state"], "archived")
                self.assertEqual(archived["run_id"], archive["run_id"])
                self.assertEqual(archived["conversation_id"], archive["conversation_id"])
            occupants = [row for row in page["sessions"]
                         if row["name"] == name and row["state"] != "archived"]
            if len(occupants) != int(saved is not None):
                return None
            if saved is not None:
                occupant = occupants[0]
                self.assertEqual(occupant["state"], "paused")
                self.assertEqual(occupant["run_id"], saved["run_id"])
                self.assertEqual(occupant["conversation_id"], saved["conversation_id"])
            return page

        self.wait(listing_with)
        state = self.root / "state"
        cache = state / "listing-metadata"
        database = cache / "certified/index.sqlite3"
        backup = self.root / "older.sqlite3"
        active = ("SELECT generation,dirs,gap FROM generations WHERE generation = "
                  "(SELECT generation FROM meta WHERE id=1) AND complete=1")
        with closing(sqlite3.connect(database)) as current, closing(sqlite3.connect(backup)) as older:
            current.backup(older)
            generation, _, _ = older.execute(active).fetchone()

        self.assertEqual(self.start(tag="rollback"), name)
        self.hgs("pause", name)
        saved = self.binding(name)
        self.assertTrue(saved)
        self.wait(lambda: listing_with(saved))

        with (cache / "writer.lock").open("rb") as writer:
            fcntl.flock(writer, fcntl.LOCK_EX)
            with closing(sqlite3.connect(backup)) as older, closing(sqlite3.connect(database)) as current:
                latest_generation, current_dirs, current_gap = current.execute(active).fetchone()
                self.assertGreater(latest_generation, generation)
                older.backup(current)
                # Keep the current directory and gap witnesses while rolling
                # back the body. That combination must still fail certification.
                with current:
                    current.execute("UPDATE generations SET dirs=?,gap=? WHERE generation=?",
                                    (current_dirs, current_gap, generation))
                self.assertEqual(current.execute(active).fetchone(),
                                 (generation, current_dirs, current_gap))

            self.assertNotEqual(json.loads(self.hgs("listing-index", "status", "--json"))["state"],
                                "ready", "status certified the rolled-back cut")
            yield cache / "index.sqlite3"
        for extra in ROLLBACK_LISTING_MODES:
            with self.subTest(recovered=extra):
                self.wait(lambda: listing_with(saved, extra))
                print(f"rollback recovery {extra}: exact saved occupant verified", flush=True)

    def assert_rollback_refuses_listing_modes(self, reason):
        # The CLI can retry an unresolved cut for ten seconds. The subprocess
        # watchdog must leave time for the CLI to return its own refusal.
        for extra in ROLLBACK_LISTING_MODES:
            with self.subTest(args=extra):
                started = time.monotonic()
                result = self.ordinary_listing(*extra)
                print(f"rollback {extra}: elapsed={time.monotonic() - started:.3f}s "
                      f"exit={result.returncode}, stdout={len(result.stdout)}, {result.stderr.strip()}",
                      flush=True)
                self.assertEqual((result.returncode, result.stdout), (1, ""), result.stderr)
                self.assertEqual(result.stderr.strip(), "hgs: " + reason)

    @unittest.skipUnless(sys.platform.startswith("linux"), "indexed listing is qualified on Linux")
    def test_display_rollback_refuses_bodies_and_recovers_the_saved_occupant(self):
        with self.rolled_back_certified_listing() as shared:
            # Keep a read transaction open to avoid a cold Shared WAL open
            # racing the worker's read-only probes during this stale-cut arm.
            with closing(sqlite3.connect(shared.as_uri() + "?mode=ro", uri=True,
                                         isolation_level=None)) as reader:
                reader.execute("BEGIN")
                reader.execute("SELECT writes FROM meta WHERE id=1").fetchone()
                self.assert_rollback_refuses_listing_modes(
                    "Session listing is building, stale or unavailable; no complete body returned")

    @unittest.skipUnless(sys.platform.startswith("linux"), "indexed listing is qualified on Linux")
    def test_display_rollback_with_locked_shared_fence_refuses_bodies(self):
        with self.rolled_back_certified_listing() as shared:
            with closing(sqlite3.connect(shared, isolation_level=None)) as writer:
                writer.execute("PRAGMA locking_mode=EXCLUSIVE")
                writer.execute("BEGIN EXCLUSIVE")
                writer.execute("SELECT writes FROM meta WHERE id=1").fetchone()
                self.assert_rollback_refuses_listing_modes(
                    "Shared listing write fence is unavailable: database is locked")

    def test_codex_restore_retirement_waits_for_archive_catalog_contention(self):
        self.assert_restore_retirement_waits_for_archive_catalog_contention("codex")

    def test_kimi_restore_retirement_waits_for_archive_catalog_contention(self):
        self.assert_restore_retirement_waits_for_archive_catalog_contention("kimi")

    def save_archive_for_worker(self, agent="claude"):
        # The bounded lookup in archived() can also launch a detached
        # refresh. Keep that request from racing the worker under test:
        # a second worker exits successfully if the first holds worker.lock.
        auxiliary = self.root / "state/archive-catalog-v2"
        auxiliary.mkdir(mode=0o700, parents=True, exist_ok=True)
        with open(auxiliary / "launch.lock", "a+b",
                  opener=lambda path, flags: os.open(path, flags, 0o600)) as launch:
            fcntl.flock(launch, fcntl.LOCK_EX | fcntl.LOCK_NB)
            return self.save_archive(agent)

    def assert_restore_retirement_waits_for_archive_catalog_contention(self, agent):
        state = self.root / "state"
        name, original, selected = self.save_archive_for_worker(agent)
        archive_id = selected["archive_id"]
        archive = state / "archives" / (archive_id + ".json")

        def restored():
            binding = self.binding(name)
            return (binding.get("conversation_id") == original["conversation_id"]
                    and binding.get("activity") == "idle"
                    and not archive.exists())

        with closing(sqlite3.connect(state / "archive-catalog-v1.sqlite3",
                                     isolation_level=None)) as writer:
            # The restore writer takes BEGIN IMMEDIATE on this store
            # when retiring an archive. Contend with metadata alone:
            # native restore succeeds, leaving the index for the worker.
            writer.execute("BEGIN IMMEDIATE")
            self.hgs("resume", name, "--archive", archive_id, "-d")
            self.wait(restored)
            self.assertNotEqual(self.binding(name)["run_id"], original["run_id"])
            selected_row = "SELECT id FROM archive_rows WHERE id=?"
            self.assertEqual(writer.execute(selected_row, (archive_id,)).fetchone(), (archive_id,))
            with subprocess.Popen([str(pause.HGS), "__state", "archive-catalog-worker"],
                                  env=self.env, stdout=subprocess.PIPE,
                                  stderr=subprocess.PIPE, text=True) as worker:
                try:
                    try:
                        stdout, stderr = worker.communicate(timeout=.4)
                    except subprocess.TimeoutExpired:
                        pass
                    else:
                        self.fail(f"Archive catalog worker exited under lock: "
                                  f"{worker.returncode}\n{stdout}{stderr}")
                    writer.execute("ROLLBACK")
                    stdout, stderr = worker.communicate(timeout=6)
                finally:
                    if worker.poll() is None:
                        worker.kill()
                        worker.communicate()
            self.assertEqual(worker.returncode, 0, stdout + stderr)
            self.assertIsNone(writer.execute(selected_row, (archive_id,)).fetchone())
        listing = subprocess.run([str(pause.HGS), "archives", "--json", "--bounded"],
                                 input="{}", env=self.env, capture_output=True,
                                 text=True, timeout=6)
        self.assertEqual(listing.returncode, 0, listing.stderr)
        self.assertEqual(json.loads(listing.stdout)["sessions"], [])

    def test_archive_catalog_worker_refuses_if_startup_contention_persists(self):
        _, _, selected = self.save_archive_for_worker()
        state = self.root / "state"
        archive = state / "archives" / (selected["archive_id"] + ".json")
        original = archive.read_bytes()
        with closing(sqlite3.connect(state / "archive-catalog-v1.sqlite3",
                                     isolation_level=None)) as writer:
            writer.execute("BEGIN IMMEDIATE")
            started = time.monotonic()
            result = subprocess.run([str(pause.HGS), "__state", "archive-catalog-worker"],
                                    env=self.env, capture_output=True, text=True, timeout=6)
            self.assertGreaterEqual(time.monotonic() - started, 1.8)
            self.assertEqual((result.returncode, result.stdout), (1, ""))
            self.assertEqual(result.stderr.strip(), "hgs: archive metadata index: database is locked")
            self.assertEqual(archive.read_bytes(), original)

    def test_changed_archive_with_same_run_and_conversation_refuses_before_start(self):
        name, _, selected = self.save_archive()
        archive = self.root / "state/archives" / (selected["archive_id"] + ".json")
        original = json.loads(archive.read_text())
        changed = dict(original, layout_transition={"opaque": "new negative evidence"})
        replacement = json.dumps(changed)
        self.replace_on_writer_read(archive, replacement, at=3)
        launches = (self.root / "argv.jsonl").read_text()
        result = subprocess.run([str(pause.HGS), "resume", name, "--archive", selected["archive_id"], "-d"],
                                env=self.env, capture_output=True, text=True, timeout=20)
        self.assertTrue((self.root / "archive-replaced.json").is_file(), result.stdout + result.stderr)
        self.assertEqual(changed["run_id"], original["run_id"])
        self.assertEqual(changed["conversation_id"], original["conversation_id"])
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("select the archive again", result.stderr)
        self.assertEqual(archive.read_text(), replacement)
        self.assertFalse(self.binding(name))
        self.assertEqual((self.root / "argv.jsonl").read_text(), launches)

    def test_change_is_checked_before_attempting_worktree_restore(self):
        name, _, selected = self.save_archive()
        archive = self.root / "state/archives" / (selected["archive_id"] + ".json")
        original = json.loads(archive.read_text())
        # An unchanged selection with this missing folder must reach today's
        # worktree refusal. A changed one must refuse before entering Restore.
        original["launch_dir"] = str(self.root / "missing-checkout")
        archive.write_text(json.dumps(original))
        changed = dict(original, worktree_protection={"opaque": "changed"})
        replacement = json.dumps(changed)
        self.replace_on_writer_read(archive, replacement, at=2)
        result = subprocess.run([str(pause.HGS), "resume", name, "--archive", selected["archive_id"], "-d"],
                                env=self.env, capture_output=True, text=True, timeout=20)
        self.assertTrue((self.root / "archive-replaced.json").is_file(), result.stdout + result.stderr)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("select the archive again", result.stderr)
        self.assertEqual(archive.read_text(), replacement)
        self.assertFalse(self.binding(name))

    def test_scoped_changes_keep_one_failed_receipt_and_never_start_or_replay(self):
        name, _, selected = self.save_archive()
        archive = self.root / "state/archives" / (selected["archive_id"] + ".json")
        original = json.loads(archive.read_text())
        original.update(layout="id", terminal_name="previous-terminal",
                        future_unknown_field={"must": ["bind", "original"]},
                        layout_transition={"opaque": {"must": "retain"}})
        cases = [
            ("session_id", str(uuid.uuid4())),
            ("layout", "changed"),
            ("terminal_name", "changed"),
            ("layout_transition", None),
            ("layout_transition", ["malformed"]),
            ("worktree_owner", {"nonce": "changed"}),
            ("worktree_protection", {"nonce": "changed"}),
            ("base", ["claude", "changed-recipe"]),
            ("agent_home", str(self.root / "different-home")),
            ("future_unknown_field", {"must": ["bind", "everything"]}),
        ]
        launches = (self.root / "argv.jsonl").read_text()
        for at in (1, 2):
            for key, value in cases:
                with self.subTest(at=at, key=key):
                    archive.write_text(json.dumps(original))
                    changed = dict(original, **{key: value})
                    replacement = json.dumps(changed)
                    self.replace_on_writer_read(archive, replacement, at)
                    payload = dict(request_id=str(uuid.uuid4()), action="restore", archive_id=selected["archive_id"],
                                   expected_run_id=original["run_id"], expected_conversation_id=original["conversation_id"])
                    command = [str(pause.HGS), "session-action", name, "--json"]
                    def call():
                        result = subprocess.run(command, input=json.dumps(payload), env=self.env,
                                                capture_output=True, text=True, timeout=20)
                        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                        return json.loads(result.stdout)
                    receipt = call()
                    self.assertEqual(receipt["status"], "failed", receipt)
                    self.assertIn("select the archive again", receipt["error"])
                    self.assertEqual(receipt["request_id"], payload["request_id"])
                    self.assertEqual(call(), receipt, "the same request must never be replayed")
                    self.assertEqual(json.loads((self.root / "archive-replace.json").read_text())["seen"], at)
                    self.assertEqual(archive.read_text(), replacement)
                    self.assertFalse(self.binding(name))
                    self.assertEqual((self.root / "argv.jsonl").read_text(), launches)

    def test_missing_malformed_and_removed_transition_sources_require_reselection(self):
        name, _, selected = self.save_archive()
        archive = self.root / "state/archives" / (selected["archive_id"] + ".json")
        original = json.loads(archive.read_text())
        original["layout_transition"] = None
        removed = dict(original)
        del removed["layout_transition"]
        for at in (2, 3):
            for replacement in (None, "{malformed", json.dumps(removed)):
                with self.subTest(at=at, replacement=replacement):
                    archive.write_text(json.dumps(original))
                    self.replace_on_writer_read(archive, replacement, at)
                    result = subprocess.run([str(pause.HGS), "resume", name, "--archive", selected["archive_id"], "-d"],
                                            env=self.env, capture_output=True, text=True, timeout=20)
                    self.assertTrue((self.root / "archive-replaced.json").is_file(), result.stdout + result.stderr)
                    self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                    self.assertIn("select the archive again", result.stderr)
                    self.assertEqual(archive.read_text() if archive.exists() else None, replacement)
                    self.assertFalse(self.binding(name))

    def test_unchanged_archive_restores_with_legacy_layout_and_original_identity(self):
        name, _, selected = self.save_archive()
        archive = self.root / "state/archives" / (selected["archive_id"] + ".json")
        original = json.loads(archive.read_text())
        original.update(layout="id", terminal_name="previous-terminal",
                        layout_transition={"opaque": {"must": "retain"}})
        archive.write_text(json.dumps(original))
        # Reordered JSON and insignificant whitespace are not a source change.
        replacement = json.dumps(dict(reversed(list(original.items()))), indent=3)
        self.replace_on_writer_read(archive, replacement, at=3)
        self.hgs("resume", name, "--archive", selected["archive_id"], "-d")
        # SessionStart writes the idle binding before confirm_restore retires
        # the archive and clears its restore marker in a second write.
        def confirmed():
            record = self.binding(name)
            return (record.get("activity") == "idle" and
                    record.get("conversation_id") == original["conversation_id"] and
                    "expected_id" not in record and "restore_archive_id" not in record)

        self.wait(confirmed)
        restored = self.binding(name)
        self.assertEqual(restored["session_id"], original["session_id"])
        self.assertNotEqual(restored["run_id"], original["run_id"])
        self.assertEqual(restored["layout_transition"], original["layout_transition"])
        self.assertNotIn("layout", restored)
        self.assertEqual(restored["terminal_name"], name)
        self.assertFalse(archive.exists(), "only exact native confirmation retires the archive")


if __name__ == "__main__":
    unittest.main()
