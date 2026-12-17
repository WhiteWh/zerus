"""Local diagnostics in a provisioned, offline, single-use Windows guest.

The host owns the boot disk overlay and will discard it after collecting the
report. Never invoke from the ordinary desktop preflight. No release credentials,
hosted-runner membership, wildcard process cleanup or external agent accounts.
"""
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import sys
import time

DESKTOP = 'windows-desktop'
RUST_STEPS = tuple(range(10, 16))
NATIVE_STEPS = (5, 6, 7, 9)
INDEPENDENT = (tuple(f'rust-{i}' for i in RUST_STEPS)
               + tuple(f'native-{i}' for i in NATIVE_STEPS))
ARTIFACTS = {
    'cli': ['target/release/hgs.exe', 'target/release/zerus-mobile-connector.exe',
            'target/debug/examples/fake_agent.exe', 'target/debug/examples/fake_ssh.exe'],
    'gui': ['target/windows-next/release/hgs-tray.exe'],
    'zip': ['artifacts/zerus-windows-x86_64.zip'],
    'setup': ['artifacts/installer/zerus-windows-x86_64-setup.exe'],
}
SHELL_EXCLUSIONS = ('hosted loader diagnostics', 'hosted actor adversary',
                    'hosted frontend adversary', 'hosted frontend-replay adversary')


def local_shell(source):
    """Keep the original hosted script intact and project only the reviewed subset."""
    expected = 'e93f735b39e772ba5a8ae3cd7c831f6a9fcc989d91855c368f55306282be775c'
    if hashlib.sha256(source.encode()).hexdigest() != expected:
        raise ValueError('Review the changed Windows shell recipe')
    start = source.index('on_exit() {')
    end = source.index('native_status=0')
    source = source[:start] + source[end:]
    for mode in ('actor', 'frontend', 'frontend-replay'):
        source = source.replace(f'bash scripts/ci/windows-frontend-adversary.sh {mode} || native_status=1\n', '')
    if 'windows-frontend-adversary' in source or 'windows-shell-loader' in source:
        raise ValueError('Hosted-only shell check')
    return 'bash -c ' + shlex.quote(source) + ' scripts/ci/windows-next-shell.sh'


def digest(path):
    if path.is_symlink() or not path.is_file():
        raise ValueError(f'Expected a regular file at {path}')
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def local_core(source):
    """Run the standalone Cargo checks without invoking the hosted-only parent."""
    commands = [
        'rustup component add --toolchain 1.100.1 rustfmt',
        'cargo +1.100.1 fmt --check --manifest-path crates/presence-sampler/Cargo.toml',
        'cargo +1.100.1 clippy --locked --manifest-path crates/presence-sampler/Cargo.toml --all-targets -- -D warnings',
        'cargo +1.100.1 test --locked --manifest-path crates/presence-sampler/Cargo.toml',
        'cargo +1.100.1 test --locked --manifest-path client/core/Cargo.toml --no-fail-fast',
    ]
    lines = [line.strip() for line in source.splitlines()]
    if any(command not in lines for command in commands):
        raise ValueError('Review the changed Windows core checks')
    return 'unset HGS_TEST_BIN\n' + '\n'.join(commands)


def validate(request, root, account, commit):
    if (request.get('mode') != 'matrix' or request.get('sha') != commit
            or not re.fullmatch('[a-f0-9]{40}', commit)
            or not re.fullmatch('[a-z0-9-]{1,39}', request.get('id', ''))
            or account.lower() != request.get('worker') or not account.lower().endswith('\\zerusworker')
            or request.get('disposable') is not True or root != request.get('checkout')):
        raise ValueError('Missing disposable guest identity')
    if 'checks' in request:
        checks = request['checks']
        if (not isinstance(checks, list) or not 1 <= len(checks) <= len(INDEPENDENT)
                or any(key not in INDEPENDENT for key in checks) or len(checks) != len(set(checks))):
            raise ValueError('Only independent Windows checks can be requested separately')


def save(path, data):
    temporary = path.with_suffix('.tmp')
    temporary.write_text(json.dumps(data, indent=2), encoding='utf-8')
    temporary.replace(path)


class Suite:
    def __init__(self, request, folder, deps):
        import yaml
        self.folder = folder
        self.requested = request.get('checks')
        self.deps = deps
        workflow = Path('.github/workflows/checks.yml')
        self.jobs = yaml.safe_load(workflow.read_bytes())['jobs']
        self.report = dict(version=1, platform='disposable Windows', commit=request['sha'],
                           workflow_sha256=digest(workflow), runner_sha256=digest(Path(__file__)),
                           diagnostic_only=True, completed=False, jobs=[], artifacts={},
                           exclusions=['hosted membership and load comparisons', 'live model credentials',
                                       'host suite with wildcard process cleanup',
                                       'GitHub-only frontend adversaries and hosted loader diagnostics',
                                       'global runtime installation and publication'])
        self.ok = set()
        self.env = dict(os.environ, GITHUB_WORKSPACE=str(Path.cwd()), RUNNER_TEMP=str(folder / 'tmp'),
                        CARGO_TARGET_DIR='W:/target',
                        CI='true', CARGO_TERM_COLOR='never', CARGO_NET_OFFLINE='true',
                        RUST_TEST_THREADS='4', ZERUS_BUILD_JOBS='4', ZERUS_TEST_JOBS='4',
                        RAYON_NUM_THREADS='4', NPM_CONFIG_CACHE=str(folder / 'npm'),
                        NPM_CONFIG_OFFLINE='true', NPM_CONFIG_AUDIT='false', NPM_CONFIG_FUND='false')
        self.env['PATH'] += r';C:\Program Files\Git\usr\bin'
        self.bash = r'C:\Program Files\Git\bin\bash.exe'

    def save(self):
        save(self.folder / 'matrix.json', self.report)

    def step(self, key, job=DESKTOP, index=None, *, body=None, needs=(), timeout=2400, env=None):
        directory = Path.cwd()
        if index is not None:
            spec = self.jobs[job]
            if spec['runs-on'] != 'windows-2025':
                raise ValueError('Workflow platform changed')
            item = spec['steps'][index]
            body = item['run']
            condition = item.get('if', '')
            allowed = ('', '${{ !cancelled() }}', "${{ !cancelled() && steps.root-tests.conclusion != 'skipped' }}")
            if condition not in allowed or item.get('shell', 'bash') != 'bash' or '${{' in body:
                raise ValueError('Review the updated workflow step before running')
            if key == 'native-5':
                if body.strip() != 'bash scripts/ci/client-native.sh windows core':
                    raise ValueError('Review the Windows core entry point')
                body = local_core(Path('scripts/ci/client-native.sh').read_text(encoding='utf-8'))
            if key == 'native-9':
                if body.strip() != 'bash scripts/ci/windows-next-shell.sh':
                    raise ValueError('Review the Windows shell entry point')
                body = local_shell(Path('scripts/ci/windows-next-shell.sh').read_text(encoding='utf-8'))
            directory /= item.get('working-directory', '.')
            if not directory.resolve().is_relative_to(Path.cwd()):
                raise ValueError('Unexpected workflow working directory')
        if any(s in body for s in ('--end ', 'ensure-webview2.py', 'windows-membership-hosted.py')):
            raise ValueError('Hosted-only operation')
        row = dict(id=key, source_job=job, index=index, status='not run',
                   body_sha256=hashlib.sha256(body.encode()).hexdigest())
        if key == 'native-9':
            row['exclusions'] = list(SHELL_EXCLUSIONS)
        self.report['jobs'].append(row)
        try:
            for dep in needs:
                if dep not in self.ok:
                    row['reason'] = 'Missing successful producer ' + dep
                    return
                for path, expected in self.report['artifacts'].get(dep, {}).items():
                    if digest(Path(path)) != expected:
                        raise ValueError('Artifact changed since production')
            if min(shutil.disk_usage(path).free for path in (Path.cwd(), Path('W:/'))) < 10 * 1024**3:
                raise RuntimeError('Free space below 10 GiB')
            script = self.folder / (key + '.sh')
            script.write_text('set -euo pipefail\nmkdir -p "$GITHUB_WORKSPACE/artifacts/test-results"\n'
                              + body + '\n', encoding='utf-8', newline='\n')
            log = self.folder / (key + '.log')
            row.update(status='running', started_at=time.time())
            self.save()
            with log.open('xb') as stream:
                proc = subprocess.run([self.bash, str(script)], env={**self.env, **(env or {})},
                                      cwd=directory, stdin=subprocess.DEVNULL, stdout=stream,
                                      stderr=subprocess.STDOUT, timeout=timeout)
            row.update(exit_code=proc.returncode, log_sha256=digest(log))
            with log.open('rb') as stream:
                stream.seek(max(0, log.stat().st_size - 4000))
                row['tail'] = stream.read().decode('utf-8', 'replace')
            if proc.returncode:
                raise RuntimeError(f'Exit {proc.returncode}')
            if key == 'survival' and not re.search(r'Ran [1-9]\d* tests .*\s+OK\s*$', row['tail']):
                raise ValueError('Installer tests skipped or inconclusive')
            if key in ARTIFACTS:
                self.report['artifacts'][key] = {p: digest(Path(p)) for p in ARTIFACTS[key]}
            row.update(status='pass')
            self.ok.add(key)
        except (ValueError, RuntimeError, OSError) as exc:
            row.update(status='fail', reason=str(exc))
        except subprocess.TimeoutExpired:
            row.update(status='fail', reason='Deadline, stop this guest')
            raise
        finally:
            if 'started_at' in row:
                row['seconds'] = round(time.time() - row['started_at'], 2)
            self.save()

    def desktop(self):
        self.step('cli', index=6, timeout=3600)
        self.step('node', index=14)
        self.step('gui', index=15, needs=('node',), timeout=4200,
                  env={'CARGO_TARGET_DIR': 'W:/target/windows-next'})
        self.step('notices', index=17, needs=('node',))
        self.step('conpty', body='python scripts/fetch-conpty.py --nupkg "$ZERUS_DEPS/conpty.nupkg" --output "$RUNNER_TEMP/conpty"')
        self.step('zip', index=19, needs=('cli','gui','notices','conpty'))
        self.step('setup', index=20, needs=('zip',))
        self.step('survival', needs=('cli','zip','setup','conpty'), timeout=800, body=r'''
export HGS_TEST_BIN=$(cygpath -w "$PWD/target/release/hgs.exe")
export HGS_TEST_INSTALLER=$(cygpath -w "$PWD/artifacts/installer/zerus-windows-x86_64-setup.exe")
export HGS_TEST_PORTABLE_ZIP=$(cygpath -w "$PWD/artifacts/zerus-windows-x86_64.zip")
export HGS_TEST_CONPTY_DIR=$(cygpath -w "$RUNNER_TEMP/conpty")
export HGS_TEST_INSTALLER_VERSION="$(cat VERSION)"
export HGS_TEST_INSTALLER_LOG_DIR=$(cygpath -w "$PWD/artifacts/test-results/installer-setup")
cd tests
python -u -m unittest -v test_windows_installer_survival''')
        self.step('registration', body='python scripts/ci/windows-desktop-registration-tests.py')
        self.step('client', index=7, needs=('cli',))
        self.step('transport', index=8, needs=('cli',))
        self.step('gateway', index=12, needs=('cli','conpty'))
        self.step('encrypted', 'windows-encrypted-runtime', 6)

    def run(self):
        if self.requested is None:
            self.desktop()
        else:
            self.report['selected_checks'] = self.requested
        wanted = self.requested or INDEPENDENT
        for i in RUST_STEPS:
            if f'rust-{i}' in wanted:
                self.step(f'rust-{i}', 'windows-tests', i, timeout=7200 if i == 12 else 2400)
        for i in NATIVE_STEPS:
            if f'native-{i}' in wanted:
                self.step(f'native-{i}', 'client-native-windows', i, timeout=4200)
        self.report['completed'] = True
        self.save()
        return int(any(job['status'] != 'pass' for job in self.report['jobs']))


def main():
    if os.name != 'nt':
        raise SystemExit('Requires a fresh disposable Windows guest')
    identity = Path(sys.executable).drive + r'\ZerusSetup\selection.json'
    request = json.loads(Path(identity).read_bytes())
    commit = subprocess.check_output(['git', 'rev-parse', 'HEAD'], text=True).strip()
    account = subprocess.check_output(['whoami.exe'], text=True).strip()
    validate(request, str(Path.cwd()), account, commit)
    folder = Path('C:/zr') / request['id']
    if (folder / 'matrix.json').exists() or Path('target').exists():
        raise RuntimeError('Expected a new guest checkout')
    subprocess.run(['cmd.exe','/d','/c','mklink','/J',str(Path.cwd()/'target'),r'W:\target'], check=True)
    (folder/'npm').mkdir()
    deps = Path(os.environ['ZERUS_DEPS'])
    for compressed, destination in [('crates.tgz',Path(os.environ['CARGO_HOME'])), ('npm.tgz',folder/'npm')]:
        subprocess.run(['tar.exe','-xzf',str(deps/compressed),'-C',str(destination)],check=True)
    return Suite(request,folder,deps).run()


if __name__ == '__main__':
    sys.exit(main())
