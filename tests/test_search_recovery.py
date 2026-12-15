"""Search preparation continues after a private foreground request has exited."""
from contextlib import closing
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import time
import unittest
import uuid

HGS = Path(os.environ.get('HGS_TEST_BIN', Path(__file__).resolve().parents[1] / 'target/debug/hgs')).resolve()

class SearchRecovery(unittest.TestCase):
    def test_indexed_reply_reuses_prepared_large_metadata_with_its_index_open(self):
        with tempfile.TemporaryDirectory(prefix='hgs-search-large-') as temporary:
            root=Path(temporary);state=root/'sessions';state.mkdir(mode=0o700)
            env={key:value for key,value in os.environ.items() if not key.startswith('HGS_')}
            env.update(HOME=str(root),HGS_STATE_DIR=str(state),HGS_CONFIG_DIR=str(root/'config'))
            name='codex/example/large'
            conversation=str(uuid.uuid4())
            transcript=root/(conversation+'.jsonl')
            transcript.write_text(json.dumps(dict(type='event_msg',timestamp=1,payload=dict(type='agent_message',id='public',message='public needle',phase='final')))+'\n')
            record=dict(version=1,agent='codex',name=name,run_id='run',conversation_id=conversation,transcript=str(transcript),updated=1,shell_jobs=dict(job=dict(output='x'*(9 << 20))))
            path=state/(hashlib.sha256(name.encode()).hexdigest()+'.json')
            path.write_text(json.dumps(record))
            def query(indexed):
                args=[str(HGS),'search','--query','needle','--limit','20']+(['--indexed'] if indexed else [])
                result=subprocess.run(args,env=env,text=True,capture_output=True,timeout=10)
                self.assertEqual(result.returncode,0,result.stderr)
                return json.loads(result.stdout)
            # The 9 MiB record exceeds foreground discovery's 4 MiB budget.
            # Complete preparation before testing cache reuse. The independent
            # cold-start cases below exercise the asynchronous handoff.
            prepared=subprocess.run([str(HGS),'__state','content-search-worker'],env=env,
                                    text=True,capture_output=True,timeout=20)
            self.assertEqual(prepared.returncode,0,prepared.stderr)
            worker=json.loads((state/'content-search-v1/worker.json').read_text())
            self.assertEqual(worker['state'],'complete',worker)
            plain=query(False)
            self.assertEqual(len(plain['results']),1,plain)
            self.assertEqual(plain['discovery']['metadata_io'],0)
            indexed=query(True)
            self.assertEqual(len({hit['message_id'] for hit in indexed['results']+indexed['fallback']['results']}),1,json.dumps(indexed))
            self.assertTrue(indexed['fallback']['discovery']['complete'])
            self.assertEqual(indexed['fallback']['discovery']['metadata_io'],0)

    def test_one_request_survives_a_temporary_index_writer(self):
        with tempfile.TemporaryDirectory(prefix='hgs-search-busy-') as temporary:
            root=Path(temporary);state=root/'sessions';state.mkdir(mode=0o700)
            env={key:value for key,value in os.environ.items() if not key.startswith('HGS_')}
            env.update(HOME=str(root),HGS_STATE_DIR=str(state),HGS_CONFIG_DIR=str(root/'config'))
            name='codex/example/busy';conversation=str(uuid.uuid4());transcript=root/(conversation+'.jsonl')
            transcript.write_text(json.dumps(dict(type='event_msg',timestamp=1,payload=dict(type='agent_message',id='public',message='public needle',phase='final')))+'\n')
            record=dict(version=1,agent='codex',name=name,run_id='run',conversation_id=conversation,transcript=str(transcript),updated=1,shell_jobs=dict(job=dict(output='x'*(9<<20))))
            (state/(hashlib.sha256(name.encode()).hexdigest()+'.json')).write_text(json.dumps(record))
            seeded=subprocess.run([str(HGS),'search','--index-discover'],env=env,text=True,capture_output=True,timeout=10)
            self.assertEqual(seeded.returncode,0,seeded.stderr)
            path=state/'content-search-v1/index.sqlite3'
            with closing(sqlite3.connect(path,timeout=.1)) as db:
                db.execute('BEGIN IMMEDIATE')
                process=subprocess.Popen([str(HGS),'search','--query','needle','--limit','20','--indexed'],env=env,text=True,stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,stderr=subprocess.PIPE)
                try:
                    until=time.monotonic()+3
                    while not (state/'content-search-v1/worker.json').exists() and time.monotonic()<until:
                        time.sleep(.01)
                    self.assertTrue((state/'content-search-v1/worker.json').exists(),'worker was not launched')
                    time.sleep(.2) # Longer than SQLite's 50-ms contention wait.
                finally:
                    db.rollback()
                stdout,stderr=process.communicate(timeout=10)
                self.assertEqual(process.returncode,0,stderr)
            until=time.monotonic()+3;last=None
            while time.monotonic()<until:
                # Only the read-only observer retries while the worker commits.
                try:
                    with closing(sqlite3.connect('file:'+str(path)+'?mode=ro',uri=True,timeout=.1)) as db:
                        last=db.execute('SELECT paths,pending FROM catalog_totals WHERE id=1').fetchone()
                        if last==(1,0) and db.execute('SELECT messages FROM totals WHERE id=1').fetchone()[0]==1:
                            return
                except sqlite3.OperationalError as error:
                    if getattr(error, 'sqlite_errorcode', 0) & 0xff not in (sqlite3.SQLITE_BUSY, sqlite3.SQLITE_LOCKED):
                        raise
                time.sleep(.05)
            self.fail(f'temporary contention abandoned the only requested campaign: {last}; {stdout}')

    def test_one_search_finishes_its_pending_catalog_without_more_search_requests(self):
        with tempfile.TemporaryDirectory(prefix='hgs-search-recovery-') as temporary:
            root = Path(temporary)
            state = root / 'state'
            state.mkdir(mode=0o700)
            for folder in ('config', 'tmp', 'tmux'):
                (root / folder).mkdir(mode=0o700)
            env = {key:value for key,value in os.environ.items() if not key.startswith('HGS_') and key not in ('TMUX','TMUX_PANE')}
            env.update(HOME=str(root), HGS_STATE_DIR=str(state), HGS_CONFIG_DIR=str(root/'config'), TMPDIR=str(root/'tmp'), TMUX_TMPDIR=str(root/'tmux'))
            (state/'sessions').mkdir()
            for n in range(800):
                conversation=str(uuid.UUID(int=n+1))
                transcript=root/(conversation+'.jsonl')
                transcript.write_text(json.dumps(dict(type='event_msg',timestamp=1,payload=dict(type='agent_message',id='public',message='public needle',phase='final')))+'\n')
                name=f'codex/example/search-{n:04}'
                record=dict(version=1,agent='codex',name=name,run_id=f'run-{n}',conversation_id=conversation,transcript=str(transcript),updated=n)
                if n >= 672:
                    record.update(layout='id',session_id=conversation)
                    path=state/'sessions'/(conversation+'.json')
                else:
                    path=state/(hashlib.sha256(name.encode()).hexdigest()+'.json')
                path.write_text(json.dumps(record))
            result=subprocess.run([str(HGS),'search','--query','needle','--limit','20','--indexed'],env=env,text=True,capture_output=True,timeout=10)
            self.assertEqual(result.returncode,0,result.stderr)
            # Read the private SQLite file directly. These observations neither
            # request another slice nor start a second helper.
            until=time.monotonic()+75
            last=None
            while time.monotonic()<until:
                try:
                    with closing(sqlite3.connect('file:'+str(state/'content-search-v1/index.sqlite3')+'?mode=ro',uri=True,timeout=.1)) as db:
                        last=db.execute('SELECT paths,pending FROM catalog_totals WHERE id=1').fetchone()
                        known=db.execute('SELECT COUNT(*) FROM catalog_queue WHERE identity IS NULL').fetchone()[0]
                        messages=db.execute('SELECT messages FROM totals WHERE id=1').fetchone()[0]
                        if last==(800,0) and known==0 and messages==800:
                            return
                except sqlite3.Error:
                    pass
                time.sleep(.1)
            self.fail(f'one foreground request abandoned its pending catalog: {last}')

if __name__=='__main__':
    unittest.main()
