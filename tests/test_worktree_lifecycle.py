"""Managed cleanup and archive restoration against private Git/tmux/fake agents."""
from contextlib import closing
import json
import os
from pathlib import Path
import select
import shutil
import sqlite3
import subprocess
import sys
import time
import unittest
import uuid

import test_pause

test_pause.HGS=Path(os.environ.get('HGS_TEST_BIN',Path(__file__).resolve().parents[1]/'target/debug/hgs')).resolve()


@unittest.skipUnless(test_pause.TMUX and shutil.which('git'), 'private tmux and Git required')
class WorktreeLifecycle(test_pause.Harness):
    def setUp(self):
        super().setUp();self.repo=self.project
        self.git('init','-q','-b','main',str(self.repo))
        (self.repo/'tracked').write_text('original')
        self.git('-C',str(self.repo),'add','tracked');self.commit(self.repo,'initial')
        self.project=self.root/'managed tree'
        self.hgs('worktrees','create','--path',str(self.repo),'--destination',str(self.project),'--branch','session-work','--json')
        (self.root/'cfg/projects.local').write_text('p='+str(self.project)+'\n')

    def git(self,*args):
        return subprocess.check_output(['git',*args],env=self.env,stderr=subprocess.PIPE,text=True).strip()

    def commit(self,folder,message):
        self.git('-C',str(folder),'-c','user.name=Fixture','-c','user.email=fixture@example.test','commit','-qm',message)

    def archives(self):
        return [json.loads(p.read_text()) for p in (self.root/'state/archives').glob('*.json')]

    def program_capture(self, name):
        record=self.binding(name);owner=record['worktree_owner']
        machine=json.loads(self.hgs('dirs','--creation',str(self.project)))['computer_id']
        return {'target':{'computer':'','name':name,'run_id':record['run_id'],'conversation_id':record['conversation_id']},
                'machine':machine,'root':owner['path'],'common_dir':owner['common_dir'],'owner_id':owner['id']}

    def program_manifest(self, capture, cwd=None):
        return subprocess.run([str(test_pause.HGS),'worktrees','programs','--json'],input=json.dumps({'capture':capture}),
                              env=self.env,text=True,capture_output=True,timeout=10,cwd=cwd)

    def test_program_manifest_is_read_only_and_finds_native_cwd_and_open_files(self):
        name=self.start('claude');capture=self.program_capture(name)
        # exec completion establishes the actual cwd/FDs; no readiness sleep.
        cwd=subprocess.Popen(['/bin/sleep','300'],cwd=self.project,env=self.env,stdin=subprocess.DEVNULL)
        held=open(self.project/'tracked','rb')
        opened=subprocess.Popen(['/bin/sleep','300'],cwd=self.root,env=self.env,stdin=held)
        held.close()
        self.addCleanup(lambda:self.settle_program(cwd));self.addCleanup(lambda:self.settle_program(opened))
        before=sorted(p.relative_to(self.project).as_posix() for p in self.project.rglob('*'))
        result=self.program_manifest(capture);self.assertEqual(result.returncode,0,result.stderr)
        value=json.loads(result.stdout);self.assertEqual(value['abi'],'worktree-programs-v1')
        self.assertEqual(value['capture'],capture);self.assertEqual(value['expires']-value['issued'],300)
        pids=[p['pid'] for p in value['programs']];self.assertEqual(pids,sorted(set(pids)))
        self.assertIn(cwd.pid,pids);self.assertIn(opened.pid,pids)
        self.assertIsNone(cwd.poll());self.assertIsNone(opened.poll())
        self.assertEqual(before,sorted(p.relative_to(self.project).as_posix() for p in self.project.rglob('*')))
        self.assertEqual(self.archives(),[]);self.assertTrue(self.binding(name))

    @staticmethod
    def settle_program(process):
        if process.poll() is None:process.kill()
        process.wait(timeout=5)

    def test_program_manifest_refuses_changed_original_and_replaced_ownership(self):
        name=self.start('claude');capture=self.program_capture(name)
        changed=dict(capture);changed['owner_id']='22222222-2222-4222-8222-222222222222'
        self.assertNotEqual(self.program_manifest(changed).returncode,0)
        changed=dict(capture,target=dict(capture['target'],run_id='33333333-3333-4333-8333-333333333333'))
        self.assertNotEqual(self.program_manifest(changed).returncode,0)
        marker=Path(self.git('-C',str(self.project),'rev-parse','--absolute-git-dir'))/'zerus-owner.json'
        marker.write_text('{replaced')
        self.assertNotEqual(self.program_manifest(capture).returncode,0)
        self.assertEqual(marker.read_text(),'{replaced');self.assertTrue(self.project.exists());self.assertEqual(self.archives(),[])

    def test_program_manifest_never_publishes_an_offer_from_inside_its_own_target(self):
        name=self.start('claude');capture=self.program_capture(name)
        result=self.program_manifest(capture,cwd=self.project)
        self.assertNotEqual(result.returncode,0);self.assertIn('needed to settle',result.stderr)
        self.assertTrue(self.project.exists());self.assertEqual(self.archives(),[]);self.assertTrue(self.binding(name))

    def test_program_holder_keeps_the_original_checkout_without_mutating_it_and_closes(self):
        name=self.start('claude');capture=self.program_capture(name);pipeline=str(uuid.uuid4())
        before=sorted(p.relative_to(self.project).as_posix() for p in self.project.rglob('*'))
        child=subprocess.Popen([str(test_pause.HGS),'worktrees','program-holder','--json'],
                               env=self.env,stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.PIPE)
        try:
            child.stdin.write((json.dumps({'op':'open','pipeline':pipeline,'discovery':{'capture':capture}})+'\n').encode())
            child.stdin.flush()
            # Read bounded native frames without relying on the live holder's EOF.
            def read_frame():
                deadline=time.monotonic()+10;frame=bytearray();cap=128*1024+4096
                while not frame.endswith(b'\n') and len(frame)<=cap:
                    remaining=deadline-time.monotonic()
                    self.assertGreater(remaining,0,'the original holder did not publish its frame')
                    self.assertTrue(select.select([child.stdout],[],[],remaining)[0],'holder readiness expired')
                    chunk=os.read(child.stdout.fileno(),1)
                    if not chunk:
                        _,error=child.communicate(timeout=5)
                        self.fail('holder exited before its frame: '+error.decode(errors='replace'))
                    frame.extend(chunk)
                self.assertLessEqual(len(frame),cap)
                return json.loads(frame)
            ready=read_frame();self.assertEqual(ready['op'],'ready');self.assertEqual(ready['pipeline'],pipeline)
            self.assertEqual(ready['manifest']['capture'],capture)
            self.assertEqual(ready['holder']['pid'],child.pid);self.assertEqual(ready['holder']['parent'],os.getpid())
            self.assertTrue(Path(ready['socket']).is_socket());self.assertIsNone(child.poll())
            self.assertEqual(before,sorted(p.relative_to(self.project).as_posix() for p in self.project.rglob('*')))
            self.assertTrue(self.binding(name));self.assertEqual(self.archives(),[])
            observation=str(uuid.uuid4())
            child.stdin.write((json.dumps({'op':'observe','pipeline':pipeline,'observation':observation})+'\n').encode())
            child.stdin.flush();observed=read_frame()
            self.assertEqual(observed['op'],'observed');self.assertEqual(observed['observation'],observation)
            self.assertEqual(observed['pipeline'],pipeline)
            for field in ('capture','configuration','boot','checkout','issued','expires'):
                self.assertEqual(observed['manifest'][field],ready['manifest'][field],field)
            self.assertNotEqual(observed['manifest']['id'],ready['manifest']['id'])
            self.assertTrue(self.binding(name));self.assertEqual(self.archives(),[])
            child.stdin.write((json.dumps({'op':'close','pipeline':pipeline})+'\n').encode());child.stdin.flush()
            stdout,stderr=child.communicate(timeout=10)
            self.assertEqual(child.returncode,0,stderr.decode(errors='replace'))
            self.assertEqual(json.loads(stdout),{'op':'closed','pipeline':pipeline})
            self.assertFalse(Path(ready['socket']).exists())
            self.assertTrue(self.project.is_dir());self.assertTrue(self.binding(name));self.assertEqual(self.archives(),[])
        finally:
            self.settle_program(child)
            for stream in (child.stdin,child.stdout,child.stderr):
                if stream:stream.close()

    def command(self,*args):
        result=subprocess.run([str(test_pause.HGS),*args],env=self.env,text=True,capture_output=True,timeout=40)
        self.assertEqual(result.returncode,0,result.stdout+result.stderr)
        outcomes=[json.loads(line.split(' ',1)[1]) for line in result.stderr.splitlines() if line.startswith('ZERUS_WORKTREE_CLEANUP ')]
        self.assertEqual(len(outcomes),1,result.stderr)
        return outcomes[0]

    def folder_choice(self,name,choice,run=None,ok=True,action='terminate',expected_error=None):
        record=self.binding(name)
        machine=json.loads(self.hgs('dirs','--creation',str(self.project)))['computer_id']
        request=dict(request_id=str(uuid.uuid4()),action=action,folder_choice=choice,
                     expected_run_id=run or record['run_id'],expected_conversation_id=record['conversation_id'])
        if choice is None:del request['folder_choice']
        result=subprocess.run([str(test_pause.HGS),'--expect-machine',machine,'session-action',name,'--json'],
                              env=self.env,input=json.dumps(request),capture_output=True,text=True,timeout=40)
        self.assertEqual(result.returncode,0,result.stderr)
        receipt=json.loads(result.stdout)
        self.assertEqual(receipt['status']=='completed',ok,receipt)
        self.assertEqual(receipt['request_id'],request['request_id'])
        if expected_error:
            self.assertEqual(receipt['status'],'failed',receipt)
            self.assertIn(expected_error,receipt['error'])
        return [json.loads(line.split(' ',1)[1]) for line in result.stderr.splitlines()
                if line.startswith('ZERUS_WORKTREE_CLEANUP ')]

    def test_explicit_keep_in_subfolder_protects_the_launch_checkout_across_archive_and_sweeps(self):
        nested=self.project/'src';nested.mkdir()
        (nested/'file').write_text('tracked')
        self.git('-C',str(self.project),'add','src/file');self.commit(self.project,'nested')
        (self.root/'cfg/projects.local').write_text('p='+str(nested)+'\n')
        name=self.start('kimi')
        self.folder_choice(name,'keep',str(uuid.uuid4()),ok=False)
        self.folder_choice(name,'review',ok=False)
        self.assertEqual(self.archives(),[])
        self.assertEqual(self.folder_choice(name,'keep'),[])
        self.assertTrue(nested.is_dir());self.assertEqual(len(self.archives()),1)
        db_path=self.root/'state/worktree-maintenance/queue.sqlite3'
        with sqlite3.connect(db_path) as db:
            self.assertEqual(db.execute('SELECT status FROM checkouts').fetchall(),[('protected',)])
            db.execute('UPDATE checkouts SET next_check=0')
        self.assertEqual(json.loads(self.hgs('worktrees','sweep','--json'))['status'],'waiting')
        self.assertTrue(nested.is_dir())
        # Reusing the same path does not inherit the first checkout's choice.
        self.git('-C',str(self.repo),'worktree','remove',str(self.project))
        self.hgs('worktrees','create','--path',str(self.repo),'--destination',str(self.project),'--branch','replacement','--json')
        with sqlite3.connect(db_path) as db:
            self.assertEqual(db.execute('SELECT status FROM checkouts').fetchall(),[('pending',)])

    def test_manual_review_of_unowned_folder_has_an_exact_receipt_even_with_cleanup_disabled(self):
        folder=self.root/'third party'
        self.git('-C',str(self.repo),'worktree','add','--detach',str(folder),'HEAD')
        (self.root/'cfg/projects.local').write_text('p='+str(folder)+'\n')
        (self.root/'state/worktree-maintenance/policy.json').write_text(json.dumps({
            'version':1,'revision':1,'enabled':False,'after_session':False,
            'unused_integrated':False,'missing':False,'grace_hours':24}))
        name=self.start('kimi')
        result,=self.folder_choice(name,'review')
        self.assertEqual(result['path'],str(folder));self.assertEqual(result['status'],'kept')
        self.assertFalse(result['archive']['launch_owned'])
        self.assertEqual(result['archive']['archive_id'],self.archives()[0]['archive_id'])
        self.assertTrue(folder.is_dir())

    def test_last_terminate_removes_managed_integrated_tree_and_explicit_restore_keeps_identity(self):
        name=self.start('claude');identity=self.binding(name)['conversation_id']
        result=self.command('terminate',name);self.assertEqual(result['status'],'removed',result);self.assertFalse(self.project.exists())
        archive=self.archives()[0];self.assertEqual(archive['conversation_id'],identity)
        self.assertTrue(self.git('-C',str(self.repo),'show-ref','refs/heads/session-work'))
        self.hgs('resume',name,'--archive',archive['archive_id'],'--dry-run');self.assertFalse(self.project.exists())
        self.hgs('resume',name,'--archive',archive['archive_id'],'-d')
        self.wait(lambda:self.binding(name).get('conversation_id')==identity and not self.binding(name).get('expected_id'))
        self.assertTrue(self.project.is_dir());self.assertEqual((self.project/'tracked').read_text(),'original')

    def test_manual_archive_runs_cleanup_but_pause_alone_does_not(self):
        name=self.start('codex');self.hgs('pause',name);self.assertTrue(self.project.exists())
        result=self.command('archive',name);self.assertEqual(result['status'],'removed',result);self.assertFalse(self.project.exists())

    def test_archive_keep_protects_the_exact_checkout_and_skips_cleanup(self):
        name=self.start('codex')
        self.hgs('pause',name)
        self.folder_choice(name,'keep',run=str(uuid.uuid4()),ok=False,action='archive')
        self.assertTrue(self.binding(name))
        self.assertEqual(self.folder_choice(name,'keep',action='archive'),[])
        self.assertFalse(self.binding(name))
        self.assertTrue(self.project.is_dir())
        self.assertNotIn('worktree_cleanup',self.archives()[0])
        with closing(sqlite3.connect(self.root/'state/worktree-maintenance/queue.sqlite3')) as db:
            self.assertEqual(db.execute('SELECT status FROM checkouts').fetchall(),[('protected',)])

    def test_two_guarded_archives_survive_the_first_folders_restore_metadata_write(self):
        first=self.project
        one=self.start('codex','one')
        self.hgs('pause',one)
        self.project=self.root/'second tree'
        self.hgs('worktrees','create','--path',str(self.repo),'--destination',str(self.project),'--branch','second','--json')
        (self.root/'cfg/projects.local').write_text('p='+str(self.project)+'\n')
        two=self.start('codex','two')
        self.hgs('pause',two)
        result,=self.folder_choice(one,None,action='archive')
        self.assertEqual(result['status'],'removed',result)
        self.assertFalse(first.exists())
        # No intervening listing or explicit index rebuild. The first removal
        # rewrote the archive to preserve its Restore identity.
        result,=self.folder_choice(two,None,action='archive')
        self.assertEqual(result['status'],'removed',result)
        self.assertFalse(self.project.exists())
        self.assertEqual(sorted(r['name'] for r in self.archives()),[one,two])
        self.assertTrue(all(r['worktree_cleanup']['head'] for r in self.archives()))

    @unittest.skipUnless(os.name=='posix','Private worker exclusion uses flock')
    def test_guarded_archive_index_timeout_is_a_refusal_before_any_folder_choice(self):
        import fcntl
        name=self.start('codex')
        self.hgs('pause',name)
        original=self.binding(name)
        state=self.root/'state'
        aux=state/'archive-catalog-v2'
        aux.mkdir(mode=0o700,exist_ok=True)
        with open(aux/'worker.lock','a+b',opener=lambda path,flags:os.open(path,flags,0o600)) as worker:
            fcntl.flock(worker,fcntl.LOCK_EX)
            # A new native archive without a matching catalog generation.
            archives=state/'archives'
            archives.mkdir(mode=0o700,exist_ok=True)
            key=str(uuid.uuid4())
            other=dict(original,name='codex/p/older',run_id=str(uuid.uuid4()),archive_id=key,state='archived')
            (archives/(key+'.json')).write_text(json.dumps(other))
            self.assertEqual(self.folder_choice(name,'keep',ok=False,action='archive',
                             expected_error='This session and its folder were left unchanged'),[])
        self.assertEqual(self.binding(name),original)
        self.assertEqual(self.archives(),[other])
        self.assertTrue(self.project.is_dir())
        with closing(sqlite3.connect(state/'worktree-maintenance/queue.sqlite3')) as db:
            self.assertEqual(db.execute("SELECT COUNT(*) FROM checkouts WHERE status='protected'").fetchone(),(0,))

    def test_changed_archive_after_folder_restore_keeps_the_checkout_without_starting(self):
        from test_archive_restore_fence import ArchiveRestoreSource
        name=self.start('claude')
        result=self.command('terminate',name);self.assertEqual(result['status'],'removed',result)
        archive=self.archives()[0]
        path=self.root/'state/archives'/(archive['archive_id']+'.json')
        changed=dict(json.loads(path.read_text()),layout_transition={'opaque':'changed after checkout'})
        replacement=json.dumps(changed)
        ArchiveRestoreSource.replace_on_writer_read(self,path,replacement,at=3)
        launches=(self.root/'argv.jsonl').read_text()
        result=subprocess.run([str(test_pause.HGS),'resume',name,'--archive',archive['archive_id'],'-d'],
                              env=self.env,text=True,capture_output=True,timeout=30)
        self.assertEqual(result.returncode,1,result.stdout+result.stderr)
        self.assertIn('select the archive again',result.stderr)
        self.assertTrue(self.project.is_dir(),'a later refusal must keep the recreated folder for review')
        self.assertEqual((self.project/'tracked').read_text(),'original')
        self.assertEqual(self.git('-C',str(self.project),'rev-parse','HEAD'),archive['worktree_cleanup']['head'])
        self.assertEqual(path.read_text(),replacement)
        self.assertFalse(self.binding(name))
        self.assertEqual((self.root/'argv.jsonl').read_text(),launches)

    def test_other_session_keeps_folder_until_last_termination(self):
        first=self.start('claude','first');second=self.start('claude','second')
        result=self.command('terminate',first);self.assertEqual(result['status'],'kept',result);self.assertTrue(self.project.exists());self.assertTrue(self.binding(second))
        self.assertTrue(result['archive']['launch_owned'])
        self.assertIn(second,result['review']['sessions'])
        self.assertEqual(result['review']['path'],result['path'])
        result=self.command('terminate',second);self.assertEqual(result['status'],'removed',result)
        self.assertEqual(len(self.archives()),2)

    def test_archive_preserves_an_unmerged_branch_and_restores_its_head(self):
        (self.project/'extra').write_text('work')
        self.git('-C',str(self.project),'add','extra');self.commit(self.project,'not integrated')
        head=self.git('-C',str(self.project),'rev-parse','HEAD')
        name=self.start('codex');self.hgs('pause',name)
        result=self.command('archive',name)
        self.assertEqual(result['status'],'removed',result)
        self.assertFalse(self.project.exists())
        self.assertEqual(self.git('-C',str(self.repo),'rev-parse','session-work'),head)
        archive=self.archives()[0]
        self.assertEqual(archive['worktree_cleanup']['head'],head)
        self.hgs('resume',name,'--archive',archive['archive_id'],'-d')
        self.wait(lambda:self.binding(name).get('conversation_id')==archive['conversation_id'])
        self.assertEqual((self.project/'extra').read_text(),'work')

    def test_dirty_and_ignored_work_are_never_automatically_removed(self):
        for kind in ('dirty','ignored'):
            with self.subTest(kind=kind):
                if kind=='dirty':(self.project/'tracked').write_text('unsaved')
                else:
                    self.git('-C',str(self.project),'reset','--hard','main')
                    (self.repo/'.git/info/exclude').write_text('local-notes\n');(self.project/'local-notes').write_text('private data')
                name=self.start('claude',kind);result=self.command('terminate',name)
                self.assertEqual(result['status'],'kept',result);self.assertTrue(self.project.exists())

    @unittest.skipUnless(sys.platform == 'linux', 'Linux permission-denial fixture')
    def test_archive_ignores_only_denied_paths_in_a_complete_process_scan(self):
        name=self.start('codex')
        self.hgs('pause',name)
        script="import ctypes,time; assert ctypes.CDLL(None).prctl(4,0,0,0,0)==0; print('ready',flush=True); time.sleep(120)"
        program=subprocess.Popen([sys.executable,'-I','-B','-c',script],cwd=self.repo,env=self.env,stdout=subprocess.PIPE)
        try:
            self.assertTrue(select.select([program.stdout],[],[],5)[0])
            self.assertEqual(program.stdout.readline(),b'ready\n')
            with self.assertRaises(PermissionError):
                os.readlink(f'/proc/{program.pid}/cwd')
            result=self.command('archive',name)
            self.assertEqual(result['status'],'removed',result)
            self.assertFalse(self.project.exists())
            self.assertIsNone(program.poll())
        finally:
            self.settle_program(program)
            program.stdout.close()

    def defer_for_live_program(self):
        name=self.start('codex')
        head=self.git('-C',str(self.project),'rev-parse','HEAD')
        program=subprocess.Popen(['/bin/sleep','120'],cwd=self.project,env=self.env)
        try:
            self.hgs('pause',name)
            result=self.command('archive',name)
            self.assertEqual(result['status'],'kept',result)
            self.assertIn('processes',[r['code'] for r in result['review']['reasons']])
            self.assertIsNone(program.poll())
        finally:
            self.settle_program(program)
        with sqlite3.connect(self.root/'state/worktree-maintenance/queue.sqlite3') as db:
            self.assertEqual(db.execute('SELECT status FROM checkouts').fetchone()[0],'deferred')
            db.execute('UPDATE checkouts SET next_check=0')
        return head

    def test_archive_waits_for_program_and_rechecks_without_stopping_it(self):
        head=self.defer_for_live_program()
        result=json.loads(self.hgs('worktrees','sweep','--json'))
        self.assertEqual(result['status'],'removed',result)
        self.assertFalse(self.project.exists())
        self.assertEqual(self.archives()[0]['worktree_cleanup']['head'],head)

    def test_deferred_archive_never_follows_new_commits(self):
        self.defer_for_live_program()
        (self.project/'tracked').write_text('new work')
        self.git('-C',str(self.project),'add','tracked')
        self.commit(self.project,'later work')
        result=json.loads(self.hgs('worktrees','sweep','--json'))
        self.assertEqual(result['status'],'kept',result)
        self.assertIn('branch changed',result['reason'])
        self.assertEqual((self.project/'tracked').read_text(),'new work')

    def test_deferred_archive_must_still_match_before_preparing_restore(self):
        self.defer_for_live_program()
        with sqlite3.connect(self.root/'state/worktree-maintenance/queue.sqlite3') as db:
            _,head=json.loads(db.execute('SELECT detail FROM checkouts').fetchone()[0])
            db.execute('UPDATE checkouts SET detail=?',(json.dumps([str(uuid.uuid4()),head]),))
        result=json.loads(self.hgs('worktrees','sweep','--json'))
        self.assertEqual(result['status'],'kept',result)
        self.assertIn('original archive',result['reason'])
        self.assertTrue(self.project.exists())
        self.assertFalse(self.archives()[0].get('worktree_cleanup'))

    def test_archive_never_discards_private_local_data_beside_a_generated_cache(self):
        (self.project/'Cargo.toml').write_text('[package]\nname="fixture"\nversion="0.1.0"\n')
        self.git('-C',str(self.project),'add','Cargo.toml');self.commit(self.project,'manifest')
        (self.repo/'.git/info/exclude').write_text('target/\n.env\n')
        cache=self.project/'target';cache.mkdir()
        (cache/'CACHEDIR.TAG').write_text('Signature: 8a477f597d28d172789f06886806bc55\n')
        (self.project/'.env').write_text('local-only')
        name=self.start('codex');self.hgs('pause',name)
        result=self.command('archive',name)
        self.assertEqual(result['status'],'kept')
        self.assertEqual((self.project/'.env').read_text(),'local-only')
        self.assertFalse(result['review']['generated_files_only'])

    def test_missing_nonce_or_recreated_checkout_does_not_count_as_managed(self):
        metadata=Path(self.git('-C',str(self.project),'rev-parse','--absolute-git-dir'))
        (metadata/'zerus-owner.json').unlink()
        name=self.start('claude');result=self.command('terminate',name)
        self.assertEqual(result['status'],'kept',result);self.assertIn('verified Zerus-created',result['reason']);self.assertTrue(self.project.exists())
        archive=self.archives()[0]
        self.assertEqual(result['archive']['version'],1)
        self.assertEqual(result['archive']['archive_id'],archive['archive_id'])
        self.assertEqual(result['archive']['name'],name)
        self.assertEqual(result['archive']['run_id'],archive['run_id'])
        self.assertEqual(result['archive']['conversation_id'],archive['conversation_id'])
        self.assertFalse(result['archive']['launch_owned'])
        self.assertNotIn('review',result, 'the ownership precondition must not start removal or review')

    def test_recreated_same_path_and_branch_cannot_reuse_old_ownership(self):
        self.git('-C',str(self.repo),'worktree','remove',str(self.project));self.git('-C',str(self.repo),'worktree','add','-q',str(self.project),'session-work')
        name=self.start('claude');result=self.command('terminate',name);self.assertEqual(result['status'],'kept',result);self.assertTrue(self.project.exists())

    def test_same_tree_integration_can_clean_without_deleting_the_original_branch(self):
        (self.project/'same').write_text('integrated');self.git('-C',str(self.project),'add','same');self.commit(self.project,'feature version')
        head=self.git('-C',str(self.project),'rev-parse','HEAD');(self.repo/'same').write_text('integrated');self.git('-C',str(self.repo),'add','same');self.commit(self.repo,'squashed version')
        name=self.start('claude');result=self.command('terminate',name);self.assertEqual(result['status'],'removed',result)
        self.assertEqual(self.git('-C',str(self.repo),'rev-parse','session-work'),head)

    def test_restore_refuses_changed_branch_without_creating_folder_or_starting_agent(self):
        name=self.start('claude');result=self.command('terminate',name);self.assertEqual(result['status'],'removed',result)
        archive=self.archives()[0];self.git('-C',str(self.repo),'-c','user.name=Fixture','-c','user.email=fixture@example.test','commit','--allow-empty','-qm','new main')
        self.git('-C',str(self.repo),'branch','-f','session-work','main')
        self.hgs('resume',name,'--archive',archive['archive_id'],'-d',rc=1)
        self.assertFalse(self.project.exists());self.assertEqual(len(self.archives()),1);self.assertFalse(self.binding(name))

    def test_archive_cleanup_removes_generated_cache_and_restores_the_archive(self):
        (self.project/'Cargo.toml').write_text('[package]\nname="fixture"\nversion="0.1.0"\n')
        self.git('-C',str(self.project),'add','Cargo.toml');self.commit(self.project,'fixture manifest')
        self.git('-C',str(self.repo),'merge','--ff-only','session-work')
        (self.repo/'.git/info/exclude').write_text('target/\n')
        cache=self.project/'target';cache.mkdir()
        (cache/'CACHEDIR.TAG').write_text('Signature: 8a477f597d28d172789f06886806bc55\n')
        (cache/'generated-output').write_text('rebuildable')
        name=self.start('claude');identity=self.binding(name)['conversation_id']
        owner=self.binding(name)['worktree_owner']['id']
        listed=json.loads(self.hgs('ls','--json','--local','--no-archives'))['sessions']
        self.assertEqual(next(r for r in listed if r['name']==name)['worktree_owner_id'],owner)
        row=json.loads(self.hgs('worktrees','review','--path',str(self.repo),'--worktree',str(self.project),'--json'))['worktrees'][0]
        self.assertTrue(row['zerus_owned']);self.assertTrue(row['generated_files_only'])
        head=self.git('-C',str(self.project),'rev-parse','HEAD')
        result=self.command('terminate',name);self.assertEqual(result['status'],'removed',result)
        self.assertFalse(self.project.exists());self.assertEqual(self.git('-C',str(self.repo),'rev-parse','session-work'),head)
        archive=self.archives()[0];self.assertEqual(archive['worktree_cleanup']['head'],head)
        self.hgs('resume',name,'--archive',archive['archive_id'],'-d')
        self.wait(lambda:self.binding(name).get('conversation_id')==identity and not self.binding(name).get('expected_id'))
        self.assertTrue(self.project.is_dir());self.assertFalse((self.project/'target').exists())

    def test_new_managed_checkout_at_the_same_path_invalidates_the_old_review(self):
        def review():return json.loads(self.hgs('worktrees','review','--path',str(self.repo),'--worktree',str(self.project),'--json'))['worktrees'][0]
        original=review();head=self.git('-C',str(self.project),'rev-parse','HEAD')
        self.git('-C',str(self.repo),'worktree','remove',str(self.project))
        self.git('-C',str(self.repo),'branch','-D','session-work')
        self.hgs('worktrees','create','--path',str(self.repo),'--destination',str(self.project),'--branch','session-work','--json')
        replacement=review()
        self.assertEqual(replacement['head'],head);self.assertEqual(replacement['branch'],original['branch'])
        self.assertNotEqual(replacement['ownership_id'],original['ownership_id'])
        self.assertNotEqual(replacement['fingerprint'],original['fingerprint'])
        self.hgs('worktrees','remove','--path',str(self.project),'--common-dir',str(self.repo/'.git'),
                 '--fingerprint',original['fingerprint'],'--json',rc=1)
        self.assertTrue(self.project.is_dir())

    def test_termination_keeps_a_new_managed_checkout_at_the_original_path(self):
        name=self.start('claude');owner=self.binding(name)['worktree_owner']['id']
        self.git('-C',str(self.repo),'worktree','remove','--force',str(self.project))
        self.hgs('worktrees','create','--path',str(self.repo),'--destination',str(self.project),'--branch','replacement-work','--json')
        row=json.loads(self.hgs('worktrees','review','--path',str(self.repo),'--worktree',str(self.project),'--json'))['worktrees'][0]
        self.assertNotEqual(row['ownership_id'],owner)
        result=self.command('terminate',name)
        self.assertEqual(result['status'],'kept',result);self.assertIn('ownership changed',result['reason'])
        self.assertTrue(self.project.is_dir());self.assertNotIn('worktree_cleanup',self.archives()[0])

    def test_unknown_local_data_and_stale_cache_review_do_not_allow_exit_cleanup(self):
        (self.repo/'.git/info/exclude').write_text('local-notes\n')
        note=self.project/'local-notes';note.write_text('retain unique data')
        name=self.start('claude');self.command('terminate',name)
        row=json.loads(self.hgs('worktrees','review','--path',str(self.repo),'--worktree',str(self.project),'--json'))['worktrees'][0]
        self.assertTrue(row['zerus_owned']);self.assertFalse(row['generated_files_only'])
        note.write_text('changed after the review')
        self.hgs('worktrees','remove','--path',str(self.project),'--common-dir',str(self.repo/'.git'),
                 '--fingerprint',row['fingerprint'],'--ignored-fingerprint',row['ignored_fingerprint'],'--preserve-archive-restore','--json',rc=1)
        self.assertEqual(note.read_text(),'changed after the review')
        self.assertNotIn('worktree_cleanup',self.archives()[0])

    def test_restore_never_follows_a_replaced_destination_parent(self):
        parent=self.root/'parent';parent.mkdir();self.project=parent/'linked'
        self.hgs('worktrees','create','--path',str(self.repo),'--destination',str(self.project),'--branch','nested-session','--json')
        (self.root/'cfg/projects.local').write_text('p='+str(self.project)+'\n')
        name=self.start('claude');result=self.command('terminate',name);self.assertEqual(result['status'],'removed',result);archive=self.archives()[0]
        parent.rename(self.root/'original-parent');other=self.root/'other';other.mkdir();parent.symlink_to(other,target_is_directory=True)
        self.hgs('resume',name,'--archive',archive['archive_id'],'-d',rc=1)
        self.assertFalse((other/'linked').exists());self.assertFalse(self.binding(name))


if __name__=='__main__':unittest.main()
