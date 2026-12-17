"""Stable diagnostics must never count as hosted qualification or sign anything."""
import base64
import contextlib
import copy
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
CI = ROOT / 'scripts/ci'
with patch.object(sys, 'path', [str(CI), *sys.path]):
    import release
    import release_cases as cases
    import release_focus as focus
    import release_state as state

SOURCE = 'a' * 40
JOB = 'verify / CLI Rust tests (macos-15)'
RUST = 'worker::tests::pending'
CASE = 'test_clock.Clock.test_once'
RESULT = 'test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 8 filtered out;'
EXAMPLE = ['     Running unittests src/main.rs (target/debug/build/hgs/abc/out/hgs-abc)',
           'test ' + RUST + ' ... FAILED', RESULT]


def run(number=1, **changes):
    repo = {'full_name': 'ufna/zerus'}
    return dict(id=number, head_sha=SOURCE, run_attempt=1, status='completed', conclusion='failure',
                event='workflow_dispatch', path='.github/workflows/release.yml',
                head_branch='main', repository=repo, head_repository=repo) | changes


def job(index, **changes):
    return dict(id=index, name=JOB, run_id=1, run_attempt=1, head_sha=SOURCE,
                conclusion='failure', status='completed', steps=[]) | changes


class Cases(unittest.TestCase):
    def test_only_exact_methods_and_allowed_fields_leave_the_log(self):
        lines = [
            'FAIL: test_once (test_clock.Clock.test_once) (arg=private)',
            'private transcript content', 'FAILED (failures=1)',
            'ZERUS_CASE_TIME=["test_clock.Clock.test_once",1.25]',
            'ZERUS_NATIVE_DIAGNOSTIC={"event":"end","id":"test_clock.Clock.test_once","elapsed":0.5}',
            'ZERUS_CASE_TIME=["bad-id",8]', *EXAMPLE]
        result = cases.observations(JOB, lines)
        self.assertTrue(result['complete'])
        self.assertEqual(result['seconds'][CASE], [1.25, 0.5])
        self.assertNotIn('private', repr(result))
        self.assertEqual([x['name'] for x in result['cases']], [RUST, CASE])

    def test_unmatched_summaries_and_duplicate_cases_remain_visible(self):
        for text in (EXAMPLE[:-1], [RESULT], EXAMPLE + [RESULT], ['test_once (test_clock.Clock.test_once) ... FAIL']):
            self.assertFalse(cases.observations(JOB, text)['complete'])
        self.assertFalse(cases.observations(JOB, EXAMPLE * 2)['cases'][0]['runnable'])
        self.assertFalse(cases.observations('verify / macOS latest real-agent contracts', EXAMPLE)['cases'][0]['runnable'])

    def test_cargo_paths_and_package_boundaries(self):
        for path, target in [('target/debug/deps/zerus_client_core-deadbeef', 'core'),
                             ('target/debug/build/zerus-client/ff/out/zerus_client_lib-ff', 'tauri'),
                             (r'target\debug\deps\hgs-0123.exe', 'cli'),
                             ('target/debug/deps/outer-0', 'unknown')]:
            records = [f'Running unittests src/lib.rs ({path})', *EXAMPLE[1:]]
            self.assertEqual(cases.observations(JOB, records)['cases'][0]['kind'], target)
        self.assertEqual(cases.observations('Stable source recipe / source', EXAMPLE)['cases'][0]['kind'], 'arch-cli')

    def test_lines_are_bounded_and_do_not_parse_a_suffix_of_an_oversize_line(self):
        wire = io.BytesIO(b'x' * 65537 + b'test foo ... FAILED\n2026-01-02T03:04:05.001Z \x1b[1mok\x1b[0m\n')
        self.assertEqual(list(cases.lines(wire)), ['', 'ok'])
        with patch.object(cases, 'MAX_LOG', 1), self.assertRaises(ValueError):
            list(cases.lines(io.BytesIO(b'xx')))

    def test_fixture_delta_includes_old_and_new_literal_and_indirect_users(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            def git(*args):
                return subprocess.check_output(['git', '-C', tmp, *args], text=True).strip()
            def commit():
                git('add', 'tests')
                git('-c', 'user.name=CI', '-c', 'user.email=ci@example.invalid',
                    'commit', '-qm', 'Fixture')
                return git('rev-parse', 'HEAD')
            git('init', '-q')
            tests = root / 'tests'
            tests.mkdir()
            (tests / 'test_helper.py').write_text('pass')
            (tests / 'shared.py').write_text("path = 'test_helper.py'")
            (tests / 'test_indirect.py').write_text('import shared')
            (tests / 'test_separate.py').write_text('pass')
            before = commit()
            (tests / 'test_helper.py').write_text('def setup(): pass')
            after = commit()
            self.assertEqual(cases.changed_tests(root, before, after), ['test_helper', 'test_indirect'])


class Focus(unittest.TestCase):
    def test_no_log_strings_become_commands(self):
        for bad in ([], ['cli:--ignored'], ['cli:one;exit'], ['python:test_x.X.do'],
                    ['module:../test_x'], ['cli:a', 'cli:a'], ['python:test_x.X.test_$(id)'],
                    ['tauri:' + 'x'*400]):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                focus.selection(dict(cases=bad, repeat=1, related=False))
        with self.assertRaises(ValueError):
            focus.selection(dict(cases=['cli:aa'], repeat=True, related=True))

    def test_zero_skipped_other_duplicate_and_nested_success_do_not_pass(self):
        success = 'test ' + RUST + ' ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored;'
        for output in ('', success.replace('... ok', '... ignored'), success.replace('pending', 'other'),
                       success + '\n' + success, success + '\n' + RESULT):
            with patch.object(focus, 'output', return_value=output), self.assertRaises(ValueError):
                focus.rust('cli', [RUST], False)
        with patch.object(focus, 'output', return_value=success):
            self.assertEqual(focus.rust('cli', [RUST], False), [RUST])

    def test_core_integration_cases_preserve_the_target_in_receipts(self):
        names = ['source_legacy::example', 'another::example']
        data = dict(cases=['core-test:' + name for name in names], repeat=1, related=False)
        self.assertEqual(focus.selection(data)['core-test'], names)
        success = 'test example ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored;'
        with patch.object(focus, 'output', return_value=success) as call:
            self.assertEqual(focus.rust('core-test', names, False), names)
            self.assertEqual([item.args[0][-5:] for item in call.call_args_list], [
                ['--test', target, '--', '--exact', 'example'] for target in ['source_legacy', 'another']])
        for bad in ['core-test:target', 'core-test:../bad::name', 'core-test:--all::test']:
            with self.assertRaises(ValueError):
                focus.selection(dict(data, cases=[bad]))

    def test_controller_cases_avoid_cli_builds_but_mixed_cases_keep_dependencies(self):
        pure = 'test_ci_local_windows.WorkflowBodies.test_private_python_decodes_utf8_cli_error_output'
        with contextlib.chdir(ROOT), patch.object(focus, 'output', return_value=json.dumps([pure])) as call:
            self.assertEqual(focus.execute(dict(cases=['python:' + pure], repeat=1, related=False)), 0)
        self.assertEqual(call.call_count, 1)
        self.assertIn('unittest', call.call_args.args[0])
        self.assertFalse(focus.debug_prerequisites({'module': ['test_ci_local_windows']}))
        unknown = focus.debug_prerequisites({'python': [pure], 'module': ['test_new_integration']})
        self.assertIn('hgs', unknown)
        self.assertIn('fake_agent', unknown)
        self.assertIn('task_phone_cache', focus.debug_prerequisites({'module': ['test_task_exchange']}))
        self.assertIn('hgs', focus.debug_prerequisites({'tauri': ['a'], 'python': [pure]}))

    def test_related_rust_module_uses_exact_names_and_keeps_mandatory_case(self):
        neighbor = 'worker::tests::ready'
        listing = f'{neighbor}: test\nother::tests::ready: test\n'
        result = (f'test {neighbor} ... ok\ntest {RUST} ... ok\n'
                  'test result: ok. 2 passed; 0 failed; 0 ignored;')
        with patch.object(focus, 'output', side_effect=[listing, '', result]) as call:
            focus.rust('cli', [RUST], True)
        self.assertEqual(call.call_args.args[0][-3:], ['--exact', RUST, neighbor])

    def test_earlier_failure_survives_a_later_green_repetition(self):
        with patch.object(focus, 'rust', side_effect=[ValueError('first'), [RUST]]), \
                patch.dict(os.environ), contextlib.redirect_stderr(io.StringIO()), \
                contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(focus.execute(dict(cases=['cli:' + RUST], repeat=2, related=False)), 1)

    def test_python_loader_requires_actual_unskipped_exact_tests(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root/'tests').mkdir()
            (root/'tests/test_clock.py').write_text(
                "import unittest\nclass Clock(unittest.TestCase):\n"
                "    def test_once(self): pass\n    @unittest.skip('control')\n"
                "    def test_skipped(self): pass\n")
            for name in ('test_once', 'test_skipped', 'test_missing'):
                proc = subprocess.run([sys.executable, '-B', str(CI/'release_focus.py'), 'unittest',
                                       'test_clock', 'exact', 'test_clock.Clock.' + name],
                                      cwd=root, capture_output=True, timeout=15)
                self.assertEqual(proc.returncode == 0, name == 'test_once', proc.stderr)
            with (root/'tests/test_clock.py').open('a') as source:
                source.write("    def test_sibling(self): pass\n"
                             "class Other(unittest.TestCase):\n    def test_other(self): assert False\n")
            for args, ids in [([], [CASE, 'test_clock.Clock.test_sibling']),
                              (['--reverse'], ['test_clock.Clock.test_sibling', CASE])]:
                result = subprocess.check_output([sys.executable, '-B', str(CI/'release_focus.py'),
                                                  'unittest', 'test_clock', 'class', CASE, *args],
                                                 cwd=root, timeout=15, stderr=subprocess.PIPE)
                self.assertEqual(json.loads(result), ids)

    def test_follow_accepts_one_commit_and_refuses_branch_changes_and_merges(self):
        fix = 'c' * 40
        branch = 'refs/heads/fix'
        for observed, parents in [(branch, [SOURCE]), ('refs/heads/other', [SOURCE]),
                                  (branch, [SOURCE, 'd' * 40]), (branch, ['d' * 40])]:
            with patch.object(release, 'git', side_effect=[
                    branch, SOURCE, observed, fix, ' '.join([fix, *parents])]):
                if observed == branch and parents == [SOURCE]:
                    self.assertEqual(release.next_commit(60), fix)
                else:
                    with self.assertRaises(ValueError):
                        release.next_commit(60)

    def test_only_consecutive_successes_in_the_same_private_target_reuse_mtimes(self):
        with patch.object(sys, 'path', [str(CI), *sys.path]):
            linux = state.helper(CI / 'local-linux.py')
        with tempfile.TemporaryDirectory() as tmp, tempfile.TemporaryFile() as lock:
            root = Path(tmp)
            checkout, target = root/'source', root/'target'
            target.mkdir()
            (checkout/'.git').mkdir(parents=True)
            head = checkout/'.git/HEAD'
            head.write_text(SOURCE)
            external = root/'external'
            external.touch()
            if os.name == 'posix':
                (checkout/'link').symlink_to(external)
            untouched = external.stat().st_mtime_ns
            src = checkout/'src'
            src.touch()
            report = dict(commit=SOURCE, runner_sha256='runner', diagnostic_only=True)
            start = lambda: linux.prepare_focus_source(checkout, lock, target, report)
            receipt = start()
            self.assertFalse(report['same_source_mtimes'])
            lock.write(json.dumps(receipt).encode())
            for path in (src, head):
                os.utime(path, (12345, 12345))
            self.assertEqual(start(), receipt)
            self.assertTrue(report['same_source_mtimes'])
            self.assertEqual(external.stat().st_mtime_ns, untouched)
            for path in (src, head):
                self.assertAlmostEqual(path.stat().st_mtime_ns, receipt['timestamp'], delta=1000)
            start()  # No success written after the previous invocation.
            self.assertFalse(report['same_source_mtimes'])
            for key in ('commit', 'runner_sha256'):
                lock.write(json.dumps(receipt).encode())
                with patch.dict(report, {key: 'b' * 40}):
                    start()
                    self.assertFalse(report['same_source_mtimes'])
            lock.write(json.dumps(receipt).encode())
            target = root
            start()
            self.assertFalse(report['same_source_mtimes'])
            report['diagnostic_only'] = False
            self.assertIsNone(start())

    def test_job_selection_retains_outstanding_other_platform_and_unknowns(self):
        data = dict(state='failure', source=SOURCE, run=1, omitted=0, failures=[
            dict(id=1, platform='macos', cases=cases.observations(JOB, EXAMPLE)['cases']),
            dict(id=2, platform='windows', cases=[], reason='no method'),
            dict(id=3, platform='macos', cases=[], reason='build')])
        selected, missing = release.select([data], 'macos', SOURCE, [], True, 2)
        self.assertEqual(selected, dict(cases=['cli:' + RUST], repeat=2, related=True))
        self.assertEqual([x['job'] for x in missing], [2, 3])

    def test_no_raw_command_payload_reaches_the_private_shell(self):
        with patch.object(sys, 'path', [str(CI), *sys.path]):
            linux = state.helper(CI / 'local-linux.py')
        report = {}
        payload = '$(touch ./bad)'
        linux.focus_plan(report, payload, windows=True)
        body = report['jobs'][0]['steps'][0]['body']
        self.assertEqual(body, 'python -B scripts/ci/release_focus.py ' + base64.b64encode(payload.encode()).decode())
        self.assertTrue(report['diagnostic_only'])
        with self.assertRaises(ValueError):
            linux.focus_plan({}, '')

    def test_partial_run_and_missing_history_keep_the_primary_selection(self):
        data = dict(state='cancelled', source=SOURCE, run=1, omitted=0, failures=[
            dict(id=1, platform='linux', cases=[dict(runnable=True, kind='python', name=CASE)])])
        with patch.object(release, 'changed_tests', side_effect=ValueError('too broad')):
            selected, missing = release.select([data], 'linux', SOURCE, [], True, 1)
        self.assertEqual(selected['cases'], ['python:' + CASE])
        self.assertEqual(len(missing), 2)


class Evidence(unittest.TestCase):
    def test_preflight_observes_newly_started_verification_before_printing_a_pin(self):
        api, checks, overlap = (unittest.mock.Mock() for _ in range(3))
        checks.source.return_value = overlap.latest_main.return_value = SOURCE
        checks.main.return_value = 0
        api.get.side_effect = release.urllib.error.HTTPError('', 404, '', {}, None)
        busy = dict(source=SOURCE, next='wait', run=7)
        with patch.object(release, 'helper', side_effect=[checks, overlap]), \
                patch.object(release, 'versions', return_value=('1.0.0', '0.5.0', 4)), \
                patch.object(release, 'existing', side_effect=[None, busy]):
            self.assertEqual(release.prepare(api), busy)
            checks.main.assert_called_once_with(announce=False)

    def test_different_run_attempt_and_untrusted_sources_rejected(self):
        for changes in (dict(head_branch='pr'), dict(event='pull_request'), dict(head_repository={}),
                        dict(head_sha='main'), dict(run_attempt=0), dict(path='.github/workflows/ci.yml')):
            with self.assertRaises(ValueError):
                state.identity(run(**changes), 'release')
        for jobs in ([job(1), job(1)], [job(1, run_attempt=2)], [job(1, run_id=9)],
                     [job(1, head_sha='c'*40)]):
            api = unittest.mock.Mock()
            api.jobs.return_value = jobs
            with self.assertRaises(ValueError):
                state.attempt(api, run(), 'release')

    def test_same_commit_conflict_only_across_real_attempts(self):
        api = unittest.mock.Mock()
        api.runs.return_value = [run(run_attempt=2)]
        api.jobs.side_effect = lambda n, a: [job(a, run_attempt=a, conclusion='success' if a == 2 else 'failure')]
        for result, conflicts in [('ok', 1), ('ignored', 0)]:
            api.cases.side_effect = lambda j, name: cases.observations(name, EXAMPLE if j == 1 else [
                EXAMPLE[0], f'test {RUST} ... {result}'])
            report = state.stability(api, 'release', 2)
            self.assertEqual(len(report['conflicts']), conflicts)
            self.assertEqual(report['failed'][0]['failures'], 1)

    def test_regression_uses_pin_instead_of_wrapper_commit(self):
        pin = 'b'*40
        entry = job(1, name='Select latest main regression', conclusion='success',
                    steps=[dict(name='Pin main regression source ' + pin, conclusion='success')])
        self.assertEqual(state.tested_source(run(), 'ci-regression', [entry]), pin)
        self.assertIsNone(state.tested_source(run(), 'ci-regression', [entry, entry]))

    def test_partial_qualification_and_publish_retry(self):
        api = unittest.mock.Mock()
        source = dict(run=1, state='failure', source=SOURCE, workflow='release', qualified=False)
        with patch.object(release, 'observe', return_value=source):
            self.assertEqual(release.resume(api, 1)['next'], 'diagnose')
        api.json.assert_not_called()
        source.update(qualified=True, state='success')
        artifact = dict(name='zerus-1.2.3-candidate', id=12, expired=False, digest='sha256:'+'1'*64,
                        workflow_run=dict(id=1, head_sha=SOURCE))
        publisher = dict(display_title='Publish Zerus 1.2.3 from candidate run 1', id=6, event='workflow_dispatch',
                         head_branch='main', head_repository={'full_name': 'ufna/zerus'},
                         status='completed', conclusion='failure')
        api.json.side_effect = lambda path: (dict(total_count=1, artifacts=[artifact])
                                            if 'artifacts' in path else dict(workflow_runs=[publisher]))
        with patch.object(release, 'observe', side_effect=lambda *a: copy.deepcopy(source)), \
                patch.object(release, 'versions', return_value=('1.2.3', '0.5.0', 4)), \
                patch.object(release, 'delivery', return_value=dict(state='draft')):
            retry = release.resume(api, 1)
            self.assertIn('candidate_run=1', retry['publisher_command'])
            self.assertNotIn('release.yml', retry['publisher_command'])
            publisher['status'] = 'in_progress'
            self.assertNotIn('publisher_command', release.resume(api, 1))
            publisher['status'] = 'completed'
            artifact['expired'] = True
            self.assertNotIn('publisher_command', release.resume(api, 1))

    def test_feed_and_release_digest_disagreement_refuses_success(self):
        api = unittest.mock.Mock()
        assets = [dict(name=name, digest='sha256:'+'1'*64, size=1, state='uploaded')
                  for name in ('release-info.json', 'SHA256SUMS', 'source', 'apk')]
        api.get.side_effect = lambda path: (dict(sha=SOURCE) if path.startswith('commits/') else [
            dict(tag_name='android-v0.5.0', prerelease=False, draft=False, assets=assets, id=22)])
        feed = dict(platform='android', channel='stable', versionName='0.5.0', versionCode=4, sourceCommit=SOURCE,
                    releaseId=22, artifacts=[dict(name=name, size=1, sha256='1'*64) for name in ('apk', 'source')])
        with patch.object(release, 'catalog', return_value=feed):
            self.assertEqual(release.delivery(api, 'android', SOURCE, '0.5.0', 4)['catalog'], 2)
            feed['artifacts'][0]['sha256'] = '2'*64
            with self.assertRaises(ValueError):
                release.delivery(api, 'android', SOURCE, '0.5.0', 4)
class Scheduling(unittest.TestCase):
    def test_short_mac_checks_wait_for_fast_but_do_not_inherit_its_failure(self):
        import yaml
        jobs = yaml.load((ROOT/'.github/workflows/checks.yml').read_text(), Loader=yaml.BaseLoader)['jobs']
        for key in ('cli-parallel', 'cli-macos-debug', 'cli-macos-core'):
            self.assertEqual(jobs[key]['env']['CARGO_PROFILE_TEST_DEBUG'], '0')
        for key in ('connector-macos', 'ios', 'clippy-macos'):
            self.assertEqual(jobs[key]['needs'], ['source', 'fast'])
            self.assertIn('!cancelled()', jobs[key]['if'])
            self.assertIn("needs.source.result == 'success'", jobs[key]['if'])
            self.assertNotIn('needs.fast.result', jobs[key]['if'])
        for key in ('cli-parallel', 'cli-macos-debug'):
            self.assertEqual(jobs[key]['needs'], 'source')
            self.assertLess(list(jobs).index(key), list(jobs).index('fast'))

    def test_arch_prebuild_never_runs_another_suite_early_or_masks_failure(self):
        if os.name == 'nt':
            self.skipTest('Arch makepkg only')
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cargo = root / 'cargo'
            cargo.write_text("""#!/usr/bin/env python3
from pathlib import Path
import os,sys,time
args=sys.argv[1:]
assert args[:3]==['test','--frozen','--release']
suite='cli' if '--manifest-path' not in args else ('tauri' if '--features' in args else 'connector')
if suite=='tauri':
    assert os.environ['HGS_TEST_BIN'].endswith('/release/hgs')
mode='compile' if '--no-run' in args else 'test'
name=mode+'-'+suite
if mode=='compile': time.sleep(.05)
with open('calls','a') as f: print(name,file=f)
if mode=='test':
    print('running 3 tests',flush=True)
    if os.environ['OVERLAP']=='1' and suite!='connector':
        deadline=time.monotonic()+3
        while len(Path('calls').read_text().splitlines())%2 and time.monotonic()<deadline:
            time.sleep(.01)
        assert len(Path('calls').read_text().splitlines())%2==0
if mode=='compile':
    time.sleep(.05)
    assert 'test-'+suite not in Path('calls').read_text()
if os.environ['FAULT']==name: sys.exit(1)
""")
            cargo.chmod(0o700)
            for overlap, fault in [(True, ''), (False, ''), (True, 'test-cli'),
                                   (True, 'compile-tauri'), (True, 'test-connector')]:
                with self.subTest(overlap=overlap, fault=fault):
                    (root/'calls').write_text('')
                    enabled = str(int(overlap))
                    env = dict(os.environ, PATH=tmp + os.pathsep + os.environ['PATH'],
                               CARGO_TARGET_DIR=tmp, ZERUS_PREBUILD_ARCH_TESTS=enabled,
                               OVERLAP=enabled, FAULT=fault)
                    proc = subprocess.run([sys.executable, '-B', str(CI/'arch_source_checks.py')],
                                          env=env, cwd=tmp, capture_output=True, timeout=15)
                    self.assertEqual(proc.returncode == 0, not fault, proc.stdout)
                    expected = ['test-cli', 'compile-tauri', 'test-tauri', 'compile-connector', 'test-connector']
                    if not overlap:
                        expected = expected[::2]
                    if fault in ('test-cli', 'compile-tauri'):
                        expected = expected[:2]
                    self.assertEqual((root/'calls').read_text().splitlines(), expected)

    def test_duplicated_claude_fixture_cases_stay_on_the_original_suite(self):
        with patch.object(sys, 'path', [str(ROOT/'tests'), *sys.path]):
            import test_busy_input_native as busy
            import test_clear_context_native as clear
            import test_clear_input_native as inputs
            import test_compact_context_native as compact
        loader = unittest.TestLoader()
        self.assertEqual(loader.loadTestsFromModule(compact).countTestCases(), 1)
        self.assertIn('test_native_clear_confirms_new_conversation_without_restarting_process',
                      loader.getTestCaseNames(clear.NativeClearContext))
        self.assertEqual(loader.getTestCaseNames(inputs.NativeClearInputClaude),
                         ['test_clear_input_discards_a_residue_and_claude_keeps_running'])
        self.assertIn('test_busy_tool_queue_80x24', loader.getTestCaseNames(busy.NativeBusyClaude))
        self.assertGreater(len(loader.getTestCaseNames(inputs.NativeClearInputCodex)), 1)

    def test_host_ios_preflight_uses_only_unmodified_build_and_swift_tests(self):
        import yaml
        mac = state.helper(CI / 'local-macos.py')
        with patch.object(sys, 'path', [str(CI), *sys.path]):
            mac.CI = state.helper(CI / 'local-linux.py')
        declaration = yaml.load((ROOT/'.github/workflows/checks.yml').read_text(), Loader=yaml.BaseLoader)['jobs']['ios']
        report = mac.ios_kit(declaration)
        self.assertEqual([s['name'] for s in report['steps']], ['Project task replica library', 'ZerusKit tests'])
        next(s for s in declaration['steps'] if s.get('name') == 'ZerusKit tests')['run'] += ' && xcode-select -p'
        self.assertFalse(mac.ios_kit(declaration)['steps'])

    def test_ordinary_python_worker_emits_exact_case_timing(self):
        driver = state.helper(CI / 'python-tests.py')
        name = 'test_ci_health.Report.test_missing_cache_data_is_not_counted_as_a_miss'
        _, log, failed, _ = driver.run((name, [name]))
        self.assertFalse(failed, log[-500:])
        result = cases.observations('CLI (ubuntu-24.04)', log.splitlines())
        self.assertEqual(len(result['seconds'][name]), 1)
        self.assertEqual(result['outcomes']['python', name], {'ok': 1})
