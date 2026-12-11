"""Bounded proof for one original Claude offer after idle compaction."""
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import unittest
import uuid

HGS = Path(os.environ.get('HGS_TEST_BIN', Path(__file__).resolve().parents[1] / 'target/debug/hgs')).resolve()


@unittest.skipUnless(sys.platform in ('linux', 'darwin'), 'closed Claude status is Unix-only')
class ClaudeLateOutbox(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory(prefix='hgs-claude-late-outbox-')
        self.addCleanup(scratch.cleanup)
        root = Path(scratch.name).resolve()
        self.state, config = root / 'state', root / 'config'
        self.state.mkdir(mode=0o700)
        (config / 'swarm').mkdir(parents=True, mode=0o700)
        self.machine, self.session, self.run, self.conversation, self.request = (str(uuid.uuid4()) for _ in range(5))
        self.write(config / 'swarm/catalog.json', dict(node_id=self.machine, catalog={
            'schema': 1, 'swarm_id': str(uuid.uuid4()), 'operations': {},
        }))
        self.env = dict(os.environ, HOME=str(root), HGS_STATE_DIR=str(self.state),
                        HGS_CONFIG_DIR=str(config), HGS_SELF='test', HGS_PEERS='')
        for key in ('HGS_SESSION', 'HGS_SESSION_ID', 'HGS_RUN_ID', 'HGS_AGENT', 'TMUX', 'TMUX_PANE'):
            self.env.pop(key, None)
        self.name = 'claude/example/idle-compaction'
        self.digest = hashlib.sha256(b'original fixture request').hexdigest()
        self.text = 'Use the exact original queued message.\nKeep this second line intact.'
        self.submitted_ms = int(time.time() * 1000) - 30_000
        self.sent_ms = self.submitted_ms + 258
        self.transcript = root / f'{self.conversation}.jsonl'
        account = 'fixture'
        namespace = 'account:' + hashlib.sha256(json.dumps([account, '', '', ''], separators=(',', ':')).encode()).hexdigest()
        binding = dict(schema=1, machine_id=self.machine, session_id=self.session,
                       namespace=namespace, provider='claude')
        stem = hashlib.sha256(self.name.encode()).hexdigest()
        self.slot = self.state / f'{stem}.json'
        self.record = dict(version=1, name=self.name, agent='claude', session_id=self.session, account_id=account,
                           run_id=self.run, conversation_id=self.conversation, transcript=str(self.transcript),
                           input_pending_request=self.request, input_pending_digest=self.digest,
                           input_pending_text_sha256=hashlib.sha256(self.text.encode()).hexdigest(),
                           input_pending_at=self.submitted_ms / 1000, input_seen_at=(self.sent_ms + 23_000) / 1000)
        self.write(self.slot, self.record)
        receipts = self.state / 'input_receipts'
        receipts.mkdir(mode=0o700)
        self.receipt = receipts / f'{self.request}.json'
        self.write(self.receipt, dict(request_id=self.request, name=self.name, run_id=self.run,
                                     conversation_id=self.conversation, digest=self.digest, attachments=[],
                                     submitted_at=self.submitted_ms / 1000, submitted_text=self.text,
                                     status='in_progress', delivery='uncertain', transport='terminal',
                                     claude_outbox=True, composer='Press up to edit queued messages',
                                     uncertain_reason='Claude recorded no submission of this message',
                                     delivery_binding=binding))
        self.uuid, self.prompt = str(uuid.uuid4()), str(uuid.uuid4())
        self.queued = self.row('user', self.sent_ms + 22_699, promptSource='queued', sentAtMs=self.sent_ms,
                               origin={'kind': 'human'}, isSidechain=False, uuid=self.uuid, promptId=self.prompt,
                               message={'role': 'user', 'content': self.text})

    @staticmethod
    def write(path, value):
        path.write_text(json.dumps(value) + '\n')
        path.chmod(0o600)

    def row(self, kind, millis, **fields):
        return dict(type=kind, sessionId=self.conversation, **fields,
                    timestamp=datetime.fromtimestamp(millis / 1000, timezone.utc).isoformat(timespec='milliseconds'))

    def rows(self, *late, enqueue_ms=None):
        rows = [self.row('system', self.submitted_ms - 100, subtype='informational'),
                self.row('queue-operation', enqueue_ms or self.sent_ms + 1, operation='enqueue'),
                self.row('system', self.sent_ms + 22_000, subtype='compact_boundary'),
                self.row('user', self.sent_ms + 22_000, isCompactSummary=True,
                         message={'role': 'user', 'content': self.text}),
                self.row('attachment', self.sent_ms + 22_500, attachment={'type': 'model'}),
                self.row('system', self.sent_ms + 22_628, subtype='informational',
                         content='Compacted while idle, before the prompt cache expired'),
                self.row('queue-operation', self.sent_ms + 22_670, operation='dequeue'),
                *late]
        self.transcript.write_text(''.join(json.dumps(row) + '\n' for row in rows))

    def anchor(self, **fields):
        first_line = self.transcript.read_bytes().splitlines(keepends=True)[0]
        metadata = self.transcript.stat()
        receipt = json.loads(self.receipt.read_bytes())
        receipt['claude_outbox_transcript'] = dict(
            path=str(self.transcript), device=metadata.st_dev, inode=metadata.st_ino,
            offset=len(first_line), enter_at=(self.submitted_ms + 200) / 1000,
            deadline_at=(self.submitted_ms + 8_050) / 1000, **fields,
        )
        self.write(self.receipt, receipt)
        return metadata

    def status(self, *, scoped=False):
        args = ['delivery', 'outbox-status']
        query = dict(request_id=self.request, expected_run_id=self.run,
                     expected_conversation_id=self.conversation, input_sha256=self.digest)
        if scoped:
            args = ['__state', 'delivery', 'claude-outbox-status']
            query['expected_machine_id'] = self.machine
        return subprocess.run([str(HGS), *args, self.name, '--json'], env=self.env,
                              text=True, input=json.dumps(query), capture_output=True, timeout=5)

    def test_exact_late_queued_row_recovers_the_unknown_head_read_only(self):
        self.rows()
        self.anchor()
        self.assertNotEqual(self.status().returncode, 0)
        self.rows(self.queued)
        before = [path.read_bytes() for path in (self.receipt, self.slot, self.transcript)]
        for scoped in (False, True, False):
            with self.subTest(scoped=scoped):
                status = self.status(scoped=scoped)
                self.assertEqual(status.returncode, 0, status.stderr)
                proof = json.loads(status.stdout)
                self.assertEqual((proof['request_id'], proof['status'], proof['native']),
                                 (self.request, 'submitted', 'transcript'))
                self.assertEqual(proof['native_input'], {'uuid': self.uuid, 'prompt_id': self.prompt})
                self.assertEqual([path.read_bytes() for path in (self.receipt, self.slot, self.transcript)], before)

    def test_changed_binding_or_ambiguous_prompt_stays_unknown(self):
        cases = (
            (dict(self.record, run_id=str(uuid.uuid4())), (self.queued,)),
            (dict(self.record, account_id='other'), (self.queued,)),
            (self.record, (dict(self.queued, sessionId=str(uuid.uuid4())),)),
            (self.record, (self.queued, dict(self.queued, uuid=str(uuid.uuid4())))),
            (self.record, (self.queued, dict(self.queued, uuid=None))),
            (self.record, (dict(self.queued, sentAtMs=self.sent_ms - 5),)),
            (self.record, (dict(self.queued, message={'role': 'user', 'content': self.text + ' '}),)),
        )
        for record, rows in cases:
            self.write(self.slot, record)
            self.rows(*rows)
            self.anchor()
            for scoped in (False, True):
                status = self.status(scoped=scoped)
                self.assertNotEqual(status.returncode, 0, status.stdout)
                self.assertEqual(status.stdout, '')

    def test_receipt_anchor_refuses_a_replaced_transcript(self):
        self.rows(self.queued)
        metadata = self.anchor()
        valid = self.status()
        self.assertEqual(valid.returncode, 0, valid.stderr)
        previous = self.transcript.rename(self.transcript.with_suffix('.retained'))
        self.transcript.write_bytes(previous.read_bytes())
        self.assertNotEqual(self.transcript.stat().st_ino, metadata.st_ino)
        status = self.status()
        self.assertNotEqual(status.returncode, 0, status.stdout)
        self.assertEqual(status.stdout, '')

    def test_exact_queued_pair_outside_the_enter_window_stays_unknown(self):
        for offset in (199, 8_051):
            enqueue = self.submitted_ms + offset
            self.rows(dict(self.queued, sentAtMs=enqueue - 1), enqueue_ms=enqueue)
            # Include the previous head's pre-paste field so it evaluates
            # the same exact pair with its wider window.
            self.anchor(pasted_at=(self.submitted_ms + 50) / 1000)
            for scoped in (False, True):
                with self.subTest(offset=offset, scoped=scoped):
                    status = self.status(scoped=scoped)
                    self.assertNotEqual(status.returncode, 0, status.stdout)
                    self.assertEqual(status.stdout, '')

    def test_unanchored_legacy_receipt_stays_unknown(self):
        self.rows(self.queued)
        for scoped in (False, True):
            status = self.status(scoped=scoped)
            self.assertNotEqual(status.returncode, 0, status.stdout)
            self.assertEqual(status.stdout, '')

    def test_second_enqueue_after_the_user_row_keeps_the_closed_window_ambiguous(self):
        queued_at = self.submitted_ms + 1_000
        rows = [self.row('system', self.submitted_ms - 100, subtype='informational'),
                self.row('queue-operation', self.sent_ms + 1, operation='enqueue'),
                dict(self.queued, timestamp=self.row('user', queued_at)['timestamp']),
                self.row('queue-operation', queued_at + 100, operation='enqueue')]
        self.transcript.write_text(''.join(json.dumps(row) + '\n' for row in rows))
        self.anchor()
        for scoped in (False, True):
            status = self.status(scoped=scoped)
            self.assertNotEqual(status.returncode, 0, status.stdout)
            self.assertEqual(status.stdout, '')
