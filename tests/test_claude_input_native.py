"""Exact message acceptance by real Claude using a private home and localhost API."""
import re
import shlex
import subprocess
import sys
import time
import unittest
import json
from pathlib import Path
import test_input as fixtures
import test_claude_questions_native as native


def identity_recorder(root):
    """A hook command that appends each payload it receives to a log."""
    import shlex
    path = root / 'observe-native-hook.py'
    path.write_text('import json, sys\nfrom pathlib import Path\n'
                    'event = json.load(sys.stdin)\n'
                    'with Path(sys.argv[1]).open(\'a\') as output:\n'
                    '    output.write(json.dumps(event) + \'\\n\')\n')
    log = root / 'native-hook.jsonl'
    return log, shlex.join([sys.executable, str(path), str(log)])


def identity_rows(path):
    if not path.is_file():
        return []
    return [json.loads(line) for line in path.read_bytes().splitlines(keepends=True)
            if line.endswith(b'\n')]


def canonical_uuid(value):
    import uuid
    return isinstance(value, str) and str(uuid.UUID(value)) == value


@unittest.skipUnless(native.CLAUDE, 'Set HGS_CLAUDE_TEST_BIN for isolated native message coverage')
class NativeClaudeInput(unittest.TestCase):
    message_fixture = True
    native_env = ('DISABLE_AUTOUPDATER=1',)
    def native_settings(self, work):
        if self._testMethodName == 'test_advisor_setting_in_the_native_model_request':
            import uuid
            self.advisor_session_id = str(uuid.uuid4())
            command = shlex.join([str(fixtures.HGS), '__state', 'hook'])
            return {'hooks': {event: [{'hooks': [{'type': 'command', 'command': command, 'timeout': 15}]}]
                              for event in ('UserPromptSubmit', 'Stop')}}
        if 'native_identity' in self._testMethodName:
            # A recorder of Claude's own UserPromptSubmit payloads.
            self.hook_log, command = identity_recorder(self.root)
            return {'hooks': {'UserPromptSubmit': [{'hooks': [
                {'type': 'command', 'command': command, 'timeout': 5}]}]}}
        if 'pending_settings_then_message' not in self._testMethodName:
            return {}
        import copy
        from claude_catalog_fixture import CatalogFixture
        from test_claude_settings_native import CATALOG, EFFORTS
        catalog = copy.deepcopy(CATALOG)
        catalog['catalog']['config']['models'].append(dict(
            id='claude-fable-5-2', name='Fable 5.2', short_name='Fable', section='overflow',
            thinking=dict(type='effort', effort_options=EFFORTS)))
        (self.root / '.claude/cache/model-catalog').mkdir(parents=True)
        self.catalog_fixture = CatalogFixture(self.root, catalog)
        self.addCleanup(self.catalog_fixture.close)
        self.catalog_fixture.seed(self.root)
        self.native_env = (*self.native_env, *[key + '=' + value for key, value in self.catalog_fixture.environment().items()])
        return dict(model='opus', effortLevel='medium')
    def setUp(self):
        native.NativeClaudeQuestions.setUp(self)
        dismissed = False
        def ready():
            nonlocal dismissed
            screen = self.screen()
            if not dismissed and 'Make auto mode your default permission mode?' in screen and 'No, keep' in screen:
                self.tmux('send-keys', '-t', self.pane, 'Down')
                self.wait_for(lambda: re.search(r'❯ No, keep', self.screen()))
                time.sleep(.2)
                self.tmux('send-keys', '-t', self.pane, 'Enter')
                dismissed = True
                return False
            return re.search(r'^❯\s*$', screen, re.M)
        self.wait_for(ready)
    script = fixtures.InputTransport.script
    tmux = fixtures.InputTransport.tmux
    def write_record(self):
        # The startup turn can still be writing Stop when the composer appears.
        # Publish the Advisor requester's ID in the very first record, so both
        # the hook and this fixture always refer to the same session.
        if hasattr(self, 'advisor_session_id'):
            self.record['session_id'] = self.advisor_session_id
        fixtures.InputTransport.write_record(self)

    wait_for = native.NativeClaudeQuestions.wait_for
    screen = native.NativeClaudeQuestions.screen
    send = fixtures.InputTransport.send
    payload = fixtures.InputTransport.payload

    def turn_requests_since(self, before):
        # Claude 2.1.346 can issue a session-title inference on every
        # message. Account for it separately, using the full native envelope
        # so a prompt that quotes the title instructions still counts.
        turns = []
        offered = self.native_requests[before:]
        for body in offered:
            match body:
                case {'tools': [], 'system': [*_, {'type': 'text', 'text': str(system)}],
                      'messages': [{'role': 'user', 'content': [{'type': 'text', 'text': str(prompt)}]}]} if (
                        system.startswith('You are naming a coding session so the user can pick it out of a long list of sessions.')
                        and prompt.startswith('<tools-used-before-summary>')
                        and '</tools-used-before-summary>\n<session>\n' in prompt
                        and '\n</session>\n\nWrite the title in the predominant language of the session' in prompt):
                    continue
                case _:
                    turns.append(body)
        if len(offered) != len(turns):
            print('ZERUS_NATIVE_TITLE_CALLS=' + json.dumps(dict(
                case=self.id(), total=len(offered), titles=len(offered) - len(turns), other=len(turns))), flush=True)
        return turns

    def accepted(self, text):
        return sum(row.get('type') == 'user' and row.get('message', {}).get('content') == text
                   for row in native.records(self.record['transcript']))

    @unittest.skipUnless(sys.platform in ('linux', 'darwin'), 'Advisor hook platforms')
    def test_advisor_setting_in_the_native_model_request(self):
        from advisor_fixture import setting

        candidate = 'codex/fixture/claude-advisor'
        binding = setting(self.state, self.record, candidate)

        def turn(text):
            before = len(self.native_requests)
            self.send(self.payload(text=text))

            def composer_request():
                for body in self.native_requests[before:]:
                    # The background title request also quotes the prompt, inside <session>.
                    user = next((message for message in reversed(body.get('messages', []))
                                 if message.get('role') == 'user'), {})
                    content = user.get('content', [])
                    if isinstance(content, str):
                        if content == text:
                            return body
                    elif any(part.get('type') == 'text' and part.get('text') == text for part in content):
                        return body

            request = self.wait_for(composer_request)
            self.assertEqual(json.loads(self.record_path.read_text())['session_id'], self.advisor_session_id)
            self.wait_for(lambda: re.search(r'^❯\s*$', self.screen(), re.M))
            return json.dumps(request)

        context = turn('Check the assigned Claude advisor.')
        self.assertIn(candidate, context)
        self.assertIn(binding['id'], context)
        setting(self.state, self.record, None)
        self.assertIn('This session has no assigned Advisor', turn('Check the cleared Claude advisor.'))

    def test_trailing_backslash_starts_one_turn_with_the_exact_message(self):
        text = 'Continue the fixture\\'
        payload = self.payload(text=text)
        try:
            receipt = self.send(payload)
        except AssertionError as error:
            raise AssertionError(str(error) + '\n' + self.screen()) from error
        self.assertEqual(receipt['text'], text)
        self.wait_for(lambda: self.accepted(text))
        self.assertEqual(self.accepted(text), 1)
        self.assertEqual(self.send(payload), receipt)
        self.assertEqual(self.accepted(text), 1)

    def test_multiline_message_ending_in_backslashes_is_preserved(self):
        text = 'Literal paths:\nfixture\\\\'
        self.send(self.payload(text=text))
        self.wait_for(lambda: self.accepted(text))

    def test_leading_absolute_path_is_literal_message_text(self):
        # A command-named directory must not invoke /help or file completion.
        text = '/help/fixture/capture.png\nWhat is shown in this screenshot?'
        payload = self.payload(text=text)
        receipt = self.send(payload)
        self.assertEqual(receipt['text'], text)
        self.wait_for(lambda: self.accepted(text))
        self.assertEqual(self.accepted(text), 1)

        self.assertEqual(self.send(payload), receipt)
        self.assertEqual(self.accepted(text), 1)

    def test_native_refusal_has_an_opted_in_terminal_outcome(self):
        import native_send_outcome
        native_send_outcome.refused_draft(self, self.name, self.record, self.screen,
                                         lambda: len(self.native_requests))

    def test_id_hidden_pending_settings_then_message_makes_one_model_call_and_keeps_defaults(self):
        self.pending_message()

    def test_native_identity_the_send_witnessed_is_the_hooks_prompt(self):
        # zerus-46l1q review R3-1 (the reviewer's probe): one natural
        # UserPromptSubmit, one typed user row and the send's own receipt name
        # the same prompt, so the person turn's hook joins exactly the input
        # the send saw.
        text = 'Review fixture: check a normal Claude input identity.'
        receipt = self.send(self.payload(text=text))
        self.assertEqual(receipt['status'], 'submitted')
        self.wait_for(lambda: self.accepted(text))
        hooks = [event for event in identity_rows(self.hook_log) if event.get('prompt') == text]
        rows = [row for row in native.records(self.record['transcript'])
                if row.get('type') == 'user' and row.get('message', {}).get('content') == text]
        self.assertEqual((len(hooks), len(rows)), (1, 1))
        self.assertTrue(canonical_uuid(hooks[0].get('prompt_id')))
        self.assertEqual(hooks[0]['prompt_id'], rows[0].get('promptId'))
        self.assertEqual(receipt['native'], 'transcript')
        self.assertEqual(receipt['native_input'],
                         {'prompt_id': rows[0]['promptId'], 'uuid': rows[0]['uuid']})

    def test_native_identity_send_and_its_pinned_claude_hook(self):
        # This whole fixture (agent, tmux, hooks and hgs) also runs in a
        # private PID namespace. No caller process outside it is required.
        import os
        import shutil
        import hook_caller_fixtures

        def call(*args, env=None, payload):
            return subprocess.run([str(fixtures.HGS), *args], env=env or self.env,
                                  input=json.dumps(payload), text=True, capture_output=True, timeout=12)

        in_namespace = os.environ.get('HGS_TEST_WHOLE_PID_NAMESPACE') == '1'
        namespace_reason = 'inside a separate process namespace'
        request = self.payload(text='One ordinary Claude send to the exact live run.')
        if in_namespace:
            self.assertEqual(Path('/proc/1/stat').read_text().split(') ', 1)[1].split()[1], '0')
        self.assertEqual(self.accepted(request['text']), 0)
        receipt = self.send(request)
        self.assertEqual(receipt['status'], 'submitted')
        self.wait_for(lambda: self.accepted(request['text']) == 1)
        replay = call('__state', 'send', self.name, '--json', payload=request)
        self.assertEqual(replay.returncode, 0, replay.stderr)
        self.assertEqual(json.loads(replay.stdout), receipt)
        self.assertEqual(self.accepted(request['text']), 1)

        event, = [row for row in identity_rows(self.hook_log) if row.get('prompt') == request['text']]
        env = dict(self.env, HGS_SESSION=self.name, HGS_RUN_ID=self.run_id)
        impostor = call('__state', 'hook', env=env, payload=event)
        self.assertIn('Claude hook caller cannot be proven', impostor.stderr)
        if in_namespace:
            marked = hook_caller_fixtures.run(self, event, dict(env, HGS_AGENT='dsh'))
            self.assertIn(namespace_reason, marked.stderr)
            pinned = json.loads(self.record_path.read_bytes())
            unpinned = dict(pinned)
            unpinned.pop('pid')
            unpinned.pop('process_start')
            self.record_path.write_text(json.dumps(unpinned))
            try:
                refused = hook_caller_fixtures.run(self, event, env)
                self.assertIn(namespace_reason, refused.stderr)
            finally:
                self.record_path.write_text(json.dumps(pinned))
        admitted = hook_caller_fixtures.run(self, event, env)
        self.assertEqual(admitted.returncode, 0, admitted.stderr)
        self.assertNotIn('Claude hook caller cannot be proven', admitted.stderr)
        current = json.loads(self.record_path.read_bytes())
        self.assertGreater(current.get('input_seen_at', 0), 0)
        self.assertEqual(current['conversation_id'], self.conversation_id)
        self.assertNotIn('person_turn', current)

        negative = self.payload(text='This unverified request must never reach Claude.')
        if in_namespace:
            for markers in ({'HGS_AGENT': 'dsh'}, {'HGS_DSH_CALL_TOKEN': 'fixture'},
                            {'HGS_SESSION': 'dsh/fixture/hidden'}):
                blocked = call('send', self.name, '--json', payload=negative, env=dict(self.env, **markers))
                self.assertNotEqual(blocked.returncode, 0)
                self.assertIn(namespace_reason, blocked.stderr)
            remote = call('--dry-run', '@peer', 'send', self.name, '--json', payload=negative,
                          env=dict(self.env, HGS_PEERS='peer'))
            self.assertNotEqual(remote.returncode, 0)
            self.assertIn(namespace_reason, remote.stderr)
            self.assertNotIn('ssh', remote.stdout)
            for client in ('local', 'fixture-peer'):
                refused = call('--client', client, 'send', self.name, '--json', payload=negative)
                self.assertNotEqual(refused.returncode, 0)
                self.assertIn(namespace_reason, refused.stderr)
            job = self.state / 'recovery/jobs' / self.record_path.name
            job.parent.mkdir(parents=True)
            original_job = json.dumps(dict(state='waiting', identity=[self.run_id, self.conversation_id]))
            job.write_text(original_job)
            recovery_input = self.payload(text='Input must not replace automatic recovery.')
            refused = call('send', self.name, '--json', payload=recovery_input)
            self.assertNotEqual(refused.returncode, 0)
            self.assertIn('Automatic recovery owns the next input', refused.stderr)
            fixtures.InputTransport.assert_refusal(self, recovery_input)
            self.assertEqual(job.read_text(), original_job)
            self.assertEqual(self.accepted(recovery_input['text']), 0)
            job.unlink()
            wrong_run = dict(negative, expected_run_id=self.conversation_id)
            stale = call('send', self.name, '--json', payload=wrong_run)
            self.assertNotEqual(stale.returncode, 0)
            self.assertIn('session identity changed', stale.stderr)
            bad_record = self.state / 'dsh/hosts' / ('a' * 16) / 'host.identity.json'
            bad_record.parent.mkdir(parents=True)
            bad_record.write_text('{}')
            damaged = call('send', self.name, '--json', payload=negative)
            self.assertNotEqual(damaged.returncode, 0)
            self.assertIn('Cannot verify the DeepSeek agent host record', damaged.stderr)
            bad_record.unlink()
            bad_record.parent.rmdir()

        if node := shutil.which('node'):
            # The conventional native host argv is visible in this same
            # namespace. The script only runs one read of the production gate.
            entry = self.root / 'node_modules/@deepseek-ai/dsh/lib/bin.js'
            entry.parent.mkdir(parents=True)
            entry.write_text("const {spawnSync}=require('node:child_process');"
                             "const p=spawnSync(process.env.PROBE_HGS, "
                             "['send', process.env.PROBE_TARGET, '--json'], {stdio: 'inherit'});"
                             "process.exit(p.status ?? 99);")
            blocked = subprocess.run([node, str(entry), '--no-open'], input=json.dumps(negative),
                                     text=True, capture_output=True, timeout=12, env=dict(
                                         self.env, PROBE_HGS=str(fixtures.HGS), PROBE_TARGET=self.name))
            self.assertNotEqual(blocked.returncode, 0)
            self.assertIn('unregistered DeepSeek agent host', blocked.stderr)

        self.assertEqual(self.accepted(negative['text']), 0)
        self.assertFalse((self.state / 'input_receipts' / (negative['request_id'] + '.json')).exists())

    def test_pending_settings_then_message_keeps_its_receipt_identity(self):
        # zerus-46l1q review R3-4 (the reviewer's probe): after an ordinary
        # send, a message that applies pending settings first publishes the
        # same acceptance metadata as the ordinary writer for its new input.
        import hashlib
        text = 'Review fixture: complete an ordinary send before scheduling model settings.'
        original = self.send(self.payload(text=text))
        self.wait_for(lambda: self.accepted(text))
        current = json.loads(self.record_path.read_bytes())
        self.assertEqual(current['input_pending_request'], original['request_id'])
        self.assertEqual(current['input_pending_digest'], original['digest'])
        # This private model fixture observes the reply directly instead of
        # installing the Zerus activity hook: supply that settled observation.
        current['last_event_at'] = time.time()
        current['input_seen_at'] = current['last_event_at']
        current['main_done'] = True
        current['active_tools'] = {}
        current['activity'] = current['phase'] = 'idle'
        self.record = current
        self.write_record()
        newest, _ = self.pending_message()
        actual = json.loads(self.record_path.read_bytes())
        self.assertEqual(actual['input_pending_request'], newest['request_id'])
        self.assertEqual(actual.get('input_pending_digest'), newest['digest'],
                         'the pending-settings writer kept the previous input digest')
        self.assertEqual(actual.get('input_pending_text_sha256'),
                         hashlib.sha256(newest['submitted_text'].encode()).hexdigest())
        # Its own Claude proof records the exact row it saw, like the
        # ordinary writer's.
        rows = [row for row in native.records(self.record['transcript'])
                if row.get('type') == 'user' and row.get('promptId') == newest.get('native_input', {}).get('prompt_id')]
        self.assertEqual(newest['native'], 'transcript', newest)
        self.assertEqual([row['uuid'] for row in rows], [newest['native_input']['uuid']])

    def pending_message(self):
        import native_effort_id as identity
        defaults = self.root / '.claude/settings.json'
        before = defaults.read_bytes()
        requests = len(self.native_requests)
        record, path, _ = identity.moved_record(self, self.name, self.record, existing_machine=True)
        self.record, self.record_path = record, path
        attempts = identity.key_log(self)
        text = 'Continue after the pending session model choice\\'
        receipt = identity.pending_then_message(self, self.name, record, path,
                                                'claude-fable-5-2', 'xhigh', text, attempts)
        self.wait_for(lambda: self.accepted(text))
        self.assertEqual(self.accepted(text), 1)
        self.assert_pending_requests(requests, text, 'claude-fable-5-2')
        self.assertEqual(defaults.read_bytes(), before)
        self.assertNotIn('Select model', self.screen())
        self.assertEqual(json.loads(path.read_bytes())['model'], 'claude-fable-5-2')
        return receipt, attempts

    def test_id_pending_settings_then_message_preserves_a_late_draft(self):
        import native_effort_id as identity

        record, path, _ = identity.moved_record(self, self.name, self.record, existing_machine=True)
        self.record, self.record_path = record, path
        text = 'Send this only when the native composer is empty.'
        draft = 'Keep the private native draft in the composer.'
        scheduled, request, raw, command = identity.pending_message_request(
            self, self.name, record, path, 'claude-fable-5-2', 'xhigh', text)
        probe = self.root / 'late-draft-observer.py'
        injected = self.root / 'late-draft-seen'
        effects = self.root / 'late-draft-effects'
        terminal = [fixtures.TMUX, '-S', str(self.socket), '-f', '/dev/null']
        probe.write_text(
            f'TERMINAL = {terminal!r}\nPANE = {self.pane!r}\nRECORD = {str(path)!r}\n'
            f'REQUEST = {request["request_id"]!r}\nDRAFT = {draft!r}\n'
            f'INJECTED = {str(injected)!r}\nEFFECTS = {str(effects)!r}\n'
            + '''import json, os, subprocess, sys, time
from pathlib import Path

args = sys.argv[1:]
if json.loads(Path(RECORD).read_bytes()).get('input_pending_request') == REQUEST:
    # Inject through the real socket on the first terminal command after the
    # original input marker is durable. All keeper I/O still reaches tmux.
    if not Path(INJECTED).exists():
        subprocess.run(TERMINAL + ['send-keys', '-t', PANE, '-l', '--', DRAFT], check=True)
        deadline = time.monotonic() + 1
        while True:
            screen = subprocess.check_output(TERMINAL + ['capture-pane', '-p', '-t', PANE], text=True)
            if DRAFT in screen:
                break
            if time.monotonic() >= deadline:
                raise RuntimeError('The private native draft never appeared')
            time.sleep(.01)
        Path(INJECTED).write_text(args[0])
    if args[0] in ('paste-buffer', 'send-keys'):
        with Path(EFFECTS).open('a') as log:
            log.write(args[0] + '\\n')
os.execv(TERMINAL[0], TERMINAL + args)
''')
        # Skip Python on picker reads before the input marker appears.
        # The fresh UUID is literal ASCII in the saved JSON. A match or
        # a read error still goes through the exact field check above.
        self.script('tmux', '#!/bin/sh\n'
                    + 'LC_ALL=C grep -Fq -- ' + shlex.join([request['request_id'], str(path)]) + '\n'
                    + 'if [ "$?" = 1 ]; then exec ' + shlex.join(terminal) + ' "$@"; fi\n'
                    + 'exec ' + shlex.join([sys.executable, '-S', str(probe)]) + ' "$@"\n')
        before = len(self.native_requests)
        result = subprocess.run(command, env=self.env, input=raw, text=True, capture_output=True, timeout=30)
        self.assertTrue(injected.exists(), result.stdout + result.stderr)
        self.assertFalse(effects.exists(), effects.read_text() if effects.exists() else '')
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn('terminal has a draft', result.stderr)
        self.assertRegex(self.screen(), r'(?m)^❯\s+' + re.escape(draft) + r'\s*$')
        self.assertEqual(len(self.native_requests), before)
        self.assertEqual(self.accepted(text), 0)
        self.assertEqual(json.loads(scheduled.read_bytes())['status'], 'applied')
        receipt = self.state / 'input_receipts' / (request['request_id'] + '.json')
        self.assertEqual(json.loads(receipt.read_bytes())['status'], 'in_progress')

    def assert_pending_requests(self, before, text, model):
        self.wait_for(lambda: self.turn_requests_since(before))
        turns = self.turn_requests_since(before)
        self.assertEqual(len(turns), 1, turns)
        self.assertEqual(turns[0]['model'], model)


# Only Linux has /proc PID namespaces. The cross-platform pinned-hook
# case above runs natively on macOS too, with no skipped test in its inventory.
if sys.platform == 'linux':
    @unittest.skipUnless(native.CLAUDE, 'isolated native Linux Claude')
    class NativeClaudePidNamespace(unittest.TestCase):
        def test_whole_install_runs_in_one_pid_namespace(self):
            import os
            import shutil
            cases = [
                'test_claude_input_native.NativeClaudeInput.test_native_identity_send_and_its_pinned_claude_hook',
                'test_kimi_expiry.KimiExpiry.test_namespace_send_cannot_start_pre_send_compaction',
            ]
            if os.environ.get('GITHUB_ACTIONS') == 'true':
                # Hosted Ubuntu blocks unprivileged user mappings. The existing
                # PID-namespace harness drops privileges before running tests and
                # verifies that no inspection capabilities survived.
                command = [sys.executable, str(fixtures.REPO / 'scripts/ci/worktree-tests.py'), *cases]
            else:
                if not (unshare := shutil.which('unshare')):
                    self.skipTest('unshare is unavailable')
                isolation = [unshare, '--user', '--map-current-user', '--pid', '--fork', '--mount-proc']
                probe = subprocess.run([*isolation, 'true'], capture_output=True, text=True, timeout=5)
                if probe.returncode:
                    self.skipTest(f'private user/PID namespace unavailable: {probe.stderr.strip()}')
                # Keep a shell as PID 1 with all fixture processes below it.
                command = [*isolation, '/bin/sh', '-c', '"$@"; result=$?; exit "$result"', 'fixture',
                           sys.executable, '-m', 'unittest', *cases]
            outcome = subprocess.run(command, cwd=Path(__file__).parent,
                                     env=dict(os.environ, HGS_TEST_WHOLE_PID_NAMESPACE='1'),
                                     capture_output=True, text=True, timeout=70)
            self.assertEqual(outcome.returncode, 0, outcome.stdout + outcome.stderr)
            self.assertIn('Ran 2 tests', outcome.stderr)
            self.assertNotIn('skipped=', outcome.stderr)


# zerus-33caz: the shape of the stuck send, with synthetic identities. Three
# lines and under 800 characters, so Claude keeps it in the composer instead of
# a [Pasted text] placeholder, and taller than the composer of a 24-row pane:
# Claude then shows only its last rows under a "─── ↑ 3 more ───" bar. The
# Rust settle tests read the same message beside Claude's captured screens.
TALL = (fixtures.REPO / 'tests/fixtures/claude-composer-scrolled-message.txt').read_text()
LONG = 'Show the long fixture reply.'
SLOW = 'Start the slow fixture turn.'


@unittest.skipUnless(native.CLAUDE, 'Set HGS_CLAUDE_TEST_BIN for isolated native message coverage')
class NativeClaudeTallInput(NativeClaudeInput):
    """A message taller than the composer of an 80x24 pane (tmux's size for a
    session no client has attached to), sent once the conversation above has
    scrolled the earlier `❯` prompt out of view, as in the owner's pane."""
    test_trailing_backslash_starts_one_turn_with_the_exact_message = None
    test_multiline_message_ending_in_backslashes_is_preserved = None
    test_leading_absolute_path_is_literal_message_text = None
    test_native_identity_send_and_its_pinned_claude_hook = None
    test_native_refusal_has_an_opted_in_terminal_outcome = None
    test_id_hidden_pending_settings_then_message_makes_one_model_call_and_keeps_defaults = None
    test_id_pending_settings_then_message_preserves_a_late_draft = None

    def native_response_blocks(self, body):
        messages = body.get('messages') or [{}]
        last = json.dumps(messages[-1], ensure_ascii=False)
        if SLOW in last:
            # Held until the hgs paste lands, so the turn ends inside its window.
            release = self.root / 'turn-release'
            for _ in range(600):
                if release.exists():
                    break
                time.sleep(.05)
        if SLOW in last or LONG in last:
            return [dict(type='text', text='Fixture complete.' + ''.join(
                f'\n\nReply paragraph {n} of the long fixture answer.' for n in range(30)))]
        return [dict(type='text', text='Fixture complete.')]

    def ask(self, prompt):
        self.tmux('send-keys', '-t', self.pane, '-l', prompt)
        self.wait_for(lambda: prompt in self.screen())
        time.sleep(.2)
        self.tmux('send-keys', '-t', self.pane, 'Enter')
        self.wait_for(lambda: self.accepted(prompt))

    def replied(self):
        return any(row.get('type') == 'assistant' and 'Reply paragraph 29' in json.dumps(row)
                   for row in native.records(self.record['transcript']))

    def assert_confirmed(self, payload, proofs):
        try:
            receipt = self.send(payload)
        except AssertionError as error:
            raise AssertionError(str(error) + '\n' + self.screen()) from error
        self.assertEqual(receipt['status'], 'submitted', receipt)
        self.assertIn(receipt.get('native'), proofs, receipt)
        self.wait_for(lambda: self.accepted(TALL))
        self.assertEqual(self.accepted(TALL), 1)
        # Never resent: the same request returns its receipt.
        self.assertEqual(self.send(payload), receipt)
        self.assertEqual(self.accepted(TALL), 1)
        return receipt

    def test_tall_message_to_an_idle_claude_80x24_is_confirmed(self):
        self.ask(LONG)
        self.wait_for(lambda: self.replied() and re.search(r'^❯\s*$', self.screen(), re.M))
        # The earlier prompt row is out of view, as in the owner's pane.
        self.assertNotIn('❯ ' + LONG, self.screen())
        self.assert_confirmed(self.payload(text=TALL), ('transcript',))

    def test_tall_message_to_a_claude_finishing_its_turn_80x24_is_confirmed(self):
        # The fixture's tmux releases the held reply right after the paste:
        # Claude streams it and ends its turn while hgs waits for the composer.
        self.script('tmux', '#!/bin/sh\n' + fixtures.TMUX + ' -S "' + str(self.socket) + '" -f /dev/null "$@"\n'
                    'status=$?\n[ "$1" = paste-buffer ] && touch "' + str(self.root / 'turn-release') + '"\nexit $status\n')
        self.ask(LONG)
        self.wait_for(lambda: self.replied() and re.search(r'^❯\s*$', self.screen(), re.M))
        self.tmux('send-keys', '-t', self.pane, '-l', SLOW)
        self.wait_for(lambda: SLOW in self.screen())
        time.sleep(.2)
        self.tmux('send-keys', '-t', self.pane, 'Enter')
        self.wait_for(lambda: any(SLOW in json.dumps(request.get('messages', [])[-1:], ensure_ascii=False)
                                  for request in self.native_requests))
        self.wait_for(lambda: re.search(r'^❯\s*$', self.screen(), re.M))
        self.record.update(activity='busy', phase='working', last_event_at=time.time())
        self.write_record()
        try:
            self.assert_confirmed(self.payload(text=TALL), ('transcript', 'queue'))
        finally:
            (self.root / 'turn-release').touch()

    def test_typing_during_inline_paste_settle_never_submits_mixed_input(self):
        text = 'Deliver only this fixture.'
        self.assert_an_inline_edit_stays_in_the_composer(text, text)

    def test_typing_after_an_inline_image_caption_never_submits_mixed_input(self):
        text = self.short_image_paste()
        self.assert_an_inline_edit_stays_in_the_composer(text, '[Image #1] Look at this.')

    def test_a_short_image_caption_is_submitted_once(self):
        payload = self.payload(text=self.short_image_paste())
        before = len(self.native_requests)
        receipt = self.send(payload)
        self.assertEqual(receipt['status'], 'submitted')
        self.wait_for(lambda: self.turn_requests_since(before))
        self.assertEqual(self.send(payload), receipt)
        self.assertEqual(len(self.turn_requests_since(before)), 1)

    def test_an_eight_row_pane_still_submits_a_collapsed_two_line_paste(self):
        self.tmux('resize-window', '-t', self.pane, '-y', '8')
        self.wait_for(lambda: self.screen().rstrip().splitlines()[-2].strip() == '❯')
        payload = self.payload(text='Short first line of the fixture.\nShort third line of the fixture.')
        before = len(self.native_requests)
        receipt = self.send(payload)
        self.assertEqual((receipt['status'], receipt['native']), ('submitted', 'transcript'))
        self.wait_for(lambda: self.turn_requests_since(before))
        self.assertEqual(self.send(payload), receipt)
        self.assertEqual(len(self.turn_requests_since(before)), 1)

    def short_image_paste(self):
        from test_busy_input_native import screenshot_png

        image = self.root / 'private-caption-fixture.png'
        image.write_bytes(screenshot_png(0, 64, 48))
        return f'{image}\nLook at this.'

    def assert_an_inline_edit_stays_in_the_composer(self, text, displayed):
        suffix = ' Extra input from the terminal.'
        mixed = displayed + suffix
        terminal = [fixtures.TMUX, '-S', str(self.socket), '-f', '/dev/null']
        calls = self.root / 'inline-paste-calls'
        self.script('tmux', f'#!{sys.executable}\n'
                    f'TERMINAL = {terminal!r}\nPANE = {self.pane!r}\nCALLS = {str(calls)!r}\n'
                    f'DISPLAYED = {displayed!r}\nSUFFIX = {suffix!r}\n'
                    + r'''import os, subprocess, sys, time

args = sys.argv[1:]
if args[0] == 'paste-buffer':
    subprocess.run(TERMINAL + args, check=True)
    capture = TERMINAL + ['capture-pane', '-p', '-t', PANE]
    for expected in (DISPLAYED, DISPLAYED + SUFFIX):
        deadline = time.monotonic() + 2
        while not any(row.startswith('❯') and row[1:].strip() == expected
                      for row in subprocess.check_output(capture, text=True).splitlines()):
            if time.monotonic() >= deadline:
                raise RuntimeError('Expected inline composer text: ' + expected)
            time.sleep(.01)
        if expected == DISPLAYED:
            subprocess.run(TERMINAL + ['send-keys', '-t', PANE, '-l', SUFFIX], check=True)
    with open(CALLS, 'a') as log:
        log.write('paste and terminal edit\n')
    sys.exit(0)
if args[0] == 'send-keys' and args[-1] == 'Enter':
    with open(CALLS, 'a') as log:
        log.write('Enter\n')
os.execv(TERMINAL[0], TERMINAL + args)
''')
        original = self.payload(text=text)
        requests = len(self.native_requests)
        result = subprocess.run([str(fixtures.HGS), 'send', self.name, '--json'],
                                env=self.env, input=json.dumps(original), text=True,
                                capture_output=True, timeout=30)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        error = result.stderr
        self.assertTrue(calls.exists(), error + '\n' + self.screen())
        self.assertEqual(calls.read_text().splitlines(), ['paste and terminal edit'],
                         f'Mixed text transcript rows: {self.accepted(mixed)}; '
                         f'model calls: {len(self.native_requests) - requests}\n{error}')
        self.assertIn('no Enter was pressed', error)
        self.assertIn(mixed, error)
        self.assertRegex(self.screen(), r'(?m)^❯\s+' + re.escape(mixed) + r'\s*$')
        self.assertEqual((self.accepted(text), self.accepted(mixed)), (0, 0))
        self.assertEqual(len(self.native_requests), requests)
        receipt = self.state / 'input_receipts' / (original['request_id'] + '.json')
        recorded = receipt.read_bytes()
        value = json.loads(recorded)
        self.assertEqual((value['request_id'], value['status'], value['delivery']),
                         (original['request_id'], 'in_progress', 'uncertain'))
        self.send(original, success=False)
        self.assertEqual(calls.read_text().splitlines(), ['paste and terminal edit'])
        self.assertEqual(receipt.read_bytes(), recorded)

    def test_an_inline_paste_with_combining_text_is_confirmed_once(self):
        text = 'Compare coffee ☕️ with the café menu.'
        payload = self.payload(text=text)
        receipt = self.send(payload)
        self.wait_for(lambda: self.accepted(text))
        self.assertEqual(self.send(payload), receipt)
        self.assertEqual(self.accepted(text), 1)

    def test_a_draft_typed_after_the_send_gate_is_never_submitted_with_the_message(self):
        # zerus-7cq23: a person types `x` into Claude's composer right after
        # the send gate read it empty (the fixture's tmux types it once hgs has
        # staged its buffer, after the cursor read that ends the gate's frame).
        # Claude keeps the draft out of view above `↑ 3 more`: the same rows,
        # the same count and the same cursor as this message alone.
        self.script('tmux', DRAFT_TMUX % dict(python=sys.executable, root=str(self.root), tmux=fixtures.TMUX,
                                              socket=str(self.socket)))
        self.ask(LONG)
        self.wait_for(lambda: self.replied() and re.search(r'^❯\s*$', self.screen(), re.M))
        requests = len(self.native_requests)
        (self.root / 'draft-armed').touch()
        payload = self.payload(text=TALL)
        error = self.send(payload, success=False)
        calls = (self.root / 'tmux-calls.log').read_text()
        # Typed after the gate's last read, and read by the one before the paste.
        self.assertEqual(json.loads((self.root / 'draft-state.json').read_text())['step'], 'refusal-read', calls)
        # Never Enter on the draft and the message together, nor on the message.
        self.assertEqual(self.accepted('x' + TALL), 0, error)
        self.assertEqual(self.accepted(TALL), 0, error)
        self.assertNotIn('paste-buffer', calls, error)
        self.assertIn('nothing was pasted', error)
        self.assertIn('the composer holds: x', error)
        # The person's draft stays as typed, and nothing reached the model.
        self.assertRegex(self.screen(), r'(?m)^❯\s*x\s*$')
        self.assertEqual(len(self.native_requests), requests)
        # Never replayed: the same request pastes nothing.
        self.send(payload, success=False)
        self.assertNotIn('paste-buffer', (self.root / 'tmux-calls.log').read_text())
        self.assertRegex(self.screen(), r'(?m)^❯\s*x\s*$')

    def test_a_refusal_right_before_the_paste_keeps_the_frame_that_refused_as_evidence(self):
        # zerus-oz7cz: as above, and the person keeps typing: the fixture's
        # tmux types `y` right after any capture that follows the read which
        # refused, so a second read of the composer finds its cursor moving.
        self.script('tmux', DRAFT_TMUX % dict(python=sys.executable, root=str(self.root), tmux=fixtures.TMUX,
                                              socket=str(self.socket)))
        (self.root / 'draft-keeps-typing').touch()
        (self.root / 'draft-armed').touch()
        requests = len(self.native_requests)
        payload = self.payload(text=TALL)
        error = self.send(payload, success=False)
        calls = (self.root / 'tmux-calls.log').read_text()
        self.assertIn(json.loads((self.root / 'draft-state.json').read_text())['step'], ('refusal-read', 'kept-typing'), calls)
        self.assertNotIn('paste-buffer', calls, error)
        self.assertIn('nothing was pasted', error)
        # The frame that refused is the evidence, in the error and the receipt.
        self.assertIn('the composer holds: x', error)
        receipt = json.loads((self.state / 'input_receipts' / (payload['request_id'] + '.json')).read_text())
        self.assertEqual((receipt['status'], receipt['delivery'], receipt['composer']), ('in_progress', 'uncertain', 'x'), receipt)
        self.assertEqual(self.accepted(TALL), 0, error)
        self.assertEqual(len(self.native_requests), requests)

    def test_a_moving_frame_right_before_the_paste_is_awaited_without_the_state_lock(self):
        # zerus-oz7cz: the fixture's tmux reports the cursor one cell over
        # in the first cursor read after the send gate, so that frame moved;
        # at the next frame's first read it notes whether the lock was free.
        self.script('tmux', MOVING_TMUX % dict(python=sys.executable, root=str(self.root), tmux=fixtures.TMUX,
                                               socket=str(self.socket), lock=str(self.state / '.lock')))
        (self.root / 'moving-armed').touch()
        payload = self.payload(text=TALL)
        try:
            receipt = self.send(payload)
        except AssertionError as error:
            raise AssertionError(str(error) + '\n' + self.screen()) from error
        state = json.loads((self.root / 'moving-state.json').read_text())
        self.assertEqual((state['step'], state.get('lock')), ('probed', 'free'), (self.root / 'tmux-calls.log').read_text())
        # Read again under the lock, the empty composer took the message.
        self.assertEqual(receipt['status'], 'submitted', receipt)
        self.wait_for(lambda: self.accepted(TALL))
        self.assertEqual(self.accepted(TALL), 1)

    def test_a_pane_too_short_for_the_composers_rule_is_refused_and_eight_rows_send(self):
        # zerus-oz7cz: Claude Code 2.1.327 draws its prompt on the last row of
        # a pane seven rows tall; its closing rule is off-screen.
        self.script('tmux', '#!/bin/sh\necho "$1" >> "' + str(self.root / 'tmux-calls.log') + '"\nexec ' + fixtures.TMUX
                    + ' -S "' + str(self.socket) + '" -f /dev/null "$@"\n')
        text = 'Short single line of the fixture.'
        requests = len(self.native_requests)
        def last_rows(n):
            rows = self.tmux('capture-pane', '-p', '-t', self.pane).rstrip('\n').split('\n')
            return [row.strip('\xa0 ') for row in rows[-n:]]
        self.tmux('resize-window', '-t', self.pane, '-y', '7')
        self.wait_for(lambda: last_rows(1) == ['❯'])
        payload = self.payload(text=text)
        log = self.root / 'tmux-calls.log'
        before = len(log.read_text()) if log.exists() else 0
        error = self.send(payload, success=False)
        self.assertIn("Claude's pane is too short to show its whole composer; nothing was sent; "
                      'make the pane taller and send again', error)
        # Refused before anything was staged, published or typed.
        calls = log.read_text()[before:].split()
        self.assertIn('capture-pane', calls)
        self.assertFalse({'load-buffer', 'paste-buffer', 'send-keys'} & set(calls), calls)
        receipt = self.state / 'input_receipts' / (payload['request_id'] + '.json')
        self.assertFalse(receipt.exists() and json.loads(receipt.read_text()).get('status') == 'in_progress')
        self.assertEqual(last_rows(1), ['❯'])
        self.assertEqual(len(self.native_requests), requests)
        # Eight rows show the rule under the prompt: the same message sends.
        self.tmux('resize-window', '-t', self.pane, '-y', '8')
        self.wait_for(lambda: last_rows(2)[0] == '❯' and set(last_rows(1)[0]) == {'─'})
        receipt = self.send(self.payload(text=text))
        self.assertEqual(receipt['status'], 'submitted', receipt)
        self.wait_for(lambda: self.accepted(text))
        self.assertEqual(self.accepted(text), 1)


# zerus-7cq23: the fixture's tmux for a person's draft typed between the send
# gate's last read and the paste. Armed by root/'draft-armed', it waits for hgs
# to stage its buffer (load-buffer), then for the gate's composer capture and
# the cursor read after it, types `x` once Claude shows it, and logs each call.
DRAFT_TMUX = r'''#!%(python)s
import json, subprocess, sys, time
from pathlib import Path
root = Path(%(root)r)
real = [%(tmux)r, '-S', %(socket)r, '-f', '/dev/null']
args = sys.argv[1:]
status = subprocess.run(real + args).returncode
if (root / 'draft-armed').exists():
    path = root / 'draft-state.json'
    state = json.loads(path.read_text()) if path.exists() else dict(step='armed')
    command = args[0] if args else ''
    if state['step'] == 'armed' and command == 'load-buffer':
        state['step'] = 'staged'
    elif state['step'] == 'staged' and command == 'capture-pane' and '-e' in args:
        state['step'] = 'captured'
    elif state['step'] == 'captured' and command == 'display-message' and any('#{cursor_x}' in arg for arg in args):
        pane = args[args.index('-t') + 1]
        subprocess.run(real + ['send-keys', '-t', pane, '-l', 'x'])
        for _ in range(500):
            screen = subprocess.run(real + ['capture-pane', '-p', '-t', pane], capture_output=True, text=True).stdout
            if any(row[:1] == '❯' and row[1:].strip() == 'x' for row in screen.splitlines()):
                break
            time.sleep(.01)
        state['step'] = 'injected'
    elif state['step'] == 'injected' and command == 'capture-pane' and '-e' in args:
        state['step'] = 'refusal-read'
    elif state['step'] == 'refusal-read' and command == 'capture-pane' and (root / 'draft-keeps-typing').exists():
        # zerus-oz7cz: a read after the one that refused; the person types on.
        pane = args[args.index('-t') + 1]
        subprocess.run(real + ['send-keys', '-t', pane, '-l', 'y'])
        for _ in range(500):
            screen = subprocess.run(real + ['capture-pane', '-p', '-t', pane], capture_output=True, text=True).stdout
            if any(row[:1] == '❯' and row[1:].strip() == 'xy' for row in screen.splitlines()):
                break
            time.sleep(.01)
        state['step'] = 'kept-typing'
    path.write_text(json.dumps(state))
    with open(root / 'tmux-calls.log', 'a') as log:
        log.write(' '.join(args[:2]) + '\n')
sys.exit(status)
'''

# zerus-oz7cz: the fixture's tmux for a frame that moves right before the
# paste. Armed by root/'moving-armed', it waits for hgs to stage its buffer and
# for the send gate's capture and cursor read, then answers the next cursor
# read one cell to the right (the gate's next frame never shows that cell),
# and at the first cursor read of the next frame notes whether the state lock
# was free.
MOVING_TMUX = r'''#!%(python)s
import fcntl, json, subprocess, sys
from pathlib import Path
root = Path(%(root)r)
real = [%(tmux)r, '-S', %(socket)r, '-f', '/dev/null']
args = sys.argv[1:]
command = args[0] if args else ''
path = root / 'moving-state.json'
armed = (root / 'moving-armed').exists()
state = json.loads(path.read_text()) if armed and path.exists() else dict(step='armed')
cursor = command == 'display-message' and any('#{cursor_x}' in arg for arg in args)
if armed and state['step'] == 'gated' and cursor:
    result = subprocess.run(real + args, capture_output=True, text=True)
    fields = result.stdout.rstrip('\n').split('\t')
    index = args[-1].split('\t').index('#{cursor_x}')
    fields[index] = str(int(fields[index]) + 1)
    sys.stdout.write('\t'.join(fields) + '\n')
    status = result.returncode
    state['step'] = 'faked'
else:
    if armed and state['step'] == 'faked' and cursor:
        # The same frame's second cursor read: hgs finds that it moved.
        state['step'] = 'moved'
    elif armed and state['step'] == 'moved' and cursor:
        with open(%(lock)r, 'rb') as lock:
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                fcntl.flock(lock, fcntl.LOCK_UN)
                state['lock'] = 'free'
            except BlockingIOError:
                state['lock'] = 'held'
        state['step'] = 'probed'
    status = subprocess.run(real + args).returncode
    if armed and state['step'] == 'armed' and command == 'load-buffer':
        state['step'] = 'staged'
    elif armed and state['step'] == 'staged' and command == 'capture-pane' and '-e' in args:
        state['step'] = 'captured'
    elif armed and state['step'] == 'captured' and cursor:
        state['step'] = 'gated'
if armed:
    path.write_text(json.dumps(state))
    with open(root / 'tmux-calls.log', 'a') as log:
        log.write(' '.join(args[:2]) + '\n')
sys.exit(status)
'''
