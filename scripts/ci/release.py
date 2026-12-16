#!/usr/bin/env python3
"""Operate Stable from a trusted checkout. Remote operations are read-only."""
import argparse
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import sys
import time
import urllib.error
import urllib.request

from health import label
from release_cases import changed_tests
from release_focus import selection
from release_state import ACTIVE, EVENTS, ROOT, SHA, ReleaseAPI, helper, observe, readiness, stability

HERE = Path(__file__).resolve().parent
REPO = 'ufna/zerus'


def git(*args):
    return subprocess.check_output(['git', '-C', str(ROOT), *args], timeout=30, text=True,
                                   env=dict(os.environ, GIT_NO_REPLACE_OBJECTS='1')).strip()


def versions(sha):
    desktop = git('show', sha + ':VERSION')
    android, = re.findall(r'^val stableVersionName = "([^"]+)"$',
                          git('show', sha + ':mobile/android/app/build.gradle.kts'), re.M)
    code = int(git('show', sha + ':mobile/android/VERSION_CODE'))
    if not all(re.fullmatch(r'\d+\.\d+\.\d+', v) for v in (desktop, android)) or code < 1:
        raise ValueError('Invalid source versions')
    return desktop, android, code


def catalog(platform):
    url = f'https://zerus.dev/updates/v1/{platform}/stable.json'
    with urllib.request.urlopen(url, timeout=15) as stream:
        raw = stream.read(1024 * 1024 + 1)
    if len(raw) > 1024 * 1024:
        raise ValueError('Oversized update catalog')
    return json.loads(raw)


def delivery(api, platform, source, version, code=None):
    tag = ('android-v' if code else 'v') + version
    releases = api.get('releases?per_page=50')
    matches = [r for r in releases if r['tag_name'] == tag]
    if len(matches) > 1:
        raise ValueError('Ambiguous release identity')
    if not matches:
        try:
            matches = [api.get('releases/tags/' + tag)]
        except urllib.error.HTTPError as error:
            if error.code == 404:
                error.close()
                return dict(tag=tag, state='no public tag observed')
            raise
    release, = matches
    if release['draft']:
        state = 'draft' if release['target_commitish'] == source else 'different source'
        return dict(tag=tag, state=state, files=len(release['assets']))
    if (release['prerelease'] or release['tag_name'] != tag
            or api.get('commits/' + tag)['sha'] != source):
        return dict(tag=tag, state='different source')
    feed = catalog(platform)
    current = (feed.get('platform') == platform and feed.get('channel') == 'stable'
               and feed.get('versionName') == version and feed.get('sourceCommit') == source
               and feed.get('releaseId') == release['id'] and feed.get('versionCode') == code)
    if not current:
        return dict(tag=tag, state='published, catalog pending')
    files = feed['artifacts'] + feed.get('macos', {}).get('downloads', [])
    assets = {a['name']: a for a in release['assets'] if a['state'] == 'uploaded'}
    if (len(assets) != len(release['assets']) or len(files) < (2 if code else 4)
            or len(files) != len({f['name'] for f in files})
            or not {'release-info.json', 'SHA256SUMS'} <= assets.keys()):
        raise ValueError('Incomplete release asset inventory')
    for f in files:
        asset = assets.get(f['name'])
        if (not asset or asset['digest'] != 'sha256:' + f['sha256']
                or asset['size'] != f['size'] or f['size'] <= 0):
            raise ValueError('GitHub asset and public catalog disagree')
    return dict(tag=tag, state='published, catalog matches', files=len(assets), catalog=len(files))


def resume(api, number):
    state = observe(api, number)
    if state['workflow'] != 'release':
        raise ValueError('Select a Stable candidate run')
    if not state['qualified']:
        state['next'] = ('wait' if state['state'] in ACTIVE else 'diagnose')
        return state
    source = state['source']
    desktop, android, code = versions(source)
    artifacts = api.json(f'runs/{number}/artifacts?per_page=100')
    if len(artifacts['artifacts']) != artifacts['total_count']:
        raise ValueError('Incomplete artifact inventory')
    expected = f'zerus-{desktop}-candidate'
    found = [a for a in artifacts['artifacts'] if a['name'] == expected and not a['expired']
             and a['workflow_run']['id'] == number and a['workflow_run']['head_sha'] == source
             and re.fullmatch('sha256:[0-9a-f]{64}', a.get('digest') or '')]
    state['artifact'] = found[0]['id'] if len(found) == 1 else None
    state['desktop'] = delivery(api, 'desktop', source, desktop)
    state['android'] = delivery(api, 'android', source, android, code)
    title = f'Publish Zerus {desktop} from candidate run {number}'
    runs = api.json('workflows/publish.yml/runs?branch=main&per_page=25')['workflow_runs']
    publishers = [r for r in runs if r['display_title'] == title and r['event'] == 'workflow_dispatch'
                  and r['head_branch'] == 'main' and r['head_repository']['full_name'] == REPO]
    last = publishers[0] if publishers else None
    state['publisher'] = dict(run=last['id'], result=last['conclusion'] or last['status']) if last else None
    if any(r['status'] in ACTIVE for r in runs):
        state['next'] = 'wait for publication'
    elif any(state[p]['state'] == 'different source' for p in ('desktop', 'android')):
        state['next'] = 'inspect conflicting version before any publication'
    elif last and last['conclusion'] == 'success':
        state['next'] = ('catalogs match' if all(state[p]['state'].endswith('catalog matches')
                         for p in ('desktop', 'android')) else 'verify outstanding distribution channels')
    elif state['artifact'] and (last or state['desktop']['state'] in ('draft', 'no public tag observed')):
        state['next'] = 'owner review before resuming the same candidate'
        state['publisher_command'] = shlex.join(['gh', 'workflow', 'run', 'publish.yml', '--repo', REPO,
                                                 '--ref', 'main', '-f', 'candidate_run=' + str(number),
                                                 '-f', 'version=' + desktop])
    else:
        state['next'] = 'inspect candidate retention and publisher history'
    return state


def existing(api, overlap, source):
    # A completed Nightly does not supply a sealed Stable candidate. An
    # active one does own the full verification slot for this source.
    for flow in ('release', 'nightly'):
        path = f'actions/workflows/{flow}.yml/runs?head_sha={source}&branch=main&per_page=20'
        candidates, more = overlap.page(api.get, path, 'workflow_runs', 20)
        for run in candidates:
            if run['head_sha'] != source or not overlap.trusted_run(run, flow + '.yml', EVENTS[flow]):
                continue
            if run['status'] in ACTIVE:
                return dict(source=source, next='wait for active qualification', run=run['id'])
            if flow == 'release' and run['conclusion'] == 'success':
                return dict(source=source, next='inspect existing Stable candidate', run=run['id'])
        if more:
            raise ValueError('Candidate inventory exceeds observation budget')
    indexed = overlap.recorded_regression(api.get, source, own_run=0)
    if indexed and indexed[0] == 'regression-active':
        return dict(source=source, next='wait for active regression', run=indexed[1])
    runs = api.json('workflows/ci-regression.yml/runs?branch=main&per_page=10')['workflow_runs']
    for run in runs:
        if run['status'] in ACTIVE and overlap.trusted_run(run, 'ci-regression.yml', EVENTS['ci-regression']):
            jobs = overlap.attempt_jobs(api.get, run)
            if overlap.pinned_source(jobs, source):
                return dict(source=source, next='wait for active regression', run=run['id'])


def prepare(api):
    """Provide one pin only when the reviewed tip is still the target."""
    checks = helper(HERE / 'release-preflight.py')
    overlap = helper(HERE / 'regression-overlap.py')
    source = checks.source()
    if overlap.latest_main(api.get) != source:
        raise ValueError('Checkout differs from live main')
    desktop, _, _ = versions(source)
    try:
        api.get('releases/tags/v' + desktop)
    except urllib.error.HTTPError as error:
        if error.code != 404:
            raise
        error.close()
    else:
        return dict(source=source, next='inspect published version before preparing another candidate')
    if prior := existing(api, overlap, source):
        return prior
    if checks.main(announce=False):
        raise ValueError('Preflight failed')
    if prior := existing(api, overlap, source):
        return prior
    if checks.source() != source or overlap.latest_main(api.get) != source:
        raise ValueError('Source changed during preflight')
    return dict(source=source, next='owner-requested qualification',
                command=shlex.join(['gh', 'workflow', 'run', 'release.yml', '--repo', REPO,
                                    '--ref', 'main', '-f', 'version=' + desktop, '-f', 'expected_commit=' + source]))


def select(states, platform, sha, explicit, related, repeat):
    cases = set(explicit)
    outstanding = []
    for state in states:
        if state['omitted']:
            outstanding.append(dict(run=state['run'], reason='Job budget exceeded'))
        if state['state'] not in ('success', 'failure'):
            outstanding.append(dict(run=state['run'], reason='Run was interrupted or is still active'))
        if state['state'] != 'success' and not state['failures']:
            outstanding.append(dict(run=state['run'], reason='No completed primary failures'))
        for job in state['failures']:
            local = job['platform'] == platform or (job['platform'] == 'arch' and platform == 'linux')
            if local:
                for c in job['cases']:
                    if c['runnable']:
                        cases.add(c['kind'] + ':' + c['name'])
            if not local or job.get('reason'):
                outstanding.append(dict(run=state['run'], job=job['id'], platform=job['platform'],
                                        reason=job.get('reason', 'Other platform')))
        if related and any(s.startswith('python:') for s in cases):
            try:
                modules = changed_tests(ROOT, state['source'], sha)
            except (ValueError, subprocess.SubprocessError):
                outstanding.append(dict(run=state['run'], reason='Check changed test modules in a full checkout'))
                continue
            for module in modules:
                if module.endswith('_native') or module.startswith('test_worktree'):
                    outstanding.append(dict(run=state['run'], module=module, reason='Dedicated harness required'))
                else:
                    cases.add('module:' + module)
    data = dict(cases=sorted(cases), repeat=repeat, related=related)
    if cases:
        selection(data)
    return data, outstanding


def next_commit(seconds):
    """Watch one trusted local branch. Do not fetch or follow checkouts or rewrites."""
    branch = git('symbolic-ref', 'HEAD')
    parent = git('rev-parse', 'HEAD')
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if git('symbolic-ref', 'HEAD') != branch:
            raise ValueError('Local branch changed while waiting for a fix')
        sha = git('rev-parse', '--verify', branch)
        if sha != parent:
            if git('rev-list', '--parents', '-1', sha).split() != [sha, parent]:
                raise ValueError('Expected one new local non-merge commit')
            return sha
        time.sleep(1)
    raise TimeoutError('No new local commit observed')


def local(args):
    platform = {'linux': 'linux', 'darwin': 'macos', 'win32': 'windows'}[sys.platform]
    if getattr(args, 'watch', None):
        if args.sha or args.plan or not 1 <= args.watch <= 3600 or not (args.case or args.run):
            raise ValueError('Use --watch 1..3600 with a selection and the current trusted branch')
        sha = next_commit(args.watch)
    else:
        sha = args.sha or git('rev-parse', 'HEAD')
    if not SHA.fullmatch(sha) or git('rev-parse', '--verify', sha + '^{commit}') != sha:
        raise ValueError('Use a reviewed full commit hash')
    root = args.root.resolve()
    output = root / ('results-' + sha[:12] + '-' + str(time.time_ns()))
    command = [sys.executable, '-I' if platform == 'macos' else '-B',
               str(HERE / ('local-' + platform + '.py')), '--repo', str(ROOT),
               '--sha', sha, '--output', str(output)]
    if platform == 'linux':
        command += ['--cache', str(root / 'cache')]
        if args.heavy:
            command += ['--heavy', str(args.heavy.resolve())]
        elif not shutil.which('heavy'):
            command += ['--heavy', str(HERE / 'local-slot.sh')]
        if args.online:
            command += ['--online']
    else:
        command += ['--root', str(root)]
    if platform == 'windows':
        if not args.until or not args.node_directory:
            raise ValueError('Windows requires an assigned slot end and private Node directory')
        command += ['--until', args.until, '--node-directory', args.node_directory]
    states, outstanding = [], []
    if args.action == 'recheck':
        if args.run:
            api = ReleaseAPI()
            states = [observe(api, n) for n in args.run]
        data, outstanding = select(states, platform, sha, args.case, not args.exact_only, args.repeat)
        print(json.dumps(dict(source=sha, selected=data, outstanding=outstanding)), flush=True)
        if not data['cases']:
            return 2
        command += ['--focus', json.dumps(data, separators=(',', ':'))]
    elif args.jobs:
        command += ['--jobs', args.jobs]
    if args.plan:
        print(shlex.join(command))
        return 2
    result = subprocess.run(command, cwd=ROOT)
    if output.is_dir() and not output.is_symlink():
        with (output / 'selection.json').open('x') as out:
            json.dump(dict(source=sha, inputs=states, outstanding=outstanding,
                           diagnostic_only=True, exit_code=result.returncode), out, indent=2)
    return result.returncode or (2 if outstanding else 0)


def attempt_summary(report, output):
    url = f"https://github.com/{REPO}/actions/runs/{report['run']}"
    print(f"## [{report['workflow']} {report['run']}]({url}) attempt {report['attempt']}", file=output)
    print(f"Source `{report['source']}`. Result {label(report['state'])}.", file=output)
    print("\n### Primary failures\n", file=output)
    for job in report['failures']:
        print(f"- [{job['job']}]({url}/job/{job['id']}) {job['step']}", file=output)
        if 'reason' in job:
            print(f"  - {job['reason']}", file=output)
        for case in job['cases'][:30]:
            mode = 'focused' if case['runnable'] else 'inspect'
            print(f"  - {mode} `{case['kind']}:{case['name']}`", file=output)
    if report['omitted']:
        print(f"{report['omitted']} additional jobs require inspection.", file=output)
    if not report['failures']:
        print("No primary failures recorded.", file=output)
    print("\n### Longest jobs\n\n| Job | Queue (s) | Execution (s) |\n|---|---:|---:|", file=output)
    for row in sorted(report['jobs'], key=lambda j: -(j['seconds'] or 0))[:12]:
        print(f"| {row['job']} | {row['queue']} | {row['seconds']} |", file=output)


def summary(report, history):
    print('## Release readiness\n')
    print(f"Main \x60{report['main']}\x60. Full suite on this commit: {report['current_full']}.")
    for title, row in [('Latest regression', report['regression']), ('Last full success', report['full'])]:
        if row:
            print(f"- {title} [{row['workflow']} {row['run']}](https://github.com/{REPO}/actions/runs/{row['run']}) "
                  f"at \x60{row['source']}\x60 ({label(row['result'])}).")
        else:
            print(f'- {title} unavailable in this sample.')
    print(f"\n{history['jobs']} logs sampled. {len(history['unresolved'])} inconclusive. "
          f"{len(history['conflicts'])} conflicting same-source cases. Review before retrying.")
    for case in history['conflicts'][:10]:
        print(f"- Review {case['job']} `{case['case']}` at `{case['source'][:12]}`.")
    for case in history['failed'][:12]:
        print(f"- {case['job']} \x60{case['case']}\x60 failed {case['failures']} time(s).")
    for case in history['slowest'][:10]:
        print(f"- {case['job']} \x60{case['case']}\x60 median {case['median']:.2f} s.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest='action', required=True)
    for name in ('status', 'resume'):
        p = commands.add_parser(name)
        p.add_argument('--run', type=int, required=True)
        if name == 'status':
            p.add_argument('--attempt', type=int)
            p.add_argument('--summary', type=Path)
    commands.add_parser('prepare')
    p = commands.add_parser('readiness')
    p.add_argument('--markdown', action='store_true')
    p = commands.add_parser('history')
    p.add_argument('--workflow', choices=EVENTS, default='release')
    p.add_argument('--count', type=int, choices=range(1, 13), default=6)
    for name in ('local', 'recheck'):
        p = commands.add_parser(name)
        p.add_argument('--sha')
        p.add_argument('--root', type=Path, required=True)
        p.add_argument('--heavy', type=Path)
        p.add_argument('--online', action='store_true')
        p.add_argument('--node-directory')
        p.add_argument('--until')
        p.add_argument('--plan', action='store_true')
        if name == 'local':
            p.add_argument('--jobs')
        else:
            p.add_argument('--run', type=int, action='append', default=[])
            p.add_argument('--case', action='append', default=[])
            p.add_argument('--repeat', type=int, choices=range(1, 11), default=1)
            p.add_argument('--exact-only', action='store_true')
            p.add_argument('--watch', type=int, metavar='SECONDS', help='run once on the next local commit')
    args = parser.parse_args()
    if args.action in ('local', 'recheck'):
        return local(args)
    api = ReleaseAPI()
    if args.action == 'status':
        result = observe(api, args.run)
        if args.attempt is not None and args.attempt != result['attempt']:
            raise ValueError('Run attempt changed before report generation')
        if args.summary:
            with args.summary.open('a', encoding='utf-8') as output:
                attempt_summary(result, output)
    elif args.action == 'resume':
        result = resume(api, args.run)
    elif args.action == 'prepare':
        result = prepare(api)
    elif args.action == 'history':
        result = stability(api, args.workflow, args.count)
    else:
        result = readiness(api)
        if args.markdown:
            summary(result, stability(api, 'release', 4))
            return 0
    print(json.dumps(result, indent=2))
    return 0


if __name__ == '__main__':
    try:
        sys.exit(main())
    except (ValueError, KeyError, OSError, subprocess.SubprocessError) as error:
        print(f'Release operation incomplete ({type(error).__name__}): {error}', file=sys.stderr)
        sys.exit(1)
