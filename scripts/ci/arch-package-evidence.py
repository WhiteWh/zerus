#!/usr/bin/env python3
"""Stream the full Arch check with bounded resource and compiler observations."""
from collections import deque
from datetime import datetime, timezone
import json
from pathlib import Path, PurePosixPath
import re
import shlex
import subprocess
import sys
import threading
import time


SAMPLE_SECONDS = 30
MAX_SAMPLES = 150
MAX_BOUNDARIES = 24
MAX_KILLS = 4
ANSI = re.compile(r"\x1b\[[0-?]*[ -/]*[@-~]")
MAKEPKG_PHASE = re.compile(r"^==> Starting (prepare|build|check|package)\(\)")
COMPILE = re.compile(r"^Compiling ([a-zA-Z0-9_-]{1,80}) v([a-zA-Z0-9.+_-]{1,40})(?:\s|$)")
COMPILED = re.compile(r"^Finished .* profile .*target\(s\) in ")
CARGO_KILL = re.compile(r"\(signal: 9(?:[,)])")
OOM_LINE = re.compile(r"oom-kill:|out of memory:|killed process \d+|invoked oom-killer", re.I)


def read_small(path, limit=1024):
    try:
        with path.open(encoding="ascii", errors="replace") as stream:
            value = stream.read(limit + 1)
        return value.strip() if len(value) <= limit else None
    except OSError:
        return None


def mount_path(field):
    return PurePosixPath(re.sub(r"\\([0-7]{3})", lambda match: chr(int(match[1], 8)), field))


def cgroup_v2(proc=Path("/proc/self")):
    # Docker can mount the job's cgroup as the root of its own namespace.
    membership = next((line[3:] for line in (read_small(proc / "cgroup", 8192) or "").splitlines()
                       if line.startswith("0::")), None)
    if not membership or not membership.startswith("/") or ".." in PurePosixPath(membership).parts:
        return None
    group = PurePosixPath(membership)
    for line in (read_small(proc / "mountinfo", 256 * 1024) or "").splitlines():
        mount, _, filesystem = line.partition(" - ")
        fields = mount.split()
        if not filesystem.startswith("cgroup2 ") or len(fields) < 5:
            continue
        root = mount_path(fields[3])
        if group == PurePosixPath("/"):
            return Path(mount_path(fields[4]))
        if group.is_relative_to(root):
            return Path(mount_path(fields[4]) / group.relative_to(root))
    return None


def memory_sample(group):
    if group is None:
        return None
    sample = {name: read_small(group / name, 64)
              for name in ("memory.current", "memory.peak", "memory.max", "cpu.max")}
    for name in ("memory.events", "memory.events.local"):
        counts = {}
        for line in (read_small(group / name) or "").splitlines():
            key, _, value = line.partition(" ")
            if key in ("max", "oom", "oom_kill", "oom_group_kill") and value.isdecimal():
                counts[key] = int(value)
        sample[name] = counts or None
    return sample


def kernel_oom(since):
    # Bound the kernel buffer, probe time, number of rows and every excerpt.
    try:
        result = subprocess.run(
            ["dmesg", "--syslog", "--buffer-size=65536", "--color=never",
             "--level=emerg,alert,crit,err,warn", "--since", since],
            text=True, errors="replace", capture_output=True, timeout=2, check=False,
        )
    except (OSError, subprocess.TimeoutExpired):
        return {"status": "unavailable"}
    if result.returncode:
        denied = re.search(r"not permitted|permission denied", result.stderr, re.I)
        return {"status": "permission_denied" if denied else "unavailable"}
    lines = [line[:240] for line in result.stdout.splitlines() if OOM_LINE.search(line)]
    return {"status": "readable", "recent_matches": lines[-4:]}


def rustc_kill(line):
    if not CARGO_KILL.search(line[-100:]):
        return None
    parts = line.split(chr(96), 2)
    if len(parts) != 3 or len(parts[1]) > 128 * 1024:
        return None
    try:
        args = shlex.split(parts[1])
    except ValueError:
        return None
    if not any(PurePosixPath(arg).name == "rustc" for arg in args):
        return None
    context = {"signal": 9, "test": "--test" in args, "target": "rustc-host-default"}
    rustc_flags = ("crate-name", "crate-type", "target", "emit")
    codegen_flags = ("opt-level", "lto", "codegen-units", "debuginfo", "panic")
    for at, arg in enumerate(args):
        if arg == "-C":
            setting = args[at + 1] if at + 1 < len(args) else ""
        elif arg.startswith("-C"):
            setting = arg[2:]
        elif arg.startswith("--"):
            setting = arg[2:]
        else:
            continue
        key, equals, value = setting.partition("=")
        if key in rustc_flags and arg.startswith("--"):
            if not equals:
                value = args[at + 1] if at + 1 < len(args) else ""
        elif key not in codegen_flags or not arg.startswith("-C"):
            continue
        if re.fullmatch(r"[a-zA-Z0-9_.,+-]{1,80}", value):
            context[key] = value
    return context


class Evidence:
    def __init__(self):
        now = datetime.now().astimezone()
        self.since = now.strftime("%Y-%m-%d %H:%M:%S")
        self.start = self.phase_start = time.monotonic()
        self.phase = "makepkg-setup"
        self.check_stage = None
        self.compiles = deque(maxlen=4)
        self.group = cgroup_v2()
        self.boundaries = self.kills = 0
        self.kernel = kernel_oom(self.since)

    def emit(self, event, **extra):
        now = time.monotonic()
        record = {
            "event": event,
            "utc": datetime.now(timezone.utc).isoformat(timespec="milliseconds"),
            "elapsed_s": round(now - self.start, 3),
            "phase": self.phase,
            "phase_elapsed_s": round(now - self.phase_start, 3),
            "check_stage": self.check_stage,
            "cgroup": memory_sample(self.group),
            "recent_compiles": list(self.compiles),
            **extra,
        }
        print("ARCH_PACKAGE_EVIDENCE " + json.dumps(record), flush=True)

    def boundary(self, event, **extra):
        if self.boundaries < MAX_BOUNDARIES:
            self.boundaries += 1
            self.emit(event, **extra)
            stage = f" ({self.check_stage})" if self.check_stage else ""
            elapsed = round(time.monotonic() - self.start, 1)
            print(f"::notice title=Arch package phase::{event} {self.phase}{stage} at {elapsed} s",
                  flush=True)

    def observe(self, raw):
        line = ANSI.sub("", raw).strip()
        if phase := MAKEPKG_PHASE.match(line):
            self.boundary("phase-end", next_phase=phase[1])
            self.phase = phase[1]
            self.phase_start = time.monotonic()
            self.check_stage = "compile" if self.phase == "check" else None
            self.compiles.clear()
            self.boundary("phase-start")
        elif compile_unit := COMPILE.match(line):
            self.compiles.append(" ".join(compile_unit.groups()))
            if self.phase == "check" and self.check_stage != "compile":
                self.check_stage = "compile"
                self.boundary("cargo-compile-start")
        elif self.phase == "check" and COMPILED.match(line):
            self.check_stage = "run-tests"
            self.boundary("cargo-compile-finished")
        elif self.kills < MAX_KILLS and (compiler := rustc_kill(line)):
            self.kills += 1
            kernel = kernel_oom(self.since) if self.kernel["status"] == "readable" else self.kernel
            self.emit("rustc-sigkill", compiler=compiler, kernel=kernel)
            print("::warning title=Arch rustc SIGKILL::See ARCH_PACKAGE_EVIDENCE and runner conclusion", flush=True)


def observe_stream(stream):
    evidence = Evidence()
    evidence.emit(
        "start", kernel=evidence.kernel, cgroup_scope="self-v2" if evidence.group else "unavailable",
        limits="Cgroup totals, not per-process RSS. Kernel access is best effort. "
               "The signal sender is not available from Cargo or cgroup counters. "
               "Use the hosted job conclusion for cancellation and time limits.",
    )
    stopped = threading.Event()
    lock = threading.Lock()

    def sample_while_running():
        for _ in range(MAX_SAMPLES):
            if stopped.wait(SAMPLE_SECONDS):
                return
            with lock:
                evidence.emit("sample")

    sampler = threading.Thread(target=sample_while_running, daemon=True)
    sampler.start()
    try:
        for line in stream:
            with lock:
                print(line, end="" if line.endswith("\n") else "\n", flush=True)
                evidence.observe(line)
    finally:
        stopped.set()
        sampler.join()
    kernel = kernel_oom(evidence.since) if evidence.kernel["status"] == "readable" else evidence.kernel
    evidence.emit("stream-end", kernel=kernel)


if __name__ == "__main__":
    observe_stream(sys.stdin)
