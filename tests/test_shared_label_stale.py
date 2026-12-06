"""Shared-label guards keep each command's stale refusal and select no holder."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
import uuid

HGS = Path(os.environ.get(
    'HGS_TEST_BIN', Path(__file__).resolve().parents[1] / 'target/debug/hgs')).resolve()


@unittest.skipIf(sys.platform == 'win32', 'the local CLI session fixture uses Unix bindings')
class SharedLabelStale(unittest.TestCase):
    def setUp(self):
        fixture = tempfile.TemporaryDirectory(prefix='zstale-')
        self.addCleanup(fixture.cleanup)
        root = Path(fixture.name).resolve()
        state = root / 'state'
        state.mkdir(mode=0o700)
        (state / 'sessions').mkdir(mode=0o700)
        tmux = root / 'tmux'
        tmux.mkdir(mode=0o700)
        self.name = 'claude/example/shared'
        legacy = state / (hashlib.sha256(self.name.encode()).hexdigest() + '.json')
        twin = dict(version=1, name=self.name, agent='claude', layout='id',
                    session_id=str(uuid.uuid4()), run_id='run-twin',
                    conversation_id='conversation-twin', cwd=str(root), launch_dir=str(root))
        legacy_record = dict(twin, session_id=str(uuid.uuid4()), run_id='run-first',
                             conversation_id='conversation-first')
        del legacy_record['layout']
        self.records = {legacy: legacy_record, state / 'sessions' / (twin['session_id'] + '.json'): twin}
        for path, record in self.records.items():
            path.write_text(json.dumps(record) + '\n')
            path.chmod(0o600)
        self.state = state
        self.env = {key: value for key, value in os.environ.items()
                    if not key.startswith(('HGS_', 'TMUX', 'XDG_'))}
        self.env.update(HOME=str(root), HGS_SELF='fixture', HGS_PEERS='',
                        HGS_STATE_DIR=str(state), HGS_CONFIG_DIR=str(root / 'config'),
                        TMUX_TMPDIR=str(tmux))

    def call(self, command, *args, request=None):
        return subprocess.run([str(HGS), command, self.name, *args], env=self.env,
                              input=None if request is None else json.dumps(request),
                              cwd=self.state, capture_output=True, text=True, timeout=15)

    def test_unguarded_label_still_reports_both_holders(self):
        result = self.call('inspect', '--json')
        self.assertEqual(result.returncode, 5, result.stderr)
        answer = json.loads(result.stdout)
        self.assertEqual((answer['error'], answer['name'], answer['total']),
                         ('ambiguous_session', self.name, 2))
        self.assertCountEqual([row['session_id'] for row in answer['candidates']],
                              [record['session_id'] for record in self.records.values()])

    def test_flag_guards_preserve_each_commands_stale_refusal(self):
        cases = [
            ('switch', ('--agent', 'kimi', '--keep', '--expected-run-id', 'missing'),
             self.name + ': the session changed; refresh before switching'),
            ('switch', ('--agent', 'kimi', '--keep', '--expected-run-id', 'run-twin',
                        '--expected-conversation-id', 'missing'),
             self.name + ': the conversation changed; refresh before switching'),
            ('fork', ('--expected-run-id', 'missing'), 'source session changed; refresh before forking'),
            ('terminate', ('--expected-run-id', 'missing'), 'session changed before termination; refresh and try again'),
            ('reference', ('--run', 'missing', '--json'), 'Session changed before copying its reference; refresh it'),
            ('resume', ('--fresh', '--expected-run-id', 'missing'), self.name + ': saved binding changed; refresh before starting fresh'),
            ('processes', ('--output', 'missing', '--run', 'missing', '--conversation', 'missing'),
             'The process belongs to a different session run or conversation'),
        ]
        for command, args, expected in cases:
            with self.subTest(command=command, args=args):
                result = self.call(command, *args)
                self.assertEqual((result.returncode, result.stdout, result.stderr.strip()),
                                 (1, '', 'hgs: ' + expected))

    def test_request_guards_refuse_with_the_commands_own_diagnostic(self):
        expected_ids = dict(expected_run_id='run-twin', expected_conversation_id='conversation-first')
        send_id = str(uuid.uuid4())
        cases = [
            ('terminal', dict(request_id=str(uuid.uuid4()), action='snapshot'),
             'Terminal no longer belongs to this exact live session'),
            ('interrupt', dict(request_id=str(uuid.uuid4()), expected_turn_started=1.0),
             'The session or turn changed; nothing was stopped'),
            ('send-now', dict(request_id=str(uuid.uuid4()), queue_id='missing'),
             'Session changed or is no longer working; nothing was sent'),
            ('send', dict(request_id=send_id, text='fixture message'),
             'session identity changed; refresh before sending'),
            ('clear-context', dict(request_id=str(uuid.uuid4())),
             'session identity changed; refresh before clearing'),
            ('history', dict(request_id=str(uuid.uuid4())),
             'History target changed; refresh its exact identity'),
            ('effort', dict(request_id=str(uuid.uuid4()), effort='low'),
             'Session identity changed; refresh before changing effort'),
            ('settings', dict(request_id=str(uuid.uuid4()), effort='low'),
             'session identity changed; refresh before changing settings'),
        ]
        for command, fields, expected in cases:
            with self.subTest(command=command):
                result = self.call(command, '--json', request=dict(expected_ids, **fields))
                self.assertEqual((result.returncode, result.stdout, result.stderr.strip()),
                                 (1, '', 'hgs: ' + expected))

        for command, request in (
            ('notifications', dict(run_id='run-twin', conversation_id='missing',
                                   muted=False, expected_revision=0)),
            ('keep-warm', dict(expected_ids, enabled=False, expected_revision=0)),
            ('question-routing', dict(expected_ids, send_to_parent=False, expected_revision=0)),
        ):
            with self.subTest(command=command):
                result = self.call(command, '--json', request=request)
                self.assertEqual((result.returncode, result.stderr), (1, ''))
                self.assertEqual(json.loads(result.stdout), {'ok': False, 'error': 'stale_identity'})

        for path, record in self.records.items():
            self.assertEqual(json.loads(path.read_text()), record)
        for directory in ('interrupt_receipts', 'queue_receipts', 'clear_receipts',
                          'effort_receipts', 'settings_receipts'):
            self.assertEqual(list((self.state / directory).glob('*.json')), [])
        [receipt_path] = (self.state / 'input_receipts').glob('*.json')
        receipt = json.loads(receipt_path.read_text())
        self.assertEqual((receipt['request_id'], receipt['status'], receipt['run_id'],
                          receipt['conversation_id'], receipt['reason']),
                         (send_id, 'refused_before_input', expected_ids['expected_run_id'],
                          expected_ids['expected_conversation_id'],
                          'session identity changed; refresh before sending'))
        self.assertNotIn('delivery_binding', receipt)
