"""hgs delegate and hgs review in private state, without native input or real agents.

The worker is a saved fixture record, so every step up to the guarded send
runs for real and the send itself fails: that proves the refusals happen
before any wait exists, and that a failed send leaves the declared wait open
for inspection instead of resending.
"""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
import uuid

HGS = Path(os.environ.get('HGS_TEST_BIN', Path(__file__).resolve().parents[1] / 'target/debug/hgs')).resolve()


@unittest.skipIf(sys.platform == 'win32', 'process-proven callers use Unix process starts')
class Delegate(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix='zerus-delegate-')
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name).resolve()
        self.state = self.root / 'state'
        self.state.mkdir()
        (self.root / 'home').mkdir()
        (self.root / 'sockets').mkdir()
        self.repo = self.root / 'repo'
        self.repo.mkdir()
        (self.repo / 'design.md').write_text('# Design\n')
        self.other = self.root / 'other'
        self.other.mkdir()
        (self.other / 'design.md').write_text('# Other\n')
        self.env = {k: v for k, v in os.environ.items() if not k.startswith('HGS_') and k != 'TMUX'}
        self.env.update(HOME=str(self.root / 'home'), TMUX_TMPDIR=str(self.root / 'sockets'),
                        HGS_CONFIG_DIR=str(self.root / 'config'), HGS_STATE_DIR=str(self.state),
                        HGS_SELF='fixture', HGS_PEERS='')
        (self.state / 'local-sessions').touch()
        self.worker = 'codex/repo/worker'
        self.save(dict(name=self.worker, agent='codex', run_id='run-worker', conversation_id='conversation-worker',
                       activity='idle', cwd=str(self.repo), cwd_canonical=str(self.repo)))

    def save(self, record):
        record = dict(version=1, account_id='fixture', subagents={}, tracked=True, **record)
        path = self.state / (hashlib.sha256(record['name'].encode()).hexdigest() + '.json')
        path.write_text(json.dumps(record))

    def caller(self):
        """This test process becomes the live calling session, proven by ancestry."""
        start = subprocess.check_output(['ps', '-p', str(os.getpid()), '-o', 'lstart='],
                                        env=dict(self.env, LC_ALL='C', TZ='UTC'), text=True).strip()
        self.save(dict(name='claude/repo/author', agent='claude', run_id='run-author',
                       conversation_id='conversation-author', activity='busy', cwd=str(self.repo),
                       cwd_canonical=str(self.repo), pid=os.getpid(), process_start=start))
        self.env.update(HGS_SESSION='claude/repo/author', HGS_RUN_ID='run-author')

    def hgs(self, *args, cwd=None, body=None):
        return subprocess.run([str(HGS), *args], env=self.env, cwd=cwd or self.repo, capture_output=True, text=True,
                              input=json.dumps(body) if body is not None else None, timeout=60)

    def waits(self):
        result = self.hgs('wait', 'list', '--json',
                          body=dict(expected_run_id='run-author', expected_conversation_id='conversation-author'))
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads(result.stdout)['items']

    def refused(self, *args, cwd=None):
        result = self.hgs(*args, cwd=cwd)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertEqual(result.stdout, '')
        return result.stderr

    def test_arguments_are_checked_before_any_session_is_touched(self):
        self.assertIn('name the files', self.refused('review'))
        self.assertIn('describe the task', self.refused('delegate', '--file', 'design.md'))
        self.assertIn('omit it with --to', self.refused('review', '--agent', 'codex', '--to', self.worker, 'design.md'))
        self.assertIn('does not exist', self.refused('review', 'missing.md'))
        self.assertIn('does not exist', self.refused('delegate', '--edit', 'new.md', '--', 'write it'))
        self.assertIn('omit @host', self.refused('@peer', 'review', 'design.md'))
        self.assertIn('--dry-run', self.refused('review', '--dry-run', 'design.md'))
        self.assertFalse(list(self.state.glob('*wait*')), 'an argument refusal created wait state')

    def test_file_scope_and_target_are_checked_before_launch(self):
        (self.repo / 'escape').symlink_to(self.other / 'design.md')
        for path in ['../other/design.md', str(self.other / 'design.md'), '.', 'escape', 'a\nb']:
            with self.subTest(path=path):
                self.assertIn('folder', self.refused('review', path))
        self.assertIn('local session name', self.refused('review', '--to', '@other', 'design.md'))
        self.caller()
        self.assertIn('other than the caller', self.refused('review', '--to', 'claude/repo/author', 'design.md'))
        self.assertEqual(self.waits(), [])

    def test_a_caller_outside_a_live_session_is_refused(self):
        self.refused('review', '--to', self.worker, 'design.md')

    def test_a_worker_in_another_folder_is_refused_before_the_wait(self):
        self.caller()
        error = self.refused('review', '--to', self.worker, 'design.md', cwd=self.other)
        self.assertIn('works in another folder', error)
        self.assertEqual(self.waits(), [])

    def test_a_failed_send_keeps_the_declared_wait_and_never_resends(self):
        self.caller()
        error = self.refused('review', '--to', self.worker, '--focus', 'gaps', 'design.md')
        self.assertIn('stays open', error)
        self.assertIn('never resend', error)
        waits = self.waits()
        self.assertEqual(len(waits), 1, waits)
        self.assertEqual(waits[0]['state'], 'awaiting_ack')
        self.assertIn(waits[0]['id'], error)
        producer = waits[0]['producer']
        self.assertEqual((producer['run_id'], producer['conversation_id']), ('run-worker', 'conversation-worker'))
        self.assertEqual(waits[0]['label'], 'Review design.md')

    def test_a_worker_that_never_becomes_ready_leaves_no_wait(self):
        self.caller()
        self.save(dict(name=self.worker, agent='codex', run_id='run-worker', conversation_id=None,
                       activity='busy', cwd=str(self.repo), cwd_canonical=str(self.repo)))
        error = self.refused('review', '--to', self.worker, '--timeout', '1', 'design.md')
        self.assertIn(f'--to {self.worker}', error)
        self.assertEqual(self.waits(), [])


if __name__ == '__main__':
    unittest.main()
