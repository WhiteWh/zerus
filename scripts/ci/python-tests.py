#!/usr/bin/env python3
"""Run integration test classes in parallel fresh processes; fixture globals stay local.

Every terminal fixture owns a private socket and temporary directory, so test
classes run concurrently. They mostly wait on terminals and timers, so the job
count defaults to min(CPU count, 16): ZERUS_PYTHON_JOBS, or else ZERUS_TEST_JOBS
(which also sets the Qt jobs), overrides it; 1 runs them one after another.
"""
import concurrent.futures
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]
TESTS = ROOT / "tests"
RESULTS = ROOT / "artifacts/test-results/python"
DURATIONS = RESULTS / "durations.json"
# Without local durations, those of a main run order the jobs: per job the larger
# of its Linux and macOS cli-results durations.json, in whole seconds.
SEED = Path(__file__).with_name("python-durations.json")
TIMEOUT = 600
# Larger classes run as several jobs of at most this many tests, unless they
# share a class fixture.
CHUNK = 12
WORKTREE_MODULES = frozenset({"test_worktrees", "test_worktree_lifecycle", "test_worktree_maintenance"})
LINUX_WORKTREE_MODULES = WORKTREE_MODULES | {"test_worktree_program_execution"}
DSH_HARNESS = "test_dsh_native.NativeHarness"
DSH_REMOVAL = DSH_HARNESS + ".test_managed_worktree_removal_preserves_native_archive_restore"

# The classes unittest discovery would load from the module, by their names in
# it, with their tests and whether they share a class fixture.
LIST_CLASSES = r'''
import importlib, json, sys, unittest
module = importlib.import_module(sys.argv[1])
loader = unittest.defaultTestLoader
base = unittest.TestCase.setUpClass.__func__
print(json.dumps([dict(name=name, tests=list(loader.getTestCaseNames(value)),
                       shared=value.setUpClass.__func__ is not base)
    for name, value in sorted(vars(module).items())
    if isinstance(value, type) and issubclass(value, unittest.TestCase) and loader.getTestCaseNames(value)]))
'''


# Keep the verbose unittest result intact. The small timing record never
# contains a failure message, parameter values or fixture output.
TIMED_TESTS = r"""
import json, time, unittest
class Result(unittest.TextTestResult):
    def startTest(self, test):
        super().startTest(test)
        self.started = time.monotonic()

    def stopTest(self, test):
        super().stopTest(test)
        self.stream.writeln("ZERUS_CASE_TIME=" + json.dumps([test.id(), round(time.monotonic() - self.started, 4)]))

unittest.main(module=None, testRunner=unittest.TextTestRunner(verbosity=2, resultclass=Result))
"""


def environment():
    return dict(os.environ, PYTHONPATH=os.pathsep.join(filter(None, [str(TESTS), os.environ.get("PYTHONPATH")])))


def jobs_for(module):
    """Jobs as (label, unittest names). A module that cannot be listed runs whole and reports why."""
    # macOS has no private PID namespace. Keep each complete process-inventory
    # module intact and run these after the unrelated process-mutating fixtures.
    if sys.platform == "darwin" and module in WORKTREE_MODULES:
        return [(module, [module])]
    result = subprocess.run([sys.executable, "-c", LIST_CLASSES, module], cwd=ROOT, env=environment(),
                            capture_output=True, text=True, timeout=120)
    try:
        classes = json.loads(result.stdout) if result.returncode == 0 else []
    except ValueError:
        classes = []
    jobs = []
    for case in classes:
        name, tests = f"{module}.{case['name']}", case["tests"]
        if sys.platform == "linux" and name == DSH_HARNESS:
            # Give this positive removal its own complete host and process
            # inventory. The other tests need ordinary host caller identity.
            methods = [f"{name}.{test}" for test in tests]
            if DSH_REMOVAL in methods:
                methods.remove(DSH_REMOVAL)
                jobs.append((DSH_REMOVAL, [DSH_REMOVAL]))
                if methods:
                    jobs.append((name, methods))
                continue
        parts = 1 if case["shared"] else -(-len(tests) // CHUNK)
        if parts == 1:
            jobs.append((name, [name]))
        else:
            jobs += [(f"{name}[{index + 1}/{parts}]", [f"{name}.{test}" for test in tests[index::parts]]) for index in range(parts)]
    return jobs or [(module, [module])]


def run(job):
    job, names = job
    started = time.monotonic()
    command = [sys.executable, "-c", TIMED_TESTS, *names]
    # A host's other jobs can deliberately hide process metadata. Cleanup must
    # then retain checkouts; positive deletion fixtures need their own inventory.
    if sys.platform == "linux" and (job.split(".")[0] in LINUX_WORKTREE_MODULES or job == DSH_REMOVAL):
        command = [sys.executable, str(Path(__file__).with_name("worktree-tests.py")), *names]
    if sys.platform == "darwin" and os.environ.get("GITHUB_ACTIONS") == "true" and job in WORKTREE_MODULES:
        command = [sys.executable, str(Path(__file__).with_name("macos-worktree-tests.py")),
                   "--hgs", os.environ.get("HGS_TEST_BIN", ""), job]
    try:
        result = subprocess.run(command, cwd=ROOT, env=environment(), capture_output=True, text=True, timeout=TIMEOUT)
        output, failed = result.stdout + result.stderr, result.returncode != 0
    except subprocess.TimeoutExpired as error:
        output = (error.stdout or b"").decode(errors="replace") if isinstance(error.stdout, bytes) else (error.stdout or "")
        output += f"\nFAIL: {job} exceeded {TIMEOUT // 60} minutes.\n"
        failed = True
    return job, output, failed, time.monotonic() - started


def partition_jobs(jobs, system=None):
    """macOS global process evidence must not race unrelated exec/exit fixtures."""
    if (system or sys.platform) != "darwin":
        return list(jobs), []
    parallel, deferred = [], []
    for item in jobs:
        (deferred if item[0].split(".")[0] in WORKTREE_MODULES else parallel).append(item)
    return parallel, deferred


def main():
    RESULTS.mkdir(parents=True, exist_ok=True)
    modules = [path.stem for path in sorted(TESTS.glob("test_*.py"))]
    workers = max(1, int(os.environ.get("ZERUS_PYTHON_JOBS") or os.environ.get("ZERUS_TEST_JOBS")
                         or min(os.cpu_count() or 1, 16)))
    with concurrent.futures.ThreadPoolExecutor(max_workers=workers) as pool:
        jobs = [job for listed in pool.map(jobs_for, modules) for job in listed]
    previous = {}
    for path in (DURATIONS, SEED):
        try:
            previous = json.loads(path.read_text())
            break
        except (OSError, ValueError):
            pass
    # Longest first keeps the slowest classes off the end of the run.
    jobs.sort(key=lambda job: -previous.get(job[0], len(job[1]) if len(job[1]) > 1 else
                                            (TESTS / (job[0].split(".")[0] + ".py")).stat().st_size / 1000))
    print(f"Running {len(jobs)} test jobs from {len(modules)} modules with {workers} parallel jobs", flush=True)
    outputs, failed, durations = {}, set(), {}
    started = time.monotonic()
    def record(result):
        name, output, job_failed, seconds = result
        print(f"\nRunning {name} ({seconds:.1f} s)", flush=True)
        print(output, end="", flush=True)
        outputs[name], durations[name] = output, round(seconds, 2)
        if job_failed:
            failed.add(name)

    parallel, deferred = partition_jobs(jobs)
    with concurrent.futures.ThreadPoolExecutor(max_workers=workers) as pool:
        for future in concurrent.futures.as_completed([pool.submit(run, job) for job in parallel]):
            record(future.result())
    # The strict kernel sampler still sees every owned process, including each
    # fixture's real blockers. Only unrelated fixtures have finished first.
    for job in deferred:
        record(run(job))
    for module in modules:
        parts = sorted(job for job in outputs if job == module or job.startswith(module + "."))
        (RESULTS / f"{module}.log").write_text("".join(f"== {job}\n{outputs[job]}" for job in parts))
    DURATIONS.write_text(json.dumps(durations, indent=1, sort_keys=True) + "\n")
    failed_modules = sorted({job.split(".")[0] + ".py" for job in failed})
    print(f"\nIntegration modules: {len(modules)}, failed: {len(failed_modules)} "
          f"({len(jobs)} jobs in {time.monotonic() - started:.0f} s)")
    if failed:
        print("Failed modules: " + ", ".join(failed_modules))
        print("Failed jobs: " + ", ".join(sorted(failed)))
    return bool(failed)


if __name__ == "__main__":
    # Homebrew's Python can lack PyYAML. Discovery and test workers both
    # import workflow contracts. Keep their dependency local to this run.
    if sys.platform == "darwin" and importlib.util.find_spec("yaml") is None:
        with tempfile.TemporaryDirectory(prefix="cli-yaml-") as target:
            subprocess.run([sys.executable, "-m", "pip", "install", "--only-binary=:all:",
                            "--no-deps", "--require-hashes", "--target", target, "-r",
                            str(Path(__file__).with_name("macos-cli-requirements.txt"))], check=True)
            os.environ["PYTHONPATH"] = os.pathsep.join(filter(None, [target, os.environ.get("PYTHONPATH")]))
            sys.exit(main())
    sys.exit(main())
