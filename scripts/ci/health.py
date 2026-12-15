#!/usr/bin/env python3
"""Read-only Actions health sample. Run locally with gh auth or a read-only GH_TOKEN."""
from collections import Counter, defaultdict
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timezone
from functools import lru_cache
import json
import os
import re
import subprocess
import time
import urllib.request

REPO = 'ufna/zerus'
RUN = f'https://github.com/{REPO}/actions/runs/'
WINDOW = 10
GREEN_LIMIT = 16
LOG_LIMIT = 24
BYTE_LIMIT = 4 * 1024 * 1024
WORKFLOWS = {
    'ci-regression': 'Regression', 'nightly': 'Nightly', 'release': 'Stable',
    'ci': 'Main push', 'teams-native': 'Teams', 'agent-upstream': 'Upstream',
}


def timestamp(value):
    return datetime.fromisoformat(value.replace('Z', '+00:00'))


def label(value):
    # No raw log lines, user-controlled Markdown, links or mentions in summaries.
    return re.sub(r'[^a-zA-Z0-9 ._():/-]', '', value)[:100]


class Actions:
    def __init__(self):
        self.token = os.environ.get('GH_TOKEN') or subprocess.check_output(
            ['gh', 'auth', 'token', '--hostname', 'github.com'], text=True, timeout=5).strip()
        self.end = time.monotonic() + 210

    def read(self, path):
        remaining = self.end - time.monotonic()
        if remaining <= 0:
            raise TimeoutError('Health report deadline')
        request = urllib.request.Request(f'https://api.github.com/repos/{REPO}/actions/{path}')
        # GitHub redirects log requests to temporary storage. The token must
        # only reach the original API endpoint.
        request.add_unredirected_header('Authorization', 'Bearer ' + self.token)
        with urllib.request.urlopen(request, timeout=min(remaining, 12)) as response:
            return response.read(BYTE_LIMIT + 1)

    def json(self, path):
        data = self.read(path)
        if len(data) > BYTE_LIMIT:
            raise ValueError('Actions response exceeded the report bound')
        return json.loads(data)

    def runs(self, workflow, status, limit):
        extra = '&event=push' if workflow == 'ci' else ''
        query = f'branch=main&status={status}&exclude_pull_requests=true&per_page={limit}{extra}'
        runs = self.json(f'workflows/{workflow}.yml/runs?{query}')['workflow_runs']
        return [r for r in runs[:limit] if r['path'] == f'.github/workflows/{workflow}.yml'
                and r['head_branch'] == 'main' and (r.get('head_repository') or {}).get('full_name') == REPO]

    @lru_cache(maxsize=160)
    def jobs(self, run_id, attempt):
        reply = self.json(f'runs/{int(run_id)}/attempts/{int(attempt)}/jobs?per_page=100')
        jobs = reply['jobs']
        if reply['total_count'] != len(jobs) or any(
                j['run_id'] != run_id or j['run_attempt'] != attempt for j in jobs):
            raise ValueError('Incomplete job inventory')
        return jobs

    def log(self, job):
        try:
            data = self.read(f"jobs/{int(job['id'])}/logs")
        except OSError:
            return (), None
        return evidence(data[:BYTE_LIMIT].decode('utf-8', 'replace'))


def evidence(log):
    """Only public test identifiers and cache counters may leave the log parser."""
    tests = set(re.findall(r'(?m)^\S+ (?:FAIL|ERROR): (test_[A-Za-z0-9_]{1,140})\b', log))
    tests.update(re.findall(r'(?m)^\S+ test ([A-Za-z0-9_:]{1,200}) \.\.\. FAILED\s*$', log))
    size = re.search(r'Cache Size: [^\n]*?\(([0-9]{1,12}) B\)', log)
    cache = None
    if size and 'Cache restored successfully' in log:
        cache = int(size[1])
    elif 'Cache not found for input keys:' in log:
        cache = 0
    return sorted(tests)[:10], cache


def matrix(workflow, run, jobs):
    """For display only. A successful selector or build alone proves no test coverage."""
    prefix = 'Main regression tests' if workflow == 'ci-regression' else (
        'review' if workflow == 'nightly' and run['event'] == 'workflow_dispatch' else 'verify')
    suite = [j for j in jobs if j['name'] == prefix + ' / Suite results']
    if len(suite) != 1 or suite[0]['conclusion'] not in ('failure', 'success'):
        return None
    source = run['head_sha']
    if workflow == 'ci-regression':
        pins = [s['name'].removeprefix('Pin main regression source ') for j in jobs
                if j['name'] == 'Select latest main regression' and j['conclusion'] == 'success'
                for s in j['steps'] if s['name'].startswith('Pin main regression source ')
                and s['conclusion'] == 'success']
        source = pins[0] if len(pins) == 1 else ''
    return source if re.fullmatch('[a-f0-9]{40}', source) else 'unrecorded'


def summarize(api, now):
    rows, failures, samples = [], Counter(), {}
    links, latest = {}, []
    for workflow, title in WORKFLOWS.items():
        runs = api.runs(workflow, 'completed', WINDOW)
        hidden = selectors = 0
        latest_suite = None
        with ThreadPoolExecutor(max_workers=4) as pool:
            batches = list(pool.map(lambda row: api.jobs(row['id'], row['run_attempt']), runs))
        for run, jobs in zip(runs, batches):
            if workflow in ('ci-regression', 'release', 'nightly') and latest_suite is None:
                source = matrix(workflow, run, jobs)
                if source:
                    latest_suite = f"[{source[:12]}]({RUN}{run['id']}) ({label(run['conclusion'])})"
            failed = [j for j in jobs if j['conclusion'] == 'failure']
            hidden += int(bool(failed) and run['conclusion'] == 'cancelled')
            if workflow == 'ci-regression' and run['conclusion'] == 'success' and not matrix(workflow, run, jobs):
                selectors += 1
            for job in jobs:
                name = label(job['name'].split(' / ')[-1])
                if name in ('Suite results', 'CLI (macos-15)', 'CI gate', 'Nightly verification gate'):
                    continue
                broken = job['conclusion'] == 'failure'
                if broken:
                    step = next((s['name'] for s in job['steps'] if s['conclusion'] == 'failure'), 'job')
                    key = name + ' / ' + label(step)[:60]
                    failures[key] += 1
                    links.setdefault(key, f"{RUN}{run['id']}/job/{job['id']}")
                restores = [s for s in job['steps'] if s['name'].startswith('Restore ')
                            and s['conclusion'] == 'success']
                # Avoid assigning a log hit to the wrong cache in multi-restore jobs.
                if broken or len(restores) == 1:
                    if not job.get('completed_at'):
                        continue
                    previous = samples.get((name, broken))
                    if previous is None or previous[0]['completed_at'] < job['completed_at']:
                        samples[name, broken] = job, restores
        counts = Counter(r['conclusion'] for r in runs)
        rows.append(f"| {title} | {len(runs)} | {counts['success']} | {counts['failure']} | "
                    f"{counts['cancelled']} | {hidden} | {counts['skipped']} | {selectors} |")
        if workflow in ('ci-regression', 'release', 'nightly'):
            result = f'No verified suite in the last {GREEN_LIMIT} successful runs'
            for run in api.runs(workflow, 'success', GREEN_LIMIT):
                jobs = api.jobs(run['id'], run['run_attempt'])
                sha = matrix(workflow, run, jobs)
                if sha and not any(j['conclusion'] == 'failure' for j in jobs):
                    age = int((now - timestamp(run['updated_at'])).total_seconds() // 3600)
                    result = f"[{sha[:12]}]({RUN}{run['id']}) ({age} hours ago)"
                    break
            latest.append(f"| {title} | {latest_suite or 'None in sample'} | {result} |")

    tests, caches = Counter(), defaultdict(list)
    selected = sorted(samples.values(), key=lambda item: (
        item[0]['conclusion'] == 'failure', item[0]['completed_at']), reverse=True)[:LOG_LIMIT]
    with ThreadPoolExecutor(max_workers=4) as pool:
        for (job, restores), (names, size) in zip(selected, pool.map(api.log, [j for j, _ in selected])):
            if job['conclusion'] == 'failure':
                tests.update(names)
            if size is not None and len(restores) == 1:
                step = restores[0]
                elapsed = (timestamp(step['completed_at']) - timestamp(step['started_at'])).total_seconds()
                caches[label(job['name'].split(' / ')[-1])].append((size, elapsed))
    usage = api.json('cache/usage')
    print('## Test suite evidence\n')
    print('| Workflow | Latest suite and run status | Last successful suite |')
    print('|---|---|---|')
    print(*latest, sep='\n')
    print('\nUnrecorded means the historical run lacks a unique tested source pin.\n')
    print('## Recent completed runs\n')
    print('| Workflow | Runs | Success | Failed | Cancelled | Cancelled after failure | Skipped | Selector only |')
    print('|---|---:|---:|---:|---:|---:|---:|---:|')
    print(*rows, sep='\n')
    print('\n## Failed jobs including cancelled runs\n')
    for key, count in failures.most_common(12):
        print(f'- [{key}]({links[key]}) ({count})')
    print('\n## Test and cache sample\n')
    print(f'At most {LOG_LIMIT} recent job log prefixes (4 MiB each), one per job name and failure state. '
          'Missing, multi-cache or inconclusive restore evidence is excluded from cache totals.\n')
    for name, count in tests.most_common(12):
        print(f'- `{name}` ({count})')
    print(f"\nRepository cache use is {usage['active_caches_size_in_bytes'] / 2**30:.2f} GiB.\n")
    print('| Job | Hits / observed | MiB restored | Restore seconds |')
    print('|---|---:|---:|---:|')
    for name, observations in sorted(caches.items()):
        sizes, seconds = zip(*observations)
        print(f'| {name} | {sum(size > 0 for size in sizes)}/{len(sizes)} | '
              f'{sum(sizes)/2**20:.1f} | {sum(seconds):.0f} |')


if __name__ == '__main__':
    summarize(Actions(), datetime.now(timezone.utc))
