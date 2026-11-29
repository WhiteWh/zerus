#!/usr/bin/env python3
"""Literal Codex message delivery against a keyless localhost Responses provider."""
import http.server
import io
import json
import os
from pathlib import Path
import shlex
import subprocess
import threading
import time
import tomllib
import uuid
import unittest
from unittest import mock

import test_clear_context_native as native
import test_codex_async_questions_native as questions
import test_codex_update
import test_input
import test_pause


@unittest.skipUnless(os.environ.get('HGS_CODEX_TEST_BIN'), 'Set HGS_CODEX_TEST_BIN for isolated native Codex input')
class NativeCodexInput(unittest.TestCase):
    script = test_input.InputTransport.script
    write_record = test_input.InputTransport.write_record
    tmux = test_input.InputTransport.tmux
    tearDown = test_input.InputTransport.tearDown
    payload = test_input.InputTransport.payload
    send = test_input.InputTransport.send
    fail = native.NativeCodexClear.fail
    wait_for = test_codex_update.NativeCodexUpdate.wait_for
    native_features = 'mentions_v2=false\n'

    def setUp(self):
        class Provider(questions.Provider):
            def do_POST(self):
                raw = self.rfile.read(int(self.headers.get('Content-Length', '0')))
                self.server.raw_requests.append(json.loads(raw))
                self.rfile = io.BytesIO(raw)
                super().do_POST()
        self.server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Provider)
        self.server.raw_requests = []
        self.server.requests, self.server.release, self.server.questions = [], threading.Event(), []
        self.server.collaboration = False
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)
        self.addCleanup(self.server.release.set)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.provider_url = f'http://127.0.0.1:{self.server.server_port}/v1'
        if self._testMethodName in (
            'test_native_hook_turn_is_the_rollout_turn_of_the_input',
            'test_terminal_activity_binds_each_receipt_to_its_own_native_prompt',
            'test_terminal_activity_does_not_bind_manual_prompt_after_missed_hook',
        ):
            self.native_features = 'mentions_v2=false\nhooks=true\n'
        native.NativeCodexClear.setUp(self)
        (self.root / 'literalreviewer.log').write_text('Synthetic file-completion target.\n')

    def screen(self):
        return self.tmux('capture-pane', '-p', '-t', self.pane)

    def prepare_native_hooks(self):
        if self._testMethodName in (
            'test_terminal_activity_binds_each_receipt_to_its_own_native_prompt',
            'test_terminal_activity_does_not_bind_manual_prompt_after_missed_hook',
            'test_busy_terminal_activity_groups_first_matching_append',
            'test_busy_terminal_activity_keeps_concurrent_different_manual_input',
            'test_busy_terminal_activity_keeps_two_rows_after_a_window_miss',
            'test_busy_terminal_activity_equal_manual_input_never_confirms_send',
        ):
            command = shlex.join(['env', f'HGS_SESSION={self.name}', f'HGS_RUN_ID={self.run_id}',
                                  f'HGS_STATE_DIR={self.state}', f'HGS_CONFIG_DIR={self.root / "config"}',
                                  f'PATH={self.env["PATH"]}', str(test_input.HGS), '__state', 'hook'])
            handler = {'hooks': [{'type': 'command', 'command': command, 'timeout': 15}]}
            gate = self.root / 'drop-prompt-hook'
            slow = self.root / 'delay-prompt-hook'
            prompt_handler = {'hooks': [{'type': 'command', 'timeout': 15,
                'command': f'test ! -f {shlex.quote(str(slow))} || sleep 2.5; '
                           f'test -f {shlex.quote(str(gate))} || exec {command}'}]}
            (self.native_home / 'hooks.json').write_text(json.dumps({'hooks': {
                'UserPromptSubmit': [prompt_handler], 'Stop': [handler]}}))
            return
        if self._testMethodName == 'test_native_hook_turn_is_the_rollout_turn_of_the_input':
            import test_claude_input_native as claude
            self.hook_log, command = claude.identity_recorder(self.root)
            (self.native_home / 'hooks.json').write_text(json.dumps({'hooks': {
                'UserPromptSubmit': [{'hooks': [
                    {'type': 'command', 'command': command, 'timeout': 5}]}]}}))
            return
        if self._testMethodName != 'test_native_five_second_hook_timeout_keeps_acceptance_under_contention':
            return
        # Model two seconds of scheduling/startup delay before the real hook.
        # A held SQLite writer adds its real three-second busy wait. The native
        # five-second hook budget then expires; acceptance must already survive.
        wrapper = self.root / 'delayed-hook.py'
        wrapper.write_text('import subprocess,time\nfrom pathlib import Path\ntime.sleep(2)\n'
                           + 'child=subprocess.Popen(' + repr([str(test_input.HGS),'__state','hook']) + ')\n'
                           + 'Path(' + repr(str(self.root/'hook-child-pid')) + ').write_text(str(child.pid))\n'
                           + 'raise SystemExit(child.wait())\n')
        env = dict(HGS_SESSION=self.name,HGS_RUN_ID=self.run_id,HGS_STATE_DIR=str(self.state),
                   HGS_CONFIG_DIR=str(self.root/'config'),PATH=self.env['PATH'])
        command = 'env ' + ' '.join(shlex.quote(k+'='+v) for k,v in env.items()) + ' python3 ' + shlex.quote(str(wrapper))
        (self.native_home/'hooks.json').write_text(json.dumps(dict(hooks=dict(UserPromptSubmit=[dict(hooks=[
            dict(type='command',command=command,timeout=5)])]))))

    def test_native_five_second_hook_timeout_keeps_acceptance_under_contention(self):
        import sqlite3
        inspected = subprocess.run([str(test_input.HGS),'inspect',self.name],env=self.env,capture_output=True,text=True,timeout=15)
        self.assertEqual(inspected.returncode,0,inspected.stderr)
        db=sqlite3.connect(self.state/'events.sqlite3'); db.execute('BEGIN IMMEDIATE')
        started=time.monotonic()
        try:
            receipt=self.send(self.payload(text='Native timed hook fixture'))
            deadline=started+4
            while time.monotonic()<deadline:
                record=json.loads(self.record_path.read_text())
                if record.get('input_seen_at',0)>=receipt['submitted_at']: break
                time.sleep(.02)
            self.assertGreaterEqual(record.get('input_seen_at',0),receipt['submitted_at'])
            accepted=time.monotonic()-started
            # Keep contention until the provider has moved past its timeout.
            self.wait_for(lambda:'Fixture turn complete.' in self.screen())
            elapsed=time.monotonic()-started
            self.assertGreater(elapsed,4.5)
            print('ZERUS_NATIVE_HOOK_TIMEOUT='+json.dumps(dict(version=self.native_version,
                accepted_ms=round(accepted*1000),model_completed_ms=round(elapsed*1000))),flush=True)
        finally:
            db.rollback(); db.close()
            pid_path=self.root/'hook-child-pid'
            if pid_path.exists():
                pid=pid_path.read_text().strip()
                def ended():
                    state=subprocess.run(['ps','-p',pid,'-o','stat='],capture_output=True,text=True,timeout=5).stdout.strip()
                    return not state or state.startswith(('Z','X'))
                self.wait_for(ended)

    def test_consumed_input_without_hook_is_reconciled_from_exact_native_user_row(self):
        text = 'Exact hookless Codex fixture input ' + str(uuid.uuid4())
        payload = self.payload(text=text)
        receipt = self.send(payload)
        self.wait_for(lambda: 'Fixture turn complete.' in self.screen())
        before = json.loads(self.record_path.read_text())
        self.assertGreater(before['input_pending_at'], before['input_seen_at'])
        original = (self.state / 'input_receipts' / (payload['request_id'] + '.json')).read_bytes()
        inspected = subprocess.run([str(test_input.HGS), 'inspect', self.name],
            env=self.env, capture_output=True, text=True, timeout=15)
        self.assertEqual(inspected.returncode, 0, inspected.stderr)
        after = json.loads(self.record_path.read_text())
        self.assertGreaterEqual(after['input_seen_at'], after['input_pending_at'])
        self.assertEqual((self.state / 'input_receipts' / (payload['request_id'] + '.json')).read_bytes(), original)
        self.assertEqual(self.send(payload), receipt, 'the original request is never replayed')
        self.assertEqual(sum(request['texts'][-1:] == [text] for request in self.server.requests), 1)

    def test_prompt_acceptance_is_durable_before_a_busy_activity_journal(self):
        import sqlite3
        # Initialize the real private journal, then hold its writer. Native hook
        # acceptance must survive a slow/failed journal or a five-second timeout.
        inspected = subprocess.run([str(test_input.HGS), 'inspect', self.name],
            env=self.env, capture_output=True, text=True, timeout=15)
        self.assertEqual(inspected.returncode, 0, inspected.stderr)
        self.record.update(input_pending_request=str(uuid.uuid4()), input_pending_at=time.time(), input_seen_at=0)
        self.write_record()
        db = sqlite3.connect(self.state / 'events.sqlite3')
        db.execute('BEGIN IMMEDIATE')
        env = dict(self.env, HGS_SESSION=self.name, HGS_RUN_ID=self.run_id)
        event = dict(hook_event_name='UserPromptSubmit', session_id=self.conversation_id,
                     transcript_path=self.record['transcript'], prompt='Private durable acceptance fixture')
        started = time.monotonic()
        child = subprocess.Popen([str(test_input.HGS), '__state', 'hook'], env=env,
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        try:
            child.stdin.write(json.dumps(event))
            child.stdin.close()
            deadline = started + 1.5
            while time.monotonic() < deadline:
                record = json.loads(self.record_path.read_text())
                if record.get('input_seen_at', 0) >= self.record['input_pending_at']:
                    break
                time.sleep(.02)
            self.assertGreaterEqual(record.get('input_seen_at', 0), self.record['input_pending_at'],
                'journal contention must not postpone durable native acceptance')
            print('ZERUS_HOOK_ACCEPTANCE_MS=' + str(round((time.monotonic()-started)*1000)), flush=True)
        finally:
            db.rollback()
            db.close()
            child.stdin = None
            child.communicate(timeout=10)

    def test_scrolled_working_composer_page_accepts_send_and_preserves_a_real_draft(self):
        self.scrolled_working_composer('page')

    def test_scrolled_working_composer_wheel_accepts_send_and_preserves_a_real_draft(self):
        self.scrolled_working_composer('wheel')

    def scrolled_working_composer(self, method):
        # Keep an actual native Responses turn open with enough rendered history
        # for both PageUp and terminal mouse-wheel input to pause the viewport.
        def busy(handler):
            body = json.loads(handler.rfile.read(int(handler.headers.get('Content-Length', '0'))))
            texts = [part.get('text', '') for item in body.get('input', []) if item.get('role') == 'user'
                     for part in item.get('content', []) if isinstance(part, dict)]
            handler.server.requests.append(dict(texts=texts))
            text = '\n'.join(f'Private history row {n:03d}: scroll control.' for n in range(180))
            item = dict(type='message', id='msg_scroll', role='assistant', status='completed',
                        content=[dict(type='output_text', text=text, annotations=[])])
            response = dict(id='resp_scroll', object='response', status='completed', output=[item],
                            usage=dict(input_tokens=1, output_tokens=5, total_tokens=6))
            try:
                handler.send_response(200)
                handler.send_header('Content-Type', 'text/event-stream')
                handler.end_headers()
                handler.emit('response.created', response=dict(response, status='in_progress', output=[]))
                handler.emit('response.output_item.added', output_index=0, item=dict(item, status='in_progress'))
                handler.emit('response.output_item.done', output_index=0, item=item)
                handler.server.release.wait(60)
                handler.emit('response.completed', response=response)
            except OSError:
                pass
        self.server.RequestHandlerClass.do_POST = busy
        self.send(self.payload(text='Start the private scroll control'))
        self.wait_for(lambda: 'Private history row 179' in self.screen())
        self.record.update(activity='busy', phase='working')
        self.write_record()
        def scroll():
            if method == 'page':
                self.tmux('send-keys', '-t', self.pane, 'PPage')
            else:
                self.tmux('send-keys', '-l', '-t', self.pane, '\x1b[<64;40;10M' * 8)
            self.wait_for(lambda: 'Back to bottom · esc' in self.screen())
            self.assertEqual(self.tmux('display-message', '-p', '-t', self.pane, '#{pane_in_mode}').strip(), '0')
        scroll()
        draft = 'Retain this private draft'
        self.tmux('send-keys', '-l', '-t', self.pane, draft)
        self.wait_for(lambda: draft in self.screen())
        scroll()
        refused = 'Must never enter the composer'
        self.assertIn('draft', self.send(self.payload(text=refused), success=False))
        self.assertIn(draft, self.screen())
        self.assertNotIn(refused, self.screen())
        # A tmux mode is a different input owner. It remains closed, with no
        # automatic exit, draft edit or message bytes sent through that mode.
        self.tmux('copy-mode', '-t', self.pane)
        before = self.screen()
        self.assertIn('expected agent input mode', self.send(self.payload(text=refused), success=False))
        self.assertEqual(self.tmux('display-message', '-p', '-t', self.pane, '#{pane_in_mode}').strip(), '1')
        self.assertEqual(self.screen(), before)
        self.tmux('send-keys', '-X', '-t', self.pane, 'cancel')
        # Clear only this fixture's own draft after proving both refusals kept it.
        self.tmux('send-keys', '-t', self.pane, 'C-a', 'C-k')
        self.wait_for(lambda: draft not in self.screen())
        scroll()
        self.wait_for(lambda: 'enter/esc latest' in self.screen())
        text = f'Private scrolled {method} message'
        receipt = self.send(self.payload(text=text))
        self.assertEqual(receipt['status'], 'submitted')
        self.assertEqual(receipt['submitted_text'], text)
        self.server.release.set()
        self.wait_for(lambda: any(text in part for request in self.server.requests for part in request['texts']))
        rows = map(json.loads, Path(self.record['transcript']).read_text().splitlines())
        messages = [row['payload']['message'] for row in rows if row.get('type') == 'event_msg'
                    and row.get('payload', {}).get('type') == 'user_message']
        self.assertEqual(messages.count(text), 1)
        self.assertNotIn(draft, messages)
        self.assertNotIn(refused, messages)

    def test_ordinary_busy_send_enters_the_same_turn_after_a_running_tool_and_preserves_a_draft(self):
        self.held_tool_manual_send(ordered=False, earlier=False)

    def test_ordered_manual_send_steers_a_working_turn_with_an_empty_native_queue(self):
        self.held_tool_manual_send(ordered=True, earlier=False)

    def test_ordered_manual_send_appends_behind_older_native_input_after_desktop_ack(self):
        self.held_tool_manual_send(ordered=True, earlier=True)

    def test_busy_terminal_activity_groups_first_matching_append(self):
        self.held_tool_manual_send(ordered=False, earlier=False, activity_match='exact')

    def test_busy_terminal_activity_keeps_concurrent_different_manual_input(self):
        self.held_tool_manual_send(ordered=False, earlier=False, activity_match='manual')

    def test_busy_terminal_activity_keeps_two_rows_after_a_window_miss(self):
        self.held_tool_manual_send(ordered=False, earlier=False, activity_match='miss')

    def test_busy_terminal_activity_equal_manual_input_never_confirms_send(self):
        self.held_tool_manual_send(ordered=False, earlier=False, activity_match='equal-manual')

    def held_tool_manual_send(self, ordered, earlier, activity_match=None):
        import hashlib
        import base64
        # Hold the first actual tool call until the regular guarded Send finishes.
        # Its next Responses request identifies whether Enter steered this turn.
        marker = self.root / 'tool-started'
        release_tool = self.root / 'tool-release'
        hold = 'Hold a private tool for the manual Send.'
        calls = []
        fallback = self.server.RequestHandlerClass.do_POST
        def respond(handler):
            raw = handler.rfile.read(int(handler.headers['Content-Length']))
            wire = json.loads(raw)
            items = wire.get('input', [])
            texts = [part.get('text', '') for row in items if row.get('role') == 'user'
                     for part in row.get('content', []) if isinstance(part, dict)]
            if hold not in texts or calls:
                if any(row.get('call_id') == 'manual_wait' and row.get('type') == 'function_call_output' for row in items):
                    calls.append(texts)
                handler.rfile = io.BytesIO(raw)
                return fallback(handler)
            calls.append(texts)
            shell = f'touch "{marker}"; for i in $(seq 1 160); do test -f "{release_tool}" && break; sleep .05; done; pwd'
            item = dict(type='function_call', id='fc_manual', call_id='manual_wait', namespace='functions',
                        name='exec_command', arguments=json.dumps(dict(cmd=shell, yield_time_ms=10000)), status='completed')
            response = dict(id='resp_manual', object='response', status='completed', output=[item],
                            usage=dict(input_tokens=1, output_tokens=1, total_tokens=2))
            handler.send_response(200)
            handler.send_header('Content-Type', 'text/event-stream')
            handler.end_headers()
            handler.emit('response.created', response=dict(response, status='in_progress', output=[]))
            handler.emit('response.output_item.added', output_index=0, item=dict(item, status='in_progress'))
            handler.emit('response.output_item.done', output_index=0, item=item)
            handler.emit('response.completed', response=response)
        self.server.RequestHandlerClass.do_POST = respond
        self.tmux('send-keys', '-l', '-t', self.pane, hold)
        self.wait_for(lambda: hold in self.screen())
        self.tmux('send-keys', '-t', self.pane, 'Enter')
        self.wait_for(marker.exists)
        self.record.update(activity='busy', phase='tool')
        self.write_record()
        typed = 'Keep my unsent native draft'
        self.tmux('send-keys', '-l', '-t', self.pane, typed)
        self.wait_for(lambda: typed in self.screen())
        blocked = self.payload(text='Never offer this item.')
        self.assertIn('draft', self.send(blocked, success=False))
        self.assertIn(typed, self.screen())
        # The fixture user removes only their own draft and issues a fresh Send.
        self.tmux('send-keys', '-t', self.pane, 'C-a', 'C-k')
        self.wait_for(lambda: typed not in self.screen())
        content = b'private same-turn attachment'
        request = self.payload(text='Read the same-turn file', attachments=[dict(name='turn.txt', mime='text/plain',
                                    data_base64=base64.b64encode(content).decode())])
        if activity_match == 'equal-manual':
            request.update(text='An independently typed equal input.', attachments=[])
        def guarded(flag, body):
            body = dict(body, only_when_idle=True)
            until = time.monotonic() + 6
            while True:
                result = subprocess.run([str(test_input.HGS),'send',self.name,flag,'--json'],env=self.env,
                    input=json.dumps(body),text=True,capture_output=True,timeout=15)
                self.assertEqual(result.returncode,0,result.stderr)
                value = json.loads(result.stdout)
                if value['status'] != 'waiting_for_idle' or time.monotonic() >= until:
                    return value
                time.sleep(.06)
        if earlier:
            first = guarded('--codex-queue', self.payload(text='Older accepted native head'))
            self.assertEqual(first['transport'],'codex_queue')
            details = subprocess.run([str(test_input.HGS),'inspect',self.name],env=self.env,capture_output=True,check=True)
            self.assertFalse(json.loads(details.stdout).get('input_queue'))
        send = (lambda body: guarded('--codex-ordered-turn',body)) if ordered else self.send
        manual = 'A different concurrent private Terminal input.'
        if activity_match:
            from concurrent.futures import ThreadPoolExecutor

            if activity_match == 'miss':
                (self.root / 'delay-prompt-hook').touch()
            if activity_match == 'equal-manual':
                # Acknowledge one Enter without forwarding it to the private
                # real Codex pane. Every other call uses the fixture's tmux.
                tmux = self.bin / 'tmux'
                original_tmux = tmux.rename(self.bin / 'fixture-tmux')
                swallowed = self.root / 'swallowed-enter'
                enter_args = shlex.quote(f' send-keys -t {self.pane} Enter ')
                self.script('tmux', f'#!/bin/sh\ncase " $* " in *{enter_args})\n'
                            f'  if test ! -e {shlex.quote(str(swallowed))}; then\n'
                            f'    touch {shlex.quote(str(swallowed))} && exit 0\n'
                            f'  fi\n;; esac\nexec {shlex.quote(str(original_tmux))} "$@"\n')
            receipt_file = self.state / 'input_receipts' / f'{request["request_id"]}.json'
            def submitted():
                try:
                    data = json.loads(receipt_file.read_bytes())
                    return data if data['status'] == 'submitted' else None
                except FileNotFoundError:
                    return None
            with ThreadPoolExecutor(max_workers=1) as worker:
                pending = worker.submit(send, request)
                self.wait_for(submitted)
                if activity_match == 'manual':
                    self.tmux('send-keys', '-l', '-t', self.pane, manual)
                    self.wait_for(lambda: manual in self.screen())
                    time.sleep(.2)
                    self.tmux('send-keys', '-t', self.pane, 'Enter')
                if activity_match == 'equal-manual':
                    self.assertTrue(swallowed.exists())
                    self.assertNotIn(request['text'], Path(self.record['transcript']).read_text())
                    self.tmux('send-keys', '-t', self.pane, 'C-a', 'C-k')
                    self.wait_for(lambda: request['text'] not in self.screen())
                    self.tmux('send-keys', '-l', '-t', self.pane, request['text'])
                    self.wait_for(lambda: request['text'] in self.screen())
                    self.tmux('send-keys', '-t', self.pane, 'Enter')
                release_tool.touch()
                receipt = pending.result(timeout=15)
            self.assertEqual(receipt, submitted())
        else:
            receipt = send(request)
        self.assertEqual((receipt['status'], receipt['transport'], receipt['request_id']),
                         ('submitted','codex_queue' if earlier else 'terminal',request['request_id']))
        self.assertEqual(receipt['conversation_id'], self.conversation_id)
        if activity_match == 'equal-manual':
            self.assertEqual(receipt['attachments'], [])
        else:
            self.assertEqual(Path(receipt['attachments'][0]['path']).read_bytes(), content)
        if earlier:
            # Lose the first successful acknowledgement. The exact outbox
            # status reader and same-UUID duplicate cannot offer it again.
            query = dict(request_id=request['request_id'], expected_run_id=self.run_id,
                expected_conversation_id=self.conversation_id,
                input_sha256=hashlib.sha256(json.dumps(dict(request,only_when_idle=True)).encode()).hexdigest())
            check = subprocess.run([str(test_input.HGS),'delivery','outbox-status',self.name,'--json'],
                env=self.env,input=json.dumps(query),capture_output=True,text=True,check=True)
            self.assertEqual(json.loads(check.stdout)['native_queued_message_id'], receipt['native_queued_message_id'])
            last = send(self.payload(text='Later ordinary message after the file'))
            self.assertEqual(last['transport'],'codex_queue')
        self.assertEqual(send(request), receipt)
        release_tool.touch()
        self.wait_for(lambda: len(calls) >= 2)
        if earlier:
            self.assertNotIn(receipt['submitted_text'], calls[1])
            def queued_inputs():
                return [p['message'] for line in Path(self.record['transcript']).read_bytes().splitlines()
                        if (p:=json.loads(line).get('payload',{})).get('type')=='user_message']
            expected = [first['submitted_text'], receipt['submitted_text'], last['submitted_text']]
            self.wait_for(lambda: queued_inputs()[-3:] == expected)
            self.wait_for(lambda: any(req['texts'][-1:] == expected[-1:] for req in self.server.requests))
            self.assertEqual([queued_inputs().count(text) for text in expected],[1,1,1])
            return
        self.assertIn(receipt['submitted_text'], calls[1])
        turns = {}
        turn = None
        for line in Path(self.record['transcript']).read_text().splitlines():
            row = json.loads(line)
            event = row.get('payload', {})
            if row.get('type') == 'event_msg' and event.get('type') == 'task_started':
                turn = event['turn_id']
            if row.get('type') == 'event_msg' and event.get('type') == 'user_message':
                turns.setdefault(event['message'], []).append(turn)
        self.assertEqual(len(turns[hold]), 1)
        self.assertEqual(turns[receipt['submitted_text']], turns[hold])
        self.assertNotIn(blocked['text'], turns)
        self.assertNotIn(typed, turns)
        if activity_match:
            def inspect():
                output = subprocess.check_output([str(test_input.HGS), 'inspect', self.name], env=self.env, timeout=15)
                return json.loads(output)

            def prompts():
                return [event for event in inspect()['message_events'] if event['type'] == 'UserPromptSubmit']

            self.wait_for(lambda: any(event.get('message_text') == receipt['submitted_text'] for event in prompts()))
            sent = [event for event in prompts() if event.get('message_text') == receipt['submitted_text']]
            self.assertEqual(len(sent), 1)
            self.assertNotIn('codex_terminal_request_id', sent[0])
            self.assertNotIn('codex_terminal_turn_id', receipt)
            matches = inspect().get('codex_busy_activity_matches', [])
            expected = [] if activity_match == 'miss' else [dict(native_seq=sent[0]['seq'],
                request_id=request['request_id'], submitted_at=receipt['submitted_at'],
                has_files=bool(receipt['attachments']))]
            self.assertEqual(matches, expected)
            if activity_match == 'manual':
                self.wait_for(lambda: any(event.get('message_text') == manual for event in prompts()))
                other, = [event for event in prompts() if event.get('message_text') == manual]
                self.assertIsNone(other.get('codex_terminal_request_id'))

    def test_busy_native_queue_admits_equal_requests_and_file_without_steering(self):
        self.busy_native_queue("working")

    def test_compacting_native_queue_admits_equal_requests_and_file_without_steering(self):
        self.busy_native_queue("compacting")

    def test_busy_native_queue_stays_on_the_original_main_in_a_multi_task_session(self):
        self.busy_native_queue("working", separate_task=True)

    def track_private_supervisor(self):
        parent = subprocess.check_output(['ps', '-p', str(self.record['pid']), '-o', 'ppid='], text=True).strip()
        start = subprocess.check_output(['ps', '-p', parent, '-o', 'lstart='],
                                        env=dict(self.env, LC_ALL='C', TZ='UTC'), text=True).strip()
        self.record.update(run_identity_version=1, startup_kind='resume', supervisor=dict(pid=int(parent), start=start))

    def test_idle_native_queue_preserves_the_terminal_draft(self):
        self.track_private_supervisor()
        self.record.update(phase='idle', activity='idle')
        self.write_record()
        draft = 'My untouched terminal draft'
        text = 'Queued follow-up to an idle thread'
        self.tmux('send-keys', '-t', self.pane, '-l', draft)
        self.wait_for(lambda: draft in self.screen())
        snapshot = subprocess.run([str(test_input.HGS), 'inspect', self.name], env=self.env, text=True,
                                  capture_output=True, timeout=15, check=True)
        details = json.loads(snapshot.stdout)
        self.assertEqual((details['activity'], details['phase']), ('idle', 'idle'))
        self.assertIs(details['codex_idle_outbox_supported'], True)
        request = self.payload(text=text, only_when_idle=True)
        until = time.monotonic() + 8
        def send():
            result = subprocess.run([str(test_input.HGS), 'send', self.name, '--codex-queue', '--json'],
                                    env=self.env, text=True, input=json.dumps(request), capture_output=True, timeout=15)
            self.assertEqual(result.returncode, 0, result.stderr)
            return json.loads(result.stdout)
        while True:
            receipt = send()
            if receipt['status'] != 'waiting_for_idle' or time.monotonic() > until:
                break
            time.sleep(.1)  # A new private locator can take a moment to become current.
        self.assertEqual((receipt['status'], receipt['transport']), ('submitted', 'codex_queue'), receipt)
        self.assertTrue(receipt['native_queued_message_id'])
        self.assertEqual(send(), receipt)
        test_input.InputTransport.wait_until(self, lambda: any(r['texts'][-1:] == [text] for r in self.server.requests), 30)
        self.assertEqual(sum(r['texts'][-1:] == [text] for r in self.server.requests), 1)
        self.assertFalse(any(draft in r['texts'] for r in self.server.requests))
        # A physical edit in the SAME composer extends the original text.
        self.tmux('send-keys', '-t', self.pane, '-l', ' remains editable')
        self.wait_for(lambda: draft + ' remains editable' in self.screen())

    def busy_native_queue(self, phase, separate_task=False):
        import base64
        import hashlib
        # Hold this real native turn while Zerus offers the later inputs.
        original = self.server.RequestHandlerClass.do_POST
        started = threading.Event()
        def held(handler):
            started.set()
            handler.server.release.wait(35)
            return original(handler)
        self.server.RequestHandlerClass.do_POST = held
        first = '/compact' if phase == 'compacting' else 'Hold this turn for the busy queue fixture.'
        self.tmux('send-keys', '-t', self.pane, '-l', first)
        self.wait_for(lambda: first in self.screen())
        self.tmux('send-keys', '-t', self.pane, 'Enter')
        self.assertTrue(started.wait(15))
        if phase == "compacting":
            self.wait_for(lambda: "Compacting context" in self.screen())
        self.record.update(phase=phase, activity='busy')
        sibling = '11111111-1111-4111-8111-111111111111'
        if separate_task:
            self.track_private_supervisor()
            self.record['codex_native_tasks'] = dict(parent=self.conversation_id, run=self.run_id,
                                                      threads={sibling: True}, pending={})
        self.write_record()
        def invoke(args, request):
            return subprocess.run([str(test_input.HGS), *args], env=self.env, text=True,
                                  input=json.dumps(request), capture_output=True, timeout=15)
        def send(request):
            result = invoke(['send', self.name, '--codex-queue', '--json'], request)
            self.assertEqual(result.returncode, 0, result.stderr)
            return json.loads(result.stdout)
        text = 'Same native queued follow-up'
        a, b, file = [self.payload(text=t, only_when_idle=True) for t in (text, text, 'Read attachment')]
        content = b'attachment from the native queue fixture'
        file['attachments'] = [dict(name='sample.txt', mime='text/plain',
                                    data_base64=base64.b64encode(content).decode())]
        def admitted(request):
            until = time.monotonic() + 8
            while True:
                result = send(request)
                if result["status"] != "waiting_for_idle" or time.monotonic() > until:
                    return result
                time.sleep(.1)  # New private receipt indexes are initially unknown.
        if separate_task:
            snapshot = invoke(['inspect', self.name], {})
            self.assertEqual(snapshot.returncode, 0, snapshot.stderr)
            details = json.loads(snapshot.stdout)
            self.assertIs(details['codex_busy_outbox_supported'], True)
            self.assertEqual((details['phase'], details['run_id'], details['conversation_id']),
                             (phase, self.run_id, self.conversation_id))
            other = self.payload(text='Do not send to the sibling', expected_conversation_id=sibling, only_when_idle=True)
            result = invoke(['send', self.name, '--codex-queue', '--json'], other)
            self.assertTrue(result.returncode or json.loads(result.stdout)['status'] == 'not_offered')
            self.record['codex_native_tasks']['pending'] = {'creating-a-thread': True}
            self.write_record()
            self.assertEqual(send(a)['status'], 'waiting_for_idle')
            self.record['codex_native_tasks']['pending'] = {}
            self.write_record()
        receipts = [admitted(r) for r in (a, b, file)]
        for receipt in receipts:
            self.assertEqual((receipt['status'], receipt['transport']), ('submitted', 'codex_queue'), receipt)
            self.assertEqual(receipt['conversation_id'], self.conversation_id)
            self.assertTrue(receipt['codex_outbox'])
        ids = [r['native_queued_message_id'] for r in receipts]
        self.assertEqual(len(set(ids)), 3)
        queued = self.inspect_native_queue()
        expected_by_id = {r['request_id']: (r['native_queued_message_id'], r['text']) for r in receipts}
        self.assertEqual({r['request_id']: (r['native_queued_message_id'], r['detail']) for r in queued}, expected_by_id)
        self.assertTrue(all(r['native_queue_state'] == 'queued' for r in queued))
        clients = {r['codex_client_id'] for r in queued}
        self.assertEqual(len(clients), 3)
        self.assertTrue(clients.isdisjoint(ids))
        files = next(r['attachments'] for r in queued if r['request_id'] == file['request_id'])
        self.assertEqual([f['name'] for f in files], ['sample.txt'])
        self.assertNotIn('path', files[0])
        page_request = dict(expected_run_id=self.run_id, expected_conversation_id=self.conversation_id,
                            projection='codex_queue', limit=1)
        seen = []
        while True:
            result = invoke(['__state', 'receipt-index-page', self.name, '--json'], page_request)
            self.assertEqual(result.returncode, 0, result.stderr)
            page = json.loads(result.stdout)
            seen.extend(r['request_id'] for r in page['codex_queued_messages'])
            meta = page['codex_queue_projection']
            if not meta['has_more']:
                break
            page_request['cursor'] = meta['next_cursor']
            self.assertLessEqual(len(seen), 3)
        self.assertCountEqual(seen, expected_by_id)
        # A lost HGS reply reads exactly the durable original, without a new native offer.
        query = dict(request_id=file['request_id'], expected_run_id=self.run_id,
                     expected_conversation_id=self.conversation_id,
                     input_sha256=hashlib.sha256(json.dumps(file).encode()).hexdigest())
        status = invoke(['delivery', 'outbox-status', self.name, '--json'], query)
        self.assertEqual(status.returncode, 0, status.stderr)
        proof = json.loads(status.stdout)
        self.assertEqual((proof['proof'], proof['native_queued_message_id']), ('native_codex_receipt', ids[-1]))
        self.assertEqual(send(file), receipts[-1])
        self.assertNotEqual(invoke(['delivery', 'outbox-status', self.name, '--json'],
                                   dict(query, input_sha256='0'*64)).returncode, 0)
        self.assertEqual(Path(receipts[-1]['attachments'][0]['path']).read_bytes(), content)
        self.assertNotIn('Queued follow-up inputs', self.screen())
        self.assertEqual(self.server.requests, [])
        self.server.release.set()
        def native_texts():
            events = [json.loads(line) for line in Path(self.record['transcript']).read_bytes().splitlines()]
            return [e['payload'].get('message') for e in events if e.get('type') == 'event_msg'
                    and e.get('payload', {}).get('type') == 'user_message']
        expected = [r['submitted_text'] for r in receipts]
        self.wait_for(lambda: native_texts()[-3:] == expected)
        self.assertEqual(native_texts().count(text), 2)
        self.wait_for(lambda: any(req['texts'][-1:] == expected[-1:] for req in self.server.requests))
        consumed = self.inspect_native_queue()
        self.assertEqual({r['request_id']: r['native_queue_state'] for r in consumed},
                         {r['request_id']: 'consumed' for r in receipts})
        self.assertEqual({r['codex_client_id'] for r in consumed}, clients)


    def inspect_native_queue(self):
        result = subprocess.run([str(test_input.HGS), 'inspect', self.name], env=self.env,
                                text=True, capture_output=True, timeout=15)
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads(result.stdout)['codex_queued_messages']

    def test_native_refusal_has_an_opted_in_terminal_outcome(self):
        import native_send_outcome
        native_send_outcome.refused_draft(self, self.name, self.record, self.screen,
                                         lambda: len(self.server.raw_requests))

    def test_id_pending_settings_then_message_makes_one_model_call_and_keeps_defaults(self):
        self.pending_message(named=True)

    def test_id_unnamed_pending_settings_then_message_counts_the_auxiliary_title_request(self):
        self.pending_message(named=False)

    def pending_message(self, *, named):
        import native_effort_id as identity
        if named:
            # An existing explicitly named conversation has no automatic title
            # request after the message. Use the native action, not a DB edit
            # or product config change. /rename can generate its own suggestion
            # before this operation; that request is measured separately.
            self.tmux('send-keys', '-t', self.pane, '-l', '/rename')
            self.wait_for(lambda: '/rename' in self.screen())
            self.tmux('send-keys', '-t', self.pane, 'Enter')
            self.wait_for(lambda: 'Type a name and press Enter' in self.screen())
            self.wait_for(lambda: self.server.raw_requests)
            self.tmux('send-keys', '-t', self.pane, '-l', 'Pending fixture')
            self.wait_for(lambda: 'Pending fixture' in self.screen())
            time.sleep(.2)  # Let Codex finish its native paste-burst handling.
            self.tmux('send-keys', '-t', self.pane, 'Enter')
            self.wait_for(lambda: 'Pending fixture' in self.screen()
                          and 'Name thread' not in self.screen() and 'Rename thread' not in self.screen())
            print('ZERUS_NATIVE_CODEX_RENAMED=' + json.dumps(dict(
                screen=self.screen(), cursor=self.tmux('display-message', '-p', '-t', self.pane,
                                                       '#{cursor_x}:#{cursor_y}').strip())), flush=True)
        models = [dict(slug='gpt-6.1-sol', display_name='GPT-6.1-Sol', default_reasoning_level='medium',
                       supported_reasoning_levels=[dict(effort=value) for value in
                                                  ['low', 'medium', 'high', 'xhigh', 'max', 'ultra']])]
        (self.native_home / 'models_cache.json').write_text(json.dumps(dict(models=models)))
        self.record.update(model='gpt-6.1-sol', phase='idle', activity='idle', active_tools={})
        self.write_record()
        defaults = self.native_home / 'config.toml'
        before, requests = defaults.read_bytes(), len(self.server.requests)
        record, path, _ = identity.moved_record(self, self.name, self.record, existing_machine=True)
        self.record, self.record_path = record, path
        attempts = identity.key_log(self)
        text = 'Continue after pending session reasoning @literalreviewer'
        identity.pending_then_message(self, self.name, record, path,
                                      'gpt-6.1-sol', 'high', text, attempts)
        expected = 1 if named else 2
        self.wait_for(lambda: len(self.server.requests) >= requests + expected)
        self.assertEqual(len(self.server.requests), requests + expected, self.server.raw_requests)
        offered = self.server.raw_requests[requests:]
        def title_request(body):
            schema = body.get('text', {}).get('format', {}).get('schema', {})
            return schema.get('required') == ['title'] and 'title' in schema.get('properties', {})
        titles = sum(title_request(body) for body in offered)
        self.assertEqual(titles, 0 if named else 1, offered)
        self.assertEqual(len(offered) - titles, 1, offered)
        print('ZERUS_NATIVE_CODEX_CALLS=' + json.dumps(dict(
            case=self.id(), named=named, before=requests, message_calls=len(offered)-titles,
            title_calls=titles, total_calls=len(offered))), flush=True)
        rows = map(json.loads, Path(record['transcript']).read_text().splitlines())
        messages = [row['payload']['message'] for row in rows if row.get('type') == 'event_msg'
                    and row.get('payload', {}).get('type') == 'user_message']
        self.assertEqual(messages.count(text), 1)
        self.assertEqual(defaults.read_bytes(), before)
        self.assertNotIn('Select Model', self.screen())

    def test_leading_absolute_path_is_literal_message_text(self):
        text = '/help/fixture/capture.png\nWhat is shown in this screenshot?'
        payload = self.payload(text=text)
        receipt = self.send(payload)
        self.assertEqual(receipt['submitted_text'], text)
        self.wait_for(lambda: any(request['texts'][-1:] == [text] for request in self.server.requests))
        self.wait_for(lambda: 'Fixture turn complete.' in self.screen())
        self.assertEqual(self.send(payload), receipt)
        rows = map(json.loads, Path(self.record['transcript']).read_text().splitlines())
        messages = [row['payload']['message'] for row in rows if row.get('type') == 'event_msg'
                    and row.get('payload', {}).get('type') == 'user_message']
        self.assertEqual(messages, ['Previous fixture request', text])

    def test_literal_at_mentions_reach_the_model_once_without_file_completion(self):
        # Positive control: the native completion menu really has a matching file.
        # Warm the exact query before hgs sends, so its fixed paste delay cannot
        # accidentally avoid the regression through a slow first file search.
        text = 'Send a fixture test to @literalreviewer'
        self.tmux('send-keys', '-t', self.pane, '-l', text)
        self.wait_for(lambda: 'literalreviewer.log' in self.screen())
        self.tmux('send-keys', '-t', self.pane, 'Enter')
        self.wait_for(lambda: 'Send a fixture test to literalreviewer.log' in self.screen())
        self.assertEqual(self.server.requests, [], 'Completion must not submit a native turn')
        self.tmux('send-keys', '-t', self.pane, 'C-a', 'C-k')
        self.wait_for(lambda: 'Send a fixture test to' not in self.screen())

        payload = self.payload(text=text)
        receipt = self.send(payload)
        self.assertEqual(receipt['submitted_text'], text)
        self.wait_for(lambda: self.server.requests)
        self.assertEqual(self.server.requests[0]['texts'][-1], text)
        self.wait_for(lambda: 'Fixture turn complete.' in self.screen())
        self.assertEqual(self.send(payload), receipt)
        # A later native request exposes any replayed/queued duplicate too. The
        # reused fixture has no progress hooks, so send this control in Terminal
        # rather than fabricate an acknowledgement to unlock another hgs send.
        control = 'After the literal mention.'
        self.tmux('set-buffer', '-b', 'literal-control', control)
        self.tmux('paste-buffer', '-p', '-r', '-d', '-b', 'literal-control', '-t', self.pane)
        self.wait_for(lambda: control in self.screen())
        self.tmux('send-keys', '-t', self.pane, 'Enter')
        self.wait_for(lambda: any(request['texts'][-1:] == [control] for request in self.server.requests))
        # Codex may also ask this provider for an automatic task title. Check
        # typed user-message events in this exact native conversation, so
        # auxiliary model requests and injected environment context cannot
        # impersonate an accepted or duplicate turn.
        rows = map(json.loads, Path(self.record['transcript']).read_text().splitlines())
        messages = [row['payload']['message'] for row in rows if row.get('type') == 'event_msg'
                    and row.get('payload', {}).get('type') == 'user_message']
        self.assertEqual(messages, ['Previous fixture request', text, control])


    def test_terminal_activity_binds_each_receipt_to_its_own_native_prompt(self):
        if type(self) is not NativeCodexInput:
            self.skipTest('the hook receipt is independent of the composer variant')
        phrase = 'A distinct native turn with repeated text.'

        def native_inputs():
            return [row['payload']['message'] for line in Path(self.record['transcript']).read_bytes().splitlines()
                    if (row := json.loads(line)).get('payload', {}).get('type') == 'user_message']

        def done(count):
            record = json.loads(self.record_path.read_bytes())
            return (len(native_inputs()) == count + 1 and record['activity'] == 'idle'
                    and record.get('input_seen_at', 0) > record.get('input_pending_at', 0))

        with_file = self.payload(text='Review [Image #1]', attachments=[
            dict(name='report.png', mime='image/png', reference='[Image #1]',
                 data_base64='iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jHPsAAAAASUVORK5CYII=')])
        receipts = []
        for count, request in enumerate([with_file, self.payload(text=phrase), self.payload(text=phrase)], 1):
            receipt = self.send(request)
            self.assertEqual((receipt['status'], receipt['transport'], receipt['request_id']),
                             ('submitted', 'terminal', request['request_id']))
            self.assertTrue(receipt.get('codex_terminal_turn_id'))
            self.wait_for(lambda: done(count))
            receipts.append(receipt)

        self.tmux('send-keys', '-l', '-t', self.pane, phrase)
        self.wait_for(lambda: f'› {phrase}' in self.screen().split('Worked for')[-1])
        # Native paste-burst detection can interpret an immediate Enter as a newline.
        time.sleep(.2)
        self.tmux('send-keys', '-t', self.pane, 'Enter')
        self.wait_for(lambda: done(4))
        output = subprocess.check_output([str(test_input.HGS), 'inspect', self.name], env=self.env, timeout=15)
        summary = json.loads(output)
        expected_receipt = json.loads((test_input.REPO / 'tests/fixtures/codex-terminal-attachment-receipt.json').read_bytes())
        first = receipts[0]
        expected_receipt.update(message_id=first['request_id'], run_id=self.run_id,
                                conversation_id=self.conversation_id, at=first['submitted_at'],
                                submitted_text=first['submitted_text'])
        expected_receipt['attachments'][0]['request_id'] = first['request_id']
        self.assertEqual(summary['attachment_messages'], [expected_receipt])
        projected, = summary['attachment_messages']
        card, = projected['attachments']
        fetched = subprocess.check_output([str(test_input.HGS), 'attachment', self.name,
            '--request', card['request_id'], '--index', str(card['index']),
            '--conversation', projected['conversation_id']], env=self.env, timeout=15)
        self.assertEqual(json.loads(fetched)['data_base64'], with_file['attachments'][0]['data_base64'])
        prompts = [event for event in summary['message_events'] if event['type'] == 'UserPromptSubmit']
        self.assertEqual([event['message_text'] for event in prompts],
                         [receipt['submitted_text'] for receipt in receipts] + [phrase])
        self.assertEqual([event.get('codex_terminal_request_id') for event in prompts],
                         [receipt['request_id'] for receipt in receipts] + [None])
        self.assertTrue(all(event['run_id'] == self.run_id
                            and event['conversation_id'] == self.conversation_id for event in prompts[:3]))
        self.assertEqual(native_inputs(), ['Previous fixture request',
                         *[receipt['submitted_text'] for receipt in receipts], phrase])

    def test_terminal_activity_does_not_bind_manual_prompt_after_missed_hook(self):
        if type(self) is not NativeCodexInput:
            self.skipTest('the hook receipt is independent of the composer variant')
        text = 'Manual input repeats an earlier original.'
        gate = self.root / 'drop-prompt-hook'
        gate.touch()
        receipt = self.send(self.payload(text=text))
        self.assertEqual((receipt['transport'], receipt['status']), ('terminal', 'submitted'))

        def payloads(kind):
            return [payload for line in Path(self.record['transcript']).read_bytes().splitlines(keepends=True)
                    if line.endswith(b'\n') and (payload := json.loads(line).get('payload', {})).get('type') == kind]

        def stopped_after_original():
            record = json.loads(self.record_path.read_bytes())
            return (len(payloads('user_message')) == 2
                    and record.get('recovery_success_at', 0) > receipt['submitted_at'])

        self.wait_for(stopped_after_original)
        record = json.loads(self.record_path.read_bytes())
        self.assertLess(record.get('input_seen_at', 0), receipt['submitted_at'])
        gate.unlink()
        self.tmux('send-keys', '-l', '-t', self.pane, text)
        self.wait_for(lambda: f'› {text}' in self.screen().split('Worked for')[-1])
        time.sleep(.2)
        self.tmux('send-keys', '-t', self.pane, 'Enter')
        self.wait_for(lambda: len(payloads('user_message')) == 3)
        output = subprocess.check_output([str(test_input.HGS), 'inspect', self.name], env=self.env, timeout=15)
        prompts = [event for event in json.loads(output)['message_events']
                   if event['type'] == 'UserPromptSubmit']
        self.assertEqual([event['message_text'] for event in prompts], [text])
        self.assertIsNone(prompts[0].get('codex_terminal_request_id'))
        first, second = [start['turn_id'] for start in payloads('task_started')]
        self.assertNotEqual(first, second)
        self.assertEqual(receipt['codex_terminal_turn_id'], first)

    def test_native_hook_turn_is_the_rollout_turn_of_the_input(self):
        # zerus-46l1q review R3-1 (the reviewer's probe): Codex's natural
        # UserPromptSubmit names the rollout turn around the exact input. Its
        # sender records no such identity, so a Codex send grants no person
        # authority; this pins the identity a future witness would join.
        if type(self) is not NativeCodexInput:
            self.skipTest('the identity does not depend on the composer variant')
        import test_claude_input_native as claude
        text = 'Review fixture: check a normal Codex input identity.'
        receipt = self.send(self.payload(text=text))
        self.assertEqual(receipt['status'], 'submitted')
        self.wait_for(lambda: 'Fixture turn complete.' in self.screen())
        hooks = [event for event in claude.identity_rows(self.hook_log) if event.get('prompt') == text]
        self.assertEqual(len(hooks), 1)
        self.assertTrue(claude.canonical_uuid(hooks[0].get('turn_id')))
        turn, matching = None, []
        for row in claude.identity_rows(Path(self.record['transcript'])):
            payload = row.get('payload', {})
            if row.get('type') == 'event_msg':
                if payload.get('type') in {'task_started', 'turn_started'}:
                    turn = payload.get('turn_id')
                elif payload.get('type') in {'task_complete', 'turn_complete', 'turn_aborted'}:
                    turn = None
            if (row.get('type') == 'response_item' and payload.get('role') == 'user'
                    and payload.get('content') == [{'type': 'input_text', 'text': text}]):
                matching.append(turn)
        self.assertEqual(matching, [hooks[0]['turn_id']])
        self.assertNotIn('native_input', receipt)


class NativeCodexMentionsV2Input(NativeCodexInput):
    native_features = 'mentions_v2=true\n'


@unittest.skipUnless(os.environ.get('HGS_CODEX_TEST_BIN'), 'Set HGS_CODEX_TEST_BIN for isolated native Codex startup')
class StartupFixture(test_pause.Harness):
    """Production launch/hooks/first send, with a keyless localhost model only."""
    def setUp(self):
        super().setUp()
        (self.bin / 'codex').unlink()
        (self.bin / 'codex').symlink_to(Path(os.environ['HGS_CODEX_TEST_BIN']).resolve())
        for key in list(self.env):
            if key.startswith(('OPENAI_', 'CODEX_', 'ANTHROPIC_', 'CLAUDE_')):
                self.env.pop(key, None)
        self.server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), questions.Provider)
        self.server.requests, self.server.release, self.server.questions = [], threading.Event(), []
        self.server.collaboration = False
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)
        self.addCleanup(self.server.release.set)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.native_home = self.root / '.codex'
        self.native_home.mkdir()
        (self.native_home / 'config.toml').write_text(
            'model="gpt-6.1-sol"\nmodel_provider="fixture"\ncheck_for_update_on_startup=false\n'
            '[features]\nplugins=false\nhooks=true\n'
            '[model_providers.fixture]\nname="Fixture"\nwire_api="responses"\n'
            f'base_url="http://127.0.0.1:{self.server.server_port}/v1"\n'
            '[projects.' + json.dumps(str(self.project)) + ']\ntrust_level="trusted"\n')
        self.env['CODEX_HOME'] = str(self.native_home)
        for key in ('XDG_CONFIG_HOME', 'XDG_DATA_HOME', 'XDG_CACHE_HOME', 'XDG_STATE_HOME'):
            directory = self.root / key.lower()
            directory.mkdir()
            self.env[key] = str(directory)

    def screen(self):
        return self.t('capture-pane', '-p', '-t', '=' + self.name + ':')

    def until(self, label, predicate):
        deadline = time.monotonic() + 20
        while time.monotonic() < deadline:
            result = predicate()
            if result:
                return result
            time.sleep(.1)
        self.fail(label + '\n' + self.screen())

    def turn_completed(self, text):
        # SessionStart or a previous Stop can still describe idle after Enter.
        # Require this exact provider request too; never resend to make it true.
        record = self.binding(self.name)
        return (any(row['texts'][-1:] == [text] for row in self.server.requests)
                and record.get('activity') == 'idle' and not record.get('expected_id'))

    def pause_settled_original(self):
        # SessionStart can publish idle before this turn's UserPromptSubmit.
        # Only these preflight refusals prove that pause sent no signal.
        name = self.name
        original = self.binding(name)
        fields = ('run_id', 'conversation_id', 'pid', 'process_start')
        identity = tuple(original.get(key) for key in fields)
        self.assertTrue(all(identity), 'The fixture must retain its original native binding')
        refusals = {
            f'hgs: {name}: activity changed while checking; retry pause',
            f'hgs: {name}: agent is busy or unconfirmed; wait for its answer before pausing',
        }
        deadline = time.monotonic() + 20  # Existing fixture command budget, not per retry.
        last = ''
        while True:
            current = self.binding(name)
            self.assertEqual(tuple(current.get(key) for key in fields), identity,
                             'The original changed while waiting to pause; never adopt another run')
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                self.fail('The original did not settle for pause within 20 s: ' + last)
            request = dict(request_id=str(uuid.uuid4()), action='pause',
                           expected_run_id=identity[0], expected_conversation_id=identity[1])
            result = subprocess.run([str(test_pause.HGS), 'session-action', name, '--json'], env=self.env,
                                    input=json.dumps(request), capture_output=True, text=True, timeout=remaining)
            if result.returncode != 0:
                self.fail(result.stdout + result.stderr)
            try:
                receipt = json.loads(result.stdout)
            except ValueError:
                self.fail('Pause returned no scoped receipt: ' + result.stdout + result.stderr)
            self.assertIsInstance(receipt, dict, 'Invalid pause receipt')
            self.assertEqual(tuple(receipt.get(key) for key in ('request_id', 'name', 'run_id', 'conversation_id')),
                             (request['request_id'], name, identity[0], identity[1]),
                             'Pause receipt does not match the captured original')
            if receipt.get('status') == 'completed':
                # Pause retains the original PID/birth in its saved record;
                # exit/paused metadata may change, but no replacement is accepted.
                current = self.binding(name)
                self.assertEqual(tuple(current.get(key) for key in fields), identity,
                                 'The original changed during a successful pause; never adopt another run')
                return result.stdout
            last = 'hgs: ' + str(receipt.get('error', ''))
            if receipt.get('status') != 'failed' or result.stderr or last not in refusals:
                self.fail(result.stdout + result.stderr)  # An uncertain effect is never retried.
            time.sleep(min(.1, max(0, deadline - time.monotonic())))

    def launch(self, trust=False):
        self.name = 'codex/p/startup'
        args = [] if trust else ['--dangerously-bypass-hook-trust']
        self.hgs('codex', 'p', '--new', '-n', 'startup', '-d', '--',
                 '--dangerously-bypass-approvals-and-sandbox', *args)
        self.run_id = self.until('The original supervisor must publish its binding',
                                 lambda: self.binding(self.name).get('run_id'))

    def inspect(self):
        return json.loads(self.hgs('inspect', self.name))

    def deliver_first(self):
        self.until('Fresh native composer must accept its first message',
                   lambda: self.inspect().get('first_message_can_send'))
        text = 'Synthetic first native message.'
        request = dict(request_id=str(uuid.uuid4()), expected_run_id=self.run_id,
                       expected_conversation_id='', text=text)
        argv = [str(test_pause.HGS), 'send', self.name, '--json']
        first = subprocess.run(argv, input=json.dumps(request), env=self.env,
                               text=True, capture_output=True, timeout=20)
        self.assertEqual(first.returncode, 0, first.stderr + '\n' + self.screen())
        self.until('The real hooks must confirm the first conversation and completed turn',
                   lambda: self.binding(self.name).get('conversation_id')
                   and self.turn_completed(text))
        record = self.binding(self.name)
        self.assertEqual(record['run_id'], self.run_id)
        self.assertTrue(record.get('transcript'))
        events = self.inspect()['events']
        self.assertTrue({'SessionStart', 'UserPromptSubmit', 'Stop'} <= {event['type'] for event in events})
        replay = subprocess.run(argv, input=json.dumps(request), env=self.env,
                                text=True, capture_output=True, timeout=20)
        self.assertEqual(replay.returncode, 0, replay.stderr)
        self.assertEqual(json.loads(first.stdout), json.loads(replay.stdout))
        self.assertEqual(sum(row['texts'][-1:] == [text] for row in self.server.requests), 1)

class NativeCodexStartup(StartupFixture):
    def test_fresh_native_launch_reaches_its_first_turn_through_the_real_hooks(self):
        self.launch()
        self.deliver_first()

    def test_explicit_native_hook_trust_then_first_turn(self):
        self.launch(trust=True)
        card = self.until('The native hook trust choice must stay explicit', lambda: next(
            (q for q in self.inspect().get('pending_questions', []) if q.get('source') == 'codex_hooks_trust'), None))
        self.assertFalse(self.inspect()['first_message_can_send'])
        self.assertEqual(self.server.requests, [])
        request = dict(request_id=str(uuid.uuid4()), expected_run_id=self.run_id,
                       expected_conversation_id='', question_id=card['question_id'],
                       expected_question_hash=card['question_hash'],
                       answers=[dict(question_id='hooks_trust', selected_option_ids=['trust'], text='')])
        result = subprocess.run([str(test_pause.HGS), 'answer', self.name, '--json'],
                                input=json.dumps(request), env=self.env, text=True,
                                capture_output=True, timeout=20)
        self.assertEqual(result.returncode, 0, result.stderr + '\n' + self.screen())
        self.assertEqual(json.loads(result.stdout)['status'], 'answered')
        self.deliver_first()

    def test_resumed_and_restored_hook_review_blocks_input_until_the_person_answers(self):
        def card():
            return next((q for q in self.inspect().get('pending_questions', [])
                         if q.get('source') == 'codex_hooks_trust'), None)

        def answer(question):
            record = self.binding(self.name)
            payload = dict(request_id=str(uuid.uuid4()), expected_run_id=record['run_id'],
                           expected_conversation_id=record.get('conversation_id') or '',
                           question_id=question['question_id'], expected_question_hash=question['question_hash'],
                           answers=[dict(question_id='hooks_trust', selected_option_ids=['trust'], text='')])
            result = subprocess.run([str(test_pause.HGS), 'answer', self.name, '--json'],
                                    input=json.dumps(payload), env=self.env, text=True,
                                    capture_output=True, timeout=20)
            self.assertEqual(result.returncode, 0, result.stderr + '\n' + self.screen())

        def message(text):
            record = self.binding(self.name)
            payload = dict(request_id=str(uuid.uuid4()), expected_run_id=record['run_id'],
                           expected_conversation_id=record['conversation_id'], text=text)
            return subprocess.run([str(test_pause.HGS), 'send', self.name, '--json'],
                                  input=json.dumps(payload), env=self.env, text=True,
                                  capture_output=True, timeout=20)

        self.launch(trust=True)
        initial = self.until('The initial native hook review must be explicit', card)
        answer(initial)
        self.deliver_first()
        conversation = self.binding(self.name)['conversation_id']
        hooks = self.native_home / 'hooks.json'
        original = hooks.read_bytes()
        stamp = hooks.stat().st_mtime_ns
        previous = self.binding(self.name)['run_id']
        self.pause_settled_original()
        self.hgs('resume', self.name, '-d')
        self.until('The unchanged resume must reach its native composer', lambda:
                   self.binding(self.name).get('run_id') != previous and '›' in self.screen()
                   and 'Hooks need review' not in self.screen()
                   and self.inspect().get('resume_message_can_send'))
        self.assertEqual((hooks.read_bytes(), hooks.stat().st_mtime_ns), (original, stamp))
        self.assertIsNone(card(), 'An unchanged registration must not request trust again')
        unchanged = 'Synthetic unchanged-hook resume.'
        result = message(unchanged)
        self.assertEqual(result.returncode, 0, result.stderr + '\n' + self.screen())
        self.until('The resumed turn must finish', lambda: self.turn_completed(unchanged))

        for mode in ('resume', 'restore'):
            with self.subTest(mode=mode):
                previous = self.binding(self.name)['run_id']
                self.pause_settled_original()
                # Change one of our fixture's existing definitions, not its
                # executable or trust state. Codex must request new consent.
                document = json.loads(hooks.read_text())
                document['hooks']['SessionStart'][0]['hooks'][0]['timeout'] += 1
                hooks.write_text(json.dumps(document, indent=2))
                options = []
                if mode == 'restore':
                    self.hgs('archive', self.name)
                    archived = next(json.loads(path.read_text())
                                    for path in (self.root / 'state/archives').glob('*.json')
                                    if json.loads(path.read_text()).get('name') == self.name)
                    options = ['--archive', archived['archive_id']]
                self.hgs('resume', self.name, *options, '-d')
                self.until('The new original run must be bound', lambda:
                           self.binding(self.name).get('run_id') not in (None, previous))
                review = self.until('The saved conversation must expose its real hook review', card)
                self.assertEqual(review['conversation_id'], conversation)
                self.assertEqual(review['run_id'], self.binding(self.name)['run_id'])
                self.assertNotEqual(review['question_hash'], initial['question_hash'])
                result = message('MUST NOT ENTER THE HOOK TRUST DIALOG')
                self.assertNotEqual(result.returncode, 0)
                self.assertIn('hook trust review', result.stderr)
                self.assertIn('› 1. Review hooks', self.screen())
                self.assertFalse(any('MUST NOT ENTER' in text
                                     for request in self.server.requests for text in request['texts']))
                answer(review)  # This fixture's explicit decision; never automatic trust.
                text = 'Synthetic after ' + mode + ' hook review.'
                result = message(text)
                self.assertEqual(result.returncode, 0, result.stderr + '\n' + self.screen())
                self.until('The original resumed conversation must complete its turn',
                           lambda: self.turn_completed(text))
                self.assertEqual(self.binding(self.name)['conversation_id'], conversation)
                self.assertEqual(sum(row['texts'][-1:] == [text] for row in self.server.requests), 1)

    def test_hook_review_pause_rechecks_each_original_after_preflight_refusals(self):
        real_run = subprocess.run
        refused, paused = {}, []
        errors = ('agent is busy or unconfirmed; wait for its answer before pausing',
                  'activity changed while checking; retry pause')

        def run(argv, *args, **kwargs):
            if argv == [str(test_pause.HGS), 'session-action', getattr(self, 'name', None), '--json']:
                request = json.loads(kwargs['input'])
                if request.get('action') != 'pause':
                    return real_run(argv, *args, **kwargs)
                original = self.binding(self.name)
                run_id = original['run_id']
                self.assertEqual(request['expected_run_id'], run_id)
                self.assertEqual(request['expected_conversation_id'], original['conversation_id'])
                count = refused.get(run_id, 0)
                if count < len(errors):
                    refused[run_id] = count + 1
                    # A scoped fixture preflight refusal: no native pause occurred.
                    receipt = dict(request_id=request['request_id'], name=self.name, run_id=run_id,
                                   conversation_id=original['conversation_id'], status='failed',
                                   error=f'{self.name}: {errors[count]}')
                    return subprocess.CompletedProcess(argv, 0, json.dumps(receipt), '')
                result = real_run(argv, *args, **kwargs)
                if result.returncode == 0 and json.loads(result.stdout).get('status') == 'completed':
                    paused.append(run_id)
                return result
            return real_run(argv, *args, **kwargs)

        with mock.patch.object(subprocess, 'run', side_effect=run):
            # Delegate every trust, send, resume, archive and scope assertion to
            # the original native contract. A missing retry at either call site fails.
            self.test_resumed_and_restored_hook_review_blocks_input_until_the_person_answers()
        self.assertEqual(len(refused), 3)
        self.assertEqual(list(refused.values()), [2, 2, 2])
        self.assertEqual(paused, list(refused))

    def untrusted(self, git=False):
        self.server.collaboration = False
        # A project config makes the ordinary folder a project in 0.167 too:
        # genuinely projectless directories no longer require folder consent.
        config = self.native_home / 'config.toml'
        config.write_text(config.read_text().split('[projects.', 1)[0])
        target = self.project
        (target / '.codex').mkdir()
        (target / '.codex/config.toml').write_text('# Synthetic project, no hooks or commands.\n')
        if git:
            subprocess.run(['git', 'init', '-q', str(target)], check=True, env=self.env)
            self.project = target / 'subdir'
            self.project.mkdir()
            (self.root / 'cfg/projects.local').write_text('p=' + str(self.project) + '\n')
        self.launch()
        card = self.until('The real folder trust choice must be answerable', lambda: next(
            (q for q in self.inspect().get('pending_questions', [])
             if q.get('source') == 'codex_folder_trust' and q.get('can_answer')), None))
        self.assertFalse(self.inspect()['first_message_can_send'])
        self.assertEqual(self.server.requests, [])
        self.assertNotIn('projects', tomllib.loads(config.read_text()))
        return card, target

    def folder_answer(self, card, choice):
        request = dict(request_id=str(uuid.uuid4()), expected_run_id=self.run_id,
                       expected_conversation_id='', question_id=card['question_id'],
                       expected_question_hash=card['question_hash'],
                       answers=[dict(question_id='trust', selected_option_ids=[f'trust_{choice}'], text='')])
        args = ['answer', self.name, '--json']
        # Harness.hgs intentionally accepts only argv; keep the real JSON
        # submission and its replay on subprocess stdin.
        def submit():
            result = subprocess.run([str(test_pause.HGS), *args], input=json.dumps(request), env=self.env,
                                    text=True, capture_output=True, timeout=20)
            # Quit can already have removed the pane; do not capture it while
            # evaluating the assertion's diagnostic on a successful answer.
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            return json.loads(result.stdout)
        receipt = submit()
        self.assertEqual(receipt['status'], 'answered')
        self.assertEqual(submit(), receipt)
        return receipt

    def test_explicit_native_folder_trust_then_first_turn(self):
        card, target = self.untrusted()
        self.assertEqual(card['questions'][0]['question'], 'Trust this folder?')
        self.folder_answer(card, 0)
        self.assertEqual(tomllib.loads((self.native_home / 'config.toml').read_text())['projects'][str(target)]['trust_level'], 'trusted')
        self.deliver_first()

    def test_explicit_native_git_subdirectory_trust_names_the_root(self):
        card, target = self.untrusted(git=True)
        self.assertEqual(card['questions'][0]['question'], 'Trust this Git repository?')
        self.assertIn(str(target), card['questions'][0]['options'][0]['description'])
        self.folder_answer(card, 0)
        projects = tomllib.loads((self.native_home / 'config.toml').read_text())['projects']
        self.assertEqual(projects[str(target)]['trust_level'], 'trusted')
        self.assertNotIn(str(self.project), projects)
        self.deliver_first()

    def test_explicit_native_folder_cancel_does_not_trust(self):
        card, _ = self.untrusted()
        cancel = card['questions'][0]['options'][1]['label']
        self.assertIn(cancel, ('Quit', 'Back to Agent Command Center'))
        self.folder_answer(card, 1)
        if cancel == 'Back to Agent Command Center':
            self.until('Back must show the live command center', lambda: 'Agent command center' in self.screen())
            record = self.binding(self.name)
            self.assertFalse(record.get('conversation_id'))
            os.kill(record['pid'], 0)
        self.assertNotIn('projects', tomllib.loads((self.native_home / 'config.toml').read_text()))
        self.assertEqual(self.server.requests, [])
