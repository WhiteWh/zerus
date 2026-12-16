"""Observe trusted workflow attempts. This module has no dispatch or signing operations."""
from collections import Counter, defaultdict
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timezone
from functools import lru_cache
import importlib.util
import json
from pathlib import Path
import re
import statistics
import time
import urllib.error
import urllib.request

from health import Actions, BYTE_LIMIT, REPO, label, matrix, timestamp
from release_cases import AGGREGATES, lane, lines, observations

ROOT = Path(__file__).resolve().parents[2]
EVENTS = {'release': {'workflow_dispatch'}, 'nightly': {'schedule', 'workflow_dispatch'},
          'ci-regression': {'schedule', 'workflow_run'}}
SHA = re.compile('[a-f0-9]{40}')
ACTIVE = {'requested', 'queued', 'pending', 'waiting', 'in_progress'}


def helper(path):
    spec = importlib.util.spec_from_file_location('policy', path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class ReleaseAPI(Actions):
    def open(self, path):
        remaining = self.end - time.monotonic()
        if remaining <= 0:
            raise TimeoutError('Release observation deadline')
        request = urllib.request.Request(f'https://api.github.com/repos/{REPO}/{path}')
        request.add_unredirected_header('Authorization', 'Bearer ' + self.token)
        return urllib.request.urlopen(request, timeout=min(remaining, 30))

    def get(self, path):
        with self.open(path) as reply:
            data = reply.read(BYTE_LIMIT + 1)
        if len(data) > BYTE_LIMIT:
            raise ValueError('Oversized release inventory')
        return json.loads(data)

    def json(self, path):
        return self.get('actions/' + path)

    @lru_cache(maxsize=24)
    def cases(self, job_id, name):
        with self.open(f'actions/jobs/{int(job_id)}/logs') as stream:
            return observations(name, lines(stream))


def identity(run, workflow):
    if (workflow not in EVENTS or run['path'] != f'.github/workflows/{workflow}.yml'
            or run['event'] not in EVENTS[workflow] or run['head_branch'] != 'main'
            or not SHA.fullmatch(run['head_sha'])
            or any((run.get(key) or {}).get('full_name') != REPO for key in ('repository', 'head_repository'))
            or any(type(run[k]) != int or run[k] < 1 for k in ('id', 'run_attempt'))):
        raise ValueError('Unexpected workflow source or attempt')


def attempt(api, run, workflow):
    identity(run, workflow)
    jobs = api.jobs(run['id'], run['run_attempt'])
    if (len(jobs) > 100 or len({j['id'] for j in jobs}) != len(jobs)
            or any(j['head_sha'] != run['head_sha'] or j['run_id'] != run['id']
                   or j['run_attempt'] != run['run_attempt'] for j in jobs)):
        raise ValueError('Cross-attempt job inventory')
    return jobs


def tested_source(run, workflow, jobs):
    if workflow != 'ci-regression':
        return run['head_sha']
    pins = [s['name'].removeprefix('Pin main regression source ') for j in jobs
            if j['name'] == 'Select latest main regression' and j['conclusion'] == 'success'
            for s in j['steps'] if s['name'].startswith('Pin main regression source ')
            and s['conclusion'] == 'success']
    return pins[0] if len(pins) == 1 and SHA.fullmatch(pins[0]) else None


def qualified(api, run, flow, jobs):
    # Reuse the Android signer's full-suite contract for reporting only.
    # Older layouts that cannot be established are left unconfirmed.
    policy = helper(ROOT / 'scripts/android-stable-candidate.py')
    try:
        if flow not in ('nightly', 'release') or run['conclusion'] != 'success':
            return False
        policy.validate_ci(run, api.json(f'workflows/{flow}.yml'), jobs,
                           dict(ci_run_id=run['id'], ci_attempt=run['run_attempt'],
                                source_commit=run['head_sha']), policy.RUST_GATES[0],
                           release_checks=policy.release_cli_checks(
                               (ROOT / '.github/workflows/checks.yml').read_text()))
        if flow == 'release':
            for name in ('Stable source recipe / source', 'seal'):
                rows = [j for j in jobs if j['name'] == name]
                if len(rows) != 1 or rows[0]['status'] != 'completed' or rows[0]['conclusion'] != 'success':
                    return False
        return True
    except ValueError:
        return False


def readiness(api, count=6):
    """Report regression coverage and full qualification separately."""
    main = helper(Path(__file__).with_name('regression-overlap.py')).latest_main(api.get)
    report = dict(main=main, full=None, regression=None, latest={}, active=[], sampled=count)
    newest = ''
    for flow in EVENTS:
        runs = api.json(f'workflows/{flow}.yml/runs?branch=main&exclude_pull_requests=true&per_page={count}')
        for run in runs['workflow_runs'][:count]:
            identity(run, flow)
            jobs = attempt(api, run, flow)
            source = tested_source(run, flow, jobs)
            row = dict(source=source, run=run['id'], attempt=run['run_attempt'], workflow=flow,
                       result=run['conclusion'] or run['status'])
            if run['status'] in ACTIVE:
                report['active'].append(row)
                continue
            if source:
                report['latest'].setdefault(flow, row)
            if flow == 'ci-regression':
                if source and not report['regression'] and matrix(flow, run, jobs) == source:
                    report['regression'] = row
            elif run['created_at'] > newest and qualified(api, run, flow, jobs):
                report['full'], newest = row, run['created_at']
    report['current_full'] = bool(report['full'] and report['full']['source'] == main)
    return report


def elapsed(start, end):
    return round(max(0, (timestamp(end) - timestamp(start)).total_seconds()))


def timing(job):
    return dict(job=label(job['name']), id=job['id'], state=job['conclusion'] or job['status'],
                queue=elapsed(job['created_at'], job['started_at']) if job.get('started_at') else None,
                seconds=elapsed(job['started_at'], job['completed_at'])
                if job.get('started_at') and job.get('completed_at') else None)


def estimate(api, flow, run):
    if run['status'] not in ACTIVE or flow == 'ci-regression' or run['run_attempt'] != 1:
        return None
    samples = [elapsed(r['created_at'], r['updated_at']) for r in api.runs(flow, 'success', 8)
               if r['event'] == run['event'] and r['run_attempt'] == 1 and r['id'] != run['id']]
    if not samples:
        return None
    age = (datetime.now(timezone.utc) - timestamp(run['created_at'])).total_seconds()
    median = round(statistics.median(samples))
    return dict(successful_runs=len(samples), median_seconds=median, overrun=age >= median,
                remaining_seconds=round(median - age) if age < median else None)


def scan(api, job):
    record = dict(job=label(job['name']), id=job['id'], platform=lane(job['name']),
                  step=next((label(s['name']) for s in job['steps'] if s['conclusion'] == 'failure'), ''),
                  cases=[], complete=False)
    try:
        result = api.cases(job['id'], job['name'])
        record.update(cases=result['cases'], complete=bool(result['cases'] and result['complete']))
    except (OSError, ValueError):
        record['reason'] = 'Log missing or outside inspection budget'
    if not record['complete'] or not all(c['runnable'] for c in record['cases']):
        record.setdefault('reason', 'Inspect the original job or run its full platform check')
    return record


def observe(api, number):
    run = api.json(f'runs/{number}')
    if run['id'] != number:
        raise ValueError('Wrong run')
    flow = Path(run['path']).stem
    jobs = attempt(api, run, flow)
    failed = [j for j in jobs if j['conclusion'] in ('failure', 'timed_out', 'action_required', 'startup_failure')
              and j['name'].split(' / ')[-1] not in AGGREGATES]
    with ThreadPoolExecutor(max_workers=3) as pool:
        problems = list(pool.map(lambda j: scan(api, j), failed[:16]))
    source = tested_source(run, flow, jobs)
    if not source:
        raise ValueError('Regression has no unique tested commit')
    state = dict(run=number, attempt=run['run_attempt'], source=source, workflow=flow,
                 state=run['conclusion'] or run['status'], failures=problems,
                 omitted=len(failed) - len(problems), jobs=[timing(j) for j in jobs],
                 estimate=estimate(api, flow, run), qualified=qualified(api, run, flow, jobs))
    latest = api.json(f'runs/{number}')
    if (latest['run_attempt'], latest['head_sha'], latest['status']) != (
            run['run_attempt'], run['head_sha'], run['status']):
        raise ValueError('Run changed while reading it. Refresh the observation.')
    return state


def stability(api, flow, count):
    """Look for conflicting observations on the same source, job and case."""
    runs = api.runs(flow, 'completed', count)
    history, durations, unresolved = defaultdict(dict), defaultdict(list), []
    samples = []
    for run in runs:
        # A re-run reuses the run ID. Read the immediately preceding attempt
        # as well, even when the latest result now looks green.
        for n in range(run['run_attempt'], max(0, run['run_attempt'] - 2), -1):
            attempt_run = dict(run, run_attempt=n)
            jobs = attempt(api, attempt_run, flow)
            source = tested_source(attempt_run, flow, jobs)
            if not source:
                continue
            for j in jobs:
                name = j['name']
                if j['conclusion'] not in ('failure', 'success') or name.split(' / ')[-1] in AGGREGATES:
                    continue
                samples.append((source, run['id'], n, j))
    # Sample failures first, then matching successes, then timed integration jobs.
    affected = {j['name'] for *_, j in samples if j['conclusion'] == 'failure'}
    pairs = {(sha, j['name']) for sha, _, _, j in samples if j['conclusion'] == 'failure'}

    def priority(item):
        j = item[-1]
        return (j['conclusion'] != 'failure', (item[0], j['name']) not in pairs, j['name'] not in affected,
                not j['name'].endswith(('CLI (ubuntu-24.04)', 'macOS CLI integration and release')))
    selected = sorted(samples, key=priority)[:16]
    def sample(item):
        job = item[-1]
        try:
            return api.cases(job['id'], job['name'])
        except (OSError, ValueError):
            return None

    with ThreadPoolExecutor(max_workers=3) as pool:
        results = list(pool.map(sample, selected))
    for (source, _, _, job), result in zip(selected, results):
        if result is None:
            unresolved.append(job['id'])
            continue
        if not result['complete'] or (job['conclusion'] == 'failure' and not result['cases']):
            unresolved.append(job['id'])
        for c in result['cases']:
            key = (source, label(job['name']), c['kind'], c['name'])
            history[key][job['id']] = 'failure'
        if not result['complete']:
            continue
        for (kind, case), outcomes in result['outcomes'].items():
            if outcomes == {'ok': 1}:
                key = source, label(job['name']), kind, case
                history[key].setdefault(job['id'], 'pass')
        for name, readings in result['seconds'].items():
            durations[label(job['name']), name].extend(readings)
    failures = Counter()
    conflicts = []
    for (source, job, kind, case), results in history.items():
        bad = sum(outcome == 'failure' for outcome in results.values())
        if bad:
            failures[job, kind, case] += bad
            if bad < len(results):
                conflicts.append(dict(source=source, job=job, kind=kind, case=case, observations=results))
    times = [dict(job=k[0], case=k[1], samples=len(v), median=statistics.median(v), maximum=max(v))
             for k, v in durations.items()]
    return dict(jobs=len(selected), omitted=len(samples) - len(selected), unresolved=unresolved,
                conflicts=conflicts[:60], failed=[dict(job=k[0], kind=k[1], case=k[2], failures=n)
                                                 for k, n in failures.most_common(60)],
                slowest=sorted(times, key=lambda x: -x['median'])[:30])
