import contextlib
import json
from pathlib import Path
import runpy
import sqlite3
import tempfile
import threading
import unittest
import uuid
from unittest import mock


bench = runpy.run_path(str(Path(__file__).with_name("live-status.py")))


class LiveStatusStages(unittest.TestCase):
    def test_worker_accounting_matches_one_interval_and_accepts_legacy(self):
        delta = bench["accounting_delta"]
        old = dict(worker_started_at=10, cloned_rows=100, clones={"gap": 1}, censuses={"stream_start": 1})
        new = dict(old, cloned_rows=310, clones={"gap": 1, "deadline": 2})
        self.assertEqual(delta(old, new), dict(cloned_rows=210, clones={"deadline": 2}, censuses={}))
        self.assertEqual(delta({"cloned_rows": 1}, {"cloned_rows": 2}), {"cloned_rows": 1})
        for invalid in [dict(new, worker_started_at=11), dict(new, cloned_rows=40),
                        dict(new, clones={}), dict(new, clones={"gap": 0}),
                        dict(new, censuses=None), dict(new, cloned_rows=True)]:
            with self.assertRaises(RuntimeError):
                delta(old, invalid)

    def test_only_requested_saved_sessions_require_canonical_reads(self):
        generate = runpy.run_path(str(Path(__file__).with_name("search-scale.py")))["generate"]
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            generate(root, 3, 1, with_jobs=False, canonical_saved=2)
            saved = sorted((json.loads(p.read_bytes()) for p in (root / "state").glob("*.json")),
                           key=lambda record: record["updated"])
            self.assertEqual([row.get("pausing") for row in saved], [False, False, None])
            archive = next((root / "state/archives").glob("*.json"))
            self.assertNotIn("pausing", json.loads(archive.read_bytes()))

    def test_hook_locks_are_paired_to_the_run_and_clipped_to_the_read(self):
        sample = dict(acquired_us=2000, wait_us=500, held_us=1000, recovery_us=50, terminal_us=250, publish_us=500)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            path = root / "events.sqlite3"
            with contextlib.closing(sqlite3.connect(path)) as db:
                db.execute("CREATE TABLE events(seq INTEGER PRIMARY KEY)")
            a, b = str(uuid.uuid4()), str(uuid.uuid4())
            journal = bench["HookJournal"](path, {"a": dict(run_id=a), "b": dict(run_id=b)}, True)

            def receipt(run, samples):
                (root / ("tool-exits-" + run)).write_text(json.dumps([1_000_000, 5_000_000, 9_000_000, samples]))

            stop = dict(sample, acquired_us=6000)
            receipt(a, [sample, stop])
            receipt(b, [dict(sample, acquired_us=3000), dict(stop, acquired_us=7000)])
            journal.exits(root, 1, locks=True)
            self.assertEqual(journal.times["post_wait"], [.5, .5])
            self.assertEqual(journal.times["stop_terminal"], [.25, .25])
            group = bench["group_locks"]
            metrics = group(journal.locks, b, dict(focus_dispatch=1.5, focus_read=5))
            self.assertEqual(metrics["focus_stop_acquired"], 6)
            self.assertEqual(metrics["hooks_held"], 4)
            self.assertEqual(metrics["hooks_during_read"], 3)
            self.assertNotIn("hooks_during_read", group(journal.locks, a, None))
            for samples in ([stop], [sample, stop, stop], [stop, sample], [dict(sample, held_us=799), stop],
                            [dict(sample, wait_us=1001), stop], [dict(sample, terminal_us=-1), stop]):
                receipt(a, samples)
                with self.assertRaises(RuntimeError):
                    journal.exits(root, 1, locks=True)

    def test_only_declared_untracked_terminals_may_send_late_inventory_updates(self):
        check = bench["check_late_delta"]
        row = dict(key="name:unrelated0", row={})
        frame = dict(t="delta", upsert=[row])
        check(frame, {"run:a"}, "idle", {"name:unrelated0"})
        with self.assertRaises(RuntimeError):
            check(frame, {"run:a"}, "idle")
        for field in ("run_id", "activity"):
            row["row"] = {field: "unexpected"}
            with self.assertRaises(RuntimeError):
                check(frame, {"run:a"}, "idle", {"name:unrelated0"})

    def test_one_run_can_match_across_split_polls_and_reads(self):
        classify = bench["focus_times"]
        before = dict(focus=dict(changes=2), counts=dict(row_refreshes=5))
        focus = dict(polls=[[90, 100, 2000], [100, 104, 6000], [104, 120, 11000]],
                     changes=3, refresh=7, busy=False, start_us=8000, finish_us=12000, wait_us=1500)
        after = dict(focus=focus, counts=dict(row_refreshes=8))
        args = ("idle", 3, 13, 104, 4)
        stages = dict(focus_dispatch=5, focus_read=4, focus_lock=1.5, focus_delivery=1)
        self.assertEqual(classify(before, after, *args),
                         dict(stages, focus_journal_to_poll=2, focus_poll_to_read=2))
        # A read can beat its own poll. Never borrow another event's time.
        self.assertEqual(classify(before, after, "idle", 3, 13, 105, 7), stages)
        self.assertEqual(classify(before, after, "idle", 3, 13, 121, 7), stages)
        no_lock_clock = dict(after, focus=dict(focus, wait_us=None))
        self.assertNotIn("focus_lock", classify(before, no_lock_clock, *args))
        self.assertIsNone(classify({}, {}, *args))
        for change in (dict(changes=2), dict(changes=4), dict(refresh=5), dict(refresh=9),
                       dict(busy=True), dict(start_us=2000), dict(finish_us=14000), dict(wait_us=5000)):
            self.assertIsNone(classify(before, dict(after, focus=focus | change), *args))

    def test_exit_times_wait_for_every_current_run_and_separate_each_hook(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            path = root / "events.sqlite3"
            with contextlib.closing(sqlite3.connect(path)) as db:
                db.execute("CREATE TABLE events(seq INTEGER PRIMARY KEY)")
            runs = {name: {"run_id": str(uuid.uuid4())} for name in ("a", "b")}
            journal = bench["HookJournal"](path, runs, True)
            a, b = [root / ("tool-exits-" + run["run_id"]) for run in runs.values()]
            a.write_text(json.dumps([2_000_000, 6_000_000, 8_000_000]))
            b.write_text(json.dumps([0, 100, 200]))

            def update(_):
                b.write_text(json.dumps([3_000_000, 5_000_000, 9_000_000]))

            with mock.patch("time.sleep", side_effect=update) as retry:
                journal.exits(root, 1)
            retry.assert_called_once()
            self.assertEqual(journal.times["last_post_exit"], [5])
            self.assertEqual(journal.times["last_stop_exit"], [8])
            self.assertCountEqual(journal.times["post_duration"], [4, 2])
            self.assertCountEqual(journal.times["stop_duration"], [2, 4])
            first, second = [run["run_id"] for run in runs.values()]
            journal.last_by_run = {first: (10, 5), second: (11, 6)}
            completion = bench["completion_times"]
            sample = dict(watch=6, total=13)
            self.assertEqual(completion(sample, journal, first),
                             dict(stop_exit=7, journal_to_exit=2, exit_to_watch=-1, exit_to_total=6))
            self.assertEqual(completion(sample, journal, second)["exit_to_total"], 5)
            journal.last_by_run[first] = (10, 8)
            with self.assertRaises(RuntimeError):
                completion(sample, journal, first)
            b.write_text(json.dumps([3_000_000, 9_000_000, 5_000_000]))
            with self.assertRaises(RuntimeError):
                journal.exits(root, 1)

    def test_tool_membership_requires_the_same_run_and_activity(self):
        verify = bench["verify_tools"]
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "binding"
            row = dict(run_id="a", activity="busy", active_tools={"bench": {}})
            path.write_text(json.dumps(row))
            verify([(path, "a")], "busy", 1)
            for change in (dict(run_id="b"), dict(activity="idle"), dict(active_tools={})):
                path.write_text(json.dumps(row | change))
                with self.assertRaises(RuntimeError):
                    verify([(path, "a")], "busy", 1)

    def test_visible_frame_and_optional_batch_must_belong_to_current_transition(self):
        measure = bench["frame_times"]
        event = dict(status="ready", seq=3, rows=100, applied=22, first=23, frame=40)
        timing = dict(received=13, decoded=14, applying=17)
        args = (3, 100, "ready", 10, 12)
        self.assertNotIn("decode", measure(event, *args))
        self.assertEqual(measure(dict(event, batch=timing), *args),
                         dict(apply=10, first_visible=13, first=1, frames=18, total=30,
                              service_to_ipc=1, decode=1, batch_wait=3, batch_apply=5))
        for change in (dict(seq=1), dict(status="working"), dict(rows=99), dict(first=21),
                       dict(batch=dict(timing, received=9)), dict(batch=dict(timing, decoded=18)),
                       dict(batch=dict(timing, applying=23))):
            with self.assertRaises(RuntimeError):
                measure(event | change, *args)

    def test_only_one_complete_overlapping_walk_is_counted(self):
        observe = bench["walk_observation"]
        before = dict(counts=dict(full_walks=5))
        after = dict(counts=dict(full_walks=6))
        self.assertIsNone(observe(before, after, 6, 11))  # Older build
        walk = dict(queued_us=2000, start_us=5000, finish_us=10500, cause="point_pending",
                    journal_seq=87, source_revision=4, accepted=False)
        after["walk"] = walk
        self.assertEqual(observe(before, after, 6, 11),
                         dict(cause="point_pending", accepted=False, source_revision=4, journal_seq=87,
                              queued_ms=-4, start_ms=-1, finish_ms=4.5, overlap_ms=4.5))
        for change in (dict(start_us=1999), dict(queued_us=0), dict(finish_us=0),
                       dict(finish_us=6000), dict(finish_us=12000)):
            self.assertIsNone(observe(before, dict(after, walk=walk | change), 6, 11))
        for count in (5, 7):
            self.assertIsNone(observe(before, dict(after, counts=dict(full_walks=count)), 6, 11))
        inflight = dict(after, walk=dict(walk, finish_us=0))
        self.assertEqual(observe(inflight, after, 6, 11), observe(before, after, 6, 11))
        inflight["walk"]["start_us"] -= 1
        self.assertIsNone(observe(inflight, after, 6, 11))

    def test_watch_read_requires_an_exact_journal_interval(self):
        classify = bench["refresh_times"]
        before = dict(last_refresh=dict(observations=5), counts=dict(row_refreshes=6, full_walks=1))
        last = dict(observations=6, journal_seq=101, seen_us=5000, start_us=7000, finish_us=10500)
        current = dict(last_refresh=last, counts=dict(row_refreshes=7, full_walks=1))
        self.assertEqual(classify(before, current, 101, 2, 11),
                         dict(journal_to_watch_poll=3, poll_to_read=2, read_to_apply=3.5, apply_to_delivery=.5))
        for change in (dict(observations=7), dict(journal_seq=102), dict(seen_us=1500),
                       dict(start_us=4000), dict(finish_us=0), dict(finish_us=12000)):
            self.assertIsNone(classify(before, dict(current, last_refresh=last | change), 101, 2, 11))
        for change in (dict(row_refreshes=6), dict(row_refreshes=8), dict(full_walks=2)):
            self.assertIsNone(classify(before, dict(current, counts=current["counts"] | change), 101, 2, 11))

    def test_synthetic_history_uses_the_existing_fixture_and_stays_before_the_cursor(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "events.sqlite3"
            with self.assertRaises(sqlite3.OperationalError):
                bench["seed_history"](path, 12)
            with contextlib.closing(sqlite3.connect(path)) as db:
                db.execute("CREATE TABLE events(seq INTEGER PRIMARY KEY, name TEXT, conversation TEXT, payload TEXT)")
            bench["seed_history"](path, 12)
            journal = bench["HookJournal"](path, {"a": {"run_id": "r"}}, False)
            self.assertEqual(journal.cursor, 12)

    def test_only_same_activity_for_known_live_rows_can_follow_a_group(self):
        check = bench["check_late_delta"]
        row = dict(key="run:live", row=dict(activity="idle"))
        delta = dict(t="delta", upsert=[row], remove=[])
        check(delta, {"run:live"}, "idle")
        for change in (dict(t="snapshot"), dict(remove=["run:live"]), dict(upsert=[]),
                       dict(upsert=[row, dict(row, key="run:another")]),
                       dict(upsert=[row, dict(row, row=dict(activity="busy"))])):
            with self.subTest(change=change), self.assertRaises(RuntimeError):
                check(delta | change, {"run:live"}, "idle")

    def test_journal_checks_each_run_in_order_and_skips_earlier_groups(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "events.sqlite3"
            with contextlib.closing(sqlite3.connect(path)) as db:
                db.execute("CREATE TABLE events(seq INTEGER PRIMARY KEY, payload TEXT)")

                def event(run, kind, at):
                    payload = json.dumps(dict(run_id=run, type=kind, at=at))
                    db.execute("INSERT INTO events(payload) VALUES (?)", (payload,))
                    db.commit()

                event("old", "Stop", 1)
                journal = bench["HookJournal"](path, {"a": {"run_id": "r"}, "b": {"run_id": "s"}}, True)
                event("r", "PreToolUse", 2)
                event("s", "PreToolUse", 3)
                journal.check("busy", 1500)
                event("s", "PostToolUse", 4)
                event("r", "PostToolUse", 5)
                event("r", "Stop", 6)
                with self.assertRaises(RuntimeError):
                    journal.check("idle", 3500)
                event("s", "Stop", 7)
                journal.check("idle", 3500)
                self.assertEqual(journal.times["journal_span"], [1000, 3000])
                self.assertEqual(journal.times["journal_last"], [1500, 3500])
                event("s", "Stop", 8)
                event("s", "PostToolUse", 9)
                event("r", "PostToolUse", 10)
                event("r", "Stop", 11)
                with self.assertRaises(RuntimeError):
                    journal.check("idle", 7500)

    def test_paced_hooks_cross_pages_and_never_advance_the_foreground_sample(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "events.sqlite3"
            with contextlib.closing(sqlite3.connect(path)) as db:
                db.execute("CREATE TABLE events(seq INTEGER PRIMARY KEY, payload TEXT)")
                journal = bench["HookJournal"](path, {"selected": {"run_id": "r"}}, True)
                journal.background = {"bg": 0}

                def add(run, kinds):
                    db.executemany("INSERT INTO events(payload) VALUES (?)",
                                   [(json.dumps(dict(run_id=run, type=k, at=2)),) for k in kinds])
                    db.commit()

                cycle = ["PreToolUse", "PostToolUse", "Stop"]
                add("bg", cycle * 86)
                add("r", cycle[:1])
                add("bg", cycle[:1])
                journal.check("busy", 1500)
                self.assertEqual(journal.last_by_run, {"r": (259, 500)})
                self.assertEqual(journal.cursor, 260)
                add("bg", cycle[1:2])
                add("r", cycle[1:])
                journal.check("idle", 1500)
                add("bg", cycle[2:])
                self.assertEqual(journal.read(0)[2], {"bg": 261})
                add("bg", ["Stop"])
                with self.assertRaises(RuntimeError):
                    journal.read(0)
                self.assertEqual(journal.background, {"bg": 260})

    def test_paced_hooks_require_a_final_receipt_and_matching_history(self):
        run = str(uuid.uuid4())
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "events.sqlite3"
            with contextlib.closing(sqlite3.connect(path)) as db:
                db.execute("CREATE TABLE events(seq INTEGER PRIMARY KEY, payload TEXT)")
            journal = bench["HookJournal"](path, {}, True)
            sent = threading.Event()
            fixture = mock.Mock(root=Path(tmp))
            fixture.t.side_effect = lambda *args: sent.set()
            with self.assertRaisesRegex(RuntimeError, "Missing background tool cycles"):
                with bench["background_load"](fixture, {"peer": {"run_id": run}}, journal, 5000):
                    self.assertTrue(sent.wait(timeout=2))
                    (fixture.root / ("tool-exits-" + run)).touch()
            fixture.t.assert_called_once_with("send-keys", "-t", "=peer:", "bench-tool-start", "Enter",
                                              "bench-tool-stop-timed", "Enter")

    def test_final_idle_cut_must_include_the_last_background_write(self):
        with tempfile.TemporaryDirectory() as tmp:
            fixture = mock.Mock(root=Path(tmp))
            path = fixture.root / "state/listing-metadata/certified/index.sqlite3"
            path.parent.mkdir(parents=True)
            with contextlib.closing(sqlite3.connect(path)) as db:
                db.executescript("""
                    CREATE TABLE meta AS SELECT 1 id, 1 ready, 2 generation, 3 revision, 'e' epoch;
                    CREATE TABLE generations AS SELECT 2 generation, 1 complete, 3 high_water;
                    CREATE TABLE snapshots(generation INTEGER, seed TEXT, stamp TEXT);
                    CREATE INDEX snapshots_session ON snapshots(generation);
                """)
                seed = json.dumps(dict(record=dict(session_id="s", run_id="r", activity="idle")))
                db.execute("INSERT INTO snapshots VALUES (2, ?, '[1]')", (seed,))
                db.commit()
                position = bench["index_position"]
                runs = {"peer": dict(session_id="s", run_id="r")}
                with mock.patch.dict(position.__globals__, wait_for=lambda read, children: read()):
                    self.assertIsNone(position(fixture, runs, "idle", stamps={"r": [2]}))
                    self.assertEqual(position(fixture, runs, "idle", stamps={"r": [1]}), (2, 3, None))

    def test_receipt_precedes_queue_and_commit(self):
        event = dict(cursor=8, busy=True, end_us=120_000, queue_us=500, write_us=1_500)
        times = bench["stage_times"](event, 5, "busy", 100, 107)
        self.assertEqual(times, dict(watch=18, hook_to_watch=11, service_queue=.5,
                                     service_write=1.5, service_end=20))
        for invalid in (dict(cursor=5), dict(busy=False), dict(end_us=101_000), dict(queue_us=-1)):
            with self.subTest(invalid=invalid), self.assertRaises(RuntimeError):
                bench["stage_times"](event | invalid, 5, "busy", 100, 107)

    def test_same_activity_from_a_previous_cycle_does_not_count_as_publication(self):
        with contextlib.closing(sqlite3.connect(":memory:")) as db:
            db.executescript("""
                CREATE TABLE meta(id INTEGER PRIMARY KEY, generation, ready);
                CREATE TABLE snapshots(generation, source, seed, stamp, PRIMARY KEY(generation,source));
                INSERT INTO meta VALUES (1, 2, 1);
                INSERT INTO snapshots VALUES (1, 'a', '{"record":{"run_id":"r","activity":"busy"}}', '[1]');
                INSERT INTO snapshots VALUES (2, 'a', '{"record":{"run_id":"r","activity":"busy"}}', '[2]');
            """)
            published = bench["certified"]
            self.assertTrue(published(db, "a", "r", "busy", [2]))
            self.assertFalse(published(db, "a", "r", "busy", [1]))
            self.assertFalse(published(db, "a", "s", "busy", [2]))
            self.assertFalse(published(db, "a", "r", "idle", [2]))
            self.assertFalse(published(db, "b", "r", "busy", [2]))
            db.execute("UPDATE meta SET ready=0")
            self.assertFalse(published(db, "a", "r", "busy", [2]))


if __name__ == "__main__":
    unittest.main()
