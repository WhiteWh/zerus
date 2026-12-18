"""`hgs [@host] watch --json`: the NDJSON event stream (watch-v1).

A private tmux socket, a scripted agent and a synthetic state folder only.
"""
import hashlib
import json
import os
import queue
import shutil
import sqlite3
import subprocess
import threading
import time
import unittest
import uuid

import test_input as fixtures

HGS = fixtures.HGS
VOLATILE = ('goal_observed_at',)


def steady(row):
    """A row without its observation timestamps."""
    row = {key: value for key, value in row.items() if key not in VOLATILE}
    if isinstance(row.get('process_work'), dict):
        row['process_work'] = {k: v for k, v in row['process_work'].items() if k != 'sampled_at'}
    return row


def spawn_watch(test, *args, executable=HGS, text=False):
    # A Watch can start the certified listing worker just like an ordinary
    # list. Let fixtures with lifetime custody wait for those helpers too.
    custody = getattr(test, 'custody', None)
    child = subprocess.Popen([str(executable), *args, 'watch', '--json'], env=test.env,
                             pass_fds=(custody.writer,) if custody is not None else (),
                             stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                             stderr=subprocess.PIPE, text=text)
    if worker := getattr(test, '_listing_worker', None):
        worker.watch_processes.append(child)
    return child


class Stream:
    """One running `hgs watch --json` and the frames it has written."""

    def __init__(self, test, *args, executable=HGS):
        self.test = test
        self.process = spawn_watch(test, *args, executable=executable, text=True)
        self.frames = queue.Queue()
        self.seen = []
        self.raw = []
        threading.Thread(target=self.read, daemon=True).start()
        test.addCleanup(self.stop)

    def read(self):
        for line in self.process.stdout:
            self.raw.append(line)
            self.frames.put(json.loads(line))
        self.frames.put(None)

    def next(self, predicate=lambda frame: True, timeout=10):
        deadline = time.monotonic() + timeout
        while True:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                self.test.fail(f'no matching frame within {timeout}s; seen {[f["t"] for f in self.seen]}')
            try:
                frame = self.frames.get(timeout=remaining)
            except queue.Empty:
                continue
            if frame is None:
                self.test.fail('the stream ended: ' + self.process.stderr.read())
            self.seen.append(frame)
            if predicate(frame):
                return frame

    def quiet(self, predicate, seconds):
        """Fails if a matching frame arrives within `seconds`."""
        deadline = time.monotonic() + seconds
        while (remaining := deadline - time.monotonic()) > 0:
            try:
                frame = self.frames.get(timeout=remaining)
            except queue.Empty:
                return
            if frame is None:
                return
            self.seen.append(frame)
            self.test.assertFalse(predicate(frame), frame)

    def send(self, **operation):
        self.process.stdin.write(json.dumps(operation) + '\n')
        self.process.stdin.flush()

    def close(self, timeout=5):
        self.process.stdin.close()
        return self.process.wait(timeout=timeout)

    def stop(self):
        if self.process.poll() is None:
            self.process.kill()
            self.process.wait(timeout=5)
        for stream in (self.process.stdout, self.process.stderr, self.process.stdin):
            if stream and not stream.closed:
                stream.close()


@unittest.skipUnless(fixtures.TMUX, 'private tmux fixture requires tmux')
class WatchStream(unittest.TestCase):
    setUp = fixtures.InputTransport.setUp
    tearDown = fixtures.InputTransport.tearDown
    script = fixtures.InputTransport.script
    tmux = fixtures.InputTransport.tmux
    wait_for = fixtures.InputTransport.wait_for
    write_record = fixtures.InputTransport.write_record

    def key(self):
        return 'run:' + self.run_id

    def session(self):
        return dict(name=self.name, run_id=self.run_id, conversation_id=self.conversation_id)

    def listing(self):
        result = subprocess.run([str(HGS), 'ls', '--json', '--local', '--no-archives'], env=self.env,
                                text=True, capture_output=True, timeout=10)
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads(result.stdout)

    def journal(self, kind, name=None, **fields):
        """Appends one Activity row as a hook would; returns its seq."""
        payload = dict(type=kind, at=time.time(), agent_id='', tool='', detail='')
        payload.update(fields)
        db = sqlite3.connect(self.state / 'events.sqlite3')
        with db:
            db.execute('CREATE TABLE IF NOT EXISTS events (seq INTEGER PRIMARY KEY, name TEXT, conversation TEXT, payload TEXT)')
            cursor = db.execute('INSERT INTO events(name, conversation, payload) VALUES (?, ?, ?)',
                                (name or self.name, self.conversation_id, json.dumps(payload)))
            seq = cursor.lastrowid
        db.close()
        return seq

    def inspect_events(self, after):
        result = subprocess.run([str(HGS), 'inspect', self.name, '--after', str(after), '--skip-processes'],
                                env=self.env, text=True, capture_output=True, timeout=10)
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads(result.stdout)['events']

    def start(self):
        stream = Stream(self)
        hello = stream.next()
        snapshot = stream.next(lambda f: f['t'] == 'snapshot' and f['topic'] == 'catalog' and f['last'])
        meta = stream.next(lambda f: f['t'] == 'snapshot' and f['topic'] == 'catalog.meta')
        return stream, hello, snapshot, meta

    def test_dashboard_metrics_share_the_catalog_stream_and_stop_on_release(self):
        stream, _, _, _ = self.start()

        def fast(frame):
            return (frame.get('topic') == 'catalog.meta'
                    and frame['value']['metrics'].get('dashboard_interval_ms') == 2000)

        sub = dict(topic='catalog.meta', interval_ms=2000)
        stream.send(op='subscribe', **sub)
        first = stream.next(fast, timeout=5)
        second = stream.next(fast, timeout=5)
        self.assertGreater(second['value']['metrics']['sampled_at'], first['value']['metrics']['sampled_at'])
        self.assertEqual(sum(f.get('topic') == 'catalog' and f['t'] == 'snapshot' and f['last']
                             for f in stream.seen), 1)
        stream.send(op='subscribe', refresh=True, **sub)
        stream.next(fast, timeout=5)
        stream.send(op='unsubscribe', **sub)
        stream.send(op='ping', id='released')
        stream.next(lambda f: f['t'] == 'pong' and f['id'] == 'released')
        stream.quiet(fast, 2.6)

    def test_hello_catalog_snapshot_and_meta_match_the_listing_then_eof_ends_the_stream(self):
        stream, hello, snapshot, meta = self.start()
        self.assertEqual((hello['v'], hello['t'], hello['seq']), (1, 'hello', 1))
        self.assertEqual(hello['host'], 'test')
        self.assertEqual((hello['heartbeat_ms'], hello['max_frame_bytes']), (10000, 1048576))
        self.assertEqual(hello['topics'], ['catalog', 'catalog.meta', 'activity', 'git', 'processes', 'tasks', 'organization', 'team', 'organization.drive_folders'])
        self.assertEqual(hello['limits']['activity_subscriptions'], 16)
        self.assertEqual(hello['limits']['git_subscriptions'], 64)
        self.assertEqual(hello['limits']['processes_subscriptions'], 16)
        self.assertEqual(hello['limits']['tasks_subscriptions'], 8)
        uuid.UUID(hello['stream'])
        self.assertEqual([frame['seq'] for frame in stream.seen], list(range(1, len(stream.seen) + 1)))
        self.assertTrue(all(frame['v'] == 1 for frame in stream.seen))
        self.assertEqual(snapshot['page'], 0)
        listing = self.listing()
        rows = {item['key']: item['row'] for item in snapshot['items']}
        self.assertEqual(set(rows), {self.key()})
        expected = next(row for row in listing['sessions'] if row['name'] == self.name)
        self.assert_listing_row(stream, rows[self.key()], expected)
        self.assertNotIn('sessions', meta['value'])
        self.assertEqual(set(meta['value']), (set(listing) - {'sessions'}) | {'ended_launches'})
        self.assertEqual(meta['value']['ended_launches'], listing.get('ended_launches', []))
        self.assertEqual(meta['value']['host'], 'test')
        self.assertTrue(all(len(line.encode()) <= 1 << 20 for line in stream.raw))
        started = time.monotonic()
        self.assertEqual(stream.close(), 0)
        self.assertLess(time.monotonic() - started, 3)
        self.assertEqual(stream.process.stderr.read(), '')

    def test_a_damaged_binding_is_named_in_meta_without_hiding_the_healthy_catalog(self):
        damaged = self.state / (hashlib.sha256(b'claude/example/damaged').hexdigest() + '.json')
        damaged.touch(mode=0o600)
        damaged.write_bytes(b'{"damaged":')
        shared = self.state / 'read-marks.json'
        shared.write_text(json.dumps({'sessions': {}}))
        originals = {path: path.read_bytes() for path in (damaged, shared)}
        stream, _, snapshot, meta = self.start()
        rows = {item['key']: item['row'] for item in snapshot['items']}
        self.assertEqual(set(rows), {self.key()})
        self.assertEqual(rows[self.key()]['name'], self.name)
        self.assertEqual(meta['value']['session_issues'], [{'file': damaged.name, 'code': 'invalid_json'}])
        self.assertEqual(stream.close(), 0)
        self.assertIn(damaged.name, stream.process.stderr.read())
        self.assertEqual({path: path.read_bytes() for path in originals}, originals)

    def test_launch_identity_is_additive_and_empty_results_advertise_support(self):
        launch = str(uuid.uuid4())
        self.record['launch_id'] = launch
        self.write_record()
        stream, _, snapshot, meta = self.start()
        row = next(item['row'] for item in snapshot['items'] if item['key'] == self.key())
        self.assertEqual(row['launch_id'], launch)
        self.assertEqual(meta['value']['ended_launches'], [])
        self.assertEqual(stream.close(), 0)

    def test_binding_changes_and_a_rename_are_upserts_on_the_run_key(self):
        stream, *_ = self.start()
        self.record.update(phase='working', activity='busy', prompt='Synthetic request', last_event_at=time.time())
        self.write_record()
        delta = stream.next(lambda f: f['t'] == 'delta' and any(
            item['key'] == self.key() and item['row'].get('prompt') == 'Synthetic request' for item in f['upsert']), timeout=8)
        self.assertEqual(delta['topic'], 'catalog')
        self.assertEqual(delta['remove'], [])
        renamed = 'codex/input-test/renamed'
        result = subprocess.run([str(HGS), 'rename', self.name, renamed], env=self.env,
                                text=True, capture_output=True, timeout=10)
        self.assertEqual(result.returncode, 0, result.stderr)
        delta = stream.next(lambda f: f['t'] == 'delta' and any(
            item['key'] == self.key() and item['row']['name'] == renamed for item in f['upsert']), timeout=8)
        self.assertEqual(delta['remove'], [])
        # Let the rename settle; then observation timestamps alone, which
        # change on every listing, produce no delta across a safety listing.
        stream.quiet(lambda f: False, 1.5)
        stream.quiet(lambda f: f['t'] == 'delta', 6)
        self.assertEqual(stream.close(), 0)

    def test_slow_rename_keeps_the_activity_cursor(self):
        self.check_slow_rename(False)

    def test_resubscribe_during_slow_rename_waits_for_the_pinned_run(self):
        self.check_slow_rename(True)

    def check_slow_rename(self, resubscribe):
        self.record.update(phase='working', activity='busy', last_event_at=time.time())
        self.write_record()
        first = self.journal('UserPromptSubmit', detail='before rename')
        stream, *_ = self.start()
        stream.send(op='subscribe', topic='activity', session=self.session())
        stream.next(lambda f: f['t'] == 'state')
        # Hold the catalog worker past the busy Activity refresh. The old
        # label is now gone but the client still knows only that label.
        script = (self.bin / 'tmux').read_text()
        marker = self.root / 'delayed'
        self.script('tmux', script.replace('exec ', (
            f'if test "$1" = list-sessions && [ ! -e "{marker}" ]; then '
            f'touch "{marker}"; sleep 3; fi\nexec ')))
        renamed = 'codex/input-test/renamed'
        result = subprocess.run([str(HGS), 'rename', self.name, renamed], env=self.env,
                                text=True, capture_output=True, timeout=10)
        self.assertEqual(result.returncode, 0, result.stderr)
        last = self.journal('Stop', detail='during rename')
        if resubscribe:
            stream.send(op='subscribe', topic='activity', session=self.session(), after=first)
        state = stream.next(lambda f: f['t'] == 'state' and f['value'].get('name') == renamed)
        self.assertTrue(marker.exists())
        if not any(f['t'] == 'events' and f.get('cursor') == last for f in stream.seen):
            stream.next(lambda f: f['t'] == 'events' and f['cursor'] == last)
        self.assertEqual(state['value']['run_id'], self.run_id)
        self.assertTrue(any(f['t'] == 'delta' and not f['remove'] and any(
            x['key'] == self.key() and x['row']['name'] == renamed for x in f['upsert']) for f in stream.seen))
        self.assertFalse(any(f['t'] in ('error', 'gap', 'replace') or
                             f['t'] == 'state' and not f['value'].get('tracked') for f in stream.seen))
        self.assertEqual([e['seq'] for f in stream.seen if f['t'] == 'events'
                          for e in f['events']], [first, last])
        self.assertEqual(stream.close(), 0)

    def test_internal_recovery_fields_stay_selected_only_across_catalog_updates(self):
        keys = ('recovery_user_text', 'recovery_user_at', 'recovery_success_at',
                'recovery_cancel_at', 'keep_warm_prompt_at')
        self.record.update(dict(zip(keys, ['Exact recovery evidence\nКириллица', 1, 2, 3, 4])))
        self.write_record()
        stream, _, snapshot, _ = self.start()
        row = next(item['row'] for item in snapshot['items'] if item['key'] == self.key())
        self.assertFalse(set(keys) & row.keys())
        self.record.update(prompt='Public change', recovery_user_text='Later exact recovery input')
        self.write_record()
        original = self.record_path.read_bytes()
        delta = stream.next(lambda frame: frame['t'] == 'delta' and any(
            item['key'] == self.key() and item['row'].get('prompt') == 'Public change'
            for item in frame['upsert']), timeout=8)
        row = next(item['row'] for item in delta['upsert'] if item['key'] == self.key())
        self.assertFalse(set(keys) & row.keys())
        selected = subprocess.run([str(HGS), 'inspect', self.name, '--skip-processes'],
                                  env=self.env, capture_output=True, text=True, timeout=10)
        self.assertEqual(selected.returncode, 0, selected.stderr)
        selected = json.loads(selected.stdout)
        self.assertEqual({key: selected[key] for key in keys},
                         {key: self.record[key] for key in keys})
        self.assertEqual(stream.close(), 0)
        self.assertEqual(self.record_path.read_bytes(), original)

    def test_live_model_choices_stay_in_selected_details_across_catalog_updates(self):
        # Compare the watch with the small canonical compatibility listing;
        # indexed readiness has its own control, not a startup race here.
        directory = self.state/'listing-metadata'
        directory.mkdir(exist_ok=True)
        disabled = directory/'disabled'
        disabled.write_text('1\n')
        disabled.chmod(0o600)
        home = self.root/'.codex'
        home.mkdir(exist_ok=True)
        cache = home/'models_cache.json'
        models = [dict(slug='fixture-a', display_name='Fixture A',
                       supported_reasoning_levels=[dict(effort='high')]),
                  dict(slug='fixture-b', display_name='Fixture B',
                       supported_reasoning_levels=[dict(effort='low'), dict(effort='high')])]
        cache.write_text(json.dumps(dict(models=models)))
        self.record.update(model='fixture-a', effort='high')
        self.write_record()

        def details():
            result = subprocess.run([str(HGS), 'inspect', self.name, '--skip-processes'],
                                    env=self.env, capture_output=True, text=True, timeout=10)
            self.assertEqual(result.returncode, 0, result.stderr)
            return json.loads(result.stdout)

        def choices(raw):
            return [dict(id=row['slug'], label=row['display_name'],
                         effort_options=[value['effort'] for value in row['supported_reasoning_levels']])
                    for row in raw]

        selected = details()
        self.assertEqual(selected['model_options'], choices(models))
        stream, _, snapshot, _ = self.start()
        row = next(item['row'] for item in snapshot['items'] if item['key'] == self.key())
        self.assertNotIn('model_options', row)
        self.assert_listing_row(stream, row, self.listed_row())
        models.append(dict(slug='fixture-c', display_name='Fixture C',
                           supported_reasoning_levels=[dict(effort='high')]))
        cache.write_text(json.dumps(dict(models=models)))
        self.record['prompt'] = 'Model catalog changed'
        self.write_record()
        original = self.record_path.read_bytes()
        delta = stream.next(lambda frame: frame['t'] == 'delta' and any(
            item['key'] == self.key() and item['row'].get('prompt') == 'Model catalog changed'
            for item in frame['upsert']), timeout=8)
        row = next(item['row'] for item in delta['upsert'] if item['key'] == self.key())
        self.assertNotIn('model_options', row)
        self.assert_listing_row(stream, row, self.listed_row())
        current = details()
        self.assertEqual(current['model_options'], choices(models))
        for key in ('model', 'effort', 'effort_options', 'settings_change_supported',
                    'settings_change_reason', 'settings_apply_when', 'allowed_actions', 'reply_id'):
            self.assertEqual(current.get(key), selected.get(key), key)
        self.assertEqual(stream.close(), 0)
        self.assertEqual(self.record_path.read_bytes(), original)

    def listed_row(self):
        return next(row for row in self.listing()['sessions'] if row['name'] == self.name)

    def assert_listing_row(self, stream, row, expected):
        # A cold Watch may publish before Git. Check the entire first row,
        # then require the very next catalog update to complete that same key.
        if row['git_metadata_state'] == 'unavailable' and expected['git_metadata_state'] != 'unavailable':
            pending = dict(expected, git_metadata_state='unavailable', git_root='', git_branch='',
                           git_worktree=False, git_worktree_name='', git_detached=False, git_common_dir='')
            self.assertEqual(steady(row), steady(pending))
            cursor = next(f['cursor'] for f in reversed(stream.seen) if f.get('topic') == 'catalog')
            delta = stream.next(lambda f: f.get('topic') == 'catalog')
            self.assertEqual((delta['t'], delta['cursor'], delta['remove']), ('delta', cursor + 1, []))
            item, = delta['upsert']
            self.assertEqual(item['key'], self.key())
            row = item['row']
        self.assertEqual(steady(row), steady(expected))

    def upserted(self, predicate, timeout):
        """The row of the first delta that upserts this session as `predicate` wants."""
        delta = self.stream.next(lambda f: f['t'] == 'delta' and any(
            item['key'] == self.key() and predicate(item['row']) for item in f['upsert']), timeout=timeout)
        return next(item['row'] for item in delta['upsert'] if item['key'] == self.key())

    def test_a_changed_binding_or_journal_row_derives_the_row_the_listing_shows(self):
        # Between whole listings (every 5 s) only the changed session's row is
        # derived again, through the listing's own steps.
        self.stream, *_ = self.start()
        self.record.update(prompt='Derived request', last_event_at=time.time())
        self.write_record()
        row = self.upserted(lambda row: row.get('prompt') == 'Derived request', timeout=4)
        self.assert_listing_row(self.stream, row, self.listed_row())
        # The read-only listing leaves a missing journal alone. Its first
        # commit must update the catalog, even if the watch opens the journal
        # after that commit and observes no further version change.
        self.assertFalse((self.state / 'events.sqlite3').exists())
        for detail in ('First reply creates the journal', 'Next reply updates the open journal'):
            with self.subTest(detail=detail):
                reply = self.journal('Stop', detail=detail)
                row = self.upserted(
                    lambda row: str(row.get('reply_id', '')).startswith(f'{reply}:'),
                    timeout=4,
                )
                self.assert_listing_row(self.stream, row, self.listed_row())
        self.assertEqual(self.stream.close(), 0)

    def test_a_session_killed_in_tmux_is_noticed_without_any_file_change(self):
        self.stream, *_ = self.start()
        self.tmux('kill-session', '-t', '=' + self.name)
        # The probe sees the terminal change within 5 s and lists it whole.
        row = self.upserted(lambda row: row.get('state') == 'stopped', timeout=8)
        self.assert_listing_row(self.stream, row, self.listed_row())
        self.assertEqual(self.stream.close(), 0)

    def test_a_forgotten_session_is_removed_with_its_reason_and_ends_its_subscription(self):
        stream, *_ = self.start()
        stream.send(op='subscribe', topic='activity', session=self.session())
        stream.next(lambda f: f['t'] == 'state')
        result = subprocess.run([str(HGS), 'kill', self.name], env=self.env, text=True,
                                capture_output=True, timeout=10)
        self.assertEqual(result.returncode, 0, result.stderr)
        delta = stream.next(lambda f: f['t'] == 'delta' and f['remove'], timeout=10)
        self.assertEqual(delta['remove'], [dict(key=self.key(), reason='forgotten')])
        ended = stream.next(lambda f: f['t'] == 'error')
        self.assertEqual((ended['code'], ended['topic'], ended['key'], ended['fatal']),
                         ('subscription_ended', 'activity', self.key(), False))
        self.assertIn('forgotten', ended['message'])
        self.assertEqual(stream.close(), 0)

    def test_activity_streams_new_journal_rows_and_summaries_until_unsubscribed(self):
        first = self.journal('UserPromptSubmit', detail='Synthetic prompt')
        stream, *_ = self.start()
        stream.send(op='subscribe', topic='activity', session=self.session())
        initial = stream.next(lambda f: f['t'] == 'events')
        self.assertEqual((initial['topic'], initial['key'], initial['cursor']), ('activity', self.key(), first))
        self.assertEqual(initial['events'], self.inspect_events(0)[-len(initial['events']):])
        state = stream.next(lambda f: f['t'] == 'state')
        self.assertEqual((state['topic'], state['key'], state['rev']), ('activity', self.key(), 1))
        self.assertEqual(state['value']['name'], self.name)
        for section in ('events', 'processes', 'cursor'):
            self.assertNotIn(section, state['value'])
        reply = self.journal('Stop', detail='Synthetic reply')
        events = stream.next(lambda f: f['t'] == 'events' and f['cursor'] == reply, timeout=5)
        self.assertEqual(events['events'], self.inspect_events(first))
        self.assertEqual([event['seq'] for event in events['events']], [reply])
        stream.send(op='ping', id='after-reply')
        self.assertEqual(stream.next(lambda f: f['t'] == 'pong')['id'], 'after-reply')
        stream.send(op='unsubscribe', topic='activity', session=self.session())
        stream.send(op='ping', id='unsubscribed')
        stream.next(lambda f: f['t'] == 'pong' and f['id'] == 'unsubscribed')
        self.journal('Stop', detail='Unwatched reply')
        stream.quiet(lambda f: f['t'] in ('events', 'state'), 2)
        self.assertEqual(stream.close(), 0)

    def transcript_line(self, text, phase='commentary', at='2026-10-27T12:00:00Z'):
        return json.dumps(dict(type='response_item', timestamp=at, payload=dict(
            type='message', role='assistant', phase=phase, content=[dict(type='output_text', text=text)]))) + '\n'

    def test_messages_between_tools_stream_as_event_frames_from_the_transcript(self):
        transcript = (self.root / f'rollout-{self.conversation_id}.jsonl').resolve()
        transcript.write_text(json.dumps(dict(type='session_meta', payload=dict(id=self.conversation_id))) + '\n'
                              + self.transcript_line('Before the stream.'))
        self.record.update(transcript=str(transcript))
        self.write_record()
        stream, *_ = self.start()
        stream.send(op='subscribe', topic='activity', session=self.session())
        state = stream.next(lambda f: f['t'] == 'state')
        self.assertEqual([m['detail'] for m in state['value']['provider_messages']], ['Before the stream.'])
        with transcript.open('a') as file:
            file.write(self.transcript_line('Checking the deployment.', at='2026-10-27T12:00:05Z'))
        started = time.monotonic()
        event = stream.next(lambda f: f['t'] == 'event', timeout=5)
        self.assertLess(time.monotonic() - started, 2)
        self.assertEqual((event['topic'], event['key'], event['rev']), ('activity', self.key(), 1))
        inspected = subprocess.run([str(HGS), 'inspect', self.name, '--skip-processes'], env=self.env,
                                   text=True, capture_output=True, timeout=10)
        self.assertEqual(inspected.returncode, 0, inspected.stderr)
        listed = json.loads(inspected.stdout)['provider_messages']
        self.assertEqual(event['event'], listed[-1])
        self.assertEqual(event['event']['detail'], 'Checking the deployment.')
        self.assertEqual(event['id'], f"AgentMessage@{event['event']['at']}#"
                         + hashlib.sha256(b'Checking the deployment.').hexdigest()[:16])
        # Private reasoning and a repeat of the same message send nothing.
        with transcript.open('a') as file:
            file.write(self.transcript_line('PRIVATE_REASONING', phase='analysis'))
            file.write(self.transcript_line('Checking the deployment.', at='2026-10-27T12:00:06Z'))
        stream.quiet(lambda f: f['t'] == 'event', 1.5)
        self.assertNotIn('PRIVATE_REASONING', ''.join(stream.raw))
        self.assertEqual(stream.close(), 0)

    def test_activity_backfills_large_tool_outputs_and_keeps_replies_on_reconnect(self):
        transcript = (self.root / f'rollout-{self.conversation_id}.jsonl').resolve()
        header = json.dumps(dict(type='session_meta', payload=dict(id=self.conversation_id))) + '\n'
        image = '{"type":"response_item","payload":{"type":"custom_tool_call_output","output":"'
        image += 'PRIVATE_IMAGE' + 'x' * (17 * 1024 * 1024) + '"}}\n'
        with transcript.open('w') as file:
            file.write(header + self.transcript_line('Earlier commentary.'))
            file.write(image)
            file.write(self.transcript_line('Later commentary.', at='2026-10-27T12:01:00Z'))
        self.record.update(transcript=str(transcript))
        self.write_record()

        def subscribe():
            stream, *_ = self.start()
            stream.send(op='subscribe', topic='activity', session=self.session())
            return stream, stream.next(lambda f: f['t'] == 'state')['value']

        def details(state):
            return [row['detail'] for row in state['provider_messages']]

        stream, initial = subscribe()
        self.assertTrue(initial['provider_window']['partial'])
        self.assertEqual(details(initial), ['Later commentary.'])
        complete = stream.next(lambda f: f['t'] == 'state' and not f['value']['provider_window']['partial'])['value']
        self.assertEqual(details(complete), ['Earlier commentary.', 'Later commentary.'])
        with transcript.open('a') as file:
            file.write(self.transcript_line('Live commentary.', at='2026-10-27T12:02:00Z'))
        live = stream.next(lambda f: f['t'] == 'event')['event']
        self.assertEqual(live['detail'], 'Live commentary.')
        with transcript.open('a') as file:
            file.write(image)
            file.write(self.transcript_line('After the burst.', at='2026-10-27T12:03:00Z'))
        # Even the first partial refresh keeps indexed replies. A live-only
        # row inside the gap is recovered once the background page lands.
        def has_burst(frame):
            if frame['t'] != 'state':
                return False
            rows = details(frame['value'])
            self.assertEqual(rows[:2], details(complete))
            return rows[-1] == 'After the burst.' and not frame['value']['provider_window']['partial']

        finished = stream.next(has_burst, timeout=15)['value']
        expected = details(complete) + ['Live commentary.', 'After the burst.']
        self.assertEqual(details(finished), expected)
        self.assertIn(live, finished['provider_messages'])
        self.assertNotIn('PRIVATE_IMAGE', ''.join(stream.raw))
        self.assertEqual(stream.close(), 0)
        again, reopened = subscribe()
        self.assertEqual(details(reopened), expected)
        self.assertEqual(initial['provider_window']['generation'], reopened['provider_window']['generation'])
        self.assertEqual(again.close(), 0)

    def test_processes_state_matches_inspect_and_follows_the_binding(self):
        stream, *_ = self.start()
        stream.send(op='subscribe', topic='processes', session=self.session())
        state = stream.next(lambda f: f['t'] == 'state' and f['topic'] == 'processes', timeout=10)
        self.assertEqual((state['key'], state['rev']), (self.key(), 1))
        inspected = subprocess.run([str(HGS), 'inspect', self.name], env=self.env, text=True, capture_output=True, timeout=10)
        self.assertEqual(inspected.returncode, 0, inspected.stderr)
        inspection = json.loads(inspected.stdout)
        def steady_value(value):
            return {key: {k: v for k, v in value[key].items() if k != 'sampled_at'} for key in ('processes', 'process_work')}
        self.assertEqual(set(state['value']), {'processes', 'process_work'})
        self.assertEqual(steady_value(state['value']), steady_value(inspection))
        # A pre-extension client can still resubscribe to recover its first state.
        stream.send(op='subscribe', topic='processes', session=self.session())
        again = stream.next(lambda f: f['t'] == 'state' and f['topic'] == 'processes', timeout=10)
        self.assertEqual(again['rev'], 1)
        # Reconfigure and refresh this subscription without dropping the last
        # inventory or resetting its revision. Older servers reset and resend 1.
        stream.send(op='subscribe', topic='processes', session=self.session(),
                    interval_ms=2500, refresh=True)
        stream.send(op='ping', id='processes-configured')
        stream.next(lambda f: f['t'] == 'pong' and f['id'] == 'processes-configured')
        stream.quiet(lambda f: f['t'] == 'state' and f['topic'] == 'processes' and f['rev'] == 1, 1.25)
        # A recorded background job in the binding is read again and sent.
        self.record['shell_jobs'] = {'job-1': dict(id='job-1', status='running', background=True, observed=True,
                                                   run_id=self.run_id, command='sleep 600', started_at=time.time(), source='hooks')}
        self.record.update(activity='idle', phase='idle', last_event_at=time.time())
        self.write_record()
        changed = stream.next(lambda f: f['t'] == 'state' and f['topic'] == 'processes' and f['rev'] == 2, timeout=10)
        inspected = json.loads(subprocess.run([str(HGS), 'inspect', self.name], env=self.env, text=True,
                                              capture_output=True, timeout=10).stdout)
        self.assertEqual(steady_value(changed['value']), steady_value(inspected))
        stream.send(op='unsubscribe', topic='processes', session=self.session())
        stream.send(op='ping', id='unsubscribed')
        stream.next(lambda f: f['t'] == 'pong' and f['id'] == 'unsubscribed')
        self.record['shell_jobs'] = {}
        self.write_record()
        stream.quiet(lambda f: f['t'] == 'state' and f['topic'] == 'processes', 3)
        self.assertEqual(stream.close(), 0)

    def task(self, *args, text=None):
        result = subprocess.run([str(HGS), 'task', *args], input=text, env=self.env, text=True,
                                capture_output=True, timeout=30)
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads(result.stdout)

    def tasks_snapshot(self, stream, predicate=lambda value: True, timeout=10):
        """The items and last-page value of the next whole tasks snapshot."""
        items = []
        while True:
            frame = stream.next(lambda f: f['t'] == 'snapshot' and f['topic'] == 'tasks', timeout=timeout)
            if frame['page'] == 0:
                items = []
            items += frame['items']
            if frame['last'] and predicate(frame['value']):
                return frame['key'], items, frame['value']

    def test_a_project_task_list_streams_as_whole_snapshots_with_a_digest(self):
        catalog = {"projects": [{"id": "project-1", "name": "orchard", "color": "#123456", "folders": [], "sessions": []}]}
        result = subprocess.run([str(HGS), 'swarm', 'initialize'], input=json.dumps(catalog), env=self.env,
                                text=True, capture_output=True, timeout=30)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.task('add', '--project', 'orchard', text='First synthetic task')
        stream, *_ = self.start()
        stream.send(op='subscribe', topic='tasks', project='project-1')
        key, items, value = self.tasks_snapshot(stream)
        listed = self.task('list', '--project', 'project-1')
        self.assertEqual(key, 'project-1')
        self.assertEqual(items, listed['tasks'])
        self.assertEqual((value['project'], value['damaged']), (listed['project'], listed['damaged']))
        self.assertRegex(value['digest'], '^[0-9a-f]{64}$')
        # A new task changes the store: the whole list again, with a new digest.
        self.task('add', '--project', 'orchard', text='Second synthetic task')
        _, items, changed = self.tasks_snapshot(stream, lambda v: v['digest'] != value['digest'], timeout=10)
        self.assertEqual(items, self.task('list', '--project', 'project-1')['tasks'])
        self.assertEqual(len(items), 2)
        # An unknown project is a non-fatal error of its key.
        stream.send(op='subscribe', topic='tasks', project='no-such-project')
        error = stream.next(lambda f: f['t'] == 'error' and f.get('topic') == 'tasks')
        self.assertEqual((error['code'], error['key'], error['fatal']), ('tasks_failed', 'no-such-project', False))
        stream.send(op='subscribe', topic='tasks')
        self.assertEqual(stream.next(lambda f: f['t'] == 'error' and f['code'] == 'bad_request')['topic'], 'tasks')
        stream.send(op='unsubscribe', topic='tasks', project='project-1')
        stream.send(op='ping', id='unsubscribed')
        stream.next(lambda f: f['t'] == 'pong' and f['id'] == 'unsubscribed')
        self.task('add', '--project', 'orchard', text='Unwatched task')
        stream.quiet(lambda f: f['t'] == 'snapshot' and f['topic'] == 'tasks', 3)
        self.assertEqual(stream.close(), 0)

    def team_store(self, *rows):
        """A team store with these heads, written as hgs writes it (rollback journal)."""
        path = self.state / 'teams' / 'teams.sqlite3'
        path.parent.mkdir(exist_ok=True)
        with sqlite3.connect(path) as db:
            db.execute('PRAGMA journal_mode=DELETE')
            db.execute('CREATE TABLE IF NOT EXISTS teams(id TEXT PRIMARY KEY,revision INTEGER NOT NULL,status TEXT NOT NULL,'
                       'updated REAL NOT NULL,payload TEXT NOT NULL)')
            db.execute('DELETE FROM teams')
            for team_id, revision, status in rows:
                payload = json.dumps(dict(id=team_id, name='Team ' + team_id, lead='lead'))
                db.execute('INSERT INTO teams VALUES(?,?,?,?,?)', (team_id, revision, status, time.time(), payload))
        return path

    def test_team_heads_stream_as_rows_and_a_raised_revision_is_a_delta(self):
        # Task 8: the client reads a team again only when its revision moved.
        self.team_store(('t-one', 3, 'running'), ('t-two', 1, 'planning'))
        stream, hello, *_ = self.start()
        self.assertIn('team', hello['topics'])
        stream.send(op='subscribe', topic='team')
        snapshot = stream.next(lambda f: f['t'] == 'snapshot' and f['topic'] == 'team')
        self.assertTrue(snapshot['last'])
        rows = {item['key']: item['row'] for item in snapshot['items']}
        self.assertEqual(set(rows), {'team:t-one', 'team:t-two', 'teams'})
        self.assertEqual((rows['team:t-one']['revision'], rows['team:t-one']['status'], rows['team:t-one']['name']), (3, 'running', 'Team t-one'))
        self.assertEqual(rows['teams'], dict(count=2, truncated=False))
        # A change raises a revision; the other team stays out of the delta.
        self.team_store(('t-one', 4, 'paused'), ('t-two', 1, 'planning'))
        delta = stream.next(lambda f: f['t'] == 'delta' and f['topic'] == 'team', timeout=10)
        changed = {item['key']: item['row'] for item in delta['upsert']}
        self.assertEqual((changed['team:t-one']['revision'], changed['team:t-one']['status']), (4, 'paused'))
        self.assertNotIn('team:t-two', changed)
        self.assertGreater(delta['cursor'], snapshot['cursor'])
        # A team that left is a removed key.
        self.team_store(('t-one', 4, 'paused'))
        delta = stream.next(lambda f: f['t'] == 'delta' and f['topic'] == 'team' and f['remove'], timeout=10)
        self.assertEqual([removal['key'] for removal in delta['remove']], ['team:t-two'])
        # Unsubscribed: no more team frames.
        stream.send(op='unsubscribe', topic='team')
        stream.send(op='ping', id='unsubscribed')
        stream.next(lambda f: f['t'] == 'pong' and f['id'] == 'unsubscribed')
        self.team_store(('t-one', 5, 'running'))
        stream.quiet(lambda f: f.get('topic') == 'team', 3)
        self.assertEqual(stream.close(), 0)

    def test_a_windowed_task_subscription_carries_each_stage_s_first_rows(self):
        catalog = {"projects": [{"id": "project-1", "name": "orchard", "color": "#123456", "folders": [], "sessions": []}]}
        result = subprocess.run([str(HGS), 'swarm', 'initialize'], input=json.dumps(catalog), env=self.env,
                                text=True, capture_output=True, timeout=30)
        self.assertEqual(result.returncode, 0, result.stderr)
        for n in range(5):
            self.task('add', '--project', 'orchard', *(('--backlog',) if n % 2 else ()), text=f'Task {n}')
        stream, hello, *_ = self.start()
        self.assertEqual(hello['limits']['tasks_window'], 200)
        stream.send(op='subscribe', topic='tasks', project='project-1', window=2)
        key, items, value = self.tasks_snapshot(stream)
        self.assertEqual(key, 'project-1')
        expected = []
        for stage in ('review', 'active', 'todo', 'backlog', 'done'):
            expected += self.task('list', '--project', 'project-1', '--stage', stage, '--limit', '2')['tasks']
        self.assertEqual(items, expected)
        self.assertEqual(value['counts'], {'review': 0, 'active': 0, 'todo': 3, 'backlog': 2, 'done': 0})
        window = value['window']
        self.assertEqual((window['schema'], window['limit']), (1, 2))
        self.assertEqual(window['stages']['todo']['total'], 3)
        self.assertIsNone(window['stages']['backlog']['next'])
        # The stage's next page comes from the paged list with that cursor.
        more = self.task('list', '--project', 'project-1', '--stage', 'todo', '--limit', '2',
                         '--after', window['stages']['todo']['next'])
        all_todo = self.task('list', '--project', 'project-1', '--stage', 'todo')['tasks']
        self.assertEqual([t['uuid'] for t in items if t['stage'] == 'todo'] + [t['uuid'] for t in more['tasks']],
                         [t['uuid'] for t in all_todo])
        self.assertRegex(value['revision'], '.+')
        self.assertRegex(value['digest'], '^[0-9a-f]{64}$')
        # A change sends the window again.
        self.task('add', '--project', 'orchard', '--position', '1', text='At the top')
        _, items, changed = self.tasks_snapshot(stream, lambda v: v['digest'] != value['digest'], timeout=10)
        self.assertEqual(changed['counts']['todo'], 4)
        self.assertEqual(items[0]['text'], 'At the top')
        # Windows outside 1..200 are refused, without ending the stream.
        for bad in (0, 201):
            stream.send(op='subscribe', topic='tasks', project='project-1', window=bad)
            error = stream.next(lambda f: f['t'] == 'error' and f.get('topic') == 'tasks' and f['code'] == 'bad_request')
            self.assertFalse(error['fatal'])
        stream.send(op='ping', id='alive')
        stream.next(lambda f: f['t'] == 'pong' and f['id'] == 'alive')
        self.assertEqual(stream.close(), 0)

    @staticmethod
    def organization_rebuilt(rows):
        """The `swarm get` snapshot (without `written`) the organization rows encode."""
        snapshot = json.loads(json.dumps(rows['organization']))
        projects = []
        for project_id in snapshot['organization']['projects']:
            project = dict(rows['project:' + project_id])
            chunks = project.pop('session_chunks')
            project['sessions'] = [s for n in range(chunks) for s in rows[f'members:{project_id}:{n}']['sessions']]
            projects.append(project)
        snapshot['organization']['projects'] = projects
        snapshot['versions'] = {key[len('version:'):]: row for key, row in rows.items() if key.startswith('version:')}
        return snapshot

    def swarm(self, *args, payload=None):
        result = subprocess.run([str(HGS), 'swarm', *args], input=json.dumps(payload) if payload is not None else '',
                                env=self.env, text=True, capture_output=True, timeout=30)
        self.assertEqual(result.returncode, 0, result.stderr)
        value = json.loads(result.stdout)
        value.pop('written', None)
        return value

    def test_the_organization_streams_as_rows_with_deltas_of_what_changed(self):
        catalog = {"projects": [{"id": "project-1", "name": "orchard", "color": "#123456", "folders": [], "sessions": []}]}
        self.swarm('initialize', payload=catalog)
        before = self.swarm('get')
        stream, *_ = self.start()
        stream.send(op='subscribe', topic='organization')
        rows = {}
        while True:
            frame = stream.next(lambda f: f['t'] == 'snapshot' and f['topic'] == 'organization', timeout=10)
            if frame['page'] == 0:
                rows = {}
            rows.update({item['key']: item['row'] for item in frame['items']})
            if frame['last']:
                break
        self.assertEqual(self.organization_rebuilt(rows), before)
        self.assertIn('project:project-1', rows)
        # A new project through the shared catalog's own edit: one delta of the
        # changed rows, after which the rows match `swarm get` again.
        desired = json.loads(json.dumps(before['organization']))
        desired['projects'].append({"id": "project-2", "name": "meadow", "color": "#654321", "folders": [], "sessions": []})
        self.swarm('apply', payload={'base': before['organization'], 'desired': desired, 'versions': before['versions']})
        delta = stream.next(lambda f: f['t'] == 'delta' and f['topic'] == 'organization', timeout=10)
        upserted = {item['key'] for item in delta['upsert']}
        self.assertIn('project:project-2', upserted)
        self.assertIn('organization', upserted)
        self.assertNotIn('project:project-1', upserted)
        self.assertGreater(delta['cursor'], frame['cursor'])
        rows.update({item['key']: item['row'] for item in delta['upsert']})
        for removal in delta['remove']:
            rows.pop(removal['key'], None)
        self.assertEqual(self.organization_rebuilt(rows), self.swarm('get'))
        # Unsubscribed, a change sends nothing.
        stream.send(op='unsubscribe', topic='organization')
        stream.send(op='ping', id='unsubscribed')
        stream.next(lambda f: f['t'] == 'pong' and f['id'] == 'unsubscribed')
        after = self.swarm('get')
        changed = json.loads(json.dumps(after['organization']))
        changed['projects'][0]['name'] = 'grove'
        self.swarm('apply', payload={'base': after['organization'], 'desired': changed, 'versions': after['versions']})
        stream.quiet(lambda f: f.get('topic') == 'organization', 3)
        self.assertEqual(stream.close(), 0)

    def test_resume_after_a_cursor_and_gap_below_retention(self):
        rows = [self.journal('Stop', detail=f'reply {n}') for n in range(5)]
        stream, *_ = self.start()
        stream.send(op='subscribe', topic='activity', session=self.session(), after=rows[2])
        resumed = stream.next(lambda f: f['t'] == 'events')
        self.assertEqual([event['seq'] for event in resumed['events']], rows[3:])
        self.assertEqual(resumed['cursor'], rows[-1])
        # Retention removed rows after the client's cursor.
        db = sqlite3.connect(self.state / 'events.sqlite3')
        with db:
            db.execute('DELETE FROM events WHERE seq <= ?', (rows[2],))
        db.close()
        stream.send(op='subscribe', topic='activity', session=self.session(), after=rows[0], tail=1)
        gap = stream.next(lambda f: f['t'] == 'gap')
        self.assertEqual((gap['topic'], gap['key'], gap['reason']), ('activity', self.key(), 'retention'))
        tail = stream.next(lambda f: f['t'] == 'snapshot' and f['topic'] == 'activity')
        self.assertEqual([event['seq'] for event in tail['items']], rows[-1:])
        self.assertEqual((tail['key'], tail['cursor'], tail['last']), (self.key(), rows[-1], True))
        # A cursor beyond the journal belongs to a replaced journal.
        stream.send(op='subscribe', topic='activity', session=self.session(), after=rows[-1] + 1000)
        self.assertEqual(stream.next(lambda f: f['t'] == 'gap')['reason'], 'reset')
        self.assertEqual(stream.close(), 0)

    def test_an_older_page_is_read_by_position_and_leaves_the_subscription_alone(self):
        rows = []
        for n in range(7):
            rows.append(self.journal('Stop', detail=f'reply {n}'))
            # Other sessions write between this one's rows: sequence numbers are shared.
            for other in range(3):
                self.journal('Stop', name='codex/other/session', detail=f'other {n} {other}')
        stream, hello, *_ = self.start()
        self.assertEqual(hello['limits']['activity_older'], 200)
        stream.send(op='subscribe', topic='activity', session=self.session(), tail=2)
        tail = stream.next(lambda f: f['t'] == 'events')
        self.assertEqual([event['seq'] for event in tail['events']], rows[-2:])
        stream.next(lambda f: f['t'] == 'state')
        stream.send(op='subscribe', topic='activity', session=self.session(), before=rows[5], tail=3)
        page = stream.next(lambda f: f['t'] == 'older')
        self.assertEqual([event['seq'] for event in page['events']], rows[2:5])
        self.assertEqual((page['topic'], page['key'], page['cursor'], page['last'], page['more']),
                         ('activity', self.key(), rows[2], True, True))
        stream.send(op='subscribe', topic='activity', session=self.session(), before=page['cursor'], tail=3)
        first = stream.next(lambda f: f['t'] == 'older')
        self.assertEqual([event['seq'] for event in first['events']], rows[:2])
        self.assertEqual((first['cursor'], first['last'], first['more']), (rows[0], True, False))
        stream.send(op='subscribe', topic='activity', session=self.session(), before=first['cursor'])
        empty = stream.next(lambda f: f['t'] == 'older')
        self.assertEqual((empty['events'], empty['cursor'], empty['last'], empty['more']), ([], rows[0], True, False))
        # The subscription was neither replaced nor moved: no new tail or
        # state came, and a new row follows the cursor it had.
        self.assertEqual(sum(1 for f in stream.seen if f['t'] == 'events'), 1)
        new = self.journal('Stop', detail='after the pages')
        live = stream.next(lambda f: f['t'] == 'events')
        self.assertEqual(([event['seq'] for event in live['events']], live['cursor']), ([new], new))
        # A page belongs to a followed session.
        stream.send(op='subscribe', topic='activity', session=dict(name='sh/unfollowed'), before=5)
        error = stream.next(lambda f: f['t'] == 'error')
        self.assertEqual((error['code'], error['key']), ('bad_request', 'name:sh/unfollowed'))
        self.assertEqual(stream.close(), 0)

    def test_subscription_limit_unknown_topics_and_bad_requests_are_errors(self):
        stream, *_ = self.start()
        for index in range(16):
            stream.send(op='subscribe', topic='activity', session=dict(name=f'sh/limit-{index}'), tail=0)
        stream.send(op='subscribe', topic='activity', session=dict(name='sh/limit-16'))
        error = stream.next(lambda f: f['t'] == 'error', timeout=30)
        self.assertEqual((error['code'], error['key'], error['fatal']), ('too_many_subscriptions', 'name:sh/limit-16', False))
        self.assertEqual(sum(1 for f in stream.seen if f['t'] == 'events'), 16)
        stream.send(op='subscribe', topic='schedules', session=self.session())
        self.assertEqual(stream.next(lambda f: f['t'] == 'error')['code'], 'unsupported_topic')
        stream.process.stdin.write('{"op":"launch"}\nnot json\n')
        stream.process.stdin.flush()
        self.assertEqual(stream.next(lambda f: f['t'] == 'error')['code'], 'bad_request')
        self.assertEqual(stream.next(lambda f: f['t'] == 'error')['code'], 'bad_request')
        stream.send(op='subscribe', topic='activity')
        self.assertEqual(stream.next(lambda f: f['t'] == 'error')['code'], 'bad_request')
        self.assertEqual(stream.close(), 0)

    # ---- git ----------------------------------------------------------------

    def git(self, *args):
        env = {key: value for key, value in self.env.items() if not key.startswith('GIT_')}
        env.update(GIT_CONFIG_NOSYSTEM='1', GIT_CONFIG_GLOBAL=os.devnull)
        return subprocess.check_output(['git', *args], env=env, stderr=subprocess.PIPE, text=True).strip()

    def commit(self, repo, message):
        self.git('-C', str(repo), '-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.test',
                 'commit', '-qam', message)

    def repository(self):
        """A temporary checkout with one commit; Git reads no user configuration."""
        self.env.update(GIT_CONFIG_NOSYSTEM='1', GIT_CONFIG_GLOBAL=os.devnull)
        repo = (self.root / 'checkout').resolve()
        self.git('init', '-q', '-b', 'main', str(repo))
        (repo / 'tracked').write_text('initial\n')
        self.git('-C', str(repo), 'add', '.')
        self.commit(repo, 'initial')
        return repo

    def git_status(self, path):
        result = subprocess.run([str(HGS), 'git-status', '--path', str(path), '--json'], env=self.env,
                                text=True, capture_output=True, timeout=10)
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads(result.stdout)

    @staticmethod
    def git_state(path, predicate=lambda value: True):
        return lambda f: f['t'] == 'state' and f['topic'] == 'git' and f['key'] == str(path) and predicate(f['value'])

    @staticmethod
    def git_states(stream, count, timeout):
        """The latest git state of each folder once `count` folders answered;
        checks finish in any order."""
        deadline = time.monotonic() + timeout
        while True:
            states = {f['key']: f['value'] for f in stream.seen if f['t'] == 'state' and f['topic'] == 'git'}
            if len(states) >= count:
                return states
            stream.next(lambda f: f['t'] == 'state' and f['topic'] == 'git',
                        timeout=max(0.1, deadline - time.monotonic()))

    def test_git_watch_renews_a_verified_remote_before_the_display_deadline(self):
        repo = self.repository()
        remote = self.root / 'upstream.git'
        self.git('init', '-q', '--bare', str(remote))
        self.git('-C', str(repo), 'remote', 'add', 'origin', str(remote))
        self.git('-C', str(repo), 'push', '-qu', 'origin', 'main')
        self.assertEqual(self.git_status(repo)['remote_state'], 'verified')
        stream, *_ = self.start()
        cache, = (self.state / 'git-status-cache').glob('*.json')
        old = json.loads(cache.read_text())
        old['at'] = int(time.time()) - 56
        cache.write_text(json.dumps(old))
        self.assertEqual(self.git_status(repo)['remote_checked_at'], old['at'])
        stream.send(op='subscribe', topic='git', path=str(repo))
        observed = stream.next(self.git_state(repo), timeout=10)['value']
        self.assertEqual(observed['remote_state'], 'verified')
        self.assertGreater(observed['remote_checked_at'], old['at'])

    def test_git_follows_commits_checkouts_and_session_edits_until_unsubscribed(self):
        repo = self.repository()
        stream, hello, *_ = self.start()
        stream.send(op='subscribe', topic='git', path=str(repo))
        first = stream.next(self.git_state(repo), timeout=10)
        volatile = ('sampled_at', 'remote_age_seconds')
        self.assertEqual({k: v for k, v in first['value'].items() if k not in volatile},
                         {k: v for k, v in self.git_status(repo).items() if k not in volatile})
        self.assertEqual((first['value']['state'], first['value']['branch'], first['value']['changed_files']), ('ok', 'main', 0))
        # A commit changes HEAD's branch ref and the index; a stat sees it.
        (repo / 'tracked').write_text('second\n')
        started = time.monotonic()
        self.commit(repo, 'second')
        committed = stream.next(self.git_state(repo, lambda v: v['head'] != first['value']['head']), timeout=5)
        self.assertEqual(committed['value']['head'], self.git('-C', str(repo), 'rev-parse', 'HEAD'))
        self.assertGreater(committed['rev'], first['rev'])
        self.git('-C', str(repo), 'checkout', '-qb', 'feature')
        stream.next(self.git_state(repo, lambda v: v['branch'] == 'feature'), timeout=5)
        # A check that a late metadata write asked for runs within a second.
        stream.quiet(lambda f: False, 1.5)
        # An edit in the working tree changes no Git metadata. A session working
        # in the checkout that finishes a file-changing tool makes the stream
        # check it, long before the 30 s safety tick. A saved session keeps
        # the folder its hooks reported (a live one shows its pane's folder).
        name = 'codex/git-fixture'
        saved = dict(version=1, name=name, agent='codex', run_id=str(uuid.uuid4()),
                     conversation_id=str(uuid.uuid4()), cwd=str(repo), activity='idle', phase='idle',
                     active_tools={}, subagents={}, last_event_at=time.time(), created=time.time())
        (self.state / (hashlib.sha256(name.encode()).hexdigest() + '.json')).write_text(json.dumps(saved))
        stream.next(lambda f: f['t'] == 'delta' and any(
            item['row'].get('name') == name and item['row'].get('cwd') == str(repo) for item in f['upsert']), timeout=8)
        (repo / 'tracked').write_text('edited by the agent\n')
        stream.quiet(self.git_state(repo, lambda v: v['changed_files'] == 1), 1.5)
        self.journal('PostToolUse', name=name, tool='Edit', detail=str(repo / 'tracked'))
        # Use the stream's advertised liveness bound, still well before the
        # 30 s safety poll could conceal a missed file-changing hook.
        edited = stream.next(self.git_state(repo, lambda v: v['changed_files'] == 1),
                             timeout=hello['heartbeat_ms'] / 1000)
        self.assertEqual(edited['value']['branch'], 'feature')
        self.assertLess(time.monotonic() - started, 25)
        # An unchanged checkout sends nothing more, and unsubscribed nothing at all.
        stream.quiet(self.git_state(repo), 2)
        stream.send(op='unsubscribe', topic='git', path=str(repo))
        stream.send(op='ping', id='unsubscribed')
        stream.next(lambda f: f['t'] == 'pong' and f['id'] == 'unsubscribed')
        self.git('-C', str(repo), 'checkout', '-q', 'main')
        stream.quiet(lambda f: f['t'] == 'state' and f['topic'] == 'git', 2.5)
        self.assertTrue(all(len(line.encode()) <= 1 << 20 for line in stream.raw))
        self.assertEqual(stream.close(), 0)

    def test_git_rechecks_after_a_file_changing_hook_commits_through_a_busy_journal(self):
        repo = self.repository()
        name = 'codex/git-busy-journal'
        saved = dict(version=1, name=name, agent='codex', run_id=str(uuid.uuid4()),
                     conversation_id=str(uuid.uuid4()), cwd=str(repo), activity='idle', phase='idle',
                     active_tools={}, subagents={}, last_event_at=time.time(), created=time.time())
        (self.state / (hashlib.sha256(name.encode()).hexdigest() + '.json')).write_text(json.dumps(saved))
        self.journal('UserPromptSubmit', name=name)
        stream, hello, *_ = self.start()
        stream.send(op='subscribe', topic='git', path=str(repo))
        first = stream.next(self.git_state(repo))
        self.assertEqual(first['value']['changed_files'], 0)
        # Let Git's own late index metadata write settle before the edit.
        stream.quiet(lambda f: False, 1.5)
        with sqlite3.connect(self.state / 'events.sqlite3') as db:
            db.execute('BEGIN EXCLUSIVE')
            (repo / 'tracked').write_text('edited while the journal is busy\n')
            payload = dict(type='PostToolUse', at=time.time(), agent_id='', tool='Edit',
                           detail=str(repo / 'tracked'))
            db.execute('INSERT INTO events(name, conversation, payload) VALUES (?, ?, ?)',
                       (name, saved['conversation_id'], json.dumps(payload)))
            # The real reader's 250 ms SQLite budget expires while the write
            # is uncommitted; reopening must not baseline away this hook.
            stream.quiet(lambda f: False, 1.5)
        db.close()
        # A conservative recheck may already have seen the edit while the
        # journal was locked. Keep that frame rather than waiting for a duplicate.
        matches = self.git_state(repo, lambda v: v.get('changed_files') == 1)
        changed = next((frame for frame in stream.seen if matches(frame)), None)
        if changed is None:
            changed = stream.next(matches, timeout=hello['heartbeat_ms'] / 1000)
        self.assertGreater(changed['rev'], first['rev'])
        self.assertEqual(stream.close(), 0)

    def test_git_folders_answer_like_git_status_and_are_limited(self):
        self.env.update(GIT_CONFIG_NOSYSTEM='1', GIT_CONFIG_GLOBAL=os.devnull)
        plain = self.root / 'plain'
        plain.mkdir()
        missing = self.root / 'missing'
        stream, *_ = self.start()
        stream.send(op='subscribe', topic='git', path=str(plain))
        stream.send(op='subscribe', topic='git', path=str(missing))
        states = self.git_states(stream, 2, timeout=10)
        self.assertEqual((states[str(plain)]['state'], states[str(missing)]['state']), ('not_repo', 'folder_unavailable'))
        for path in ('relative/folder', ''):
            stream.send(op='subscribe', topic='git', path=path)
            error = stream.next(lambda f: f['t'] == 'error')
            self.assertEqual((error['code'], error['topic'], error['fatal']), ('bad_request', 'git', False))
        stream.send(op='subscribe', topic='git')
        self.assertEqual(stream.next(lambda f: f['t'] == 'error')['code'], 'bad_request')
        for index in range(62):
            stream.send(op='subscribe', topic='git', path=str(self.root / f'limit-{index}'))
        stream.send(op='subscribe', topic='git', path=str(self.root / 'limit-62'))
        error = stream.next(lambda f: f['t'] == 'error', timeout=30)
        self.assertEqual((error['code'], error['topic'], error['key'], error['fatal']),
                         ('too_many_subscriptions', 'git', str(self.root / 'limit-62'), False))
        # Every accepted folder answers, and the stream stays up.
        states = self.git_states(stream, 64, timeout=30)
        self.assertNotIn(str(self.root / 'limit-62'), states)
        stream.send(op='ping', id='alive')
        self.assertEqual(stream.next(lambda f: f['t'] == 'pong')['id'], 'alive')
        self.assertEqual(stream.close(), 0)

    def test_closed_output_ends_the_stream_quietly(self):
        process = spawn_watch(self)
        self.addCleanup(lambda: process.poll() is None and process.kill())
        process.stdout.readline()
        process.stdout.close()
        # The next frame (snapshot, meta or a pong) meets a closed pipe.
        try:
            process.stdin.write(b'{"op":"ping"}\n' * 3)
            process.stdin.flush()
        except BrokenPipeError:
            pass
        self.assertEqual(process.wait(timeout=10), 0)
        self.assertEqual(process.stderr.read(), b'')
        process.stdin.close()
        process.stderr.close()

    def install(self, path, mode=0o755):
        """Puts a copy of the built CLI at `path` the way install.sh does:
        a staged file renamed over it, so the running file stays as it was."""
        staged = path.with_name(path.name + '.new')
        shutil.copy2(HGS, staged)
        staged.chmod(mode)
        os.replace(staged, path)

    def assert_replaced_ends(self, stream, installed):
        """Only a ready replacement ends the stream: a missing path or a file
        that is not executable yet keeps it running (two checks each)."""
        stream.quiet(lambda f: f['t'] == 'error', 6)
        installed.unlink()
        stream.quiet(lambda f: f['t'] == 'error', 11)
        self.assertIsNone(stream.process.poll())
        self.install(installed, 0o644)
        stream.quiet(lambda f: f['t'] == 'error', 11)
        self.assertIsNone(stream.process.poll())
        installed.chmod(0o755)
        ready = time.monotonic()
        error = stream.next(lambda f: f['t'] == 'error', timeout=15)
        self.assertEqual((error['code'], error['fatal']), ('hgs_replaced', True), error)
        # The same file read twice, 5 s apart: at most two checks after it.
        self.assertLess(time.monotonic() - ready, 12)
        self.assertEqual(stream.process.wait(timeout=5), 0)
        self.assertEqual(stream.process.stderr.read(), '')

    def test_a_replaced_executable_ends_the_stream_so_the_client_starts_the_new_one(self):
        # zerus-5wmh.66.2.46: an update renames a new file over the CLI, as
        # install.sh does; a stream left running would keep the old code's
        # summaries (Clear's reason among them) beside the new CLI's commands.
        installed = self.root / 'installed' / 'hgs'
        installed.parent.mkdir()
        self.install(installed)
        stream = Stream(self, executable=installed)
        stream.next(lambda f: f['t'] == 'snapshot' and f['topic'] == 'catalog.meta')
        self.assert_replaced_ends(stream, installed)

    def test_a_peer_whose_executable_is_replaced_ends_its_stream_through_ssh(self):
        self.script('ssh', '#!/bin/sh\nfor argument do last="$argument"; done\nexec /bin/sh -c "$last"\n')
        peer = self.root / '.local/bin/hgs'
        peer.unlink()
        self.install(peer)
        stream = Stream(self, '@remote')
        stream.next(lambda f: f['t'] == 'snapshot' and f['topic'] == 'catalog' and f['last'])
        # The local `hgs @remote watch` only waits on ssh; the peer's own
        # watcher sees its file replaced, and its last frame reaches the client.
        self.assert_replaced_ends(stream, peer)

    def test_usage_marker_and_dry_run(self):
        result = subprocess.run([str(HGS), '-h'], env=self.env, text=True, capture_output=True, timeout=10)
        self.assertEqual(result.returncode, 0)
        self.assertIn('\n       Event stream ABI: watch-v1\n', result.stdout)
        self.assertIn('hgs [@host] watch --json   long-lived NDJSON event stream (stdin control)', result.stdout)
        result = subprocess.run([str(HGS), 'watch'], env=self.env, text=True, capture_output=True, timeout=10)
        self.assertEqual(result.returncode, 1)
        self.assertIn('usage: hgs [@host] watch --json', result.stderr)
        result = subprocess.run([str(HGS), '--dry-run', '@remote', 'watch', '--json'], env=self.env,
                                text=True, capture_output=True, timeout=10)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('-o ServerAliveInterval=10 -o ServerAliveCountMax=3', result.stdout)
        self.assertIn('grep -qF', result.stdout)
        self.assertIn('Event stream ABI: watch-v1', result.stdout)
        self.assertIn('then exec ~/.local/bin/hgs watch --json', result.stdout)

    def test_old_peer_is_never_launched_and_new_peer_streams_through_ssh(self):
        ssh_log = self.root / 'ssh-args'
        self.script('ssh', '#!/bin/sh\nprintf "%s\\n" "$@" > "' + str(ssh_log) + '"\n'
                    'for argument do last="$argument"; done\nexec /bin/sh -c "$last"\n')
        peer = self.root / '.local/bin/hgs'
        peer.unlink()
        launched = self.root / 'old-peer-launched'
        peer.write_text('#!/bin/sh\nif [ "$1" = --help ]; then echo "usage: hgs [@host] <cmd>"; exit 0; fi\n'
                        'touch "' + str(launched) + '"\n')
        peer.chmod(0o755)
        old = subprocess.run([str(HGS), '@remote', 'watch', '--json'], env=self.env, input='',
                             text=True, capture_output=True, timeout=10)
        self.assertEqual(old.returncode, 1)
        self.assertIn('update the selected computer to stream events', old.stderr)
        self.assertFalse(launched.exists())
        self.assertEqual(old.stdout, '')
        peer.unlink()
        peer.symlink_to(HGS)
        stream = Stream(self, '@remote')
        hello = stream.next()
        self.assertEqual(hello['t'], 'hello')
        stream.next(lambda f: f['t'] == 'snapshot' and f['topic'] == 'catalog' and f['last'])
        stream.send(op='ping', id='peer')
        self.assertEqual(stream.next(lambda f: f['t'] == 'pong')['id'], 'peer')
        self.assertEqual(stream.close(), 0)
        arguments = ssh_log.read_text().splitlines()
        for option in ('ServerAliveInterval=10', 'ServerAliveCountMax=3', 'BatchMode=yes'):
            self.assertIn(option, arguments)
        self.assertNotIn('-t', arguments)


if __name__ == '__main__':
    unittest.main()
