#!/usr/bin/env python3
"""Admit one main regression against the live tip after its slot opens."""
import argparse
import json
import os
from pathlib import Path
import re
import time
import urllib.request

REPOSITORY = 'ufna/zerus'
REPOSITORY_ID = 1409271001
REGRESSION = 'ci-regression.yml'
SELECTION_JOB = 'Select latest main regression'
PIN_STEP = 'Pin main regression source '
ARTIFACT_PREFIX = 'main-regression-source-'
ACTIVE = {'requested', 'queued', 'pending', 'waiting', 'in_progress'}
RESULTS = {'success', 'failure'}
# Quick can be red before it reaches the root and crate suites. Every
# required test section must have a result before the whole lane is reusable.
FAST_STEPS = (
    'Source and privacy contracts',
    'No dot separators in the web UI',
    'Desktop client measurement page',
    'Standalone speech HTTP contracts',
    'Release publication contract checks',
    'Credential-free release scheduling and archive controls',
    'Windows installer and runtime prerequisite contracts',
    'Linux package staging contracts',
    'Linux desktop service registration contracts',
    'Hosted Ubuntu disk cleanup contracts',
    'Workflow trust boundary checks',
    'Scan the tree and all history for secrets',
    'Validate GitHub Actions',
    'PR coverage and source documentation contracts',
)
QUICK_STEPS = (
    'Root Rust tests',
    'Client readiness fixture matches root service status',
    'Replica crates (format, lints, tests, golden vectors, the mobile binding surface)',
    'Ordinary file lock crate (format, lints, owner and fork tests)',
    'Watch protocol crate (format, lints, tests)',
    'Team plan crate (format, lints, tests)',
    'Mobile task edit crate (format, lints, tests)',
    'Desktop crates (format, lints, tests)',
    'Freedesktop notification wire crate (format, lints, private bus tests)',
    'Rust license notices',
)

# Match the shared matrix's selected lanes. The Rust versions can advance
# without changing the scheduling policy.
MAIN_JOBS = {
    r'Resolve commit': ('Record exact test commit and selected coverage',),
    r'Fast checks': FAST_STEPS,
    r'Quick checks \(Rust [^)]+\)': QUICK_STEPS,
    r'Desktop frontend tests and build': ('Run npm test',),
    r'Desktop client core checks \(format, lints, tests\)': ('Desktop client core crate (format, lints, tests)',),
    r'Rust relay \(v1, PostgreSQL and connector contracts\)': ('Rust format, lint and PostgreSQL storage contracts',),
    r'Rust mobile connector \(Rust [^)]+ and black-box suites\)': ('Vector, binary and handoff tests',),
    r'Rust mobile connector on macOS \(smoke\)': ('Unit, vector and binary tests',),
    r'Android unit tests and lint': ('Unit tests and release lint',),
    r'Desktop client native checks \(ubuntu-24\.04\)': ('Media and video tests and Tauri media clippy',),
    r'Desktop client core checks \(macos-15\)': ('Core tests',),
    r'Desktop client Tauri checks \(macos-15\)': ('Tauri tests',),
    r'CLI \(ubuntu-24\.04\)': ('Run bash scripts/ci/cli.sh',),
    r'macOS CLI unit and debug build': ('Complete original unit, debug and fake-agent builds',),
    r'macOS CLI integration and release': ('Original smoke, Python integration and release build',),
    r'macOS latest real-agent contracts': ('Keyless latest Codex, Claude Code and OpenCode compatibility',),
    r'CLI \(macos-15\)': (),
    r'macOS CLI Clippy \(check only\)': ('Root CLI Clippy for macOS, all targets',),
    r'Arch package': ('Build and check package',),
    r'Suite results': (),
}


def page(fetch, path, key, limit):
    reply = fetch(path)
    entries, total = reply[key], reply['total_count']
    if not isinstance(entries, list) or type(total) is not int or len(entries) != min(total, limit):
        raise ValueError(f'Incomplete or oversized {key} listing')
    return entries, total > limit


def records(fetch, path, key, limit):
    entries, more = page(fetch, path, key, limit)
    if more:
        raise ValueError(f'Incomplete or oversized {key} listing')
    return entries


def positive_id(value):
    if type(value) is not int or value <= 0:
        raise ValueError('Invalid run or attempt identity')
    return value


def latest_main(fetch):
    ref = fetch('git/ref/heads/main')
    target = ref['object']
    if (ref['ref'] != 'refs/heads/main' or target['type'] != 'commit'
            or not re.fullmatch(r'[0-9a-f]{40}', target['sha'])):
        raise ValueError('Invalid upstream main commit')
    return target['sha']


def trusted_run(run, workflow, events):
    repository = run.get('repository') or {}
    head_repository = run.get('head_repository') or {}
    return (run['path'] == '.github/workflows/' + workflow and run['event'] in events
            and run['head_branch'] == 'main'
            and repository.get('id') == REPOSITORY_ID and repository.get('full_name') == REPOSITORY
            and head_repository.get('id') == REPOSITORY_ID and head_repository.get('full_name') == REPOSITORY)


def attempt_jobs(fetch, run):
    run_id, attempt = positive_id(run['id']), positive_id(run['run_attempt'])
    jobs = records(fetch, f'actions/runs/{run_id}/attempts/{attempt}/jobs?per_page=100', 'jobs', 100)
    if any(j['run_id'] != run_id or j['run_attempt'] != attempt for j in jobs):
        raise ValueError('Jobs do not belong to the observed run attempt')
    return jobs


def finished_job(job, required_steps=()):
    steps = job['steps']
    if job['status'] != 'completed' or job['conclusion'] not in RESULTS or not steps:
        return False
    for name in required_steps:
        named = [step for step in steps if step['name'] == name]
        if len(named) != 1 or named[0]['status'] != 'completed' or named[0]['conclusion'] not in RESULTS:
            return False
    return True


def suite_result(jobs, prefix, *, stable=False):
    """A failed suite can count as executed only when all main lanes ran."""
    suite = [j for j in jobs if j['name'].startswith(prefix)]
    conclusions = {}
    for pattern, execution in MAIN_JOBS.items():
        matches = [j for j in suite if re.fullmatch(pattern, j['name'][len(prefix):])]
        if len(matches) != 1 or not finished_job(matches[0], execution):
            return None
        conclusions[pattern] = matches[0]['conclusion']
    if conclusions['Resolve commit'] != 'success':
        return None
    if stable:
        # A cancelled or never-started release runner leaves coverage incomplete.
        for name, marker in (
                ('CLI Rust tests (ubuntu-24.04)', 'Run CLI Rust tests'),
                ('CLI Rust tests (macos-15)', 'Run CLI Rust tests'),
                ('CLI native contracts (ubuntu-24.04)', 'Keyless latest Codex, Claude Code and OpenCode compatibility')):
            matches = [j for j in suite if j['name'] == prefix + name]
            if len(matches) != 1 or not finished_job(matches[0], (marker,)):
                return None
            conclusions[name] = matches[0]['conclusion']
        # Stable's verify/Arch package delegates check() to the source recipe.
        recipes = [j for j in jobs if j['name'].startswith('Stable source recipe / ')]
        if not (len(recipes) == 1 and finished_job(recipes[0], ('Build and check the exact source recipe',))
                and recipes[0]['conclusion'] == 'success'):
            return None
    result = conclusions['Suite results']
    if result == 'success' and 'failure' in conclusions.values():
        return None
    return result


def pinned_source(jobs, commit):
    # An index entry can outlive a rerun selecting another SHA. Check the
    # successful pin step on the observed attempt without downloading it.
    pins = [j for j in jobs if j['name'] == SELECTION_JOB and j['status'] == 'completed'
            and j['conclusion'] == 'success']
    return len(pins) == 1 and any(s['name'] == PIN_STEP + commit and s['conclusion'] == 'success'
                                  for s in pins[0]['steps'])


def completed_regression(fetch, run_id, attempt, commit):
    if not re.fullmatch(r'[0-9a-f]{40}', commit):
        raise ValueError('Invalid pinned main source')
    run = fetch(f'actions/runs/{run_id}')
    if (run['id'] != run_id or run['run_attempt'] != attempt
            or not trusted_run(run, REGRESSION, {'workflow_run', 'schedule'})):
        raise ValueError('Coverage job does not belong to the trusted run attempt')
    if run['status'] == 'completed' and run['conclusion'] not in RESULTS:
        return None
    jobs = attempt_jobs(fetch, run)
    if not pinned_source(jobs, commit):
        raise ValueError('Coverage job has no matching source selection')
    return suite_result(jobs, 'Main regression tests / ')


def recorded_regression(fetch, commit, own_run):
    name = ARTIFACT_PREFIX + commit
    artifacts = records(fetch, f'actions/artifacts?name={name}&per_page=100', 'artifacts', 100)
    seen = set()
    for artifact in artifacts:
        run_ref = artifact.get('workflow_run') or {}
        wrapper_sha = run_ref.get('head_sha')
        if (artifact['name'] != name or run_ref.get('head_branch') != 'main'
                or run_ref.get('repository_id') != REPOSITORY_ID
                or run_ref.get('head_repository_id') != REPOSITORY_ID
                or not isinstance(wrapper_sha, str) or not re.fullmatch(r'[0-9a-f]{40}', wrapper_sha)):
            continue
        run_id = positive_id(run_ref['id'])
        if run_id == own_run or run_id in seen:
            continue
        run = fetch(f'actions/runs/{run_id}')
        if run['id'] != run_id:
            raise ValueError('Artifact index points to a different run')
        if (not trusted_run(run, REGRESSION, {'workflow_run', 'schedule'})
                or wrapper_sha != run.get('head_sha')):
            continue
        seen.add(run_id)
        if run['status'] not in ACTIVE and (run['status'] != 'completed' or run['conclusion'] not in RESULTS):
            continue
        jobs = attempt_jobs(fetch, run)
        if not pinned_source(jobs, commit):
            continue
        if run['status'] in ACTIVE:
            return 'regression-active', run_id, None
        result = suite_result(jobs, 'Main regression tests / ')
        if result:
            return 'regression-complete', run_id, result
    return None


def candidate_cover(fetch, commit):
    more_candidates = False
    for workflow, events in (('release.yml', {'workflow_dispatch'}), ('nightly.yml', {'workflow_dispatch', 'schedule'})):
        runs, more = page(fetch, f'actions/workflows/{workflow}/runs?head_sha={commit}&branch=main&per_page=20',
                          'workflow_runs', 20)
        more_candidates |= more
        for run in runs:
            if run['head_sha'] != commit or not trusted_run(run, workflow, events):
                continue
            run_id = positive_id(run['id'])
            if run['status'] in ACTIVE:
                # Even an admitted candidate still setting up reserves this SHA.
                return 'candidate-active', run_id, None
            if run['status'] != 'completed':
                raise ValueError('Unknown exact-source candidate status')
            if run['conclusion'] not in RESULTS:
                continue
            prefix = 'review / ' if workflow == 'nightly.yml' and run['event'] == 'workflow_dispatch' else 'verify / '
            result = suite_result(attempt_jobs(fetch, run), prefix, stable=workflow == 'release.yml')
            if result:
                return 'candidate-complete', run_id, result
    if more_candidates:
        raise ValueError('Candidate history exceeds its observation bound')
    return None


def admission(fetch, own_run):
    commit = latest_main(fetch)
    observed = recorded_regression(fetch, commit, own_run) or candidate_cover(fetch, commit)
    reason, run_id, result = observed or ('regression-due', None, None)
    return dict(source=commit, run_checks=observed is None, reason=reason, run=run_id, result=result)


def main(*, index=False):
    end = time.monotonic() + 60

    def fetch(path):
        remaining = end - time.monotonic()
        if remaining <= 0:
            raise TimeoutError('Regression observation deadline')
        request = urllib.request.Request('https://api.github.com/repos/' + REPOSITORY + '/' + path,
                                         headers={'Authorization': 'Bearer ' + os.environ['GH_TOKEN'],
                                                  'Accept': 'application/vnd.github+json'})
        with urllib.request.urlopen(request, timeout=min(10, remaining)) as response:
            data = response.read(2 * 1024 * 1024 + 1)
        if len(data) > 2 * 1024 * 1024:
            raise ValueError('Regression response exceeds its bound')
        return json.loads(data)

    try:
        own_run = positive_id(int(os.environ['GITHUB_RUN_ID']))
        if index:
            commit = os.environ['SOURCE_COMMIT']
            attempt = positive_id(int(os.environ['GITHUB_RUN_ATTEMPT']))
            result = completed_regression(fetch, own_run, attempt, commit)
            print(json.dumps(dict(source=commit, complete=result is not None, result=result)))
            if result:
                (Path(os.environ['RUNNER_TEMP']) / 'main-regression-source.txt').write_text(commit + '\n')
            with Path(os.environ['GITHUB_OUTPUT']).open('a') as output:
                output.write('complete=' + str(result is not None).lower() + '\n')
            return
        record = admission(fetch, own_run)
    except Exception as exc:  # Includes HTTPException/IncompleteRead and decoder failures.
        # Missing evidence cannot authorize a duplicate matrix. The next
        # trusted completion or tick observes the source again.
        raise SystemExit(f'Main regression observation unavailable ({type(exc).__name__}): {exc}') from None
    print(json.dumps(record))
    summary = os.environ.get('GITHUB_STEP_SUMMARY')
    if summary:
        reasons = {
            'regression-due': 'This commit is due for regression.',
            'regression-active': 'An exact-source regression is already active.',
            'regression-complete': 'An exact-source regression already completed.',
            'candidate-active': 'An exact-source release or Nightly candidate is active.',
            'candidate-complete': 'An exact-source release or Nightly suite already completed.',
        }
        message = f"Main regression source `{record['source']}`. {reasons[record['reason']]}"
        if record['run']:
            message += f" [Observed run](https://github.com/{REPOSITORY}/actions/runs/{record['run']})."
        if record['result']:
            message += f" Its suite result was **{record['result']}**."
        with Path(summary).open('a') as output:
            output.write(message + '\n')
    with Path(os.environ['GITHUB_OUTPUT']).open('a') as output:
        output.write('source=' + record['source'] + '\n')
        output.write('run_checks=' + str(record['run_checks']).lower() + '\n')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--index', action='store_true', help='record only complete coverage of the pinned source')
    main(index=parser.parse_args().index)
