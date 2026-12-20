import contextlib
from pathlib import Path
import runpy
import sqlite3
import unittest


bench = runpy.run_path(str(Path(__file__).with_name("live-status.py")))


class LiveStatusStages(unittest.TestCase):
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
