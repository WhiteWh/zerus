"""Opt-in native refusal proof; private records and a scripted terminal only."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest import mock
import uuid

import test_input
from test_delivery_receipt import MACHINE, SESSION


@unittest.skipUnless(test_input.TMUX and os.name != 'nt', 'private Unix terminal fixture')
class NativeSendOutcome(unittest.TestCase):
    def setUp(self):
        self.fixture = test_input.InputTransport(methodName='runTest')
        with mock.patch.object(tempfile, 'tempdir', str(Path(tempfile.gettempdir()).resolve())):
            self.fixture.setUp()
        self.addCleanup(self.fixture.tearDown)
        f = self.fixture
        f.env['HGS_PEERS'] = ''
        f.record.update(session_id=SESSION, phase='input')
        f.write_record()
        folder = f.root / 'config/swarm'
        folder.mkdir(parents=True, mode=0o700)
        (f.root / 'config').chmod(0o700)
        catalog = folder / 'catalog.json'
        catalog.write_text(json.dumps(dict(node_id=MACHINE,
            catalog=dict(schema=1, swarm_id=SESSION, operations={}), bindings={})))
        catalog.chmod(0o600)
        home = f.root / 'native-codex'
        home.mkdir(mode=0o700)
        f.env['CODEX_HOME'] = str(home)
        self.request = f.payload(text='  exact original e\u0301\nkept message  ')
        self.raw = '{\n ' + json.dumps(self.request, separators=(',', ':'))[1:-1] + '\n}\n'
        self.receipt = f.state / 'input_receipts' / (self.request['request_id'] + '.json')

    def send(self, raw=None, versioned=True):
        return subprocess.run([str(test_input.HGS), 'send', self.fixture.name,
            *(['--delivery-outcome-v2'] if versioned else []), '--json'],
            input=self.raw if raw is None else raw, text=True, capture_output=True,
            env=self.fixture.env, timeout=10)

    def lookup(self, **updates):
        query = dict(schema=2, request_id=str(uuid.uuid4()), message_request_id=self.request['request_id'],
            expected_machine_id=MACHINE, expected_session_id=SESSION,
            expected_run_id=self.fixture.run_id, expected_conversation_id=self.fixture.conversation_id,
            provider='codex', native_digest=hashlib.sha256(self.raw.encode()).hexdigest())
        query.update(updates)
        p = subprocess.run([str(test_input.HGS), 'delivery', 'receipt', self.fixture.name, '--json'],
            input=json.dumps(query), text=True, capture_output=True, env=self.fixture.env, timeout=10)
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        return json.loads(p.stdout)

    def refused(self):
        before = self.fixture.received()
        p = self.send()
        self.assertEqual(p.returncode, 1, p.stdout + p.stderr)
        self.assertTrue(p.stdout.strip(), 'closed native refusal must survive as a versioned outcome')
        result = json.loads(p.stdout)
        self.assertEqual((result['schema'], result['status'], result['proof']),
                         (2, 'not_offered', 'native_input_lock'))
        self.assertEqual((result['request_id'], result['name'], result['machine_id'], result['session_id']),
                         (self.request['request_id'], self.fixture.name, MACHINE, SESSION))
        self.assertEqual((result['run_id'], result['conversation_id'], result['provider'], result['native_digest']),
                         (self.fixture.run_id, self.fixture.conversation_id, 'codex',
                          hashlib.sha256(self.raw.encode()).hexdigest()))
        self.assertEqual(self.fixture.received(), before)
        record = json.loads(self.fixture.record_path.read_text())
        self.assertNotIn('input_pending_at', record)
        self.assertNotIn('input_pending_request', record)
        return result

    def test_live_refusal_is_exact_and_terminal_only_when_opted_in(self):
        result = self.refused()
        original = self.receipt.read_bytes(), self.receipt.stat().st_mtime_ns
        # Becoming ready cannot turn this spent ID into input, through either API.
        self.fixture.record['phase'] = 'idle'
        self.fixture.write_record()
        before = self.fixture.received()
        duplicate = self.send()
        self.assertEqual(duplicate.returncode, 1, duplicate.stderr)
        self.assertEqual(json.loads(duplicate.stdout), result)
        self.assertEqual((self.receipt.read_bytes(), self.receipt.stat().st_mtime_ns), original)
        legacy = self.send(versioned=False)
        self.assertNotEqual(legacy.returncode, 0)
        self.assertEqual(self.fixture.received(), before)
        for raw in (self.raw + ' ', self.raw.replace('kept message', 'changed message')):
            p = self.send(raw)
            self.assertNotEqual(p.returncode, 0)
            self.assertNotIn('"not_offered"', p.stdout)
        self.assertEqual(self.fixture.received(), before)
        recovered = self.lookup()
        self.assertEqual((recovered['schema'], recovered['status'], recovered['proof']),
                         (2, 'not_offered', 'native_input_lock'))
        self.assertEqual(recovered['message_request_id'], self.request['request_id'])
        self.assertEqual(self.lookup(schema=1)['status'], 'unknown')
        self.assertEqual((self.receipt.read_bytes(), self.receipt.stat().st_mtime_ns), original)
        self.assertEqual(self.fixture.received(), before)
        # A separate explicit new UUID can send; the old negative stays spent.
        next_request = {**self.request, 'request_id': str(uuid.uuid4()), 'text': 'Explicit new message'}
        next_raw = json.dumps(next_request)
        sent = self.send(next_raw)
        self.assertEqual(sent.returncode, 0, sent.stdout + sent.stderr)
        self.assertEqual(json.loads(sent.stdout)['status'], 'submitted')
        self.fixture.wait_for(lambda: self.fixture.received().endswith(b'\r'))
        sent_keys = self.fixture.received()
        repeated = self.send(next_raw)
        self.assertEqual(repeated.returncode, 0, repeated.stdout + repeated.stderr)
        self.assertEqual(json.loads(repeated.stdout), json.loads(sent.stdout))
        self.assertEqual(self.fixture.received(), sent_keys)
        self.assertEqual((self.receipt.read_bytes(), self.receipt.stat().st_mtime_ns), original)

    def test_guarded_outbox_waits_for_the_empty_prompt_and_reuses_the_original(self):
        f = self.fixture
        f.record.update(phase='idle', activity='idle')
        f.write_record()
        f.screen('\x1b[2J\x1b[H› draft', '7:0')
        raw = json.dumps({**self.request, 'only_when_idle': True})
        query = {key: self.request[key] for key in ('request_id', 'expected_run_id', 'expected_conversation_id')}
        query['input_sha256'] = hashlib.sha256(raw.encode()).hexdigest()

        def invoke(args, body):
            result = subprocess.run([str(test_input.HGS), *args], input=body, text=True,
                                    capture_output=True, env=f.env, timeout=10)
            self.assertEqual(result.returncode, 0, result.stderr)
            return json.loads(result.stdout)

        send = ['send', f.name, '--when-idle', '--json']
        check = ['delivery', 'outbox-status', f.name, '--json']
        before = f.received()
        self.assertEqual(invoke(send, raw)['status'], 'waiting_for_idle')
        self.assertEqual(invoke(check, json.dumps(query))['status'], 'waiting_for_idle')
        self.assertEqual(f.received(), before)
        f.screen('\x1b[2J\x1b[H› ', '2:0')
        accepted = invoke(send, raw)
        self.assertEqual(accepted['status'], 'submitted')
        self.assertEqual(accepted['request_id'], self.request['request_id'])
        f.wait_for(lambda: f.received().endswith(b'\r'))
        entered = f.received()
        self.assertEqual(invoke(send, raw), accepted)
        self.assertEqual(f.received(), entered)

    def test_bound_first_message_acknowledgement_replays_after_session_start(self):
        f = self.fixture
        f.fresh_unconfirmed()
        raw = json.dumps(dict(self.request, expected_conversation_id=''))
        sent = self.send(raw, versioned=False)
        self.assertEqual(sent.returncode, 0, sent.stdout + sent.stderr)
        acknowledgement = json.loads(sent.stdout)
        self.assertTrue(acknowledgement['first_message'])
        self.assertEqual(acknowledgement['conversation_id'], '')
        self.assertEqual(acknowledgement['delivery_binding']['session_id'], SESSION)
        f.wait_for(lambda: f.received().endswith(b'\r'))
        input_bytes = f.received()
        stored = self.receipt.read_bytes()

        hook = subprocess.run(
            [str(test_input.HGS), '__state', 'hook'],
            env=dict(f.env, HGS_SESSION=f.name, HGS_RUN_ID=f.run_id),
            input=json.dumps(dict(hook_event_name='SessionStart', session_id=f.conversation_id)),
            capture_output=True, text=True, timeout=10,
        )
        self.assertEqual(hook.returncode, 0, hook.stderr)
        self.assertEqual(f.inspect()['conversation_id'], f.conversation_id)
        repeated = self.send(raw, versioned=False)
        self.assertEqual(repeated.returncode, 0, repeated.stdout + repeated.stderr)
        self.assertEqual(json.loads(repeated.stdout), acknowledgement)
        self.assertEqual(self.receipt.read_bytes(), stored)
        self.assertEqual(f.received(), input_bytes)
        f.record = json.loads(f.record_path.read_text())
        f.record['run_id'] = str(uuid.uuid4())
        f.write_record()
        changed_run = self.send(raw, versioned=False)
        self.assertNotEqual(changed_run.returncode, 0)
        self.assertEqual(changed_run.stdout, '')
        self.assertEqual(self.receipt.read_bytes(), stored)
        self.assertEqual(f.received(), input_bytes)

    def test_guarded_wait_and_original_acknowledgement_follow_rename(self):
        import base64
        f = self.fixture
        old = f.name
        f.name = 'codex/sample-project/original'
        terminal = f.tmux('display-message', '-p', '-t', '=' + old + ':', '#{session_id}').strip()
        f.tmux('rename-session', '-t', terminal, f.name)
        f.record_path.unlink()
        f.record_path = f.state / (hashlib.sha256(f.name.encode()).hexdigest() + '.json')
        f.record.update(name=f.name, phase='idle', activity='idle')
        f.write_record()
        f.screen('\x1b[2J\x1b[H› draft', '7:0')
        request = {**self.request, 'text': 'Exact original [File #1]', 'only_when_idle': True,
                   'attachments': [{'name': 'one.txt', 'mime': 'text/plain',
                                    'data_base64': base64.b64encode(b'original file').decode()}]}
        raw = json.dumps(request)

        def cli(*args, body=None):
            return subprocess.run([str(test_input.HGS), *args], input=body, text=True,
                                  capture_output=True, env=f.env, timeout=10)

        def checked(*args, body=None):
            result = cli(*args, body=body)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            return result.stdout

        def offer(name, body=raw, session=SESSION):
            return cli('send', name, '--session-id', session, '--when-idle', '--json', body=body)

        before = f.received()
        waiting = offer(f.name)
        self.assertEqual(waiting.returncode, 0, waiting.stdout + waiting.stderr)
        self.assertEqual(json.loads(waiting.stdout)['status'], 'waiting_for_idle')
        self.assertEqual(f.received(), before)
        renamed = 'codex/sample-project/renamed'
        checked('rename', f.name, renamed)
        waiting_original = self.receipt.read_bytes()
        replacement = str(uuid.uuid4())
        self.assertFalse(f.record_path.exists(), 'the private old label is available for reuse')
        f.record_path.write_text(json.dumps(dict(f.record, session_id=replacement)))
        refused = offer(f.name, session=replacement)
        self.assertNotEqual(refused.returncode, 0)
        self.assertIn('request ID belongs to another session', refused.stderr)
        self.assertEqual(self.receipt.read_bytes(), waiting_original)
        self.assertEqual(f.received(), before)
        f.screen('\x1b[2J\x1b[H› ', '2:0')
        accepted = offer(renamed)
        self.assertEqual(accepted.returncode, 0, accepted.stdout + accepted.stderr)
        acknowledgement = json.loads(accepted.stdout)
        self.assertEqual(acknowledgement['request_id'], request['request_id'])
        self.assertEqual(acknowledgement['status'], 'submitted')
        self.assertEqual(acknowledgement['delivery_binding']['session_id'], SESSION)
        self.assertEqual(Path(acknowledgement['attachments'][0]['path']).read_bytes(), b'original file')
        f.wait_for(lambda: f.received().endswith(b'\r'))
        typed = f.received()
        self.assertEqual(typed.count(b'\r'), 1)
        stored = self.receipt.read_bytes()
        self.assertEqual(json.loads(checked('send', renamed, '--json', body=raw)), acknowledgement)
        final = 'codex/sample-project/final'
        checked('rename', renamed, final)
        repeated = offer(final)
        self.assertEqual(repeated.returncode, 0, repeated.stdout + repeated.stderr)
        self.assertEqual(json.loads(repeated.stdout), acknowledgement)
        self.assertEqual(json.loads(checked('send', final, '--json', body=raw)), acknowledgement)
        reused = f.state / (hashlib.sha256(renamed.encode()).hexdigest() + '.json')
        self.assertFalse(reused.exists())
        reused.write_text(json.dumps(dict(f.record, name=renamed, session_id=str(uuid.uuid4()))))
        for flags in (('--when-idle',), ()):
            refused = cli('send', renamed, *flags, '--json', body=raw)
            self.assertNotEqual(refused.returncode, 0)
            self.assertIn('request ID belongs to another session', refused.stderr)
            self.assertEqual(refused.stdout, '')
        self.assertEqual(self.receipt.read_bytes(), stored)
        changed = offer(final, raw.replace('b3JpZ2luYWwgZmlsZQ==', 'ZGlmZmVyZW50IGZpbGU='))
        self.assertNotEqual(changed.returncode, 0)
        self.assertEqual(f.received(), typed)

    def test_legacy_negative_stays_retryable_and_is_never_v2_lookup_proof(self):
        p = self.send(versioned=False)
        self.assertNotEqual(p.returncode, 0)
        self.assertEqual(p.stdout, '')
        self.assertEqual(json.loads(self.receipt.read_bytes())['status'], 'refused_before_input')
        self.assertEqual(self.lookup()['status'], 'unknown')
        self.fixture.record['phase'] = 'idle'
        self.fixture.write_record()
        p = self.send(versioned=False)
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        self.assertEqual(json.loads(p.stdout)['status'], 'submitted')

    def test_foreign_corrupt_missing_or_unrecognized_terminal_evidence_stays_unknown(self):
        self.refused()
        original = self.receipt.read_bytes()
        record = json.loads(original)
        for key, value in [('refusal_schema', 1), ('status', 'in_progress'), ('status', 'preparing'),
            ('request_id', str(uuid.uuid4())), ('name', 'codex/foreign'), ('run_id', 'foreign'),
            ('conversation_id', 'foreign'), ('digest', 'b' * 64), ('first_message', True),
            ('transport', 'host'), ('reason', ''), ('expires_at', 0)]:
            with self.subTest(key=key, value=value):
                changed = {**record, key: value}
                self.receipt.write_text(json.dumps(changed))
                before = self.receipt.read_bytes(), self.fixture.received()
                result = self.lookup()
                self.assertEqual(result['status'], 'unknown')
                self.assertNotIn('proof', result)
                self.assertEqual((self.receipt.read_bytes(), self.fixture.received()), before)
        for key in ('machine_id', 'session_id', 'provider', 'namespace'):
            changed = json.loads(original)
            changed['delivery_binding'][key] = 'foreign'
            self.receipt.write_text(json.dumps(changed))
            self.assertEqual(self.lookup()['status'], 'unknown', key)
        for data in (b'{bad', original[:-1] + b',"refusal_schema":2}',
                     original[:-1] + b',"delivery_binding":null}', original + b' ' * 8192):
            self.receipt.write_bytes(data)
            self.assertEqual(self.lookup()['status'], 'unknown')
        self.receipt.unlink()
        self.assertEqual(self.lookup()['status'], 'unknown')
        target = self.receipt.parent / 'foreign-original.json'
        target.write_bytes(original)
        target.chmod(0o600)
        self.receipt.symlink_to(target)
        self.assertEqual(self.lookup()['status'], 'unknown')
        self.receipt.unlink()
        os.mkfifo(self.receipt, mode=0o600)
        self.assertEqual(self.lookup()['status'], 'unknown')

    def test_foreign_query_never_settles_the_original_and_reads_never_repair(self):
        self.refused()
        original = self.receipt.read_bytes(), self.receipt.stat().st_mtime_ns
        for key, value in [('expected_session_id', str(uuid.uuid4())), ('expected_run_id', 'foreign'),
                           ('expected_conversation_id', 'foreign'), ('provider', 'kimi'),
                           ('native_digest', 'b' * 64), ('agent_id', 'foreign')]:
            result = self.lookup(**{key: value})
            self.assertEqual(result['status'], 'unknown', key)
            self.assertNotIn('proof', result)
        self.assertEqual((self.receipt.read_bytes(), self.receipt.stat().st_mtime_ns), original)

    def test_missing_binding_spends_the_opted_in_uuid_without_claiming_not_offered(self):
        del self.fixture.record['session_id']
        self.fixture.write_record()
        # A legacy record without a durable ID must not get a guessed binding.
        p = self.send()
        self.assertNotEqual(p.returncode, 0)
        self.assertNotIn('"not_offered"', p.stdout)
        original = self.receipt.read_bytes()
        self.assertEqual(json.loads(original)['status'], 'not_offered')
        self.assertNotIn('delivery_binding', json.loads(original))
        self.assertEqual(self.lookup()['status'], 'unknown')
        self.fixture.record.update(session_id=SESSION, phase='idle')
        self.fixture.write_record()
        self.assertNotEqual(self.send().returncode, 0)
        self.assertNotEqual(self.send(versioned=False).returncode, 0)
        self.assertEqual(self.receipt.read_bytes(), original)
        self.assertEqual(self.fixture.received(), b'')

    def test_post_marker_failure_is_unknown_even_when_stderr_claims_not_offered(self):
        f = self.fixture
        f.record['phase'] = 'idle'
        f.write_record()
        original = (f.bin / 'tmux').read_text()
        f.script('tmux', '#!/bin/sh\nif [ "$1" = paste-buffer ]; then '
                 'echo "not offered; refused before typing" >&2; exit 42; fi\n' + original.split('\n', 1)[1])
        p = self.send()
        self.assertNotEqual(p.returncode, 0)
        self.assertNotIn('"not_offered"', p.stdout)
        retained = self.receipt.read_bytes()
        self.assertEqual(json.loads(retained)['status'], 'in_progress')
        self.assertEqual(self.lookup()['status'], 'unknown')
        again = self.send()
        self.assertNotEqual(again.returncode, 0)
        self.assertEqual(self.receipt.read_bytes(), retained)
        self.assertEqual(f.received(), b'')


if __name__ == '__main__':
    unittest.main()
