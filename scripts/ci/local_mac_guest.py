#!/usr/bin/env python3
"""Offline macOS checks requiring real sandbox and filesystem semantics.

Install this reviewed adapter in a private Tart lab, outside the test checkout.
Only a fresh APFS clone of the lab template executes source or Cargo commands.
"""
import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import socket
import subprocess as sp
import sys
import tempfile
import time
import uuid

TOOLCHAIN = '1.100.1'
REGISTRY = 'index.crates.io-1949cf8c6b5b557f'
TEMPLATE = 'zerus-mac-base'
WORKFLOW = '.github/workflows/checks.yml'


def digest(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def plan(workflow, focus):
    if focus:
        payload = json.loads(focus)
        if (set(payload) != {'cases', 'repeat', 'related'} or not isinstance(payload['cases'], list)
                or not payload['cases'] or len(payload['cases']) > 128 or payload['related'] is not False
                or type(payload['repeat']) is not int or not 1 <= payload['repeat'] <= 10
                or not all(re.fullmatch('cli:[a-zA-Z0-9_:]{1,320}', name) for name in payload['cases'])):
            raise ValueError('Expected exact CLI unit cases')
        body = 'python3 -B scripts/ci/release_focus.py ' + base64.b64encode(focus.encode()).decode()
        return 'focus', [('Exact local diagnostics', '.', body)]
    expected = [
        ('Project task replica library', '.', 'RUSTUP_TOOLCHAIN=1.100.1 bash mobile/ios/scripts/build-replica.sh'),
        ('ZerusKit tests', 'mobile/ios/ZerusKit', 'swift test'),
    ]
    for name, directory, body in expected:
        matches = [s for s in workflow['jobs']['ios']['steps'] if s.get('name') == name]
        env = {} if body == 'swift test' else {'CARGO_PROFILE_RELEASE_LTO': 'false',
                                              'CARGO_PROFILE_RELEASE_CODEGEN_UNITS': '16'}
        if (len(matches) != 1 or matches[0].get('working-directory', '.') != directory
                or matches[0].get('run') != body or 'if' in matches[0]
                or matches[0].get('env', {}) != env or matches[0].get('continue-on-error', False)
                or matches[0].get('shell', 'bash') != 'bash'):
            raise ValueError('Review the changed iOS host recipe')
    return 'ios-kit', expected


def verified_tests(path, focus):
    """Reject an empty Swift run or a missing selected CLI test, even with exit 0."""
    records = []
    with path.open('rb') as stream:
        for line in stream:
            if not focus and re.search(rb'(Executed [1-9]\d* tests?|Test run with [1-9]\d* tests? .*passed)', line):
                return True
            if focus and line.startswith(b'ZERUS_FOCUS='):
                records.append(json.loads(line.partition(b'=')[2]))
    if not focus:
        return False
    requested = json.loads(focus)
    names = {case.removeprefix('cli:') for case in requested['cases']}
    return (len(records) == requested['repeat'] and all(
        row['attempt'] == i and row['kind'] == 'cli' and row['passed'] is True and names == set(row['names'])
        for i, row in enumerate(records, 1)))


def stage(root, share, sha, env):
    repo = share/'source.git'
    git = ['git', '-c', 'core.hooksPath=/dev/null', '-c', 'credential.helper=']
    sp.run([*git, 'init', '--bare', '--initial-branch=main', repo], env=env, check=True, timeout=30)
    git += ['--git-dir', repo]
    sp.run([*git, 'fetch', '--depth=1', '--no-tags', '--no-recurse-submodules',
            'https://github.com/ufna/zerus.git', sha+':refs/heads/main'],
           env=env, check=True, timeout=360)
    if sp.check_output([*git, 'rev-parse', 'main'], env=env, text=True, timeout=20).strip() != sha:
        raise ValueError('Unexpected source')
    workflow = sp.check_output([*git, 'show', sha+':'+WORKFLOW], env=env, timeout=20)
    # Copy only public registry data and the pinned tools. No cargo config,
    # credentials, SSH directory, account data, agent sockets or signing keys.
    tool = 'rustup/toolchains/'+TOOLCHAIN+'-aarch64-apple-darwin'
    for name in (tool, 'cargo/registry/cache/'+REGISTRY, 'cargo/registry/index/'+REGISTRY):
        path = root/'cache'/name
        if not path.is_dir() or path.resolve() != path:
            raise ValueError('Missing private toolchain or crate cache')
        (share/name).parent.mkdir(parents=True, exist_ok=True)
        sp.run(['/bin/cp', '-cR', path, share/name], check=True, timeout=180)
    (share/'bin').mkdir()
    for name in ('cargo', 'rustc', 'rustdoc', 'rustup'):
        path = root/'tools'/name
        if not path.is_file() or path.is_symlink():
            raise ValueError('Missing private tool')
        shutil.copy(path, share/'bin'/name)
    return workflow


def prepare(sha):
    return r'''set -euo pipefail
test "$(id -u)" -ge 500
test "$(df -k / | tail -1 | awk '{print $4}')" -gt 12582912
src="/Volumes/My Shared Files/inputs"
cd "$HOME"
test ! -e zerus-run
mkdir zerus-run
cd zerus-run
cp -R "$src"/{cargo,rustup} .
mkdir bin
cp "$src"/bin/* bin/
git -c core.hooksPath=/dev/null clone --no-local "$src/source.git" repo
cd repo
test "$(git rev-parse HEAD)" = ''' + shlex.quote(sha) + '''
xcodebuild -version
'''


ENV = '''set -euo pipefail
cd "$HOME/zerus-run"
export PATH="$PWD/bin:/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin"
export CARGO_HOME="$PWD/cargo" RUSTUP_HOME="$PWD/rustup" RUSTUP_TOOLCHAIN=1.100.1
export CARGO_NET_OFFLINE=true CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4 RUST_TEST_THREADS=4
export CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0
export CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
cd repo
umask 022
'''


def run(args):
    import yaml
    lab = Path(__file__).resolve().parent
    root = lab.parent
    out = args.output.resolve()
    if (out.parent != root or not re.fullmatch('rehearsal-[a-f0-9]{12}-[0-9]+', out.name)
            or not re.fullmatch('[a-f0-9]{40}', args.sha) or digest(Path(__file__)) != args.adapter):
        raise ValueError('Wrong source, adapter or output')
    out.mkdir(mode=0o700)
    vm = 'zerus-' + uuid.uuid4().hex
    guard = Path.home()/'zerus-dev/.heavy.lock'
    env = dict(PATH='/usr/bin:/bin:/usr/sbin:/sbin', TART_HOME=str(lab/'tart-home'),
               TART_NO_AUTO_PRUNE='1', TART_NO_TELEMETRY='1', DOCKER_CONFIG=str(lab/'docker'),
               HOME=str(out), GIT_CONFIG_NOSYSTEM='1', GIT_CONFIG_GLOBAL='/dev/null', GIT_TERMINAL_PROMPT='0')
    tart = str(lab/'tart')
    doc = dict(commit=args.sha, runner_sha256=args.adapter, completed=False, jobs=[],
               platform='native macOS local preflight', diagnostic_only=True, guest=vm, rolled_back=False)
    def save():
        path = out/'pending'
        path.write_text(json.dumps(doc, indent=2))
        path.replace(out/'report.json')

    def control(*cmd, timeout=120):
        sp.run([tart, *cmd], env=env, timeout=timeout, check=True)

    def invoke(body, stream, timeout):
        return sp.run([tart, 'exec', vm, '/bin/bash', '-c', body], env=env, stdin=sp.DEVNULL,
                      stdout=stream, stderr=sp.STDOUT, timeout=timeout).returncode

    guard.mkdir(mode=0o700)
    (guard/'owner').write_text(vm)
    started = None
    cloned = False
    inputs = None
    try:
        if shutil.disk_usage(lab).free < 24 << 30:
            raise RuntimeError('Insufficient free space')
        inputs = tempfile.TemporaryDirectory(dir=out)
        share = Path(inputs.name)
        with (out/'vm.log').open('xb') as log:
            workflow = stage(root, share, args.sha, env)
            doc['workflow_sha256'] = hashlib.sha256(workflow).hexdigest()
            key, checks = plan(yaml.safe_load(workflow), args.focus)
            job = dict(id=key, status='not run', steps=[])
            doc['jobs'].append(job)
            for i, (name, cwd, body) in enumerate(checks):
                job['steps'].append(dict(name=name, index=i, status='not run', directory=cwd,
                                         body=body, body_sha256=hashlib.sha256(body.encode()).hexdigest()))
            save()
            control('clone', TEMPLATE, vm)
            cloned = True
            control('set', vm, '--cpu', '4', '--memory', '7168')
            # No NAT, bridge, host network, clipboard, audio or writable share.
            # The other end of this private datagram pair has no forwarding.
            net, sink = socket.socketpair(socket.AF_UNIX, socket.SOCK_DGRAM)
            with net, sink:
                started = sp.Popen([tart, 'run', vm, '--no-graphics', '--no-audio', '--no-clipboard',
                                    '--no-usb-accessories',
                                    '--dir=inputs:'+inputs.name+':ro', '--net-fd='+str(net.fileno())],
                                   pass_fds=(net.fileno(),), env=env, stdin=sp.DEVNULL,
                                   stdout=log, stderr=sp.STDOUT)
                for _ in range(60):
                    if started.poll() is not None:
                        raise RuntimeError('Guest stopped before startup')
                    try:
                        if invoke('test -d "/Volumes/My Shared Files/inputs/source.git"', log, 5) == 0:
                            break
                    except sp.TimeoutExpired:
                        pass
                    time.sleep(2)
                else:
                    raise RuntimeError('Guest agent unavailable')
                if invoke(prepare(args.sha), log, 300):
                    raise RuntimeError('Guest input verification failed')
                for step in job['steps']:
                    path = out/(key+'-'+str(step['index'])+'.log')
                    step.update(log=path.name, status='running', started_at=time.time())
                    save()
                    command = ENV + 'cd ' + shlex.quote(step['directory']) + '\n' + step['body']
                    with path.open('xb') as stream:
                        code = invoke(command, stream, 2400)
                    if code == 0 and (args.focus or step['body'] == 'swift test') and not verified_tests(path, args.focus):
                        code = 1
                        step['reason'] = 'Missing test results'
                    step.update(status='fail' if code else 'pass', exit_code=code,
                                seconds=round(time.time()-step['started_at'], 3), log_sha256=digest(path))
                    job['status'] = step['status']
                    save()
                    if code:
                        break
    except Exception as error:
        doc['preparation_error'] = str(error)[:600]
        raise
    finally:
        try:
            if started and started.poll() is None:
                control('stop', vm)
                started.wait(timeout=45)
            if cloned:
                control('delete', vm)
                doc['rolled_back'] = True
            if inputs:
                inputs.cleanup()
        finally:
            save()
            if (guard/'owner').read_text() == vm:
                (guard/'owner').unlink()
                guard.rmdir()
    doc['completed'] = doc['rolled_back']
    save()
    return int(job['status'] != 'pass')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--sha', required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--focus')
    parser.add_argument('--adapter', required=True)
    os.umask(0o077)
    sys.exit(run(parser.parse_args()))
