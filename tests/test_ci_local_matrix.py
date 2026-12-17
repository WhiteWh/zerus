"""Local diagnostics never qualify a hosted release or run installers on the host."""
import copy
import hashlib
import importlib.util
import json
from pathlib import Path
import shlex
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

CI = Path(__file__).resolve().parents[1] / 'scripts/ci'
with patch.object(sys, 'path', [str(CI), *sys.path]):
    import local_matrix as matrix
    import local_kernel as kernel
    import local_mac_guest as mac

SPEC = importlib.util.spec_from_file_location('guest', CI/'disposable-windows.py')
guest = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(guest)
SHA = 'a'*40
WORKFLOW = 'b'*64


def report():
    step = dict(name='source', index=1, status='fail', exit_code=1, body_sha256='1'*64,
                started_at=1, seconds=2, execution_started=True, log_sha256='3'*64)
    job = dict(id='fast', status='fail', steps=[step])
    return dict(commit=SHA, workflow_sha256=WORKFLOW, runner_sha256='2'*64,
                platform=matrix.LABEL['linux'], completed=True, jobs=[job])


def summarize(doc, retries=()):
    return matrix.summarize(doc, 'linux', ('fast',), SHA, WORKFLOW, retries)


class Planning(unittest.TestCase):
    def test_exact_cases_stay_on_their_platform_and_cannot_disappear(self):
        windows = 'python:test_ci_local_windows.WorkflowBodies.test_example'
        arch = 'arch-cli:example::test'
        shared = 'cli:example::test'
        args = SimpleNamespace(platform=None, case=[windows, arch, shared], repeat=2)
        cases = matrix.focused_cases(args)
        self.assertEqual(cases['linux']['cases'], [arch, shared])
        self.assertEqual(cases['windows']['cases'], [windows, shared])
        self.assertEqual(cases['macos']['cases'], [shared])
        args.platform = ['linux']
        with self.assertRaises(ValueError):
            matrix.focused_cases(args)
        args.platform = ['windows']
        args.case = ['module:test_windows_installer_survival']
        with self.assertRaises(ValueError):
            matrix.focused_cases(args)

    def test_platform_selection_combines_paths_and_falls_back_to_full(self):
        plan = matrix.changed_plan(['mobile/ios/Test.swift', 'mobile/android/build.gradle'])
        self.assertEqual(plan, {'linux': ('android',), 'macos': ('ios-kit',)})
        self.assertIn('survival', matrix.changed_plan(['client/src/App.tsx'])['windows'])
        for changes in ([], ['unknown'], ['src/main.rs', 'mobile/ios/Test.swift']):
            self.assertEqual(matrix.changed_plan(changes), matrix.JOBS)

    def test_rename_keeps_both_platforms(self):
        args = SimpleNamespace(base='d'*40, case=None, platform=None, job=None)
        with patch.object(matrix, 'checked_sha', return_value=args.base), \
                patch.object(matrix, 'git', side_effect=[b'', b'mobile/ios/a\0mobile/android/b\0']) as git:
            self.assertEqual(set(matrix.plan(args, SHA)), {'linux','macos'})
        self.assertIn('--no-renames', git.call_args.args)

    def test_job_retry_includes_the_required_mac_producer(self):
        args = SimpleNamespace(base=None, case=None, platform=None, job=['cli-macos-native', 'android'])
        self.assertEqual(matrix.plan(args, SHA), {
            'linux': ('android',), 'macos': ('cli-macos-debug', 'cli-macos-native')})
        args.platform = ['linux']
        with self.assertRaises(ValueError):
            matrix.plan(args, SHA)

    def test_linux_cli_does_not_request_a_standalone_windows_package_producer(self):
        args = SimpleNamespace(base=None, case=None, platform=None, job=['cli', 'native-5'])
        self.assertEqual(matrix.plan(args, SHA), {'linux': ('cli',), 'windows': ('native-5',)})
        args.platform = ['windows']
        with self.assertRaises(ValueError):
            matrix.plan(args, SHA)

    def test_mac_uses_batch_mode_and_an_immutable_harness(self):
        cfg = dict(host='mac-test', repo='/test/source cache', root='/test/local', python='/test/python')
        run, fetch = matrix.mac_command(cfg, Path('/test/run'), SHA, ('ios-kit',), None)
        self.assertIn('BatchMode=yes', run)
        self.assertIn(SHA, run[-1])
        self.assertIn("'/test/source cache'", run[-1])
        self.assertIn('ios-kit', run[-1])
        self.assertIn('run/report.json', fetch[-1])
        with self.assertRaises(ValueError):
            matrix.mac_command(dict(cfg, host='-Foption'), Path('run'), SHA, (), None)

    def test_platform_failure_does_not_replace_another_result(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            path = out/'result.json'
            path.write_text(json.dumps(report()))
            args = ({}, out, SHA, WORKFLOW, None, path, [])
            self.assertEqual(matrix.run_one('linux', ('fast',), *args)['status'], 'fail')
            self.assertEqual(matrix.run_one('macos', ('fast',), *args)['status'], 'incomplete')

    def test_missing_skipped_or_foreign_evidence_is_never_green(self):
        doc = report()
        doc['jobs'][0]['status'] = 'pass'
        self.assertEqual(summarize(doc)['status'], 'incomplete')
        doc['jobs'][0]['steps'][0].update(status='pass', exit_code=0)
        self.assertEqual(summarize(doc)['status'], 'pass')
        self.assertEqual(summarize(dict(doc, completed=False))['status'], 'incomplete')
        self.assertEqual(summarize(dict(doc, jobs=[]))['status'], 'incomplete')
        with patch.dict(doc['jobs'][0]['steps'][0], status='local'):
            self.assertEqual(summarize(doc)['status'], 'incomplete')
        for error in (dict(exit_code=1), dict(body_sha256=''), dict(log_sha256='short')):
            with patch.dict(doc['jobs'][0]['steps'][0], error):
                self.assertEqual(summarize(doc)['status'], 'incomplete')
        with patch.dict(doc['jobs'][0]['steps'][0], heavy_wait_seconds=1.25):
            self.assertEqual(summarize(doc)['queue_seconds'], {'fast': 1.25})
            self.assertEqual(summarize(doc)['check_seconds'], {'fast': 0.75})
        for change in (dict(commit='c'*40), dict(workflow_sha256='c'*64),
                       dict(platform='different'), dict(jobs=doc['jobs']*2)):
            with self.assertRaises(ValueError):
                summarize(dict(doc, **change))

    def test_windows_repeats_require_all_selected_cases(self):
        focus = dict(cases=['module:test_example', 'cli:example::test'], repeat=2, related=False)
        records = [dict(kind=kind, modules=['test_example'] if kind == 'python' else [],
                        names=['example::test'] if kind == 'cli' else ['test_example.A.test_a'],
                        group=0, attempt=i, passed=True)
                   for i in [1, 2] for kind in ['cli', 'python']]
        self.assertTrue(matrix.confirmed_cases(records, focus))
        self.assertFalse(matrix.confirmed_cases(records[:-1], focus))
        for error in (dict(group=1), dict(attempt=2), dict(names=['other']), dict(passed=False)):
            with patch.dict(records[0], error):
                self.assertFalse(matrix.confirmed_cases(records, focus))

    def test_imported_windows_result_also_needs_an_exact_exit_and_rollback(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)/'w-fixture'
            folder.mkdir()
            doc = dict(report(), platform=matrix.LABEL['windows'],
                       jobs=[dict(id='survival', status='pass', body_sha256='1'*64,
                                  log_sha256='2'*64, exit_code=0)])
            path = folder/'matrix.json'
            path.write_text(json.dumps(doc))
            args = ('windows', ('survival',), {}, folder, SHA, WORKFLOW, None, path, [])
            request = dict(id=folder.name, mode='matrix', sha=SHA)
            state = dict(state='Ready', result=0, exit=0, cargo=False)
            (folder/'request.json').write_text(json.dumps(request))
            (folder/'state.json').write_text(json.dumps(state))
            (folder/'host-exit').write_text('0')
            self.assertEqual(matrix.run_one(*args)['status'], 'incomplete')
            (folder/'rolled-back').write_text('2026-01-01T01:00:00Z')
            self.assertEqual(matrix.run_one(*args)['status'], 'pass')
            for change in (dict(state='Running'), dict(result=1), dict(exit=2), dict(cargo=True)):
                (folder/'state.json').write_text(json.dumps(dict(state, **change)))
                self.assertEqual(matrix.run_one(*args)['status'], 'incomplete')
            doc['jobs'][0].update(status='fail', exit_code=1)
            path.write_text(json.dumps(doc))
            self.assertEqual(matrix.run_one(*args)['status'], 'fail')

    def test_rerun_must_execute_identical_step_later_and_preserve_both_results(self):
        doc = report()
        retry = copy.deepcopy(doc)
        row = retry['jobs'][0]['steps'][0]
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)/'report.json'
            log = path.with_suffix('.log')
            log.write_bytes(b'passed')
            row.update(status='pass', exit_code=0, started_at=5, log=log.name,
                       log_sha256=hashlib.sha256(log.read_bytes()).hexdigest())
            path.write_text(json.dumps(retry))
            result = summarize(doc, [path])
            self.assertEqual(result['recovered'], ['fast'])
            self.assertEqual(result['check_seconds'], {'fast': 2})
            self.assertFalse(result['passed'])
            self.assertEqual(doc['jobs'][0]['status'], 'fail')
            for invalid in (dict(started_at=1), dict(body_sha256='3'*64),
                            dict(execution_started=False), dict(directory='other')):
                with patch.dict(row, invalid), self.assertRaises(ValueError):
                    path.write_text(json.dumps(retry))
                    summarize(doc, [path])
            path.write_text(json.dumps(retry))
            log.write_bytes(b'replaced')
            with self.assertRaises(ValueError):
                summarize(doc, [path])


class KernelGuest(unittest.TestCase):
    def test_guest_requires_a_single_confirmed_exit(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)/'status'
            self.assertEqual(kernel.guest_exit(path, 8), 8)
            with self.assertRaises(RuntimeError):
                kernel.guest_exit(path, 0)
            for content in ('', 'exit=1\nexit=0', 'exit=256', 'exit=-1', '0'):
                path.write_text(content)
                with self.assertRaises(RuntimeError):
                    kernel.guest_exit(path, 0)
            for code in (0, 1, 125):
                path.write_bytes(f'exit={code}\r\n'.encode())
                self.assertEqual(kernel.guest_exit(path, 0), code)

    def test_installed_kernel_selection_fails_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for release in ('..', '../kernel', '', 'installed'):
                with self.assertRaises(ValueError):
                    kernel.resolve_release(release, root)
            for name in ('7.1', '7.2'):
                (root/name).mkdir()
                (root/name/'pkgbase').write_text('linux\n')
                (root/name/'vmlinuz').touch()
                if name == '7.1':
                    self.assertEqual(kernel.resolve_release('installed', root), name)
            with self.assertRaises(ValueError):
                kernel.resolve_release('installed', root)

    def test_only_process_sensitive_steps_move(self):
        for job, name in [('focus', 'Exact local diagnostics'), ('quick', 'Root Rust tests'),
                          ('cli', 'Keyless latest Qwen'), ('cli', 'CLI Python integration'),
                          ('client-native-linux', 'Tauri tests')]:
            self.assertTrue(kernel.executable_step(job, dict(name=name)))
        for job in ('fast', 'cli', 'arch-package', 'relay'):
            self.assertFalse(kernel.executable_step(job, dict(name='Build dependencies')))


class MacGuest(unittest.TestCase):
    def test_guest_requires_exact_cli_or_reviewed_ios(self):
        focus = dict(cases=['cli:test::foo'], related=False, repeat=1)
        name, checks = mac.plan({}, json.dumps(focus))
        self.assertEqual(name, 'focus')
        self.assertIn('release_focus.py', checks[0][2])
        for change in (dict(related=True), dict(repeat=0), dict(cases=['module:test_ci_local'])):
            with self.assertRaises(ValueError):
                mac.plan({}, json.dumps(dict(focus, **change)))
        import yaml
        workflow = yaml.safe_load((CI.parents[1]/mac.WORKFLOW).read_bytes())
        self.assertEqual(mac.plan(workflow, None)[0], 'ios-kit')
        steps = workflow['jobs']['ios']['steps']
        swift = next(s for s in steps if s.get('name') == 'ZerusKit tests')
        for key, value in [('run', 'true'), ('env', {'X': 'Y'}), ('if', 'false')]:
            with patch.dict(swift, {key: value}), self.assertRaises(ValueError):
                mac.plan(workflow, None)

    def test_zero_tests_or_missing_repeat_is_inconclusive(self):
        with tempfile.TemporaryDirectory() as tmp:
            log = Path(tmp)/'step.log'
            log.write_text('Executed 0 tests\n')
            self.assertFalse(mac.verified_tests(log, None))
            log.write_text('Executed 10 tests, with 0 failures\n')
            self.assertTrue(mac.verified_tests(log, None))
            request = json.dumps(dict(cases=['cli:one'], repeat=2))
            record = dict(kind='cli', passed=True, names=['one'])
            for attempt in (1, 2):
                with log.open('a') as out:
                    print('ZERUS_FOCUS=' + json.dumps(dict(record, attempt=attempt)), file=out)
                self.assertEqual(mac.verified_tests(log, request), attempt == 2)

    def test_only_verified_guest_adapter_receives_offline_request(self):
        cfg = dict(root='/root', repo='/repo', python='/python', host='fixture', use_guest=True)
        run, _ = matrix.mac_command(cfg, Path('receipt'), SHA, ('ios-kit',), None)
        self.assertIn('Guest adapter mismatch', run[-1])
        self.assertIn('local_mac_guest.py', run[-1])
        self.assertNotIn('tar xf', run[-1])
        self.assertIn('.heavy.lock', run[-1])
        with self.assertRaises(ValueError):
            matrix.mac_command(cfg, Path('receipt'), SHA, ('cli-macos-debug',), None)
        doc = dict(report(), guest='fixture', platform=matrix.LABEL['macos'])
        args = (doc, 'macos', ('fast',), SHA, WORKFLOW)
        self.assertIn('guest', matrix.summarize(*args)['missing'])
        doc['rolled_back'] = True
        self.assertNotIn('guest', matrix.summarize(*args)['missing'])


class DisposableGuest(unittest.TestCase):
    def test_exact_native_cases_request_a_real_windows_desktop(self):
        for case in ('cli:desktop::notifications::fixture', 'cli:platform::windows::test', 'tauri:one'):
            self.assertTrue(matrix.needs_desktop(['cli:unrelated', case]))
        self.assertFalse(matrix.needs_desktop(['cli:other::test', 'module:test_ci_local_windows']))

    def test_shell_retains_the_independent_tests_and_honest_exit(self):
        original = (CI/'windows-next-shell.sh').read_text()
        command = shlex.split(guest.local_shell(original))
        self.assertEqual(command[:2], ['bash', '-c'])
        self.assertEqual(command[3:], ['scripts/ci/windows-next-shell.sh'])
        body = command[2]
        for required in ('windows_frontend_auth.py -v', 'windows_notification_registration.py',
                         'watchdog_exit', 'exit "$native_status"'):
            self.assertIn(required, body)
        for excluded in ('windows-frontend-adversary', 'windows-shell-loader', 'GITHUB_ACTIONS'):
            self.assertNotIn(excluded, body)
        with self.assertRaises(ValueError):
            guest.local_shell(original + 'true\n')

    def test_desktop_proof_binds_the_worker_to_the_requested_session(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)/'fixture'
            folder.mkdir()
            request = dict(id='fixture', mode='matrix', sha=SHA)
            (folder/'request.json').write_text(json.dumps(request))
            (folder/'state.json').write_text(json.dumps(dict(state='Ready', result=0, exit=0, cargo=False)))
            (folder/'rolled-back').write_text('done')
            (folder/'host-exit').write_text('0')
            args = (folder/'matrix.json', SHA, None, 0, ['native-9'])
            with self.assertRaises(ValueError):
                matrix.windows_receipt(*args)
            (folder/'request.json').write_text(json.dumps(dict(request, interactive=True)))
            (folder/'desktop.json').write_text(json.dumps(dict(id='fixture', interactive=True, session=1)))
            for line in ('', 'Verified limited desktop 0 for fixture', 'Verified limited desktop 1 for other'):
                (folder/'run.log').write_text(line)
                with self.assertRaises(ValueError):
                    matrix.windows_receipt(*args)
            (folder/'run.log').write_bytes(b'Verified limited desktop 1 for fixture\r\n')
            self.assertEqual(matrix.windows_receipt(*args), 0)

    def test_core_runs_without_borrowing_a_hosted_runner_identity(self):
        source = (CI/'client-native.sh').read_text()
        body = guest.local_core(source)
        self.assertIn('crates/presence-sampler/Cargo.toml', body)
        self.assertIn('client/core/Cargo.toml --no-fail-fast', body)
        self.assertNotIn('GITHUB_ACTIONS', body)
        self.assertNotIn('windows-frontend-adversary', body)
        with self.assertRaises(ValueError):
            guest.local_core(source.replace('--no-fail-fast', '--other'))

    def test_missing_guest_or_worker_proof_is_rejected(self):
        req = dict(mode='matrix', sha=SHA, id='fixture', worker='fixture\\zerusworker',
                   disposable=True, checkout='source')
        guest.validate(req, 'source', req['worker'], SHA)
        guest.validate(dict(req, checks=['rust-12', 'native-5']), 'source', req['worker'], SHA)
        for bad in ([], ['survival'], ['native-5', 'native-5'], ['rust-9'], 'all'):
            with self.assertRaises(ValueError):
                guest.validate(dict(req, checks=bad), 'source', req['worker'], SHA)
        for key, value in (('mode', 'smoke'), ('disposable', False), ('checkout','other'),
                           ('sha', 'f'*40), ('worker', 'fixture\\administrator'), ('id','../other')):
            with self.assertRaises(ValueError):
                guest.validate(dict(req, **{key:value}), 'source', req['worker'], SHA)

    def test_selected_native_checks_do_not_repeat_packaging(self):
        suite = guest.Suite.__new__(guest.Suite)
        suite.requested = ['rust-12', 'native-5']
        suite.report = dict(jobs=[])
        with patch.object(suite, 'desktop') as packages, patch.object(suite, 'save'), \
                patch.object(suite, 'step') as step:
            suite.run()
            packages.assert_not_called()
            self.assertEqual([c.args[0] for c in step.call_args_list], suite.requested)
            self.assertEqual(step.call_args_list[0].kwargs['timeout'], 7200)
        self.assertEqual(guest.INDEPENDENT, matrix.JOBS['windows'][-len(guest.INDEPENDENT):])

    def test_package_consumer_refuses_missing_and_replaced_producers(self):
        with tempfile.TemporaryDirectory() as tmp:
            suite = guest.Suite.__new__(guest.Suite)
            suite.folder = Path(tmp)
            payload = suite.folder/'package.zip'
            payload.write_bytes(b'original')
            suite.report = dict(jobs=[], artifacts={'zip': {str(payload): guest.digest(payload)}})
            suite.ok = set()
            with patch.object(guest.subprocess, 'run') as command:
                suite.step('install', body='sh', needs=('zip',))
                self.assertEqual(suite.report['jobs'][-1]['status'], 'not run')
                suite.ok.add('zip')
                payload.write_bytes(b'changed')
                suite.step('install', body='sh', needs=('zip',))
                self.assertEqual(suite.report['jobs'][-1]['status'], 'fail')
                command.assert_not_called()
