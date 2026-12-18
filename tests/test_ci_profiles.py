"""Behavioral coverage, delivery ordering and read-only iOS preflight controls."""
import base64
import contextlib
import importlib.util
import io
import json
import os
import re
from pathlib import Path
import subprocess
import tempfile
from types import SimpleNamespace
import unittest
import urllib.error
import urllib.parse
from unittest.mock import patch

import test_ci_security as security

field, inline_python, job, steps = security.field, security.inline_python, security.job, security.steps

ROOT = Path(__file__).resolve().parents[1]


def load(name):
    spec = importlib.util.spec_from_file_location(name.replace('-', '_'), ROOT / 'scripts/ci' / (name + '.py'))
    result = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(result)
    return result


coverage = load('select-coverage')
numbers = load('ios-ci-number')
asc = load('ios-testflight-preflight')


class Coverage(unittest.TestCase):
    pr = dict(RUN_LINUX='false', RUN_ARCH='false', RUN_MACOS='false', RUN_WINDOWS='false', RUN_IOS='false',
              FILTER_PR_PLATFORMS='true', EVENT_NAME='pull_request', FAST_ONLY='false')

    def test_small_prs_select_affected_suites_and_mixed_changes_take_the_union(self):
        for paths, expected in [
            (['docs/reference.md', 'README.md', 'client/README.md'], set()),
            (['client/src/i18n.ru.json', 'client/src/main.css', 'client/README.md'], coverage.DESKTOP),
            (['client/src/i18n.next-ru.json'], coverage.DESKTOP),
            (['client/src/i18n.ru.json', 'mobile/android/app/a.kt'], coverage.FULL),
            (['client/src/i18n.next-ru.json', 'client/src/bridge.ts'], coverage.FULL),
            (['client/src/ui/Activity.tsx', 'client/src/main.css'], {'client_frontend'}),
            (['mobile/android/app/a.kt'], {'android'}),
            (['mobile/ios/ZerusKit/a.swift'], {'ios'}),
            (['packaging/windows/setup.ps1'], {'windows'}),
            (['packaging/macos/zerus-setup'], {'macos'}),
            (['services/mobile/relay/src/store/requests.rs', 'services/mobile/relay/tests/contracts.rs'], {'relay'}),
            (['docs/a.md', 'mobile/android/build.gradle.kts', 'services/mobile/relay/src/db.rs',
              'client/src/store/read.ts'], {'android', 'relay', 'client_frontend'}),
            (['mobile/ios/ZerusKit/a.swift', 'mobile/android/app/a.kt'], {'ios', 'android'}),
            (['tray/src/A.cpp'], coverage.FULL - {'ios'}),
            (['tray/src/A.cpp', 'mobile/ios/A.swift'], coverage.FULL),
        ]:
            with self.subTest(paths=paths), patch.object(coverage, 'changed_paths', return_value=paths), \
                    patch.object(coverage, 'bridge_coverage', return_value=set()):
                flags = coverage.select(self.pr)
                self.assertEqual(flags.pop('pr_desktop'), expected in (coverage.DESKTOP, coverage.FULL))
                self.assertEqual({name.removeprefix('run_') for name, run in flags.items() if run}, expected)

    def test_shared_contracts_and_unknown_paths_require_the_entire_matrix(self):
        for path in [
            'src/state/input.rs', 'src/agent_guide/index.md', 'Cargo.lock', 'client/package-lock.json',
            'client/core/src/lib.rs', 'client/src-tauri/src/lib.rs', 'client/src/i18n.english.json',
            'client/src/bridge.ts', 'client/src/types.ts', 'client/src/main.tsx', 'client/src/ui/teams/NewTeam.tsx',
            'client/src/ui/teams/fixtures/lanes-view.json', 'tests/fixtures/mobile-v1.json',
            'mobile/android/app/src/test/resources/session-tag-contract.json', 'mobile/android/new.rs',
            'services/mobile/relay/src/protocol.rs', 'services/mobile/relay/src/voice_video.rs',
            'services/mobile/relay/src/lib.rs', 'services/mobile/relay/src/new.rs', 'services/mobile/relay/Cargo.toml',
            'services/mobile/connector/src/lib.rs', '.github/workflows/ci.yml', 'new-build-system/config',
            'docs/licenses/NOTICE.md', 'docs/../secret.md', 'docs//a.md', 'docs/./a.md', 'docs/a\nb.md',
            '/client/src/a.ts', r'docs/..\a.md', '', 'unknown.md',
        ]:
            with self.subTest(path=path):
                self.assertEqual(coverage.pr_coverage(['README.md', path]), coverage.FULL)
        self.assertEqual(coverage.pr_coverage([]), coverage.FULL)

    def test_relay_shortcut_is_limited_to_server_only_modules(self):
        lib = (ROOT / 'services/mobile/relay/src/lib.rs').read_text()
        for module in coverage.SERVER_MODULES:
            with self.subTest(module=module):
                cfg = 'all(test, feature = "server")' if module == 'test_backend' else 'feature = "server"'
                self.assertIn(f'#[cfg({cfg})]\nmod {module};', lib.replace('pub mod ', 'mod '))
                self.assertEqual(coverage.pr_coverage([f'services/mobile/relay/src/{module}.rs']), {'relay'})

    def test_rust_includes_must_never_look_like_isolated_client_or_server_files(self):
        prefixes = ('client/src/', 'mobile/android/', 'mobile/ios/', 'services/mobile/relay/', 'docs/')
        files = subprocess.check_output(['git', 'ls-files', '-z', '--', '*.rs'], cwd=ROOT)
        checked = set()
        for source in files.decode('utf-8').rstrip('\0').split('\0'):
            if source.startswith(prefixes):
                continue
            text = (ROOT / source).read_text(encoding='utf-8')
            for literal in re.findall(r'(?:include(?:_str|_bytes)?!\(\s*|#\[path\s*=\s*)"([^"]+)"', text):
                target = os.path.normpath(os.path.join(os.path.dirname(source), literal)).replace(os.sep, '/')
                # The relay suite itself runs the workspace integration tests.
                if source.startswith('services/mobile/workspace-tests/') and target.startswith('services/mobile/relay/'):
                    continue
                if target.startswith(prefixes):
                    checked.add(target)
                    desktop = source == 'client/src-tauri/src/native_text.rs' and target == 'client/src/i18n.ru.json'
                    self.assertEqual(coverage.affected(target), coverage.DESKTOP if desktop else coverage.FULL,
                                     (source, target))
        self.assertIn('client/src/ui/teams/NewTeam.tsx', checked)
        self.assertIn('client/src/i18n.ru.json', checked)

    def test_direct_tauri_bindings_and_their_deletion_get_full_coverage(self):
        with tempfile.TemporaryDirectory() as root:
            def git(*args):
                return subprocess.check_output(['git', '-C', root, *args], stderr=subprocess.DEVNULL).decode().strip()

            git('init', '-q')
            git('config', 'user.name', 'fixture')
            git('config', 'user.email', 'fixture@example.invalid')
            target = Path(root) / 'client/src/ui/Card.tsx'
            target.parent.mkdir(parents=True)
            commits = []
            for source in ('start', 'plain edit', 'import { invoke } from "@tauri-apps/api/core"', 'plain again'):
                target.write_text(source)
                git('add', '.')
                git('commit', '-qm', 'change')
                commits.append(git('rev-parse', 'HEAD'))
            with contextlib.chdir(root):
                for before, after, full in [(0, 1, False), (1, 2, True), (2, 3, True)]:
                    result = coverage.select(dict(self.pr, PR_BASE=commits[before], PR_HEAD=commits[after]))
                    self.assertTrue(result['run_client_frontend'])
                    self.assertEqual(all(result.values()), full)
                with patch.object(coverage, 'bridge_coverage', side_effect=OSError):
                    result = coverage.select(dict(self.pr, PR_BASE=commits[0], PR_HEAD=commits[1]))
                    self.assertTrue(all(result.values()))

    def test_only_known_perf_and_vitest_mocks_are_desktop_only(self):
        mock = 'Object.assign(window, { __TAURI_INTERNALS__: { invoke: () => null } });'
        binding = 'import { invoke } from "@tauri-apps/api/core";'
        with tempfile.TemporaryDirectory() as root:
            def git(*args):
                return subprocess.check_output(['git', '-C', root, *args], stderr=subprocess.DEVNULL).decode().strip()

            git('init', '-q')
            git('config', 'user.name', 'fixture')
            git('config', 'user.email', 'fixture@example.invalid')
            git('commit', '--allow-empty', '-qm', 'base')
            for name, source, full in [
                ('perf/preview.tsx', mock, False),
                ('ui/render.test.ts', 'vi.mock("@tauri-apps/api/core", () => ({}));', False),
                ('ui/production.tsx', mock, True),
                ('perf/live.ts', mock + '\n' + binding, True),
                ('perf/inline.ts', mock + 'window.__TAURI_INTERNALS__.invoke("send")', True),
                ('ui/live.test.ts', binding, True),
                ('ui/other.test.ts', 'const api = window.__TAURI_INTERNALS__', True),
                ('perf/binary.ts', mock + '\0', True),
            ]:
                path = Path(root) / 'client/src' / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(source)
                git('add', '.')
                git('commit', '-qm', 'case')
                env = dict(self.pr, PR_BASE=git('rev-parse', 'HEAD^'), PR_HEAD=git('rev-parse', 'HEAD'))
                with self.subTest(path=name), contextlib.chdir(root):
                    result = coverage.select(env)
                    self.assertTrue(result.pop('pr_desktop'))
                    self.assertEqual({key[4:] for key, enabled in result.items() if enabled},
                                     coverage.FULL if full else coverage.DESKTOP)

            with contextlib.chdir(root):
                with self.assertRaisesRegex(ValueError, 'Malformed'):
                    coverage.bridge_coverage(['client/src/perf/binary.ts'], env['PR_BASE'], env['PR_HEAD'])
                # A single matching line alone can exceed the inventory cap.
                with patch.object(coverage, 'INVENTORY_LIMIT', 32), self.assertRaisesRegex(ValueError, 'bounds'):
                    coverage.bridge_coverage(['client/src/perf/binary.ts'], env['PR_BASE'], env['PR_HEAD'])

    def test_pr_diff_uses_ancestry_and_both_sides_of_renames(self):
        with tempfile.TemporaryDirectory() as root:
            def git(*argv):
                return subprocess.check_output(['git', '-C', root, *argv], stderr=subprocess.DEVNULL).decode().strip()
            git('init', '-q')
            git('config', 'user.name', 'fixture')
            git('config', 'user.email', 'fixture@example.invalid')
            (Path(root) / 'docs').mkdir()
            (Path(root) / 'docs/a.md').write_text('fixture\n')
            git('add', '.'); git('commit', '-qm', 'base')
            base = git('rev-parse', 'HEAD')
            (Path(root) / 'src').mkdir()
            git('mv', 'docs/a.md', 'src/new.rs'); git('commit', '-qm', 'rename')
            head = git('rev-parse', 'HEAD')
            old = os.getcwd()
            try:
                os.chdir(root)
                paths = coverage.changed_paths(base, head)
            finally:
                os.chdir(old)
            self.assertEqual(set(paths), {'docs/a.md', 'src/new.rs'})
            self.assertEqual(coverage.pr_coverage(paths), coverage.FULL)

    def test_incomplete_or_ambiguous_git_diff_is_never_a_small_pr(self):
        env = dict(self.pr, PR_BASE='a' * 40, PR_HEAD='b' * 40)
        base = b'a' * 40
        for responses in [
            [base + b'\n' + b'b' * 40], [base, b'docs/file.md'], [base, b'docs/\xff.md\0'],
            [base, b'docs/a.md\0' * 10001], [base, b'docs/' + b'a' * coverage.INVENTORY_LIMIT + b'.md\0'],
        ]:
            def git(args, *, stdout, timeout):
                self.assertEqual(timeout, 30)
                stdout.write(responses.pop(0))
                return subprocess.CompletedProcess(args, 0)
            with patch.object(coverage.subprocess, 'run', side_effect=git):
                self.assertTrue(all(coverage.select(env).values()))
        for error in (ValueError('missing revisions'), OSError('unavailable'), subprocess.TimeoutExpired('git', 30)):
            with self.subTest(error=error), patch.object(coverage, 'changed_paths', side_effect=error):
                self.assertTrue(all(coverage.select(self.pr).values()))

    def test_explicit_matrix_requests_win_and_only_prs_can_use_paths(self):
        with patch.object(coverage, 'changed_paths', return_value=['docs/a.md']):
            for platform in coverage.PLATFORMS:
                chosen = coverage.select({**self.pr, 'RUN_' + platform.upper(): 'true'})
                self.assertTrue(chosen['run_' + platform])
        for invalid in ({'RUN_IOS': ''}, {'FAST_ONLY': ''}, {'FILTER_PR_PLATFORMS': '1'}, {'EVENT_NAME': 'push'}):
            with self.assertRaises(ValueError):
                coverage.select({**self.pr, **invalid})

    def test_regression_releases_and_manual_coverage_do_not_override_each_other(self):
        common = dict(self.pr, RUN_LINUX='true', RUN_ARCH='true', RUN_MACOS='true', FILTER_PR_PLATFORMS='false')
        with patch.object(coverage, 'changed_paths', side_effect=AssertionError):
            dev = coverage.select(dict(common, EVENT_NAME='workflow_run'))
            self.assertEqual({name for name, run in dev.items() if not run}, {'run_windows', 'run_ios'})
            for event in ('schedule', 'workflow_dispatch'):
                full = coverage.select(dict(common, EVENT_NAME=event, RUN_WINDOWS='true', RUN_IOS='true'))
                self.assertTrue(all(full.values()))
            manual = coverage.select(dict(common, EVENT_NAME='workflow_dispatch', RUN_MACOS='false', RUN_IOS='true'))
            self.assertEqual({name for name, run in manual.items() if not run}, {'run_macos', 'run_windows'})

    def test_only_a_main_push_can_run_fast_checks_alone_without_an_inventory(self):
        push = dict(self.pr, EVENT_NAME='push', GITHUB_REF='refs/heads/main', GITHUB_REPOSITORY='ufna/zerus',
                    FILTER_PR_PLATFORMS='false', FAST_ONLY='true')
        with patch.object(coverage, 'changed_paths', side_effect=AssertionError):
            self.assertFalse(any(coverage.select(push).values()))
            for invalid in ({'EVENT_NAME': 'schedule'}, {'EVENT_NAME': 'pull_request'}, {'EVENT_NAME': 'workflow_dispatch'},
                            {'GITHUB_REPOSITORY': 'example/zerus'}, {'GITHUB_REF': 'refs/heads/other'},
                            {'FILTER_PR_PLATFORMS': 'true'}, {'RUN_MACOS': 'true'}):
                with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                    coverage.select({**push, **invalid})

    def test_historical_five_flag_selector_cannot_narrow_full_or_requested_checks(self):
        checks = (ROOT / '.github/workflows/checks.yml').read_text()
        source = job(checks, 'source')
        expressions = dict(re.findall(r"(?m)^      (run_\w+): \$\{\{ (.+) \}\}$", source))
        self.assertEqual(set(expressions), {'run_' + name for name in coverage.FULL})
        # The old selector emitted only the platform flags. Even stale false
        # flags must never override an explicit request by a current caller.
        legacy = SimpleNamespace(**{'run_' + platform: 'false' for platform in coverage.PLATFORMS})
        for requested in (coverage.PLATFORMS, ('linux',), ()):
            inputs = SimpleNamespace(filter_pr_platforms=False, fast_only=False,
                                     **{'run_' + key: key in requested for key in coverage.PLATFORMS})
            for name in coverage.FULL:
                key = 'run_' + name
                condition = ('inputs.' + key if name in coverage.PLATFORMS
                             else '(!inputs.filter_pr_platforms && !inputs.fast_only)')
                expression = expressions[key]
                self.assertEqual(expression, condition + " && 'true' || steps.revision.outputs." + key)
                predicate = expression.replace('!', 'not ').replace('&&', 'and').replace('||', 'or')
                steps = SimpleNamespace(revision=SimpleNamespace(outputs=legacy))
                result = eval(predicate, {'__builtins__': {}}, {'inputs': inputs, 'steps': steps})
                with self.subTest(requested=requested, name=name):
                    self.assertEqual(result, str(name in coverage.COMPONENTS or name in requested).lower())

    def test_selector_outputs_drive_the_job_conditions_and_the_checked_in_gate(self):
        checks = (ROOT / '.github/workflows/checks.yml').read_text()
        review = job((ROOT / '.github/workflows/ci.yml').read_text(), 'review')
        gate = job(checks, 'gate')
        code = compile(inline_python(gate), 'suite-results', 'exec')
        source = job(checks, 'source')
        names = field(gate, 'needs').strip('[]').split(', ')
        self.assertIn('FAST_ONLY: ${{ inputs.fast_only }}', source)
        for platform in coverage.PLATFORMS:
            self.assertIn('run_' + platform + ': ${{ inputs.run_' + platform + ' || false }}', review)
        for component in coverage.FULL:
            key = 'run_' + component
            self.assertIn(key.upper() + ': ${{ needs.source.outputs.' + key + ' }}', gate)
        for component in coverage.COMPONENTS:
            self.assertEqual(field(job(checks, component.replace('_', '-')), 'if'),
                             f"needs.source.outputs.run_{component} == 'true'")
        self.assertIn("pr_desktop: ${{ !inputs.filter_pr_platforms && 'false' || steps.revision.outputs.pr_desktop }}",
                      source)
        self.assertIn("PR_DESKTOP: ${{ needs.source.outputs.pr_desktop }}", gate)
        native = {'client-native-linux': 'linux', 'client-native-macos-core': 'macos',
                  'client-native-macos-tauri': 'macos', 'client-native-windows': 'windows'}
        for name, platform in native.items():
            self.assertEqual(field(job(checks, name), 'if'),
                             f"needs.source.outputs.run_{platform} == 'true' || needs.source.outputs.pr_desktop == 'true'")
        for components in ((), ('client_frontend',), ('relay', 'android'), coverage.DESKTOP, coverage.COMPONENTS):
            flags = {'RUN_' + name.upper(): str(name in components).lower() for name in coverage.FULL}
            flags['PARALLEL_CLI_TESTS'] = 'false'
            flags['PR_DESKTOP'] = str(components == coverage.DESKTOP).lower()
            expected = {'source', 'fast'} | {name.replace('_', '-') for name in components}
            if components == coverage.DESKTOP:
                expected.update(native)
            rows = {name: {'result': 'success' if name in expected else 'skipped'} for name in names}
            with patch.dict(os.environ, flags, RESULTS=json.dumps(rows)), contextlib.redirect_stdout(io.StringIO()):
                exec(code, {})
                for name in names:
                    changed = dict(rows, **{name: {'result': 'skipped' if name in expected else 'success'}})
                    with self.subTest(components=components, job=name), patch.dict(os.environ, RESULTS=json.dumps(changed)):
                        with self.assertRaises(SystemExit):
                            exec(code, {})
                for invalid in ('', '0', 'null', 'False'):
                    for flag in ('RUN_QUICK', 'PR_DESKTOP'):
                        with patch.dict(os.environ, {flag: invalid}), self.assertRaises(SystemExit):
                            exec(code, {})
                with patch.dict(os.environ, RESULTS=json.dumps(dict(rows, unaccounted={'result': 'failure'}))):
                    with self.assertRaises(SystemExit):
                        exec(code, {})


class IOSSequence(unittest.TestCase):
    def setUp(self):
        self.run = dict(path='.github/workflows/ci.yml', event='push', head_branch='main', head_sha='a' * 40,
                        head_repository=dict(full_name='ufna/zerus'), repository=dict(full_name='ufna/zerus'),
                        status='completed', conclusion='success', run_number=1215)

    def test_nightly_sequence_never_replaces_main_ci_sequence(self):
        nightly = {**self.run, 'path': '.github/workflows/nightly.yml', 'event': 'schedule', 'run_number': 25}
        self.assertEqual(numbers.number([nightly, self.run], 'a' * 40), 1215)
        self.assertEqual(numbers.number([self.run, {**self.run, 'run_number': 1216}], 'a' * 40), 1216)

    def test_missing_foreign_failed_partial_and_wrong_source_are_not_build_numbers(self):
        for change in [dict(event='pull_request'), dict(head_sha='b' * 40), dict(conclusion='failure'),
                       dict(status='in_progress'), dict(head_branch='feature'), dict(run_number=True),
                       dict(repository=dict(full_name='fork/zerus')), dict(head_repository={})]:
            with self.subTest(change=change), self.assertRaises(ValueError):
                numbers.number([{**self.run, **change}], 'a' * 40)
        with self.assertRaises(ValueError):
            numbers.number([], 'a' * 40)


class IOSDuplicate(unittest.TestCase):
    def setUp(self):
        self.apps = [dict(type='apps', id='123', attributes=dict(bundleId='app.zerus.mobile'))]
        self.build = dict(type='builds', attributes=dict(version='1215', expired=False, processingState='VALID'))

    def test_unused_build_uploads_once_existing_valid_or_processing_does_not(self):
        self.assertTrue(asc.upload_needed(self.apps, [], '1215'))
        self.assertFalse(asc.upload_needed(self.apps, [self.build], '1215'))
        processing = {**self.build, 'attributes': {**self.build['attributes'], 'processingState': 'PROCESSING'}}
        self.assertFalse(asc.upload_needed(self.apps, [processing], '1215'))

    def test_ambiguous_failed_expired_wrong_number_or_unknown_never_reupload(self):
        for builds in [[self.build, self.build], [dict(type='builds', attributes={})],
                       [{**self.build, 'attributes': {**self.build['attributes'], 'expired': True}}],
                       [{**self.build, 'attributes': {**self.build['attributes'], 'version': '1214'}}],
                       [{**self.build, 'attributes': {**self.build['attributes'], 'processingState': 'FAILED'}}],
                       [{**self.build, 'attributes': {**self.build['attributes'], 'processingState': 'INVALID'}}]]:
            with self.subTest(builds=builds), self.assertRaises(ValueError):
                asc.upload_needed(self.apps, builds, '1215')
        for apps in [[], self.apps * 2, [dict(type='apps', attributes=dict(bundleId='example.invalid'))]]:
            with self.subTest(apps=apps), self.assertRaises(ValueError):
                asc.upload_needed(apps, [], '1215')

    def test_preflight_only_reads_exact_app_version_and_number_and_never_logs_key(self):
        with tempfile.TemporaryDirectory() as root:
            output = Path(root) / 'output'
            env = dict(CHANNEL='dev', BUILD_NUMBER='1215', ASC_KEY_ID='ABCDEFGH12',
                       ASC_ISSUER_ID='11111111-1111-4111-8111-111111111111',
                       ASC_KEY='synthetic-private-key', GITHUB_OUTPUT=str(output))
            for builds, expected in [([], 'true'), ([self.build], 'false')]:
                with patch.dict(os.environ, env), patch.object(asc, 'token', return_value='private-bearer'), \
                        patch.object(asc, 'get', side_effect=[self.apps, builds]) as reads, \
                        contextlib.redirect_stdout(io.StringIO()) as log:
                    asc.main()
                    self.assertEqual(reads.call_count, 2)
                    query = dict(urllib.parse.parse_qsl(urllib.parse.urlsplit(reads.call_args_list[1].args[0].url).query))
                    self.assertEqual(query['filter[app]'], '123')
                    self.assertEqual(query['filter[version]'], '1215')
                    self.assertEqual(query['filter[preReleaseVersion.platform]'], 'IOS')
                    self.assertIn('filter[preReleaseVersion.version]', query)
                    self.assertNotIn('private', log.getvalue())
                self.assertTrue(output.read_text().endswith('upload=' + expected + '\n'))

    def test_api_uncertainty_does_not_emit_upload_admission(self):
        with tempfile.TemporaryDirectory() as root:
            output = Path(root) / 'output'
            env = dict(CHANNEL='dev', BUILD_NUMBER='1215', ASC_KEY_ID='ABCDEFGH12',
                       ASC_ISSUER_ID='11111111-1111-4111-8111-111111111111',
                       ASC_KEY='synthetic-key', GITHUB_OUTPUT=str(output))
            with patch.dict(os.environ, env), patch.object(asc, 'token', return_value='bearer'), \
                    patch.object(asc, 'get', side_effect=ValueError('read unavailable')), self.assertRaises(ValueError):
                asc.main()
            self.assertFalse(output.exists())

    def test_get_only_token_has_real_valid_signature_and_no_write_scope(self):
        with tempfile.TemporaryDirectory() as root:
            key, public = Path(root) / 'key.pem', Path(root) / 'pub.pem'
            subprocess.run(['openssl', 'ecparam', '-name', 'prime256v1', '-genkey', '-noout', '-out', str(key)],
                           check=True, capture_output=True)
            subprocess.run(['openssl', 'pkey', '-in', str(key), '-pubout', '-out', str(public)],
                           check=True, capture_output=True)
            read = asc.read_request('apps', {'filter[bundleId]': 'app.zerus.mobile', 'limit': '2'})
            jwt = asc.token(key, 'ABCDEFGH12', 'issuer-fixture', 1000, read)
            header, payload, signature = jwt.split('.')
            decode = lambda value: base64.urlsafe_b64decode(value + '=' * (-len(value) % 4))
            claims = json.loads(decode(payload))
            self.assertEqual(claims['scope'], [read.scope])
            self.assertEqual(claims['exp'] - claims['iat'], 120)
            raw = decode(signature)
            self.assertEqual(len(raw), 64)
            def integer(value):
                value = value.lstrip(b'\0') or b'\0'
                if value[0] & 0x80:
                    value = b'\0' + value
                return b'\x02' + bytes([len(value)]) + value
            content = integer(raw[:32]) + integer(raw[32:])
            der = b'\x30' + bytes([len(content)]) + content
            sig = Path(root) / 'sig.der'; sig.write_bytes(der)
            result = subprocess.run(['openssl', 'dgst', '-sha256', '-verify', str(public), '-signature', str(sig)],
                                    input=(header + '.' + payload).encode(), capture_output=True)
            self.assertEqual(result.returncode, 0)
            self.assertEqual(asc.raw_signature(der), raw)
            for bad in [der + b'\0', b'\x30\x00', b'', b'\x30\x06\x02\x01\x80\x02\x01\x01']:
                with self.subTest(bad=bad), self.assertRaises(ValueError):
                    asc.raw_signature(bad)


class IOSRequestScopes(unittest.TestCase):
    # This suite uses mocked signing and HTTP only; no ASC/key/account access.
    signature = b'\x30\x06\x02\x01\x01\x02\x01\x02'

    def setUp(self):
        self.apps = [dict(type='apps', id='123', attributes=dict(bundleId='app.zerus.mobile'))]
        self.build = dict(type='builds', attributes=dict(version='1215', expired=False, processingState='VALID'))

    def environment(self, output):
        return dict(CHANNEL='dev', BUILD_NUMBER='1215', ASC_KEY_ID='ABCDEFGH12',
                    ASC_ISSUER_ID='11111111-1111-4111-8111-111111111111',
                    ASC_KEY='synthetic-key-never-signed', GITHUB_OUTPUT=str(output))

    @staticmethod
    def claims(request):
        bearer = request.get_header('Authorization').removeprefix('Bearer ')
        payload = bearer.split('.')[1]
        return json.loads(base64.urlsafe_b64decode(payload + '=' * (-len(payload) % 4)))

    def test_scope_matches_each_actual_filtered_get(self):
        observed = []
        def opened(request, timeout):
            self.assertEqual(timeout, 20)
            self.assertEqual(request.get_method(), 'GET')
            target = urllib.parse.urlsplit(request.full_url)
            self.assertEqual((target.scheme, target.netloc), ('https', 'api.appstoreconnect.apple.com'))
            observed.append((self.claims(request), target.path + '?' + target.query))
            return io.BytesIO(json.dumps({'data': self.apps if len(observed) == 1 else []}).encode())
        with tempfile.TemporaryDirectory() as root:
            output = Path(root) / 'output'
            with patch.dict(os.environ, self.environment(output), clear=True), \
                    patch.object(asc.subprocess, 'check_output', return_value=self.signature) as signing, \
                    patch.object(asc.urllib.request, 'build_opener', return_value=SimpleNamespace(open=opened)) as opener, \
                    patch.object(asc.time, 'time', side_effect=[1000, 1100]), \
                    contextlib.redirect_stdout(io.StringIO()):
                asc.main()
            # Also runs against the exact parent: import succeeds; this scope assertion is RED.
            self.assertEqual([claims['scope'] for claims, path in observed],
                             [['GET ' + path] for claims, path in observed],
                             'JWT scopes must match each actual filtered GET')
            self.assertEqual(len(observed), 2)
            self.assertEqual(signing.call_count, 2)
            self.assertEqual([c['iat'] for c, _ in observed], [1000, 1100])
            self.assertTrue(all(c['exp'] - c['iat'] == 120 for c, _ in observed))
            app_query = dict(urllib.parse.parse_qsl(urllib.parse.urlsplit(observed[0][1]).query))
            build_query = dict(urllib.parse.parse_qsl(urllib.parse.urlsplit(observed[1][1]).query))
            self.assertEqual(app_query, {'filter[bundleId]': 'app.zerus.mobile', 'limit': '2'})
            self.assertEqual(build_query, {'filter[app]': '123', 'filter[version]': '1215',
                                          'filter[preReleaseVersion.version]': (ROOT / 'mobile/ios/DEV_VERSION').read_text().strip(),
                                          'filter[preReleaseVersion.platform]': 'IOS', 'limit': '2'})
            self.assertTrue(all(call.args[0] is asc.NoRedirect for call in opener.call_args_list))
            self.assertEqual(output.read_text(), 'upload=true\n')

    def test_canonical_path_is_stable_and_shared_with_scope(self):
        query = {'limit': '2', 'filter[bundleId]': 'app.zerus.mobile'}
        read = asc.read_request('apps', query)
        self.assertEqual(read, asc.read_request('apps', dict(reversed(list(query.items())))))
        query['filter[bundleId]'] = 'foreign.example'
        self.assertEqual(read.scope, 'GET ' + urllib.parse.urlsplit(read.url).path + '?' + urllib.parse.urlsplit(read.url).query)
        self.assertEqual(dict(urllib.parse.parse_qsl(urllib.parse.urlsplit(read.url).query))['filter[bundleId]'], 'app.zerus.mobile')
        for endpoint, params in [('users', {'limit': '2'}), ('apps', {})]:
            with self.subTest(endpoint=endpoint), self.assertRaises(ValueError):
                asc.read_request(endpoint, params)

    def test_foreign_or_invalid_app_never_mints_build_token(self):
        for apps in [[], self.apps * 2, [dict(type='apps', id='123', attributes=dict(bundleId='foreign.example'))],
                     [dict(type='builds', id='123', attributes=dict(bundleId='app.zerus.mobile'))],
                     [dict(type='apps', id='../foreign', attributes=dict(bundleId='app.zerus.mobile'))]]:
            with self.subTest(apps=apps), tempfile.TemporaryDirectory() as root:
                output = Path(root) / 'output'
                with patch.dict(os.environ, self.environment(output), clear=True), \
                        patch.object(asc, 'token', return_value='synthetic-bearer') as tokens, \
                        patch.object(asc, 'get', return_value=apps) as reads, self.assertRaises(ValueError):
                    asc.main()
                self.assertEqual(tokens.call_count, 1)
                self.assertEqual(reads.call_count, 1)
                self.assertFalse(output.exists())

    def test_http_failure_never_retries_or_admits_upload(self):
        for failing_read in (1, 2):
            with self.subTest(failing_read=failing_read), tempfile.TemporaryDirectory() as root:
                output = Path(root) / 'output'
                responses = [self.apps, ValueError('ASC GET refused: 403')] if failing_read == 2 else [ValueError('ASC GET refused: 403')]
                with patch.dict(os.environ, self.environment(output), clear=True), \
                        patch.object(asc, 'token', return_value='synthetic-bearer') as tokens, \
                        patch.object(asc, 'get', side_effect=responses) as reads, self.assertRaises(ValueError):
                    asc.main()
                self.assertEqual(tokens.call_count, failing_read)
                self.assertEqual(reads.call_count, failing_read)
                self.assertFalse(output.exists())

    def test_existing_valid_or_processing_build_suppresses_upload_with_mocked_http(self):
        for state in ('VALID', 'PROCESSING'):
            with self.subTest(state=state), tempfile.TemporaryDirectory() as root:
                output = Path(root) / 'output'
                build = {**self.build, 'attributes': {**self.build['attributes'], 'processingState': state}}
                with patch.dict(os.environ, self.environment(output), clear=True), \
                        patch.object(asc, 'token', return_value='synthetic-bearer'), \
                        patch.object(asc, 'get', side_effect=[self.apps, [build]]) as reads, \
                        contextlib.redirect_stdout(io.StringIO()):
                    asc.main()
                self.assertEqual(reads.call_count, 2)
                self.assertEqual(output.read_text(), 'upload=false\n')

    def test_unknown_failed_or_expired_build_never_admits_output(self):
        for changed in ({'expired': True}, {'processingState': 'FAILED'}, {'processingState': 'UNKNOWN'}, {'version': '1214'}):
            with self.subTest(changed=changed), tempfile.TemporaryDirectory() as root:
                output = Path(root) / 'output'
                build = {**self.build, 'attributes': {**self.build['attributes'], **changed}}
                with patch.dict(os.environ, self.environment(output), clear=True), \
                        patch.object(asc, 'token', return_value='synthetic-bearer'), \
                        patch.object(asc, 'get', side_effect=[self.apps, [build]]), self.assertRaises(ValueError):
                    asc.main()
                self.assertFalse(output.exists())

    def rejected(self, raw, code=403):
        read = asc.read_request('apps', {'filter[bundleId]': 'app.zerus.mobile', 'limit': '2'})
        body = io.BytesIO(raw)
        error = urllib.error.HTTPError(read.url, code, 'private-reason',
                                       {'Authorization': 'Bearer private-bearer'}, body)
        with patch.object(asc.urllib.request, 'build_opener', return_value=SimpleNamespace(open=lambda *a, **k: (_ for _ in ()).throw(error))):
            with self.assertRaises(ValueError) as caught:
                asc.get(read, 'private-bearer')
        self.assertTrue(body.closed)
        self.assertTrue(caught.exception.__suppress_context__)
        return str(caught.exception)

    def test_http_error_reports_only_safe_generic_fields(self):
        raw = json.dumps({'errors': [{'code': 'FORBIDDEN_ERROR', 'title': 'The given operation is not allowed.',
                                     'id': 'private-id', 'detail': 'private-key private-bearer',
                                     'source': {'pointer': 'private-pointer'}}]}).encode()
        message = self.rejected(raw)
        for expected in ('403', '/v1/apps', 'FORBIDDEN_ERROR', 'The given operation is not allowed.'):
            self.assertIn(expected, message)
        for forbidden in ('private', 'Authorization', 'filter', 'https:', 'detail', 'pointer'):
            self.assertNotIn(forbidden, message)

    def test_http_error_never_echoes_arbitrary_code_title_or_body(self):
        for raw in [b'private-key private-bearer', b'[]', b'{"errors":"private"}',
                    json.dumps({'errors': [{'code': 'PRIVATEKEY12', 'title': 'private-key private-bearer'}]}).encode(),
                    b'private-key' * 1000]:
            with self.subTest(size=len(raw)):
                message = self.rejected(raw)
                self.assertIn('403', message)
                for secret in ('private', 'PRIVATEKEY12', 'Bearer', 'Authorization'):
                    self.assertNotIn(secret, message)

    def test_error_body_read_and_entries_are_bounded(self):
        class Body(io.BytesIO):
            def read(self, size=-1):
                self.requested = size
                return super().read(size)
        body = Body(json.dumps({'errors': [{'code': 'FORBIDDEN_ERROR', 'title': 'Forbidden'}] * 100}).encode())
        read = asc.read_request('builds', {'filter[app]': '123'})
        error = urllib.error.HTTPError(read.url, 403, 'private', {}, body)
        message = asc.http_error(read, error)
        self.assertEqual(body.requested, 8193)
        self.assertLessEqual(message.count('FORBIDDEN_ERROR'), 3)
        self.assertLess(len(message), 1024)
        self.assertTrue(body.closed)

    def test_redirect_and_incomplete_or_oversize_reads_refuse(self):
        read = asc.read_request('apps', {'filter[bundleId]': 'app.zerus.mobile'})
        with self.assertRaisesRegex(ValueError, 'redirect'):
            asc.NoRedirect().redirect_request(None, None, 302, 'private', {}, 'https://foreign.example')
        for raw in [json.dumps({'data': [], 'links': {'next': 'https://foreign.example'}}).encode(), b'x' * (512 * 1024 + 1)]:
            with self.subTest(size=len(raw)), patch.object(asc.urllib.request, 'build_opener', return_value=SimpleNamespace(open=lambda *a, **k: io.BytesIO(raw))), self.assertRaises(ValueError):
                asc.get(read, 'private-bearer')


class DeliveryGraph(unittest.TestCase):
    def test_only_scheduled_upstream_nightly_refreshes_caches_and_one_matrix_is_required(self):
        nightly = (ROOT / '.github/workflows/nightly.yml').read_text()
        automatic, manual = job(nightly, 'verify'), job(nightly, 'review')
        self.assertEqual(field(automatic, 'cache-mode'), 'write')
        self.assertEqual(field(manual, 'cache-mode'), 'read')
        self.assertIn('save_caches: true', automatic)
        self.assertNotIn('save_caches', manual)
        for event in ('schedule', 'workflow_dispatch', 'pull_request', 'push'):
            for repository in ('ufna/zerus', 'fork/zerus'):
                for ref in ('refs/heads/main', 'refs/heads/other'):
                    context = {'__builtins__': {}, 'github': SimpleNamespace(
                        event_name=event, repository=repository, ref=ref,
                        event=SimpleNamespace(repository=SimpleNamespace(private=False)))}
                    for text, expected_event in ((automatic, 'schedule'), (manual, 'workflow_dispatch')):
                        expression = field(text, 'if').replace('&&', ' and ').replace('false', 'False')
                        self.assertEqual(bool(eval(expression, context)),
                                         event == expected_event and repository == 'ufna/zerus' and ref == 'refs/heads/main')
        code = compile(inline_python(job(nightly, 'gate')), 'nightly-verification-gate', 'exec')
        for first, second, passed in [('success', 'skipped', True), ('skipped', 'success', True),
                                      ('failure', 'skipped', False), ('success', 'success', False),
                                      ('skipped', 'skipped', False), ('cancelled', 'success', False)]:
            env = {'RESULTS': json.dumps({'verify': {'result': first}, 'review': {'result': second}})}
            with self.subTest(first=first, second=second), patch.dict(os.environ, env):
                if passed:
                    exec(code, {})
                else:
                    with self.assertRaises(AssertionError):
                        exec(code, {})

    def test_unsigned_mac_can_overlap_checks_but_signing_requires_both_successes(self):
        ci = (ROOT / '.github/workflows/ci.yml').read_text()
        qualification = (ROOT / '.github/workflows/ci-dev-qualification.yml').read_text()
        helper = security.WorkflowSecurityTests()
        pending = {'gate': 'failure', 'qualification': 'failure'}
        self.assertTrue(helper.dev_selected(qualification, 'bundle', {}))
        self.assertFalse(helper.dev_selected(ci, 'dev-tail', pending))
        passed = dict.fromkeys(pending, 'success')
        self.assertTrue(helper.dev_selected(ci, 'dev-tail', passed))
        for name in passed:
            for result in ('failure', 'cancelled', 'skipped'):
                with self.subTest(name=name, result=result):
                    self.assertFalse(helper.dev_selected(ci, 'dev-tail', {**passed, name: result}))
        unsigned = job(qualification, 'bundle')
        self.assertNotIn('secrets', unsigned)
        self.assertNotIn('needs:', unsigned)
        bundle = (ROOT / '.github/workflows/macos-bundle.yml').read_text()
        self.assertNotIn('secrets', bundle.replace('Uses no secrets', '').replace('no secrets', ''))
        self.assertNotIn('environment:', bundle)

    def test_reused_bundle_does_not_depend_on_success_of_an_intentionally_skipped_build(self):
        cask = (ROOT / '.github/workflows/macos-cask.yml').read_text()
        # Explicit status functions also keep the install check alive after the
        # intentionally skipped bundle ancestor in Dev reuse mode.
        install = field(job(cask, 'verify'), 'if')
        self.assertIn('!cancelled()', install)
        self.assertIn("needs.sign.result == 'success'", install)
        nightly = (ROOT / '.github/workflows/nightly.yml').read_text()
        macos = field(job(nightly, 'macos'), 'if')
        self.assertIn('!cancelled()', macos)
        self.assertIn("needs.gate.result == 'success'", macos)
        expression = field(job(cask, 'sign'), 'if')
        expression = expression.replace('&&', ' and ').replace('||', ' or ').replace('!inputs.', 'not inputs.')
        expression = expression.replace('!cancelled()', 'not cancelled()')
        for reused in (True, False):
            for result in ('success', 'skipped', 'failure', 'cancelled'):
                with self.subTest(reused=reused, result=result):
                    selected = eval(expression, {'__builtins__': {}}, {
                        'inputs': SimpleNamespace(reuse_unsigned=reused),
                        'needs': SimpleNamespace(bundle=SimpleNamespace(result=result)),
                        'cancelled': lambda: False})
                    self.assertEqual(bool(selected), result == ('skipped' if reused else 'success'))

    def test_parallel_version_refuses_wrong_run_channel_or_event_before_key_import(self):
        listed = steps(job((ROOT / '.github/workflows/macos-cask.yml').read_text(), 'sign'))
        bind = next(s for s in listed if 'name: Bind the parallel candidate' in s)
        key = next(s for s in listed if 'name: Prepare a temporary signing keychain' in s)
        self.assertLess(listed.index(bind), listed.index(key))
        code = compile(inline_python(bind), 'parallel-mac-version', 'exec')
        release = (ROOT / 'DEV_VERSION').read_text().strip() + '-dev.1219'
        env = dict(CHANNEL='dev', EVENT_NAME='push', RUN_NUMBER='1219', RELEASE=release)
        old = os.getcwd()
        try:
            os.chdir(ROOT)
            with patch.dict(os.environ, env):
                exec(code, {})
            for change in [dict(CHANNEL='nightly'), dict(EVENT_NAME='pull_request'),
                           dict(RELEASE=release + '0'), dict(RUN_NUMBER='1218')]:
                with self.subTest(change=change), patch.dict(os.environ, {**env, **change}), self.assertRaises(AssertionError):
                    exec(code, {})
        finally:
            os.chdir(old)

    def test_stable_checks_the_preflight_commit_before_starting_any_matrix(self):
        release = (ROOT / '.github/workflows/release.yml').read_text()
        gate = job(release, 'version')
        code = compile(inline_python(gate), 'stable-version-gate', 'exec')
        env = dict(REQUESTED_VERSION=(ROOT / 'VERSION').read_text().strip(),
                   RUN_MACOS='true', GITHUB_SHA='b' * 40)
        old = os.getcwd()
        try:
            os.chdir(ROOT)
            for expected in ('a' * 40, 'b' * 7, 'b' * 40 + '\n', 'main'):
                with self.subTest(expected=expected), patch.dict(os.environ, {**env, 'EXPECTED_COMMIT': expected}):
                    with self.assertRaisesRegex(SystemExit, 'preflight'):
                        exec(code, {})
            for expected in ('', env['GITHUB_SHA']):
                with self.subTest(expected=expected), patch.dict(os.environ, {**env, 'EXPECTED_COMMIT': expected}):
                    exec(code, {})
        finally:
            os.chdir(old)
        self.assertIn('EXPECTED_COMMIT: ${{ inputs.expected_commit }}', gate)
        for downstream in ('source', 'verify', 'macos-unsigned'):
            self.assertEqual(field(job(release, downstream), 'needs'), 'version')

    def test_stable_cannot_disable_desktop_mac_and_ios_is_independent(self):
        release = (ROOT / '.github/workflows/release.yml').read_text()
        verify = job(release, 'verify')
        self.assertIn('run_macos: true', verify)
        self.assertIn('run_ios: true', verify)
        code = compile(inline_python(job(release, 'version')), 'stable-version-gate', 'exec')
        env = dict(REQUESTED_VERSION=(ROOT / 'VERSION').read_text().strip(), MACOS_CASK='false', RUN_MACOS='false')
        old = os.getcwd()
        try:
            os.chdir(ROOT)
            with patch.dict(os.environ, env), self.assertRaisesRegex(AssertionError, 'full macOS'):
                exec(code, {})
            with patch.dict(os.environ, {**env, 'RUN_MACOS': 'true'}):
                exec(code, {})
        finally:
            os.chdir(old)

    def test_ios_archive_is_conditional_on_the_read_only_duplicate_check(self):
        workflow = (ROOT / '.github/workflows/ios-testflight.yml').read_text()
        upload = job(workflow, 'upload')
        listed = steps(upload)
        preflight = next(s for s in listed if 'id: preflight' in s)
        archive = next(s for s in listed if 'name: Archive, sign and upload' in s)
        self.assertLess(listed.index(preflight), listed.index(archive))
        self.assertIn("if: steps.preflight.outputs.upload == 'true'", archive)
        self.assertNotIn('IOS_DEVELOPMENT_P12', preflight)
        self.assertNotIn('security ', preflight)
        self.assertIn('run_ios: true', job(workflow, 'verify'))


if __name__ == '__main__':
    unittest.main()
