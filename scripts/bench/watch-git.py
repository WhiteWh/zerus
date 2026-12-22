#!/usr/bin/env python3
"""Time private Watch catalogs at startup or with a fixed visible Git workload."""
import argparse
import base64
from contextlib import contextmanager
import ctypes
import ctypes.util
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shlex
import shutil
import sqlite3
import statistics
import subprocess
import sys
import tempfile
import time


ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("watch_scale", Path(__file__).with_name("watch-scale.py"))
scale = importlib.util.module_from_spec(spec)
spec.loader.exec_module(scale)


@contextmanager
def auto_worker(hgs, env, root):
    """Let Watch start the production worker and wait for its lease on exit."""
    try:
        yield
    finally:
        scale.disable_worker(hgs, env, root)


class Workspaces:
    """Check the fixture rows through their last workspace update."""

    def __init__(self, paths, expected, probe_activity=False):
        self.paths = set(paths)
        self.seen = set()
        self.expected = expected
        self.rows = 0
        self.pending = {}
        self.samples = [] if probe_activity else None

    def observe(self, items, *, delta=False):
        for item in items:
            row = item["row"]
            path = row.get("cwd")
            if not delta and path not in self.paths:
                continue
            identity = tuple(row.get(k) for k in
                             ("name", "state", "activity", "phase", "cwd", "cwd_canonical"))
            if delta:
                if self.pending.pop(item["key"], None) != identity:
                    raise RuntimeError("Unexpected workspace update or changed session")
            else:
                if self.samples is not None and len(self.samples) < 40 and self.rows % 4 == 0:
                    session = {k: row.get(k) for k in ("name", "run_id", "conversation_id")}
                    self.samples.append((item["key"], session))
                self.rows += 1
            self.seen.add(path)
            if not delta and row.get("git_metadata_state") == "unavailable":
                self.pending[item["key"]] = identity
            elif (row.get("git_metadata_state"), row.get("git_root"), row.get("git_branch")) != (
                    "ok", path, "main"):
                raise RuntimeError("Incorrect checkout metadata")

    def settle(self, watch, catalog):
        if self.seen != self.paths or self.rows != self.expected:
            raise RuntimeError("Missing fixture checkout")
        count = len(self.pending)
        deadline = time.monotonic() + 30
        cursor, = catalog["cursors"]
        while self.pending:
            frame = watch.next(deadline)
            if not frame or frame.get("topic") != "catalog":
                continue
            if frame["t"] != "delta" or frame.get("remove") or frame["cursor"] != cursor + 1:
                raise RuntimeError("Unexpected catalog change during enrichment")
            cursor = frame["cursor"]
            self.observe(frame["upsert"], delta=True)
        return dict(deferred_rows=count, git_ready_seconds=time.monotonic() - watch.started)

    def activity(self, watch):
        """Time the first matching state on successive real subscriptions."""
        def send(op, session):
            watch.process.stdin.write(json.dumps(dict(op=op, topic="activity", session=session)) + "\n")
            watch.process.stdin.flush()

        timings = []
        for key, session in self.samples:
            start = time.monotonic()
            send("subscribe", session)
            while True:
                frame = watch.next(start + 8)
                if frame and frame.get("topic") == "activity" and frame["t"] == "state":
                    if frame["key"] != key or frame["value"]["name"] != session["name"]:
                        raise RuntimeError("Activity selection changed identity")
                    break
            timings.append((time.monotonic() - start) * 1000)
            send("unsubscribe", session)
        return dict(activity_samples=len(timings), activity_median_ms=statistics.median(timings),
                    activity_p95_ms=sorted(timings)[(95 * len(timings) - 1) // 100])


def catalog_decoder():
    """Use an independent LZ4 implementation for the optional transport check."""
    path = ctypes.util.find_library("lz4")
    if not path and sys.platform == "darwin" and Path("/opt/homebrew/opt/lz4/lib/liblz4.dylib").is_file():
        path = "/opt/homebrew/opt/lz4/lib/liblz4.dylib"
    if not path:
        raise RuntimeError("--compact requires liblz4")
    decompress = ctypes.CDLL(path).LZ4_decompress_safe
    decompress.argtypes = [ctypes.c_char_p, ctypes.c_void_p, ctypes.c_int, ctypes.c_int]
    decompress.restype = ctypes.c_int

    def decode(frame):
        size = frame["bytes"]
        if not 8192 <= size <= 512 * 1024 or len(frame["data"]) >= size:
            raise RuntimeError("Invalid catalog block length")
        data = base64.b64decode(frame["data"], validate=True)
        out = ctypes.create_string_buffer(size)
        if decompress(data, out, len(data), size) != size:
            raise RuntimeError("Invalid catalog block")
        body = json.loads(out.raw)
        if body.get("t") != "snapshot" or body.get("topic") != "catalog":
            raise RuntimeError("Invalid catalog page")
        return dict(body, v=frame["v"], seq=frame["seq"])

    return decode


def linux_cpu(stat):
    # /proc/PID/stat aggregates all threads. The name can contain spaces.
    fields = stat.read_text().rsplit(")", 1)[1].split()
    return (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")


def startup(hgs, env, root, size, run, preview, label, paths, expected,
            decode_block=None, probe_activity=False, reader_mib=0):
    """Time one new Watch process against a disposable catalog."""
    watch = scale.Watch(hgs, env, root, 240, private_log=True, reader_mib=reader_mib)
    try:
        workspaces = Workspaces(paths, expected, probe_activity)
        catalog = watch.first_catalog(preview, fingerprint=True, workspaces=workspaces, decode_block=decode_block)
        if (catalog["unique_keys"] != size or catalog["rows"] != size
                or len(catalog["cursors"]) != 1 or catalog["listing_failures"]):
            raise RuntimeError("Incomplete or inconsistent first catalog")
        resolved = workspaces.settle(watch, catalog)
        peak = scale.sample(watch.process)["peak_rss_bytes"]
        if sys.platform.startswith("linux"):
            resolved["watch_cpu_seconds"] = linux_cpu(Path(f"/proc/{watch.process.pid}/stat"))
        if probe_activity:
            resolved.update(workspaces.activity(watch))
        watch.close()
        starts = []
        stage = None
        with watch.stderr.open() as log:
            for line in log:
                if not line.startswith("ZERUS_WATCH_WALK="):
                    continue
                event = json.loads(line.partition("=")[2])
                if event["stage"] == "start":
                    starts.append(event)
                elif event["stage"] == "finish" and event["outcome"] == "validated":
                    break
            else:
                raise RuntimeError("Missing validation of the first catalog")
            for line in log:
                if line.startswith("ZERUS_WATCH_STAGE="):
                    stage = json.loads(line.partition("=")[2])
                    break
        if not starts or starts[-1]["outcome"] != "admitted":
            raise RuntimeError("Missing admission of the first catalog")
        admitted = starts[-1]
        print(json.dumps(dict(
            **label, **resolved,
            **({"reader_mib": reader_mib} if reader_mib else {}),
            **({k: catalog[k] for k in ("preview_seconds", "preview_rows")} if preview else {}),
            run=run, rows=size, mode="warm" if run else "cold",
            attempts=len(starts), opens=sum(1 + s["start_wait_count"] for s in starts),
            admission_ms=admitted["finish_ms"], certificate_age_ms=admitted["certificate"]["age_ms"],
            assembly_ms=event["start_ms"] - admitted["finish_ms"],
            verification_ms=event["finish_ms"] - event["start_ms"],
            first_page_seconds=catalog["first_page_seconds"], first_page_rows=catalog["first_page_rows"],
            first_2048_seconds=catalog["first_2048_seconds"], catalog_seconds=catalog["seconds"],
            longest_gap=catalog["longest_gap"],
            **({"staging": stage} if stage is not None else {}),
            pages=catalog["pages"], compact_pages=catalog["compact_pages"],
            output_bytes=catalog["output_bytes"], watch_peak_bytes=peak,
        )), flush=True)
        return catalog["row_digest"]
    finally:
        watch.stop()


def trials(root, hgs, reference):
    order = [reference, hgs, hgs, reference] if reference else [hgs]
    for i, binary in enumerate(order):
        # Rotate only after the previous worker released its leases. Even
        # the 15-second workspace cache must be cold for the next pair.
        if i:
            for name in ("listing-metadata", "listing-coverage-v1", "metadata-cache"):
                path = root / "state" / name
                if path.exists():
                    path.rename(root / f"{name}-{i}")
        yield binary, dict(trial=i, reference=binary == reference) if reference else {}


def publisher(hgs, env, root, size, jobs, label):
    """Measure one isolated Linux census, including the CPU of retired helpers."""
    started = time.monotonic()
    with scale.counted_worker(hgs, env, root, 240) as (worker, log):
        while not (scale.last_counter(log, scale.WORKER_ACCOUNTING) or {}).get("cut"):
            if worker.poll() is not None or time.monotonic() - started > 240:
                raise RuntimeError("No complete publication")
            time.sleep(0.005)
        elapsed = time.monotonic() - started
        proc = Path(f"/proc/{worker.pid}")
        cpu = linux_cpu(proc / "stat")
        main_cpu = linux_cpu(proc / "task" / str(worker.pid) / "stat")
        counters = scale.sample(worker)
        io = dict(line.split(": ") for line in Path(f"/proc/{worker.pid}/io").read_text().splitlines())
        path = root / "state/listing-metadata/certified/index.sqlite3"
        db = sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)
        digest = hashlib.sha256()
        try:
            db.execute("BEGIN")
            page_size, = db.execute("PRAGMA page_size").fetchone()
            pages, = db.execute("PRAGMA page_count").fetchone()
            count = 0
            for row in db.execute("SELECT source, seed, stamp FROM snapshots WHERE generation="
                                  "(SELECT generation FROM meta WHERE id=1 AND ready=1) ORDER BY source"):
                digest.update(json.dumps(row, separators=(",", ":")).encode())
                count += 1
            if count != size:
                raise RuntimeError("Incomplete publication")
            for row in db.execute("SELECT revision, source, seed, stamp, tombstone, bytes "
                                  "FROM source_changes ORDER BY revision, source"):
                digest.update(json.dumps(row, separators=(",", ":")).encode())
            digest.update(json.dumps(db.execute("SELECT floor, items, bytes FROM source_change_state "
                                                "WHERE id=1").fetchone()).encode())
        finally:
            db.close()
        print(json.dumps(dict(**label, rows=count, jobs_per_record=jobs, seconds=elapsed,
                              index_bytes=pages * page_size, logical_write_bytes=int(io["wchar"]),
                              cpu_seconds=cpu, main_cpu_seconds=main_cpu, **counters)), flush=True)
        return digest.digest()


def measure(hgs, root, size, visible, startup_runs, foreground, preview, publisher_only,
            with_jobs, reference, shared, compact=False, probe_activity=False, reader_mib=0):
    generator = scale.generator(ROOT)
    folders = [root / f"checkout-{i}" for i in range(visible)] if shared else []
    fixture = generator.generate(root, size, 0, with_jobs=with_jobs, folders=folders)
    env = {k: v for k, v in generator.environment(root).items() if not k.startswith("GIT_")}
    env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_CEILING_DIRECTORIES=str(root),
               ZERUS_WATCH_PROFILE="1")
    for name in ("CONFIG", "STATE", "CACHE", "DATA"):
        env[f"XDG_{name}_HOME"] = str(root / name.lower())
    if publisher_only:
        expected = None
        for binary, label in trials(root, hgs, reference):
            digest = publisher(binary, env, root, size, fixture["jobs_per_record"], label)
            if expected is not None and digest != expected:
                raise RuntimeError("Published rows or retained revision history changed")
            expected = digest
        return
    git = shutil.which("git")
    paths = []
    for i, record in enumerate(sorted((root / "state").glob("*.json"))[:visible]):
        folder = root / f"checkout-{i}"
        subprocess.run([git, "init", "-q", "-b", "main", folder], env=env, check=True)
        if not shared:
            row = json.loads(record.read_bytes())
            row.update(cwd=str(folder), launch_dir=str(folder))
            record.write_text(json.dumps(row))
        paths.append(str(folder))
    # Count actual inventories separately from catalog metadata and test writes.
    calls = root / "inventories"
    wrapper = root / ".local/bin/git"
    wrapper.parent.mkdir(parents=True)
    wrapper.write_text('#!/bin/sh\ncase " $* " in *" status "*) echo status >> '
                       + shlex.quote(str(calls)) + ';; esac\nexec ' + shlex.quote(git) + ' "$@"\n')
    wrapper.chmod(0o700)
    env["PATH"] = str(wrapper.parent) + os.pathsep + env["PATH"]

    if startup_runs:
        decode_block = catalog_decoder() if compact else None
        expected = None
        for binary, label in trials(root, hgs, reference):
            worker = (scale.counted_worker(binary, env, root, 240) if foreground
                      else auto_worker(binary, env, root))
            with worker:
                for run in range(startup_runs):
                    digest = startup(binary, env, root, size, run, preview, label, paths,
                                     size if shared else visible, decode_block, probe_activity, reader_mib)
                    if expected is not None and digest != expected:
                        raise RuntimeError("Catalog identity, order or status changed on a static fixture")
                    expected = digest
        return
    with scale.counted_worker(hgs, env, root, 240):
        watch = scale.Watch(hgs, env, root, 240, private_log=True)
        try:
            workspaces = Workspaces(paths, len(paths))
            baseline = watch.first_catalog(workspaces=workspaces)
            if baseline["unique_keys"] != size or baseline["rows"] != size or baseline["listing_failures"]:
                raise RuntimeError(f"Incomplete catalog: {baseline}")
            workspaces.settle(watch, baseline)
            before = watch.listing_counters("start")["counts"]
            deadline = time.monotonic() + 60

            def wait_for(expected, count):
                pending = set(expected)
                while pending:
                    frame = watch.next(deadline)
                    if not frame or frame.get("topic") != "git":
                        continue
                    value = frame["value"]
                    if frame["key"] not in pending or value["state"] != "ok" or value["changed_files"] != count:
                        raise RuntimeError(f"Unexpected Git observation: {frame}")
                    pending.remove(frame["key"])

            start = time.monotonic()
            for path in paths:
                watch.process.stdin.write(json.dumps(dict(op="subscribe", topic="git", path=path)) + "\n")
            watch.process.stdin.flush()
            wait_for(paths, 0)
            first = time.monotonic() - start
            initial = len(calls.read_bytes().splitlines())
            # One Git index change is visible without an agent journal event.
            target = Path(paths[0])
            (target / "new").write_text("one file\n")
            subprocess.run([git, "-C", target, "add", "new"], env=env, check=True)
            start = time.monotonic()
            wait_for(paths[:1], 1)
            elapsed = time.monotonic() - start
            after = watch.listing_counters("end")["counts"]
            print(json.dumps(dict(rows=size, visible=visible, catalog_seconds=baseline["seconds"],
                                  first_page_seconds=baseline["first_page_seconds"],
                                  initial_seconds=first, initial_status_calls=initial, one_edit_seconds=elapsed,
                                  extra_status_calls=len(calls.read_bytes().splitlines()) - initial,
                                  extra_walks=after["full_walks"] - before["full_walks"],
                                  extra_packed_rows=after["packed_rows"] - before["packed_rows"])), flush=True)
            watch.close()
        finally:
            watch.stop()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--hgs", type=Path, required=True)
    parser.add_argument("--scratch-parent", type=Path, required=True)
    parser.add_argument("--rows", type=int, nargs="+", default=[100, 10_000])
    parser.add_argument("--visible", type=int, default=48)
    parser.add_argument("--startup-runs", type=int, default=0,
                        help="Only measure the first catalog, with one cold run and N-1 warm restarts")
    parser.add_argument("--preview", action="store_true", help="Request a display-only startup sample")
    parser.add_argument("--compact", action="store_true", help="Negotiate catalog blocks if advertised")
    parser.add_argument("--probe-activity", action="store_true", help="Time up to 40 selections after Git settles")
    parser.add_argument("--reader-mib", type=int, default=0,
                        help="Add a delay per stdout line at this many MiB/s (0 disables pacing)")
    parser.add_argument("--foreground-worker", action="store_true",
                        help="Start the publisher before Watch for startup measurements")
    parser.add_argument("--publisher-only", action="store_true",
                        help="Measure the first certified publication without Watch (Linux)")
    parser.add_argument("--without-jobs", action="store_true",
                        help="Use compact records with an empty shell job map")
    parser.add_argument("--shared-checkouts", action="store_true",
                        help="Distribute all sessions across the visible checkouts")
    parser.add_argument("--compare-hgs", type=Path,
                        help="Run startup on the same records in reference, candidate, candidate, reference order")
    args = parser.parse_args()
    if args.reader_mib < 0:
        parser.error("--reader-mib must be nonnegative")
    if (args.shared_checkouts or args.compact or args.probe_activity or args.reader_mib) and not args.startup_runs:
        parser.error("--shared-checkouts, --compact, --probe-activity and --reader-mib require --startup-runs")
    if args.compare_hgs and not (args.startup_runs or args.publisher_only):
        parser.error("--compare-hgs requires --startup-runs or --publisher-only")
    if args.publisher_only and (args.startup_runs or args.preview or args.foreground_worker):
        parser.error("Use --publisher-only separately from Watch startup options")
    if not 0 <= args.startup_runs <= 20:
        parser.error("Use at most 20 startup runs")
    if not sys.platform.startswith("linux") and not (sys.platform == "darwin" and args.startup_runs):
        parser.error("Linux required for Git workloads, Linux or macOS for startup")
    if not 1 <= args.visible <= 48:
        parser.error("1 to 48 visible checkouts required")
    os.umask(0o077)
    # Allow a compact startup fixture to cross the 131,072-row staging limit.
    max_rows = 150_000 if args.startup_runs and args.without_jobs else 100_000
    for size in args.rows:
        if not args.visible <= size <= max_rows:
            parser.error(f"Catalog size must be between {args.visible} and {max_rows} rows")
        if shutil.disk_usage(args.scratch_parent).free < size * 350_000 + (256 << 20):
            parser.error("Insufficient scratch space")
        with tempfile.TemporaryDirectory(dir=args.scratch_parent) as tmp:
            scale.compile_darwin_metrics(Path(tmp))
            measure(args.hgs.resolve(strict=True), Path(tmp).resolve(), size, args.visible,
                    args.startup_runs, args.foreground_worker, args.preview, args.publisher_only,
                    not args.without_jobs, args.compare_hgs.resolve(strict=True) if args.compare_hgs else None,
                    args.shared_checkouts, args.compact, args.probe_activity, args.reader_mib)


if __name__ == "__main__":
    main()
