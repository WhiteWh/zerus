"""Ordinary ls acceleration, private state and an isolated empty tmux socket."""
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
import uuid

if os.name == 'posix':
    import fcntl

HGS = Path(os.environ.get('HGS_TEST_BIN', Path(__file__).resolve().parents[1] / 'target/debug/hgs')).resolve()


def worker_leased(state):
    with (state/'listing-coverage-v1/certified-worker.lock').open('rb') as handle:
        try:fcntl.flock(handle,fcntl.LOCK_EX|fcntl.LOCK_NB)
        except BlockingIOError:return True
    return False


def seed_aggregate(state,generation):
    import sqlite3
    from contextlib import closing
    with closing(sqlite3.connect(f'file:{state}/listing-metadata/certified/index.sqlite3?mode=ro',uri=True)) as db:
        return db.execute('SELECT count(*),sum(length(CAST(seed AS BLOB))),max(length(CAST(seed AS BLOB))) FROM snapshots WHERE generation=?',(generation,)).fetchone()


def binding_revision(state, generation, path):
    """Match the actual hook output even when a point keeps the generation."""
    from contextlib import closing
    import sqlite3
    with closing(sqlite3.connect(f'file:{state}/listing-metadata/certified/index.sqlite3?mode=ro', uri=True)) as db:
        row = db.execute("""SELECT s.revision,p.stamp FROM snapshots p
            JOIN generations g ON g.generation=p.generation AND g.complete=1
            JOIN meta m ON m.generation=g.generation AND m.ready=1
            JOIN sources s ON s.source=p.source AND s.seed=p.seed AND s.stamp=p.stamp
            WHERE p.generation=? AND p.source=? AND s.revision<=g.high_water""",
            (generation, path.name)).fetchone()
    stat = path.stat()
    stamp = [stat.st_dev, stat.st_ino, *divmod(stat.st_mtime_ns, 10**9),
             stat.st_size, list(divmod(stat.st_ctime_ns, 10**9))]
    return row[0] if row and json.loads(row[1]) == stamp else 0


def resident_body_after(test,state,previous,*,binding=None):
    deadline=time.monotonic()+8;attempts=[]
    while time.monotonic()<deadline:
        status=subprocess.run([str(HGS),'listing-index','status','--json'],env=test.env,capture_output=True,text=True,timeout=12)
        test.assertEqual(status.returncode,0,status.stderr);status=json.loads(status.stdout)
        if status.get('state')!='ready':
            time.sleep(.02);continue
        position = status['generation'] if binding is None else binding_revision(state, status['generation'], binding)
        if position <= previous:
            time.sleep(.02);continue
        test.assertTrue(worker_leased(state),'resident worker lost its lease before ls')
        result=subprocess.run([str(HGS),'ls','--json','--local','--no-archives'],env=test.env,capture_output=True,text=True,timeout=12)
        test.assertTrue(worker_leased(state),'resident worker lost its lease after ls')
        attempts.append(dict(code=result.returncode,bytes=len(result.stdout.encode()),reason=result.stderr.strip()))
        if result.returncode==0:return status,json.loads(result.stdout),result.stdout,attempts
        test.assertEqual(result.stdout,'','a stale cut published a partial body')
        test.assertTrue(any(reason in result.stderr for reason in ['Session listing is building, stale or unavailable','Session listing changed before publication']),result.stderr)
        time.sleep(.02)
    test.fail(f'resident worker failed to publish a later complete body: {attempts[-3:]}')


@unittest.skipUnless(sys.platform.startswith('linux') and shutil.which('tmux'), 'qualified Linux listing activation')
class ListingIndex(unittest.TestCase):
    def setUp(self, *, root=None):
        if root is None:
            self.temp = tempfile.TemporaryDirectory(prefix='zli-')
            root = self.temp.name
        self.root = Path(root).resolve()
        for name in ['state', 'config', 'tmp', 'tmux']:
            (self.root / name).mkdir(mode=0o700)
        self.state = self.root / 'state'
        self.env = {k:v for k,v in os.environ.items() if not k.startswith('HGS_') and k not in ('TMUX','TMUX_PANE','CLAUDE_CONFIG_DIR','CODEX_HOME','KIMI_CODE_HOME','DEEPSEEK_HOME','OPENCODE_CONFIG','OPENCODE_CONFIG_DIR')}
        self.env.update(HOME=str(self.root), HGS_STATE_DIR=str(self.state),
                        HGS_CONFIG_DIR=str(self.root/'config'), TMPDIR=str(self.root/'tmp'),
                        TMUX_TMPDIR=str(self.root/'tmux'), HGS_SELF='example', HGS_PEERS='',
                        XDG_CONFIG_HOME=str(self.root/'xdg-config'), XDG_STATE_HOME=str(self.root/'xdg-state'), XDG_DATA_HOME=str(self.root/'xdg-data'))

    def tearDown(self):
        self.stop_listing_worker()
        self.temp.cleanup()

    def stop_listing_worker(self):
        directory = self.state/'listing-metadata'
        if directory.is_dir():
            (directory/'disabled').write_text('1\n')
            deadline = time.monotonic()+5
            while time.monotonic() < deadline:
                try:
                    with (directory.parent/'listing-coverage-v1/certified-worker.lock').open('rb') as handle:
                        fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    break
                except FileNotFoundError:
                    break
                except BlockingIOError:
                    time.sleep(.02)
            else:
                self.fail('private metadata worker did not release its resources after disable')

    def call(self, *args, input=None):
        return subprocess.run([str(HGS),*args],input=input,env=self.env,capture_output=True,text=True,timeout=12)

    def saved(self, n):
        name=f'codex/example/session-{n:04}'
        record=dict(version=1, name=name, agent='codex', run_id=f'run-{n}',
                    session_id=str(uuid.uuid4()), conversation_id=str(uuid.uuid4()),
                    created=n, updated=n, phase='interrupted', activity='idle',
                    cwd='/srv/example', base=['codex'], prompt='Public request')
        path=self.state/(hashlib.sha256(name.encode()).hexdigest()+'.json')
        path.write_text(json.dumps(record))
        return record,path

    def ready(self, timeout=8):
        started = time.monotonic()
        enabled=self.call('listing-index','enable','--json')
        self.assertEqual(enabled.returncode,0,enabled.stderr)
        self.assertEqual(json.loads(enabled.stdout)['state'],'building')
        deadline=time.monotonic()+timeout
        status = enabled
        while time.monotonic()<deadline:
            status=self.call('listing-index','status','--json')
            observed = json.loads(status.stdout) if status.returncode == 0 else None
            if observed and observed['state'] == 'ready':
                print(f'Listing index ready in {time.monotonic() - started:.3f}s', flush=True)
                return observed['generation']
            time.sleep(.05)

        import sqlite3
        from contextlib import closing

        certified = self.state / 'listing-metadata/certified'
        try:
            with (certified / 'worker-status.json').open('rb') as worker:
                worker_status = worker.read(4096).decode('utf-8', errors='replace')
        except OSError as error:
            worker_status = f'unavailable ({error})'
        try:
            index = (certified / 'index.sqlite3').as_uri()
            with closing(sqlite3.connect(f'{index}?mode=ro', uri=True, timeout=.1)) as db:
                db.row_factory = sqlite3.Row
                scan = db.execute(
                    'SELECT generation,phase,folder,substr(after_key,1,256) AS after_key,'
                    'writes,problems,base FROM scan WHERE id=1'
                ).fetchone()
                scan = dict(scan) if scan is not None else None
        except sqlite3.Error as error:
            scan = f'unavailable ({error})'
        self.fail(
            'independent bootstrap never became ready\n'
            f'listing-index status (exit {status.returncode}): {status.stdout[:4096]} {status.stderr[:1024]}\n'
            f'worker-status.json: {worker_status}\n'
            f'scan: {scan}'
        )

    def complete(self, *extra):
        deadline=time.monotonic()+8;reply=None
        while time.monotonic()<deadline:
            reply=self.call('ls','--json','--local','--no-archives',*extra)
            if reply.returncode==0:return json.loads(reply.stdout)
            time.sleep(.05)
        self.fail(reply.stderr if reply else 'no listing')

    def canonical(self):
        reply=self.call('__state','merge',input=json.dumps(dict(host='example',sessions=[])))
        self.assertEqual(reply.returncode,0,reply.stderr)
        return json.loads(reply.stdout)['sessions']

    def native(self, agent, *, id_layout=False):
        name=f'{agent}/example/native'
        record=dict(name=name,agent=agent,backend=agent,run_id='native-run',session_id=str(uuid.uuid4()),
                    conversation_id='session-native' if agent=='dsh' else 'ses_native',
                    created=1,cwd='/srv/example',agent_home=str(self.root/'native-home'))
        folder=self.state/agent/('sessions' if id_layout else 'bindings');folder.mkdir(parents=True,exist_ok=True)
        if id_layout:record['layout']='id'
        path=folder/((record['session_id'] if id_layout else hashlib.sha256(name.encode()).hexdigest())+'.json')
        path.write_text(json.dumps(record));return record,path

    def assert_rows(self, expected, actual):
        def stable(rows):
            def remove_clock(value):
                if isinstance(value,dict):return {k:remove_clock(v) for k,v in value.items() if k not in ('sampled_at','goal_observed_at')}
                if isinstance(value,list):return [remove_clock(v) for v in value]
                return value
            return {row['name']:remove_clock(row) for row in rows}
        def clocks(rows):
            found={}
            def visit(value,path):
                if isinstance(value,dict):
                    for key,item in value.items():
                        if key in ('sampled_at','goal_observed_at'):
                            self.assertIsInstance(item,(int,float));found[path+(key,)]=type(item).__name__
                        else:visit(item,path+(key,))
                elif isinstance(value,list):
                    for index,item in enumerate(value):visit(item,path+(index,))
            for row in rows:visit(row,(row['name'],))
            return found
        self.assertEqual(clocks(expected),clocks(actual),'observation clock presence/type changed')
        a,b=stable(expected),stable(actual)
        self.assertEqual(set(a),set(b))
        differences={name:[key for key in set(a[name])|set(b[name]) if a[name].get(key)!=b[name].get(key)] for name in a if a[name]!=b[name]}
        self.assertFalse(differences,f'public rows differ: {differences}')

    def watch_snapshot(self, stream):
        frames=[]
        rows=[]
        while True:
            frame=stream.next(lambda frame:frame['t']=='snapshot' and frame['topic']=='catalog',timeout=20)
            frames.append(frame)
            rows.extend(frame['items'])
            if frame['last']:break
        return frames,rows

    def test_worker_accounting_is_advisory_bounded_and_label_only(self):
        self.saved(1)
        generation = self.ready()

        def sample():
            reply = self.call('listing-index', 'status', '--json')
            self.assertEqual(reply.returncode, 0, reply.stderr)
            status = json.loads(reply.stdout)
            self.assertEqual((status['state'], status['generation']), ('ready', generation))
            return status.get('accounting')

        deadline = time.monotonic() + 5
        # Darwin can restart the native feed during the initial census.
        # The abandoned committed start counts too. The ready status file
        # can trail the SQLite commit by one sample.
        while time.monotonic() < deadline:
            counts = sample()
            if counts and sum(counts['censuses'].values()) == generation:
                break
            time.sleep(.02)
        self.assertIsNotNone(counts)
        self.assertEqual(counts['censuses']['stream_start'], 1)
        self.assertLessEqual(counts['censuses'].keys(), {'stream_start', 'feed_restart'})
        self.assertEqual(sum(counts['censuses'].values()), generation)
        self.assertEqual((counts['clones'], counts['cloned_rows']), ({}, 0))
        self.assertLessEqual(counts['worker_started_at'], counts['sampled_at'])
        path = self.state / 'listing-metadata/certified/worker-status.json'
        self.assertLessEqual(path.stat().st_size, 4096)
        self.assertNotIn('codex/example', path.read_text())
        for data in ['{', ' ' * 4097, '{"version":1,"state":"unavailable"}',
                     json.dumps(dict(at=1, accounting=dict(counts, clones={"untrusted": 1})))]:
            path.write_text(data)
            self.assertIsNone(sample())

    def test_watch_updates_only_workspace_fields_and_retires_a_removed_checkout(self):
        from test_watch import Stream

        repo = self.root / 'checkout'
        subprocess.run(['git', 'init', '-q', '-b', 'main', repo], env=self.env, check=True)
        record, path = self.saved(1)
        path.write_text(json.dumps(dict(record, cwd=str(repo))))
        self.ready()

        def observe(state, branch, update=None):
            stream = Stream(self, executable=HGS)
            frames, items = self.watch_snapshot(stream)
            item, = items
            row = item['row']
            self.assertEqual((row['git_metadata_state'], row['git_branch']), (state, branch))
            self.assertEqual(row['git_root'], str(repo) if branch else '')
            if update:
                delta = stream.next(lambda f: f.get('topic') == 'catalog')
                self.assertEqual((delta['t'], delta['cursor'], delta['remove']),
                                 ('delta', frames[-1]['cursor'] + 1, []))
                changed, = delta['upsert']
                self.assertEqual(changed['key'], item['key'])
                after = changed['row']
                self.assertEqual((after['git_metadata_state'], after['git_root'], after['git_branch']),
                                 ('ok', str(repo), update))
                fields = {k: v for k, v in after.items() if k.startswith('git_')}
                self.assertEqual(after, {**row, **fields})
            self.assertEqual(stream.close(), 0)

        observe('unavailable', '', 'main')
        subprocess.run(['git', '-C', repo, 'symbolic-ref', 'HEAD', 'refs/heads/topic'],
                       env=self.env, check=True)
        cache, = (self.state / 'metadata-cache').glob('*.json')
        old = json.loads(cache.read_bytes())
        cache.write_text(json.dumps(dict(old, at=time.time() - 25)))
        observe('ok', 'main', 'topic')
        repo.rename(self.root / 'moved')
        observe('not_repo', '')

    def test_indexed_watch_matches_legacy_frames_updates_and_kill_switch(self):
        from test_watch import Stream

        sources=[]
        for n in range(3):
            record,path=self.saved(n)
            record.update(last_message='Public reply',reply_id=f'reply-{n}',last_reply_at=1)
            if n==2:
                record.update(phase='error',activity='attention',error='Private fixture error',attention_id='attention-2',attention_started=1)
            path.write_text(json.dumps(record));sources.append((record,path))
        self.assertEqual(self.call('listing-index','disable','--json').returncode,0)
        legacy=Stream(self,executable=HGS)
        legacy_frames,legacy_rows=self.watch_snapshot(legacy)
        legacy_meta=legacy.next(lambda frame:frame['t']=='snapshot' and frame['topic']=='catalog.meta')
        self.assertEqual(legacy.close(),0)

        self.ready()
        indexed=Stream(self,executable=HGS)
        indexed_frames,indexed_rows=self.watch_snapshot(indexed)
        indexed_meta=indexed.next(lambda frame:frame['t']=='snapshot' and frame['topic']=='catalog.meta')
        def framing(frames):
            return [(frame['page'],frame['last'],frame['cursor'],[item['key'] for item in frame['items']]) for frame in frames]
        self.assertEqual(framing(legacy_frames),framing(indexed_frames))
        self.assert_rows([item['row'] for item in legacy_rows],[item['row'] for item in indexed_rows])
        for meta in (legacy_meta,indexed_meta):
            meta['value'].pop('metrics',None);meta['value'].pop('desktop_presence',None)
        self.assertEqual(legacy_meta,indexed_meta)
        cursor=indexed_frames[-1]['cursor']

        record,path=self.saved(3)
        delta=indexed.next(lambda frame:frame['t']=='delta' and any(item['key']=='run:run-3' for item in frame['upsert']),timeout=20)
        self.assertGreater(delta['cursor'],cursor);cursor=delta['cursor']
        record,path=sources[1]
        record['prompt']='Changed indexed source';path.write_text(json.dumps(record))
        delta=indexed.next(lambda frame:frame['t']=='delta' and any(item['key']=='run:run-1' and item['row'].get('prompt')=='Changed indexed source' for item in frame['upsert']),timeout=20)
        self.assertGreater(delta['cursor'],cursor);cursor=delta['cursor']

        marked=next(item['row'] for item in indexed_rows if item['key']=='run:run-2')
        marks=dict(version=1,sessions={marked['name']:{marked['conversation_id']:dict(reply_id=marked.get('reply_id'),attention_signature=marked['attention_signature'],at=123)}})
        (self.state/'read-marks.json').write_text(json.dumps(marks))
        delta=indexed.next(lambda frame:frame['t']=='delta' and any(item['key']=='run:run-2' and item['row'].get('read',{}).get('attention_signature')==marked['attention_signature'] for item in frame['upsert']),timeout=20)
        self.assertGreater(delta['cursor'],cursor);cursor=delta['cursor']

        sources[2][1].unlink()
        delta=indexed.next(lambda frame:frame['t']=='delta' and any(item['key']=='run:run-2' for item in frame['remove']),timeout=20)
        self.assertGreater(delta['cursor'],cursor);cursor=delta['cursor']

        self.assertEqual(self.call('listing-index','disable','--json').returncode,0)
        record,path=sources[0]
        record['prompt']='Changed after disabling';path.write_text(json.dumps(record))
        delta=indexed.next(lambda frame:frame['t']=='delta' and any(item['key']=='run:run-0' and item['row'].get('prompt')=='Changed after disabling' for item in frame['upsert']),timeout=20)
        self.assertGreater(delta['cursor'],cursor);cursor=delta['cursor']
        self.ready()
        record['prompt']='Changed after re-enabling';path.write_text(json.dumps(record))
        delta=indexed.next(lambda frame:frame['t']=='delta' and any(item['key']=='run:run-0' and item['row'].get('prompt')=='Changed after re-enabling' for item in frame['upsert']),timeout=20)
        self.assertGreater(delta['cursor'],cursor)
        self.assertEqual(indexed.close(),0)

    def test_saved_point_preserves_the_watch_v1_catalog_frame_sequence(self):
        from test_watch import Stream

        original, path = self.saved(1)
        changed = dict(original, prompt='A saved prompt replaced in both modes', updated=original['updated'] + 1)

        def capture():
            stream = Stream(self, executable=HGS)
            frames, _ = self.watch_snapshot(stream)
            frames.append(stream.next(lambda frame: frame.get('topic') == 'catalog.meta'))
            temporary = path.parent / '.fixture-replacement'
            temporary.write_text(json.dumps(changed))
            temporary.replace(path)
            frames.append(stream.next(lambda frame: frame.get('topic') == 'catalog'))
            self.assertEqual(stream.close(), 0)
            for frame in frames:
                # The stream envelope and observation clocks vary by stream.
                frame.pop('seq', None)
                frame.pop('stream', None)
                if frame['topic'] == 'catalog.meta':
                    frame['value'].pop('metrics', None)
                    frame['value'].pop('desktop_presence', None)
                for item in frame.get('items', []) + frame.get('upsert', []):
                    item['row'].pop('goal_observed_at', None)
                    item['row'].get('process_work', {}).pop('sampled_at', None)
            return frames

        self.assertEqual(self.call('listing-index', 'disable', '--json').returncode, 0)
        legacy = capture()
        path.write_text(json.dumps(original))
        self.ready()
        indexed = capture()
        self.assertEqual(legacy, indexed)
        self.assertEqual(legacy[-1]['t'], 'delta')
        self.assertEqual(legacy[-1]['cursor'], legacy[0]['cursor'] + 1)
        self.assertEqual(len(legacy[-1]['upsert']), 1)
        self.assertEqual(legacy[-1]['upsert'][0]['row']['prompt'], changed['prompt'])
        self.assertEqual(legacy[-1]['remove'], [])

    def test_saved_point_and_account_mark_change_share_the_first_legacy_delta(self):
        from test_watch import Stream, steady

        original, path = self.saved(1)
        other, other_path = self.saved(2)
        account = 'native-codex'
        original['account_id'] = other['account_id'] = account
        other_path.write_text(json.dumps(other))
        changed = dict(original, prompt='Changed prompt on the shared account', updated=original['updated'] + 1)
        marks = self.root / 'config' / 'account-marks.json'
        old_color = '#2b97ff'
        new_color = '#8796aa'

        def replace(destination, value):
            staged = destination.with_name('.fixture-replacement')
            staged.write_text(json.dumps(value))
            staged.replace(destination)

        def change_color(color):
            replace(marks, {'marks': {account: {'color': color}}})

        def capture():
            stream = Stream(self, executable=HGS)
            frames, rows = self.watch_snapshot(stream)
            self.assertEqual(len(rows), 2)
            self.assertEqual([item['row']['account_mark']['color'] for item in rows], [old_color, old_color])
            change_color(new_color)
            replace(path, changed)
            first = stream.next(lambda frame: frame.get('topic') == 'catalog', timeout=20)
            self.assertEqual(stream.close(), 0)
            self.assertEqual(first['t'], 'delta')
            self.assertEqual(first['cursor'], frames[-1]['cursor'] + 1)
            self.assertEqual(first['remove'], [])
            rows = {item['key']: steady(item['row']) for item in first['upsert']}
            self.assertEqual(set(rows), {'run:run-1', 'run:run-2'})
            self.assertEqual([row['account_mark']['color'] for row in rows.values()], [new_color, new_color])
            self.assertEqual(rows['run:run-1']['prompt'], changed['prompt'])
            self.assertEqual(rows['run:run-2']['prompt'], other['prompt'])
            first.pop('seq')
            first.pop('stream', None)
            for item in first['upsert']:
                item['row'] = rows[item['key']]
            return first

        replace(path, original)
        change_color(old_color)
        self.assertEqual(self.call('listing-index', 'disable', '--json').returncode, 0)
        legacy = capture()
        replace(path, original)
        change_color(old_color)
        self.ready()
        self.assertEqual(capture(), legacy)

    def test_indexed_watch_damaged_revision_refreshes_catalog_meta(self):
        from test_watch import Stream

        _,path=self.saved(1);self.ready()
        stream=Stream(self,executable=HGS)
        self.watch_snapshot(stream)
        initial=stream.next(lambda frame:frame['t']=='snapshot' and frame['topic']=='catalog.meta')
        path.write_text('{"damaged":')
        damaged=stream.next(lambda frame:frame['t']=='snapshot' and frame['topic']=='catalog.meta' and any(issue.get('file')==path.name for issue in frame['value'].get('session_issues',[])),timeout=20)
        self.assertGreater(damaged['cursor'],initial['cursor'])
        self.assertEqual(stream.close(),0)

    def test_indexed_watch_retains_bounded_damage_across_pages(self):
        from test_watch import Stream

        sources = sorted((self.saved(n) for n in range(530)), key=lambda source: source[1])
        # The first and last sources straddle the watch walk's 512-row page.
        for _, path in sources[:8] + sources[-9:]:
            path.write_text('{"damaged":')
        record, path = sources[-10]
        running_launch = str(uuid.uuid4())
        ended_launch = str(uuid.uuid4())
        # TMUX_TMPDIR points into this fixture's existing private socket directory.
        def tmux(*args, check=True):
            result = subprocess.run(['tmux', '-f', '/dev/null', *args], env=self.env,
                                    capture_output=True, text=True, timeout=4)
            if check:
                self.assertEqual(result.returncode, 0, result.stderr)
            return result.stdout.strip()

        name = record['name']
        tmux('new-session', '-d', '-s', name, 'sleep 90')
        try:
            record['pane'] = tmux('display-message', '-p', '-t', f'={name}:', '#{pane_id}')
            tmux('set-option', '-p', '-t', record['pane'], '@hgs_run', record['run_id'])
            record['launch_id'] = running_launch
            path.write_text(json.dumps(record))
            folder = self.state / 'launches'
            folder.mkdir()
            started = time.time()
            (folder / f'{running_launch}.json').write_text(json.dumps(
                dict(launch_id=running_launch, name=name, started_at=started)))
            (folder / f'{ended_launch}.end.json').write_text(json.dumps(
                dict(launch_id=ended_launch, name='codex/example/ended', ended_at=started,
                     code=7, output='Synthetic exit')))

            self.ready()
            ordinary = self.complete()
            self.assertEqual(len(ordinary['session_issues']), 16)
            self.assertTrue(ordinary['session_issues_truncated'])
            stream = Stream(self, executable=HGS)
            _, rows = self.watch_snapshot(stream)
            meta = stream.next(lambda frame: frame['t'] == 'snapshot' and frame['topic'] == 'catalog.meta')['value']
            live = [item['row'] for item in rows if item['row'].get('launch_id') == running_launch]
            self.assertEqual([(row['name'], row['run_id'], row['runtime_state']) for row in live],
                             [(name, record['run_id'], 'live')])
            self.assertEqual(meta['session_issues'], ordinary['session_issues'])
            self.assertTrue(meta['session_issues_truncated'])
            self.assertEqual(meta['ended_launches'], [
                dict(launch_id=ended_launch, name='codex/example/ended', code=7, output='Synthetic exit'),
            ])
            self.assertEqual(rows[0]['key'], 'run:' + record['run_id'])
            self.assertEqual(stream.close(), 0)
        finally:
            tmux('kill-server', check=False)

    def test_indexed_watch_keeps_native_provider_groups_after_local_pages(self):
        from test_watch import Stream

        sources = [self.saved(n)[1] for n in range(530)]
        local, legacy = self.saved(700)
        legacy.unlink()
        local['layout'] = 'id'
        sessions = self.state / 'sessions'
        sessions.mkdir()
        (sessions / f"{local['session_id']}.json").write_text(json.dumps(local))
        for provider in ('dsh', 'opencode'):
            record, path = self.native(provider)
            record['run_id'] = f'{provider}-saved'
            path.write_text(json.dumps(record))
            sources.append(path)

        def frames():
            stream = Stream(self, executable=HGS)
            pages, rows = self.watch_snapshot(stream)
            self.assertEqual(stream.close(), 0)
            return [{**page, 'items': [item['key'] for item in page['items']]}
                    for page in pages], [item['key'] for item in rows]

        # The source walk sees the providers before the ID-layout local row,
        # and DeepSeek lands before the watch page boundary.
        self.assertLess(sum(path < self.state / 'dsh' for path in sources), 512)
        self.assertGreater(len(sources), 512)
        self.assertEqual(self.call('listing-index', 'disable', '--json').returncode, 0)
        legacy_frames, legacy_keys = frames()
        self.assertGreater(len(legacy_frames), 1)
        self.assertEqual(legacy_keys[-3:], ['run:run-700', 'run:dsh-saved', 'run:opencode-saved'])
        self.ready()
        indexed_frames, indexed_keys = frames()
        self.assertEqual(indexed_keys[-3:], legacy_keys[-3:])
        self.assertEqual(indexed_frames, legacy_frames)

    def test_large_default_off_preflight_precedes_recovery_body_reads(self):
        directory=self.state/'listing-metadata';directory.mkdir(exist_ok=True);(directory/'disabled').write_text('1\n');(directory/'disabled').chmod(0o600)
        for n in range(300):self.saved(n)
        folder=self.state/'renames';folder.mkdir()
        source=folder/'pending.json';source.write_text('{"version":999}')
        result=self.call('ls','--json','--local','--no-archives')
        self.assertNotEqual(result.returncode,0)
        self.assertEqual(result.stdout,'')
        self.assertIn('bounded default-off inventory',result.stderr)
        self.assertEqual(source.read_text(),'{"version":999}')

    def test_full_private_file_ceiling_is_256_and_explicit_pages_stay_at_16(self):
        for n in range(256):
            record,path=self.saved(n);record['pausing']={};path.write_text(json.dumps(record))
        self.ready();body=self.complete()
        self.assertEqual(len(body['sessions']),256)
        result=self.call('ls','--json','--local','--no-archives','--paged','--page-size','17')
        self.assertNotEqual(result.returncode,0);self.assertEqual(result.stdout,'')
        self.assertIn('file limit',result.stderr)
        record,path=self.saved(256);record['pausing']={};path.write_text(json.dumps(record))
        deadline=time.monotonic()+8
        while time.monotonic()<deadline:
            result=self.call('ls','--json','--local','--no-archives')
            if 'file limit' in result.stderr:break
            self.assertEqual(result.stdout,'');time.sleep(.05)
        self.assertNotEqual(result.returncode,0);self.assertEqual(result.stdout,'')
        self.assertIn('file limit',result.stderr)

    def test_complete_current_v3_cache_upgrades_through_the_real_worker_without_source_writes(self):
        import sqlite3
        sources=[self.saved(n) for n in range(300)]
        self.ready();self.hgs_disabled=self.call('listing-index','disable','--json')
        self.assertEqual(self.hgs_disabled.returncode,0,self.hgs_disabled.stderr)
        directory=self.state/'listing-metadata'
        deadline=time.monotonic()+8
        while time.monotonic()<deadline:
            try:
                with (directory.parent/'listing-coverage-v1/certified-worker.lock').open('rb') as probe:fcntl.flock(probe,fcntl.LOCK_EX|fcntl.LOCK_NB)
                break
            except BlockingIOError:time.sleep(.02)
        else:self.fail('private old-format fixture worker did not stop')
        before={str(path):path.read_bytes() for _,path in sources}
        # Faithful v3 PROJECTION fixture, not corruption or a production writer.
        # No canonical file/native stamp changes. v3 did not have live_public.
        with sqlite3.connect(directory/'certified/index.sqlite3') as db:
            for table in ['sources','snapshots']:
                for key,encoded in db.execute(f'SELECT source,seed FROM {table}').fetchall():
                    value=json.loads(encoded);value['version']=3;value['record']['_listing'].pop('live_public',None)
                    value['digest']=hashlib.sha256(json.dumps(value['record'],ensure_ascii=False,sort_keys=True,separators=(',',':')).encode()).hexdigest()
                    db.execute(f'UPDATE {table} SET seed=? WHERE source=?',(json.dumps(value,separators=(',',':')),key))
            self.assertEqual(db.execute('SELECT ready FROM meta').fetchone()[0],1)
        with (directory/'writer.lock').open('rb') as gate:
            fcntl.flock(gate,fcntl.LOCK_EX)
            enabled=self.call('listing-index','enable','--json');self.assertEqual(enabled.returncode,0,enabled.stderr)
            result=self.call('ls','--json','--local','--no-archives')
            self.assertNotEqual(result.returncode,0);self.assertEqual(result.stdout,'')
            self.assertIn('Display seed identity changed',result.stderr)
        body=self.complete();self.assertEqual(len(body['sessions']),300)
        with sqlite3.connect(directory/'certified/index.sqlite3') as db:
            self.assertEqual(db.execute("SELECT count(*) FROM sources WHERE json_extract(seed,'$.version')!=4").fetchone()[0],0)
            generation=db.execute('SELECT generation FROM meta').fetchone()[0]
            self.assertEqual(db.execute("SELECT count(*) FROM snapshots WHERE generation=? AND json_extract(seed,'$.version')!=4",(generation,)).fetchone()[0],0)
        self.assertEqual({str(path):path.read_bytes() for _,path in sources},before)
        print(json.dumps(dict(control='complete-current-v3-runtime-upgrade',sessions=300,generation=generation,canonical_unchanged=True)),flush=True)

    def test_explicit_disable_before_first_listing_persists_on_qualified_linux(self):
        self.saved(1)
        self.assertFalse((self.state/'listing-metadata').exists())
        result=self.call('listing-index','disable','--json');self.assertEqual(result.returncode,0,result.stderr)
        self.assertTrue((self.state/'listing-metadata/disabled').is_file(),'explicit disable was forgotten before automatic bootstrap')
        body=self.complete();self.assertEqual(len(body['sessions']),1)
        self.assertFalse((self.state/'listing-metadata/certified/index.sqlite3').exists())
        self.assertFalse(json.loads(self.call('listing-index','status','--json').stdout)['enabled'])

    def test_first_rename_after_qualified_setup(self):
        record, _ = self.saved(1)
        self.assertFalse((self.state / 'renames').exists())
        self.ready()
        self.assertTrue((self.state / 'renames').is_dir())
        renamed = self.call('rename', record['name'], 'codex/example/renamed')
        self.assertEqual(renamed.returncode, 0, renamed.stderr)
        body = self.complete()
        self.assertEqual([row['name'] for row in body['sessions']], ['codex/example/renamed'])

    def test_an_unrelated_canonical_writer_still_refuses_the_listing(self):
        self.saved(1)
        self.ready()
        (self.state / '.lock').touch(mode=0o600)
        with (self.state / '.lock').open('rb') as writer:
            fcntl.flock(writer, fcntl.LOCK_EX)
            result = self.call('ls', '--json', '--local', '--no-archives')
        self.assertEqual((result.returncode, result.stdout), (1, ''))
        self.assertIn('Session listing is waiting for the canonical writer', result.stderr)

    @contextmanager
    def shared_reader(self):
        # A paged request must refuse immediately when the Shared fence
        # is busy. Keep its WAL open in tests targeting Certified instead.
        import sqlite3
        from contextlib import closing

        path = self.state / 'listing-metadata/index.sqlite3'
        with closing(sqlite3.connect(path.as_uri() + '?mode=ro', uri=True,
                                     isolation_level=None)) as db:
            db.execute('BEGIN')
            self.assertIsNotNone(db.execute('SELECT writes FROM meta WHERE id=1').fetchone())
            yield

    def test_public_listing_waits_for_a_writer_and_rebuilds_its_cut(self):
        from contextlib import closing
        import sqlite3

        sources = [self.saved(1), self.saved(2)]
        cache = self.state / 'listing-metadata'
        canonical_lock = self.state / '.lock'
        canonical_lock.touch(mode=0o600)
        args = [str(HGS), 'ls', '--json', '--local', '--no-archives']
        for paged in (False, True):
            with self.subTest(paged=paged):
                self.ready()
                command = args + (['--paged', '--page-size', '2'] if paged else [])
                with self.shared_reader(), canonical_lock.open('rb') as writer, (cache / 'writer.lock').open('rb') as gate:
                    fcntl.flock(writer, fcntl.LOCK_EX)
                    fcntl.flock(gate, fcntl.LOCK_EX)
                    with closing(sqlite3.connect(cache / 'certified/index.sqlite3')) as db, db:
                        db.execute('UPDATE meta SET generation=0,ready=0 WHERE id=1')
                    started = time.monotonic()
                    with subprocess.Popen(command, env=self.env, stdout=subprocess.PIPE,
                                          stderr=subprocess.PIPE, text=True) as listing:
                        try:
                            with self.assertRaises(subprocess.TimeoutExpired):
                                listing.communicate(timeout=2.6)
                            for record, path in sources:
                                record['cwd'] = f'/srv/example/updated-{paged}-{record["run_id"]}'
                                replacement = path.with_suffix('.next')
                                replacement.write_text(json.dumps(record))
                                replacement.chmod(0o600)
                                replacement.replace(path)
                            fcntl.flock(writer, fcntl.LOCK_UN)
                            with self.assertRaises(subprocess.TimeoutExpired):
                                listing.communicate(timeout=.4)
                            fcntl.flock(gate, fcntl.LOCK_UN)
                            stdout, stderr = listing.communicate(timeout=8)
                        finally:
                            if listing.poll() is None:
                                listing.kill()
                                listing.communicate()
                self.assertEqual(listing.returncode, 0, stderr)
                self.assertLess(time.monotonic() - started, 10.5)
                body = json.loads(stdout)
                self.assertIs(body['ok'], True)
                if paged:
                    self.assertIs(body['listing_page']['complete'], True)
                expected = sorted((record['name'], record['cwd']) for record, _ in sources)
                self.assertEqual(sorted((row['name'], row['cwd']) for row in body['sessions']), expected)

    def test_one_ordinary_listing_waits_for_the_cold_publisher(self):
        directory = self.state / "listing-metadata"
        directory.mkdir(mode=0o700)
        lock = directory / "writer.lock"
        lock.touch(mode=0o600)
        with lock.open("rb") as gate:
            fcntl.flock(gate, fcntl.LOCK_EX)
            with subprocess.Popen([str(HGS), "ls", "--json", "--local", "--no-archives"],
                                  env=self.env, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                  text=True) as command:
                try:
                    deadline = time.monotonic() + 3
                    while not (directory.parent / "listing-coverage-v1/certified-attempt.json").exists() and time.monotonic() < deadline:
                        time.sleep(.005)
                    self.assertTrue((directory.parent / "listing-coverage-v1/certified-attempt.json").is_file())
                    time.sleep(.15)
                    fcntl.flock(gate, fcntl.LOCK_UN)
                    stdout, stderr = command.communicate(timeout=5)
                finally:
                    if command.poll() is None:
                        command.kill()
        self.assertEqual(command.returncode, 0, stderr)
        self.assertEqual(json.loads(stdout)["sessions"], [])

    def test_ordinary_listing_uses_its_deadline_for_a_certified_rebuild(self):
        from contextlib import closing, contextmanager
        import sqlite3

        record, _ = self.saved(1)
        expected = [record["name"]]
        self.ready()
        self.assertEqual([row["name"] for row in self.complete()["sessions"]], expected)
        cache = self.state / "listing-metadata"
        command = [str(HGS), "ls", "--json", "--local", "--no-archives"]

        @contextmanager
        def held_rebuild():
            with (cache / "writer.lock").open("rb") as gate:
                fcntl.flock(gate, fcntl.LOCK_EX)
                with closing(sqlite3.connect(cache / "certified/index.sqlite3")) as db, db:
                    db.execute("UPDATE meta SET generation=0,ready=0 WHERE id=1")
                yield

        with self.subTest(publisher="released after the short retry budget"):
            listing = None
            try:
                with held_rebuild():
                    listing = subprocess.Popen(
                        command, env=self.env, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                        text=True,
                    )
                    try:
                        stdout, stderr = listing.communicate(timeout=2.6)
                    except subprocess.TimeoutExpired:
                        pass
                    else:
                        self.fail(f"Listing returned during the held rebuild: {stderr or stdout}")
                stdout, stderr = listing.communicate(timeout=12)
                self.assertEqual(listing.returncode, 0, stderr)
                self.assertEqual([row["name"] for row in json.loads(stdout)["sessions"]], expected)
            finally:
                if listing is not None and listing.poll() is None:
                    listing.kill()
                    listing.communicate()

        with self.subTest(publisher="held through the deadline"), held_rebuild():
            started = time.monotonic()
            result = subprocess.run(command, env=self.env, capture_output=True, text=True, timeout=13)
            self.assertEqual((result.returncode, result.stdout), (1, ""))
            self.assertEqual(result.stderr.strip(), "hgs: Listing metadata is still rebuilding")
            self.assertGreaterEqual(time.monotonic() - started, 9.8)

    def test_ordinary_listing_keeps_the_shared_fence_identity_at_the_retry_boundary(self):
        from contextlib import contextmanager

        self.ready()
        self.assertEqual(self.complete()["sessions"], [])
        directory = self.state / "listing-metadata"
        args = ("ls", "--json", "--local", "--no-archives")

        @contextmanager
        def held_shared_fence():
            # Keep the certified cut intact and restore the exact Shared
            # objects before letting the private publisher take its gate.
            with (directory / "writer.lock").open("rb") as gate:
                fcntl.flock(gate, fcntl.LOCK_EX)
                self.assertTrue((directory / "index.sqlite3").is_file())
                held = []
                try:
                    for suffix in ("", "-wal", "-shm"):
                        path = directory / ("index.sqlite3" + suffix)
                        if path.exists():
                            parked = path.with_name(path.name + ".fixture-held")
                            path.rename(parked)
                            held.append((parked, path))
                    yield
                finally:
                    for parked, path in reversed(held):
                        parked.rename(path)

        with self.subTest(shared="absent through the deadline"):
            with held_shared_fence():
                started = time.monotonic()
                refused = self.call(*args)
            self.assertGreaterEqual(time.monotonic() - started, 1.8)
            self.assertEqual((refused.returncode, refused.stdout), (1, ""))
            self.assertEqual(refused.stderr.strip(),
                             "hgs: Shared listing write fence is unavailable: "
                             "The session listing index is still being built. Try again shortly.")

        with self.subTest(shared="restored at 400 ms"):
            command = None
            try:
                with held_shared_fence():
                    command = subprocess.Popen([str(HGS), *args], env=self.env,
                                               stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
                    with self.assertRaises(subprocess.TimeoutExpired):
                        command.communicate(timeout=.4)
                stdout, stderr = command.communicate(timeout=5)
                self.assertEqual(command.returncode, 0, stderr)
                self.assertEqual(json.loads(stdout)["sessions"], [])
            finally:
                if command is not None and command.poll() is None:
                    command.kill()
                    command.communicate()

    def test_ordinary_listing_waits_for_shared_after_certified_bootstrap(self):
        from contextlib import closing
        import sqlite3

        record, _ = self.saved(1)
        self.ready()
        self.assertEqual([row["name"] for row in self.complete()["sessions"]], [record["name"]])
        cache = self.state / "listing-metadata"
        args = (str(HGS), "ls", "--json", "--local", "--no-archives")

        for cold_time, recover in [(2.6, True), (9.1, False)]:
            with self.subTest(cold_time=cold_time, recover=recover):
                with (cache / "writer.lock").open("rb") as gate, \
                        closing(sqlite3.connect(cache / "certified/index.sqlite3")) as certified:
                    fcntl.flock(gate, fcntl.LOCK_EX)
                    active = certified.execute("SELECT generation FROM meta WHERE id=1").fetchone()[0]
                    self.assertGreater(active, 0)
                    with certified:
                        certified.execute("UPDATE meta SET generation=0,ready=0 WHERE id=1")
                    with subprocess.Popen(args, env=self.env, stdout=subprocess.PIPE,
                                          stderr=subprocess.PIPE, text=True) as listing:
                        try:
                            started = time.monotonic()
                            with self.assertRaises(subprocess.TimeoutExpired):
                                listing.communicate(timeout=cold_time)
                            with closing(sqlite3.connect(cache / "index.sqlite3", timeout=1,
                                                         isolation_level=None)) as shared:
                                shared.execute("PRAGMA locking_mode=EXCLUSIVE")
                                shared.execute("BEGIN EXCLUSIVE")
                                shared.execute("SELECT writes FROM meta WHERE id=1").fetchone()
                                with certified:
                                    certified.execute("UPDATE meta SET generation=?,ready=1 WHERE id=1", (active,))
                                if recover:
                                    with self.assertRaises(subprocess.TimeoutExpired):
                                        listing.communicate(timeout=.4)
                                else:
                                    stdout, stderr = listing.communicate(timeout=10.6 - cold_time)
                                    self.assertEqual((listing.returncode, stdout), (1, ""))
                                    self.assertEqual(stderr.strip(),
                                                     "hgs: Shared listing write fence is unavailable: database is locked")
                                    self.assertGreaterEqual(time.monotonic() - started, 9.8)
                            if recover:
                                stdout, stderr = listing.communicate(timeout=5)
                                self.assertEqual(listing.returncode, 0, stderr)
                                self.assertEqual([row["name"] for row in json.loads(stdout)["sessions"]],
                                                 [record["name"]])
                        finally:
                            if listing.poll() is None:
                                listing.kill()
                                listing.communicate()

    def test_ordinary_listing_waits_for_shared_sqlite_contention(self):
        from contextlib import closing, contextmanager
        import sqlite3

        record, _ = self.saved(1)
        expected = [record["name"]]
        self.ready()
        self.assertEqual([row["name"] for row in self.complete()["sessions"]], expected)
        directory = self.state / "listing-metadata"
        args = (str(HGS), "ls", "--json", "--local", "--no-archives")

        @contextmanager
        def held_shared_database():
            with (directory / "writer.lock").open("rb") as gate:
                # Leave Certified readable and prevent the worker changing the
                # cut while the private connection holds Shared exclusively.
                fcntl.flock(gate, fcntl.LOCK_EX)
                with closing(sqlite3.connect(directory / "index.sqlite3", timeout=1, isolation_level=None)) as db:
                    self.assertEqual(db.execute("PRAGMA locking_mode=EXCLUSIVE").fetchone()[0], "exclusive")
                    db.execute("BEGIN EXCLUSIVE")
                    db.execute("SELECT writes FROM meta WHERE id=1").fetchone()
                    yield

        with self.subTest(shared="unlocked at 400 ms"):
            command = None
            try:
                with held_shared_database():
                    command = subprocess.Popen(args, env=self.env, stdout=subprocess.PIPE,
                                               stderr=subprocess.PIPE, text=True)
                    with self.assertRaises(subprocess.TimeoutExpired):
                        command.communicate(timeout=.4)
                stdout, stderr = command.communicate(timeout=5)
                self.assertEqual(command.returncode, 0, stderr)
                self.assertEqual([row["name"] for row in json.loads(stdout)["sessions"]], expected)
            finally:
                if command is not None and command.poll() is None:
                    command.kill()
                    command.communicate()

        with self.subTest(shared="locked through the deadline"):
            with held_shared_database():
                started = time.monotonic()
                refused = subprocess.run(args, env=self.env, capture_output=True, text=True, timeout=5)
                elapsed = time.monotonic() - started
            self.assertEqual((refused.returncode, refused.stdout), (1, ""))
            self.assertEqual(refused.stderr.strip(), "hgs: Shared listing write fence is unavailable: database is locked")
            self.assertGreaterEqual(elapsed, 1.8)

    def test_one_ordinary_listing_recovers_from_a_pending_shared_publisher(self):
        directory = self.state / "listing-metadata"
        directory.mkdir(mode=0o700)
        lease = directory / "worker.lock"
        lease.touch(mode=0o600)
        status = directory / "certified/worker-status.json"
        args = (str(HGS), "ls", "--json", "--local", "--no-archives")

        with lease.open("rb") as gate:
            # Delay Shared alone so Certified observes the pending fence
            # before the worker can create the Shared index.
            fcntl.flock(gate, fcntl.LOCK_EX)
            with subprocess.Popen(args, env=self.env, stdout=subprocess.PIPE,
                                  stderr=subprocess.PIPE, text=True) as command:
                try:
                    deadline = time.monotonic() + 1.5
                    # The worker may publish its initial building heartbeat
                    # before attempting to open the Shared fence.
                    observed = {}
                    while time.monotonic() < deadline:
                        if status.exists():
                            observed = json.loads(status.read_text())
                            if observed["state"] != "building":
                                break
                        time.sleep(.005)
                    self.assertEqual(observed["state"], "unavailable")
                    self.assertIn("Shared listing write fence is unavailable", observed["reason"])
                    self.assertFalse((directory / "index.sqlite3").exists())
                    fcntl.flock(gate, fcntl.LOCK_UN)
                    stdout, stderr = command.communicate(timeout=5)
                finally:
                    if command.poll() is None:
                        command.kill()
        self.assertEqual(command.returncode, 0, stderr)
        self.assertEqual(json.loads(stdout)["sessions"], [])

    def test_indexed_watch_cold_coverage_keeps_one_stream_until_the_first_complete_catalog(self):
        from test_watch import Stream

        for n in range(2):self.saved(n)
        directory=self.state/'listing-metadata';directory.mkdir(mode=0o700)
        lock=directory/'writer.lock';lock.touch(mode=0o600)
        with lock.open('rb') as gate:
            fcntl.flock(gate,fcntl.LOCK_EX)
            stream=Stream(self,executable=HGS)
            self.assertEqual(stream.next()['t'], 'hello')
            stream.quiet(lambda frame:frame.get('topic')=='catalog' and frame['t'] in ('error','snapshot'),.5)
            fcntl.flock(gate,fcntl.LOCK_UN)
        frames,rows=self.watch_snapshot(stream)
        self.assertTrue(frames[-1]['last'])
        self.assertEqual({item['row']['name'] for item in rows},{f'codex/example/session-{n:04}' for n in range(2)})
        self.assertFalse(any(frame['t']=='error' and frame.get('topic')=='catalog' for frame in stream.seen))
        self.assertEqual(stream.close(),0)

    def test_indexed_watch_reports_a_broken_cache_and_honors_explicit_disable(self):
        from test_watch import Stream

        record, _ = self.saved(1)
        directory = self.state / 'listing-metadata'
        directory.mkdir(mode=0o700)
        enabled = directory / 'enabled'
        enabled.write_text('1\n')
        enabled.chmod(0o600)
        (directory / 'certified').touch(mode=0o600)
        stream = Stream(self, executable=HGS)
        failure = stream.next(lambda frame: frame['t'] == 'error')
        self.assertEqual((failure['code'], failure['topic']), ('listing_failed', 'catalog'))
        self.assertFalse(any(frame['t'] == 'snapshot' for frame in stream.seen))
        self.assertEqual(self.call('listing-index', 'disable', '--json').returncode, 0)
        _, rows = self.watch_snapshot(stream)
        self.assertEqual([item['row']['name'] for item in rows], [record['name']])
        self.assertEqual(stream.close(), 0)

    def test_indexed_watch_slices_a_catalog_with_twenty_six_canonical_overlays(self):
        from test_watch import Stream

        records = [self.saved(n) for n in range(66)]
        for record, path in records[:26]:
            record['pausing'] = {}
            path.write_text(json.dumps(record))
        parent, _ = max(records[:26], key=lambda item: item[1])
        child, child_path = min(records, key=lambda item: item[1])
        self.assertNotEqual(child['name'], parent['name'])
        child['parent'] = dict(schema=1, machine='11111111-1111-4111-8111-111111111111',
                               host='example', name=parent['name'], session_id=parent['session_id'],
                               run_id=parent['run_id'], conversation_id=parent['conversation_id'],
                               source='manual', at=1)
        child_path.write_text(json.dumps(child))
        self.ready()

        expected = []
        cursor = None
        for _ in range(10):
            args = ('--cursor', cursor) if cursor else ()
            page = self.complete('--paged', '--page-size', '8', *args)
            expected.extend(page['sessions'])
            cursor = page['listing_page']['next_cursor']
            if cursor is None:
                break
        self.assertEqual(len(expected), len(records))
        self.assertIsNone(cursor)
        self.assertEqual(next(row for row in expected if row['name'] == child['name'])['parent']['state'], 'saved')

        stream = Stream(self, executable=HGS)
        self.assertEqual(stream.next()['t'], 'hello')
        received = []
        while True:
            frame = stream.next(lambda value: value.get('topic') == 'catalog')
            self.assertEqual(frame['t'], 'snapshot', frame)
            received.extend(item['row'] for item in frame['items'])
            if frame['last']:
                break
        self.assertEqual([row['name'] for row in received], [row['name'] for row in expected])
        self.assert_rows(expected, received)

        record, path = records[0]
        record['prompt'] = 'A changed overlay on the original Watch'
        staged = path.with_suffix('.fixture-stage')
        staged.write_text(json.dumps(record))
        staged.replace(path)

        def updated(value):
            if value.get('topic') != 'catalog':
                return False
            self.assertEqual(value['t'], 'delta', value)
            return any(item['row'].get('prompt') == record['prompt'] for item in value['upsert'])

        stream.next(updated, timeout=15)
        self.assertEqual(stream.close(), 0)

    def test_indexed_watch_slices_canonical_bytes_before_the_next_row(self):
        from test_watch import Stream

        names = set()
        for number in range(2):
            record, path = self.saved(number)
            record.update(pausing={}, private_blob='x' * (9 << 20))
            path.write_text(json.dumps(record))
            names.add(record['name'])
        self.ready()
        stream = Stream(self, executable=HGS)
        self.assertEqual(stream.next()['t'], 'hello')
        frame = stream.next(lambda value: value.get('topic') == 'catalog')
        self.assertEqual(frame['t'], 'snapshot', frame)
        self.assertTrue(frame['last'])
        self.assertEqual({item['row']['name'] for item in frame['items']}, names)
        self.assertEqual(stream.close(), 0)

    def test_resident_worker_keeps_large_incremental_seed_copy_bounded_and_live(self):
        sources=[]
        for n in range(213):
            record,path=self.saved(n)
            record['recovery_user_text']='r'*(8<<10)
            path.write_text(json.dumps(record));sources.append((record,path))
        self.ready()
        previous=json.loads(self.call('listing-index','status','--json').stdout)['generation']
        aggregate=seed_aggregate(self.state,previous)
        self.assertEqual(aggregate[0],213);self.assertGreater(aggregate[1],512<<10)
        states=[];bodies=[]
        for round in range(3):
            record,path=sources[round*91]
            record['last_event_at']=123+round
            staged=path.with_suffix('.fixture-staged')
            staged.write_text(json.dumps(record));staged.replace(path)
            status,body,raw,attempts=resident_body_after(self,self.state,previous)
            states.extend(attempts)
            self.assertGreater(status['generation'],previous);previous=status['generation']
            expected={str(path):path.read_bytes() for _,path in sources}
            rows=body['sessions']
            self.assertEqual(len(rows),213)
            self.assertEqual({row['name'] for row in rows},{record['name'] for record,_ in sources})
            self.assert_rows(self.canonical(),rows)
            self.assertEqual({str(path):path.read_bytes() for _,path in sources},expected,'repair changed canonical bytes')
            self.assertTrue(worker_leased(self.state),'resident worker lost its lease after ls')
            bodies.append(len(json.dumps(body).encode()))
        print(json.dumps(dict(control='resident-incremental-large-seeds',sessions=213,rounds=3,current=status['generation'],observations=len(states),seed_aggregate=aggregate,body_bytes=bodies)),flush=True)

    def test_qualified_linux_ordinary_listing_bootstraps_without_a_switch(self):
        expected={self.saved(n)[0]['name'] for n in range(300)}
        body=self.complete()
        self.assertEqual({row['name'] for row in body['sessions']},expected)
        status=json.loads(self.call('listing-index','status','--json').stdout)
        self.assertTrue(status['enabled']);self.assertEqual(status['state'],'ready')

    def test_unavailable_native_and_terminal_rows_match_the_canonical_projection(self):
        self.saved(1)
        self.native('dsh',id_layout=True)
        self.native('opencode')
        expected=self.canonical()
        self.ready()
        self.assert_rows(expected,self.complete()['sessions'])

    def test_complete_saved_public_rows_cover_the_summary_and_private_transition_matrix(self):
        for n,case in enumerate(['recipe','error','settings','quiet','system-prompt','id','children','account','fork','provider-error','transition','unknown','kimi-main','claude-internal','announced-child','external-child','kimi-roster']):
            record,path=self.saved(n)
            record.update(model='example-model',effort='medium',last_message='Public reply',reply_id=f'reply-{n}',last_reply_at=1)
            if case=='error':record['error']='Native fixture failed'
            if case=='settings':record['pending_settings']=dict(request_id='settings-1',model='next',effort='high');record['expected_id']='waiting'
            if case=='quiet':record['keep_warm_quiet']=dict(prompt='Original request',last_message='Original reply')
            if case=='system-prompt':record['prompt']='<task-notification><task-id>example</task-id><summary>Done</summary><result>'+('x'*600)+'</result></task-notification>'
            if case=='id':
                path.unlink();folder=self.state/'sessions';folder.mkdir(exist_ok=True);path=folder/(record['session_id']+'.json');record['layout']='id'
            if case=='children':record['subagents']=dict(child=dict(name='Worker',state='working',prompt='Child work',started=12))
            if case=='account':record['account_binding']=dict(id='fixture-account',agent='codex',home=str(self.root/'account'))
            if case=='fork':record.update(fork_parent_id='parent-conversation',fork_source_name='codex/example/source')
            if case=='provider-error':record['provider_error']=dict(kind='authentication',detail='Native authentication failed',at=9)
            if case=='transition':record['pausing']=dict(private='never-cache-confirmation')
            if case=='unknown':record.update(phase='unknown',activity='unknown')
            if case in ('kimi-main','claude-internal'):
                agent='kimi' if case=='kimi-main' else 'claude';path.unlink();record.update(agent=agent,name=record['name'].replace('codex/',agent+'/'),base=[agent],phase='working',activity='busy',main_done=True,active_tools={})
                record['subagents']={'main':dict(name='main',state='working')} if agent=='kimi' else {'internal':dict(name='internal',state='working')}
                path=self.state/(hashlib.sha256(record['name'].encode()).hexdigest()+'.json')
            if case in ('announced-child','external-child'):
                record.update(phase='working',activity='busy',main_done=True)
                record['subagents']={'child':dict(name='child',state='working',announced=case=='announced-child',external=case=='external-child',updated=1,started=1)}
            if case=='kimi-roster':
                path.unlink();record.update(agent='kimi',name=record['name'].replace('codex/','kimi/'),base=['kimi'],kimi_native_roster=True,subagent_groups_complete=True)
                path=self.state/(hashlib.sha256(record['name'].encode()).hexdigest()+'.json')
            path.write_text(json.dumps(record))
        expected=self.canonical();self.ready();self.assert_rows(expected,self.complete()['sessions'])

    def test_parent_outside_the_requested_page_keeps_its_state(self):
        parent,_=self.saved(1);child,path=self.saved(2)
        child['parent']=dict(schema=1,machine='11111111-1111-4111-8111-111111111111',host='example',
                             name=parent['name'],session_id=parent['session_id'],run_id=parent['run_id'],
                             conversation_id=parent['conversation_id'],source='manual',at=1)
        path.write_text(json.dumps(child));expected=self.canonical();self.ready()
        page=self.complete('--paged','--page-size','1');rows=page['sessions']
        token=page['listing_page']['next_cursor']
        while token:
            page=self.complete('--paged','--page-size','1','--cursor',token)
            rows.extend(page['sessions']);token=page['listing_page']['next_cursor']
        self.assert_rows(expected,rows)

    def test_resident_deepseek_rows_keep_reply_and_person_attention(self):
        import socket
        import threading
        record,path=self.native('dsh')
        record['parent']=dict(schema=1,machine='11111111-1111-4111-8111-111111111111',host='example',
                              name='claude/example/lead',session_id=str(uuid.uuid4()),run_id='lead-run',conversation_id='lead-conversation',source='launch',at=1)
        path.write_text(json.dumps(record))
        host=self.state/'dsh/hosts'/hashlib.sha256(record['agent_home'].encode()).hexdigest()[:16]
        host.mkdir(parents=True)
        server=socket.socket(socket.AF_UNIX);server.bind(str(host/'host.sock'));server.listen();server.settimeout(.05)
        stop=threading.Event();requests=[]
        item=dict(sessionId=record['conversation_id'],agentAvailable=True,running=False,updatedAt=1000000,
                  projections=dict(values=dict(turnOutline=[dict(turn=3,seq=3,prompt='Public request',response='Public reply')])),
                  pendingQuestions=[dict(id='person-question',questions=[],approval=True)])
        def serve():
            while not stop.is_set():
                try:client,_=server.accept()
                except socket.timeout:continue
                with client:
                    request=json.loads(client.makefile('rb').readline());requests.append(request['method'])
                    value=dict(generation='private-generation',items=[item]) if request['method']=='list' else {}
                    client.sendall((json.dumps(dict(ok=True,value=value))+'\n').encode())
        thread=threading.Thread(target=serve,daemon=True);thread.start()
        try:
            expected=self.canonical();self.ready();actual=self.complete()['sessions']
            self.assert_rows(expected,actual)
            row=next(row for row in actual if row['name']==record['name'])
            self.assertEqual((row['phase'],row['human_request']),('input',True))
            self.assertEqual(row['reply_id'],'dsh-turn-3')
            self.assertTrue(set(requests)<=set(['list','inspect']))
            self.assertEqual(json.loads(path.read_text()),record)
        finally:
            stop.set();thread.join(timeout=2);server.close()

    def test_slow_native_providers_keep_membership_with_one_bounded_observation_clock(self):
        import http.server
        import socket
        import threading
        record,path=self.native('dsh');before=path.read_bytes()
        host=self.state/'dsh/hosts'/hashlib.sha256(record['agent_home'].encode()).hexdigest()[:16];host.mkdir(parents=True)
        server=socket.socket(socket.AF_UNIX);server.bind(str(host/'host.sock'));server.listen();server.settimeout(.05)
        stop=threading.Event();clients=[]
        def reply(client):
            with client:
                client.recv(4096);stop.wait(3)
                try:client.sendall(b'{"ok":true,"value":{"items":[]}}\n')
                except BrokenPipeError:pass
        def serve():
            while not stop.is_set():
                try:client,_=server.accept()
                except socket.timeout:continue
                thread=threading.Thread(target=reply,args=(client,),daemon=True);clients.append(thread);thread.start()
        thread=threading.Thread(target=serve,daemon=True);thread.start()
        try:
            self.ready();self.complete()  # settle lazy public overlays before timing one call
            started=time.monotonic();reply=self.call('ls','--json','--local','--no-archives');elapsed=time.monotonic()-started
            self.assertEqual(reply.returncode,0,reply.stderr);rows=json.loads(reply.stdout)['sessions']
            self.assertLess(elapsed,1.8,'native read ignored the shared one-second deadline')
            self.assertEqual([row['name'] for row in rows],[record['name']]);self.assertEqual(rows[0]['activity'],'unknown')
            self.assertEqual(path.read_bytes(),before)
        finally:
            stop.set();thread.join(timeout=2);server.close()
            for client in clients:client.join(timeout=2)
        path.unlink();record,path=self.native('opencode');record['service']='opencode2';path.write_text(json.dumps(record));before=path.read_bytes()
        stop=threading.Event()
        class Slow(http.server.BaseHTTPRequestHandler):
            def log_message(self,*_):pass
            def do_GET(self):
                stop.wait(3)
                try:self.send_response(200);self.end_headers();self.wfile.write(b'{}')
                except BrokenPipeError:pass
        http=http.server.ThreadingHTTPServer(('127.0.0.1',0),Slow);thread=threading.Thread(target=http.serve_forever,daemon=True);thread.start()
        registration=Path(self.env['XDG_STATE_HOME'])/'opencode/service.json';registration.parent.mkdir(parents=True,exist_ok=True)
        registration.write_text(json.dumps(dict(id='slow-private-service',pid=os.getpid(),url=f'http://127.0.0.1:{http.server_port}',version='2.0.32',password=None)))
        try:
            self.complete()
            started=time.monotonic();reply=self.call('ls','--json','--local','--no-archives');elapsed=time.monotonic()-started
            self.assertEqual(reply.returncode,0,reply.stderr);rows=json.loads(reply.stdout)['sessions']
            self.assertLess(elapsed,1.8,'native HTTP read ignored the shared deadline')
            self.assertEqual([row['name'] for row in rows],[record['name']]);self.assertEqual(path.read_bytes(),before)
        finally:stop.set();http.shutdown();http.server_close();thread.join(timeout=2)

    def test_opencode_current_and_legacy_rows_use_the_same_readonly_normalizer(self):
        import http.server
        import threading
        document=json.loads((Path(__file__).resolve().parent/'fixtures/opencode2/openapi-2.0.32.json').read_text())
        current,path=self.native('opencode');current['service']='opencode2';path.write_text(json.dumps(current))
        legacy=dict(current,name='opencode/example/legacy',session_id=str(uuid.uuid4()),conversation_id='ses_legacy')
        legacy.pop('service');legacy_path=path.parent/(hashlib.sha256(legacy['name'].encode()).hexdigest()+'.json');legacy_path.write_text(json.dumps(legacy))
        seen=[]
        class Server(http.server.BaseHTTPRequestHandler):
            def log_message(self,*_):pass
            def do_GET(self):
                seen.append(self.path);code=200
                if self.path=='/api/info':value=dict(version='2.0.32',pid=os.getpid(),urls=[])
                elif self.path=='/openapi.json':value=document
                elif self.path=='/api/session/active':value=dict(data={})
                elif self.path=='/api/experimental/migration/v1':value=dict(data=dict(status='completed'))
                elif self.path=='/api/session/ses_native':value=dict(data=dict(id='ses_native',location=dict(directory=current['cwd'])))
                elif self.path=='/api/session/ses_legacy':code=404;value=dict(message='Not found')
                elif self.path.startswith('/api/session/ses_native/'):
                    value=dict(data=[],nextCursor=None)
                else:code=404;value=dict(message='Not found')
                raw=json.dumps(value).encode();self.send_response(code);self.send_header('Content-Type','application/json');self.send_header('Content-Length',str(len(raw)));self.end_headers();self.wfile.write(raw)
            def do_POST(self):
                seen.append('POST '+self.path);self.send_error(405)
        server=http.server.ThreadingHTTPServer(('127.0.0.1',0),Server);thread=threading.Thread(target=server.serve_forever,daemon=True);thread.start()
        registration=Path(self.env['XDG_STATE_HOME'])/'opencode/service.json';registration.parent.mkdir(parents=True)
        registration.write_text(json.dumps(dict(id='private-service',pid=os.getpid(),url=f'http://127.0.0.1:{server.server_port}',version='2.0.32',password=None)))
        try:
            expected=self.canonical();self.ready();actual=self.complete()['sessions'];self.assert_rows(expected,actual)
            row=next(row for row in actual if row['name']==legacy['name'])
            self.assertEqual(row['activity_summary'],'OpenCode 1 conversation')
            self.assertEqual(json.loads(path.read_text()),current);self.assertEqual(json.loads(legacy_path.read_text()),legacy)
            self.assertFalse(any(request.startswith('POST ') for request in seen))
        finally:server.shutdown();server.server_close();thread.join(timeout=2)

    def test_small_default_off_listing_keeps_full_public_rows_without_an_index(self):
        directory=self.state/'listing-metadata';directory.mkdir(exist_ok=True);(directory/'disabled').write_text('1\n');(directory/'disabled').chmod(0o600)
        self.saved(1);self.saved(2);expected=self.canonical()
        self.assert_rows(expected,self.complete()['sessions'])
        self.assertFalse((self.state/'listing-metadata/certified/index.sqlite3').exists())

    def test_default_off_large_inventory_refuses_before_full_record_loading(self):
        directory=self.state/'listing-metadata';directory.mkdir(exist_ok=True);(directory/'disabled').write_text('1\n');(directory/'disabled').chmod(0o600)
        for n in range(300):
            self.saved(n)
        reply=self.call('ls','--json','--local','--no-archives')
        self.assertNotEqual(reply.returncode,0,'large default-off ls silently loaded the whole inventory')
        self.assertEqual(reply.stdout,'','a refused complete listing leaked a partial body')
        self.assertIn('listing',reply.stderr.lower())
        self.assertFalse((self.state/'listing-metadata/certified/index.sqlite3').exists(),'disabled listing created an index')

    def test_enabled_corrupt_index_never_falls_back_to_whole_records(self):
        record,path=self.saved(1)
        original=path.read_bytes()
        directory=self.state/'listing-metadata';directory.mkdir(mode=0o700)
        (directory/'enabled').write_text('1\n')
        (directory/'enabled').chmod(0o600)
        (directory/'certified').mkdir(mode=0o700)
        (directory/'certified/index.sqlite3').write_bytes(b'corrupt private display index')
        coverage = self.state/'listing-coverage-v1'
        coverage.mkdir(mode=0o700)
        lock = coverage/'certified-worker.lock'
        lock.touch(mode=0o600)
        with lock.open('rb') as lease:
            fcntl.flock(lease,fcntl.LOCK_EX|fcntl.LOCK_NB)
            reply=self.call('ls','--json','--local','--no-archives')
        self.assertNotEqual(reply.returncode,0,'enabled corrupt index used a whole-record rescue')
        self.assertEqual(reply.stdout,'')
        self.assertEqual(path.read_bytes(),original)

    def test_byte_preflight_and_late_response_limits_never_publish_partial_json(self):
        directory=self.state/'listing-metadata';directory.mkdir(exist_ok=True);(directory/'disabled').write_text('1\n');(directory/'disabled').chmod(0o600)
        for n in range(2):
            record,path=self.saved(n);record['private_blob']='x'*(9<<20);path.write_text(json.dumps(record))
        reply=self.call('ls','--json','--local','--no-archives')
        self.assertNotEqual(reply.returncode,0);self.assertEqual(reply.stdout,'')
        self.assertIn('byte budget',reply.stderr)
        for path in self.state.glob('*.json'):path.unlink()
        self.saved(3);self.ready()
        (self.root/'config/projects.local').write_text(''.join(f'project-{n}=/srv/example/'+('x'*1024)+'\n' for n in range(1024)))
        reply=self.call('ls','--json','--local','--no-archives','--paged')
        self.assertNotEqual(reply.returncode,0);self.assertEqual(reply.stdout,'')
        self.assertIn('response bound',reply.stderr)

    def test_invalid_pages_refuse_without_changing_the_canonical_record(self):
        _,path=self.saved(1);before=path.read_bytes();self.ready()
        for extra in [('--paged','--page-size','0'),('--cursor','invalid'),('--paged','--cursor','invalid')]:
            result=self.call('ls','--json','--local','--no-archives',*extra)
            self.assertNotEqual(result.returncode,0);self.assertEqual(result.stdout,'')
        self.assertEqual(path.read_bytes(),before)

    def test_invalid_cursor_refuses_before_canonical_writer_admission(self):
        self.saved(1)
        self.ready()
        args = ('ls', '--json', '--local', '--no-archives', '--paged', '--cursor', 'invalid')
        expected = self.call(*args)
        self.assertEqual((expected.returncode, expected.stdout), (1, ''))
        self.assertTrue(expected.stderr.strip())
        self.assertNotIn('canonical writer', expected.stderr)

        lock = self.state / '.lock'
        lock.touch(mode=0o600)
        with lock.open('rb') as writer:
            fcntl.flock(writer, fcntl.LOCK_EX)
            started = time.monotonic()
            refused = self.call(*args)
            elapsed = time.monotonic() - started

        self.assertEqual((refused.returncode, refused.stdout), (1, ''))
        self.assertEqual(refused.stderr, expected.stderr, f'parse refusal changed after {elapsed:.3f}s')
        self.assertLess(elapsed, 2.0, 'malformed cursor waited for the canonical writer')

    def test_certified_page_distinguishes_directory_timestamps_from_membership(self):
        records = [self.saved(i) for i in (1, 2)]
        self.ready()
        first = self.complete('--paged', '--page-size', '1')
        cursor = first['listing_page']['next_cursor']
        self.assertTrue(cursor)
        published = first['sessions'][0]['name']
        first_path = next(path for record, path in records if record['name'] == published)
        second_record, second_path = next((record, path) for record, path in records if record['name'] != published)
        args = ('ls', '--json', '--local', '--no-archives', '--paged', '--page-size', '1', '--cursor', cursor)

        with (self.state / 'listing-coverage-v1' / 'launch.lock').open('rb') as launch:
            fcntl.flock(launch, fcntl.LOCK_EX)
            self.stop_listing_worker()
            (self.state / 'listing-metadata' / 'disabled').unlink()
            before = self.call(*args)
            self.assertEqual(before.returncode, 0, before.stderr)
            entries = set(self.state.iterdir())
            directory = self.state.stat()
            os.utime(self.state, ns=(directory.st_atime_ns, directory.st_mtime_ns + 2_000_000_000))
            self.assertEqual(self.state.stat().st_ino, directory.st_ino)
            self.assertEqual(set(self.state.iterdir()), entries)
            touched = self.call(*args)
            self.assertEqual(touched.returncode, 0, touched.stderr)
            self.assert_rows(json.loads(before.stdout)['sessions'], json.loads(touched.stdout)['sessions'])

            self.env['ZERUS_LISTING_REFUSALS'] = '1'
            outside = self.root / 'absent-binding'
            with self.subTest(change='added'):
                _, addition = self.saved(3)
                refused = self.call(*args)
                addition.unlink()
                self.assertEqual((refused.returncode, refused.stdout), (1, ''))
                self.assertIn('directory_stamp_changed=true', refused.stderr)

            restored = self.call(*args)
            self.assertEqual(restored.returncode, 0, restored.stderr)
            staged = self.root / 'replacement-binding'
            staged.write_text(json.dumps({**second_record, 'prompt': 'A different stored request'}))
            staged.replace(second_path)
            refused = self.call(*args)
            self.assertEqual((refused.returncode, refused.stdout), (1, ''))
            self.assertIn('directory_stamp_changed=true', refused.stderr)

            for replaced in (False, True):
                with self.subTest(change='replaced name' if replaced else 'removed'):
                    first_path.rename(outside)
                    if replaced:
                        _, addition = self.saved(3)
                    refused = self.call(*args)
                    if replaced:
                        addition.unlink()
                    outside.rename(first_path)
                    self.assertEqual((refused.returncode, refused.stdout), (1, ''))
                    self.assertIn('directory_stamp_changed=true', refused.stderr)

    def test_resident_worker_refreshes_timestamp_only_witness(self):
        import sqlite3
        from contextlib import closing

        count = int(os.environ.get('ZERUS_LISTING_ROSTER_SCALE', '20000'))
        self.assertIn(count, (5_000, 20_000, 64 << 10))
        sessions = self.state / 'sessions'
        sessions.mkdir()
        for i in range(count):
            session = str(uuid.UUID(int=i + 1))
            record = dict(version=1, layout='id', name=f'codex/example/session-{i:05}',
                          agent='codex', run_id=f'run-{i}', session_id=session,
                          conversation_id=str(uuid.UUID(int=count + i + 1)),
                          created=1, updated=1, phase='interrupted', activity='idle',
                          cwd='/srv/example', base=['codex'], prompt='Public request')
            (sessions / f'{session}.json').write_text(json.dumps(record))
        # Directly seeded bindings skip normal state initialization. Create
        # the first listing's root entries before the worker certifies them.
        (self.state / '.lock').touch(mode=0o600)
        for directory in ('metadata-cache', 'scan-cache', 'telemetry'):
            (self.state / directory).mkdir(mode=0o700)
        certified = self.ready(timeout=60)

        index = self.state / 'listing-metadata/certified/index.sqlite3'

        def witness():
            return db.execute(
                'SELECT m.epoch,m.generation,m.ready,m.revision,g.high_water,g.dirs '
                'FROM meta m JOIN generations g ON g.generation=m.generation WHERE m.id=1'
            ).fetchone()

        def root_stamp():
            native = self.state.stat()
            modified = divmod(native.st_mtime_ns, 1_000_000_000)
            changed = divmod(native.st_ctime_ns, 1_000_000_000)
            return [native.st_dev, native.st_ino, *modified, native.st_size, list(changed)]

        # Keep both WALs open through the probe. Unlike the fixed Shared
        # fence, each Certified query must see the latest worker commit.
        with (self.shared_reader(),
              closing(sqlite3.connect(index.as_uri() + '?mode=ro', uri=True, timeout=1,
                                      isolation_level=None)) as db,
              (self.state / 'listing-coverage-v1/launch.lock').open('rb') as launch):
            # Only the already running worker can update the directory witness.
            fcntl.flock(launch, fcntl.LOCK_EX)
            self.assertTrue(worker_leased(self.state))
            pinned = witness()
            self.assertIsNotNone(pinned, 'worker has no complete initial generation')
            # begin() allocates a serial for every scan, including abandoned
            # ones. Pin the first *certified* generation, before either page.
            self.assertGreater(certified, 0)
            self.assertEqual(pinned[1:3], (certified, 1), 'worker replaced the initial certified cut')
            complete = db.execute('SELECT generation FROM generations WHERE complete=1 LIMIT 2').fetchall()
            self.assertEqual(complete, [(certified,)], 'multiple bootstrap publications')
            rows = db.execute('SELECT COUNT(*) FROM snapshots WHERE generation=?', (certified,)).fetchone()
            self.assertEqual(rows, (count,), 'incomplete bootstrap roster')
            initial_root = root_stamp()
            self.assertEqual(json.loads(pinned[-1])[0], initial_root, 'root changed after certification')
            args = ('ls', '--json', '--local', '--no-archives', '--paged', '--page-size', '2')
            first = self.call(*args)
            self.assertEqual(first.returncode, 0, first.stderr)
            first = json.loads(first.stdout)
            self.assertEqual(first['listing_page']['generation'], pinned[1])
            self.assertEqual(root_stamp(), initial_root, 'first page changed the certified root')
            cursor = first['listing_page']['next_cursor']
            self.assertTrue(cursor)
            args = (*args, '--cursor', cursor)
            initial = self.call(*args)
            self.assertEqual(initial.returncode, 0, initial.stderr)
            initial = json.loads(initial.stdout)
            self.assertEqual(pinned[1], initial['listing_page']['generation'])
            self.assertEqual(witness(), pinned, 'initial pages used different certified cuts')
            self.assertEqual(root_stamp(), initial_root, 'initial continuation changed the certified root')

            old = sessions.stat()
            started = time.monotonic()
            os.utime(sessions, ns=(old.st_atime_ns, old.st_mtime_ns + 2_000_000_000))
            samples = []

            def read_continuation():
                start = time.monotonic()
                reply = self.call(*args)
                samples.append({'status': reply.returncode, 'ms': round((time.monotonic() - start) * 1000, 1)})
                if reply.returncode != 0:
                    self.assertEqual(reply.stdout, '')
                    samples[-1]['reason'] = reply.stderr.strip()[-256:]
                    return False
                body = json.loads(reply.stdout)
                self.assertEqual(body['listing_page'], initial['listing_page'])
                self.assert_rows(initial['sessions'], body['sessions'])
                return True

            read_continuation()
            current = witness()
            saw_unready = current is None or not current[2]
            while (current == pinned or current is None or not current[2]) and time.monotonic() < started + 12:
                self.assertTrue(worker_leased(self.state))
                read_continuation()
                time.sleep(.025)
                current = witness()
                saw_unready |= current is None or not current[2]
            observed_ms = round((time.monotonic() - started) * 1000, 1)
            print(json.dumps({'records': count, 'initial_generation': pinned[1],
                              'generation': current[1] if current else None,
                              'witness_refreshed': bool(current and current[:-1] == pinned[:-1] and current[-1] != pinned[-1]),
                              'witness_observed_ms': observed_ms, 'saw_unready': saw_unready,
                              'read_count_before_observation': len(samples),
                              'first_reads': samples[:9]}), flush=True)
            self.assertIsNotNone(current, 'worker lost its certified cut')
            self.assertEqual(current[:-1], pinned[:-1], 'worker replaced or invalidated the certified cut')
            self.assertFalse(saw_unready, 'worker invalidated a timestamp-only cut during refresh')
            self.assertNotEqual(current[-1], pinned[-1], 'resident worker did not refresh the directory witness')

            for attempt in range(3):
                with self.subTest(attempt=attempt):
                    self.assertTrue(read_continuation(), f'refreshed cut refused its original continuation: {samples[-1]}')
                    self.assertEqual(witness(), current)
                    self.assertTrue(worker_leased(self.state))
            print(json.dumps({'records': count, 'reads_after_refresh': samples[-3:]}), flush=True)

    def test_continuation_refuses_replaced_binding_from_the_previous_page(self):
        records = [self.saved(i) for i in (1, 2, 3)]
        self.ready()
        with (self.state / 'listing-coverage-v1' / 'launch.lock').open('rb') as launch:
            fcntl.flock(launch, fcntl.LOCK_EX)
            self.stop_listing_worker()
            (self.state / 'listing-metadata' / 'disabled').unlink()

            first = self.complete('--paged', '--page-size', '1')
            self.assertEqual(len(first['sessions']), 1)
            cursor = first['listing_page']['next_cursor']
            self.assertTrue(cursor)
            published = first['sessions'][0]['name']
            record, path = next((record, path) for record, path in records if record['name'] == published)
            args = ('ls', '--json', '--local', '--no-archives', '--paged', '--page-size', '1', '--cursor', cursor)
            before = self.call(*args)
            self.assertEqual(before.returncode, 0, before.stderr)
            self.assertNotEqual(json.loads(before.stdout)['sessions'][0]['name'], published)

            staged = self.root / 'replacement-binding'
            staged.write_text(json.dumps({**record, 'prompt': 'A different stored request'}))
            staged.replace(path)
            refused = self.call(*args)
            self.assertEqual((refused.returncode, refused.stdout), (1, ''))
            self.assertIn('no complete body returned', refused.stderr)

    def test_a_poisoned_display_completion_cannot_authorize_canonical_archival(self):
        import sqlite3
        import contextlib
        _,path=self.saved(1);original=path.read_bytes();self.ready()
        database=self.state/'listing-metadata/certified/index.sqlite3'
        with contextlib.closing(sqlite3.connect(database,timeout=1)) as connection:
            source,raw=connection.execute('SELECT source,seed FROM sources WHERE tombstone=0').fetchone()
            envelope=json.loads(raw);hint=envelope['record']
            hint.update(phase='ended',conversation_state='ended',completion_source='supervisor',completion_reason='clean_exit',exit_code=0,termination_signal=None)
            hint['session_end']=dict(run_id=hint['run_id'],conversation_id=hint['conversation_id'],reason='other',at=1)
            encoded=json.dumps(hint,sort_keys=True,separators=(',',':'),ensure_ascii=False)
            envelope['digest']=hashlib.sha256(encoded.encode()).hexdigest()
            connection.execute('UPDATE sources SET seed=? WHERE source=?',(json.dumps(envelope,separators=(',',':'),sort_keys=True),source))
            connection.commit()
        deadline=time.monotonic()+3
        while time.monotonic()<deadline:
            self.assertTrue(path.exists(),'advisory completion evidence retired the canonical binding')
            self.assertEqual(path.read_bytes(),original)
            self.assertFalse(list((self.state/'archives').glob('*.json')))
            time.sleep(.05)

    def test_background_canonical_reconciliation_keeps_pending_termination(self):
        paths=[]
        for n in range(2):
            record,path=self.saved(n);old=record['name'];record.update(agent='claude',name=old.replace('codex/','claude/'),phase='ended',conversation_state='ended',base=['claude'],pid=None,process_start=None,exit_code=0)
            record['session_end']=dict(run_id=record['run_id'],conversation_id=record['conversation_id'],reason='prompt_input_exit',at=1)
            if n==1:record['terminating']=dict(request_id='original-termination',unknown=True)
            path.unlink();path=self.state/(hashlib.sha256(record['name'].encode()).hexdigest()+'.json');path.write_text(json.dumps(record));paths.append(path)
        # Bootstrap the display index while the canonical writer is held.
        # No retirement is allowed until it is released. Measure the resident
        # worker's independent reconciliation from that point, without ls.
        original = [path.read_bytes() for path in paths]
        lock = self.state / '.lock'
        lock.touch(mode=0o600)
        with lock.open('rb') as guard:
            fcntl.flock(guard, fcntl.LOCK_EX)
            self.ready()
            self.assertEqual([path.read_bytes() for path in paths], original)
            self.assertFalse(list((self.state / 'archives').glob('*.json')))
        deadline=time.monotonic()+8
        while paths[0].exists() and time.monotonic()<deadline:time.sleep(.05)
        self.assertFalse(paths[0].exists(),'canonical clean exit never reconciled outside ls/recovery policy')
        self.assertTrue(paths[1].exists(),'display worker retired a pending termination')
        self.assertEqual(paths[1].read_bytes(), original[1])
        archives = list((self.state / 'archives').glob('*.json'))
        self.assertEqual(len(archives), 1)
        archived, expected = json.loads(archives[0].read_bytes()), json.loads(original[0])
        for key in ('session_id', 'run_id', 'conversation_id'):
            self.assertEqual(archived[key], expected[key])

    def test_background_reconciliation_retires_a_binding_already_in_the_archive(self):
        # A writer can lose its time slice after publishing the archive but
        # before retiring the binding. Model the next worker's first read.
        record, path = self.saved(0)
        record.update(phase='ended', pid=None, process_start=None)
        path.write_text(json.dumps(record))
        archives = self.state / 'archives'
        archives.mkdir(mode=0o700)
        archive_id = str(uuid.uuid4())
        archive = archives / (archive_id + '.json')
        archive.write_text(json.dumps(dict(record, archive_id=archive_id, archived_at=1, state='archived')))
        before = archive.read_bytes()
        indexed = self.call('__state', 'archive-catalog-worker')
        self.assertEqual(indexed.returncode, 0, indexed.stderr)
        self.ready()
        deadline = time.monotonic() + 8
        while path.exists() and time.monotonic() < deadline:
            time.sleep(.05)
        self.assertFalse(path.exists(), 'resident worker did not retire an already archived binding')
        self.assertEqual(list(archives.glob('*.json')), [archive])
        self.assertEqual(archive.read_bytes(), before)

    def test_explicit_pages_have_a_coverage_contract(self):
        for n in range(12):
            self.saved(n)
        enabled=self.call('listing-index','enable','--json')
        self.assertEqual(enabled.returncode,0,enabled.stderr)
        self.assertEqual(json.loads(enabled.stdout)['state'],'building')
        deadline=time.monotonic()+8
        while time.monotonic()<deadline:
            status=self.call('listing-index','status','--json')
            if status.returncode==0 and json.loads(status.stdout)['state']=='ready':
                break
            time.sleep(.05)
        else:
            self.fail('independent bootstrap never became ready')
        deadline=time.monotonic()+8
        while time.monotonic()<deadline:
            reply=self.call('ls','--json','--local','--no-archives','--paged')
            if reply.returncode==0:
                break
            self.assertIn('listing',reply.stderr.lower())
            time.sleep(.05)
        self.assertEqual(reply.returncode,0,reply.stderr)
        value=json.loads(reply.stdout)
        self.assertIn('listing_page',value,'--paged was ignored and returned a legacy body')
        self.assertEqual(value['listing_page']['abi'],'session-listing-metadata-v1')
        self.assertTrue(value['listing_page']['complete'])
        self.assertIsNone(value['listing_page']['next_cursor'])
        self.assertEqual(len(value['sessions']),12)

    def test_point_replacement_preserves_public_cursor_refusal_and_repairs_a_damaged_base(self):
        self.assert_point_damage_rebuilds(replacements=1)

    def test_two_point_replacements_cannot_certify_damage_to_the_earlier_row(self):
        self.assert_point_damage_rebuilds(replacements=2)

    def assert_point_damage_rebuilds(self, *, replacements):
        import sqlite3
        from contextlib import closing

        records = [self.saved(number) for number in range(3)]
        # Mirror prepare_listing_paths before certification. First-page
        # scaffolding must not race the prompt-only replacement under test.
        (self.state / '.lock').touch(mode=0o600)
        for folder in ('metadata-cache', 'scan-cache', 'telemetry'):
            (self.state / folder).mkdir(mode=0o700)
        directory = self.state / 'listing-metadata'
        index = directory / 'certified/index.sqlite3'
        ls = ('ls', '--json', '--local', '--no-archives')
        paged = ('--paged', '--page-size', '1')

        def active():
            with closing(sqlite3.connect(index)) as database:
                return database.execute(
                    'SELECT m.epoch,m.generation,g.high_water FROM meta m JOIN generations g '
                    'ON g.generation=m.generation WHERE m.ready=1 AND g.complete=1'
                ).fetchone()

        def published_after(previous):
            deadline = time.monotonic() + 8
            while time.monotonic() < deadline:
                current = active()
                if current is not None and current != previous:
                    return current
                time.sleep(.02)
            self.fail('the private worker did not publish a successor cut')

        def replace_prompt(entry, prompt):
            record, path = entry
            record['prompt'] = prompt
            # Stage outside the watched state root so only the atomic
            # replacement itself changes the directory under test.
            temporary = self.root / '.fixture-replacement'
            temporary.write_text(json.dumps(record))
            temporary.replace(path)

        def prepare_points(suffix):
            page = self.complete(*paged)['listing_page']
            original = active()
            self.assertEqual(page['generation'], original[1])
            cursor = page['next_cursor']
            self.assertIsNotNone(cursor)
            previous = original
            for number in range(replacements):
                prompt = ('First saved replacement', 'Independent saved replacement')[number]
                replace_prompt(records[number], prompt + suffix)
                current = published_after(previous)
                if number == 0:
                    stale = self.call(*ls, *paged, '--cursor', cursor)
                    self.assertNotEqual(stale.returncode, 0)
                    self.assertEqual(stale.stdout, '')
                    self.assertIn('building, stale or unavailable', stale.stderr)
                if current[1] != previous[1] and not suffix:
                    # A lost feed requires a full census. Accept only the
                    # exact successor with every row re-observed, once during
                    # setup. Still require the entire point chain before damage.
                    self.assertEqual(current, (previous[0], previous[1] + 1, previous[2] + len(records)))
                    self.assertEqual(
                        {row['name']: row['prompt'] for row in self.complete()['sessions']},
                        {record['name']: record['prompt'] for record, _ in records},
                    )
                    self.assertEqual(active(), current)
                    return None
                self.assertEqual(current, (*previous[:2], previous[2] + 1))
                with closing(sqlite3.connect(index)) as database:
                    self.assertEqual(database.execute(
                        'SELECT epoch,generation,revision FROM point_cuts WHERE position=1'
                    ).fetchone(), previous)
                previous = current
            return previous

        self.ready()
        with self.shared_reader():
            latest = prepare_points('')
            if latest is None:
                latest = prepare_points(' after full publication')

        # Hold the worker out of the precisely damaged cut until public ls
        # has read it. Its resident feed still observes the next replace.
        with (directory / 'writer.lock').open('rb') as gate:
            fcntl.flock(gate, fcntl.LOCK_EX)
            with closing(sqlite3.connect(index)) as database, database:
                self.assertEqual(database.execute(
                    'SELECT overlay FROM point_cuts WHERE position=1'
                ).fetchone(), (records[replacements - 1][1].name,))
                self.assertEqual(database.execute(
                    'DELETE FROM snapshots WHERE generation=? AND source=?',
                    (latest[1], records[0][1].name)
                ).rowcount, 1)

            damaged = self.call(*ls)
            replace_prompt(records[replacements], 'Replacement after damage')

        rebuilt = published_after(latest)
        complete = self.complete()
        with self.subTest(boundary='public read'):
            self.assertNotEqual(damaged.returncode, 0, 'public ls admitted an incomplete cut')
            self.assertEqual(damaged.stdout, '')
            self.assertIn('The active display replacement row is missing', damaged.stderr)
        with self.subTest(boundary='next source publication'):
            self.assertNotEqual(rebuilt[0], latest[0], 'point publication reused the damaged epoch')
            self.assertEqual(
                {row['name']: row['prompt'] for row in complete['sessions']},
                {record['name']: record['prompt'] for record, _ in records},
            )

    def test_worker_coalesces_releases_native_fds_and_resumes_after_crash(self):
        record, path = self.saved(1)
        _, removed = self.saved(2)
        directory=self.state/'listing-metadata';directory.mkdir(mode=0o700)
        marker=directory/'enabled';marker.write_text('1\n');marker.chmod(0o600)
        workers=[subprocess.Popen([str(HGS),'__state','listing-metadata-worker'],env=self.env,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL) for _ in range(8)]
        try:
            deadline=time.monotonic()+8
            while time.monotonic()<deadline:
                active=[worker for worker in workers if worker.poll() is None]
                status=directory/'certified/worker-status.json'
                if len(active)==1 and status.exists() and json.loads(status.read_text()).get('state')=='ready':break
                time.sleep(.05)
            else:self.fail('worker lease did not coalesce eight contenders to one ready worker')
            worker=active[0]
            if sys.platform.startswith("linux"):
                descriptors=list(Path(f'/proc/{worker.pid}/fd').iterdir())
                self.assertLessEqual(len(descriptors),32)
                feeds=[p for p in descriptors if os.readlink(p)=='anon_inode:inotify']
                self.assertEqual(len(feeds),1)
                info=Path(f'/proc/{worker.pid}/fdinfo/{feeds[0].name}').read_text()
                self.assertLessEqual(sum(line.startswith('inotify wd:') for line in info.splitlines()),16)
            record["prompt"] = "Resident update"
            staged = path.with_suffix(".staged")
            staged.write_text(json.dumps(record))
            staged.replace(path)
            self.assert_rows(self.canonical(), self.complete()["sessions"])
            # Only this private worker, owned as a subprocess, is interrupted.
            worker.terminate();worker.wait(timeout=4)
            # A new feed must discover both changes in the uncovered interval.
            removed.unlink()
            record["prompt"] = "Updated during downtime"
            staged.write_text(json.dumps(record))
            staged.replace(path)
            replacement=subprocess.Popen([str(HGS),'__state','listing-metadata-worker'],env=self.env,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
            workers.append(replacement)
            sessions = self.complete()["sessions"]
            self.assertEqual(len(sessions), 1)
            self.assertEqual(sessions[0]["prompt"], record["prompt"])
            self.assert_rows(self.canonical(), sessions)
            (directory/'disabled').write_text('1\n')
            replacement.wait(timeout=4)
            if sys.platform.startswith("linux"):
                self.assertFalse(Path(f'/proc/{replacement.pid}/fd').exists())
        finally:
            (directory/'disabled').write_text('1\n')
            for worker in workers:
                worker.wait(timeout=5)

    def test_worker_exits_on_its_own_executable_replacement(self):
        self.saved(1)
        directory=self.state/'listing-metadata';directory.mkdir(mode=0o700)
        marker=directory/'enabled';marker.write_text('1\n');marker.chmod(0o600)
        copied=self.root/'private-hgs';shutil.copy2(HGS,copied)
        worker=subprocess.Popen([str(copied),'__state','listing-metadata-worker'],env=self.env,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
        try:
            deadline=time.monotonic()+8
            while not (directory/'certified/worker-status.json').exists() and time.monotonic()<deadline:time.sleep(.05)
            self.assertIsNone(worker.poll())
            replacement=self.root/'replacement-hgs';shutil.copy2(HGS,replacement);os.replace(replacement,copied)
            worker.wait(timeout=4)
        finally:
            (directory/'disabled').write_text('1\n');worker.wait(timeout=5)


import test_pause

# Reuse the canonical fixtures. Keep /proc, inotify and Linux-only live
# terminal tests out of the Darwin qualification set.
@unittest.skipUnless(sys.platform == "darwin" and shutil.which("tmux"), "Darwin FSEvents listing")
class MacListingIndex(ListingIndex):
    __unittest_skip__ = sys.platform != "darwin" or not shutil.which("tmux")

    def test_quiet_watch_still_observes_a_saved_edit_and_disable(self):
        from test_watch import Stream

        record, path = self.saved(1)
        self.ready()
        self.env['ZERUS_WATCH_PROFILE'] = '1'
        stream = Stream(self, executable=HGS)
        _, rows = self.watch_snapshot(stream)
        self.assertEqual([item['key'] for item in rows], ['run:run-1'])

        def ping(label):
            stream.send(op='ping', id=label)
            stream.next(lambda frame: frame['t'] == 'pong' and frame['id'] == label)

        # A saved-only catalog has no live terminal probe to rescue a missed
        # edit. The private worker publishes this change without a hook event.
        stream.quiet(lambda f: f['t'] == 'delta' and f['topic'] == 'catalog', 2)
        ping('quiet')
        path.write_text(json.dumps(dict(record, prompt='Edited during idle')))
        delta = stream.next(lambda f: f['t'] == 'delta' and any(
            item['key'] == 'run:run-1' and item['row'].get('prompt') == 'Edited during idle'
            for item in f['upsert']))
        self.assertEqual(delta['remove'], [])
        stream.quiet(lambda f: f['t'] == 'delta' and f['topic'] == 'catalog', 2)
        self.assertEqual(self.call('listing-index', 'disable', '--json').returncode, 0)
        path.unlink()
        stream.next(lambda f: f['t'] == 'delta' and any(
            item['key'] == 'run:run-1' for item in f['remove']))
        ping('disabled')
        self.assertEqual(stream.close(), 0)
        prefix = 'ZERUS_WATCH_COUNTERS='
        quiet, disabled = [json.loads(line[len(prefix):]) for line in stream.process.stderr
                           if line.startswith(prefix)]
        self.assertTrue(quiet['indexed'])
        self.assertGreater(quiet['counts']['quiet_polls'], 0)
        self.assertFalse(disabled['indexed'])

    for _case in dir(ListingIndex):
        if _case.startswith("test_") and _case not in {
            "test_worker_coalesces_releases_native_fds_and_resumes_after_crash",
            "test_worker_accounting_is_advisory_bounded_and_label_only",
            "test_watch_updates_only_workspace_fields_and_retires_a_removed_checkout",
            "test_indexed_watch_retains_bounded_damage_across_pages",
            "test_explicit_disable_before_first_listing_persists_on_qualified_linux",
            "test_first_rename_after_qualified_setup",
            "test_one_ordinary_listing_recovers_from_a_pending_shared_publisher",
            "test_qualified_linux_ordinary_listing_bootstraps_without_a_switch",
            "test_parent_outside_the_requested_page_keeps_its_state",
            "test_invalid_cursor_refuses_before_canonical_writer_admission",
            "test_certified_page_distinguishes_directory_timestamps_from_membership",
            "test_resident_worker_refreshes_timestamp_only_witness",
            "test_continuation_refuses_replaced_binding_from_the_previous_page",
            "test_explicit_pages_have_a_coverage_contract",
        }:
            locals()[_case] = None


@unittest.skipUnless(sys.platform.startswith('linux') and shutil.which('tmux'), 'qualified Linux terminal listing')
class LiveListingIndex(test_pause.Harness):
    def setUp(self):
        super().setUp()
        self.env.update(XDG_CONFIG_HOME=str(self.root/'xdg-config'), XDG_STATE_HOME=str(self.root/'xdg-state'), XDG_DATA_HOME=str(self.root/'xdg-data'))

    def tearDown(self):
        directory=self.root/'state/listing-metadata'
        if directory.is_dir():
            (directory/'disabled').write_text('1\n')
            deadline=time.monotonic()+5
            while time.monotonic()<deadline:
                try:
                    with (directory.parent/'listing-coverage-v1/certified-worker.lock').open('rb') as handle:fcntl.flock(handle,fcntl.LOCK_EX|fcntl.LOCK_NB)
                    break
                except FileNotFoundError:break
                except BlockingIOError:time.sleep(.02)
            else:self.fail('private listing worker still holds the fixture')
        super().tearDown()

    def assert_rows(self,expected,actual):ListingIndex.assert_rows(self,expected,actual)

    @unittest.skipUnless(os.environ.get("HGS_TEST_LISTING_LEGACY_BIN"), "requires a pre-certificate Linux hgs")
    def test_distinct_cli_paths_publish_with_the_old_worker_resident(self):
        from concurrent.futures import ThreadPoolExecutor

        older = Path(os.environ["HGS_TEST_LISTING_LEGACY_BIN"]).resolve()
        self.assertTrue(older.is_file())
        self.assertFalse(older.samefile(HGS))
        state = self.root / "state"
        directory = state / "listing-metadata"
        coverage = state / "listing-coverage-v1/certified-cut.json"
        args = ("ls", "--json", "--local", "--no-archives")

        def call(binary, *arguments):
            return subprocess.run([str(binary), *arguments], env=self.env, text=True,
                                  capture_output=True, timeout=8)

        def saved_by(binary, tag):
            name = f"claude/p/{tag}"
            result = call(binary, "claude", "p", "-n", tag, "-d")
            self.assertEqual(result.returncode, 0, result.stderr)
            self.wait(lambda: self.binding(name).get("conversation_id"))
            result = call(binary, "pause", name)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertTrue(self.binding(name).get("paused"))
            return name

        first = saved_by(older, "before-upgrade")
        directory.mkdir(mode=0o700, exist_ok=True)
        enabled = directory / "enabled"
        enabled.write_text("1\n")
        enabled.chmod(0o600)
        started = subprocess.Popen([str(older), "__state", "listing-metadata-worker"],
                                   env=self.env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            def retained():
                self.assertIsNone(started.poll(), "the original worker exited")
                with (directory / "worker.lock").open("rb") as lease:
                    with self.assertRaises(BlockingIOError):
                        fcntl.flock(lease, fcntl.LOCK_EX | fcntl.LOCK_NB)

            def assert_pair(names):
                # Let both independently bounded publishers reach a complete cut.
                for binary in (older, HGS):
                    def ready():
                        result = call(binary, *args)
                        if result.returncode:
                            self.assertEqual(result.stdout, "", result.stderr)
                            return False
                        return {row["name"] for row in json.loads(result.stdout)["sessions"]} == names
                    self.wait(ready)
                with ThreadPoolExecutor(max_workers=2) as pool:
                    outputs = list(pool.map(lambda binary: call(binary, *args), (older, HGS)))
                for result in outputs:
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertEqual({row["name"] for row in json.loads(result.stdout)["sessions"]}, names)
                retained()
                print(f"both CLIs returned {len(names)} complete rows with old PID {started.pid} still leased",
                      flush=True)

            def older_ready():
                reply = call(older, "listing-index", "status", "--json")
                return reply.returncode == 0 and json.loads(reply.stdout)["state"] == "ready"

            self.wait(older_ready)
            retained()
            self.assertFalse(coverage.exists())
            with (directory / "writer.lock").open("rb") as writer:
                fcntl.flock(writer, fcntl.LOCK_EX)
                incomplete = call(HGS, *args, "--paged")
                self.assertEqual((incomplete.returncode, incomplete.stdout), (1, ""))
                self.assertIn("still being built", incomplete.stderr)
                self.assertFalse(coverage.exists())

            assert_pair({first})
            self.assertTrue(coverage.is_file())
            with (directory / "writer.lock").open("rb") as writer:
                fcntl.flock(writer, fcntl.LOCK_EX)
                second = saved_by(older, "after-upgrade")
                for extra in ((), ("--paged",)):
                    stale = call(HGS, *args, *extra)
                    self.assertEqual((stale.returncode, stale.stdout), (1, ""))
                    self.assertIn("stale or unavailable", stale.stderr)
                    print(f"new CLI refused stale {extra or 'ordinary'} body after old CLI write",
                          flush=True)
                retained()

            assert_pair({first, second})
            paged = call(HGS, *args, "--paged")
            self.assertEqual(paged.returncode, 0, paged.stderr)
            self.assertTrue(json.loads(paged.stdout)["listing_page"]["complete"])
        finally:
            (directory / "disabled").write_text("1\n")
            try:
                started.wait(timeout=5)
            finally:
                if started.poll() is None:
                    started.terminate()
                    started.wait(timeout=4)

    def measured_full(self):
        import threading
        report=self.root/f'io-report-{uuid.uuid4().hex}'
        command=[str(HGS),'ls','--json','--local','--no-archives']
        process=subprocess.Popen(command,env=dict(self.env,HGS_TEST_IO_REPORT=str(report)),stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
        directory=os.open(f'/proc/{process.pid}',os.O_RDONLY|os.O_DIRECTORY)
        done=threading.Event();measure=dict(peak_fds=0,peak_rss_kib=0,read_chars=None,read_bytes=None)
        def sample():
            while not done.is_set():
                try:
                    descriptor=os.open('fd',os.O_RDONLY|os.O_DIRECTORY,dir_fd=directory)
                    try:measure['peak_fds']=max(measure['peak_fds'],len(os.listdir(descriptor)))
                    finally:os.close(descriptor)
                    with os.fdopen(os.open('status',os.O_RDONLY,dir_fd=directory)) as stream:text=stream.read()
                    for line in text.splitlines():
                        if line.startswith('VmRSS:'):measure['peak_rss_kib']=max(measure['peak_rss_kib'],int(line.split()[1]))
                except (FileNotFoundError,ProcessLookupError,PermissionError):pass
                done.wait(.002)
        thread=threading.Thread(target=sample);thread.start()
        try:
            stdout,stderr=process.communicate(timeout=12)
        except subprocess.TimeoutExpired:
            process.kill();process.communicate();raise
        finally:done.set();thread.join(2);os.close(directory)
        if report.exists():
            for line in report.read_text().splitlines():
                key,value=line.split(' ',1)
                if key=='rchar':measure['read_chars']=int(value)
                elif key=='read_bytes':measure['read_bytes']=int(value)
        report.unlink(missing_ok=True)
        self.assertLessEqual(measure['peak_fds'],64,'listing retained unbounded canonical descriptors')
        return subprocess.CompletedProcess(command,process.returncode,stdout,stderr),measure

    def projected(self):
        return self.ready_rows()

    def ready_rows(self):
        deadline=time.monotonic()+8
        while time.monotonic()<deadline:
            result=subprocess.run([str(HGS),'ls','--json','--local','--no-archives'],env=self.env,capture_output=True,text=True,timeout=12)
            if result.returncode==0:return json.loads(result.stdout)['sessions']
            time.sleep(.05)
        self.fail(result.stderr)

    def test_no_live_identity_is_repeated_between_explicit_pages(self):
        live=self.start('claude','paged-live')
        self.send_event(live,'UserPromptSubmit',prompt='Private review fixture')
        self.send_event(live,'Stop',last_assistant_message='Private review reply')
        live_key=hashlib.sha256(live.encode()).hexdigest()
        count=0
        for n in range(10_000):
            name=f'codex/example/review-before-{n}'
            key=hashlib.sha256(name.encode()).hexdigest()
            if key>=live_key:continue
            record=dict(version=1,name=name,agent='codex',run_id=f'review-run-{n}',session_id=str(uuid.uuid4()),conversation_id=str(uuid.uuid4()),created=1,updated=1,phase='interrupted',activity='idle',cwd='/srv/example',base=['codex'],prompt='Public fixture')
            (self.root/'state'/(key+'.json')).write_text(json.dumps(record));count+=1
            if count==3:break
        self.assertEqual(count,3)
        self.hgs('listing-index','enable','--json');expected=self.ready_rows()
        self.assertEqual(len(expected),4)
        def page(cursor=None):
            args=[str(HGS),'ls','--json','--local','--no-archives','--paged','--page-size','1']
            if cursor:args+=['--cursor',cursor]
            r=subprocess.run(args,env=self.env,text=True,capture_output=True,timeout=12)
            self.assertEqual(r.returncode,0,r.stderr);return json.loads(r.stdout)
        first=page();names=[r['name'] for r in first['sessions']];cursor=first['listing_page']['next_cursor'];counts=[len(names)]
        for _ in range(8):
            if not cursor:break
            body=page(cursor);names.extend(r['name'] for r in body['sessions']);counts.append(len(body['sessions']));cursor=body['listing_page']['next_cursor']
        self.assertIsNone(cursor)
        print(json.dumps(dict(live=live,names=names,page_row_counts=counts,expected=[r['name'] for r in expected])),flush=True)
        self.assertEqual(len(names),len(set(names)),'one live native identity appeared on multiple explicit pages')
        self.assertEqual(set(names),{r['name'] for r in expected})

    def page_rows(self, size=1):
        deadline=time.monotonic()+8
        while time.monotonic()<deadline:
            rows=[];counts=[];cursor=None;generation=None;retry=False
            for _ in range(32):
                args=['ls','--json','--local','--no-archives','--paged']
                if size is not None:args+=['--page-size',str(size)]
                if cursor:args+=['--cursor',cursor]
                result=subprocess.run([str(HGS),*args],env=self.env,capture_output=True,text=True,timeout=12)
                if result.returncode:
                    self.assertEqual(result.stdout,'')
                    # A continuation cannot switch generations on contention.
                    # Restart the entire walk on the public SQLite busy reply.
                    if (cursor and result.returncode == 1 and
                            result.stderr.strip() == 'hgs: The session listing is busy. Try again shortly.'):
                        retry=True;break
                    if any(reason in result.stderr for reason in ['database is locked','building, stale or unavailable','still rebuilding','changed before publication','The session listing index is still being built. Try again shortly.']):
                        retry=True;break
                    self.fail(result.stderr)
                raw=result.stdout;self.assertLessEqual(len(raw.encode()),512<<10)
                body=json.loads(raw);page=body['listing_page']
                self.assertEqual(page['coverage'],'ready')
                if generation is None:generation=page['generation']
                self.assertEqual(page['generation'],generation)
                rows.extend(body['sessions']);counts.append(len(body['sessions']))
                cursor=page['next_cursor']
                if not cursor:return rows,counts
            if not retry:self.fail('private page fixture did not finish within32 pages')
            # Discard provisional rows and cursor together; never mix cuts.
            time.sleep(.05)
        self.fail('private listing never admitted a stable paged cut')

    def saved_page_row(self,name,**fields):
        record=dict(version=1,name=name,agent=name.split('/')[0],run_id=str(uuid.uuid4()),session_id=str(uuid.uuid4()),conversation_id=str(uuid.uuid4()),created=1,updated=1,phase='interrupted',activity='idle',cwd='/srv/example',base=['codex'],prompt='Public fixture')
        record.update(fields)
        (self.root/'state').mkdir(exist_ok=True)
        (self.root/'state'/(hashlib.sha256(name.encode()).hexdigest()+'.json')).write_text(json.dumps(record))
        return record

    def native_mux(self,*args):
        result=subprocess.run([str(self.bin/'tmux'),*args],env=self.env,capture_output=True,text=True,timeout=4)
        self.assertEqual(result.returncode,0,result.stderr)
        return result.stdout.strip()

    def test_indexed_watch_preserves_the_mixed_terminal_and_saved_frame_order(self):
        from test_watch import Stream

        live = self.start('claude', 'watch-order-tracked')
        untracked = 'claude/p/aaa-watch-order-untracked'
        saved = 'codex/example/watch-order-saved'
        self.native_mux('new-session', '-d', '-s', untracked, 'sleep 90')
        self.saved_page_row(saved)

        def frames():
            stream = Stream(self, executable=HGS)
            catalog, items = ListingIndex.watch_snapshot(self, stream)
            self.assertEqual(stream.close(), 0)
            return [{**frame, 'items': [item['key'] for item in frame['items']]}
                    for frame in catalog], items

        self.hgs('listing-index', 'disable', '--json')
        # Match the indexed run's synchronous listing below. Comparing a
        # cold Git observation to a warm one would obscure frame parity.
        self.ready_rows()
        legacy_frames, legacy_items = frames()
        self.assertEqual([item['row']['name'] for item in legacy_items], [untracked, live, saved])
        self.hgs('listing-index', 'enable', '--json')
        self.ready_rows()
        indexed_frames, indexed_items = frames()
        self.assertEqual(indexed_frames, legacy_frames)
        self.assert_rows([item['row'] for item in legacy_items], [item['row'] for item in indexed_items])

    def test_id_layout_owner_and_untracked_terminal_each_appear_once(self):
        live=self.start('claude','id-page-owner')
        self.send_event(live,'Stop',last_assistant_message='Private ID reply')
        sid,read=self.move_to_id_layout(live)
        # Use the supported ID-twin terminal spelling; the public label remains
        # distinct, so a display-name-only filter cannot locate this owner.
        terminal=live+'~'+sid[:8]
        self.native_mux('rename-session','-t',live,terminal)
        record=read();record['terminal_name']=terminal
        (self.root/'state/sessions'/(sid+'.json')).write_text(json.dumps(record))
        for n in range(3):self.saved_page_row(f'codex/example/id-before-{n}')
        untracked='codex/example/untracked'
        # A shell command can still be launching sleep at the first read.
        # Compare the same foreground program in both catalog views.
        pane = self.native_mux('new-session','-d','-P','-F','#{pane_id}','-s',untracked,'sleep','120')
        self.assertRegex(pane, r'^%[0-9]+$')
        deadline = time.monotonic() + 4
        while self.native_mux('display-message','-p','-t',pane,'#{pane_current_command}') != 'sleep':
            if time.monotonic() >= deadline:
                self.fail('Untracked test pane did not start sleep')
            time.sleep(.02)
        self.hgs('listing-index','enable','--json');expected=self.ready_rows()
        rows,counts=self.page_rows()
        self.assertEqual(len(rows),len(expected))
        self.assert_rows(expected,rows)
        self.assertEqual(sum(row.get('session_id')==sid for row in rows),1)
        self.assertEqual(sum(row['name']==untracked for row in rows),1)
        print(json.dumps(dict(case='id-and-untracked',page_row_counts=counts)),flush=True)
        renamed='claude/p/id-page-renamed'
        self.hgs('rename',live,renamed)
        self.ready_rows();rows,_=self.page_rows()
        self.assertEqual(sum(row.get('session_id')==sid for row in rows),1)
        self.assertIn(renamed,[row['name'] for row in rows])

    def test_same_label_different_native_run_or_pane_stays_untracked(self):
        name='codex/example/native-collision'
        self.native_mux('new-session','-d','-s',name,'sleep 120')
        pane=self.native_mux('display-message','-p','-t',name,'#{pane_id}')
        self.native_mux('set-option','-p','-t',pane,'@hgs_run','native-run')
        for case,fields in [('run',dict(pane=pane,run_id='saved-run')),('pane',dict(pane='%wrong',run_id='native-run'))]:
            with self.subTest(case=case):
                self.hgs('listing-index','disable','--json')
                record=self.saved_page_row(name,**fields)
                self.hgs('listing-index','enable','--json');expected=self.ready_rows()
                self.assertEqual(len(expected),2)
                rows,_=self.page_rows()
                self.assert_rows(expected,rows)
                self.assertEqual(len(rows),2,'a same-label native terminal was hidden')
                self.assertEqual(sum(row.get('session_id')==record['session_id'] for row in rows),1)
                self.assertEqual(sum(not row.get('session_id') for row in rows),1)

    def test_native_locator_failure_keeps_the_page_empty_and_agent_alive(self):
        live=self.start('claude','bounded-page-locator')
        self.send_event(live,'Stop',last_assistant_message='Private locator reply')
        live_key=hashlib.sha256(live.encode()).hexdigest()
        for n in range(10000):
            name=f'codex/example/probe-before-{n}'
            if hashlib.sha256(name.encode()).hexdigest()<live_key:
                self.saved_page_row(name);break
        else:self.fail('private locator fixture had no earlier metadata row')
        self.hgs('listing-index','enable','--json');self.ready_rows()
        original=self.bin/'original-private-tmux';shutil.copy2(self.bin/'tmux',original)
        self.script('tmux',"#!/usr/bin/env python3\nimport os,sys,time\nif any('HGS_RESUME_SESSION_ID' in word for word in sys.argv):\n if os.environ['ZERUS_TEST_LOCATOR']=='slow':time.sleep(3)\n else:sys.stdout.write('x'*9000)\n sys.exit(0)\nos.execv("+repr(str(original))+",["+repr(str(original))+"]+sys.argv[1:])\n")
        before=self.binding(live)
        for mode in ['slow','large']:
            with self.subTest(mode=mode):
                env=dict(self.env,ZERUS_TEST_LOCATOR=mode)
                started=time.monotonic()
                result=subprocess.run([str(HGS),'ls','--json','--local','--no-archives','--paged','--page-size','1'],env=env,capture_output=True,text=True,timeout=4)
                self.assertLess(time.monotonic()-started,2.5)
                self.assertNotEqual(result.returncode,0)
                self.assertEqual(result.stdout,'')
                self.assertIn('Native display locator is unavailable',result.stderr)
                self.assertEqual(self.binding(live),before)
                os.kill(before['pid'],0)

    def test_seventeen_deferred_live_owners_refuse_the_original_overlay_limit(self):
        from test_watch import Stream

        owners=[]
        for n in range(17):
            name=self.start('claude',f'deferred-{n}')
            self.move_to_id_layout(name);owners.append(name)
        self.saved_page_row('codex/example/first-page')
        self.hgs('listing-index','enable','--json')
        # Full listing has the same original selected-overlay cap; readiness is
        # observed without asking it to project all seventeen owners.
        self.wait(lambda:json.loads(self.hgs('listing-index','status','--json'))['state']=='ready')
        deadline=time.monotonic()+8
        while time.monotonic()<deadline:
            result=subprocess.run([str(HGS),'ls','--json','--local','--no-archives','--paged','--page-size','1'],env=self.env,capture_output=True,text=True,timeout=12)
            if not any(reason in result.stderr for reason in ['database is locked','building, stale or unavailable','still rebuilding']):break
            self.assertEqual(result.stdout,'');time.sleep(.05)
        self.assertNotEqual(result.returncode,0)
        self.assertEqual(result.stdout,'')
        self.assertIn('Selected listing overlays exceeded their file limit',result.stderr)
        for name in owners:os.kill(self.binding(name)['pid'],0)

        # Watch walks the whole cut. Put every verified owner after page one,
        # where a standalone public page still needs a bounded owner lookup.
        for n in range(512):
            self.saved_page_row(f'codex/example/deferred-watch-{n:04}')
        expected = self.ready_rows()
        self.assertEqual(len(expected), 530)
        stream = Stream(self, executable=HGS)
        _, items = ListingIndex.watch_snapshot(self, stream)
        actual = [item['row'] for item in items]
        self.assertEqual(len(actual), len(expected))
        self.assertEqual({row['name'] for row in actual[:len(owners)]}, set(owners))
        self.assert_rows(expected, actual)
        self.assertFalse(any(frame['t'] in ('error', 'gap') and frame.get('topic') == 'catalog'
                             for frame in stream.seen))
        self.assertEqual(stream.close(), 0)

    def test_slow_provider_and_deferred_live_owner_keep_both_memberships(self):
        import socket,threading
        live=self.start('claude','provider-deferred');self.move_to_id_layout(live)
        state=self.root/'state';home=self.root/'private-dsh-home'
        name='dsh/example/slow-provider'
        record=dict(name=name,agent='dsh',backend='dsh',run_id='native-run',session_id=str(uuid.uuid4()),conversation_id='session-native',created=1,cwd='/srv/example',agent_home=str(home))
        folder=state/'dsh/bindings';folder.mkdir(parents=True)
        path=folder/(hashlib.sha256(name.encode()).hexdigest()+'.json');path.write_text(json.dumps(record));before=path.read_bytes()
        host=state/'dsh/hosts'/hashlib.sha256(str(home).encode()).hexdigest()[:16];host.mkdir(parents=True)
        server=socket.socket(socket.AF_UNIX);server.bind(str(host/'host.sock'));server.listen();server.settimeout(.05)
        stop=threading.Event();clients=[]
        def reply(client):
            with client:
                client.recv(4096);stop.wait(3)
                try:client.sendall(b'{"ok":true,"value":{"items":[]}}\n')
                except BrokenPipeError:pass
        def serve():
            while not stop.is_set():
                try:client,_=server.accept()
                except socket.timeout:continue
                thread=threading.Thread(target=reply,args=(client,),daemon=True);clients.append(thread);thread.start()
        thread=threading.Thread(target=serve,daemon=True);thread.start()
        try:
            self.hgs('listing-index','enable','--json');self.ready_rows()
            rows,_=self.page_rows()
            self.assertEqual({row['name'] for row in rows},{live,name})
            self.assertEqual(len(rows),2)
            self.assertEqual(next(row for row in rows if row['name']==name)['activity'],'unknown')
            self.assertEqual(path.read_bytes(),before)
        finally:
            stop.set();thread.join(timeout=2);server.close()
            for client in clients:client.join(timeout=2)

    def test_resident_large_seed_worker_follows_a_genuine_hook_writer_across_three_cuts(self):
        name=self.start('claude','incremental-seed-writer')
        self.state=self.root/'state'
        path=self.state/(hashlib.sha256(name.encode()).hexdigest()+'.json')
        sources=[(self.binding(name),path)]+[ListingIndex.saved(self,n) for n in range(212)]
        for record,path in sources:
            record['recovery_user_text']='r'*(8<<10);path.write_text(json.dumps(record))
        self.hgs('listing-index','enable','--json')
        def status():return json.loads(self.hgs('listing-index','status','--json'))
        self.wait(lambda:status()['state']=='ready')
        previous=status()['generation'];aggregate=seed_aggregate(self.state,previous)
        self.assertEqual(aggregate[0],213);self.assertGreater(aggregate[1],512<<10)
        live_path = sources[0][1]
        previous = binding_revision(self.state, previous, live_path)
        self.assertGreater(previous, 0)
        accepted=[]
        for event,fields in [('UserPromptSubmit',dict(prompt='Private current writer')),('PreToolUse',dict(tool_name='Bash',tool_use_id='incremental-private',tool_input={'command':'printf fixture'})),('Stop',dict(last_assistant_message='Private settled reply'))]:
            self.send_event(name,event,**fields) # genuine native-producer ancestry
            current,body,raw,attempts=resident_body_after(self,self.state,previous,binding=live_path)
            revision = binding_revision(self.state, current['generation'], live_path)
            self.assertGreater(revision, previous)
            previous = revision
            rows=body['sessions']
            expected={str(path):path.read_bytes() for _,path in sources}
            self.assertEqual(len(rows),213);self.assertEqual({row['name'] for row in rows},{record['name'] for record,_ in sources})
            native=self.binding(name);row=next(row for row in rows if row['name']==name)
            for key in ['session_id','run_id','conversation_id']:self.assertEqual(row[key],native[key])
            oracle=subprocess.run([str(HGS),'__state','merge'],input=raw,env=self.env,capture_output=True,text=True,timeout=12)
            self.assertEqual(oracle.returncode,0,oracle.stderr);self.assert_rows(json.loads(oracle.stdout)['sessions'],rows)
            self.assertEqual({str(path):path.read_bytes() for _,path in sources},expected,'readiness replayed a canonical write')
            self.assertTrue(worker_leased(self.state),'worker died after the full listing')
            accepted.append(dict(generation=current['generation'],revision=revision,body_bytes=len(raw.encode()),attempts=attempts))
        print(json.dumps(dict(control='resident-current-hook-writer',sessions=213,seed_aggregate=aggregate,cuts=accepted)),flush=True)

    def test_idle_claude_native_limit_panel_keeps_the_canonical_full_row(self):
        frame=(Path(__file__).parent/'fixtures/claude-usage-limit.txt').read_text()
        source=self.bin/'claude';script=source.read_text()
        source.write_text(script.replace('\nfor line in sys.stdin:',f'\nimport tty\ntty.setraw(sys.stdin.fileno())\nprint({chr(27)+"[?2004h"+frame.replace(chr(10),chr(13)+chr(10))!r},flush=True)\nfor line in sys.stdin:',1))
        name=self.start('claude','idle-native-limit')
        self.send_event(name,'Stop',last_assistant_message='Private fixture reply')
        record=self.binding(name)
        self.assertEqual(record['phase'],'idle')
        self.hgs('listing-index','enable','--json')
        rows=self.ready_rows()
        oracle=subprocess.run([str(HGS),'__state','merge'],input=json.dumps(dict(host='test',sessions=rows)),env=self.env,capture_output=True,text=True,timeout=12)
        self.assertEqual(oracle.returncode,0,oracle.stderr)
        expected=json.loads(oracle.stdout)['sessions']
        native=next(row for row in expected if row['name']==name)
        self.assertEqual(native['activity'],'busy')
        detail=json.loads(self.hgs('inspect',name,'--skip-processes'))
        self.assertTrue(any(q.get('source')=='claude_usage_limit' for q in detail['pending_questions']))
        self.assert_rows(expected,rows)
        self.assertEqual(self.binding(name),record,'public observation changed canonical record')

    def test_compact_captures_overlap_and_keep_the_same_rows_on_worker_failure(self):
        frame = '› \n\n  gpt-6 high · /srv/example\n'
        agent = self.bin / 'codex'
        agent.write_text(agent.read_text().replace(
            '\nfor line in sys.stdin:', f'\nprint({frame!r},flush=True)\nfor line in sys.stdin:', 1))
        names = [self.start('codex', f'parallel-capture-{n}') for n in range(4)]
        for name in names:
            self.send_event(name, 'Stop', last_assistant_message='Fixture reply')
        panes = {self.binding(name)['pane'] for name in names}
        before = {name: self.binding(name) for name in names}
        self.hgs('listing-index', 'enable', '--json')
        self.ready_rows()

        def ready_generation():
            # A complete ls can precede the worker publishing ready status.
            # Only that status carries a generation. Never retry a capture,
            # an unavailable index or a generation mismatch.
            deadline = time.monotonic() + 6
            while True:
                status = json.loads(self.hgs('listing-index', 'status', '--json'))
                if status['state'] != 'building' or time.monotonic() >= deadline:
                    self.assertEqual(status['state'], 'ready', status)
                    return status['generation']
                time.sleep(0.05)

        generation = ready_generation()
        args = ('ls', '--json', '--local', '--no-archives')
        serial = json.loads(self.hgs(*args, '--paged', '--page-size', '128'))['sessions']

        # Both invocations see the same pane bytes. The first call for each
        # pane waits for the other three, and one worker can fail before read.
        original = self.bin / 'compact-original-tmux'
        shutil.copy2(self.bin / 'tmux', original)
        (self.bin / 'tmux').write_text(f'''#!/usr/bin/env python3
import os
from pathlib import Path
import sys
import time

trace = os.environ.get("COMPACT_CAPTURE_TRACE")
if trace and sys.argv[1:4] == ["capture-pane", "-p", "-t"] and sys.argv[-1] in {sorted(panes)!r}:
    directory = Path(trace)
    pane = sys.argv[-1]
    with (directory / (pane + ".calls")).open("a") as log:
        log.write(str(os.getpid()) + "\\n")
    first = directory / (pane + ".first")
    if not first.exists():
        first.touch()
        deadline = time.monotonic() + 1.2
        while len(list(directory.glob("*.first"))) < 4 and time.monotonic() < deadline:
            time.sleep(0.01)
        if len(list(directory.glob("*.first"))) < 4:
            (directory / (pane + ".serial")).touch()
        if os.environ.get("COMPACT_CAPTURE_FAIL") == pane:
            sys.exit(1)
    sys.stdout.write({frame!r})
    sys.exit(0)
os.execv({str(original)!r}, [{str(original)!r}, *sys.argv[1:]])
''')
        for failed in (None, min(panes)):
            with self.subTest(failed=failed):
                trace = self.root / ('worker-failure' if failed else 'parallel')
                trace.mkdir()
                env = dict(self.env, COMPACT_CAPTURE_TRACE=str(trace), COMPACT_CAPTURE_FAIL=failed or '')
                done = subprocess.run([str(HGS), *args], env=env, capture_output=True, text=True, timeout=12)
                self.assertEqual(done.returncode, 0, done.stderr)
                self.assert_rows(serial, json.loads(done.stdout)['sessions'])
                self.assertFalse(list(trace.glob('*.serial')), 'compact captures did not overlap')
                for pane in panes:
                    pids = (trace / (pane + '.calls')).read_text().splitlines()
                    self.assertEqual(len(pids), 2 if pane == failed else 1)
                    for pid in pids:
                        self.assertFalse(Path(f'/proc/{pid}').exists(), 'capture survived listing return')
        self.assertEqual(ready_generation(), generation)
        self.assertEqual({name: self.binding(name) for name in names}, before)

    def test_full_mobile_mixed_private_inventory_keeps_exact_canonical_detail(self):
        import threading
        frame='› \n\n  gpt-6 high · /srv/example\n'
        source=self.bin/'codex';script=source.read_text()
        source.write_text(script.replace('\nfor line in sys.stdin:',f'\nprint({frame!r},flush=True)\nfor line in sys.stdin:',1))
        owners=[self.start('kimi' if n<13 else ('codex' if n<84 else 'claude'),f'mixed-mobile-{n}') for n in range(94)]
        for n,name in enumerate(owners):
            path=self.root/'state'/(hashlib.sha256(name.encode()).hexdigest()+'.json')
            record=json.loads(path.read_text());record['fixture_padding']='x'*(72<<10)
            phase='tool' if n<13 else 'working' if n<21 else 'idle' if n<75 else 'unknown' if n<85 else 'error' if n<93 else 'compacting'
            if n<78:record['recovery_user_text']='Private fixture request '+('r'*1570)
            if n<86:record['prompt']='Private prompt '+('p'*1230)
            if n<92:record['last_message']='Private response '+('m'*610)
            record.update(phase=phase,activity='busy' if phase in ['tool','working','compacting'] else 'idle' if phase=='idle' else 'unknown')
            if phase=='error':record.update(error='Private fixture native error',attention_id=f'error-{n}',attention_started=123)
            if phase=='unknown':record['expected_id']='unconfirmed-native'
            if n in [20,93]:record['subagents']={'child':dict(state='working',name='Private worker')}
            path.write_text(json.dumps(record))
        self.hgs('listing-index','enable','--json')
        self.wait(lambda:json.loads(self.hgs('listing-index','status','--json'))['state']=='ready')
        errors=[];stop=threading.Event();started=threading.Event();writes=[]
        reader_ready=threading.Event();final_waiting=threading.Event()
        advance=threading.Event();finished=threading.Event();deadline=0;final_completion=[]
        def writer():
            try:
                for n in range(4):
                    if n==3:
                        # Retain one real write until the exact final read and
                        # its parity checks finish. The original read deadline
                        # bounds this handoff as well as the final commit.
                        final_waiting.set()
                        if not reader_ready.wait(8):raise TimeoutError('reader did not establish its budget')
                        if stop.is_set():return
                        if not advance.wait(max(0,deadline-time.monotonic())):
                            raise TimeoutError('final writer handoff exceeded the original deadline')
                    if stop.is_set():return
                    self.send_event(owners[13],'UserPromptSubmit',prompt=f'Private mixed writer {n}')
                    completed_at=time.monotonic()
                    if n==3:final_completion.append(completed_at)
                    writes.append(n);started.set()
                    if n<2 and stop.wait(1.5):return
            except Exception as error:errors.append(repr(error));started.set()
            finally:finished.set()
        thread=threading.Thread(target=writer);thread.start();attempts=[]
        try:
            self.assertTrue(started.wait(8))
            deadline=time.monotonic()+12;reader_ready.set()
            while time.monotonic()<deadline:
                began=time.monotonic();held=final_waiting.is_set()
                result,resources=self.measured_full()
                attempts.append(dict(resources=resources,code=result.returncode,seconds=time.monotonic()-began,bytes=len(result.stdout.encode()),error=result.stderr.strip(),writer_alive=thread.is_alive(),writer_waiting_before_read=held))
                if result.returncode==0:
                    if held:break
                else:
                    if 'overlays exceeded their' in result.stderr:break
                    self.assertEqual(result.stdout,'')
                time.sleep(.05)
            self.assertFalse(errors,errors);self.assertEqual(result.returncode,0,result.stderr)
            self.assertTrue(attempts[-1]['writer_alive'])
            self.assertTrue(attempts[-1]['writer_waiting_before_read'])
            self.assertTrue(final_waiting.is_set());self.assertFalse(finished.is_set())
            self.assertEqual(writes,[0,1,2],'the fourth original write must still be pending')
            body=json.loads(result.stdout);rows=body['sessions']
            self.assertEqual(len(rows),len(owners));self.assertEqual({row['name'] for row in rows},set(owners))
            before={name:self.binding(name) for name in owners}
            for row in rows:
                for key in ['session_id','run_id','conversation_id']:self.assertEqual(row[key],before[row['name']][key])
                self.assertNotIn('listing_details',row,'withdrawn inert representation escaped')
            oracle=subprocess.run([str(HGS),'__state','merge'],input=json.dumps(body),env=self.env,capture_output=True,text=True,timeout=12)
            self.assertEqual(oracle.returncode,0,oracle.stderr)
            self.assert_rows(json.loads(oracle.stdout)['sessions'],rows)
            self.assertEqual({name:self.binding(name) for name in owners},before,'listing changed canonical records')
            target=owners[-1];detail=json.loads(self.hgs('inspect',target,'--skip-processes'))
            for key in ['name','run_id','conversation_id']:self.assertEqual(detail[key],before[target][key])
            capture=os.environ.get('ZERUS_LISTING_MIXED_CAPTURE')
            if capture:Path(capture).write_text(result.stdout)
            advance.set()
            self.assertTrue(finished.wait(max(0,deadline-time.monotonic())),
                            'the fourth original write exceeded the original deadline')
            self.assertFalse(errors,errors);self.assertEqual(writes,[0,1,2,3])
            self.assertEqual(len(final_completion),1)
            self.assertLessEqual(final_completion[0],deadline,
                                 'the fourth hook completed after the original deadline')
        finally:
            stop.set();reader_ready.set();advance.set();thread.join(10)
            print(json.dumps(dict(control='root-mix94-held-final-write',writes=writes,attempts=attempts)),flush=True)
            self.assertFalse(thread.is_alive(),'the private writer did not physically settle')

    def test_full_mobile_snapshot_supports_live_inventory_without_whole_record_overlays(self):
        import threading
        count=int(os.environ.get('ZERUS_LISTING_LIVE_COUNT','20'))
        # Recorded ordinary Claude frame, emitted by our genuine fixture process.
        idle=os.environ.get('ZERUS_LISTING_IDLE')=='1'
        frame=(Path(__file__).parent/'fixtures'/('claude-approval-denied.txt' if idle else 'claude-approval-running.txt')).read_text()
        if idle:
            # The recorded idle pane is120 columns; emit its complete rules
            # at this private80-column terminal width, never a wrapped panel.
            frame='\n'.join('─'*40 if line and set(line)=={'─'} else line.lstrip() if line.strip().startswith('● high') else line for line in frame.splitlines())+'\n'
        source=self.bin/'claude';script=source.read_text()
        self.assertIn('\nfor line in sys.stdin:',script)
        source.write_text(script.replace('\nfor line in sys.stdin:',f'\nprint({frame!r},flush=True)\nfor line in sys.stdin:',1))
        owners=[self.start('claude',f'full-mobile-{n}') for n in range(count)]
        for name in owners:
            self.send_event(name,'UserPromptSubmit',prompt='Private live working fixture')
            self.send_event(name,'PreToolUse',tool_name='Bash',tool_use_id='private-working',tool_input={'command':'printf example'})
            if idle:self.send_event(name,'Stop',last_assistant_message='Private idle reply')
        state=self.root/'state'
        for name in owners:
            path=state/(hashlib.sha256(name.encode()).hexdigest()+'.json')
            value=json.loads(path.read_text());value['fixture_padding']='x'*int(os.environ.get('ZERUS_LISTING_PADDING_BYTES',str(256<<10)))
            path.write_text(json.dumps(value))
        self.hgs('listing-index','enable','--json')
        self.wait(lambda:json.loads(self.hgs('listing-index','status','--json'))['state']=='ready')
        errors=[];stop=threading.Event();started=threading.Event();writes=[]
        def writer():
            try:
                for n in range(4):
                    if stop.is_set():break
                    self.send_event(owners[0],'UserPromptSubmit',prompt=f'Private bounded writer {n}')
                    writes.append(n);started.set()
                    if stop.wait(1.5):break
            except Exception as error:errors.append(repr(error));started.set()
        thread=threading.Thread(target=writer);thread.start();self.assertTrue(started.wait(8))
        attempts=[];result=None
        try:
            deadline=time.monotonic()+12
            while time.monotonic()<deadline:
                began=time.monotonic()
                result,resources=self.measured_full()
                attempts.append(dict(resources=resources,code=result.returncode,seconds=time.monotonic()-began,stdout_bytes=len(result.stdout.encode()),error=result.stderr.strip(),writer_alive=thread.is_alive()))
                if result.returncode==0:break
                self.assertEqual(result.stdout,'')
                if 'overlays exceeded their' in result.stderr:break
                time.sleep(.05)
        finally:
            stop.set();thread.join(10)
        print(json.dumps(dict(control='full-mobile-live-writer',owners=count,record_bytes=sum(p.stat().st_size for p in state.glob('*.json') if len(p.stem)==64),writes=writes,attempts=attempts)),flush=True)
        self.assertFalse(errors,errors);self.assertFalse(thread.is_alive())
        self.assertEqual(result.returncode,0,result.stderr)
        self.assertTrue(attempts[-1]['writer_alive'],'no supported full cut while the bounded writer was resident')
        body=json.loads(result.stdout);rows=body['sessions']
        self.assertEqual({row['name'] for row in rows},set(owners));self.assertEqual(len(rows),count)
        for row in rows:
            record=self.binding(row['name'])
            for key in ('session_id','run_id','conversation_id'):
                self.assertEqual(row[key],record[key],(row['name'],key))
            self.assertTrue(row['tracked']);self.assertTrue(row['terminal_supported'])
        before={name:self.binding(name) for name in owners}
        oracle=subprocess.run([str(HGS),'__state','merge'],input=json.dumps(body),env=self.env,capture_output=True,text=True,timeout=12)
        self.assertEqual(oracle.returncode,0,oracle.stderr)
        self.assert_rows(json.loads(oracle.stdout)['sessions'],rows)
        self.assertEqual({name:self.binding(name) for name in owners},before,'display projection rewrote canonical bindings')
        # The encrypted native connector fixture consumes this exact CLI body.
        capture=os.environ.get('ZERUS_LISTING_CAPTURE')
        if capture:Path(capture).write_text(result.stdout)

    def test_live_terminal_id_rename_reply_and_attention_keep_all_public_fields(self):
        name=self.start('claude','listing')
        self.send_event(name,'UserPromptSubmit',prompt='A public request')
        self.send_event(name,'Stop',last_assistant_message='Public reply')
        twin=self.start('codex','id-listing');self.move_to_id_layout(twin)
        expected=self.projected()
        self.hgs('listing-index','enable','--json')
        actual=self.ready_rows();self.assert_rows(expected,actual)
        self.assertTrue(next(row for row in actual if row['name']==name).get('reply_id'))
        # Genuine hooks use the existing native producer; no admission bypass.
        self.send_event(name,'PreToolUse',tool_name='Bash',tool_use_id='listing-tool',tool_input={'command':'printf example'})
        self.send_event(name,'PermissionRequest',tool_name='Bash')
        # Disable only this private computer to obtain the canonical compatibility oracle.
        self.hgs('listing-index','disable','--json');expected=self.projected()
        self.hgs('listing-index','enable','--json');self.assert_rows(expected,self.ready_rows())
        self.send_event(name,'PostToolUse',tool_name='Bash',tool_use_id='listing-tool',tool_response={'output':'ok'})
        renamed=name.rsplit('/',1)[0]+'/renamed';self.hgs('rename',name,renamed)
        self.hgs('listing-index','disable','--json');expected=self.projected()
        self.hgs('listing-index','enable','--json');actual=self.ready_rows();self.assert_rows(expected,actual)
        self.assertIn(renamed,[row['name'] for row in actual])

    def shifted_start_binding(self, name):
        from datetime import datetime, timedelta

        record = self.binding(name)
        pin = record['process_index_pin']
        state = self.root / 'state'
        candidates = [state / (hashlib.sha256(name.encode()).hexdigest() + '.json'),
                      state / 'sessions' / (record['session_id'] + '.json')]
        path = next(path for path in candidates if path.is_file() and json.loads(path.read_text()) == record)
        self.assertEqual(pin['child']['pid'], record['pid'])
        self.assertEqual(pin['supervisor']['pid'], record['supervisor']['pid'])
        for role in ('child', 'supervisor'):
            proc = Path(f"/proc/{pin[role]['pid']}/stat").read_text().rsplit(')', 1)[1].split()
            self.assertEqual(int(proc[19]), pin[role]['birth']['Linux'])

        # Shift the persisted compatibility text without changing either native
        # birth. A fresh hgs process sees an exact pane and the real kernel PIDs.
        form = '%a %b %d %H:%M:%S %Y'
        shifted = datetime.strptime(record['process_start'], form) - timedelta(seconds=1)
        record['process_start'] = pin['child_start'] = shifted.strftime('%a %b %e %H:%M:%S %Y')
        return path, record

    def save_listing_binding(self, path, record):
        pending = path.with_suffix('.test-pending')
        # Match the private canonical publication, including its mode.
        with os.fdopen(os.open(pending, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), 'w') as file:
            json.dump(record, file)
        pending.replace(path)

    def test_slow_later_compact_capture_preserves_earlier_native_readiness(self):
        frame = '› \n\n  gpt-6 high · /srv/example\n'
        agent = self.bin / 'codex'
        agent.write_text(agent.read_text().replace(
            '\nfor line in sys.stdin:', f'\nprint({frame!r},flush=True)\nfor line in sys.stdin:', 1))
        bindings = []
        for n in range(2):
            name = self.start('codex', f'parallel-readiness-{n}')
            self.send_event(name, 'Stop', last_assistant_message='Fixture reply')
            path, record = self.shifted_start_binding(name)
            self.save_listing_binding(path, record)
            bindings.append((path, record))
        earlier, later = [record for _, record in sorted(bindings, key=lambda pair: pair[0])]
        self.hgs('listing-index', 'enable', '--json')
        self.ready_rows()
        cut = json.loads(self.hgs('listing-index', 'status', '--json'))
        self.assertEqual(cut['state'], 'ready')

        original = self.bin / 'readiness-original-tmux'
        shutil.copy2(self.bin / 'tmux', original)
        (self.bin / 'tmux').write_text(f'''#!/usr/bin/env python3
import os
from pathlib import Path
import sys
import time

trace = os.environ.get("COMPACT_READINESS_TRACE")
if trace and sys.argv[1:] == ["capture-pane", "-p", "-t", {later["pane"]!r}]:
    directory = Path(trace)
    if not (directory / "started").exists():
        (directory / "started").touch()
        time.sleep(0.65)
        (directory / "delayed").touch()
os.execv({str(original)!r}, [{str(original)!r}, *sys.argv[1:]])
''')
        args = ('ls', '--json', '--local', '--no-archives')

        def capture(label, *extra):
            trace = self.root / label
            trace.mkdir()
            env = dict(self.env, COMPACT_READINESS_TRACE=str(trace))
            result = subprocess.run([str(HGS), *args, *extra], env=env, capture_output=True,
                                    text=True, timeout=12)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertTrue((trace / 'delayed').exists(), 'later screen was not delayed')
            return {row['name']: row for row in json.loads(result.stdout)['sessions']}

        serial = capture('serial-readiness', '--paged', '--page-size', '128')
        proof = serial[earlier['name']].get('native_readiness')
        self.assertIsNotNone(proof, 'the serial read did not qualify the earlier pane')
        self.assertNotIn('native_readiness', serial[later['name']])
        parallel = capture('parallel-readiness')
        self.assertEqual(parallel[earlier['name']].get('native_readiness'), proof)
        self.assert_rows(list(serial.values()), list(parallel.values()))
        observed = json.loads(self.hgs('listing-index', 'status', '--json'))
        self.assertEqual((observed['state'], observed['generation']), ('ready', cut['generation']))

    def test_native_birth_disagreement_is_unverified_in_listing_and_watch(self):
        from test_watch import Stream

        name = self.start('codex', 'clock-drift')
        self.send_event(name, 'Stop', last_assistant_message='Private fixture reply')
        path, record = self.shifted_start_binding(name)

        def selected(rows):
            return next(row for row in rows if row['name'] == name)

        self.save_listing_binding(path, record)
        canonical = selected(self.projected())
        proof = {"version": 1, "session_id": record["session_id"], "run_id": record["run_id"],
                 "conversation_id": record["conversation_id"], "send": True,
                 "pause": True, "terminate": True}
        self.assertEqual((canonical['runtime_state'], canonical['process_state']), ('live', 'unverified'))
        self.assertEqual(canonical.get('native_readiness'), proof)
        self.assertFalse(canonical['terminal_supported'])
        self.assertNotIn('pause', canonical['allowed_actions'])
        self.assertNotIn('terminate', canonical['allowed_actions'])
        self.hgs('listing-index', 'enable', '--json')
        indexed = selected(self.ready_rows())
        self.assertEqual(indexed['process_state'], 'unverified')
        self.assertEqual(indexed.get('native_readiness'), proof)
        self.assertFalse(indexed['terminal_supported'])
        self.assertEqual(self.binding(name), record)

        stream = Stream(self, executable=HGS)
        snapshot = stream.next(lambda frame: frame['t'] == 'snapshot' and frame['topic'] == 'catalog')
        watched = selected(item['row'] for item in snapshot['items'])
        self.assertEqual(watched['process_state'], 'unverified')
        self.assertEqual(watched.get('native_readiness'), proof)
        observed = subprocess.run([str(HGS), 'send', name, '--observe', '--json'], env=self.env,
                                  input=json.dumps({'expected_run_id': record['run_id'],
                                                    'expected_conversation_id': record['conversation_id']}),
                                  capture_output=True, text=True, timeout=5, check=True)
        readiness = json.loads(observed.stdout)
        self.assertFalse(readiness['ready'])
        self.assertIn('the exact agent process is no longer running', readiness['reason'])
        blocked = subprocess.run([str(HGS), 'terminate', name, '--expected-run-id', record['run_id']],
                                 env=self.env, capture_output=True, text=True, timeout=5)
        self.assertNotEqual(blocked.returncode, 0)
        self.assertIn('Agent process identity changed; terminal kept', blocked.stderr)
        self.assertEqual(self.binding(name), record)

        # The PID is still occupied, but its reported birth must match the pin.
        record['process_index_pin']['child']['birth']['Linux'] += 1
        self.save_listing_binding(path, record)
        update = stream.next(lambda frame: frame['t'] == 'delta' and frame['topic'] == 'catalog' and
                             any(item['row']['name'] == name and item['row']['process_state'] == 'exited'
                                 for item in frame['upsert']))
        changed = selected(item['row'] for item in update['upsert'])
        self.assertFalse(changed['terminal_supported'])
        self.assertNotIn('native_readiness', changed)
        self.assertEqual(stream.close(), 0)

    def test_watch_captures_distinct_live_footers_together_and_falls_back_on_bad_framing(self):
        import sqlite3
        from contextlib import closing
        from test_watch import Stream

        agent = self.bin / 'codex'
        entry = '\nfor line in sys.stdin:'
        agent.write_text(agent.read_text().replace(entry, entry + '''
    if line.strip() in ('low', 'high'):
        print('\\n' * 100 + 'gpt-6 ' + line.strip(), flush=True)
        continue''', 1))
        names = [self.start('codex', f'watch-frames-{n}') for n in range(2)]
        records = [self.binding(name) for name in names]
        state = self.root / 'state'
        for record in records:
            path = next(p for p in (state / 'sessions' / (record['session_id'] + '.json'),
                                    state / (hashlib.sha256(record['name'].encode()).hexdigest() + '.json'))
                        if p.is_file() and json.loads(p.read_text()) == record)
            record.update(model='gpt-6', effort='medium')
            self.save_listing_binding(path, record)
        self.hgs('listing-index', 'enable', '--json')
        self.ready_rows()
        original = self.bin / 'original-tmux'
        shutil.copy2(self.bin / 'tmux', original)
        trace = self.root / 'captures'
        broken = self.root / 'truncate'
        (self.bin / 'tmux').write_text(f'''#!/bin/sh
if [ "$1" = display-message ] && [ "$7" = capture-pane ]; then
    echo group >> "{trace}"
    if [ -e "{broken}" ]; then printf "truncated"; exit 0; fi
elif [ "$1" = capture-pane ]; then
    echo single >> "{trace}"
fi
exec "{original}" "$@"
''')
        stream = Stream(self, executable=HGS)
        stream.next(lambda f: f['t'] == 'snapshot' and f['topic'] == 'catalog' and f['last'], timeout=20)
        for levels in [('high', 'low'), ('low', 'high')]:
            for record, level in zip(records, levels):
                pane = record['pane']
                self.t('send-keys', '-t', pane, level, 'Enter')
                self.wait(lambda: 'gpt-6 ' + level in self.t('capture-pane', '-p', '-t', pane))
            trace.write_text('')
            # One journal commit invalidates both rows on the same pulse.
            with closing(sqlite3.connect(state / 'events.sqlite3')) as db, db:
                for record in records:
                    db.execute('INSERT INTO events(name, conversation, payload) VALUES(?,?,?)',
                               (record.get('journal_name') or record['name'], record['conversation_id'],
                                json.dumps(dict(type='Stop', at=time.time(), detail='Fixture reply'))))
            delta = stream.next(lambda f: f['t'] == 'delta' and len(f['upsert']) == 2, timeout=10)
            got = {item['row']['name']: item['row'].get('effort') for item in delta['upsert']}
            self.assertEqual(got, dict(zip(names, levels)))
            self.assertEqual(trace.read_text().splitlines(), ['group'] + ['single'] * (2 if broken.exists() else 0))
            broken.touch()
        self.assertEqual(stream.close(), 0)

    def test_indexed_watch_journal_reply_and_attention_match_listing(self):
        from test_watch import Stream

        name=self.start('claude','indexed-watch-journal')
        self.hgs('listing-index','enable','--json')
        self.ready_rows()
        stream=Stream(self,executable=HGS)
        rows=[]
        while True:
            frame=stream.next(lambda frame:frame['t']=='snapshot' and frame['topic']=='catalog',timeout=20)
            rows.extend(frame['items'])
            if frame['last']:break
        self.assertIn(name,[item['row']['name'] for item in rows])

        self.send_event(name,'UserPromptSubmit',prompt='Public indexed watch request')
        self.send_event(name,'Stop',last_assistant_message='Public indexed watch reply')
        delta=stream.next(lambda frame:frame['t']=='delta' and any(item['row']['name']==name and item['row'].get('reply_id') for item in frame['upsert']),timeout=20)
        watched=next(item['row'] for item in delta['upsert'] if item['row']['name']==name)
        current=next(row for row in self.ready_rows() if row['name']==name)
        self.assert_rows([current],[watched])

        self.send_event(name,'PreToolUse',tool_name='Bash',tool_use_id='indexed-watch-tool',tool_input={'command':'printf example'})
        self.send_event(name,'PermissionRequest',tool_name='Bash')
        delta=stream.next(lambda frame:frame['t']=='delta' and any(item['row']['name']==name and item['row'].get('attention_signature') for item in frame['upsert']),timeout=20)
        watched=next(item['row'] for item in delta['upsert'] if item['row']['name']==name)
        current=next(row for row in self.ready_rows() if row['name']==name)
        self.assertTrue(current.get('attention_signature'))
        self.assert_rows([current],[watched])
        self.assertEqual(stream.close(),0)

    def test_correlated_clock_disagreement_keeps_indexed_page_available(self):
        # The explicit page permits only 16 canonical overlays. Produce an
        # ordinary public inventory where more than 16 saved starts disagree.
        frame = '› \n\n  gpt-6 high · /srv/example\n'
        code = self.bin / 'codex'
        script = code.read_text()
        entry = '\nfor line in sys.stdin:'
        self.assertIn(entry, script)
        code.write_text(script.replace(entry, f'\nprint({frame!r}, flush=True){entry}', 1))
        owners = [self.start('codex', f'clock-drift-page-{i}') for i in range(19)]
        for name in owners:
            self.send_event(name, 'Stop', last_assistant_message='Private fixture reply')
        replaced, unpinned = owners[-2:]
        for name in owners:
            path, record = self.shifted_start_binding(name)
            if name == replaced:
                record['process_index_pin']['child']['birth']['Linux'] += 1
            if name == unpinned:
                del record['process_index_pin']
            self.save_listing_binding(path, record)

        self.hgs('listing-index', 'enable', '--json')
        rows, counts = self.page_rows(size=None)
        self.assertEqual(counts, [len(owners)])
        self.assertEqual(len(rows), len(owners))
        expected = {name: 'exited' if name in (replaced, unpinned) else 'unverified' for name in owners}
        self.assertEqual({row['name']: row['process_state'] for row in rows}, expected)
        for row in rows:
            self.assertFalse(row['terminal_supported'])
            self.assertNotIn('process_index_pin', row)
        self.assertEqual({row['name']: row['process_state'] for row in self.ready_rows()}, expected)

    def test_large_native_prompt_can_keep_the_previous_listing_seed(self):
        from contextlib import closing
        import sqlite3

        # Let the private agent's real hook child read the long prompt from a
        # fixture file. The synthetic hook-control socket has a smaller bound.
        code = self.bin / 'codex'
        script = code.read_text()
        entry = '    if line.strip() == "switch":'
        self.assertIn(entry, script)
        code.write_text(script.replace(entry, '''    if line.strip() == "listing-size-fixture":
        event("UserPromptSubmit", prompt=(home / "listing-size-prompt").read_text())
    elif line.strip() == "switch":''', 1))
        name = self.start('codex', 'listing-large-prompt')
        self.hgs('listing-index', 'enable', '--json')
        database = self.root / 'state/listing-metadata/certified/index.sqlite3'
        source = hashlib.sha256(name.encode()).hexdigest() + '.json'

        def seed_for(prompt):
            (self.root / 'listing-size-prompt').write_text(prompt)
            self.t('send-keys', '-t', self.binding(name)['pane'], 'listing-size-fixture', 'Enter')
            self.wait(lambda: self.binding(name).get('recovery_user_text') == prompt)
            self.assertIn(name, [row['name'] for row in self.ready_rows()])
            with closing(sqlite3.connect(f'{database.as_uri()}?mode=ro', uri=True)) as db:
                seed, = db.execute('SELECT seed FROM sources WHERE source=? AND issue IS NULL', (source,)).fetchone()
            self.assertEqual(json.loads(seed)['record']['recovery_user_text'], prompt)
            return seed

        def size(value):
            return len(json.dumps(value, ensure_ascii=False, separators=(',', ':')).encode())

        anchor = json.loads(seed_for('"' * 1024))
        pin = anchor['record'].pop('process_index_pin')
        self.assertTrue(anchor['record']['_listing'].pop('process_pin_checked'))
        anchor['record']['recovery_user_text'] = ''
        limit = 256 << 10
        escaped_bytes = limit - size(anchor) - 96
        prompt = '"' * (escaped_bytes // 2) + 'x' * (escaped_bytes % 2)
        self.assertLessEqual(len(prompt), limit // 2)
        preserved = seed_for(prompt)
        self.assertGreater(len(preserved.encode()), limit - 192)
        self.assertLessEqual(len(preserved.encode()), limit)
        legacy = json.loads(preserved)
        self.assertTrue(legacy['record']['_listing']['live_public'])
        self.assertNotIn('process_index_pin', legacy['record'])
        self.assertNotIn('process_pin_checked', legacy['record']['_listing'])
        legacy['record']['process_index_pin'] = pin
        legacy['record']['_listing']['process_pin_checked'] = True
        self.assertGreater(size(legacy), limit)
        self.assertEqual(self.page_rows(size=None)[1], [1])


import test_process_control

@unittest.skipUnless(sys.platform in ('linux', 'darwin') and shutil.which('tmux'), 'private native process tree')
class BackgroundListingIndex(unittest.TestCase):
    script=test_process_control.ProcessControl.script
    write_record=test_process_control.ProcessControl.write_record
    tmux=test_process_control.ProcessControl.tmux
    wait_for=test_process_control.ProcessControl.wait_for
    setUp=test_process_control.ProcessControl.setUp

    def tearDown(self):
        directory=self.root/'state/listing-metadata'
        if directory.is_dir():
            (directory/'disabled').write_text('1\n')
            deadline=time.monotonic()+5
            while time.monotonic()<deadline:
                try:
                    with (directory.parent/'listing-coverage-v1/certified-worker.lock').open('rb') as handle:fcntl.flock(handle,fcntl.LOCK_EX|fcntl.LOCK_NB)
                    break
                except FileNotFoundError:break
                except BlockingIOError:time.sleep(.02)
            else:self.fail('private worker did not settle')
        test_process_control.ProcessControl.tearDown(self)

    def call(self,*args):
        return subprocess.run([str(HGS),*args],env=self.env,text=True,capture_output=True,timeout=12)

    def ready_rows(self):
        deadline=time.monotonic()+8
        while time.monotonic()<deadline:
            reply=self.call('ls','--json','--local','--no-archives')
            if reply.returncode==0:return json.loads(reply.stdout)['sessions']
            time.sleep(.05)
        self.fail(reply.stderr)

    def test_watch_rechecks_owned_work_after_a_child_exits_without_a_hook(self):
        import signal
        from test_watch import Stream

        self.record.update(phase='idle', activity='idle', active_tools={})
        self.write_record()
        enabled = self.call('listing-index', 'enable', '--json')
        self.assertEqual(enabled.returncode, 0, enabled.stderr)
        self.ready_rows()
        stream = Stream(self, executable=HGS)
        key = 'run:' + self.run_id
        initial = stream.next(lambda f: f['t'] == 'snapshot' and f['topic'] == 'catalog' and f['last'])
        row = next(item['row'] for item in initial['items'] if item['key'] == key)
        self.assertEqual(row['process_work']['count'], 2)
        for pid, remaining in zip(self.children, (1, 0)):
            os.killpg(pid, signal.SIGKILL)
            stream.next(lambda f: f['t'] == 'delta' and any(
                item['key'] == key and item['row']['process_work']['count'] == remaining
                for item in f['upsert']), timeout=20)
            canonical = next(row for row in self.ready_rows() if row['name'] == self.name)
            self.assertEqual(canonical['process_work']['count'], remaining)
        self.assertEqual(stream.close(), 0)

    def test_background_unknown_and_recorded_jobs_match_the_canonical_live_rows(self):
        import signal
        self.record.update(phase='idle',activity='idle',active_tools={},reply_id='public-reply',last_reply_at=1,last_message='Public reply')
        self.write_record()
        original=self.record['process_start']
        for state in ['background','unknown','historical']:
            with self.subTest(state=state):
                if state=='unknown':self.record['process_start']='another native birth'
                if state=='historical':
                    self.record['process_start']=original
                    for pid in self.children:
                        try:os.killpg(pid,signal.SIGKILL)
                        except ProcessLookupError:pass
                    self.record['shell_jobs']=dict(old=dict(id='old',status='running',background=True,observed=True,source='hooks',run_id=self.run_id,conversation_id=self.conversation_id,command='recorded command'))
                    time.sleep(.1)
                self.write_record()
                disabled=self.call('listing-index','disable','--json');self.assertEqual(disabled.returncode,0,disabled.stderr)
                expected=self.ready_rows()
                enabled=self.call('listing-index','enable','--json');self.assertEqual(enabled.returncode,0,enabled.stderr)
                actual=self.ready_rows();ListingIndex.assert_rows(self,expected,actual)
                row=next(row for row in actual if row['name']==self.name)
                self.assertEqual(row['process_work']['count'],dict(background=2,unknown=None,historical=0)[state])


import test_remote_login_shells

@unittest.skipUnless(sys.platform.startswith('linux'), 'Linux index activation and private fake peer')
class RemoteListingIndex(unittest.TestCase):
    setUp=test_remote_login_shells.RemoteLoginShells.setUp
    hgs=test_remote_login_shells.RemoteLoginShells.hgs
    received=test_remote_login_shells.RemoteLoginShells.received

    def peer_program(self,capable):
        script="""#!/usr/bin/env python3
import json,os,sys
from pathlib import Path
args=sys.argv[1:]
if args==['--help']:
 print('guarded-create-v1\\nCAPABILITY');sys.exit(0)
if args==['--version']:
 print('hgs 9.9.9');sys.exit(0)
root=Path.home();(root/'argv.json').write_text(json.dumps(args));(root/'stdin').write_text(sys.stdin.read())
if '--paged' in args:
 print(json.dumps(dict(host='peer',ok=True,sessions=[dict(name='codex/example/one')],listing_page=dict(abi='session-listing-metadata-v1',coverage='ready',complete=False,generation=1,next_cursor='next-private-token'))))
elif 'listing-index' in args:print(json.dumps(dict(enabled=False,state='disabled')))
else:print(json.dumps(dict(host='peer',ok=True,sessions=[])))
""".replace('CAPABILITY','session-listing-metadata-v1' if capable else '')
        (self.peer/'.local/bin/hgs').write_text(script)
        # Emulate SSH, whose remote process receives none of our HGS_*.
        ssh=test_remote_login_shells.FAKE_SSH.replace("env = dict(os.environ, HOME=", "env = dict({k:v for k,v in os.environ.items() if not k.startswith('HGS_')}, HOME=")
        (self.root/'fake-ssh').write_text(ssh)

    def test_remote_pages_preserve_the_wire_body_cursor_and_noninteractive_route(self):
        self.peer_program(True)
        result=self.hgs('/bin/sh','@peer','ls','--json','--local','--no-archives','--paged','--page-size','1','--cursor','original-private-token')
        self.assertEqual(result.returncode,0,result.stderr)
        value=json.loads(result.stdout)
        self.assertEqual(value['listing_page']['next_cursor'],'next-private-token')
        args,_=self.received();self.assertIn('--paged',args)
        self.assertEqual(args[args.index('--cursor')+1],'original-private-token')
        self.assertNotIn('-t',json.loads((self.root/'ssh-args.json').read_text()))
        result=self.hgs('/bin/sh','@peer','listing-index','status','--json')
        self.assertEqual(result.returncode,0,result.stderr)
        args,_=self.received();self.assertEqual(args,['listing-index','status','--json'])
        self.assertNotIn('-t',json.loads((self.root/'ssh-args.json').read_text()))

    def test_an_old_peer_never_interprets_listing_controls_as_a_launch(self):
        self.peer_program(False)
        for args in [('listing-index','status','--json'),('--expect-machine','11111111-1111-4111-8111-111111111111','listing-index','status','--json')]:
            result=self.hgs('/bin/sh','@peer',*args)
            self.assertNotEqual(result.returncode,0,f'older peer executed an unsupported display command: {args}')
            self.assertFalse((self.peer/'argv.json').exists(),'unsupported command reached the old peer dispatch')


if __name__ == '__main__':
    unittest.main()
