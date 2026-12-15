"""Dev build readiness is independent of reported regression failures."""
import os
from pathlib import Path
import re
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import yaml

import test_ci_security as security
from test_ci_security import field, inline_python, job

ROOT = Path(__file__).resolve().parents[1]
WORKFLOWS = ROOT / '.github/workflows'


class DevReadiness(unittest.TestCase):
    def setUp(self):
        self.ci = (WORKFLOWS / 'ci.yml').read_text()
        self.build = (WORKFLOWS / 'ci-dev-qualification.yml').read_text()
        self.regression = (WORKFLOWS / 'ci-regression.yml').read_text()

    def test_main_dev_build_has_no_regression_dependency(self):
        arch = job(self.build, 'checks')
        self.assertEqual(field(arch, 'uses'), './.github/workflows/dev-arch.yml')
        self.assertNotIn('checks.yml', self.build)
        self.assertIn('run_tests: false', job(self.build, 'bundle'))
        self.assertNotIn('ci-regression.yml', self.ci + self.build)
        self.assertEqual(field(job(self.ci, 'dev-tail'), 'needs'), '[gate, qualification, automatic]')
        arch_build = (WORKFLOWS / 'dev-arch.yml').read_text()
        self.assertIn('ZERUS_RELEASE_CHANNEL=dev', arch_build)
        self.assertIn('scripts/build-arch-package.sh --build-only', arch_build)
        self.assertIn('scripts/check-installed-package.py', arch_build)

    def test_successful_packages_admit_dev_with_each_regression_result(self):
        code = compile(inline_python(job(self.build, 'gate')), 'Dev-build-gate', 'exec')
        for result in ('success', 'failure', 'cancelled', 'skipped'):
            with self.subTest(regression=result), patch.dict(os.environ, {
                    'CHECKS': 'success', 'BUNDLE': 'success', 'MACOS': 'true',
                    'REGRESSION': result}):
                exec(code, {})

    def test_missing_or_failed_builds_still_refuse_dev(self):
        code = compile(inline_python(job(self.build, 'gate')), 'Dev-build-gate', 'exec')
        for component in ('CHECKS', 'BUNDLE'):
            for result in ('failure', 'cancelled', 'skipped'):
                env = {'CHECKS': 'success', 'BUNDLE': 'success', 'MACOS': 'true'}
                env[component] = result
                with self.subTest(component=component, result=result), patch.dict(os.environ, env):
                    with self.assertRaises(SystemExit):
                        exec(code, {})

    def regression_evaluate(self, expression, *, event='push', branch='main', ref='refs/heads/main',
                            repository='ufna/zerus', source_repository='ufna/zerus',
                            source_path='.github/workflows/ci.yml', private=False,
                            enabled='true', conclusion='success', event_name='workflow_run',
                            observer='success', run_checks='true', source='a' * 40,
                            matrix='success', cancelled=False, run_id=100):
        expression = expression.strip().removeprefix('${{').removesuffix('}}').strip()
        expression = expression.replace('&&', ' and ').replace('||', ' or ')
        expression = re.sub(r'!(?!=)', 'not ', expression)
        expression = re.sub(r"(?<!')\bfalse\b(?!')", 'False', expression)
        return eval(expression, {'__builtins__': {}}, {
            'cancelled': lambda: cancelled,
            'format': lambda template, *values: template.format(*values),
            'needs': SimpleNamespace(checks=SimpleNamespace(result=matrix), overlap=SimpleNamespace(
                result=observer, outputs=SimpleNamespace(run_checks=run_checks.casefold(), source=source))),
            'github': SimpleNamespace(repository=repository, ref=ref, run_id=run_id, event_name=event_name,
                event=SimpleNamespace(repository=SimpleNamespace(private=private), workflow_run=SimpleNamespace(
                    event=event, path=source_path, head_branch=branch, conclusion=conclusion,
                    head_repository=SimpleNamespace(full_name=source_repository)))),
            'vars': SimpleNamespace(DEV_DESKTOP_UPDATES_ENABLED=enabled, DEV_ANDROID_UPDATES_ENABLED=enabled),
        })

    def test_regression_wakes_on_success_failure_cancellation_and_schedule(self):
        selection = field(job(self.regression, 'overlap'), 'if')
        for result in ('success', 'failure', 'cancelled'):
            self.assertTrue(self.regression_evaluate(selection, conclusion=result))
        self.assertTrue(self.regression_evaluate(selection, event_name='schedule', event='not-a-push'))
        definition = yaml.load(self.regression, Loader=yaml.BaseLoader)
        self.assertEqual(definition['on']['workflow_run'],
                         dict(workflows=['CI'], types=['completed'], branches=['main']))
        self.assertEqual(definition['on']['schedule'], [{'cron': '13,43 * * * *'}])
        self.assertEqual(set(definition['jobs']), {'overlap', 'checks', 'index'})
        self.assertIn("if: steps.selection.outputs.run_checks == 'true'", self.regression)
        self.assertNotIn('continue-on-error', self.regression)

    def test_matrix_requires_positive_admission_and_pinned_source(self):
        checks = job(self.regression, 'checks')
        expression = field(checks, 'if')
        self.assertEqual(field(checks, 'uses'), './.github/workflows/checks.yml')
        self.assertIn('ref: ${{ needs.overlap.outputs.source }}', checks)
        for observer in ('success', 'failure', 'skipped', 'cancelled'):
            for run_checks in ('', 'false', 'true', 'TrUe'):
                for source in ('', 'a' * 40):
                    with self.subTest(observer=observer, run_checks=run_checks, source=source):
                        expected = bool(source) and observer == 'success' and run_checks.casefold() == 'true'
                        self.assertEqual(self.regression_evaluate(expression, observer=observer,
                                                                  run_checks=run_checks, source=source), expected)
                        self.assertFalse(self.regression_evaluate(expression, observer=observer,
                                                                  run_checks=run_checks, source=source,
                                                                  cancelled=True))

    def test_idle_tick_selects_only_the_read_only_selector(self):
        definition = yaml.load(self.regression, Loader=yaml.BaseLoader)
        selector = definition['jobs']['overlap']
        self.assertEqual(selector['permissions'], {'contents': 'read', 'actions': 'read'})
        self.assertEqual(selector['cache-mode'], 'none')
        self.assertFalse(any('upload-artifact' in step.get('uses', '') for step in selector['steps']))
        index = field(job(self.regression, 'index'), 'if')
        self.assertFalse(self.regression_evaluate(index, run_checks='false', matrix='skipped'))
        self.assertFalse(self.regression_evaluate(index, matrix='cancelled'))
        self.assertFalse(self.regression_evaluate(index, cancelled=True))
        self.assertTrue(self.regression_evaluate(index, matrix='failure'))
        self.assertTrue(self.regression_evaluate(index, matrix='success'))

    def test_trusted_wakeups_share_one_non_preemptive_slot(self):
        concurrency = yaml.load(self.regression, Loader=yaml.BaseLoader)['concurrency']
        group = concurrency['group']
        self.assertEqual(concurrency['cancel-in-progress'], 'false')
        self.assertNotIn('queue', concurrency)
        for context in (dict(run_id=101, conclusion='cancelled'), dict(run_id=102, conclusion='success'),
                        dict(run_id=103, event_name='schedule')):
            self.assertEqual(self.regression_evaluate(group, **context), 'ci-regression-main')

    def test_paused_dev_still_selects_and_coalesces_regression(self):
        group = yaml.load(self.regression, Loader=yaml.BaseLoader)['concurrency']['group']
        for enabled in ('', 'false', 'true'):
            for event_name in ('workflow_run', 'schedule'):
                context = dict(enabled=enabled, event_name=event_name)
                self.assertTrue(self.regression_evaluate(field(job(self.regression, 'overlap'), 'if'), **context))
                self.assertEqual(self.regression_evaluate(group, **context), 'ci-regression-main')

    def test_late_candidates_queue_by_tested_source_without_displacing_a_gate(self):
        for workflow, names, source in [('ci-regression', ['checks'], 'needs.overlap.outputs.source'),
                                        ('release', ['verify'], 'github.sha'),
                                        ('nightly', ['verify', 'review'], 'github.sha')]:
            jobs = yaml.load((WORKFLOWS / (workflow + '.yml')).read_text(), Loader=yaml.BaseLoader)['jobs']
            for name in names:
                self.assertEqual(jobs[name]['concurrency'], {
                    'group': 'verify-source-${{ ' + source + ' }}',
                    'cancel-in-progress': 'false', 'queue': 'max'})
                self.assertEqual(jobs[name]['with']['ref'], '${{ ' + source + ' }}')

    def test_other_sources_cannot_enter_or_displace_main_regression(self):
        selection = field(job(self.regression, 'overlap'), 'if')
        group = yaml.load(self.regression, Loader=yaml.BaseLoader)['concurrency']['group']
        for context in (dict(event='pull_request'), dict(branch='topic'), dict(ref='refs/heads/topic'),
                        dict(repository='example/zerus'), dict(source_repository='example/zerus'),
                        dict(source_path='.github/workflows/nightly.yml'), dict(private=True),
                        dict(event_name='workflow_dispatch'),
                        dict(event_name='schedule', ref='refs/heads/topic'),
                        dict(event_name='schedule', repository='example/zerus')):
            with self.subTest(context=context):
                self.assertFalse(self.regression_evaluate(selection, **context))
                self.assertEqual(self.regression_evaluate(group, run_id=88, **context),
                                 'ci-regression-unused-88')
        self.assertNotRegex(self.regression, r'(?m)^\s*(?:secrets:|environment:|contents: write|actions: write)')
        self.assertIn('cache-mode: read', self.regression)
        self.assertIn('save_caches: false', self.regression)

    def test_dev_package_remains_main_only_and_cache_writes_are_scoped(self):
        arch = (WORKFLOWS / 'dev-arch.yml').read_text()
        helper = security.WorkflowSecurityTests()
        self.assertTrue(helper.dev_selected(arch, 'arch-package', {}))
        for context in (dict(event='pull_request'), dict(event='workflow_run'),
                        dict(ref='refs/heads/topic'), dict(repository='example/zerus'),
                        dict(private=True), dict(enabled=''), dict(cancelled=True)):
            with self.subTest(context=context):
                self.assertFalse(helper.dev_selected(arch, 'arch-package', {}, **context))
        self.assertNotIn('secrets', arch)

    def test_publisher_and_sequence_keep_the_existing_ci_origin(self):
        publisher = (WORKFLOWS / 'publish-dev.yml').read_text()
        self.assertIn('workflows: [CI]', publisher)
        self.assertNotIn('CI regression', publisher)
        self.assertIn("WORKFLOW = '.github/workflows/ci.yml'", (ROOT / 'scripts/dev_updates.py').read_text())
        self.assertIn("github.run_number", (WORKFLOWS / 'dev-arch.yml').read_text())


if __name__ == '__main__':
    unittest.main()
