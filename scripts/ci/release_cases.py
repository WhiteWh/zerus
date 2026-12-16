"""Bounded, diagnostic-only parsing of test output from one Actions job."""
from collections import Counter, defaultdict
from pathlib import PurePosixPath
import json
import re
import subprocess

CLOCK = re.compile(r'^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?Z ')
ANSI = re.compile(r'\x1b\[[\d;]*m')
NAME = r'[A-Za-z_][A-Za-z_0-9]*'
RUST = re.compile(fr'{NAME}(?:::{NAME})*')
PYTHON = re.compile(fr'test_\w+\.{NAME}\.test_\w+', re.ASCII)
METHOD = fr'(test_\w+) \(({PYTHON.pattern})\)'
SUMMARY = re.compile(r'test result: (ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored;')
CASE = re.compile(fr'test ({RUST.pattern}) \.\.\. (ok|FAILED|ignored(?:, .*)?)')
MAX_LOG = 48 << 20
MAX_CASES = 30000
# Native methods need private providers and the original geometry. A generic
# unittest invocation, even one that returns zero, cannot establish that proof.
AGGREGATES = {'CLI (macos-15)', 'Suite results', 'Nightly verification gate', 'CI gate'}


def lines(stream):
    remaining = MAX_LOG
    while raw := stream.readline(65537):
        remaining -= len(raw)
        if remaining < 0:
            raise ValueError('Job log exceeds the diagnostic budget')
        if len(raw) > 65536:
            while not raw.endswith(b'\n'):
                raw = stream.readline(65537)
                remaining -= len(raw)
                if not raw or remaining < 0:
                    raise ValueError('Truncated or oversized line')
            yield ''
            continue
        yield CLOCK.sub('', ANSI.sub('', raw.decode('utf-8', 'replace').rstrip('\r\n')))


def lane(job):
    name = job.split(' / ')[-1]
    if 'source recipe / ' in job or name == 'Arch package':
        return 'arch'
    if 'Windows' in name or 'windows-' in name:
        return 'windows'
    if 'macOS' in name or 'macos-' in name or 'iOS' in name:
        return 'macos'
    return 'linux'


def target(job):
    name = job.split(' / ')[-1]
    if name.startswith('Desktop client core checks'):
        return 'core'
    if name.startswith('Desktop client Tauri checks'):
        return 'tauri'
    if name.startswith(('CLI (ubuntu-', 'CLI Rust tests (', 'macOS CLI unit and debug build')):
        return 'cli'
    return None


def observations(job, text):
    """Retain identifiers, counts and timings only. Never replay a log command."""
    current = target(job)
    outcomes = defaultdict(Counter)
    seconds = defaultdict(list)
    failures, reported = Counter(), Counter()
    ambiguous = False
    for line in text:
        if len(outcomes) + len(seconds) > MAX_CASES or len(failures) > 256:
            raise ValueError('Too many cases for one job')
        # Multiple packages can have the same src/lib.rs. Prefer the actual
        # test executable name, and refuse to guess for an integration binary.
        if line.lstrip().startswith(('Running unittests ', 'Running tests/', 'Doc-tests ')):
            binary = re.search(r'[/\\](?:deps|out)[/\\]([a-zA-Z0-9_]+)-[a-f0-9]+(?:\.exe)?\)', line)
            current = {'hgs': 'cli', 'zerus_client_core': 'core', 'zerus_client_lib': 'tauri'}.get(
                binary[1] if binary else '')
            continue
        if m := CASE.fullmatch(line):
            name, result = m.groups()
            if len(name) > 320:
                ambiguous = True
                continue
            kind = 'arch-' + current if current in ('cli', 'tauri') and 'source recipe / ' in job else current
            key = (kind or 'unknown', name)
            outcomes[key][result.split(',')[0]] += 1
            if result == 'FAILED':
                failures[key] += 1
        elif m := SUMMARY.match(line):
            reported['rust'] += int(m[3])
        elif m := re.fullmatch(r'(?:FAIL|ERROR): ' + METHOD + r'(?: \(.*\))?', line, re.ASCII):
            if m[2].endswith('.' + m[1]) and len(m[2]) <= 320:
                failures['python', m[2]] += 1
            else:
                ambiguous = True
        elif m := re.fullmatch(METHOD + r' \.\.\. (ok|FAIL|ERROR|skipped.*)', line, re.ASCII):
            if m[2].endswith('.' + m[1]) and len(m[2]) <= 320:
                outcomes['python', m[2]][m[3].split(' ')[0]] += 1
        elif m := re.fullmatch(r'FAILED \((.*)\)', line):
            reported['python'] += sum(int(n) for n in re.findall(r'(?:failures|errors)=(\d+)', m[1]))
        elif line.startswith(('ZERUS_CASE_TIME=', 'ZERUS_NATIVE_DIAGNOSTIC=')):
            try:
                event = json.loads(line.split('=', 1)[1])
                if isinstance(event, dict):
                    if event.get('event') != 'end':
                        continue
                    name, elapsed = event.get('id'), event.get('elapsed')
                else:
                    name, elapsed = event
                if (isinstance(name, str) and len(name) <= 320 and PYTHON.fullmatch(name)
                        and type(elapsed) in (float, int) and 0 <= elapsed <= 3600
                        and len(seconds[name]) < 32):
                    seconds[name].append(elapsed)
            except (TypeError, ValueError, RecursionError):
                continue
    actual = Counter()
    for (kind, _), n in failures.items():
        actual['python' if kind == 'python' else 'rust'] += n
    for key, counts in outcomes.items():
        if counts['FAIL'] + counts['ERROR'] > failures[key]:
            ambiguous = True
    complete = not ambiguous and actual == reported
    cases = []
    for (kind, name), count in sorted(failures.items()):
        runnable = (count == 1 and kind != 'unknown' and (lane(job) != 'arch' or kind.startswith('arch-'))
                    and 'native' not in job.lower() and 'real-agent' not in job.lower()
                    and (kind != 'python' or ('_native.' not in name and not name.startswith('test_worktree'))))
        cases.append(dict(kind=kind, name=name, count=count, runnable=runnable))
    return dict(cases=cases, complete=complete, outcomes=outcomes, seconds=seconds)


def changed_tests(repo, before, after):
    """Follow imports and literal module/file references on both sides of a change."""
    def git(*args):
        return subprocess.check_output(['git', '-C', str(repo), *args], timeout=30, text=True).splitlines()

    if not all(re.fullmatch('[a-f0-9]{40}', sha) for sha in (before, after)):
        raise ValueError('Full source commits required')
    pending = set(git('diff', '--name-only', '--no-renames', before, after, '--', 'tests/*.py'))
    found = set(pending)
    for _ in range(16):
        if not pending:
            break
        if len(found) > 128:
            raise ValueError('Shared test change requires broader coverage')
        pattern = '|'.join(sorted({re.escape(PurePosixPath(p).stem) for p in pending}))
        related = set()
        for rev in (before, after):
            proc = subprocess.run(['git', '-C', str(repo), 'grep', '-l', '-w', '-E', '-e', pattern,
                                   rev, '--', 'tests/*.py'], capture_output=True, timeout=30, text=True)
            if proc.returncode not in (0, 1):
                raise ValueError('Unable to inspect test consumers')
            related.update(row.removeprefix(rev + ':') for row in proc.stdout.splitlines())
        pending = related - found
        found.update(pending)
    if pending:
        raise ValueError('Test consumer graph exceeds the inspection budget')
    existing = set(git('ls-tree', '-r', '--name-only', after, '--', 'tests'))
    return sorted(PurePosixPath(p).stem for p in found & existing
                  if re.fullmatch(r'tests/test_\w+\.py', p, re.ASCII))
