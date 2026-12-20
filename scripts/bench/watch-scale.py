#!/usr/bin/env python3
"""Measure watch-v1 startup and polling with disposable synthetic bindings."""
import argparse
from contextlib import contextmanager
import fcntl
import hashlib
import importlib.util
import json
import math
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

WORKER_ACCOUNTING = b"ZERUS_LISTING_ACCOUNTING="


DARWIN_METRICS = None


def generator(repo):
    spec = importlib.util.spec_from_file_location("search_scale", repo / "scripts/bench/search-scale.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def compile_darwin_metrics(parent):
    global DARWIN_METRICS
    if sys.platform != "darwin":
        return
    repo = Path(__file__).resolve().parents[2]
    output = parent / "darwin-process-metrics"
    subprocess.run(
        ["cc", "-O2", "-Wall", "-Wextra", "-Werror", str(repo / "scripts/bench/darwin-process-metrics.c"), "-o", str(output)],
        check=True,
    )
    DARWIN_METRICS = output


def io_values(path):
    values = {}
    for line in path.read_text().splitlines():
        key, value = line.split(":", 1)
        if key in ("rchar", "read_bytes", "syscr"):
            values[key] = int(value)
    return values


def sample(process):
    if sys.platform == "darwin":
        result = subprocess.run(
            [str(DARWIN_METRICS), str(process.pid)],
            text=True,
            capture_output=True,
            check=True,
        )
        read, peak = map(int, result.stdout.split())
        return {
            "process": {"rchar": None, "read_bytes": read, "syscr": None},
            "main_thread": {"rchar": None, "read_bytes": None, "syscr": None},
            "peak_rss_bytes": peak,
        }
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
            key: None if before[scope][key] is None or after[scope][key] is None else after[scope][key] - before[scope][key]
            for key in ("rchar", "read_bytes", "syscr")
        }
    result["peak_rss_bytes"] = after["peak_rss_bytes"]
    return result


def last_counter(path, prefix, *, cut=None):
    with path.open("rb") as log:
        size = log.seek(0, os.SEEK_END)
        log.seek(max(0, size - (64 << 10)))
        lines = log.read(64 << 10).split(b"\n")[:-1]
    for line in reversed(lines):
        if line.startswith(prefix):
            report = json.loads(line[len(prefix):])
            if cut is None or report["cut"] == cut:
                return report
    return None


def counter_delta(before, after):
    result = {}
    for key, value in after.items():
        if isinstance(value, dict):
            result[key] = {
                cause: count - before[key].get(cause, 0)
                for cause, count in value.items()
                if count != before[key].get(cause, 0)
            }
        else:
            result[key] = value - before[key]
    return result


def worker_accounting(worker, path, cut, timeout):
    if not isinstance(cut, dict):
        raise RuntimeError("Watch did not report an applied listing cut")
    deadline = time.monotonic() + timeout
    while True:
        report = last_counter(path, WORKER_ACCOUNTING, cut=cut)
        if report is not None:
            return report
        if worker.poll() is not None or time.monotonic() >= deadline:
            raise RuntimeError("Worker did not account for the applied Watch cut")
        time.sleep(0.02)


def point_upsert_passed(counters, clones):
    return (counters.get("point_upserts") == 1 and counters["full_walks"] == 0
            and not counters["scheduled"] and not counters["coalesced"] and clones == 0)


def evict(paths):
    for path in paths:
        descriptor = os.open(path, os.O_RDONLY | os.O_NOFOLLOW)
        try:
            os.fsync(descriptor)
            # F_NOCACHE on our descriptor cannot bypass the cache in a later
            # process opening its own descriptor. Darwin has no eviction claim.
            if sys.platform != "darwin":
                os.posix_fadvise(descriptor, 0, 0, os.POSIX_FADV_DONTNEED)
        finally:
            os.close(descriptor)


def disable_worker(hgs, env, root):
    result = subprocess.run(
        [str(hgs), "listing-index", "disable", "--json"],
        env=env,
        capture_output=True,
        text=True,
        timeout=12,
    )
    if result.returncode != 0:
        raise RuntimeError(f"private worker disable failed: {result.stderr}")
    deadline = time.monotonic() + 8
    leases = [
        root / "state/listing-coverage-v1/certified-worker.lock",
        root / "state/listing-metadata/worker.lock",
    ]
    while time.monotonic() < deadline:
        for path in leases:
            try:
                with path.open("rb") as handle:
                    fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except FileNotFoundError:
                continue
            except BlockingIOError:
                break
        else:
            return
        time.sleep(0.02)
    raise TimeoutError("private metadata worker did not release its lease")


@contextmanager
def counted_worker(hgs, env, root, timeout, *, prepared=False):
    # Start the production worker in the foreground so its counters and I/O
    # belong to one known process. Its held lease excludes detached workers.
    metadata = root / "state/listing-metadata"
    if not prepared:
        metadata.mkdir(mode=0o700)
    marker = metadata / "enabled"
    marker.touch(mode=0o600, exist_ok=False)
    marker.write_text("1\n")
    path = root / "worker-stderr"
    with path.open("wb") as log:
        worker = subprocess.Popen(
            [str(hgs), "__state", "listing-metadata-worker"], env=env,
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=log,
        )
    try:
        deadline = time.monotonic() + timeout
        while last_counter(path, WORKER_ACCOUNTING) is None:
            if worker.poll() is not None or time.monotonic() >= deadline:
                raise RuntimeError("private metadata worker did not start its counter stream")
            time.sleep(0.02)
        yield worker, path
    finally:
        if worker.poll() is None:
            try:
                disable_worker(hgs, env, root)
                if worker.wait(timeout=8) != 0:
                    raise RuntimeError("private metadata worker failed on shutdown")
            finally:
                if worker.poll() is None:
                    worker.kill()
                    worker.wait(timeout=5)


class Watch:
    def __init__(self, hgs, env, root, timeout, *, private_log=False, max_frames=0, reader_mib=0):
        self.process = None
        self.root = root
        self.timeout = timeout
        self.frames = queue.Queue(maxsize=max_frames)
        self.output_bytes = 0
        self.reader_mib = reader_mib
        self.listing_failures = 0
        profile_log = None if private_log else os.environ.get("ZERUS_WATCH_PROFILE_LOG")
        self.stderr = Path(profile_log) if profile_log else root / "watch-stderr"
        self.started = time.monotonic()
        with self.stderr.open("ab" if profile_log else "wb") as log:
            self.process = subprocess.Popen(
                [str(hgs), "watch", "--json"],
                env=env,
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=log,
                text=True,
                start_new_session=True,
            )
        self.thread = threading.Thread(target=self.read, daemon=True)
        self.thread.start()

    def read(self):
        for line in self.process.stdout:
            size = len(line.encode())
            if self.reader_mib:
                time.sleep(size / (self.reader_mib << 20))
            self.output_bytes += size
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
            if frame.get("code") == "listing_failed" and not frame.get("fatal"):
                self.listing_failures += 1
                return frame
            raise RuntimeError(f"watch error: {frame}")
        return frame

    def first_catalog(self, preview=False, *, fingerprint=False, workspaces=None, decode_block=None):
        deadline = time.monotonic() + self.timeout
        digest = hashlib.sha256() if fingerprint else None
        pages = 0
        rows = 0
        keys = set()
        cursors = set()
        sample = {}
        preview_seconds = None
        prefix_seconds = None
        previous_page = None
        longest_gap = {}
        compact = False
        blocks = 0
        if preview:
            self.process.stdin.write(json.dumps({"op": "subscribe", "topic": "catalog.preview"}) + "\n")
            self.process.stdin.flush()
        while True:
            frame = self.next(deadline)
            if frame is None:
                continue
            if frame.get("t") == "hello" and decode_block and "catalog.lz4" in frame["topics"]:
                self.process.stdin.write('{"op":"subscribe","topic":"catalog.lz4"}\n')
                self.process.stdin.flush()
                compact = True
            if frame.get("t") == "catalog_lz4":
                if not compact:
                    raise RuntimeError("Unexpected compressed snapshot")
                frame = decode_block(frame)
                blocks += 1
            if frame.get("topic") == "catalog.preview":
                if not preview or sample or pages or not frame["last"] or frame["page"] or frame["cursor"]:
                    raise RuntimeError("Unexpected startup sample")
                preview_seconds = time.monotonic() - self.started
                sample = {i["key"]: i["row"]["name"] for i in frame["items"]}
                if not 0 < len(sample) <= 48 or len(sample) != len(frame["items"]):
                    raise RuntimeError("Invalid preview identities")
                continue
            if frame.get("topic") == "catalog" and frame.get("t") == "gap":
                raise RuntimeError("Unexpected catalog reset on static fixture")
            if frame.get("t") != "snapshot" or frame.get("topic") != "catalog":
                continue
            if frame.get("page") != pages:
                raise RuntimeError("Non-contiguous initial catalog pages")
            page_seconds = time.monotonic() - self.started
            if previous_page is not None and page_seconds - previous_page > longest_gap.get("seconds", 0):
                longest_gap = dict(after_rows=rows, start_seconds=previous_page, seconds=page_seconds - previous_page)
            previous_page = page_seconds
            if not pages:
                first_page_seconds = page_seconds
                first_page_rows = len(frame.get("items") or [])
            pages += 1
            cursors.add(frame["cursor"])
            items = frame.get("items") or []
            rows += len(items)
            if prefix_seconds is None and rows >= 2048:
                prefix_seconds = time.monotonic() - self.started
            keys.update(item["key"] for item in items)
            if workspaces is not None:
                workspaces.observe(items)
            if digest is not None and items:
                # Check the ordered static fixture across builds and restarts.
                # Frame boundaries and observation clocks can differ.
                fields = ("name", "state", "activity", "phase", "cwd", "cwd_canonical")
                git = ("git_root", "git_branch", "git_metadata_state")
                # The Git fixture checks its own folders through the last
                # enrichment delta. Other rows must match in the snapshot.
                batch = []
                for item in items:
                    row = item["row"]
                    observed = workspaces is not None and row.get("cwd") in workspaces.paths
                    checked = fields if observed else fields + git
                    batch.append([item["key"], *(row.get(k) for k in checked)])
                digest.update(json.dumps(batch, separators=(",", ":"), sort_keys=True)[1:-1].encode())
                digest.update(b",")
            if sample and any(i["key"] in sample and sample[i["key"]] != i["row"]["name"] for i in items):
                raise RuntimeError("Preview name mismatch on static fixture")
            if frame.get("last"):
                if not sample.keys() <= keys:
                    raise RuntimeError("Preview key missing from static fixture")
                return {
                    **({"preview_seconds": preview_seconds, "preview_rows": len(sample)} if preview else {}),
                    "seconds": time.monotonic() - self.started,
                    "first_page_seconds": first_page_seconds,
                    "first_page_rows": first_page_rows,
                    "first_2048_seconds": prefix_seconds,
                    "longest_gap": longest_gap,
                    "compact_pages": blocks,
                    "pages": pages,
                    "rows": rows,
                    "unique_keys": len(keys),
                    **({"row_digest": digest.hexdigest()} if digest is not None else {}),
                    "cursors": sorted(cursors),
                    "output_bytes": self.output_bytes,
                    "listing_failures": self.listing_failures,
                }

    def listing_counters(self, barrier, deadline=None, *, check_catalog=None):
        self.process.stdin.write(json.dumps({"op": "ping", "id": barrier}) + "\n")
        self.process.stdin.flush()
        deadline = deadline if deadline is not None else time.monotonic() + self.timeout
        while True:
            frame = self.next(deadline)
            if frame and frame.get("t") == "pong" and frame.get("id") == barrier:
                report = last_counter(self.stderr, b"ZERUS_WATCH_COUNTERS=")
                if report is None or report["indexed"] is not True:
                    raise RuntimeError("Watch did not report indexed counters")
                return report
            if frame and frame.get("topic") == "catalog":
                if check_catalog is not None:
                    check_catalog(frame)
                    continue
                raise RuntimeError(f"unexpected catalog frame at the counter barrier: {frame['t']}")

    def updated(self, key, prompt, *, single_row=False):
        deadline = time.monotonic() + max(60, self.timeout * 4)
        while True:
            frame = self.next(deadline)
            if frame is None:
                continue
            if single_row and frame.get("topic") == "catalog" and frame["t"] in ("error", "snapshot", "gap"):
                raise RuntimeError(f"single-row control saw an unexpected catalog frame: {frame['t']}")
            if frame.get("t") != "delta" or frame.get("topic") != "catalog":
                continue
            matches = [
                item for item in frame.get("upsert", [])
                if item.get("key") == key and item.get("row", {}).get("prompt") == prompt
            ]
            if single_row and (not matches or len(frame.get("upsert", [])) != 1 or frame.get("remove")):
                raise RuntimeError("single-row control saw an unexpected catalog delta")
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


def point_upsert_control(hgs, env, root, records, timeout):
    env = dict(env, ZERUS_WATCH_PROFILE="1")
    with counted_worker(hgs, env, root, timeout) as (worker, worker_log):
        watch = Watch(hgs, env, root, timeout, private_log=True)
        try:
            first = watch.first_catalog()
            if (first["rows"] != len(records) or first["unique_keys"] != len(records)
                    or len(first["cursors"]) != 1 or first["listing_failures"]):
                raise RuntimeError("single-row control did not receive the complete original catalog")
            path = records[len(records) // 2]
            record = json.loads(path.read_text())
            record["updated"] += 1
            record["prompt"] = "Synthetic Watch point-upsert control"
            before = watch.listing_counters("before-replace")
            worker_before = worker_accounting(worker, worker_log, before["cut"], timeout)
            watch_io = sample(watch.process)
            worker_io = sample(worker)
            watch.replace(path, record)
            result = watch.updated("run:" + record["run_id"], record["prompt"], single_row=True)
            if result["frame_cursor"] != first["cursors"][0] + 1:
                raise RuntimeError("single-row delta did not advance the catalog cursor once")
            after = watch.listing_counters("after-upsert")
            old_cut, new_cut = before["cut"], after["cut"]
            if (not new_cut or new_cut["database"] != old_cut["database"]
                    or new_cut["epoch"] != old_cut["epoch"]
                    or new_cut["high_water"] <= old_cut["high_water"]):
                raise RuntimeError("single-row delta did not advance the applied Watch cut")
            worker_after = worker_accounting(worker, worker_log, new_cut, timeout)
            cloned = worker_after["cloned_rows"] - worker_before["cloned_rows"]
            if cloned < 0:
                raise RuntimeError("Worker clone accounting moved backwards")
            result["watch_io"] = difference(watch_io, sample(watch.process))
            result["worker_io"] = difference(worker_io, sample(worker))
            result["combined_rchar"] = sum(result[scope]["process"]["rchar"] for scope in ("watch_io", "worker_io"))
            result["watch_counters"] = counter_delta(before["counts"], after["counts"])
            result["worker_accounting"] = {"before": worker_before, "after": worker_after}
            result["committed_cloned_rows"] = cloned
            result["passed"] = point_upsert_passed(result["watch_counters"], cloned)
            watch.close()
            return result
        finally:
            watch.stop()


QUALIFICATION_ATTEMPTS = 20
QUALIFICATION_DEADLINE = 180.0
OUTCOMES = ("point_upsert", "fallback", "failure", "timeout")


@contextmanager
def index_peaks(root):
    state = root / "state/listing-metadata"
    paths = [state / directory / name for directory in ("", "certified")
             for name in ("index.sqlite3", "index.sqlite3-wal")]
    peaks = {str(path.relative_to(state)): 0 for path in paths}
    stop = threading.Event()

    def observe():
        while True:
            for path in paths:
                try:
                    size = path.stat().st_size
                except FileNotFoundError:
                    continue
                key = str(path.relative_to(state))
                peaks[key] = max(peaks[key], size)
            if stop.wait(.02):
                return

    sampler = threading.Thread(target=observe, daemon=True)
    sampler.start()
    try:
        yield peaks
    finally:
        stop.set()
        sampler.join()


def qualify_attempt(watch, worker, worker_log, path, number, cursor):
    record = json.loads(path.read_text())
    record["updated"] += 1
    record["prompt"] = f"Synthetic saved replacement {number:02d}"
    before = watch.listing_counters(f"before-{number}")
    worker_before = worker_accounting(worker, worker_log, before["cut"], watch.timeout)
    watch_before, worker_io = sample(watch.process), sample(worker)
    watch.replace(path, record)
    deadline = watch.update_started + QUALIFICATION_DEADLINE
    attempt = {"number": number, "key": "run:" + record["run_id"]}
    frame = None
    try:
        while True:
            frame = watch.next(deadline)
            if not frame or frame.get("topic") != "catalog":
                continue
            if frame["t"] in ("error", "gap", "snapshot"):
                raise RuntimeError(f"catalog {frame['t']} before the matching delta")
            if frame["t"] == "delta" and any(
                item["key"] == attempt["key"] and item["row"].get("prompt") == record["prompt"]
                for item in frame["upsert"]
            ):
                break
    except (TimeoutError, RuntimeError) as error:
        attempt.update(outcome="timeout" if isinstance(error, TimeoutError) else "failure", error=str(error))
    elapsed = time.monotonic() - watch.update_started
    try:
        watch_after, worker_after_io = sample(watch.process), sample(worker)
        attempt["combined_rchar"] = (watch_after["process"]["rchar"] - watch_before["process"]["rchar"]
                                     + worker_after_io["process"]["rchar"] - worker_io["process"]["rchar"])
    except (OSError, ValueError, StopIteration, KeyError) as error:
        attempt.setdefault("outcome", "failure")
        attempt.update(combined_rchar=None, io_error=f"missing terminal I/O sample: {error}")
    if "outcome" not in attempt:
        try:
            after = watch.listing_counters(f"after-{number}", deadline)
            worker_after = worker_accounting(worker, worker_log, after["cut"], max(0, deadline - time.monotonic()))
            clones = worker_after["cloned_rows"] - worker_before["cloned_rows"]
            counters = counter_delta(before["counts"], after["counts"])
            old, new = before["cut"], after["cut"]
            exact = (new["database"] == old["database"] and new["epoch"] == old["epoch"]
                     and new["generation"] == old["generation"]
                     and new["high_water"] == old["high_water"] + 1 and frame["cursor"] == cursor + 1
                     and len(frame["upsert"]) == 1 and not frame["remove"])
            attempt.update(watch_counters=counters, committed_cloned_rows=clones,
                           outcome="point_upsert" if exact and point_upsert_passed(counters, clones) else "fallback")
        except (OSError, RuntimeError, TimeoutError) as error:
            attempt.update(outcome="failure", error=f"cut accounting failed: {error}")
    if "watch_counters" not in attempt:
        # Sample counters separately. The terminal I/O and latency samples
        # above exclude this diagnostic and keep their original boundary.
        try:
            after = watch.listing_counters(f"terminal-{number}", time.monotonic() + .2)
            attempt["watch_counters"] = counter_delta(before["counts"], after["counts"])
        except (OSError, RuntimeError, TimeoutError) as error:
            attempt["counter_error"] = str(error)
    attempt["seconds"] = elapsed if attempt["outcome"] in ("point_upsert", "fallback") else QUALIFICATION_DEADLINE
    return attempt, frame["cursor"] if attempt["outcome"] in ("point_upsert", "fallback") else None


def aggregate_attempts(attempts):
    def stats(values):
        if not values or any(value is None for value in values):
            return {"total": None, "p95": None, "max": None}
        return {"total": sum(values), "p95": sorted(values)[math.ceil(.95 * len(values)) - 1],
                "max": max(values)}

    outcomes = {name: sum(item["outcome"] == name for item in attempts) for name in OUTCOMES}
    counts = {"point_retries": 0, "publication_retries": 0, "scheduled": {}, "coalesced": {}}
    for attempt in attempts:
        for field, counts_for_field in attempt.get("watch_counters", {}).items():
            if field in ("scheduled", "coalesced"):
                for reason, count in counts_for_field.items():
                    counts[field][reason] = counts[field].get(reason, 0) + count
            elif field in ("point_retries", "publication_retries"):
                counts[field] += counts_for_field
    return {
        "outcomes": outcomes,
        "counters": counts,
        "counter_samples_missing": sum("counter_error" in item for item in attempts),
        "latency_seconds": stats([item["seconds"] for item in attempts]),
        "combined_rchar": stats([item["combined_rchar"] for item in attempts]),
    }


def qualify_point_upserts(hgs, env, root, records, timeout):
    attempts = []
    warmups = []
    with index_peaks(root) as peaks, counted_worker(hgs, dict(env, ZERUS_WATCH_PROFILE="1"), root, timeout) as (worker, log):
        watch = None
        try:
            for i in range(QUALIFICATION_ATTEMPTS):
                # Four submissions per warmed stream keep the periodic safety
                # census independent of warmup. Any work during a submission
                # is still included in that submission's outcome and reads.
                if i % 4 == 0 or watch is None:
                    if watch is not None:
                        watch.close()
                    watch = Watch(hgs, dict(env, ZERUS_WATCH_PROFILE="1"), root, timeout, private_log=True)
                    first = watch.first_catalog()
                    warmups.append(first)
                    if (first["rows"] != len(records) or first["unique_keys"] != len(records)
                            or len(first["cursors"]) != 1 or first["listing_failures"]):
                        raise RuntimeError("Qualification did not receive a complete starting catalog")
                    cursor = first["cursors"][0]
                path = records[len(records) * (i + 1) // (QUALIFICATION_ATTEMPTS + 1)]
                attempt, cursor = qualify_attempt(watch, worker, log, path, i + 1, cursor)
                attempts.append(attempt)
                print(json.dumps({"records": len(records), "attempt": attempt}), flush=True)
                if cursor is None:
                    watch.stop()
                    watch = None
            if watch is not None:
                watch.close()
        finally:
            if watch is not None:
                watch.stop()
    return {"attempts": attempts, "warmups": warmups, "peak_index_bytes_sampled_20ms": peaks,
            **aggregate_attempts(attempts)}


def measure(hgs, root, count, timeout, idle_seconds, check_point_upsert, qualify):
    module = generator(Path(__file__).resolve().parents[2])
    metadata = module.generate(root, count, 0)
    env = module.environment(root)
    projects = "".join(f"project-{n:03}=/srv/example/project-{n:03}\n" for n in range(100))
    (root / "config/projects.local").write_text(projects)
    records = sorted((root / "state").glob("*.json"))
    assert len(records) == count
    result = {"records": count, "fixture": metadata}
    if qualify:
        result["qualification"] = qualify_point_upserts(hgs, env, root, records, timeout)
        return result
    if check_point_upsert:
        result["point_upsert_control"] = point_upsert_control(hgs, env, root, records, timeout)
        return result
    watch = None
    try:
        evict(records)
        cold = "canonical-files-first-pass" if sys.platform == "darwin" else "canonical-files-evicted"
        for mode in (cold, "warm"):
            watch = Watch(hgs, env, root, timeout)
            started = sample(watch.process)
            first = watch.first_catalog()
            complete = sample(watch.process)
            assert first["rows"] == count and first["unique_keys"] == count
            assert len(first["cursors"]) == 1
            first["io"] = difference(started, complete)
            result[mode] = {"first_catalog": first}
            if mode == cold:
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
        disable_worker(hgs, env, root)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--scratch-parent", type=Path, required=True)
    parser.add_argument("--hgs", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--source", required=True)
    parser.add_argument("--small", action="store_true")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--check-point-upsert", action="store_true",
                        help="require a saved-row upsert without a full walk or generation clone")
    mode.add_argument("--qualify-point-upserts", action="store_true",
                      help="qualify 20 saved replacements at each scale, with a 180-second submission deadline")
    parser.add_argument("--timeout", type=float, default=300)
    parser.add_argument("--idle-seconds", type=float, default=2.0)
    args = parser.parse_args()
    if not sys.platform.startswith("linux") and sys.platform != "darwin":
        parser.error("watch scale accounting requires Linux or Darwin")
    if sys.platform == "darwin" and (args.check_point_upsert or args.qualify_point_upserts):
        parser.error("point-upsert checks require the qualified Linux worker and logical read counters")
    args.scratch_parent.mkdir(parents=True, exist_ok=True)
    counts = (64, 128) if args.small else (20000, 50000)
    required = 100 << 20 if args.small else 18 << 30
    if shutil.disk_usage(args.scratch_parent).free < required:
        parser.error("insufficient space for the private fixture and cleanup margin")
    accounting = "Linux /proc process and main-thread rchar/read_bytes/syscr; VmHWM; private per-file fsync/fadvise only"
    if sys.platform == "darwin":
        accounting = "Darwin proc_pid_rusage ri_diskio_bytesread and interval_max_phys_footprint; first pass without eviction; logical reads/read calls unavailable; no thread split"
    report = {
        "source": args.source,
        "hgs_sha256": hashlib.sha256(args.hgs.read_bytes()).hexdigest(),
        "accounting": accounting,
        "results": [],
    }
    args.output.parent.mkdir(parents=True, exist_ok=True)
    for count in counts:
        with tempfile.TemporaryDirectory(prefix="zerus-watch-scale-", dir=args.scratch_parent) as temporary:
            compile_darwin_metrics(Path(temporary))
            result = measure(args.hgs.resolve(), Path(temporary), count, args.timeout, args.idle_seconds,
                             args.check_point_upsert, args.qualify_point_upserts)
            report["results"].append(result)
            args.output.write_text(json.dumps(report, indent=2) + "\n")
            print(json.dumps(result), flush=True)
    if args.check_point_upsert and any(not item["point_upsert_control"]["passed"] for item in report["results"]):
        print("Saved-row control observed a scheduled or executed full catalog walk, or a generation clone", file=sys.stderr)
        return 1
    if args.qualify_point_upserts:
        result = report["results"][-1]["qualification"]
        counts = result["outcomes"]
        latency, reads = result["latency_seconds"]["p95"], result["combined_rchar"]["p95"]
        if (counts["point_upsert"] < 19 or counts["failure"] or counts["timeout"]
                or latency is None or latency >= 1.0 or reads is None or reads >= 100_000_000):
            print("Saved-replacement qualification missed its rate, latency or read target", file=sys.stderr)
            return 1


if __name__ == "__main__":
    sys.exit(main())
