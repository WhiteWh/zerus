#!/usr/bin/env python3
"""One reviewed source, parallel private preflights, no publication."""
import argparse
import base64
from concurrent.futures import ThreadPoolExecutor, as_completed
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import subprocess as sp
import sys
import time
import tomllib

from release_focus import selection

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
WORKFLOW = '.github/workflows/checks.yml'
PLATFORMS = ('linux', 'macos', 'windows')
JOBS = {
    'linux': ('fast', 'client-frontend', 'quick', 'client-core', 'relay', 'connector',
              'android', 'client-native-linux', 'cli', 'arch-package'),
    'macos': ('cli-macos-debug', 'cli-macos-core', 'cli-macos-native',
              'client-native-macos-core', 'client-native-macos-tauri', 'connector-macos',
              'clippy-macos', 'ios-kit'),
    'windows': ('cli', 'node', 'gui', 'notices', 'conpty', 'zip', 'setup', 'survival',
                'registration', 'client', 'transport', 'gateway', 'encrypted',
                'rust-10', 'rust-11', 'rust-12', 'rust-13', 'rust-14', 'rust-15',
                'native-5', 'native-6', 'native-7', 'native-9'),
}
LABEL = {'linux': 'Arch/Linux local preflight', 'macos': 'native macOS local preflight',
         'windows': 'disposable Windows'}
WINDOWS_SINGLE = tuple(j for j in JOBS['windows'] if j.startswith(('rust-', 'native-')))


def git(*args):
    return sp.check_output(['git', '--no-replace-objects', '-C', REPO, *args], timeout=120)


def checked_sha(value):
    if not re.fullmatch('[a-f0-9]{40}', value) or git('rev-parse', '--verify', value + '^{commit}').decode().strip() != value:
        raise ValueError('Provide a full reviewed commit')
    git('merge-base', '--is-ancestor', value, 'refs/remotes/origin/main')
    return value


def changed_plan(paths):
    """Narrow only for unambiguous platform-specific paths."""
    if not paths:
        return JOBS.copy()
    selected = {p: set() for p in PLATFORMS}
    for path in paths:
        if path.startswith('mobile/ios/'):
            selected['macos'].add('ios-kit')
        elif path.startswith('mobile/android/'):
            selected['linux'].add('android')
        elif path.startswith(('client/src/', 'client/public/')):
            selected['linux'].update(('client-frontend', 'arch-package'))
            selected['windows'].update(JOBS['windows'])
            selected['macos'].update(('client-native-macos-tauri', 'client-native-macos-core'))
        elif path.startswith(('packaging/windows/', 'tests/test_windows_')):
            selected['windows'].update(JOBS['windows'])
            selected['linux'].add('quick')
        else:
            return JOBS.copy()
    return {p: tuple(j for j in JOBS[p] if j in s) for p, s in selected.items() if s}


def focused_cases(args):
    """Keep mixed selections intact while routing platform-specific tests."""
    selection(dict(cases=args.case, repeat=args.repeat, related=False))
    selected = args.platform or PLATFORMS
    result = {p: [] for p in selected}
    for case in args.case:
        kind, _, name = case.partition(':')
        module = name.partition('.')[0]
        platforms = selected
        if kind.startswith('arch-'):
            platforms = ('linux',)
        elif kind in ('module', 'python'):
            if module == 'test_windows_installer_survival':
                raise ValueError('Installer tests require the disposable Windows matrix')
            if module.startswith('test_windows_') or module == 'test_ci_local_windows':
                platforms = ('windows',)
            elif module.startswith('test_macos_') or module == 'test_ci_local_macos':
                platforms = ('macos',)
        recipients = [p for p in result if p in platforms]
        if not recipients:
            raise ValueError('No selected platform can run ' + case)
        for p in recipients:
            result[p].append(case)
    return {p: dict(cases=cases, repeat=args.repeat, related=False)
            for p, cases in result.items() if cases}


def plan(args, sha):
    inventory = JOBS.copy()
    if args.job:
        wanted = set(args.job)
        if wanted.intersection(('cli-macos-core', 'cli-macos-native')):
            wanted.add('cli-macos-debug')
        # Windows 'cli' produces the package. Only independent guest checks
        # can run alone. The CLI integration job belongs to Linux.
        inventory = {p: tuple(j for j in (WINDOWS_SINGLE if p == 'windows' else JOBS[p]) if j in wanted)
                     for p in PLATFORMS if not args.platform or p in args.platform}
        inventory = {p: jobs for p, jobs in inventory.items() if jobs}
        if wanted != {key for jobs in inventory.values() for key in jobs}:
            raise ValueError('A requested job is outside the platform filter')
    if args.base:
        base = checked_sha(args.base)
        git('merge-base', '--is-ancestor', base, sha)
        names = git('diff', '--name-only', '--no-renames', '-z', base, sha).split(b'\0')
        inventory = changed_plan([os.fsdecode(n) for n in names if n])
    if args.case:
        inventory = {p: ('focus',) for p in focused_cases(args)}
    if args.platform:
        inventory = {p: inventory[p] for p in args.platform if p in inventory}
    if not inventory:
        raise ValueError('No selected platforms')
    return inventory


def read_report(path):
    if not path.is_file() or path.is_symlink() or path.stat().st_size > 8 << 20:
        raise ValueError('Missing or oversized local report')
    return json.loads(path.read_bytes())


def confirmed_cases(records, focus):
    """Require evidence for every selected case on every requested attempt."""
    if not isinstance(records, list) or not records:
        return False
    expected = selection(focus)
    if any(row.get('group') != 0 or row.get('passed') is not True
           or type(row.get('attempt')) is not int for row in records):
        return False
    for attempt in range(1, focus['repeat'] + 1):
        for kind, names in expected.items():
            field = 'modules' if kind == 'module' else 'names'
            suite = 'python' if kind == 'module' else kind
            matches = [row for row in records if row.get('attempt') == attempt and row.get('kind') == suite]
            if (len(matches) != 1 or not isinstance(matches[0].get(field), list)
                    or not set(names).issubset(matches[0][field])):
                return False
    return True


def needs_desktop(cases):
    return any(case.startswith(('cli:desktop::', 'cli:platform::windows::', 'tauri:'))
               for case in cases)


def windows_receipt(path, sha, focus, code, passed=()):
    """Bind imported evidence to the same guest, exit and completed rollback."""
    folder = path.parent
    expected = 'report.json' if focus else 'matrix.json'
    if path.name != expected or not re.fullmatch('[a-z0-9-]{1,39}', folder.name):
        raise ValueError('Bad Windows evidence path')
    request = read_report(folder/'request.json')
    state = read_report(folder/'state.json')
    status = folder/'host-exit'
    rollback = folder/'rolled-back'
    for item in (status, rollback):
        if not item.is_file() or item.is_symlink() or not 0 < item.stat().st_size <= 64:
            raise ValueError('Missing Windows exit or rollback')
    result = int(status.read_text())
    if (request['id'] != folder.name or request['sha'] != sha
            or request['mode'] != ('recheck' if focus else 'matrix')
            or (focus and request.get('groups') != [json.loads(focus)])
            or state['state'] != 'Ready' or state['cargo'] is not False
            or state['result'] != result or state['exit'] != result
            or (code is not None and code != result) or not rollback.read_text().strip()):
        raise ValueError('Unconfirmed Windows job or rollback')
    if focus and result == 0 and not confirmed_cases(read_report(folder/'cases.json'), json.loads(focus)):
        raise ValueError('Missing Windows case results')
    desktop = (bool({'rust-14', 'native-9'}.intersection(passed))
               or (focus and result == 0 and needs_desktop(json.loads(focus)['cases'])))
    if desktop and request.get('interactive') is not True:
        raise ValueError('Missing interactive Windows guest')
    if request.get('interactive'):
        proof = read_report(folder/'desktop.json')
        session = proof.get('session')
        if (proof.get('id') != folder.name or proof.get('interactive') is not True
                or type(session) is not int or session <= 0):
            raise ValueError('Unconfirmed interactive Windows guest')
        log = folder/'run.log'
        if log.is_symlink() or not log.is_file():
            raise ValueError('Missing Windows worker transcript')
        with log.open('rb') as stream:
            if f'Verified limited desktop {session} for {folder.name}'.encode() not in stream.read(65536).splitlines():
                raise ValueError('Windows process ran outside the selected desktop')
    return result


def verified_retries(doc, paths):
    """Keep the original failures visible. Only identical executed steps qualify."""
    recovered = {}
    for path in paths:
        retry = read_report(path)
        if (not retry.get('completed') or not retry.get('runner_sha256')
                or any(doc.get(k) != retry.get(k) for k in ('platform', 'commit', 'workflow_sha256'))):
            raise ValueError('Retry does not cover this source and platform')
        originals = {job['id']: job for job in doc['jobs']}
        matched = False
        for job in retry['jobs']:
            prior = originals.get(job['id'], {})
            for step in job.get('steps', []):
                if step['status'] in ('not run', 'local'):
                    continue
                identity = ('name','index','part','body_sha256','directory','env','condition')
                previous = [s for s in prior.get('steps', []) if s['status']=='fail'
                            and all(s.get(k)==step.get(k) for k in identity)]
                if not previous:
                    continue
                if len(previous)!=1 or not step.get('body_sha256') or not step.get('execution_started'):
                    raise ValueError('Unconfirmed rerun')
                key = (job['id'], step['index'], step.get('part'))
                if key in recovered or step['started_at'] < previous[0]['started_at'] + previous[0]['seconds']:
                    raise ValueError('Overlapping or ambiguous rerun')
                log = path.parent/step['log']
                if log.parent!=path.parent or log.is_symlink() or not log.is_file():
                    raise ValueError('No private retry log')
                with log.open('rb') as stream:
                    if hashlib.file_digest(stream, 'sha256').hexdigest()!=step['log_sha256']:
                        raise ValueError('Retry log changed')
                matched = True
                recovered[key] = dict(report=str(path), name=step['name'], original='fail',
                                      passed=step['status']=='pass' and step['exit_code']==0,
                                      seconds=step['seconds'], runner=retry['runner_sha256'])
        if not matched:
            raise ValueError('No matching failed step in the original run')
    return recovered


def timings(rows, jobs):
    """Keep actual check time separate from imports, queueing and boot time."""
    spent, waiting = {}, {}
    for key in jobs:
        job = rows.get(key, {})
        checks = job.get('steps', [job])
        samples = [s for s in checks if s.get('status') in ('pass', 'fail') and 'seconds' in s]
        if samples:
            queue = sum(s.get('heavy_wait_seconds', 0) for s in samples)
            if queue:
                waiting[key] = round(queue, 3)
            spent[key] = round(max(0, sum(s['seconds'] for s in samples) - queue), 3)
    return dict(check_seconds=spent, queue_seconds=waiting)


def confirmed_pass(step):
    return (step.get('exit_code') == 0
            and all(re.fullmatch(r'[0-9a-f]{64}', step.get(k, '')) for k in ('body_sha256', 'log_sha256')))


def summarize(doc, platform, jobs, sha, workflow, retries=()):
    label = LABEL[platform]
    if platform == 'windows' and jobs == ('focus',):
        label = 'native Windows owner-machine preflight'
    if (doc.get('commit') != sha or doc.get('workflow_sha256') != workflow
            or doc.get('platform') != label or not doc.get('runner_sha256')):
        raise ValueError('Wrong source, platform or missing runner identity')
    rows = {j['id']: j for j in doc['jobs']}
    if len(rows) != len(doc['jobs']):
        raise ValueError('Duplicate job identities')
    recovered = verified_retries(doc, retries)
    passed, failed, missing, fixed = [], {}, {}, []
    for key in jobs:
        job = rows.get(key, {})
        status = job.get('status')
        steps = job.get('steps', [])
        if status == 'fail':
            failures = [s for s in steps if s['status']=='fail']
            unresolved = [s['name'] for s in failures if not recovered.get(
                (key, s['index'], s.get('part')), {}).get('passed')]
            if (failures and not unresolved and not job.get('reason')
                    and all(s['status'] in ('local', 'fail') or
                            (s['status'] == 'pass' and confirmed_pass(s)) for s in steps)):
                fixed.append(key)
            else:
                failed[key] = job.get('reason') or unresolved or job.get('tail', '')[-500:]
        elif status == 'pass':
            if label == 'disposable Windows':
                if not confirmed_pass(job):
                    missing[key] = 'Missing Windows step receipt'
                else:
                    passed.append(key)
            elif not any(s['status'] == 'pass' for s in steps):
                missing[key] = 'No passing checks recorded'
            elif any(s['status'] not in ('local','pass') for s in steps):
                missing[key] = 'Unconfirmed step in passing job'
            elif any(s['status'] == 'pass' and not confirmed_pass(s) for s in steps):
                missing[key] = 'Missing or inconsistent step receipt'
            else:
                passed.append(key)
        else:
            missing[key] = job.get('reason') or [s.get('reason', s.get('name')) for s in job.get('steps', [])
                                                 if s['status'] not in ('local', 'pass')]
    if not doc.get('completed'):
        missing['runner'] = (doc.get('preparation_or_runner_error') or doc.get('preparation_error')
                             or 'No completion record')
    if platform == 'macos' and 'guest' in doc and doc.get('rolled_back') is not True:
        missing['guest'] = 'Mac clone removal unconfirmed'
    return dict(status='fail' if failed else 'incomplete' if missing else 'pass',
                passed=passed, failed=failed, missing=missing, recovered=fixed, retries=list(recovered.values()),
                excluded=doc.get('exclusions', []), runner=doc['runner_sha256'],
                **timings(rows, jobs))


def mac_command(cfg, output, sha, jobs, focus):
    host = cfg['host']
    if not re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9._-]{0,100}', host):
        raise ValueError('Use a configured SSH alias')
    root, repo, python = [cfg[key] for key in ('root','repo','python')]
    if any(not v.startswith('/') or '..' in Path(v).parts or '\n' in v for v in (root,repo,python)):
        raise ValueError('Use absolute paths on the Mac')
    ssh = ['ssh', '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=12', host]
    remote = root + '/' + output.name
    runner = remote + '-runner'
    # Bootstrap solely from reviewed Git objects. The Mac independently verifies
    # every helper against the same SHA before running any workflow command.
    command = [python, '-I', '-B', '-u', runner+'/scripts/ci/local-macos.py',
               '--sha', sha, '--root', root, '--repo', repo, '--output', remote,
               '--workers', '4'] + (['--focus', focus] if focus else ['--jobs', ','.join(jobs)])
    script = 'set -eu\numask 077\nmkdir -p ' + shlex.quote(root) + '\nmkdir ' + shlex.quote(runner)
    script += '\ntar xf - -C ' + shlex.quote(runner)
    # Give another local build time to release the slot. The adapter still
    # has to acquire it atomically, and no existing holder is displaced.
    wait = ('\ntries=0\nwhile test -d "$HOME/zerus-dev/.heavy.lock"; do\n'
               '  if test "$tries" -ge 120; then echo "Mac build slot busy" >&2; exit 2; fi\n'
               '  sleep 10\n  tries=$((tries+1))\ndone\nexec ')
    if cfg.get('use_guest'):
        if jobs not in (('ios-kit',), ('focus',)):
            raise ValueError('Select the iOS host package or exact CLI cases in a Mac guest')
        helper = 'local_mac_guest.py'
        expected = hashlib.sha256((HERE/helper).read_bytes()).hexdigest()
        # Verify the separately installed driver before running its bytes.
        # The guest receives only the selected source and offline inputs.
        probe = ('import hashlib,sys,pathlib\n'
                 '__file__=sys.argv.pop(1)\n'
                 'source=pathlib.Path(__file__).read_bytes()\n'
                 'if hashlib.sha256(source).hexdigest()!=sys.argv[2]: raise SystemExit("Guest adapter mismatch")\n'
                 'exec(compile(source,__file__,"exec"))')
        command = [python, '-I', '-B', '-u', '-c', probe, root+'/isolated/'+helper, '--adapter', expected,
                   '--sha', sha, '--output', remote]
        if focus:
            command += ['--focus', focus]
        script = 'set -eu\numask 077'
    script += wait + shlex.join(command)
    return ssh + [script], ssh + [shlex.join(['cat', remote+'/report.json'])]


def invoke(platform, cfg, output, sha, jobs, focus, log):
    local = output / platform
    report = local / 'report.json'
    if platform == 'linux':
        cmd = [sys.executable, '-B', '-u', str(HERE/'local-linux.py'), '--sha', sha, '--output', str(local),
               '--cache', cfg['cache'], '--workers', '4', '--heavy', cfg.get('heavy', str(HERE/'local-slot.sh'))]
        for name in ('tool_bin','slirp','android_cache','docker_subnet','kernel'):
            if cfg.get(name):
                cmd += ['--'+name.replace('_','-'), cfg[name]]
        if cfg.get('online'):
            cmd += ['--online']
        cmd += ['--focus', focus] if focus else ['--jobs', ','.join(jobs)]
        code = sp.run(cmd, stdout=log, stderr=sp.STDOUT, cwd=REPO).returncode
    elif platform == 'macos':
        run, fetch = mac_command(cfg, output, sha, jobs, focus)
        local.mkdir()
        harness = b'' if cfg.get('use_guest') else git('archive', sha, 'scripts/ci')
        code = sp.run(run, input=harness, stdout=log, stderr=sp.STDOUT).returncode
        with report.open('xb') as stream:
            sp.run(fetch, stdout=stream, stderr=log, check=True, timeout=60)
    else:
        lab = Path(cfg['lab']).resolve(strict=True)
        local.mkdir()
        cmd = [str(lab/'check'), str(REPO), sha, '--receipt', str(local/'run-id')]
        if focus:
            payload = json.loads(focus)
            if needs_desktop(payload['cases']):
                cmd += ['--interactive']
            cmd += ['--repeat', str(payload['repeat'])]
            for case in payload['cases']:
                cmd += ['--case', case]
        else:
            cmd += ['--mode', 'matrix']
            if jobs != JOBS['windows']:
                for key in jobs:
                    cmd += ['--check', key]
        code = sp.run(cmd, stdout=log, stderr=sp.STDOUT).returncode
        key = (local/'run-id').read_text().strip()
        if not re.fullmatch('[a-z0-9-]{1,39}', key):
            raise ValueError('Bad Windows run identity')
        folder = lab/'runs'/key
        report = folder/('report.json' if focus else 'matrix.json')
    return code, report


def run_one(platform, jobs, cfg, out, sha, workflow, focus, existing, retries):
    start = time.monotonic()
    evidence = {}
    try:
        if existing:
            code, path = None, existing.absolute()
        else:
            with (out / (platform+'.log')).open('xb') as log:
                code, path = invoke(platform, cfg[platform], out, sha, jobs, focus, log)
        evidence.update(report=str(path), exit_code=code)
        doc = read_report(path)
        if platform == 'macos' and cfg.get('macos', {}).get('use_guest') and not doc.get('guest'):
            raise ValueError('The selected macOS checks require a private VM receipt')
        if focus:
            step = doc['jobs'][0]['steps'][0]
            actual = json.loads(base64.b64decode(step['body'].split()[-1], validate=True))
            if actual != json.loads(focus):
                raise ValueError('Wrong focused selection')
        result = summarize(doc, platform, jobs, sha, workflow, retries)
        if platform == 'windows':
            try:
                code = windows_receipt(path, sha, focus, code, result['passed'])
                evidence.update(exit_code=code, rolled_back=True)
            except (OSError, KeyError, TypeError, ValueError) as err:
                result.update(error=str(err), rolled_back=False)
                if result['status'] != 'fail':
                    result.update(status='incomplete')
        if code not in (0, None, 2) and result['status'] != 'fail':
            result.update(status='fail', error=f'Runner exited with {code}')
        # A complete Mac adapter run always returns 2 unless it is focused.
        # The requested job records determine its local coverage.
        if code == 2 and (platform != 'macos' or focus) and result['status'] != 'fail':
            result.update(status='incomplete')
    except (OSError, KeyError, TypeError, IndexError, ValueError, AttributeError, sp.SubprocessError) as err:
        result = dict(status='incomplete', error=str(err))
    return dict(result, **evidence, imported=existing is not None, elapsed=round(time.monotonic()-start, 2))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--config', type=Path, default=Path.home()/'.config/zerus/local-matrix.toml')
    parser.add_argument('--sha', default=git('rev-parse','HEAD').decode().strip())
    parser.add_argument('--platform', choices=PLATFORMS, action='append')
    scope = parser.add_mutually_exclusive_group()
    scope.add_argument('--base')
    scope.add_argument('--case', action='append')
    scope.add_argument('--job', action='append', choices=JOBS['linux'] + JOBS['macos'] + WINDOWS_SINGLE,
                       help='repeat individual jobs including required producers')
    parser.add_argument('--repeat', type=int, choices=range(1,11), default=1)
    parser.add_argument('--plan', action='store_true')
    parser.add_argument('--mac-guest', action='store_true', help='use a fresh offline Mac clone for ios-kit or CLI cases')
    parser.add_argument('--evidence', action='append', default=[], metavar='PLATFORM=REPORT')
    parser.add_argument('--linux-retry', action='append', type=Path, default=[],
                        help='report of executed steps that previously failed in --evidence linux=...')
    args = parser.parse_args()
    if args.repeat != 1 and not args.case:
        parser.error('--repeat requires --case')
    if args.mac_guest and not args.platform:
        args.platform = ['macos']
    sha = checked_sha(args.sha)
    jobs = plan(args, sha)
    workflow = hashlib.sha256(git('show', sha+':'+WORKFLOW)).hexdigest()
    report = dict(commit=sha, workflow_sha256=workflow, diagnostic_only=True, requested=jobs,
                  platforms={}, completed=False)
    selections = focused_cases(args) if args.case else {}
    if args.mac_guest:
        if (jobs.get('macos') not in (('ios-kit',), ('focus',))
                or any(not c.startswith('cli:') for c in selections.get('macos', {}).get('cases', []))):
            parser.error('--mac-guest requires --job ios-kit or exact CLI cases on macOS')
        report['mac_guest'] = True
    if selections:
        report['selections'] = selections
    if args.plan:
        print(json.dumps(report, indent=2))
        return 2
    evidence = {}
    for spec in args.evidence:
        name, sep, path = spec.partition('=')
        if not sep or name not in jobs or name in evidence or not path:
            parser.error('Use one report for each supplied platform')
        evidence[name] = Path(path)
    if args.linux_retry and 'linux' not in evidence:
        parser.error('Supply original Linux evidence with a retry')
    config = tomllib.loads(args.config.read_text())
    config.setdefault('macos', {})['use_guest'] = args.mac_guest
    output = Path(config['results'])/('rehearsal-'+sha[:12]+'-'+str(time.time_ns()))
    output.mkdir(mode=0o700,parents=True)
    print(output, flush=True)
    focus = {platform: json.dumps(item, separators=(',',':')) for platform, item in selections.items()}

    def save():
        pending = output/'summary.tmp'
        pending.write_text(json.dumps(report, indent=2)+'\n')
        pending.replace(output/'summary.json')

    save()
    with ThreadPoolExecutor(max_workers=3) as pool:
        futures = {pool.submit(run_one, p, j, config, output, sha, workflow, focus.get(p), evidence.get(p),
                               args.linux_retry if p == 'linux' else []): p
                   for p,j in jobs.items()}
        for future in as_completed(futures):
            name, result = futures[future], future.result()
            report['platforms'][name] = result
            print(name, result['status'], result.get('error', ''), flush=True)
            save()
    report['completed'] = True
    save()
    states = {p['status'] for p in report['platforms'].values()}
    return 1 if 'fail' in states else 2 if 'incomplete' in states else 0


if __name__ == '__main__':
    try:
        sys.exit(main())
    except (OSError, KeyError, ValueError, sp.SubprocessError) as error:
        sys.exit('Local rehearsal refused. ' + str(error))
