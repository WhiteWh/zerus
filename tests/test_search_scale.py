"""Linux read-volume controls for unindexed discovery and indexed fallback.

Use /proc on our unreaped child, never the user's state or process inventory.
The companion scale benchmark uses the same final I/O and wait4 accounting.
"""
import hashlib
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time
import unittest
import uuid

HGS = Path(os.environ.get('HGS_TEST_BIN', Path(__file__).resolve().parents[1] / 'target/debug/hgs')).resolve()


@unittest.skipUnless(sys.platform.startswith('linux'), 'Linux child I/O accounting')
class SearchScale(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix='hgs-search-scale-')
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.state = self.root / 'state'
        (self.state / 'archives').mkdir(parents=True)
        # Measure the foreground scan against a consistently cold index. The
        # detached catch-up worker otherwise outlives wait4 and races cleanup.
        # Its launch and recovery have their own tests in test_search_recovery.
        import fcntl
        cache = self.state / 'content-search-v1'
        cache.mkdir(mode=0o700)
        launch = (cache / 'launch.lock').open('xb')
        self.addCleanup(launch.close)
        os.fchmod(launch.fileno(), 0o600)
        fcntl.flock(launch, fcntl.LOCK_EX | fcntl.LOCK_NB)
        self.env = {k:v for k,v in os.environ.items() if not k.startswith('HGS_') and k not in ('TMUX', 'TMUX_PANE')}
        self.env.update(HOME=str(self.root), HGS_STATE_DIR=str(self.state),
                        HGS_CONFIG_DIR=str(self.root / 'config'), HGS_SELF='example', HGS_PEERS='')
        jobs = {str(n): dict(status='unknown', command='printf synthetic', output='x' * (16 << 10)) for n in range(8)}
        for n in range(640):
            name = f'codex/example/session-{n}'
            value = dict(version=1, name=name, agent='codex', run_id=f'run-{n}',
                         conversation_id=f'conversation-{n}', updated=n, last_event_at=n,
                         last_message='A searchable synthetic result', shell_jobs=jobs)
            if n < 192:
                path = self.state / (hashlib.sha256(name.encode()).hexdigest() + '.json')
            else:
                ident = str(uuid.UUID(int=n+1))
                value.update(archive_id=ident, archived_at=n, state='archived')
                path = self.state / 'archives' / (ident + '.json')
            path.write_text(json.dumps(value), encoding='utf-8')

    def query(self, indexed=False, query='synthetic'):
        report = self.root / f'io-report-{uuid.uuid4().hex}'
        with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
            process = subprocess.Popen([str(HGS), '__state', 'search', '--query', query, '--limit', '20'] +
                                       (['--indexed'] if indexed else []),
                                       env=dict(self.env, HGS_TEST_IO_REPORT=str(report)),
                                       stdin=subprocess.DEVNULL, stdout=out, stderr=err)
            until = time.monotonic() + 30
            try:
                while not os.waitid(os.P_PID, process.pid, os.WEXITED | os.WNOHANG | os.WNOWAIT):
                    if time.monotonic() >= until:
                        raise TimeoutError('private search exceeded 30 seconds')
                    time.sleep(.005)
                _, status, usage = os.wait4(process.pid, 0)
                process.returncode = os.waitstatus_to_exitcode(status)
            finally:
                if process.returncode is None:
                    process.send_signal(signal.SIGKILL)
                    process.wait()
            out.seek(0); err.seek(0)
            self.assertEqual(process.returncode, 0, err.read().decode())
            self.assertFalse((self.state / 'content-search-v1/worker-attempt.json').exists())
            value = json.load(out)
            read = None
            if report.exists():
                try:
                    read = int(dict(line.split(' ', 1) for line in report.read_text().splitlines())['rchar'])
                except (KeyError, ValueError):
                    pass
            report.unlink(missing_ok=True)
        return value, read, usage.ru_maxrss

    def assert_bounded(self, indexed):
        value, read, rss = self.query(indexed)
        self.assertLess(rss, 96 << 10, f'discovery retained {rss} KiB of shell-job histories')
        result = value['fallback'] if indexed else value
        self.assertTrue(result['truncated'], 'an incomplete inventory must not claim complete search coverage')
        self.assertTrue(result['results'], 'bounded discovery must still search the records it admitted')
        # The read-volume bound is its own subtest so it can skip on a runner
        # whose process cannot read its own /proc/self/io, while the RSS/result
        # assertions above still run.
        with self.subTest('read-volume'):
            if not self._self_io_readable():
                self.skipTest('/proc/self/io is not readable to this process')
            if type(read) is not int or read < 0:
                self.fail(f'the child did not report a nonnegative integer rchar: {read!r}')
            self.assertLess(read, 12 << 20, f'discovery/fallback read {read} bytes before a bounded result')

    def _self_io_readable(self):
        try:
            return 'rchar' in Path('/proc/self/io').read_text()
        except OSError:
            return False

    def test_ordinary_search_bounds_discovery_before_loading_saved_histories(self):
        self.assert_bounded(False)

    def test_indexed_search_has_a_bounded_fallback_when_coverage_is_incomplete(self):
        self.assert_bounded(True)

    def test_discovery_gap_is_reported_even_when_nothing_matches(self):
        value, _, _ = self.query(query='definitely-absent-in-private-fixture')
        self.assertEqual(value['results'], [])
        self.assertTrue(value['truncated'], 'no matches in a partial inventory is incomplete coverage')
        self.assertFalse(value['discovery']['complete'])


if __name__ == '__main__':
    unittest.main()
