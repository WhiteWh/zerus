#!/usr/bin/env python3
"""Check cheap Stable prerequisites locally, without building or dispatching."""
from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
import shlex
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
RUST = "1.100.1"
# Only packages whose formatting is checked in the release matrix. The CLI
# and Tauri trees still contain legacy formatting outside that contract.
PACKAGES = (
    "client/core",
    "crates/content-search", "crates/desktop-catalog", "crates/desktop-ledger",
    "crates/desktop-migration", "crates/desktop-read-policy", "crates/file-lock",
    "crates/freedesktop-notify", "crates/mobile-task-edit", "crates/presence-sampler",
    "crates/replica", "crates/replica-ffi", "crates/team-plan", "crates/watch-protocol",
    "services/mobile/connector", "services/mobile/crypto", "services/mobile/relay",
    "services/mobile/workspace-tests",
)


def source():
    def git(*args):
        return subprocess.check_output(["git", *args], cwd=ROOT, text=True, timeout=30).strip()

    if git("status", "--porcelain", "--untracked-files=normal"):
        raise SystemExit("Use a clean checkout of the intended release commit.")
    return git("rev-parse", "--verify", "HEAD")


def checks():
    yield [sys.executable, "-B", "scripts/ci/check-source.py"]
    yield [sys.executable, "-B", "scripts/check-ui-separators.py"]
    for package in PACKAGES:
        yield ["cargo", "+" + RUST, "fmt", "--check", "--manifest-path", package + "/Cargo.toml"]


def run(command):
    try:
        result = subprocess.run(command, cwd=ROOT, env=dict(os.environ, CARGO_NET_OFFLINE="true"),
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=120)
    except (OSError, subprocess.TimeoutExpired) as error:
        return str(error)
    if result.returncode:
        return result.stdout.decode(errors="replace") or f"exit {result.returncode}"
    return None


def main(announce=True):
    commit = source()
    version = (ROOT / "VERSION").read_text().strip()
    commands = list(checks())
    if announce:
        print(f"Checking {commit}", flush=True)
    with ThreadPoolExecutor(max_workers=4) as pool:
        failed = []
        for command, error in zip(commands, pool.map(run, commands)):
            if error is not None:
                failed.append(shlex.join(command))
                print(error, file=sys.stderr)
    if source() != commit:
        raise SystemExit("Checkout changed during preflight. Check the intended commit again.")
    if failed:
        print("Reproduce each failure locally", *failed, sep="\n", file=sys.stderr)
        return 1
    if not announce:
        return 0
    print(f"{len(commands)} local checks passed for {commit}. Full qualification is still required.")
    print("For an owner-requested Stable build on this commit, check for active verification first.")
    print(shlex.join(["gh", "workflow", "run", "release.yml", "--ref", "main",
                      "-f", f"version={version}", "-f", f"expected_commit={commit}"]))
    return 0


if __name__ == "__main__":
    sys.exit(main())
