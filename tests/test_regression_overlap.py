"""Main regression source selection and its read-only coverage evidence."""
import contextlib
import http.client
import http.server
import importlib.util
import io
import json
import os
from pathlib import Path
import re
import tempfile
import threading
import unittest
from unittest.mock import patch
import urllib.request

import yaml

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location('overlap', ROOT / 'scripts/ci/regression-overlap.py')
overlap = importlib.util.module_from_spec(spec)
spec.loader.exec_module(overlap)
SHA = 'a' * 40
OTHER_SHA = 'b' * 40
REPOSITORY = {'id': overlap.REPOSITORY_ID, 'full_name': overlap.REPOSITORY}
REGRESSION_PREFIX = 'Main regression tests / '
FULL_CHECKS = yaml.load((ROOT / '.github/workflows/checks.yml').read_text(), Loader=yaml.BaseLoader)['jobs']
OTHER_PLATFORM = {'client-native-windows', 'ios', 'windows-tests', 'windows-encrypted-runtime',
                  'windows-desktop', 'windows-host', 'cli-parallel'}


def run(workflow='ci-regression.yml', **changes):
    default_event = 'workflow_run' if workflow == 'ci-regression.yml' else 'workflow_dispatch'
    details = dict(id=123, run_attempt=1, head_sha=OTHER_SHA if default_event == 'workflow_run' else SHA,
                   head_branch='main', repository=REPOSITORY.copy(), head_repository=REPOSITORY.copy(),
                   event=default_event, path='.github/workflows/' + workflow,
                   status='completed', conclusion='success')
    return details | changes


def job(name, *, attempt=1, run_id=123, conclusion='success', steps=()):
    return dict(name=name, run_id=run_id, run_attempt=attempt, status='completed',
                conclusion=conclusion, steps=list(steps) or [step('Complete job')])


def step(name, conclusion='success'):
    return dict(name=name, status='completed', conclusion=conclusion)


def suite(prefix=REGRESSION_PREFIX, **changes):
    jobs = []
    for key, declaration in FULL_CHECKS.items():
        if key in OTHER_PLATFORM:
            continue
        name = declaration['name']
        markers, = [execution for pattern, execution in overlap.MAIN_JOBS.items() if re.fullmatch(pattern, name)]
        jobs.append(job(prefix + name, steps=[step(marker) for marker in markers], **changes))
    return jobs


def pin(commit=SHA, **changes):
    return job(overlap.SELECTION_JOB, steps=[step(overlap.PIN_STEP + commit)], **changes)


def indexed_source(regression, **changes):
    return dict(name=overlap.ARTIFACT_PREFIX + SHA, workflow_run=dict(
        id=regression['id'], head_branch='main', head_sha=regression['head_sha'],
        repository_id=overlap.REPOSITORY_ID, head_repository_id=overlap.REPOSITORY_ID) | changes)


class Observer:
    def __init__(self, *, regression=None, candidates=None, jobs=None, artifacts=None, latest=SHA):
        self.regression = regression
        self.candidates = candidates or {}
        self.jobs = jobs or []
        self.latest = latest
        self.calls = []
        self.artifacts = artifacts
        if artifacts is None and regression:
            self.artifacts = [indexed_source(regression)]

    def __call__(self, path):
        self.calls.append(path)
        if path == 'git/ref/heads/main':
            return dict(ref='refs/heads/main', object=dict(type='commit', sha=self.latest))
        if path.startswith('actions/artifacts?name=' + overlap.ARTIFACT_PREFIX):
            return self.page('artifacts', self.artifacts or [])
        for workflow in ('release.yml', 'nightly.yml'):
            if path.startswith(f'actions/workflows/{workflow}/runs?head_sha='):
                return self.page('workflow_runs', self.candidates.get(workflow, []))
        if re.fullmatch(r'actions/runs/\d+/attempts/\d+/jobs\?per_page=100', path):
            return self.page('jobs', self.jobs)
        if self.regression and path == f"actions/runs/{self.regression['id']}":
            return self.regression
        raise AssertionError(path)

    @staticmethod
    def page(key, entries):
        return {key: entries, 'total_count': len(entries)}


class OverlapTests(unittest.TestCase):
    def test_main_job_inventory_and_execution_markers_match_selected_checks(self):
        from test_ci_security import inline_python, job as workflow_job

        checks = (ROOT / '.github/workflows/checks.yml').read_text()
        gate = compile(inline_python(workflow_job(checks, 'gate')), 'suite-gate', 'exec')
        enabled = set(FULL_CHECKS) - OTHER_PLATFORM - {'gate'}
        results = {name: {'result': 'success' if name in enabled else 'skipped'}
                   for name in FULL_CHECKS if name != 'gate'}
        with patch.dict(os.environ, RESULTS=json.dumps(results), RUN_LINUX='true', RUN_ARCH='true',
                        PR_DESKTOP='false', RUN_QUICK='true', RUN_CLIENT_CORE='true', RUN_CLIENT_FRONTEND='true',
                        RUN_RELAY='true', RUN_CONNECTOR='true', RUN_ANDROID='true', PARALLEL_CLI_TESTS='false',
                        RUN_MACOS='true', RUN_WINDOWS='false', RUN_IOS='false'), contextlib.redirect_stdout(io.StringIO()):
            exec(gate, {})
        names = [FULL_CHECKS[key]['name'] for key in enabled | {'gate'}]
        expected = {}
        for pattern, marker in overlap.MAIN_JOBS.items():
            name, = [name for name in names if re.fullmatch(pattern, name)]
            self.assertNotIn(name, expected)
            expected[name] = marker
        self.assertEqual(set(expected), set(names))
        for declaration in FULL_CHECKS.values():
            markers = expected.get(declaration['name'], ())
            if markers:
                step_names = [s['name'] if 'name' in s else 'Run ' + s.get('run', '').splitlines()[0]
                              if s.get('run') else '' for s in declaration['steps']]
                for marker in markers:
                    self.assertEqual(step_names.count(marker), 1, (marker, declaration['name']))

    def test_quick_policy_includes_every_contract_section(self):
        setup = {'Reclaim unused hosted Ubuntu tools', 'Linux tmux build dependencies',
                 'Pinned tmux with verified input-mode support', 'Rust cache identity'}
        for name, markers in [('fast', overlap.FAST_STEPS), ('quick', overlap.QUICK_STEPS)]:
            declared = {s['name'] for s in FULL_CHECKS[name]['steps'] if 'run' in s
                        and not s['run'].startswith('rustup toolchain install')
                        and not s['name'].startswith('Disk usage after') and s['name'] not in setup}
            self.assertEqual(declared, set(markers))

    def test_quick_early_failure_with_skipped_sections_is_incomplete(self):
        jobs = [pin(), *suite()]
        quick = next(j for j in jobs if '/ Quick checks' in j['name'])
        fast = next(j for j in jobs if '/ Fast checks' in j['name'])
        mutable = {s['name']: s for s in quick['steps'] + fast['steps']}
        quick['conclusion'] = jobs[-1]['conclusion'] = 'failure'
        mutable['Workflow trust boundary checks']['conclusion'] = 'skipped'
        mutable['Root Rust tests']['conclusion'] = 'skipped'
        fetch = Observer(regression=run(conclusion='failure'), jobs=jobs)
        self.assertTrue(overlap.admission(fetch, 99)['run_checks'])
        mutable['Workflow trust boundary checks']['conclusion'] = 'success'
        self.assertTrue(overlap.admission(fetch, 99)['run_checks'])
        mutable['Root Rust tests']['conclusion'] = 'failure'
        result = overlap.admission(fetch, 99)
        self.assertEqual((result['run_checks'], result['result']), (False, 'failure'))

    def test_resolve_at_admission_even_when_the_workflow_event_is_old(self):
        fetch = Observer(latest=OTHER_SHA)
        with patch.dict(os.environ, SOURCE_COMMIT=SHA, GITHUB_SHA=SHA):
            record = overlap.admission(fetch, 99)
        self.assertEqual(record, dict(source=OTHER_SHA, run_checks=True, reason='regression-due',
                                      run=None, result=None))
        self.assertEqual(fetch.calls[0], 'git/ref/heads/main')
        self.assertTrue(all(OTHER_SHA in path for path in fetch.calls[1:]))

    def test_reuse_real_pass_or_failure_with_a_different_wrapper_sha(self):
        for result in ('success', 'failure'):
            with self.subTest(result=result):
                jobs = [pin(), *suite()]
                jobs[-1]['conclusion'] = result
                fetch = Observer(regression=run(conclusion=result), jobs=jobs)
                self.assertEqual(overlap.admission(fetch, 99), dict(source=SHA, run_checks=False,
                                     reason='regression-complete', run=123, result=result))
                self.assertFalse(any('nightly.yml' in path or 'release.yml' in path for path in fetch.calls))

    def test_wrong_pin_untrusted_artifact_and_current_run_are_no_coverage(self):
        for previous, pin_job, own_run in (
                (run(), pin(OTHER_SHA), 99),
                (run('nightly.yml'), pin(), 99),
                (run(head_repository={'full_name': 'fork/zerus'}), pin(), 99),
                (run(), pin(), 123),
                (run(), job(overlap.SELECTION_JOB), 99)):
            with self.subTest(previous=previous, pin_job=pin_job, own_run=own_run):
                fetch = Observer(regression=previous, jobs=[pin_job, *suite()])
                self.assertTrue(overlap.admission(fetch, own_run)['run_checks'])

    def test_index_binds_positive_upstream_repository_and_wrapper_identity(self):
        upstream = run()
        cases = (
            (upstream, dict(repository_id=None, head_repository_id=None)),
            (upstream, dict(repository_id=17, head_repository_id=17)),
            (upstream, dict(head_repository_id=17)),
            (upstream, dict(head_sha=SHA)),
            (run(repository={'full_name': overlap.REPOSITORY, 'id': 17}), {}),
            (run(head_repository={'full_name': overlap.REPOSITORY, 'id': 17}), {}),
            (run(repository=None, head_repository=None), {}),
        )
        for previous, change in cases:
            with self.subTest(previous=previous, change=change):
                fetch = Observer(regression=previous, jobs=[pin(), *suite()],
                                 artifacts=[indexed_source(previous, **change)])
                self.assertTrue(overlap.admission(fetch, 99)['run_checks'])
        alias = indexed_source(upstream, head_sha=SHA)
        authentic = indexed_source(upstream)
        fetch = Observer(regression=upstream, jobs=[pin(), *suite()], artifacts=[alias, authentic])
        self.assertFalse(overlap.admission(fetch, 99)['run_checks'])

    def test_index_rejects_paired_missing_or_malformed_wrapper_sha(self):
        for value in (None, '', 'short', 'A' * 40, 'g' * 40, 42):
            with self.subTest(value=value):
                previous = run(head_sha=value)
                index = indexed_source(previous)
                fetch = Observer(regression=previous, jobs=[pin(), *suite()], artifacts=[index])
                self.assertTrue(overlap.admission(fetch, 99)['run_checks'])
        previous = run()
        index = indexed_source(previous)
        del previous['head_sha'], index['workflow_run']['head_sha']
        fetch = Observer(regression=previous, jobs=[pin(), *suite()], artifacts=[index])
        self.assertTrue(overlap.admission(fetch, 99)['run_checks'])

    def test_cancelled_missing_and_setup_only_attempts_retry(self):
        for damaged in ('cancelled-run', 'cancelled-lane', 'skipped-lane', 'missing-lane',
                        'setup-failure', 'false-green', 'duplicate-lane', 'missing-gate'):
            with self.subTest(damaged=damaged):
                jobs = [pin(), *suite()]
                cli = next(j for j in jobs if j['name'].endswith('/ CLI (ubuntu-24.04)'))
                gate = jobs[-1]
                previous = run(conclusion='cancelled' if damaged == 'cancelled-run' else 'failure')
                gate['conclusion'] = 'failure'
                if damaged in ('cancelled-lane', 'skipped-lane'):
                    cli['conclusion'] = damaged.removesuffix('-lane')
                elif damaged == 'missing-lane':
                    jobs.remove(cli)
                elif damaged == 'setup-failure':
                    cli['conclusion'] = 'failure'
                    cli['steps'] = [step('Set up job', 'failure')]
                elif damaged == 'false-green':
                    gate['conclusion'] = 'success'
                    cli['conclusion'] = 'failure'
                elif damaged == 'duplicate-lane':
                    jobs.append(cli.copy())
                elif damaged == 'missing-gate':
                    jobs.remove(gate)
                decision = overlap.admission(Observer(regression=previous, jobs=jobs), 99)
                self.assertTrue(decision['run_checks'])
                self.assertIsNone(decision['result'])

    def test_only_complete_current_attempt_can_write_index(self):
        for result in ('success', 'failure', None):
            with self.subTest(result=result), tempfile.TemporaryDirectory(prefix='zerus-overlap-index-') as tmp:
                output = Path(tmp) / 'output'
                marker = Path(tmp) / 'main-regression-source.txt'
                env = dict(GITHUB_RUN_ID='123', GITHUB_RUN_ATTEMPT='2', SOURCE_COMMIT=SHA,
                           RUNNER_TEMP=tmp, GITHUB_OUTPUT=str(output))
                with patch.dict(os.environ, env), \
                        patch.object(overlap, 'completed_regression', return_value=result) as inspect, \
                        contextlib.redirect_stdout(io.StringIO()) as log:
                    overlap.main(index=True)
                self.assertEqual(inspect.call_args.args[1:], (123, 2, SHA))
                self.assertEqual(json.loads(log.getvalue()),
                                 dict(source=SHA, complete=result is not None, result=result))
                if result:
                    self.assertEqual(marker.read_text(), SHA + '\n')
                    self.assertEqual(output.read_text(), 'complete=true\n')
                else:
                    self.assertFalse(marker.exists())
                    self.assertEqual(output.read_text(), 'complete=false\n')

    def test_index_requires_its_own_trusted_attempt_and_successful_pin(self):
        active = run(run_attempt=2, status='in_progress', conclusion=None)
        jobs = [pin(attempt=2), *suite(attempt=2)]
        fetch = Observer(regression=active, jobs=jobs)
        self.assertEqual(overlap.completed_regression(fetch, 123, 2, SHA), 'success')
        with self.assertRaisesRegex(ValueError, 'trusted run attempt'):
            overlap.completed_regression(fetch, 123, 1, SHA)
        with self.assertRaisesRegex(ValueError, 'matching source'):
            overlap.completed_regression(fetch, 123, 2, OTHER_SHA)
        jobs.pop()
        self.assertIsNone(overlap.completed_regression(fetch, 123, 2, SHA))
        cancelled = Observer(regression=active | dict(status='completed', conclusion='cancelled'),
                             jobs=[pin(attempt=2), *suite(attempt=2)])
        self.assertIsNone(overlap.completed_regression(cancelled, 123, 2, SHA))

    def test_older_attempt_marker_does_not_cover_new_attempt(self):
        jobs = [pin(), *suite()]
        fetch = Observer(regression=run(run_attempt=2), jobs=jobs)
        with self.assertRaisesRegex(ValueError, 'observed run attempt'):
            overlap.admission(fetch, 99)

    def test_running_exact_regression_is_deferred_with_no_pass(self):
        fetch = Observer(regression=run(status='in_progress', conclusion=None), jobs=[pin()])
        self.assertEqual(overlap.admission(fetch, 99), dict(source=SHA, run_checks=False,
                         reason='regression-active', run=123, result=None))

    def test_exact_candidate_is_deferred_even_while_lanes_are_reserved(self):
        for workflow in ('release.yml', 'nightly.yml'):
            for status in ('queued', 'pending', 'in_progress', 'waiting'):
                with self.subTest(workflow=workflow, status=status):
                    fetch = Observer(candidates={workflow: [run(workflow, status=status, conclusion=None)]})
                    record = overlap.admission(fetch, 99)
                    self.assertFalse(record['run_checks'])
                    self.assertEqual(record['reason'], 'candidate-active')
                    self.assertIsNone(record['result'])

    def test_other_candidate_source_or_actor_never_suppresses_main(self):
        for change in (dict(head_sha=OTHER_SHA), dict(head_branch='topic'),
                       dict(head_repository={'full_name': 'example/zerus'}),
                       dict(event='pull_request'), dict(path='.github/workflows/ci.yml')):
            with self.subTest(change=change):
                fetch = Observer(candidates={'nightly.yml': [run('nightly.yml', status='in_progress', **change)]})
                self.assertTrue(overlap.admission(fetch, 99)['run_checks'])

    def test_scheduled_nightly_uses_verify_and_manual_nightly_uses_review(self):
        for event, prefix in (('schedule', 'verify / '), ('workflow_dispatch', 'review / ')):
            with self.subTest(event=event):
                run_list = [run('nightly.yml', event=event, conclusion='failure')]
                jobs = suite(prefix)
                jobs[-1]['conclusion'] = 'failure'
                fetch = Observer(candidates={'nightly.yml': run_list}, jobs=jobs)
                record = overlap.admission(fetch, 99)
                self.assertEqual((record['reason'], record['result']), ('candidate-complete', 'failure'))
                run_list[0]['conclusion'] = 'cancelled'
                self.assertTrue(overlap.admission(fetch, 99)['run_checks'])

    def test_stable_requires_its_source_recipe_and_all_main_lanes(self):
        fetch = Observer(candidates={'release.yml': [run('release.yml')]}, jobs=suite('verify / '))
        self.assertTrue(overlap.admission(fetch, 99)['run_checks'])
        fetch.jobs.append(job('Stable source recipe / source',
                              steps=[step('Build and check the exact source recipe')]))
        for platform in ('ubuntu-24.04', 'macos-15'):
            self.assertTrue(overlap.admission(fetch, 99)['run_checks'])
            fetch.jobs.append(job(f'verify / CLI Rust tests ({platform})', steps=[step('Run CLI Rust tests')]))
        self.assertTrue(overlap.admission(fetch, 99)['run_checks'])
        fetch.jobs.append(job('verify / CLI native contracts (ubuntu-24.04)',
                              steps=[step('Keyless latest Codex, Claude Code and OpenCode compatibility')]))
        self.assertFalse(overlap.admission(fetch, 99)['run_checks'])
        fetch.jobs[0]['conclusion'] = 'cancelled'
        self.assertTrue(overlap.admission(fetch, 99)['run_checks'])

    def test_capped_candidate_history_can_defer_but_cannot_admit_unknown_work(self):
        statuses = [run('nightly.yml', id=100 + n, conclusion='cancelled') for n in range(20)]

        def fetch(path):
            if 'nightly.yml' in path:
                return dict(workflow_runs=statuses, total_count=21)
            return Observer()(path)

        with self.assertRaisesRegex(ValueError, 'Candidate history exceeds'):
            overlap.admission(fetch, 99)
        statuses[-1]['status'] = 'queued'
        self.assertEqual(overlap.admission(fetch, 99)['reason'], 'candidate-active')

    def test_truncated_or_oversized_census_is_not_a_decision(self):
        for response in (dict(total_count=1, artifacts=[]), dict(total_count=101, artifacts=[{}] * 101)):
            with self.subTest(response=response):
                def fetch(path):
                    return Observer()(path) if path == 'git/ref/heads/main' else response
                with self.assertRaisesRegex(ValueError, 'Incomplete or oversized'):
                    overlap.admission(fetch, 99)

    def test_false_or_invalid_main_ref_is_not_executed(self):
        for ref, kind, sha in (('refs/heads/topic', 'commit', SHA),
                               ('refs/heads/main', 'tag', SHA),
                               ('refs/heads/main', 'commit', 'main')):
            with self.subTest(ref=ref, kind=kind, sha=sha):
                with self.assertRaisesRegex(ValueError, 'Invalid upstream main commit'):
                    overlap.admission(lambda _: dict(ref=ref, object=dict(type=kind, sha=sha)), 99)

    def test_real_truncated_chunked_response_marks_admission_unavailable(self):
        class Truncated(http.server.BaseHTTPRequestHandler):
            def log_message(self, *_): pass

            def do_GET(self):
                self.send_response(200)
                self.send_header('Transfer-Encoding', 'chunked')
                self.end_headers()
                self.wfile.write(b'10\r\nabc')
                self.wfile.flush()
                self.close_connection = True

        with http.server.HTTPServer(('127.0.0.1', 0), Truncated) as server:
            server.timeout = 2
            thread = threading.Thread(target=server.handle_request, daemon=True)
            thread.start()
            opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
            try:
                with patch.object(overlap.urllib.request, 'urlopen',
                                  lambda _request, timeout: opener.open(f'http://127.0.0.1:{server.server_port}', timeout=timeout)):
                    self.assert_closed()
            finally:
                thread.join(3)
                self.assertFalse(thread.is_alive())

    def assert_closed(self):
        with tempfile.TemporaryDirectory(prefix='zerus-overlap-output-') as tmp:
            output = Path(tmp) / 'output'
            with patch.dict(os.environ, GITHUB_RUN_ID='99', GH_TOKEN='fixture', GITHUB_OUTPUT=str(output)):
                with self.assertRaisesRegex(SystemExit, 'Main regression observation unavailable'):
                    overlap.main()
            self.assertFalse(output.exists())

    def test_network_and_invalid_response_cannot_emit_admission(self):
        for error in (OSError('unavailable'), http.client.IncompleteRead(b'partial'), ValueError('invalid')):
            with self.subTest(error=error), patch.object(overlap, 'admission', side_effect=error):
                self.assert_closed()

    def test_completed_red_noop_retains_exact_source_and_failure(self):
        with tempfile.TemporaryDirectory(prefix='zerus-overlap-output-') as tmp:
            output, summary = Path(tmp) / 'output', Path(tmp) / 'summary'
            record = dict(source=SHA, run_checks=False, reason='regression-complete', run=123, result='failure')
            with patch.dict(os.environ, GITHUB_RUN_ID='99', GITHUB_OUTPUT=str(output), GITHUB_STEP_SUMMARY=str(summary)), \
                    patch.object(overlap, 'admission', return_value=record), contextlib.redirect_stdout(io.StringIO()) as log:
                overlap.main()
            self.assertEqual(output.read_text(), 'source=' + SHA + '\nrun_checks=false\n')
            self.assertEqual(json.loads(log.getvalue()), record)
            self.assertIn('**failure**', summary.read_text())


if __name__ == '__main__':
    unittest.main()
