#!/usr/bin/env python3
"""Measure a standalone macOS Watch with private saved sessions and no writes."""
import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import resource
import runpy
import shutil
import subprocess
import tempfile
import threading
import time
import uuid


def cpu_seconds():
    usage = resource.getrusage(resource.RUSAGE_CHILDREN)
    return usage.ru_utime + usage.ru_stime


def timings(samples):
    if not samples:
        raise RuntimeError("no ping replies in measurement interval")
    ordered = sorted(samples)
    return {f"p{q}_ms": round(ordered[math.ceil(q * len(ordered) / 100) - 1], 3)
            for q in (50, 95, 99, 100)} | {"count": len(ordered)}


def measure(binary, env, size, seconds):
    expected = {"run:" + str(uuid.UUID(int=i + 1)): f"codex/project-{i%100:03}/session-{i:05}"
                for i in range(size)}
    result = {"pages": 0}
    pings, steady = [], []
    complete = threading.Event()
    stopped = threading.Event()
    cutoff = None
    cpu = cpu_seconds()
    start = time.monotonic()
    child = subprocess.Popen([binary, "watch", "--json"], env=env, stdin=subprocess.PIPE,
                             stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)

    def receive():
        nonlocal cutoff
        try:
            for line in child.stdout:
                event = json.loads(line)
                now = time.monotonic()
                kind = event["t"]
                if kind == "hello":
                    result["hello_ms"] = round((now - start) * 1000, 1)
                elif kind == "pong":
                    sent = int(event["id"]) / 1e9
                    pings.append((now - sent) * 1000)
                    if cutoff and sent > cutoff + 0.2:
                        steady.append(pings[-1])
                elif kind == "error":
                    result["error"] = "Watch reported an error"
                    return
                elif kind == "snapshot" and event.get("topic") == "catalog" and not complete.is_set():
                    result["pages"] += 1
                    for item in event["items"]:
                        if expected.pop(item["key"], None) != item["row"]["name"]:
                            result["error"] = "duplicate, unexpected or renamed session"
                            return
                    if event.get("last"):
                        if expected:
                            result["error"] = "incomplete catalog"
                            return
                        cutoff = time.monotonic()
                        result.update(rows=size, complete_ms=round((cutoff - start) * 1000, 1))
                        complete.set()
        finally:
            stopped.set()

    reader = threading.Thread(target=receive, daemon=True)
    reader.start()
    elapsed = False
    try:
        while not stopped.is_set():
            if complete.is_set():
                if time.monotonic() - cutoff >= seconds:
                    elapsed = True
                    break
            elif time.monotonic() - start > 60:
                raise TimeoutError("catalog did not complete")
            ping = dict(op="ping", id=str(time.monotonic_ns()))
            child.stdin.write((json.dumps(ping) + "\n").encode())
            child.stdin.flush()
            time.sleep(.05)
    finally:
        child.stdin.close()
        if stopped.is_set():
            child.stdout.close()
        try:
            child.wait(timeout=15)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait()
            raise
        reader.join(timeout=2)
        child.stdout.close()
    if child.returncode or reader.is_alive() or not elapsed or "error" in result or "hello_ms" not in result:
        raise RuntimeError(result.get("error", "incomplete Watch measurement"))
    result.update(cpu_seconds=round(cpu_seconds() - cpu, 2), idle_seconds=seconds,
                  ping=timings(pings), steady=timings(steady))
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--hgs", type=Path, required=True)
    parser.add_argument("--rows", type=int, default=2000)
    parser.add_argument("--idle-seconds", type=int, default=300)
    args = parser.parse_args()
    if not 1 <= args.rows <= 2000 or not 1 <= args.idle_seconds <= 3600:
        parser.error("use 1..2000 rows and 1..3600 idle seconds")
    fixture = runpy.run_path(str(Path(__file__).with_name("search-scale.py")))
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="watch-saved-") as path:
        root = Path(path).resolve()
        binary = Path(shutil.copy2(args.hgs, root / "hgs"))
        digest = hashlib.sha256(binary.read_bytes()).hexdigest()
        # Exclude first-execution verification of the private executable copy.
        subprocess.run([binary, "--version"], check=True, stdout=subprocess.DEVNULL, timeout=30)
        fixture["generate"](root, args.rows, 0, distinct_transcripts=True)
        env = fixture["environment"](root)
        (root / "config/projects.local").write_text("".join(
            f"project-{i:03}=/srv/example/project-{i:03}\n" for i in range(100)))
        result = measure(binary, env, args.rows, args.idle_seconds)
        print(json.dumps(dict(result, sha256=digest)))


if __name__ == "__main__":
    main()
