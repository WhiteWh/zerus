#!/usr/bin/env python3
"""Selected account survives native tmux startup, pause/resume and provider fork."""
import json
import os
from pathlib import Path
import unittest
import subprocess
import uuid
import test_fork
import test_pause

test_pause.HGS = Path(os.environ.get('HGS_TEST_BIN', Path(__file__).resolve().parents[1]/'target/debug/hgs')).resolve()

class AccountLifecycle(test_fork.Base):
    fork = test_fork.Forks.fork
    def test_initial_project_inference_keeps_the_exact_native_binding_locked(self):
        import shutil
        real_git = shutil.which('git', path=self.env['PATH'])
        self.assertIsNotNone(real_git)
        # This fixture deliberately contaminates its login shell's native
        # account path. Select a private managed account, as its other cases do.
        self.hgs('account', 'add', 'inference', '--provider', 'codex')
        identity = json.loads(self.hgs('swarm', 'hello'))
        project = dict(id='work', name='Work', color='#123456', sessions=[], folders=[dict(
            id='work-folder', machine=identity['node_id'], path=str(self.project.resolve()), name='')])
        initialized = subprocess.run([str(test_pause.HGS), 'swarm', 'initialize'], input=json.dumps(dict(projects=[project])),
                                     env=self.env, capture_output=True, text=True, timeout=20)
        self.assertEqual(initialized.returncode, 0, initialized.stdout + initialized.stderr)
        self.script('git', r'''#!/usr/bin/env python3
import fcntl,json,os,pathlib,sys
home=pathlib.Path.home()
def held(path):
 try:lock=path.open('r+b')
 except FileNotFoundError:return False
 with lock:
  try:fcntl.flock(lock,fcntl.LOCK_EX|fcntl.LOCK_NB)
  except BlockingIOError:return True
  return False
# Only the actual inference owns this catalog lock; ordinary repository probes
# and later SessionStart hooks must not provide a substitute observation.
if held(home/'cfg/swarm/catalog.lock'):
 rows=[json.loads(path.read_text()) for path in (home/'state').glob('*.json')]
 rows += [json.loads(path.read_text()) for path in (home/'state/bindings').glob('*.json')]
 exact=[row for row in rows if row.get('name')==os.environ.get('HGS_SESSION') and row.get('supervisor',{}).get('pid')==os.getppid()]
 with (home/'inference-lock.jsonl').open('a') as out:
  out.write(json.dumps({'bindings':len(exact),'run':exact[0].get('run_id') if len(exact)==1 else None,'native_writer_held':held(home/'state/.lock')})+'\n')
 sys.exit(1)
# Leave ordinary launch discovery and later hook probes unchanged. Only the
# inference's locked observation stands in for a non-Git working directory.
os.execv(REAL_GIT,[REAL_GIT,*sys.argv[1:]])
'''.replace('REAL_GIT', repr(real_git)))
        name = self.start('codex', 'project-lock', '--new', '--account', 'inference')
        rows = list(map(json.loads, (self.root/'inference-lock.jsonl').read_text().splitlines()))
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0], dict(bindings=1, run=self.binding(name)['run_id'], native_writer_held=True))
        catalog = json.loads(self.hgs('swarm', 'get'))['organization']['projects']
        self.assertIn('test\n'+name, next(row for row in catalog if row['id']=='work')['sessions'])

    def setUp(self):
        original = test_pause.AGENT
        test_pause.AGENT = test_fork.AGENT.replace('"codex_home": os.environ.get("CODEX_HOME")', '"codex_home": os.environ.get("CODEX_HOME"), "api_key": os.environ.get("OPENAI_API_KEY"), "anthropic_home": os.environ.get("ANTHROPIC_CONFIG_DIR"), "anthropic_key": os.environ.get("ANTHROPIC_API_KEY")')
        if os.uname().sysname == 'Darwin':
            test_pause.AGENT = test_pause.AGENT.replace('with open(home / "argv.jsonl", "a") as f:', '''import ctypes
security = ctypes.CDLL('/System/Library/Frameworks/Security.framework/Security')
session = ctypes.c_uint32(); session_flags = ctypes.c_uint32()
assert security.SessionGetInfo(-1, ctypes.byref(session), ctypes.byref(session_flags)) == 0
with open(home / "argv.jsonl", "a") as f:''').replace('"codex_home": os.environ.get("CODEX_HOME")', '"security_session": session.value, "security_flags": session_flags.value, "codex_home": os.environ.get("CODEX_HOME")')
        try: super().setUp()
        finally: test_pause.AGENT = original
        # Simulate login-shell startup exporting the wrong account and API key.
        self.script('shell', '#!/bin/sh\nexport CODEX_HOME=/wrong-account OPENAI_API_KEY=WRONG-SHELL-KEY ANTHROPIC_CONFIG_DIR=/wrong-console ANTHROPIC_API_KEY=WRONG-SHELL-KEY\nshift\nexec /bin/bash -c "$@"\n')
    def test_account_survives_resume_and_fork_with_shell_overrides(self):
        self.hgs('account','add','work','--provider','codex','--label','Work')
        source = self.start('codex','one','--account','work','--new')
        home = str(self.root/'cfg/accounts/work')
        self.assertEqual(self.binding(source)['agent_home'],home)
        self.assertEqual(self.binding(source)['account_id'],'work')
        rows=json.loads(self.hgs('ls','--json','--local'))['sessions']
        listed=next(row for row in rows if row['name']==source)
        self.assertEqual(listed['account_id'],'work');self.assertEqual(listed['account_home'],home)
        # zerus-sa9qn.6: a session row carries its account's mark from this computer.
        self.assertNotIn('account_mark',listed)
        self.hgs('account','mark','work','--color','#2B97FF','--emoji','🦊')
        listed=next(row for row in json.loads(self.hgs('ls','--json','--local'))['sessions'] if row['name']==source)
        self.assertEqual(listed['account_mark'],{'color':'#2b97ff','emoji':'🦊'})
        self.hgs('account','rm','work')
        self.hgs('pause',source); self.resume(source)
        self.assertEqual(self.binding(source)['agent_home'],home)
        self.assertEqual(self.binding(source)['account_id'],'work')
        branch = self.fork(source)
        self.assertEqual(self.binding(branch)['agent_home'],home)
        self.assertEqual(self.binding(branch)['account_id'],'work')
        self.hgs('pause',branch); self.resume(branch)
        self.assertEqual(self.binding(branch)['account_id'],'work')
        for invocation in map(json.loads,(self.root/'argv.jsonl').read_text().splitlines()):
            self.assertEqual(invocation['codex_home'],home)
            self.assertIn(invocation['api_key'],('',None))
        self.hgs('codex','p','-n','one','--account','work','-d',rc=1)

    def test_an_archived_binding_releases_the_name_for_an_explicit_account(self):
        self.hgs('account', 'add', 'next', '--provider', 'codex')
        for requested in ('native-codex', 'next'):
            with self.subTest(account=requested):
                tag = 'archived-' + requested
                name = self.start('codex', tag, '--new', '--account', 'native-codex')
                self.hgs('pause', name)
                original = self.binding(name)
                state = self.root / 'state'
                [path] = [path for path in state.glob('*.json')
                          if json.loads(path.read_bytes()) == original]
                residual = path.read_bytes()
                existing = set((state / 'archives').glob('*.json'))
                self.hgs('archive', name)
                [archive_path] = set((state / 'archives').glob('*.json')) - existing
                archive = archive_path.read_bytes()
                archived = json.loads(archive)
                keys = ('name', 'run_id', 'session_id', 'conversation_id')
                self.assertEqual([archived[key] for key in keys], [original[key] for key in keys])
                self.assertFalse(self.binding(name))
                # Simulate archive publication completing before the old binding is removed.
                path.write_bytes(residual)
                path.chmod(0o600)
                self.assertEqual(self.binding(name), original)
                launch = str(uuid.uuid4())
                self.hgs('codex', 'p', '-n', tag, '--new', '--account', requested,
                         '--launch-id', launch, '-d')
                self.wait(lambda: self.binding(name).get('launch_id') == launch
                          and self.binding(name).get('conversation_id'))
                current = self.binding(name)
                self.assertEqual(current['account_id'], requested)
                self.assertNotEqual(current['session_id'], original['session_id'])
                self.assertNotEqual(current['run_id'], original['run_id'])
                self.assertEqual(archive_path.read_bytes(), archive)
                self.assertEqual(set((state / 'archives').glob('*.json')), existing | {archive_path})

    def test_live_and_saved_holders_refuse_the_same_explicit_account(self):
        name = self.start('codex', 'occupied', '--new', '--account', 'native-codex')
        self.hgs('pause', name)
        self.hgs('archive', name)
        self.start('codex', 'occupied', '--new', '--account', 'native-codex')
        command = [str(test_pause.HGS), 'codex', 'p', '-n', 'occupied', '--new',
                   '--account', 'native-codex', '-d']
        for saved in (False, True):
            with self.subTest(saved=saved):
                if saved:
                    self.hgs('pause', name)
                before = self.binding(name)
                result = subprocess.run(command, env=self.env, capture_output=True, text=True, timeout=20)
                self.assertEqual(result.returncode, 1)
                self.assertEqual(result.stderr, 'hgs: This session already has an account. '
                                 'Open it from Sessions, or choose a new session name.\n')
                self.assertEqual(self.binding(name), before)

    def test_claude_profile_also_isolates_global_anthropic_config(self):
        self.hgs('account','add','work','--provider','claude','--label','Work')
        source=self.start('claude','one','--account','work','--new')
        profile=str(self.root/'cfg/accounts/work'); anthropic=str(self.root/'cfg/accounts/work/anthropic')
        self.assertEqual(self.binding(source)['agent_home'],profile)
        self.hgs('pause',source); self.resume(source)
        branch=self.fork(source)
        self.hgs('pause',branch); self.resume(branch)
        for invocation in map(json.loads,(self.root/'argv.jsonl').read_text().splitlines()):
            self.assertEqual(invocation['anthropic_home'],anthropic)
            self.assertIn(invocation['anthropic_key'],('',None))
        self.assertEqual((self.root/'cfg/accounts/work/anthropic').stat().st_mode & 0o777,0o700)
        self.assertFalse((self.root/'.config/anthropic').exists())

    def test_default_changes_only_new_launches_not_existing_resume_or_fork(self):
        for id in ('work','next'):self.hgs('account','add',id,'--provider','claude')
        self.hgs('account','default','work')
        original=self.start('claude','original','--new')
        self.assertEqual(self.binding(original)['account_id'],'work')
        self.hgs('account','default','next')
        self.hgs('claude','p','-n','original','-d')
        self.assertEqual(self.binding(original)['account_id'],'work')
        self.hgs('pause',original)
        previous_run=self.binding(original)['run_id']
        self.hgs('claude','p','-n','original','-d')
        self.wait(lambda:self.binding(original).get('run_id')!=previous_run and self.binding(original).get('activity')=='idle' and not self.binding(original).get('expected_id'))
        self.assertEqual(self.binding(original)['account_id'],'work')
        branch=self.fork(original)
        self.assertEqual(self.binding(branch)['account_id'],'work')
        fresh=self.start('claude','fresh','--new')
        self.assertEqual(self.binding(fresh)['account_id'],'next')

    def test_model_defaults_apply_once_and_existing_conversations_keep_their_choices(self):
        self.hgs('account','add','work','--provider','codex')
        home=self.root/'cfg/accounts/work'
        (home/'models_cache.json').write_text(json.dumps({'models':[
            dict(slug=model,visibility='list',supported_reasoning_levels=[dict(effort='low'),dict(effort='xhigh')])
            for model in ['fixture-one','fixture-two']]}))
        self.hgs('account','model-defaults','work','--model','fixture-one','--effort','xhigh')
        original=self.start('codex','model-original','--new','--account','work')
        def calls():return [v for v in map(json.loads,(self.root/'argv.jsonl').read_text().splitlines()) if v['agent']=='codex']
        self.assertIn('fixture-one',calls()[-1]['argv']);self.assertIn('model_reasoning_effort="xhigh"',calls()[-1]['argv'])
        self.hgs('account','model-defaults','work','--model','fixture-two','--effort','low')
        self.hgs('pause',original);self.resume(original)
        self.assertIn('fixture-one',calls()[-1]['argv']);self.assertNotIn('fixture-two',calls()[-1]['argv'])
        self.start('codex','model-fresh','--new','--account','work')
        self.assertIn('fixture-two',calls()[-1]['argv']);self.assertIn('model_reasoning_effort="low"',calls()[-1]['argv'])
        self.start('codex','model-explicit','--new','--account','work','--','--model','explicit-choice')
        self.assertIn('explicit-choice',calls()[-1]['argv']);self.assertNotIn('fixture-two',calls()[-1]['argv'])

    def test_a_connected_account_without_a_choice_starts_in_bypass(self):
        # Owner, 2026-11-07 (T-6hcfnu): bypass is the default; an explicit
        # provider choice and an explicit launch flag still win.
        self.script('shell', '#!/bin/sh\nshift\nexec /bin/bash -c "$@"\n')
        last=lambda:json.loads((self.root/'argv.jsonl').read_text().splitlines()[-1])['argv']
        for provider,flag in [('codex','--dangerously-bypass-approvals-and-sandbox'),('claude','--permission-mode'),('kimi','--auto')]:
            self.start(provider,'default-'+provider)
            self.assertIn(flag,last())
            self.hgs('account','permissions','native-'+provider,'--mode','provider')
            self.start(provider,'explicit-'+provider)
            self.assertNotIn(flag,last())
            self.hgs('account','permissions','native-'+provider,'--mode','default')
        self.start('codex','asked','--','--ask-for-approval','on-request')
        self.assertNotIn('--dangerously-bypass-approvals-and-sandbox',last())

    def test_permission_modes_start_resume_and_fork_without_baking_in_flags(self):
        self.script('shell', '#!/bin/sh\nshift\nexec /bin/bash -c "$@"\n')
        for provider,flag in [('codex','--dangerously-bypass-approvals-and-sandbox'),('claude','--permission-mode'),('kimi','--auto')]:
            account='native-'+provider
            self.hgs('account','permissions',account,'--mode','bypass')
            source=self.start(provider,'permissions')
            self.hgs('pause',source)
            # Kimi's external fork needs the source instance closed; a live
            # (resumed) Kimi refuses with "Pause or close". Pause stays the
            # separate explicit action the product documents (reference.md).
            if provider != 'kimi': self.resume(source)
            branch=self.fork(source,'permissions-branch')
            if provider == 'kimi': self.resume(source)
            invocations=[v['argv'] for v in map(json.loads,(self.root/'argv.jsonl').read_text().splitlines()) if v['agent']==provider]
            self.assertTrue(invocations)
            for argv in invocations:self.assertIn(flag,argv)
            self.hgs('account','permissions',account,'--mode','provider')
            self.hgs('pause',source);self.resume(source)
            self.assertNotIn(flag,json.loads((self.root/'argv.jsonl').read_text().splitlines()[-1])['argv'])

    def test_managed_claude_inherits_user_settings_on_start_and_resume(self):
        native=self.root/'.claude/settings.json';native.parent.mkdir(exist_ok=True)
        native.write_text(json.dumps({'permissions':{'defaultMode':'bypassPermissions'},'effortLevel':'high','env':{'ANTHROPIC_API_KEY':'DO-NOT-COPY'}}))
        self.hgs('account','add','prefs','--provider','claude')
        source=self.start('claude','prefs','--account','prefs','--new')
        settings=self.root/'cfg/accounts/prefs/settings.json'
        first=json.loads(settings.read_text());self.assertEqual(first['permissions']['defaultMode'],'bypassPermissions')
        self.assertEqual(first['effortLevel'],'high');self.assertNotIn('ANTHROPIC_API_KEY',first.get('env',{}));self.assertIn('hooks',first)
        user=json.loads(native.read_text());user['permissions']['defaultMode']='default';native.write_text(json.dumps(user))
        self.hgs('pause',source);self.resume(source)
        updated=json.loads(settings.read_text());self.assertEqual(updated['permissions']['defaultMode'],'default');self.assertEqual(updated['hooks'],first['hooks'])

    @unittest.skipUnless(os.uname().sysname=='Darwin', 'macOS security sessions')
    def test_claude_joins_desktop_from_existing_remote_tmux_server(self):
        import ctypes
        security=ctypes.CDLL('/System/Library/Frameworks/Security.framework/Security')
        session=ctypes.c_uint32(); flags=ctypes.c_uint32()
        security.SessionGetInfo(-1,ctypes.byref(session),ctypes.byref(flags))
        if flags.value & 0x10:self.skipTest('Run from SSH to verify a distinct security context')
        if subprocess.run(['launchctl','print',f'gui/{os.getuid()}/com.hgdev.hgs.user-session'],capture_output=True).returncode:
            self.skipTest('Install the HGS desktop session service first')
        self.hgs('account','add','remote','--provider','codex')
        self.start('codex','server-owner','--account','remote','--new')
        rows=lambda:list(map(json.loads,(self.root/'argv.jsonl').read_text().splitlines()))
        original=rows()[-1]
        self.assertFalse(original['security_flags'] & 0x10)
        self.hgs('account','add','work','--provider','claude','--label','Work')
        source=self.start('claude','desktop','--account','work','--new')
        self.assertTrue(rows()[-1]['security_flags'] & 0x10)
        self.assertNotEqual(rows()[-1]['security_session'],original['security_session'])
        self.hgs('pause',source);self.resume(source)
        self.assertTrue(rows()[-1]['security_flags'] & 0x10)
        self.assertEqual(rows()[-1]['security_session'],rows()[-2]['security_session'])

if __name__ == '__main__': unittest.main()
