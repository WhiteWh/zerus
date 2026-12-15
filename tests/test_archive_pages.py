"""Indexed archive pages on private synthetic records; no agent or live mark is touched."""
from contextlib import closing
import json
import hashlib
import helper_custody
import errno
import os
import shlex
from pathlib import Path
import sqlite3
import subprocess
import shutil
import sys
import tempfile
import unittest
import uuid
import time
if os.name == 'posix':
    import fcntl

REPO=Path(__file__).resolve().parents[1]
HGS=Path(os.environ.get('HGS_TEST_BIN',REPO/'target/debug/hgs')).resolve()


def _io_report_lines(root):
    """Each HGS_TEST_IO_REPORT file: name, wall-clock mtime, and its rchar line."""
    report_dir = root / 'io-reports'
    if not report_dir.is_dir():
        return []
    reports = []
    for path in sorted(report_dir.iterdir()):
        try:
            st = path.stat()
            rchar = next((line for line in path.read_text(errors='replace').splitlines()
                          if line.startswith('rchar ')), 'rchar <absent>')
        except OSError:
            continue
        reports.append((path.name, st.st_mtime, rchar))
    return reports


def _subtree_entries(root, rel):
    """Remaining files under one subtree: rel path, size, mtime_ns, inode."""
    target = root / rel
    if not target.is_dir():
        return []
    entries = []
    for p in target.rglob('*'):
        try:
            st = p.lstat()
            entries.append((str(p.relative_to(root)), st.st_size, st.st_mtime_ns, st.st_ino))
        except OSError:
            pass
    return entries


def _sqlite_sidecars(root):
    """Remaining index.sqlite3* sidecars: rel path, size, mtime_ns, inode."""
    entries = []
    for p in root.rglob('index.sqlite3*'):
        try:
            st = p.lstat()
            entries.append((str(p.relative_to(root)), st.st_size, st.st_mtime_ns, st.st_ino))
        except OSError:
            pass
    return entries


def _diagnose_enotempty(root, teardown_start):
    """Read-only diagnostic for the ENOTEMPTY race: name the surviving entries,
    the io-reports written by each hgs child (a report whose mtime is later than
    the fixture's teardown start is the late opener), and the subtrees a late
    writer recreates. Never signals and never mutates the tree."""
    entries = []
    for p in root.rglob('*'):
        try:
            st = p.lstat()
            entries.append((str(p.relative_to(root)), st.st_size, st.st_mtime_ns, st.st_ino))
        except OSError:
            pass
    reports = _io_report_lines(root)
    late = [name for (name, mtime, _rchar) in reports if mtime > teardown_start]
    print('ENOTEMPTY diag root={0}\n'
          '  teardown_start={1}\n'
          '  entries={2!r}\n'
          '  io-reports={3!r}\n'
          '  late-report={4!r}\n'
          '  listing-metadata={5!r}\n'
          '  certified={6!r}\n'
          '  sidecars={7!r}'.format(
              root, teardown_start, entries, reports, late,
              _subtree_entries(root, 'state/listing-metadata'),
              _subtree_entries(root, 'state/certified'),
              _sqlite_sidecars(root)),
          file=sys.stderr)


class ArchivePages(unittest.TestCase):
    HELPER_TIMEOUT=30
    def setUp(self):
        self.custody=helper_custody.HelperCustody() if os.name=='posix' else None
        self.cleanup_ready=False
        self._io_seq=0
        # Cleanup owns this root explicitly. An unknown helper lifetime must
        # retain it; TemporaryDirectory's finalizer would delete it anyway.
        self.root=Path(tempfile.mkdtemp(prefix='zerus-archive-pages-'))
        self.addCleanup(self.cleanup_fixture)
        self.state=self.root/'state';self.archives=self.state/'archives';self.archives.mkdir(parents=True)
        socket=self.root/'tmux-private';socket.mkdir(mode=0o700)
        self.env={k:v for k,v in os.environ.items() if not k.startswith('HGS_') and k not in ('TMUX','TMUX_PANE','TMUX_TMPDIR','CLAUDE_CONFIG_DIR','CODEX_HOME','KIMI_CODE_HOME')}
        self.env.update(HOME=str(self.root),HGS_STATE_DIR=str(self.state),HGS_CONFIG_DIR=str(self.root/'config'),HGS_SELF='archive-fixture',HGS_PEERS='',TMUX_TMPDIR=str(socket))
        # Metadata commands need the ordinary explicit local-session opt-in on Windows.
        (self.root/'config').mkdir();(self.root/'config'/'local-sessions').touch()
        # Existing projection/cursor controls assert ready data. Bootstrap is
        # asynchronous now: hold only the launch gate, then explicitly drain the
        # private worker before those assertions. The native bootstrap control
        # below releases this gate and exercises the real detached helper.
        self.launch=None
        if os.name=='posix':
            aux=self.state/'archive-catalog-v2';aux.mkdir(mode=0o700)
            self.launch=open(aux/'launch.lock','a+b',opener=lambda path,flags:os.open(path,flags,0o600))
            self.addCleanup(self.launch.close)
            fcntl.flock(self.launch,fcntl.LOCK_EX)
    def command(self,*args,**kwargs):
        argv = args[0] if args else None
        if isinstance(argv, (list, tuple)) and argv and str(argv[0]) == str(HGS):
            self._io_seq += 1
            report_dir = self.root / 'io-reports'
            report_dir.mkdir(parents=True, exist_ok=True)
            first = argv[1] if len(argv) > 1 else 'hgs'
            safe = ''.join(ch if ch.isalnum() else '_' for ch in str(first))
            env = dict(kwargs.get('env') or os.environ)
            env['HGS_TEST_IO_REPORT'] = str(report_dir / f'{self._io_seq:04d}-{safe}')
            kwargs['env'] = env
        return self.custody.run(*args,**kwargs) if self.custody else subprocess.run(*args,**kwargs)
    def warm_listing(self):
        # Establish the complete ordinary reader before measuring warm I/O.
        # Status readiness alone can precede the first complete observation;
        # that observation may use the existing bounded publication retry.
        deadline=time.monotonic()+20
        def remaining():
            left=deadline-time.monotonic()
            self.assertGreater(left,0,'Private listing did not become ready before measurement')
            return left
        def status():
            result=self.command([str(HGS),'listing-index','status'],env=self.env,
                                capture_output=True,text=True,timeout=remaining())
            self.assertEqual(result.returncode,0,result.stderr)
            return json.loads(result.stdout)
        initial=status()
        self.assertIsInstance(initial.get('qualified'),bool)
        if initial['qualified']:
            result=self.command([str(HGS),'listing-index','enable'],env=self.env,
                                capture_output=True,text=True,timeout=remaining())
            self.assertEqual(result.returncode,0,result.stderr)
            while True:
                current=status()
                self.assertIs(current['enabled'],True,current)
                self.assertIs(current['qualified'],True,current)
                if current['state']=='ready':break
                if current['state']=='unavailable':
                    self.assertIn(current.get('reason'), (
                        'The session listing index is still being built. Try again shortly.',
                        'Listing metadata is still rebuilding',
                        # The first publication may hold SQLite's write
                        # lock. Still require ready before running strace.
                        'The session listing is busy. Try again shortly.',
                    ), current)
                else:self.assertEqual(current['state'],'building',current)
        complete=self.command([str(HGS),'ls','--json','--local'],env=self.env,
                              capture_output=True,text=True,timeout=remaining())
        self.assertEqual(complete.returncode,0,complete.stderr)
        self.assertIsInstance(json.loads(complete.stdout)['sessions'],list)
        remaining()
        if initial['qualified']:
            # The first full ls can still add files in the state root. If
            # the certified stamp predates that write, ls pays for a directory
            # census unrelated to archive size. Observe the worker's commit
            # before tracing either size, within the original warmup deadline.
            path=self.state/'listing-metadata/certified/index.sqlite3'
            with closing(sqlite3.connect(path.as_uri()+'?mode=ro',uri=True,timeout=1)) as db:
                while True:
                    remaining()
                    row=db.execute('SELECT g.dirs FROM meta m JOIN generations g '
                                   'ON m.generation=g.generation WHERE m.ready=1 AND g.complete=1').fetchone()
                    native=self.state.stat()
                    stamp=[native.st_dev,native.st_ino,*divmod(native.st_mtime_ns,10**9),
                           native.st_size,list(divmod(native.st_ctime_ns,10**9))]
                    if row and json.loads(row[0])[0]==stamp:
                        break
                    time.sleep(.025)
    def cleanup_fixture(self):
        try:
            if self.cleanup_ready:
                teardown_start = time.time()
                try:
                    shutil.rmtree(self.root)
                except OSError as error:
                    if error.errno == errno.ENOTEMPTY:
                        _diagnose_enotempty(self.root, teardown_start)
                    raise
            else:
                print(f'Fixture root retained: helper cleanup is unconfirmed: {self.root}',file=sys.stderr)
        finally:
            if self.custody:self.custody.close()
    def tearDown(self):
        result=self.command([str(HGS),'listing-index','disable'],env=self.env,
                            capture_output=True,text=True,timeout=20)
        self.assertEqual(result.returncode,0,result.stderr)
        if self.custody:
            # EOF covers pending launch as well as an admitted worker. A free
            # lease or a delay cannot prove a detached child has exited.
            try:self.custody.wait_until(time.monotonic()+self.HELPER_TIMEOUT)
            except (OSError,RuntimeError) as error:self.fail(str(error))
            coverage=self.state/'listing-coverage-v1'
            for name in ('launch.lock','certified-worker.lock'):
                try:fd=os.open(coverage/name,os.O_RDWR)
                except FileNotFoundError:continue
                except OSError as error:self.fail(f'listing-metadata {name} is unreadable: {error}')
                try:
                    try:fcntl.flock(fd,fcntl.LOCK_EX|fcntl.LOCK_NB)
                    except OSError as error:self.fail(f'listing-metadata {name} remains held after helper exit: {error}')
                    fcntl.flock(fd,fcntl.LOCK_UN)
                finally:os.close(fd)
        self.cleanup_ready=True
    def refresh(self):
        result=self.command([str(HGS),'__state','archive-catalog-worker'],env=self.env,capture_output=True,text=True,timeout=90)
        self.assertEqual(result.returncode,0,result.stderr)
    def record(self,index,at=100,**extra):
        ident=str(uuid.UUID(int=index+1));value=dict(version=1,name=f'codex/example/archived-{index}',agent='codex',run_id=f'run-{index}',conversation_id=f'conversation-{index}',state='archived',archive_id=ident,archived_at=at,created=1,cwd='/synthetic/project',**extra)
        path=self.archives/(ident+'.json');temp=path.with_suffix('.tmp');temp.write_text(json.dumps(value),encoding='utf-8');temp.replace(path)
        return value
    def run_query(self,query=None,fail=False,bounded=False):
        self.refresh()
        r=self.command([str(HGS),'archives','--json']+(['--bounded'] if bounded else []),input=json.dumps(query or {}),capture_output=True,text=True,env=self.env,timeout=30)
        if fail:self.assertNotEqual(r.returncode,0,r.stdout);return r
        self.assertEqual(r.returncode,0,r.stderr);return json.loads(r.stdout)

    @unittest.skipUnless(os.name == "posix", "private archive helper custody uses a Unix pipe")
    def test_explicit_archive_page_waits_for_sqlite_contention(self):
        record = self.record(0)
        self.refresh()
        self.assert_archive_sqlite_contention(
            self.state / "archive-catalog-v1.sqlite3", [record["archive_id"]], "archive metadata index",
        )

    @unittest.skipUnless(os.name == "posix", "private archive helper custody uses a Unix pipe")
    def test_explicit_archive_page_waits_for_an_attached_native_store(self):
        from contextlib import closing

        path = self.state / "dsh/archives-v1.sqlite3"
        path.parent.mkdir(mode=0o700)
        archive_id = str(uuid.uuid4())
        record = dict(version=1, name="dsh/example/archived", agent="dsh", backend="dsh",
                      archive_id=archive_id, session_id=str(uuid.uuid4()), run_id=str(uuid.uuid4()),
                      conversation_id=str(uuid.uuid4()), state="archived", archived_at=200, created=1)
        with closing(sqlite3.connect(path)) as db, db:
            db.executescript("""
                CREATE TABLE archive_meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
                CREATE TABLE archive_rows(id TEXT PRIMARY KEY, name TEXT, at REAL, search TEXT, body TEXT);
                INSERT INTO archive_meta VALUES ('id', 'native-catalog');
            """)
            db.execute("INSERT INTO archive_rows VALUES (?, ?, ?, ?, ?)",
                       (archive_id, record["name"], 200, record["name"], json.dumps(record)))
        with self.subTest(catalog="native only"):
            self.assertFalse((self.state / "archive-catalog-v1.sqlite3").exists())
            self.assert_archive_sqlite_contention(path, [archive_id], "Native archive")
        with self.subTest(catalog="native and terminal"):
            terminal = self.record(0)
            self.refresh()
            self.assert_archive_sqlite_contention(
                path, [archive_id, terminal["archive_id"]], "Native archive",
            )

        cases = [
            ("", "Native archive: Invalid column type Null at index: 0, name: substr(CAST(body AS BLOB), 1, ?2)"),
            ("{", "EOF while parsing an object at line 1 column 1"),
        ]
        for body, reason in cases:
            with closing(sqlite3.connect(path)) as db, db:
                db.execute("UPDATE archive_rows SET body = ? WHERE id = ?", (body, archive_id))
            for options in ([], ["--bounded"]):
                with self.subTest(malformed_native_body=body, options=options):
                    refused = self.command(
                        [str(HGS), "archives", "--json", *options], input="{}", env=self.env,
                        capture_output=True, text=True, timeout=5,
                    )
                    self.assertEqual((refused.returncode, refused.stdout), (1, ""))
                    self.assertEqual(
                        refused.stderr.strip(),
                        f'hgs: {record["name"]}: cannot read archive {archive_id}: {reason}',
                    )

    def assert_archive_sqlite_contention(self, path, archive_ids, error_prefix):
        from contextlib import closing, contextmanager

        command = [str(HGS), "archives", "--json"]

        @contextmanager
        def held_database():
            with closing(sqlite3.connect(path, isolation_level=None)) as db:
                self.assertEqual(db.execute("PRAGMA journal_mode=DELETE").fetchone()[0], "delete")
                db.execute("BEGIN EXCLUSIVE")
                yield

        with self.subTest(lock="released at 400 ms"):
            listing = None
            try:
                with held_database():
                    listing = subprocess.Popen(
                        command, env=self.env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                        stderr=subprocess.PIPE, text=True, pass_fds=(self.custody.writer,),
                    )
                    try:
                        stdout, stderr = listing.communicate("{}", timeout=.4)
                    except subprocess.TimeoutExpired:
                        pass
                    else:
                        self.fail(f"Archive page returned while SQLite was held: {stderr or stdout}")
                stdout, stderr = listing.communicate(timeout=5)
                self.assertEqual(listing.returncode, 0, stderr)
                page = json.loads(stdout)
                self.assertEqual(page["total"], len(archive_ids))
                self.assertEqual([row["archive_id"] for row in page["sessions"]], archive_ids)
            finally:
                if listing is not None and listing.poll() is None:
                    listing.kill()
                    listing.communicate()

        with self.subTest(lock="held through the deadline"), held_database():
            started = time.monotonic()
            result = self.command(
                command + ["--bounded"], input="{}", env=self.env, capture_output=True, text=True, timeout=7,
            )
            self.assertEqual((result.returncode, result.stdout), (1, ""))
            self.assertEqual(result.stderr.strip(), f"hgs: {error_prefix}: database is locked")
            elapsed = time.monotonic() - started
            self.assertGreaterEqual(elapsed, 1.8)
            self.assertLess(elapsed, 3.0)

    @unittest.skipUnless(os.name=='posix','Private native worker exclusion uses flock')
    def test_cold_requests_report_unknown_and_a_detached_worker_publishes_ready_coverage(self):
        records=[self.record(i,100+i) for i in range(128)]
        originals={path:path.read_bytes() for path in self.archives.glob('*.json')}
        command=[str(HGS),'archives','--json','--bounded']
        # A contended worker proves the first read cannot fall back to an
        # inline rebuild or manufacture an empty/complete result.
        lock=self.state/'archive-catalog-v2/worker.lock'
        with open(lock,'a+b',opener=lambda path,flags:os.open(path,flags,0o600)) as worker:
            fcntl.flock(worker,fcntl.LOCK_EX)
            result=self.command(command,input='{}',env=self.env,capture_output=True,text=True,timeout=5)
            self.assertNotEqual(result.returncode,0)
            self.assertIn('coverage is incomplete',result.stderr)
            self.assertFalse((self.state/'archive-catalog-v1.sqlite3').exists())
            preview=self.command([str(HGS),'ls','--json','--local'],env=self.env,capture_output=True,text=True,timeout=5)
            self.assertEqual(preview.returncode,0,preview.stderr)
            descriptor=json.loads(preview.stdout)['archive_page']
            self.assertTrue(descriptor['partial']);self.assertTrue(descriptor['total_capped'])
            self.assertFalse(descriptor['catalog_complete'])
            self.assertIn('coverage is incomplete',descriptor['error'])
        fcntl.flock(self.launch,fcntl.LOCK_UN)
        try:
            result=self.command(command,input='{}',env=self.env,capture_output=True,text=True,timeout=5)
            self.assertNotEqual(result.returncode,0,'The cold request must leave bootstrap to its helper')
            deadline=time.monotonic()+15
            while time.monotonic()<deadline:
                result=self.command(command,input='{}',env=self.env,capture_output=True,text=True,timeout=5)
                if result.returncode==0:break
                self.assertIn('coverage is incomplete',result.stderr)
                time.sleep(.02)
            self.assertEqual(result.returncode,0,result.stderr)
            page=json.loads(result.stdout)
            self.assertFalse(page['partial']);self.assertFalse(page['total_capped'])
            self.assertEqual(page['total'],len(records));self.assertEqual(len(page['sessions']),50)
            self.assertEqual(set(originals),set(self.archives.glob('*.json')))
            for path,raw in originals.items():self.assertEqual(path.read_bytes(),raw)
        finally:
            fcntl.flock(self.launch,fcntl.LOCK_EX)

    def test_exited_archive_status_is_ended_without_rewriting_the_restore_source(self):
        value=self.record(0,activity='busy',phase='working',pid=0,process_start='exited-fixture',conversation_state='active')
        value.update(agent='kimi',name='kimi/example/completed')
        path=self.archives/(value['archive_id']+'.json')
        path.write_text(json.dumps(value),encoding='utf-8');before=path.read_bytes()
        self.refresh()
        commands=(['ls','--json','--local'],['archives','--json'],['archives','--json','--bounded'],
                  ['inspect',value['name'],'--archive',value['archive_id']])
        for args in commands:
            with self.subTest(command=args):
                result=self.command([str(HGS),*args],input='{}',capture_output=True,text=True,env=self.env,timeout=30)
                self.assertEqual(result.returncode,0,result.stderr)
                output=json.loads(result.stdout)
                row=output if args[0]=='inspect' else output['sessions'][0]
                self.assertEqual(row['activity'],'ended')
                self.assertEqual(row['phase'],'ended')
                self.assertEqual(row['process_state'],'exited')
                self.assertEqual(row['runtime_state'],'stopped')
                self.assertEqual(row['activity_summary'],'Archived')
                for key in ('archive_id','run_id','conversation_id'):
                    self.assertEqual(row[key],value[key])
                self.assertEqual(row['conversation_state'],'active')
                self.assertEqual(path.read_bytes(),before,'Listing never rewrites the restore source')
        # A name alone selects a current binding, not an archived instance.
        result=self.command([str(HGS),'inspect',value['name']],capture_output=True,text=True,env=self.env,timeout=30)
        self.assertEqual(result.returncode,0,result.stderr)
        self.assertFalse(json.loads(result.stdout)['tracked'])
    def test_thousands_bounded_pages_ties_and_complete_no_duplicates(self):
        for i in range(2043):self.record(i,100+i//30)
        first=self.run_query({'limit':50});self.assertEqual(first['total'],2043);self.assertEqual(len(first['sessions']),50)
        index=self.state/'archive-catalog-v1.sqlite3';before=index.stat().st_mtime_ns
        got=[];page=first
        while True:
            self.assertLessEqual(len(page['sessions']),50);self.assertLess(len(json.dumps(page)),1048576)
            got += [(v['archived_at'],v['archive_id']) for v in page['sessions']]
            if not page['next_cursor']:break
            page=self.run_query({'limit':50,'cursor':page['next_cursor']})
        self.assertEqual(len(got),2043);self.assertEqual(len(set(got)),2043);self.assertEqual(got,sorted(got,reverse=True))
        self.assertEqual(index.stat().st_mtime_ns,before,'Warm queries must not rebuild or rewrite the metadata index')
    def test_exclusive_upper_bound_search_literal_unicode_and_cursor_binding(self):
        self.record(0,100);self.record(1,101);self.record(2,102,title='Русский %_needle')
        page=self.run_query({'from':101,'until':102,'limit':1});self.assertEqual([r['run_id'] for r in page['sessions']],['run-1'])
        matched=self.run_query({'query':'РУССКИЙ %_'});self.assertEqual(matched['total'],1);self.assertEqual(matched['sessions'][0]['title'],'Русский %_needle')
        first=self.run_query({'limit':1})
        for change in ({'from':1},{'until':103},{'query':'other'}):self.run_query(dict(limit=1,cursor=first['next_cursor'],**change),True)
        for invalid in ({'from':3,'until':3},{'from':-1},{'until':253402300801},{'limit':51},{'limit':True},{'cursor':'bogus'},{'query':'a\nb'},{'offset':10000}):self.run_query(invalid,True)
    def test_long_unicode_query_keeps_cursor_bounded(self):
        needle='🧭'*256
        self.record(0,title=needle);self.record(1,title=needle)
        page=self.run_query({'query':needle,'limit':1});self.assertTrue(page['next_cursor']);self.assertLessEqual(len(page['next_cursor']),1024)
        self.assertEqual(len(self.run_query({'query':needle,'limit':1,'cursor':page['next_cursor']})['sessions']),1)
    def test_keyset_survives_insert_delete_and_rename(self):
        for i in range(8):self.record(i,100+i)
        first=self.run_query({'limit':3});seen={r['archive_id'] for r in first['sessions']}
        self.record(9,1000)
        (self.archives/(str(uuid.UUID(int=4))+'.json')).unlink()
        self.record(2,102,title='new title')
        rest=self.run_query({'limit':50,'cursor':first['next_cursor']})
        self.assertFalse(seen & {r['archive_id'] for r in rest['sessions']});self.assertNotIn('run-9',[r['run_id'] for r in rest['sessions']])
        self.assertEqual([r['run_id'] for r in rest['sessions']],['run-4','run-2','run-1','run-0'])
        self.assertEqual(self.run_query({'query':'new title'})['total'],1)
        self.assertEqual(self.run_query()['total'],8)
    def test_restore_is_offered_only_for_a_saved_conversation(self):
        # zerus-wyrqg: a Claude or Codex session that exited before its first
        # message reported a conversation ID but wrote no transcript. Its
        # archive does not offer Restore and says why; a saved one does.
        launch=self.root/'project';launch.mkdir()
        transcripts=self.root/'transcripts';transcripts.mkdir()
        (transcripts/'empty.jsonl').write_text('');(transcripts/'saved.jsonl').write_text('{}\n')
        cases={}
        for index,(agent,kind) in enumerate((a,k) for a in ('claude','codex') for k in ('missing','empty','saved')):
            ident=str(uuid.uuid4())
            value=dict(version=1,name=f'{agent}/example/{kind}',agent=agent,run_id=f'run-{index}',conversation_id=f'conversation-{index}',
                       state='archived',archive_id=ident,archived_at=100+index,created=1,cwd=str(launch),launch_dir=str(launch),
                       base=[agent],transcript=str(transcripts/f'{kind}.jsonl'))
            (self.archives/(ident+'.json')).write_text(json.dumps(value),encoding='utf-8')
            cases[ident]=(agent,kind)
        rows={row['archive_id']:row for row in self.run_query({'limit':50})['sessions']}
        for ident,(agent,kind) in cases.items():
            with self.subTest(agent=agent,kind=kind):
                row=rows[ident]
                if kind=='saved':
                    self.assertIn('restore',row['allowed_actions'])
                else:
                    self.assertNotIn('restore',row['allowed_actions'])
                    self.assertIn('ended before its first message',row['action_reasons']['restore'])
    def test_cursor_rejects_other_catalog_and_database_rebuild(self):
        self.record(0);self.record(1);first=self.run_query({'limit':1})
        (self.state/'archive-catalog-v1.sqlite3').unlink()
        self.run_query({'cursor':first['next_cursor']},True)
    def test_live_poll_excludes_archives_without_opening_their_journals(self):
        for i in range(150):self.record(i,100+i)
        first=self.run_query({'limit':1});self.assertEqual(first['total'],150)
        result=self.command([str(HGS),'ls','--json','--local','--no-archives'],env=self.env,capture_output=True,text=True,timeout=20)
        self.assertEqual(result.returncode,0,result.stderr);snapshot=json.loads(result.stdout)
        self.assertTrue(snapshot['archive_paging']);self.assertEqual(snapshot['sessions'],[])
        self.assertNotIn('archive_page',snapshot)
    def test_default_listing_work_is_bounded_by_the_recent_preview(self):
        transcript=self.root/'saved.jsonl';transcript.write_text('{}\n')
        measurements=[];snapshots=[]
        for count in (50,20000):
            for index in range(0 if count==50 else 50,count):
                self.record(index,100+index,base=['codex'],launch_dir=str(self.root),transcript=str(transcript))
            # Existing files are indexed once; ordinary polls reuse that index.
            self.run_query({'limit':1})
            argv=[str(HGS),'ls','--json','--local']
            trace=self.root/'listing.trace'
            if shutil.which('strace'):
                self.warm_listing()
                argv=['strace','-f','-qq','-e','trace=%file','-o',str(trace),*argv]
            result=self.command(argv,env=self.env,capture_output=True,text=True,timeout=120)
            self.assertEqual(result.returncode,0,result.stderr)
            snapshot=json.loads(result.stdout)
            rows=[row for row in snapshot['sessions'] if row.get('state')=='archived']
            self.assertEqual(len(rows),50,'Default ls must not summarize the whole archive')
            self.assertEqual([row['run_id'] for row in rows],[f'run-{i}' for i in range(count-1,count-51,-1)])
            snapshots.append(snapshot)
            self.assertIn('restore',rows[0]['allowed_actions'])
            if trace.exists():
                lines=trace.read_text().splitlines()
                files=sum('/archives/' in line for line in lines)
                transcripts=sum(str(transcript) in line for line in lines)
                self.assertLessEqual(files,100,'Only returned archives may be read')
                self.assertLessEqual(transcripts,150,'Action lookup must stay within the preview')
                measurements.append((len(lines),files,transcripts))
        if measurements:
            self.assertLessEqual(measurements[1][0],measurements[0][0]+100,'A larger archive must not add per-record I/O to ls')
        for count,snapshot in zip((50,20000),snapshots):
            descriptor=snapshot['archive_page']
            self.assertEqual(descriptor['total'],50)
            self.assertEqual(descriptor['total_capped'],count>50)
            self.assertEqual(bool(descriptor['next_cursor']),count>50)
            self.assertEqual(descriptor['command'],['archives','--json','--bounded'])
            self.assertNotIn('sessions',descriptor)
    def test_default_preview_cursor_continues_without_duplicates_after_an_insert(self):
        for index in range(137):self.record(index,100+index//5)
        self.refresh()
        result=self.command([str(HGS),'ls','--json','--local'],env=self.env,capture_output=True,text=True,timeout=30)
        self.assertEqual(result.returncode,0,result.stderr);snapshot=json.loads(result.stdout)
        rows=snapshot['sessions'];self.assertEqual(len(rows),50)
        descriptor=snapshot['archive_page'];self.assertTrue(descriptor['total_capped'])
        self.record(200,1000)
        query={key:descriptor[key] for key in ('from','until','query')}
        cursor=descriptor['next_cursor']
        while cursor:
            page=self.run_query(dict(query,cursor=cursor),bounded=True)
            rows.extend(page['sessions']);cursor=page['next_cursor']
        identities=[row['archive_id'] for row in rows]
        self.assertEqual(len(identities),137);self.assertEqual(len(set(identities)),137)
        self.assertNotIn('run-200',[row['run_id'] for row in rows])
        self.assertEqual([(r['archived_at'],r['archive_id']) for r in rows],sorted(((r['archived_at'],r['archive_id']) for r in rows),reverse=True))
    @unittest.skipUnless(os.name=='posix','The private process birth fixture uses ps')
    def test_preview_archive_wins_over_its_retained_binding_without_hiding_other_runs(self):
        child=subprocess.Popen([sys.executable,'-c','import time; time.sleep(120)'],env=self.env)
        try:
            self.env.update(LC_ALL='C',TZ='UTC')
            start=subprocess.check_output(['ps','-p',str(child.pid),'-o','lstart='],env=self.env,text=True).strip()
            self.assertTrue(start)
            archived=self.record(0,1000,pid=child.pid,process_start=start)
            archive_path=self.archives/(archived['archive_id']+'.json');archive_path.unlink()
            binding={key:value for key,value in archived.items() if key not in ('archive_id','archived_at','state')}
            path=self.state/(hashlib.sha256(binding['name'].encode()).hexdigest()+'.json')
            original=json.dumps(binding).encode();path.write_bytes(original)
            archive_path.write_text(json.dumps(archived))
            def listing(*extra):
                self.refresh()
                result=self.command([str(HGS),'ls','--json','--local',*extra],env=self.env,capture_output=True,text=True,timeout=30)
                self.assertEqual(result.returncode,0,result.stderr);return json.loads(result.stdout)
            # The original process birth keeps the binding present across the
            # archive-write/remove-binding crash cut; no real agent is used.
            active=listing('--no-archives')['sessions']
            self.assertEqual(len(active),1);self.assertEqual(active[0]['run_id'],binding['run_id'])
            self.assertIsNone(child.poll());self.assertEqual(path.read_bytes(),original)
            rows=listing()['sessions']
            self.assertEqual(len(rows),1,'The archive and its retained binding must not list twice')
            self.assertEqual(rows[0]['archive_id'],archived['archive_id'])
            self.assertEqual(rows[0]['state'],'archived')
            self.assertEqual(path.read_bytes(),original,'Projection never removes the retained binding')
            for key in ('run_id','conversation_id'):
                changed=dict(binding);changed[key]='another-'+key;path.write_text(json.dumps(changed))
                rows=listing()['sessions']
                self.assertEqual(len(rows),2,'A different run or conversation remains a current binding')
                self.assertEqual(sum(row.get('state')=='archived' for row in rows),1)
            path.write_bytes(original)
            for index in range(1,51):self.record(index,2000+index)
            page=listing()
            self.assertEqual(len(page['sessions']),51,'Archives outside the preview never hide a binding')
            self.assertEqual(sum(row.get('state')=='archived' for row in page['sessions']),50)
            self.assertTrue(page['archive_page']['next_cursor'])
            self.assertEqual(len(listing('--no-archives')['sessions']),1)
        finally:
            if child.poll() is None:child.terminate()
            child.wait(timeout=5)
    def test_preview_preserves_the_original_journal_read_mark_and_row_fields(self):
        owner='session:00000000-0000-4000-8000-000000000050'
        record=self.record(0,journal_name=owner)
        mark=dict(reply_id='read-reply',attention_signature=None,at=123)
        (self.state/'read-marks.json').write_text(json.dumps(dict(version=1,sessions={owner:{record['conversation_id']:mark}})))
        self.refresh()
        result=self.command([str(HGS),'ls','--json','--local'],env=self.env,capture_output=True,text=True,timeout=30)
        self.assertEqual(result.returncode,0,result.stderr);row=json.loads(result.stdout)['sessions'][0]
        self.assertEqual(row['read'],mark)
        self.assertEqual(row['optional_questions'],{'count':0})
        self.assertIsNone(row['attention_signature'])
        explicit=self.run_query()['sessions'][0]
        self.assertNotIn('read',explicit,'Explicit pages retain their existing row projection')
        for key in ('archive_id','archived_at','run_id','conversation_id','state','resumable','allowed_actions','action_reasons','notification_preferences'):
            self.assertEqual(row[key],explicit[key],key)

    def test_selected_archive_keeps_complete_model_choices_and_source(self):
        home=self.root/'codex-home';home.mkdir()
        choices=[dict(id='fixture-a',label='Fixture A',effort_options=['low','high'])]
        cache=dict(models=[dict(
            slug='fixture-a',display_name='Fixture A',
            supported_reasoning_levels=[dict(effort='low'),dict(effort='high')])])
        (home/'models_cache.json').write_text(json.dumps(cache))
        record=self.record(0,agent_home=str(home),model='fixture-a',effort='high')
        path=self.archives/(record['archive_id']+'.json');original=path.read_bytes()
        self.refresh()
        result=self.command([str(HGS),'inspect',record['name'],'--archive',record['archive_id'],
                               '--skip-processes'],env=self.env,capture_output=True,text=True,timeout=10)
        self.assertEqual(result.returncode,0,result.stderr);selected=json.loads(result.stdout)
        self.assertEqual(selected.get('model_options'),choices)
        self.assertEqual(selected['effort_options'],['low','high'])
        self.assertEqual((selected['model'],selected['effort']),('fixture-a','high'))
        self.assertEqual(path.read_bytes(),original)

    def test_archived_preferences_follow_the_original_journal_and_current_store(self):
        owner='session:00000000-0000-4000-8000-000000000050'
        row=self.record(0,journal_name=owner)
        preference=dict(conversation_id=row['conversation_id'],muted=True,revision=3,
                        suppressed=dict(reply_id=None,attention_signature=None,optional_question_ids=[],main_attention=None,child_attention={}))
        store=self.state/'notifications.json'
        store.write_text(json.dumps(dict(version=1,sessions={owner:{row['conversation_id']:preference}})))
        for bounded in (False,True):
            result=self.run_query(bounded=bounded)['sessions'][0]
            self.assertEqual(result.get('notification_preferences'),preference)
            self.assertEqual(result['conversation_id'],row['conversation_id'])
        # A warm metadata index must not retain an earlier preference revision.
        preference.update(muted=False,revision=4)
        store.write_text(json.dumps(dict(version=1,sessions={owner:{row['conversation_id']:preference}})))
        self.assertEqual(self.run_query()['sessions'][0].get('notification_preferences'),preference)
        store.write_text('{broken')
        result=self.run_query()['sessions'][0]
        self.assertIn('notification_preferences',result)
        self.assertIsNone(result['notification_preferences'],'Unreadable preferences remain unknown')
    def test_a_valid_large_preference_fits_an_archive_page_and_the_response_bound(self):
        row=self.record(0)
        children={f'child-{i}':dict(phase='input',request_id='q'*1200,started_at=None) for i in range(220)}
        preference=dict(conversation_id=row['conversation_id'],muted=True,revision=1,
                        suppressed=dict(reply_id=None,attention_signature=None,optional_question_ids=[],main_attention=None,child_attention=children))
        self.assertGreater(len(json.dumps(preference)),250000)
        (self.state/'notifications.json').write_text(json.dumps(dict(version=1,sessions={row['name']:{row['conversation_id']:preference}})))
        page=self.run_query(bounded=True)
        self.assertEqual(page['sessions'][0].get('notification_preferences'),preference)
        self.assertLess(len(json.dumps(page)),1048576)
    def test_non_regular_archive_entries_never_block_catalog(self):
        self.record(0)
        if hasattr(os,'mkfifo'):os.mkfifo(self.archives/(str(uuid.UUID(int=2))+'.json'))
        self.assertEqual(self.run_query()['total'],1)
    def test_exact_lookup_needs_no_catalog_or_transcript_and_rejects_wrong_identity(self):
        row=self.record(0)
        def lookup(value):
            return self.command([str(HGS),'archives','lookup','--json'],input=json.dumps(value),capture_output=True,text=True,env=self.env,timeout=5)
        value={key:row[key] for key in ('name','archive_id')}
        result=lookup(value);self.assertEqual(result.returncode,0,result.stderr)
        self.assertEqual(json.loads(result.stdout),dict(version=1,**value,run_id=row['run_id'],conversation_id=row['conversation_id']))
        self.assertFalse((self.state/'archive-catalog-v1.sqlite3').exists())
        for bad in ({**value,'name':'codex/example/other'},{**value,'archive_id':str(uuid.UUID(int=99))},{**value,'extra':True},{'name':value['name']},{**value,'name':'@peer'}):
            self.assertNotEqual(lookup(bad).returncode,0,bad)
        (self.archives/(row['archive_id']+'.json')).unlink()
        if hasattr(os,'mkfifo'):
            os.mkfifo(self.archives/(row['archive_id']+'.json'))
            self.assertNotEqual(lookup(value).returncode,0)
    def preferences(self,args):
        r=subprocess.run([str(HGS),*args],input='{}',capture_output=True,text=True,env=self.env,timeout=30)
        self.assertEqual(r.returncode,0,r.stderr)
        rows=[row for row in json.loads(r.stdout)['sessions'] if row.get('state')=='archived']
        for row in rows:self.assertIn('notification_preferences',row)
        return {row['archive_id']:row['notification_preferences'] for row in rows}
    def test_archived_rows_carry_notification_preferences_exactly_as_ls(self):
        # The relay's preference ledger refuses a known conversation whose row lacks them.
        muted,plain=self.record(0,100),self.record(1,101)
        stored=dict(conversation_id=muted['conversation_id'],muted=True,revision=4,suppressed=dict(reply_id=None,
            attention_signature=None,optional_question_ids=[],main_attention=None,child_attention={}))
        store=self.state/'notifications.json'
        store.write_text(json.dumps(dict(version=1,sessions={muted['name']:{muted['conversation_id']:stored}})),encoding='utf-8')
        listed=self.preferences(['ls','--json','--local'])
        self.assertEqual(listed[muted['archive_id']],stored)
        self.assertEqual(listed[plain['archive_id']],dict(stored,conversation_id=plain['conversation_id'],muted=False,revision=0))
        self.assertEqual(self.preferences(['archives','--json']),listed)
        # Unknown preferences are null, never a fabricated unmuted default.
        store.write_text('{',encoding='utf-8')
        self.assertEqual(self.preferences(['ls','--json','--local']),dict.fromkeys(listed))
        self.assertEqual(self.preferences(['archives','--json']),dict.fromkeys(listed))
    @unittest.skipUnless(os.name=='nt','the Windows mobile archive scope exists only on Windows')
    def test_windows_mobile_archive_rows_carry_notification_preferences(self):
        row=self.record(0,100)
        stored=dict(conversation_id=row['conversation_id'],muted=True,revision=1,suppressed=dict(reply_id=None,
            attention_signature=None,optional_question_ids=[],main_attention=None,child_attention={}))
        (self.state/'notifications.json').write_text(json.dumps(dict(version=1,sessions={row['name']:{row['conversation_id']:stored}})),encoding='utf-8')
        self.assertEqual(self.preferences(['archives','--json','--windows-mobile']),{row['archive_id']:stored})
        self.assertEqual(self.preferences(['archives','--json']),{row['archive_id']:stored})
    def test_bidirectional_keysets_reach_all_rows_with_only_current_window_anchors(self):
        for i in range(257):self.record(i,100+i//4)
        expected=sorted([(100+i//4,str(uuid.UUID(int=i+1))) for i in range(257)],reverse=True)
        page=self.run_query();position=0
        while True:
            self.assertEqual(page['position'],position)
            self.assertEqual([(r['archived_at'],r['archive_id']) for r in page['sessions']],expected[position:position+50])
            self.assertLessEqual(len(page['sessions']),50)
            self.assertEqual(bool(page['previous_cursor']),position>0)
            if not page['next_cursor']:break
            page=self.run_query({'cursor':page['next_cursor']});position+=50
        self.assertEqual(position,250)
        while page['previous_cursor']:
            page=self.run_query({'cursor':page['previous_cursor']});position=max(0,position-50)
            self.assertEqual(page['position'],position)
            self.assertEqual([(r['archived_at'],r['archive_id']) for r in page['sessions']],expected[position:position+50])
        self.assertEqual(position,0)
        next_page=self.run_query({'cursor':page['next_cursor']})
        for change in ({'query':'changed'},{'from':1},{'until':200}):self.run_query(dict(cursor=next_page['previous_cursor'],**change),True)

    # zerus-080n8: bounded pages answer only requests that opt in with --bounded.
    EXACT_KEYS={'version','sessions','next_cursor','previous_cursor','position','total','from','until','query'}
    def test_bounded_pages_are_opt_in_and_the_exact_page_keeps_its_payload(self):
        for i in range(60):self.record(i,100+i)
        exact=self.run_query({'limit':50})
        self.assertEqual(set(exact),self.EXACT_KEYS)
        bounded=self.run_query({'limit':50},bounded=True)
        self.assertEqual(set(bounded),self.EXACT_KEYS|{'total_capped','position_capped','partial','searched'})
        self.assertEqual((bounded['total'],bounded['total_capped'],bounded['partial'],bounded['position'],bounded['position_capped']),(60,False,False,0,False))
        self.assertEqual([r['archive_id'] for r in bounded['sessions']],[r['archive_id'] for r in exact['sessions']])
        self.assertEqual(bounded['searched'],51)
        rest=self.run_query({'limit':50,'cursor':bounded['next_cursor']},bounded=True)
        self.assertEqual((len(rest['sessions']),rest['position'],rest['next_cursor'],rest['partial']),(10,50,'',False))
        # The exact reader also continues a bounded page's cursor: it is the same (at, id) keyset.
        self.assertEqual(len(self.run_query({'limit':50,'cursor':bounded['next_cursor']})['sessions']),10)
        for args in (['archives','lookup','--json','--bounded'],['archives','--bounded','--json'],['archives','--json','--bounded','--bounded']):
            r=self.command([str(HGS),*args],input='{}',capture_output=True,text=True,env=self.env,timeout=30)
            self.assertNotEqual(r.returncode,0,args)
        helped=self.command([str(HGS),'--help'],capture_output=True,text=True,env=self.env,timeout=30)
        self.assertIn('archive-bounded-pages-v1',[line.strip() for line in helped.stdout.splitlines()])
    def test_a_peer_gets_bounded_pages_only_when_its_cli_lists_the_marker(self):
        dry=self.command([str(HGS),'--dry-run','@peer','archives','--json','--bounded'],capture_output=True,text=True,env=dict(self.env,HGS_PEERS='peer'),timeout=30)
        self.assertEqual(dry.returncode,0,dry.stderr)
        words=shlex.split(dry.stdout.strip().splitlines()[-1]);script=words[-1].replace(' --dry-run','')
        self.assertEqual(words[words.index('peer')+1:words.index('peer')+3],['sh','-c'])
        for marker,expected in ((True,['archives','--json','--bounded']),(False,['archives','--json'])):
            home=self.root/('peer-new' if marker else 'peer-old');bin_dir=home/'.local'/'bin';bin_dir.mkdir(parents=True)
            stub=bin_dir/'hgs';stub.write_text('#!/bin/sh\nif [ "$1" = --help ]; then echo usage; %s exit 0; fi\nprintf "%%s\\n" "$@" > "$HOME/called"\n' % ('echo "       archive-bounded-pages-v1";' if marker else ''),encoding='utf-8');stub.chmod(0o700)
            ran=self.command(['sh','-c',script],env={'HOME':str(home),'PATH':'/usr/bin:/bin'},capture_output=True,text=True,timeout=30)
            self.assertEqual(ran.returncode,0,ran.stderr)
            self.assertEqual((home/'called').read_text(encoding='utf-8').split(),expected)

    def test_bounded_pages_cut_by_bytes_reach_every_row_in_both_directions(self):
        # zerus-m0boz: about 9.5 kB of metadata per row, so 250 kB holds 26 of a 50-row page.
        for i in range(80):
            value=self.record(i,100+i,title='\U0001f9ed'*1024);value['cwd']='/synthetic/'+'p'*3000
            path=self.archives/(value['archive_id']+'.json');path.write_text(json.dumps(value),encoding='utf-8')
        expected=[str(uuid.UUID(int=i+1)) for i in reversed(range(80))]
        page=self.run_query({'limit':50},bounded=True);older=[];sizes=[]
        while True:
            older+=[r['archive_id'] for r in page['sessions']];sizes.append(len(page['sessions']))
            if not page['next_cursor']:break
            page=self.run_query({'limit':50,'cursor':page['next_cursor']},bounded=True)
        self.assertEqual(older,expected);self.assertTrue(all(n<50 for n in sizes) and len(sizes)>2,sizes)
        newer=[];pages=[]
        while page['previous_cursor']:
            page=self.run_query({'limit':50,'cursor':page['previous_cursor']},bounded=True)
            ids=[r['archive_id'] for r in page['sessions']];pages.append(ids);newer+=ids
            # Each page's position is the count of rows newer than its first one.
            self.assertEqual(page['position'],expected.index(ids[0]))
        self.assertEqual(sorted(newer),sorted(expected[:80-sizes[-1]]))
        self.assertEqual(len(newer),len(set(newer)))
        for ids in pages:self.assertEqual(ids,sorted(ids,key=expected.index))

if __name__=='__main__':unittest.main()
