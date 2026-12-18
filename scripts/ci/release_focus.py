"""Execute a bounded diagnostic selection inside a local CI checkout."""
from collections import Counter, defaultdict
from pathlib import Path
import base64
import json
import os
import re
import subprocess
import sys
import tempfile
import time

from release_cases import PYTHON, RUST, observations

TARGETS = {
    'cli': ['--bin', 'hgs'],
    'arch-cli': ['--release', '--bin', 'hgs'],
    'arch-tauri': ['--release', '--manifest-path', 'client/src-tauri/Cargo.toml', '--features', 'video', '--lib'],
    'core': ['--manifest-path', 'client/core/Cargo.toml', '--lib'],
    'core-test': ['--manifest-path', 'client/core/Cargo.toml', '--test'],
    'tauri': ['--manifest-path', 'client/src-tauri/Cargo.toml', '--lib'],
}
MAX_SELECTIONS = 128
CARGO = ['cargo', '+1.100.1']


def selection(data):
    if (not isinstance(data, dict) or set(data) != {'cases', 'repeat', 'related'}
            or type(data['repeat']) != int or not 1 <= data['repeat'] <= 10
            or type(data['related']) != bool or not isinstance(data['cases'], list)
            or not 1 <= len(data['cases']) <= MAX_SELECTIONS):
        raise ValueError('Expected a bounded nonempty selection')
    groups = defaultdict(list)
    for entry in data['cases']:
        if not isinstance(entry, str) or not entry.isascii() or len(entry) > 336:
            raise ValueError('Invalid test identifier')
        kind, _, name = entry.partition(':')
        valid = ((kind in TARGETS and RUST.fullmatch(name)) or
                 (kind == 'python' and PYTHON.fullmatch(name)) or
                 (kind == 'module' and re.fullmatch(r'test_\w+', name)))
        if not valid or (kind == 'core-test' and '::' not in name) or name in groups[kind]:
            raise ValueError('Invalid or duplicate test selector')
        groups[kind].append(name)
    return groups


def output(command):
    print('Running', *command, flush=True)
    # The outer runner owns the deadline and the entire process group.
    with tempfile.TemporaryFile() as log:
        result = subprocess.run(command, stdout=log, stderr=subprocess.STDOUT)
        if log.tell() > 32 << 20:
            raise ValueError('Focused test output exceeded the inspection budget')
        log.seek(0)
        text = log.read(32 << 20).decode('utf-8', 'replace')
    if result.returncode:
        print(text[-12000:], flush=True)
        raise ValueError('Test command failed')
    return text


def rust(kind, names, related):
    if kind == 'core-test':
        # Integration targets have their own libtest namespaces. Keep the
        # target name in the receipt even for identically named methods.
        targets = defaultdict(list)
        for name in names:
            target, _, case = name.partition('::')
            targets[target].append(case)
        matched = []
        for target, cases in targets.items():
            passed = rust_cases(kind, cases, related, [*TARGETS[kind], target])
            matched.extend(target + '::' + case for case in passed)
        return matched
    return rust_cases(kind, names, related, TARGETS[kind])


def rust_cases(kind, names, related, flags):
    command = [*CARGO, 'test', '--locked', *flags, '--']
    if kind == 'tauri' and sys.platform == 'linux':
        command = ['env', '-u', 'DISPLAY', 'WAYLAND_DISPLAY=zerus-none', 'GDK_BACKEND=x11',
                   'WEBKIT_DISABLE_DMABUF_RENDERER=1', 'ZERUS_CLIENT_HEADLESS=1',
                   'xvfb-run', '-a', '-s', '-screen 0 1440x900x24', *command]
    if related:
        prefixes = {name.rpartition('::')[0] + '::' for name in names if '::' in name}
        available = output(command + ['--list', '--format', 'terse'])
        ignored = set(output(command + ['--ignored', '--list', '--format', 'terse']).splitlines())
        adjacent = [row[:-6] for row in available.splitlines() if row.endswith(': test')
                    and row.startswith(tuple(prefixes)) and row[:-6] not in names and row not in ignored]
        if len(adjacent) > MAX_SELECTIONS - len(names):
            raise ValueError('Related Rust module is too large. Run its full local job.')
        names = names + adjacent
    text = output(command + ['--exact', *names])
    observed = observations('', text.splitlines())
    passed = Counter()
    for (_, name), counts in observed['outcomes'].items():
        if counts == {'ok': 1}:
            passed[name] += 1
    summaries = re.findall(r'(?m)^test result: ok\. (\d+) passed; 0 failed; 0 ignored;', text)
    if (passed != Counter(names) or summaries != [str(len(names))] or observed['cases']
            or not observed['complete']):
        raise ValueError('Expected one unambiguous active pass per selected Rust case')
    return names


def python(names, modules, related, reverse):
    for name in names + modules:
        module = name.split('.')[0]
        path = Path('tests', module + '.py')
        if not path.is_file() or path.is_symlink() or module.endswith('_native'):
            raise ValueError('Missing test module or native suite needs its own harness')
    # Never invoke a dotted callable taken directly from a log. The child
    # discovers test cases from the repository module and checks exact IDs.
    failures = []
    checked = []
    tests = str(Path('tests').resolve())
    os.environ['PYTHONPATH'] = tests
    for module in sorted({n.split('.')[0] for n in names} | set(modules), reverse=reverse):
        selected = [n for n in names if n.startswith(module + '.')]
        worktree = module.startswith('test_worktree')
        if worktree:
            raise ValueError('Process inventory tests require the dedicated worktree job')
        mode = 'all' if module in modules else 'class' if related else 'exact'
        try:
            text = output([sys.executable, '-B', str(Path(__file__).resolve()), 'unittest', module,
                           mode, *selected, *(['--reverse'] if reverse else [])])
            passed = json.loads(text.splitlines()[-1])
            if (not isinstance(passed, list) or not passed or
                    any(not isinstance(n, str) or not PYTHON.fullmatch(n) for n in passed)
                    or not set(selected) <= set(passed)):
                raise ValueError('Missing Python test results')
            checked.extend(passed)
        except (ValueError, IndexError, OSError) as error:
            print(error, file=sys.stderr)
            failures.append(module)
    if failures:
        raise ValueError('Python checks failed in ' + ', '.join(failures))
    return checked


def run_unittest(module, mode, names):
    import unittest

    sys.path.insert(0, str(Path('tests').resolve()))
    loader = unittest.TestLoader()
    tests = loader.discover('tests', pattern=module + '.py')
    if loader.errors:
        raise ValueError('Test discovery failed')

    def cases(suite):
        for test in suite:
            if isinstance(test, unittest.TestSuite):
                yield from cases(test)
            else:
                yield test

    reverse = '--reverse' in names
    names = [name for name in names if name != '--reverse']
    classes = {n.rpartition('.')[0] for n in names}
    selected = [t for t in cases(tests) if mode == 'all' or t.id() in names
                or (mode == 'class' and t.id().rpartition('.')[0] in classes)]
    if reverse:
        selected.reverse()
    ids = Counter(t.id() for t in selected)
    if not ids or max(ids.values()) != 1 or any(ids[n] != 1 for n in names):
        raise ValueError('Missing or ambiguous unittest ID')
    result = unittest.TextTestRunner(verbosity=2).run(unittest.TestSuite(selected))
    skipped = {case.id() for case, _ in result.skipped}
    skipped.update(case.id() for case, _ in result.expectedFailures)
    if (not result.wasSuccessful() or result.testsRun != len(selected)
            or skipped.intersection(names) or len(skipped) >= len(selected)):
        raise ValueError('Required unittest results were skipped, missing or failed')
    print(json.dumps([test.id() for test in selected if test.id() not in skipped]))


# Only reviewed controller suites are independent of CLI fixtures. Unknown
# modules and mixed selections retain the integration prerequisites.
PYTHON_ONLY = frozenset({
    'test_ci_health', 'test_ci_local', 'test_ci_local_macos', 'test_ci_local_windows',
    'test_ci_local_matrix', 'test_release_control',
})


def debug_prerequisites(groups):
    modules = {name.partition('.')[0] for kind in ('python', 'module')
               for name in groups.get(kind, ())}
    if not modules - PYTHON_ONLY and 'tauri' not in groups:
        return []
    build = [*CARGO, 'build', '--locked', '--bin', 'hgs']
    if modules - PYTHON_ONLY:
        build += ['--example', 'fake_agent']
        if 'test_task_exchange' in modules:
            build += ['--example', 'task_phone_cache']
    return build


def execute(data):
    groups = selection(data)
    failed = []
    if 'arch-tauri' in groups:
        output([*CARGO, 'build', '--locked', '--release', '--bin', 'hgs'])
    os.environ['CARGO_TERM_COLOR'] = 'never'
    build = debug_prerequisites(groups)
    if build:
        output(build)
        cli = Path(os.environ.get('CARGO_TARGET_DIR', 'target')) / 'debug' / (
            'hgs.exe' if os.name == 'nt' else 'hgs')
        os.environ['HGS_TEST_BIN'] = str(cli.resolve(strict=True))
        if 'task_phone_cache' in build:
            phone = cli.parent / 'examples' / ('task_phone_cache' + cli.suffix)
            os.environ['HGS_TEST_TASK_PHONE_BIN'] = str(phone.resolve(strict=True))
    threads = os.environ.get('RUST_TEST_THREADS')
    for attempt in range(1, data['repeat'] + 1):
        serial = attempt % 2 == 0
        if serial or threads:
            os.environ['RUST_TEST_THREADS'] = '1' if serial else threads
        else:
            os.environ.pop('RUST_TEST_THREADS', None)
        for kind in [*TARGETS, 'python']:
            names = groups.get(kind, [])
            modules = groups.get('module', []) if kind == 'python' else []
            if not names and not modules:
                continue
            started = time.monotonic()
            passed = False
            try:
                if kind == 'python':
                    names = python(names, modules, data['related'], serial)
                else:
                    if kind.endswith('tauri'):
                        profile = 'release' if kind == 'arch-tauri' else 'debug'
                        exe = 'hgs.exe' if os.name == 'nt' else 'hgs'
                        os.environ['HGS_TEST_BIN'] = str((Path(os.environ['CARGO_TARGET_DIR']) / profile / exe).resolve(strict=True))
                    names = rust(kind, names, data['related'])
                passed = True
            except (OSError, ValueError) as error:
                print(error, file=sys.stderr)
                failed.append((kind, attempt))
            print('ZERUS_FOCUS=' + json.dumps(dict(kind=kind, names=names, modules=modules,
                  attempt=attempt, serial_rust_reverse_python=serial, passed=passed,
                  seconds=round(time.monotonic() - started, 3))), flush=True)
    return 1 if failed else 0


if __name__ == '__main__':
    if sys.argv[1] == 'unittest':
        run_unittest(sys.argv[2], sys.argv[3], sys.argv[4:])
    else:
        sys.exit(execute(json.loads(base64.b64decode(sys.argv[1], validate=True))))
