"""Reporting must distinguish selector success, build success and tested sources."""
import contextlib
import importlib.util
import io
from datetime import datetime, timezone
from pathlib import Path
import unittest
from unittest.mock import patch

import yaml


ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location('health', ROOT / 'scripts/ci/health.py')
health = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(health)


class Report(unittest.TestCase):
    def setUp(self):
        self.run = dict(id=45, run_attempt=1, head_sha='b' * 40, event='workflow_run',
                        conclusion='success', updated_at='2026-01-01T04:00:00Z')
        self.pin = dict(name='Select latest main regression', conclusion='success', steps=[
            dict(name='Pin main regression source ' + 'c' * 40, conclusion='success')])
        self.gate = dict(name='Main regression tests / Suite results', conclusion='success', steps=[])

    def test_only_a_real_gate_counts_and_only_one_pin_identifies_source(self):
        inspect = lambda *jobs: health.matrix('ci-regression', self.run, jobs)
        self.assertIsNone(inspect(self.pin))
        self.assertIsNone(inspect(self.pin, self.gate | dict(conclusion='skipped')))
        self.assertIsNone(inspect(self.gate, self.gate))
        self.assertEqual(inspect(self.pin, self.gate), 'c' * 40)
        self.assertEqual(inspect(self.gate), 'unrecorded')
        self.assertEqual(inspect(self.pin, self.pin, self.gate), 'unrecorded')
        self.assertIsNone(health.matrix('nightly', self.run, [self.gate]))
        self.assertEqual(health.matrix('nightly', self.run | dict(event='workflow_dispatch'),
                                       [self.gate | dict(name='review / Suite results')]), 'b' * 40)

    def test_bounded_summary_of_cancellation_preserves_only_test_ids(self):
        test = self
        class Sample:
            def runs(self, workflow, status, limit):
                if status == 'success':
                    return [test.run, test.run | dict(id=46)]
                return [test.run, test.run | dict(id=47, conclusion='cancelled')]

            def jobs(self, run_id, attempt):
                if run_id == 45:
                    return [test.pin]
                if run_id == 46:
                    return [test.pin, test.gate]
                return [dict(id=4, name='CLI (ubuntu-24.04)', conclusion='failure',
                             completed_at='2026-01-01T05:30:00Z', steps=[
                                 dict(name='Restore Rust cache', conclusion='success',
                                      started_at='2026-01-01T05:00:00Z', completed_at='2026-01-01T05:00:16Z'),
                                 dict(name='Run CLI', conclusion='failure')])]

            def log(self, job):
                return health.evidence('2026Z FAIL: test_case (module.Class.test_case) @mention\n'
                                       '2026Z test my::rust_test ... FAILED\n'
                                       '2026Z Cache Size: ~12 MB (12582912 B)\n'
                                       '2026Z Cache restored successfully\n')

            def json(self, path):
                return dict(active_caches_size_in_bytes=13)

        output = io.StringIO()
        with patch.object(health, 'WORKFLOWS', {'ci-regression': 'Regression'}), contextlib.redirect_stdout(output):
            health.summarize(Sample(), datetime(2026, 1, 1, 7, tzinfo=timezone.utc))
        report = output.getvalue()
        for value in ('Regression | 2 | 1 | 0 | 1 | 1 | 0 | 1', '/47/job/4', 'test_case', 'my::rust_test',
                      '1/1 | 12.0 | 16', '3 hours ago', 'c' * 12):
            self.assertIn(value, report)
        self.assertNotIn('@mention', report)
        self.assertNotIn('b' * 12, report)

    def test_missing_cache_data_is_not_counted_as_a_miss(self):
        self.assertEqual(health.evidence('truncated')[1], None)
        self.assertEqual(health.evidence('Cache not found for input keys: example')[1], 0)
        self.assertEqual(health.evidence('Cache Size: ~12 MB (12582912 B)')[1], None)

    def test_health_is_an_independent_read_only_schedule(self):
        text = (ROOT / '.github/workflows/ci-health.yml').read_text()
        body = yaml.load(text, Loader=yaml.BaseLoader)
        self.assertEqual(set(body['on']), {'workflow_dispatch', 'schedule'})
        self.assertEqual(body['permissions'], {'contents': 'read', 'actions': 'read'})
        self.assertEqual(body['cache-mode'], 'none')
        self.assertIn("github.ref == 'refs/heads/main'", body['jobs']['report']['if'])
        self.assertNotIn('secrets.', text)

    def test_warmer_skips_all_heavy_steps_on_exact_hit(self):
        body = yaml.load((ROOT / '.github/workflows/quick-cache-warm.yml').read_text(), Loader=yaml.BaseLoader)
        self.assertEqual(body['concurrency'], {'group': 'quick-warm-main', 'cancel-in-progress': 'false'})
        warm = body['jobs']['warm']
        self.assertNotIn('DEV_DESKTOP_UPDATES_ENABLED', warm['if'])
        self.assertNotIn('DEV_ANDROID_UPDATES_ENABLED', warm['if'])
        self.assertEqual(body['on'], {'push': {'branches': ['main']}})
        steps = warm['steps']
        probe, = [s for s in steps if s.get('id') == 'probe']
        restore, = [s for s in steps if s.get('id') == 'rust-cache']
        self.assertEqual(probe['with']['lookup-only'], 'true')
        for field in ('path', 'key'):
            self.assertEqual(probe['with'][field], restore['with'][field])
        for step in steps[steps.index(probe) + 1:]:
            self.assertIn("steps.probe.outputs.cache-hit != 'true'", step['if'])
