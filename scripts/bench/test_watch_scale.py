import importlib.util
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import Mock


spec = importlib.util.spec_from_file_location("watch_scale", Path(__file__).with_name("watch-scale.py"))
watch_scale = importlib.util.module_from_spec(spec)
spec.loader.exec_module(watch_scale)


class PointUpsertAccounting(unittest.TestCase):
    def test_deferred_full_walk_rejects_zero_executed_work(self):
        counts = {"point_upserts": 1, "full_walks": 0, "scheduled": {}, "coalesced": {}, "publication_retries": 1}
        self.assertTrue(watch_scale.point_upsert_passed(counts, 0))
        for field in ("scheduled", "coalesced"):
            with self.subTest(field=field):
                requested = dict(counts, **{field: {"row_refresh_unavailable": 1}})
                self.assertFalse(watch_scale.point_upsert_passed(requested, 0))

    def test_qualification_includes_every_terminal_outcome_in_the_distribution(self):
        attempts = [{"outcome": "point_upsert", "seconds": .25, "combined_rchar": 10}] * 17
        attempts += [
            {"outcome": "fallback", "seconds": 2, "combined_rchar": 200,
             "watch_counters": {"scheduled": {"point_interval": 1}, "point_retries": 2}},
            {"outcome": "failure", "seconds": 180, "combined_rchar": 300},
            {"outcome": "timeout", "seconds": 180, "combined_rchar": 400},
        ]
        result = watch_scale.aggregate_attempts(attempts)
        self.assertEqual(result["outcomes"], {"point_upsert": 17, "fallback": 1, "failure": 1, "timeout": 1})
        self.assertEqual(result["latency_seconds"], {"total": 366.25, "p95": 180, "max": 180})
        self.assertEqual(result["combined_rchar"], {"total": 1070, "p95": 300, "max": 400})
        self.assertEqual(result["counters"]["scheduled"], {"point_interval": 1})
        self.assertEqual(result["counters"]["point_retries"], 2)

    def test_worker_must_report_the_exact_committed_cut(self):
        before = {"epoch": "original", "database": [1, 2], "generation": 7, "high_water": 64}
        measured = dict(before, generation=8, high_water=65)
        other_store = dict(measured, database=[1, 3])
        report_before = {"cut": before, "cloned_rows": 0}
        report_after = {"cut": measured, "cloned_rows": 64}
        worker = Mock()
        worker.poll.return_value = None

        with TemporaryDirectory(prefix="zerus-watch-accounting-") as root:
            log = Path(root) / "worker-stderr"

            def append(report):
                with log.open("ab") as stream:
                    stream.write(watch_scale.WORKER_ACCOUNTING + json.dumps(report).encode() + b"\n")

            append(report_before)
            self.assertEqual(watch_scale.worker_accounting(worker, log, before, 0), report_before)
            # Watch has already advanced, but the worker's report is held.
            with self.assertRaisesRegex(RuntimeError, "did not account for the applied Watch cut"):
                watch_scale.worker_accounting(worker, log, measured, 0)
            append({"cut": other_store, "cloned_rows": 0})
            with self.assertRaisesRegex(RuntimeError, "did not account for the applied Watch cut"):
                watch_scale.worker_accounting(worker, log, measured, 0)

            append(report_after)
            self.assertEqual(watch_scale.worker_accounting(worker, log, measured, 0), report_after)


if __name__ == "__main__":
    unittest.main()
