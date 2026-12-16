"""Run the frozen source recipe suites in order. Only compilation may overlap."""
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time

CARGO = ('cargo', 'test', '--frozen', '--release')
SUITES = (
    ('cli', ()),
    ('tauri', ('--manifest-path', 'client/src-tauri/Cargo.toml', '--features', 'video', '--lib')),
    # Journal handoff tests also need Python aiohttp. CI runs them separately.
    ('connector', ('--manifest-path', 'services/mobile/connector/Cargo.toml', '--lib',
                   '--test', 'config_vectors', '--test', 'journal_vectors', '--test', 'runtime_vectors',
                   '--test', 'mutations', '--test', 'launch_runtime', '--test', 'binary')),
)


def environment(name):
    env = os.environ.copy()
    if name == 'tauri':
        env['HGS_TEST_BIN'] = str(Path(env['CARGO_TARGET_DIR']) / 'release/hgs')
    return env


def run(overlap, suites=SUITES):
    for index, (name, args) in enumerate(suites):
        started = time.monotonic()
        compiler = None
        with tempfile.TemporaryFile() as log:
            try:
                with subprocess.Popen([*CARGO, *args], env=environment(name), stdout=subprocess.PIPE,
                                      stderr=subprocess.STDOUT) as tests:
                    for raw in tests.stdout:
                        sys.stdout.buffer.write(raw)
                        sys.stdout.buffer.flush()
                        # libtest has begun running. Cargo has finished writing
                        # this target and no other suite may execute tests yet.
                        if (overlap and not compiler and index + 1 < len(suites)
                                and re.fullmatch(rb'running [1-9]\d* tests?\s*', raw)):
                            package, flags = suites[index + 1]
                            print(f'Preparing {package} test binaries during {name}', flush=True)
                            compiler = subprocess.Popen([*CARGO, *flags, '--no-run', '--jobs', '2'],
                                                        stdout=log, stderr=subprocess.STDOUT,
                                                        env=environment(package))
                    status = tests.wait()
                    finished = time.monotonic()
            finally:
                if compiler is not None:
                    compiler.wait()
            print(f'Arch {name} tests and build {finished-started:.1f}s, '
                  f'waiting for preparation {time.monotonic()-finished:.1f}s', flush=True)
            if compiler is not None and compiler.returncode:
                log.seek(0)
                for raw in log:
                    sys.stdout.buffer.write(raw)
                return 1
            if status:
                return 1
    return 0


if __name__ == '__main__':
    sys.exit(run(os.environ.get('ZERUS_PREBUILD_ARCH_TESTS') == '1'))
