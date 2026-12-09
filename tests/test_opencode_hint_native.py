"""Latest-official OpenCode context plugin contract, in its own private database."""
try:
    import fcntl
except ImportError:
    fcntl = None
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import shutil
import subprocess
import sys
import time
import unittest
import uuid

import test_opencode_native as native
from opencode_fsync_gate import held_sender




class OpenCodeAdvisorNative(native.OpenCodeNative):
    model_handler = native.ContextModel

    def test_native_advisor_tool_uses_its_own_session(self):
        requester = self.create()
        advisor = self.create()

        def exchanges():
            self.model.requests.clear()
            self.hgs(['send', requester['name'], '--json'], self.payload(requester, text='ADVISOR_PREPARE_NATIVE'))
            result = self.api('POST', f"/api/experimental/session/{requester['conversation_id']}/wait", {})
            self.assertEqual(result[0], 204, result[1])
            turns = [r for r in self.model.requests if r['last_user'] == 'ADVISOR_PREPARE_NATIVE']
            self.assertTrue(turns and 'zerus_advisor' in turns[0]['tools'], [r['tools'] for r in turns])
            replies = [m['content'] for r in turns for m in r['messages'] if m.get('role') == 'tool']
            self.assertTrue(replies, turns)
            return turns[0]['messages'], replies[-1]

        self.assertIn('not_configured', json.dumps(exchanges()[1]))
        selected = self.hgs(['task', 'advisor-binding', '--json'], dict(
            op='select', requester=requester['session_id'], reference=advisor['session_id']))['binding']
        self.assertIsNotNone(selected)
        model_input, reply = exchanges()
        self.assertIn(selected['id'], json.dumps(reply))
        self.assertIn(advisor['name'], json.dumps([m for m in model_input if m.get('role') == 'system']))
        self.hgs(['task', 'advisor-binding', '--json'], dict(op='clear', requester=requester['session_id']))
        model_input, reply = exchanges()
        self.assertIn('not_configured', json.dumps(reply))
        system = json.dumps([m for m in model_input if m.get('role') == 'system'])
        self.assertIn('This session has no assigned Advisor', system)
        self.assertNotIn(selected['id'], system)

    def test_native_advisor_exchange_requires_and_uses_the_composer_turn(self):
        from advisor_fixture import mark_composer

        requester = self.create()
        advisor = self.create()
        binding = self.hgs(['task', 'advisor-binding', '--json'], dict(
            op='select', requester=requester['session_id'], reference=advisor['session_id']))['binding']
        begin = dict(request_id=str(uuid.uuid4()), advisor_binding_id=binding['id'],
                     producer_reference=self.hgs(['reference', advisor['name']]).stdout.strip(),
                     label='advisor session-turn', consultation_summary='Review the isolated native exchange.')
        operations = []
        exchange = {}
        result_text = 'Advisor fixture result.'

        def tool(operation, request, **fields):
            return dict(operation=operation, request=json.dumps(request), **fields)

        def next_tool(prompt, messages):
            if prompt not in ('ADVISOR_UNMARKED_NATIVE', 'ADVISOR_MARKED_NATIVE', 'ADVISOR_RETURN_NATIVE'):
                return None
            terminal = next((i for i in range(len(messages) - 1, -1, -1) if messages[i]['role'] == 'user'), 0)
            replies = [m['content'] for m in messages[terminal + 1:] if m['role'] == 'tool']
            operations.append((prompt, replies))
            if prompt == 'ADVISOR_UNMARKED_NATIVE':
                return None if replies else tool('begin', begin)
            if prompt == 'ADVISOR_MARKED_NATIVE':
                if not replies:
                    return tool('begin', begin)
                if len(replies) == 1:
                    try:
                        exchange.update(json.loads(replies[0]))
                    except (ValueError, TypeError):
                        return None
                    return tool('send', exchange['advisor_request'], target=advisor['name'])
            if prompt == 'ADVISOR_RETURN_NATIVE':
                ticket = exchange['reply_ticket']
                if not replies:
                    return tool('ack', dict(ticket, request_id=str(uuid.uuid4())))
                if len(replies) == 1:
                    return tool('send', dict(self.payload(requester, text=result_text),
                                request_id=ticket['result_request_id']), target=requester['name'])
                if len(replies) == 2:
                    return tool('finish', dict(ticket, request_id=str(uuid.uuid4())))
            return None

        def completed(binding):
            status, reply = self.api('POST', f"/api/experimental/session/{binding['conversation_id']}/wait", {})
            self.assertEqual(status, 204, reply)

        self.model.advisor_tool = next_tool
        self.addCleanup(delattr, self.model, 'advisor_tool')
        self.hgs(['send', requester['name'], '--json'], self.payload(requester, text='ADVISOR_UNMARKED_NATIVE'))
        completed(requester)
        self.assertIn('confirmed current turn', json.dumps(operations[-1]))

        request = self.payload(requester, text='ADVISOR_MARKED_NATIVE', only_when_idle=True)
        self.state.chmod(0o700)
        status = self.hgs(['desktop', 'status', '--json'])
        mark_composer(self.state, requester, request, status['configuration'])
        self.hgs(['send', requester['name'], '--when-idle', '--json'], request)
        completed(requester)
        self.assertIn('advisor_request', exchange, operations[-3:])
        outgoing = json.loads(operations[-1][1][-1])
        self.assertEqual((outgoing['status'], outgoing['sender']['session_id']), ('submitted', requester['session_id']))
        completed(advisor)

        self.hgs(['send', advisor['name'], '--json'], self.payload(advisor, text='ADVISOR_RETURN_NATIVE'))
        completed(advisor)
        [ack, sent, finish] = [json.loads(item) for item in operations[-1][1]]
        self.assertEqual(ack['state'], 'awaiting_result')
        self.assertEqual((sent['status'], sent['sender']['session_id']), ('submitted', advisor['session_id']))
        self.assertEqual(finish['state'], 'completed')
        completed(requester)
        events = self.hgs(['inspect', requester['name'], '--skip-processes'])['events']
        self.assertEqual([e['advisor_consultation']['outcome'] for e in events if 'advisor_consultation' in e], ['consulted'])
        self.assertIn(result_text, [text for _, text in self.user_messages(requester['conversation_id'])])


class OpenCodeHintNative(native.OpenCodeNative):
    model_handler = native.ContextModel

    def test_sender_writer_omits_context_without_error_or_replay(self):
        workspace = os.path.realpath(self.workspace)
        self.hgs(['account', 'start', 'native-opencode'])
        conversation = 'ses_' + native.native_suffix()
        status, answer = self.api('POST', '/api/session', {
            'id': conversation, 'title': 'held sender', 'location': {'directory': workspace}})
        self.assertEqual(status, 200, answer)
        status, answer = self.api('POST', f'/api/session/{conversation}/prompt', {
            'id': 'msg_' + native.native_suffix(), 'text': 'Before writer control', 'delivery': 'queue'})
        self.assertEqual(status, 200, answer)
        self.assertEqual(self.api('POST', f'/api/experimental/session/{conversation}/wait', {})[0], 204)
        binding = self.save_binding('held-sender', service='opencode2', conversation_id=conversation)
        self.hgs(['opencode', str(self.workspace), '-n', 'held-sender', '-d', '--account', 'native-opencode'])
        binding = json.loads(self.binding_path(binding['name']).read_text())
        marker = json.loads((self.state / 'opencode/context-hint/service.json').read_text())
        args = ['--opencode-agent-hint', marker['nonce'], str(marker['pid']), workspace, conversation]
        self.assertEqual(self.hgs(args)['context'], native.Model.HINT)
        text = 'One original send through the held writer'
        payload = self.payload(binding, text=text)
        with held_sender(self.root, self.state, self.workspace, self.env, native.HGS, binding, payload) as sender:
            # The framed fsync witness comes from this exact live sender, after
            # it took the provider writer and before its single native POST.
            with (self.state / 'opencode/bindings.lock').open('r+') as lock:
                with self.assertRaises(BlockingIOError):
                    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            probe = subprocess.run([str(native.HGS), *args], env=self.env, cwd=self.workspace,
                                   capture_output=True, text=True,
                                   timeout=max(0, sender.fixture_deadline - time.monotonic()))
            self.assertEqual(probe.returncode, 0, probe.stderr)
            self.assertEqual(probe.stderr, '')
            self.assertEqual(json.loads(probe.stdout), {'context': None, 'advisor': None})
            self.assertIsNone(sender.poll())
            self.assertFalse(any(r['last_user'] == text for r in self.model.requests))
        self.assertEqual(sender.returncode, 0, sender.stderr_text)
        self.assertEqual(sender.receipt['status'], 'submitted')
        self.assertEqual(sender.receipt['request_id'], payload['request_id'])
        self.assertNotIn(native.Model.HINT, json.dumps(sender.receipt))
        self.assertEqual(self.api('POST', f'/api/experimental/session/{conversation}/wait', {})[0], 204)
        requests = [r for r in self.model.requests if r['last_user'] == text and r['tools']]
        self.assertEqual(len(requests), 1)
        status, history = self.api('GET', f'/api/session/{conversation}/message?limit=100')
        self.assertEqual(status, 200, history)
        self.assertNotIn(native.Model.HINT, json.dumps(history))
        self.assertEqual(self.hgs(args)['context'], native.Model.HINT)
        if folder := os.environ.get('ZERUS_TEST_OPENCODE_HINT_EVIDENCE'):
            (Path(folder) / 'sender-writer-native.json').write_text(json.dumps({
                'version': self.version, 'sender_pid': sender.pid,
                'framed_original_sender_fsync': True, 'writer_was_exclusive': True,
                'helper': {'returncode': probe.returncode, 'stderr': probe.stderr,
                           'answer': json.loads(probe.stdout)},
                'send': {'returncode': sender.returncode, 'status': sender.receipt['status'],
                         'request_id': payload['request_id'], 'model_requests': len(requests)},
                'idle_helper_returns_hint': True, 'history_has_no_hint': True,
            }, indent=2) + '\n')

    def test_transient_sender_writer_reobserves_context_without_replaying_the_send(self):
        workspace = os.path.realpath(self.workspace)
        self.hgs(['account', 'start', 'native-opencode'])
        conversation = 'ses_' + native.native_suffix()
        status, answer = self.api('POST', '/api/session', {
            'id': conversation, 'title': 'transient sender', 'location': {'directory': workspace}})
        self.assertEqual(status, 200, answer)
        status, answer = self.api('POST', f'/api/session/{conversation}/prompt', {
            'id': 'msg_' + native.native_suffix(), 'text': 'Before transient writer', 'delivery': 'queue'})
        self.assertEqual(status, 200, answer)
        self.assertEqual(self.api('POST', f'/api/experimental/session/{conversation}/wait', {})[0], 204)
        binding = self.save_binding('transient-sender', service='opencode2', conversation_id=conversation)
        self.hgs(['opencode', str(self.workspace), '-n', 'transient-sender', '-d', '--account', 'native-opencode'])
        binding = json.loads(self.binding_path(binding['name']).read_text())
        marker = json.loads((self.state / 'opencode/context-hint/service.json').read_text())
        args = ['--opencode-agent-hint', marker['nonce'], str(marker['pid']), workspace, conversation]
        self.assertEqual(self.hgs(args)['context'], native.Model.HINT)
        text = 'One send after transient writer contention'
        payload = self.payload(binding, text=text)
        probe = None
        try:
            with held_sender(self.root, self.state, self.workspace, self.env, native.HGS, binding, payload) as sender:
                probe = subprocess.Popen([str(native.HGS), *args], env=self.env, cwd=self.workspace,
                                         stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
                # The original sender's framed fsync witness pins this lock
                # hold. The helper must stay inside the same callback window.
                with self.assertRaises(subprocess.TimeoutExpired):
                    probe.wait(timeout=.075)
            stdout, stderr = probe.communicate(timeout=1)
            self.assertEqual(probe.returncode, 0, stderr)
            self.assertEqual(json.loads(stdout), {'context': native.Model.HINT, 'advisor': None})
            self.assertEqual(sender.returncode, 0, sender.stderr_text)
            self.assertEqual(sender.receipt['status'], 'submitted')
            self.assertEqual(sender.receipt['request_id'], payload['request_id'])
            self.assertEqual(self.api('POST', f'/api/experimental/session/{conversation}/wait', {})[0], 204)
            requests = [r for r in self.model.requests if r['last_user'] == text and r['tools']]
            self.assertEqual(len(requests), 1)
            self.assertEqual(json.dumps(requests[0]['messages']).count(native.Model.HINT), 1)
            status, history = self.api('GET', f'/api/session/{conversation}/message?limit=100')
            self.assertEqual(status, 200, history)
            self.assertNotIn(native.Model.HINT, json.dumps(history))
        finally:
            if probe is not None:
                if probe.poll() is None:
                    probe.kill()  # Only this private helper process.
                probe.communicate(timeout=5)

    @classmethod
    def cleanup(cls):
        if hasattr(cls, 'env'):
            cls.stop_service()
        physical_root = None
        if hasattr(cls, 'root'):
            try:
                physical_root = cls.root.resolve(strict=True)
            except OSError:
                cls.temp._finalizer.detach()
                raise RuntimeError('Private fixture root cannot be verified')
        # Keep an unexpectedly occupied folder for review, rather than remove
        # it. Only this fixture's own private service is stopped above.
        users = []
        if hasattr(cls, 'root') and Path('/proc').is_dir():
            for entry in Path('/proc').iterdir():
                if not entry.name.isdigit() or int(entry.name) == os.getpid():
                    continue
                try:
                    cwd = (entry / 'cwd').resolve(strict=True)
                    if cwd == physical_root or physical_root in cwd.parents:
                        users.append(int(entry.name))
                except OSError:
                    pass
        elif hasattr(cls, 'root') and sys.platform == 'darwin':
            # BSD ps has no cwd column. Read only cwd names; retain only users
            # of our random private folder, without logging other paths.
            result = subprocess.run(['/usr/sbin/lsof', '-n', '-P', '-a', '-d', 'cwd',
                                     '-u', str(os.getuid()), '-Fpn'], capture_output=True,
                                    text=True, timeout=10)
            if result.returncode not in (0, 1):
                cls.temp._finalizer.detach()
                raise RuntimeError('Private fixture cwd verification failed')
            pid = None
            for line in result.stdout.splitlines():
                if line.startswith('p'):
                    pid = line[1:]
                elif line.startswith('n') and (line[1:] == str(physical_root) or line[1:].startswith(str(physical_root)+'/')):
                    users.append(pid)
        if users:
            cls.temp._finalizer.detach()
            raise RuntimeError('Private fixture still has cwd users: '+str(users))
        super().cleanup()

    def test_existing_turn_context_hint(self):
        workspace = os.path.realpath(self.workspace)
        config_path = self.root / 'xdg-config/opencode/opencode.json'
        # A person's existing plugin and settings must survive the launch overlay.
        owner = self.root / 'owner-plugin'
        owner.mkdir()
        (owner / 'package.json').write_text(json.dumps({
            'type': 'module', 'name': 'owner-canary', 'exports': {'./server': './index.js'}}))
        # A model HTTP request is already past context assembly. This earlier
        # private hook uses the keyless model's barrier endpoint instead: the
        # first context/model request cannot reach the hint helper until send
        # has returned and released its provider writer. No product lock or
        # timeout changes, sleeps, or second delivery are involved.
        (owner / 'index.js').write_text(native.context_barrier_source(self.model.server_port, canary=True))
        config = json.loads(config_path.read_text())
        config['plugins'] = [str(owner)]
        config_path.write_text(json.dumps(config, indent=2) + '\n')
        original_config = config_path.read_bytes()
        original_plugin = (owner / 'index.js').read_bytes()

        def messages(binding):
            status, page = self.api('GET', f"/api/session/{binding['conversation_id']}/message?limit=100")
            self.assertEqual(status, 200, page)
            self.assertNotIn(native.Model.HINT, json.dumps(page))
            self.assertNotIn('Instructions updated', json.dumps(page))
            return page['data']

        def wait(binding):
            status, answer = self.api('POST', f"/api/experimental/session/{binding['conversation_id']}/wait", {})
            self.assertEqual(status, 204, answer)

        context_barriers = []

        def turn(binding, text, expected):
            receipt, gate = native.send_with_context_barrier(self, binding, text)
            self.assertNotIn(native.Model.HINT, json.dumps(receipt))
            wait(binding)
            native.assert_context_barrier(self, gate)
            context_barriers.append(dict(text=text, entered_at=gate['entered_at'],
                                         sender_returned_at=gate['returned_at'], opened_at=gate['opened_at'],
                                         first_model_at=gate['first_model_at']))
            requests = [r for r in self.model.requests if r['last_user'] == text and r['tools']]
            self.assertEqual(len(requests), 1, (text, self.model.requests[-2:]))
            model_messages = requests[0]['messages']
            actual = json.dumps(model_messages).count(native.Model.HINT)
            if actual != expected:
                marker = json.loads((self.state / 'opencode/context-hint/service.json').read_text())
                probe = self.hgs(['--opencode-agent-hint', marker['nonce'], str(marker['pid']),
                                  workspace, binding['conversation_id']])
                detail = {'text': text, 'expected': expected, 'actual': actual, 'helper_after': probe,
                          'record': json.loads(self.binding_path(binding['name']).read_text()), 'marker': marker,
                          'model_requests': self.model.requests}
                detail['plugins'] = self.api('GET', '/api/plugin?location%5Bdirectory%5D='+native.urllib.parse.quote(workspace, safe=''))
                procenv = Path('/proc') / str(marker['pid']) / 'environ'
                if procenv.exists():
                    detail['service_overlay'] = [v.decode() for v in procenv.read_bytes().split(b'\0')
                                                 if v.startswith(b'OPENCODE_CONFIG_CONTENT=')]
                if folder := os.environ.get('ZERUS_TEST_OPENCODE_HINT_EVIDENCE'):
                    (Path(folder) / 'context-native-failure.json').write_text(json.dumps(detail, indent=2)+'\n')
                self.fail(json.dumps({k:v for k,v in detail.items() if k not in ('model_requests','plugins','service_overlay')}))
            self.assertEqual(json.dumps(model_messages).count('OWNER_PLUGIN_CANARY'), 1)
            self.assertTrue(all(native.Model.HINT not in json.dumps(m)
                                for m in model_messages if m['role'] != 'system'))
            return messages(binding)

        def resume(binding):
            self.hgs(['opencode', str(self.workspace), '-n', binding['name'].rsplit('/', 1)[1], '-d',
                      '--account', 'native-opencode'])
            return json.loads(self.binding_path(binding['name']).read_text())

        def create_used(tag, parent=None):
            conversation = 'ses_' + native.native_suffix()
            body = {'id': conversation, 'title': tag}
            body.update({'parentID': parent} if parent else {'location': {'directory': workspace}})
            status, answer = self.api('POST', '/api/session', body)
            self.assertEqual(status, 200, answer)
            binding = self.save_binding(tag, service='opencode2', conversation_id=conversation)
            turn(binding, tag + ' before adoption', 0)
            return binding

        # A service started outside Zerus gets no overlay and is never restarted.
        self.opencode('service', 'start')
        external = create_used('external')
        pid = self.registration()['pid']
        unavailable = resume(external)
        self.assertEqual(self.registration()['pid'], pid)
        self.assertEqual(unavailable['agent_hint_context']['state'], 'unavailable')
        self.assertEqual(self.hgs(['inspect', external['name']])['agent_hint_status']['state'], 'unavailable')
        turn(external, 'Unmanaged existing conversation', 0)
        self.stop_service()  # Only this test's private native service.

        # The production cold-start path supplies the service-only overlay.
        self.hgs(['account', 'start', 'native-opencode'])
        target = create_used('target')
        other = create_used('unrelated')
        baseline = messages(target)
        target = resume(target)
        self.assertEqual(target['agent_hint_context']['state'], 'ready', target)
        after = turn(target, 'After existing turn adoption', 1)
        byid = {m['id']: m for m in after}
        self.assertTrue(all(byid[row['id']] == row for row in baseline))
        turn(other, 'Unrelated conversation', 0)
        target = resume(target)
        turn(target, 'Repeated resume', 1)
        # An older real service can still activate its source after another
        # registration overwrites Zerus's latest marker. Give that service its
        # own HOME/config/state and retain its exact launch-overlay source.
        marker_path = (self.state / 'opencode/context-hint/service.json').resolve(strict=True)
        first_marker = json.loads(marker_path.read_text())
        first_folder = marker_path.parent / 'plugins' / first_marker['nonce']
        # A start whose service identity was never verified stays unknown.
        failed_folder = first_folder.parent / str(uuid.uuid4())
        shutil.copytree(first_folder, failed_folder)
        ownership = json.loads((failed_folder / 'owner.json').read_text())
        ownership.update(nonce=failed_folder.name, launch='starting')
        ownership.pop('service', None)
        (failed_folder / 'owner.json').write_text(json.dumps(ownership))
        alternate = self.root / 'older-live-service'
        alt_env = dict(self.env)
        for key, folder in [('HOME', 'home'), ('XDG_CONFIG_HOME', 'config'), ('XDG_STATE_HOME', 'state'),
                            ('XDG_DATA_HOME', 'data'), ('XDG_CACHE_HOME', 'cache')]:
            path = alternate / folder
            path.mkdir(parents=True, mode=0o700)
            alt_env[key] = str(path)
        (alternate / 'config/opencode').mkdir(mode=0o700)
        shutil.copyfile(config_path, alternate / 'config/opencode/opencode.json')
        def alt(*args, hgs=False):
            run = subprocess.run([str(native.HGS) if hgs else native.NATIVE, *args], env=alt_env, cwd=self.workspace,
                                 stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=60)
            self.assertEqual(run.returncode, 0, run.stderr[-1000:])
            return run

        def stop_primary():
            pid = self.registration()['pid']
            self.opencode('service', 'stop')
            end = time.monotonic() + 10
            while any(p == pid for p, _ in self.native_processes()) and time.monotonic() < end:
                time.sleep(.025)
            self.assertFalse(any(p == pid for p, _ in self.native_processes()))

        alt('service', 'set', 'port', str(native.free_port()))
        try:
            alt('account', 'start', 'native-opencode', hgs=True)
            registration = alternate / 'state/opencode/service.json'
            end = time.monotonic() + 10
            while not registration.exists() and time.monotonic() < end:
                time.sleep(.025)
            alt_reg = json.loads(registration.read_text())
            self.assertNotEqual(alt_reg['pid'], self.registration()['pid'])
            old_marker = json.loads(marker_path.read_text())
            old_folder = marker_path.parent / 'plugins' / old_marker['nonce']
            self.assertNotEqual(old_folder, first_folder)
            old_owner = json.loads((old_folder / 'owner.json').read_text())
            self.assertEqual(old_owner['service']['pid'], alt_reg['pid'])
            self.assertTrue(old_owner['service']['birth'])
            # Two primary restarts overwrite the latest marker. The older
            # independently managed service is protected by its own folder pin.
            for attempt in range(2):
                stop_primary()
                target = resume(target)
                self.assertTrue(old_folder.joinpath('index.js').is_file())
            self.assertFalse(first_folder.exists())
            self.assertTrue(failed_folder.exists())
            self.assertNotEqual(json.loads(marker_path.read_text())['nonce'], old_marker['nonce'])
            headers = {}
            if alt_reg.get('password'):
                token = native.base64.b64encode(('opencode:' + alt_reg['password']).encode()).decode()
                headers['Authorization'] = 'Basic ' + token
            query = native.urllib.parse.urlencode({'location[directory]': workspace})
            request = native.urllib.request.Request(alt_reg['url'].rstrip('/') + '/api/plugin?' + query, headers=headers)
            end = time.monotonic() + 5
            while True:
                with native.urllib.request.urlopen(request, timeout=2) as response:
                    plugins = json.load(response)['data']
                active = [p for p in plugins if p['id'] == 'zerus.agent-hint.context'
                          and p['source']['path'] == str(old_folder) and p['state']['status'] == 'active']
                if active or time.monotonic() >= end:
                    break
                time.sleep(.025)
            self.assertEqual(len(active), 1, plugins)
        finally:
            alt('service', 'stop')
        for attempt in range(3):
            self.stop_service()
            target = resume(target)
            if not old_folder.exists():
                break
        self.assertFalse(old_folder.exists())
        turn(target, 'Real service restart', 1)
        start = len(self.model.requests)
        status, answer = self.api('POST', f"/api/session/{target['conversation_id']}/compact", {})
        self.assertEqual(status, 200, answer)
        wait(target)
        compacted = [r for r in messages(target) if r['type'] == 'compaction']
        self.assertEqual([r['status'] for r in compacted], ['completed'], compacted)
        status, active_context = self.api('GET', f"/api/session/{target['conversation_id']}/context")
        self.assertEqual(status, 200, active_context)
        self.assertNotIn('target before adoption', json.dumps(active_context))
        self.assertTrue(self.model.requests[start:])
        for r in self.model.requests[start:]:
            self.assertNotIn(native.Model.HINT, json.dumps(r['messages']))
        turn(target, 'After native compaction', 1)
        self.env['HGS_AGENT_HINT_OFF'] = 'native-opencode'
        target = resume(target)
        turn(target, 'Decided off', 0)
        del self.env['HGS_AGENT_HINT_OFF']
        # A contradictory service environment cannot override the decided record.
        target = resume(target)
        turn(target, 'Re-enabled', 1)
        renamed = 'opencode/workspace/context-renamed'
        receipt = self.hgs(['session-action', target['name'], '--json'],
                           self.payload(target, action='rename', new_name=renamed))
        self.assertEqual(receipt['status'], 'completed', receipt)
        target = json.loads(self.binding_path(renamed).read_text())
        turn(target, 'After rename', 1)

        marker_path = (self.state / 'opencode/context-hint/service.json').resolve(strict=True)
        marker = json.loads(marker_path.read_text())
        args = ['--opencode-agent-hint', marker['nonce'], str(marker['pid']), workspace, target['conversation_id']]
        self.env['HGS_AGENT_HINT'] = '0'
        self.env['HGS_AGENT_HINT_OFF'] = 'native-opencode'
        self.assertEqual(self.hgs(args)['context'], native.Model.HINT)
        del self.env['HGS_AGENT_HINT']
        del self.env['HGS_AGENT_HINT_OFF']
        # A constant number of bounded routes: malformed, stale, absent and busy
        # records all omit; none starts native work or replays any message.
        before_requests = len(self.model.requests)
        route = self.state / 'opencode/context-hint/bindings' / (hashlib.sha256(target['conversation_id'].encode()).hexdigest()+'.json')
        stale = json.loads(self.binding_path(target['name']).read_text())
        stale['context_hint_test_churn'] = True
        for path, bad in [(route, b'{}'), (route, b' ' * 16385),
                          (self.binding_path(target['name']), b'{}'),
                          (self.binding_path(target['name']), json.dumps(stale, sort_keys=True, separators=(',', ':')).encode()),
                          (marker_path, b'{}')]:
            original = path.read_bytes()
            try:
                path.write_bytes(bad)
                self.assertIsNone(self.hgs(args)['context'])
            finally:
                path.write_bytes(original)
        for lock_path in [self.state / '.lock', self.state / 'opencode/bindings.lock']:
            with lock_path.open('a') as held:
                fcntl.flock(held, fcntl.LOCK_EX)
                started = time.monotonic()
                self.assertIsNone(self.hgs(args)['context'])
                self.assertLess(time.monotonic()-started, .75)
                fcntl.flock(held, fcntl.LOCK_UN)
        self.assertEqual(len(self.model.requests), before_requests)
        # Native subagents remain excluded even if an explicit binding exists.
        child = create_used('native-child', parent=target['conversation_id'])
        resume(child)
        turn(child, 'Bound native child', 0)
        # Competing decided bindings for one native conversation have no sole
        # entitlement. The private route must omit, never use the last writer.
        competing = self.save_binding('competing', service='opencode2', conversation_id=target['conversation_id'])
        resume(competing)
        turn(target, 'Conflicting decided bindings', 0)
        # A retired sole binding loses its route. A competing/ambiguous route
        # must remain blocked instead of making another holder the winner.
        other_route = self.state / 'opencode/context-hint/bindings' / (hashlib.sha256(other['conversation_id'].encode()).hexdigest()+'.json')
        other = resume(other)
        self.assertTrue(other_route.exists())
        self.action(other, 'forget')
        self.assertFalse(other_route.exists())
        self.action(competing, 'forget')
        self.assertTrue(route.exists())
        self.assertIsNone(self.hgs(args)['context'])
        self.action(target, 'forget')
        self.assertFalse(route.exists())
        self.assertEqual(config_path.read_bytes(), original_config)
        self.assertEqual((owner / 'index.js').read_bytes(), original_plugin)
        self.assertFalse((self.root / 'xdg-config/opencode/plugins').exists())
        self.assertFalse((self.root / 'xdg-config/opencode/plugin').exists())
        self.stop_service()
        # This suite owns a fresh database, so retained revision-1 fixtures in
        # the ordinary native suite cannot mask persistence in another table.
        databases = list(self.root.rglob('*.db'))
        self.assertTrue(databases)
        table_count = 0
        for db in databases:
            with sqlite3.connect(f'file:{db}?mode=ro', uri=True) as con:
                for (name,) in con.execute("SELECT name FROM sqlite_master WHERE type='table'").fetchall():
                    table_count += 1
                    quoted = '"' + name.replace('"', '""') + '"'
                    for row in con.execute('SELECT * FROM '+quoted):
                        self.assertNotIn(native.Model.HINT, json.dumps(row, default=str), (name, row))
        self.assertGreater(table_count, 0)
        if folder := os.environ.get('ZERUS_TEST_OPENCODE_HINT_EVIDENCE'):
            out = Path(folder)
            out.mkdir(parents=True, exist_ok=True)
            (out / 'context-native.json').write_text(json.dumps({
                'version': self.version, 'model_requests': self.model.requests, 'database_tables_scanned': table_count,
                'context_barriers': context_barriers,
                'target': target, 'baseline': baseline, 'config_unchanged': True, 'owner_plugin_unchanged': True,
                'compaction': compacted, 'compacted_active_context': active_context,
                'hint_in_database': False, 'unmanaged_service_pid_preserved': pid,
                'cleanup': {'older_live_service_pid': alt_reg['pid'], 'older_source_activated': True,
                            'older_source_pruned_after_exit': not old_folder.exists(),
                            'unknown_start_folder_retained': failed_folder.exists(),
                            'known_dead_first_service_folder_pruned': not first_folder.exists(),
                            'sole_binding_route_retired': not other_route.exists(),
                            'ambiguous_route_blocked_until_last_holder_forgotten': True},
            }, indent=2)+'\n')


def load_tests(loader, _tests, _pattern):
    # Reuse the private service fixture, not the parent's contract inventory.
    return loader.loadTestsFromNames([
        'OpenCodeAdvisorNative.test_native_advisor_tool_uses_its_own_session',
        'OpenCodeAdvisorNative.test_native_advisor_exchange_requires_and_uses_the_composer_turn',
        'OpenCodeHintNative.test_existing_turn_context_hint',
        'OpenCodeHintNative.test_sender_writer_omits_context_without_error_or_replay',
        'OpenCodeHintNative.test_transient_sender_writer_reobserves_context_without_replaying_the_send',
    ], sys.modules[__name__])
