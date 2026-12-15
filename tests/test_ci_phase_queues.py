"""Exercise the Dev-only phase admission, dependency gates and bounded locks."""
import itertools
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import yaml

import test_ci_security as security
from test_ci_security import field, inline_python, job

ROOT = Path(__file__).resolve().parents[1]


def evaluate(expression, *, event='push', repository='ufna/zerus', ref='refs/heads/main',
             enabled='true', private=False, test_ref=None, run_id=100, cancelled=False, android=None):
    # BaseLoader preserves the event key 'on' and string defaults such as 'off'.
    workflow = yaml.load((ROOT / '.github/workflows/ci.yml').read_text(), Loader=yaml.BaseLoader)
    inputs = {}
    for name, declaration in workflow['on']['workflow_dispatch']['inputs'].items():
        kind = declaration['type']
        value = declaration.get('default', {'boolean': 'false', 'number': '0'}.get(kind, ''))
        inputs[name] = json.loads(value) if kind in ('boolean', 'number') else value
    if test_ref is not None:
        inputs['ref'] = test_ref
    expression = expression.removeprefix('${{ ').removesuffix(' }}')
    expression = expression.replace('&&', ' and ').replace('||', ' or ')
    expression = re.sub(r'!(?!=)', 'not ', expression)
    expression = re.sub(r'\bfalse\b', 'False', expression)
    return eval(expression, {'__builtins__': {}}, {
        'github': SimpleNamespace(repository=repository, ref=ref, event_name=event,
            sha='a' * 40, workflow='CI', run_id=run_id,
            event=SimpleNamespace(repository=SimpleNamespace(private=private))),
        'vars': SimpleNamespace(DEV_DESKTOP_UPDATES_ENABLED=enabled, DEV_ANDROID_UPDATES_ENABLED=enabled if android is None else android),
        'inputs': SimpleNamespace(**inputs), 'cancelled': lambda: cancelled,
        'format': lambda template, *values: template.format(*values),
    })


def concurrency_value(expression, **context):
    return evaluate(expression, **context) if expression.startswith('${{ ') else expression


class DeclaredInputDefaults(unittest.TestCase):
    def evaluate_fixture(self, expression, **overrides):
        workflow = """on:
  workflow_dispatch:
    inputs:
      ref:
        type: string
        default: 'declared-ref'
      future_opt_in:
        type: boolean
        default: false
      enabled:
        type: boolean
        default: true
      rounds:
        type: number
        default: 7
      label:
        type: string
        default: 'off'
      no_default:
        type: string
      no_boolean_default:
        type: boolean
      no_number_default:
        type: number
"""
        with patch.object(Path, 'read_text', return_value=workflow):
            return evaluate(expression, **overrides)

    def test_declared_defaults_keep_their_boolean_number_and_string_types(self):
        self.assertIs(self.evaluate_fixture('inputs.future_opt_in'), False)
        self.assertIs(self.evaluate_fixture('inputs.enabled'), True)
        self.assertEqual(self.evaluate_fixture('inputs.rounds'), 7)
        self.assertEqual(self.evaluate_fixture('inputs.label'), 'off')
        self.assertEqual(self.evaluate_fixture('inputs.no_default'), '')
        self.assertIs(self.evaluate_fixture('inputs.no_boolean_default'), False)
        self.assertEqual(self.evaluate_fixture('inputs.no_number_default'), 0)

    def test_explicit_ref_overrides_only_the_declared_ref_default(self):
        self.assertEqual(self.evaluate_fixture('inputs.ref'), 'declared-ref')
        self.assertEqual(self.evaluate_fixture('inputs.ref', test_ref='reviewed-ref'), 'reviewed-ref')
        self.assertEqual(self.evaluate_fixture('inputs.ref', test_ref=''), '')
        self.assertIs(self.evaluate_fixture('inputs.enabled', test_ref='reviewed-ref'), True)

    def test_undeclared_names_stay_errors_instead_of_assumed_false(self):
        with self.assertRaises(AttributeError):
            self.evaluate_fixture('inputs.not_declared')


class PhaseQueues(unittest.TestCase):
    def setUp(self):
        workflows = ROOT / '.github/workflows'
        self.ci = (workflows / 'ci.yml').read_text()
        self.qualification = (workflows / 'ci-dev-qualification.yml').read_text()
        self.tail = (workflows / 'ci-dev-tail.yml').read_text()
        self.publisher = (workflows / 'publish-dev.yml').read_text()
        self.helper = security.WorkflowSecurityTests()

    def selected(self, **context):
        return [name for name in ('automatic', 'review', 'qualification')
                if evaluate(field(job(self.ci, name), 'if'), **context)]

    def test_platform_switches_select_only_required_builds_and_signers(self):
        dev = (ROOT / '.github/workflows/dev.yml').read_text()
        cancel = yaml.load(self.ci, Loader=yaml.BaseLoader)['concurrency']['cancel-in-progress']
        for desktop, android, macos in itertools.product((False, True), repeat=3):
            flags = dict(enabled=str(desktop).lower(), android=str(android).lower())
            with self.subTest(desktop=desktop, android=android, macos=macos):
                self.assertEqual(self.selected(**flags), ['qualification' if desktop else 'automatic'])
                self.assertEqual(evaluate(cancel, **flags), not (desktop or android))
                def selected(workflow, name, results):
                    return self.helper.dev_selected(workflow, name, results, macos=str(macos).lower(), **flags)
                checks = dict(gate='success', qualification='success' if desktop else 'skipped',
                              automatic='skipped' if desktop else 'success')
                self.assertEqual(selected(self.ci, 'dev-tail', checks), desktop or android)
                for bad in ('skipped', 'failure', 'cancelled'):
                    self.assertFalse(selected(self.ci, 'dev-tail',
                                     {**checks, 'qualification' if desktop else 'automatic': bad}))
                self.assertEqual(selected(self.tail, 'dev-android', {}), android)
                self.assertEqual(selected(self.tail, 'dev-macos', {}), desktop and macos)
                self.assertEqual(selected(dev, 'desktop', {}), desktop)
                for a, m in itertools.product(('success', 'failure', 'skipped', 'cancelled'), repeat=2):
                    ready = (a == ('success' if android else 'skipped')
                             and m == ('success' if desktop and macos else 'skipped'))
                    self.assertEqual(selected(self.tail, 'dev', {'dev-android': a, 'dev-macos': m}),
                                     (desktop or android) and ready)
                for result in ('success', 'failure', 'cancelled', 'skipped'):
                    self.assertEqual(selected(dev, 'channel', {'desktop': result}),
                                     (desktop or android) and result == ('success' if desktop else 'skipped'))

    def test_tag_updates_preserve_paused_and_newer_platforms(self):
        source = (ROOT / '.github/workflows/dev.yml').read_text()
        code = compile(inline_python(job(source, 'channel')), 'dev-tag', 'exec')
        refs = [{'ref': 'refs/tags/' + tag, 'object': {'type': 'commit', 'sha': sha}}
                for tag, sha in [('dev', 'c'*40), ('dev-desktop', 'a'*40), ('dev-android', 'b'*40)]]
        for active in ('desktop', 'android'):
            updates = []
            def api(command, **kwargs):
                path = command[2]
                if path.endswith('matching-refs/tags/dev'):
                    result = refs
                elif '/compare/' in path:
                    result = {'status': 'behind' if 'c'*40 in path else 'ahead'}
                else:
                    self.assertIn('force=false', command)
                    updates.append(path)
                    result = {}
                return subprocess.CompletedProcess(command, 0, stdout=json.dumps(result))
            with patch.dict(os.environ, {'DEV_COMMIT': 'd'*40, 'DESKTOP': 'false', 'ANDROID': 'false',
                                         active.upper(): 'true'}), patch.object(subprocess, 'run', side_effect=api):
                exec(code, {})
            self.assertEqual(updates, ['repos/ufna/zerus/git/refs/tags/dev-' + active])

    def test_homebrew_requires_confirmed_desktop_delivery_for_this_exact_run(self):
        code = compile(inline_python(job(self.publisher, 'publish')), 'dev-publisher', 'exec')
        for platform, mode, run_id, expected in [('desktop', 'published', 101, True),
                ('desktop', 'unchanged', 101, True), ('desktop', 'published', 102, False),
                ('android', 'published', 101, False), ('desktop', 'superseded', 101, False)]:
            with self.subTest(platform=platform, mode=mode, run=run_id), tempfile.TemporaryDirectory() as tmp:
                output = Path(tmp) / 'output'
                def ssh(command, *, input, **kwargs):
                    self.assertEqual(json.loads(input)['platforms'], [platform])
                    report = {'platform': platform, 'buildId': run_id, 'mode': mode}
                    return subprocess.CompletedProcess(command, 0, stdout=json.dumps({'results': [report]}))
                with patch.dict(os.environ, {'CI_RUN_ID': '101', 'GH_TOKEN': 'fixture', 'GITHUB_OUTPUT': str(output),
                        'RUNNER_TEMP': tmp, 'DEV_MIRROR_TARGET': 'zerus-dev-publisher@example.invalid',
                        'DEV_MIRROR_SSH_KEY': 'fixture', 'DEV_MIRROR_KNOWN_HOSTS': 'fixture',
                        'DESKTOP': 'false', 'ANDROID': 'false', platform.upper(): 'true'}), \
                        patch.object(subprocess, 'run', side_effect=ssh):
                    exec(code, {})
                self.assertEqual(output.read_text().strip(), 'desktop=' + str(expected).lower())
        self.assertIn("needs.publish.outputs.desktop == 'true'", field(job(self.publisher, 'homebrew'), 'if'))

    def test_only_public_upstream_dev_main_push_enters_the_new_qualification(self):
        # Includes pre-rollout, private/fork pushes, PR/manual/full-Stable reuse
        # and a source override: none may acquire the new privileged Dev route.
        for overrides, expected in [({}, 'qualification'), ({'enabled': ''}, 'automatic'),
                ({'private': True}, 'automatic'), ({'repository': 'fork/zerus'}, 'review'),
                ({'event': 'pull_request', 'ref': 'refs/pull/7/merge'}, 'review'),
                ({'event': 'pull_request_target'}, 'review'),
                ({'event': 'workflow_dispatch'}, 'review'),
                ({'event': 'workflow_dispatch', 'test_ref': 'b' * 40}, 'review'),
                ({'event': 'schedule'}, 'automatic'),
                ({'ref': 'refs/heads/topic'}, 'review'),
                ({'test_ref': 'b' * 40}, 'review'),
                ({'test_ref': 'a' * 40}, 'qualification')]:
            with self.subTest(overrides=overrides):
                self.assertEqual(self.selected(**overrides), [expected])
        self.assertEqual(field(job(self.ci, 'review'), 'cache-mode'), 'read')
        for name in ('automatic', 'qualification'):
            self.assertEqual(field(job(self.ci, name), 'cache-mode'), 'write')

    def test_run_unique_top_group_is_limited_to_the_exact_dev_predicate(self):
        group = re.search(r'(?m)^  group: (.*)$', self.ci)[1]
        self.assertNotEqual(evaluate(group, run_id=100), evaluate(group, run_id=101))
        for overrides in ({'enabled': ''}, {'private': True}, {'repository': 'fork/zerus'},
                          {'event': 'workflow_dispatch'}, {'event': 'pull_request'},
                          {'event': 'schedule'}, {'ref': 'refs/heads/topic'}):
            with self.subTest(overrides=overrides):
                self.assertEqual(evaluate(group, run_id=100, **overrides),
                                 evaluate(group, run_id=101, **overrides))
                self.assertEqual(evaluate(group, **overrides), 'ci-CI-' + overrides.get('ref', 'refs/heads/main'))
        self.assertEqual(evaluate(group, event='workflow_dispatch', test_ref='b' * 40), 'ci-CI-' + 'b' * 40)

    def test_dev_build_does_not_wait_on_the_legacy_test_lock(self):
        caller = job(self.ci, 'qualification')
        qualification = re.search(r'(?m)^      group: (.*)$', caller)[1]
        top = re.search(r'(?m)^  group: (.*)$', self.ci)[1]
        tail = re.search(r'(?m)^      group: (.*)$', job(self.ci, 'dev-tail'))[1]
        publisher = re.search(r'(?m)^  group: (.*)$', self.publisher)[1]
        # The old lock can still be held by a long regression run during rollout.
        # Build-only work must not inherit that dependency.
        for test_ref in ('', 'a' * 40):
            with self.subTest(test_ref=test_ref):
                legacy = 'ci-CI-' + (test_ref or 'refs/heads/main')
                self.assertEqual(self.selected(test_ref=test_ref), ['qualification'])
                self.assertEqual(concurrency_value(qualification, test_ref=test_ref), 'ci-main-dev-builds')
                self.assertNotEqual(concurrency_value(qualification, test_ref=test_ref), legacy)
                self.assertNotEqual(evaluate(top, test_ref=test_ref), legacy)
                self.assertNotIn(legacy, (tail, publisher))
        self.assertIn('      cancel-in-progress: false\n', caller)

    def test_non_dev_legacy_top_never_acquires_the_same_nested_lock(self):
        qualification = job(self.ci, 'qualification')
        child_group = re.search(r'(?m)^      group: (.*)$', qualification)[1]
        top_group = re.search(r'(?m)^  group: (.*)$', self.ci)[1]
        for overrides in ({'enabled': ''}, {'private': True}, {'repository': 'fork/zerus'},
                          {'event': 'pull_request', 'ref': 'refs/pull/7/merge'},
                          {'event': 'workflow_dispatch'},
                          {'event': 'workflow_dispatch', 'test_ref': 'b' * 40},
                          {'event': 'schedule'}, {'ref': 'refs/heads/topic'}):
            with self.subTest(overrides=overrides):
                self.assertNotEqual(concurrency_value(top_group, **overrides), concurrency_value(child_group, **overrides))
                self.assertFalse(evaluate(field(qualification, 'if'), **overrides))
                self.assertNotIn('qualification', self.selected(**overrides))
        self.assertEqual(self.selected(test_ref='b' * 40), ['review'])
        self.assertEqual(concurrency_value(child_group, test_ref='b' * 40), 'ci-main-dev-builds')

    def test_distinct_caller_locks_span_whole_phases_without_nested_self_lock(self):
        groups = []
        for name, callee in (('qualification', self.qualification), ('dev-tail', self.tail)):
            caller = job(self.ci, name)
            groups.append(re.search(r'(?m)^      group: (.*)$', caller)[1])
            self.assertIn('      cancel-in-progress: false\n', caller)
            self.assertNotIn('concurrency:', callee)
            self.assertNotRegex(caller + callee, r'(?m)^\s*queue:')
            # The lock is on the reusable caller, not a short admission step.
            self.assertIn('    uses: ./.github/workflows/ci-dev-', caller)
            self.assertNotIn('    runs-on:', caller)
        groups.append(re.search(r'(?m)^  group: (.*)$', self.publisher)[1])
        self.assertEqual(len(set(groups)), 3)
        self.assertIn('  cancel-in-progress: false\n', self.publisher)
        self.assertEqual(field(job(self.qualification, 'gate'), 'needs'), '[checks, bundle]')
        self.assertEqual(field(job(self.tail, 'dev'), 'needs'), '[dev-android, dev-macos]')
        dev = (ROOT / '.github/workflows/dev.yml').read_text()
        self.assertEqual(field(job(dev, 'channel'), 'needs'), '[desktop]')
        self.assertIn('types: [completed]', self.publisher)

    def test_qualification_gate_fails_closed_on_missing_or_failed_selected_bundle(self):
        code = compile(inline_python(job(self.qualification, 'gate')), 'Dev-qualification-gate', 'exec')
        for macos in ('', 'true'):
            for checks, bundle in itertools.product(('success', 'failure', 'cancelled', 'skipped'), repeat=2):
                success = checks == 'success' and bundle == ('success' if macos == 'true' else 'skipped')
                with self.subTest(macos=macos, checks=checks, bundle=bundle), patch.dict(os.environ,
                        {'CHECKS': checks, 'BUNDLE': bundle, 'MACOS': macos}):
                    if success:
                        exec(code, {})
                    else:
                        with self.assertRaises(SystemExit):
                            exec(code, {})

    def test_checks_and_bundle_begin_without_credentials_or_each_others_result(self):
        self.assertNotIn('secrets:', self.qualification)
        self.assertNotIn('environment:', self.qualification)
        for name in ('checks', 'bundle'):
            caller = job(self.qualification, name)
            self.assertNotIn('needs:', caller)
            self.assertTrue(self.helper.dev_selected(self.qualification, name, {}))
            for override in (dict(event='pull_request'), dict(event='workflow_dispatch'),
                    dict(event='schedule'), dict(private=True), dict(enabled=''),
                    dict(repository='fork/zerus'), dict(cancelled=True)):
                with self.subTest(name=name, override=override):
                    self.assertFalse(self.helper.dev_selected(self.qualification, name, {}, **override))
        self.assertFalse(self.helper.dev_selected(self.qualification, 'bundle', {}, macos=''))

    def test_same_run_unsigned_output_passes_only_through_the_guarded_tail(self):
        self.assertIn('value: ${{ jobs.bundle.outputs.release }}', self.qualification)
        caller = job(self.ci, 'dev-tail')
        self.assertIn('unsigned_release: ${{ needs.qualification.outputs.unsigned_release }}', caller)
        self.assertIn('unsigned_release: ${{ inputs.unsigned_release }}', job(self.tail, 'dev-macos'))
        self.assertIn('reuse_unsigned: true', job(self.tail, 'dev-macos'))
        self.assertNotIn('workflow_run:', self.qualification + self.tail)
        self.assertNotIn('workflow_dispatch:', self.qualification + self.tail)
        self.assertNotIn('run_id:', self.qualification + self.tail)

    def test_only_named_signers_cross_the_main_only_tail_bridge(self):
        names = {'ANDROID_KEYSTORE_BASE64', 'ANDROID_STORE_PASSWORD', 'ANDROID_KEY_ALIAS',
                 'ANDROID_KEY_PASSWORD', 'ANDROID_GOOGLE_SERVICES_JSON',
                 'MACOS_DEVELOPER_ID_P12', 'MACOS_DEVELOPER_ID_P12_PASSWORD',
                 'APPLE_NOTARY_API_KEY_P8', 'APPLE_NOTARY_API_KEY_ID', 'APPLE_NOTARY_API_ISSUER_ID'}
        caller = job(self.ci, 'dev-tail')
        self.assertEqual(dict(re.findall(r'(?m)^      (\w+): \$\{\{ secrets\.(\w+) \}\}$', caller)),
                         {name: name for name in names})
        for text in (self.ci, self.qualification, self.tail):
            self.assertNotIn('secrets: inherit', text)
        self.assertNotIn('secrets.', self.ci.replace(caller, ''))
        declarations = self.tail.split('\npermissions:', 1)[0]
        for name in names:
            # Disabled Mac must not add a signing prerequisite. The selected
            # existing macos-cask workflow still requires its signing inputs.
            required = 'true' if name.startswith('ANDROID_') else 'false'
            self.assertIn('      ' + name + ':\n        required: ' + required, declarations)
        self.assertRegex(self.tail, r'(?m)^cache-mode: none$')
        self.assertNotIn('actions/cache', self.tail)

    def test_legacy_full_suite_caller_names_are_retained(self):
        self.assertEqual(field(job(self.ci, 'automatic'), 'name'), 'Trusted main checks')
        self.assertEqual(field(job(self.ci, 'review'), 'name'), 'PR and manual checks')
        for name in ('automatic', 'review'):
            self.assertEqual(field(job(self.ci, name), 'uses'), './.github/workflows/checks.yml')
        nightly = (ROOT / '.github/workflows/nightly.yml').read_text()
        stable = (ROOT / '.github/workflows/release.yml').read_text()
        for text in (nightly, stable):
            verify = job(text, 'verify')
            for name in ('linux', 'arch', 'windows', 'ios'):
                self.assertIn('run_' + name + ': true', verify)
            self.assertEqual(field(verify, 'uses'), './.github/workflows/checks.yml')


if __name__ == '__main__':
    unittest.main()
