#!/usr/bin/env python3
"""Measure watch-v1 startup and polling with disposable synthetic bindings."""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import queue
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time


def generator(repo):
    spec = importlib.util.spec_from_file_location("search_scale", repo / "scripts/bench/search-scale.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def io_values(path):
    values = {}
    for line in path.read_text().splitlines():
        key, value = line.split(":", 1)
        if key in ("rchar", "read_bytes", "syscr"):
            values[key] = int(value)
    return values


def sample(process):
    root = Path(f"/proc/{process.pid}")
    io = io_values(root / "io")
    main = io_values(root / "task" / str(process.pid) / "io")
    status = (root / "status").read_text().splitlines()
    peak = next(int(line.split()[1]) * 1024 for line in status if line.startswith("VmHWM:"))
    return {
        "process": io,
        "main_thread": main,
        "peak_rss_bytes": peak,
    }


def difference(before, after):
    result = {}
    for scope in ("process", "main_thread"):
        result[scope] = {
            key: after[scope][key] - before[scope][key]
            for key in ("rchar", "read_bytes", "syscr")
        }
    result["peak_rss_bytes"] = after["peak_rss_bytes"]
    return result


def evict(paths):
    for path in paths:
        descriptor = os.open(path, os.O_RDONLY | os.O_NOFOLLOW)
        try:
            os.fsync(descriptor)
            os.posix_fadvise(descriptor, 0, 0, os.POSIX_FADV_DONTNEED)
        finally:
            os.close(descriptor)


class Watch:
    def __init__(self, hgs, env, root, timeout):
        self.process = None
        self.root = root
        self.timeout = timeout
        self.frames = queue.Queue()
        self.output_bytes = 0
        self.stderr = root / "watch-stderr"
        self.started = time.monotonic()
        self.process = subprocess.Popen(
            [str(hgs), "watch", "--json"],
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=self.stderr.open("wb"),
            text=True,
            start_new_session=True,
        )
        self.thread = threading.Thread(target=self.read, daemon=True)
        self.thread.start()

    def read(self):
        for line in self.process.stdout:
            self.output_bytes += len(line.encode())
            self.frames.put(json.loads(line))
        self.frames.put(None)

    def next(self, deadline):
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError("watch measurement deadline exceeded")
        try:
            frame = self.frames.get(timeout=min(remaining, 1.0))
        except queue.Empty:
            if self.process.poll() is not None:
                raise RuntimeError(f"watch exited: {self.stderr.read_text()[:4096]}")
            return None
        if frame is None:
            raise RuntimeError(f"watch stream ended: {self.stderr.read_text()[:4096]}")
        if frame.get("t") == "error":
            raise RuntimeError(f"watch error: {frame}")
        return frame

    def first_catalog(self):
        deadline = time.monotonic() + self.timeout
        pages = 0
        rows = 0
        keys = set()
        cursors = set()
        while True:
            frame = self.next(deadline)
            if frame is None:
                continue
            if frame.get("t") != "snapshot" or frame.get("topic") != "catalog":
                continue
            pages += 1
            cursors.add(frame["cursor"])
            items = frame.get("items") or []
            rows += len(items)
            keys.update(item["key"] for item in items)
            if frame.get("last"):
                return {
                    "seconds": time.monotonic() - self.started,
                    "pages": pages,
                    "rows": rows,
                    "unique_keys": len(keys),
                    "cursors": sorted(cursors),
                    "output_bytes": self.output_bytes,
                }

    def updated(self, key, prompt):
        deadline = time.monotonic() + max(60, self.timeout * 4)
        while True:
            frame = self.next(deadline)
            if frame is None:
                continue
            if frame.get("t") != "delta" or frame.get("topic") != "catalog":
                continue
            matches = [
                item for item in frame.get("upsert", [])
                if item.get("key") == key and item.get("row", {}).get("prompt") == prompt
            ]
            if matches:
                return {
                    "seconds": time.monotonic() - self.update_started,
                    "upsert_rows": len(matches),
                    "frame_cursor": frame["cursor"],
                }

    def replace(self, path, record):
        data = json.dumps(record, separators=(",", ":")).encode()
        temporary = path.parent / ".hgs-watch-scale"
        with temporary.open("xb") as output:
            output.write(data)
            output.flush()
            os.fsync(output.fileno())
        self.update_started = time.monotonic()
        os.replace(temporary, path)

    def close(self):
        self.process.stdin.close()
        self.process.wait(timeout=10)
        self.thread.join(timeout=2)
        if self.process.returncode != 0:
            raise RuntimeError(f"watch close failed: {self.stderr.read_text()[:4096]}")

    def stop(self):
        if self.process is not None and self.process.poll() is None:
            os.killpg(self.process.pid, signal.SIGKILL)
            self.process.wait(timeout=5)


def measure(hgs, root, count, timeout, idle_seconds):
    module = generator(Path(__file__).resolve().parents[2])
    metadata = module.generate(root, count, 0)
    env = module.environment(root)
    projects = "".join(f"project-{n:03}=/srv/example/project-{n:03}\n" for n in range(100))
    (root / "config/projects.local").write_text(projects)
    records = sorted((root / "state").glob("*.json"))
    assert len(records) == count
    result = {"records": count, "fixture": metadata}
    watch = None
    try:
        evict(records)
        for mode in ("canonical-files-evicted", "warm"):
            watch = Watch(hgs, env, root, timeout)
            started = sample(watch.process)
            first = watch.first_catalog()
            complete = sample(watch.process)
            assert first["rows"] == count and first["unique_keys"] == count
            assert len(first["cursors"]) == 1
            first["io"] = difference(started, complete)
            result[mode] = {"first_catalog": first}
            if mode == "canonical-files-evicted":
                watch.close()
                watch = None
                continue
            time.sleep(idle_seconds)
            steady = sample(watch.process)
            result[mode]["steady_pulses"] = {
                "seconds": idle_seconds,
                "io": difference(complete, steady),
            }
            path = records[count // 2]
            record = json.loads(path.read_text())
            record["updated"] += 1
            record["prompt"] = "Synthetic watch scale update"
            key = "run:" + record["run_id"]
            watch.replace(path, record)
            update = watch.updated(key, record["prompt"])
            after = sample(watch.process)
            assert update["upsert_rows"] == 1
            update["io"] = difference(steady, after)
            result[mode]["one_record_update"] = update
            watch.close()
            watch = None
        return result
    finally:
        if watch is not None:
            watch.stop()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--scratch-parent", type=Path, required=True)
    parser.add_argument("--hgs", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--source", required=True)
    parser.add_argument("--small", action="store_true")
    parser.add_argument("--timeout", type=float, default=300)
    parser.add_argument("--idle-seconds", type=float, default=2.0)
    args = parser.parse_args()
    if not sys.platform.startswith("linux"):
        parser.error("watch scale accounting requires Linux")
    args.scratch_parent.mkdir(parents=True, exist_ok=True)
    counts = (64, 128) if args.small else (20000, 50000)
    required = 100 << 20 if args.small else 18 << 30
    if shutil.disk_usage(args.scratch_parent).free < required:
        parser.error("insufficient space for the private fixture and cleanup margin")
    report = {
        "source": args.source,
        "hgs_sha256": hashlib.sha256(args.hgs.read_bytes()).hexdigest(),
        "accounting": "Linux /proc process and main-thread rchar/read_bytes/syscr; VmHWM; private per-file fsync/fadvise only",
        "results": [],
    }
    args.output.parent.mkdir(parents=True, exist_ok=True)
    for count in counts:
        with tempfile.TemporaryDirectory(prefix="zerus-watch-scale-", dir=args.scratch_parent) as temporary:
            result = measure(args.hgs.resolve(), Path(temporary), count, args.timeout, args.idle_seconds)
            report["results"].append(result)
            args.output.write_text(json.dumps(report, indent=2) + "\n")
            print(json.dumps(result), flush=True)


if __name__ == "__main__":
    main()
