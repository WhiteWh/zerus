#!/usr/bin/env python3
"""Measure saved bursts, idle latency and repeated private desktop replacements."""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time


ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("watch_scale", Path(__file__).with_name("watch-scale.py"))
scale = importlib.util.module_from_spec(spec)
spec.loader.exec_module(scale)


def report(phase, **data):
    print(json.dumps(dict(phase=phase, **data)), flush=True)


def preview(hgs, env, watch):
    # Same debounce and deadline as the window, without IPC or rendering.
    time.sleep(max(0, watch.started + 0.250 - time.monotonic()))
    start = time.monotonic()
    call = subprocess.run([hgs, "__state", "session-list-preview"], env=env,
                          stdin=subprocess.DEVNULL, capture_output=True, timeout=1, check=True)
    names = json.loads(call.stdout)["preview"]
    if not 0 < len(names) <= 8 or not all(name.startswith("codex/project-") for name in names):
        raise RuntimeError("Unexpected local loading labels")
    report("preview", names=len(names), seconds=time.monotonic() - watch.started,
           read_seconds=time.monotonic() - start)


def initial(watch, spool, size):
    deadline = time.monotonic() + watch.timeout
    keys, pages, cursor = set(), 0, None
    while True:
        frame = watch.next(deadline)
        if not frame:
            continue
        if frame.get("t") == "error":
            report("baseline_error", code=frame.get("code"), message=str(frame.get("message", ""))[:240])
        # Preserve sequence numbers and every frame up to the final page.
        spool.write(json.dumps(frame, separators=(",", ":")) + "\n")
        if frame.get("topic") != "catalog" or frame["t"] != "snapshot":
            continue
        if frame["page"] != pages or (cursor is not None and frame["cursor"] != cursor):
            raise RuntimeError("Discontinuous baseline")
        cursor = frame["cursor"]
        if not pages:
            report("first_page", seconds=time.monotonic() - watch.started, rows=len(frame["items"]))
        pages += 1
        for item in frame["items"]:
            if item["key"] in keys:
                raise RuntimeError("Duplicate baseline key")
            keys.add(item["key"])
        if frame["last"]:
            break
    if len(keys) != size or watch.listing_failures:
        raise RuntimeError(f"Expected {size} rows, received {len(keys)} unique keys "
                           f"with {watch.listing_failures} listing failures")
    report("baseline", rows=size, seconds=time.monotonic() - watch.started,
           pages=pages, bytes=spool.tell(), peak_rss_bytes=scale.sample(watch.process)["peak_rss_bytes"])


def replace(watch, worker, log, paths, force=False):
    deadline = time.monotonic() + watch.timeout
    before = watch.listing_counters("before")
    old = scale.worker_accounting(worker, log, before["cut"], watch.timeout)
    samples = [scale.sample(p) for p in (watch.process, worker)]
    pending = {}
    if force:
        # A global input requires a full walk even for one changed binding.
        (watch.root / "state/favorites.json").write_text("{}")
    for i, path in enumerate(paths):
        record = json.loads(path.read_text())
        record["updated"] += 1
        record["prompt"] = f"Synthetic replacement {i}"
        pending["run:" + record["run_id"]] = record["prompt"]
        watch.replace(path, record)
        if i == 0:
            started = watch.update_started
    while pending:
        frame = watch.next(deadline)
        if not frame or frame.get("topic") != "catalog":
            continue
        if frame["t"] != "delta":
            raise RuntimeError(f"Unexpected catalog frame {frame['t']}")
        for item in frame["upsert"]:
            key = item["key"]
            if key in pending and item["row"].get("prompt") == pending[key]:
                del pending[key]
    elapsed = time.monotonic() - started
    io = [scale.difference(a, scale.sample(p)) for a, p in zip(samples, (watch.process, worker))]
    after = watch.listing_counters("after")
    new = scale.worker_accounting(worker, log, after["cut"], watch.timeout)
    counts = scale.counter_delta(before["counts"], after["counts"])
    if force and not counts["full_walks"]:
        raise RuntimeError("Expected the global change to force a walk")
    report("rebuild" if force else "replace", rows=len(paths), seconds=elapsed, counts=counts,
           clones=new["cloned_rows"] - old["cloned_rows"],
           watch_io=io[0], worker_io=io[1])


def sustained(watch, worker, log, path, count):
    before = watch.listing_counters("start-repeated")
    old = scale.worker_accounting(worker, log, before["cut"], watch.timeout)
    record = json.loads(path.read_text())
    delays = []
    for i in range(count):
        record["updated"] += 1
        record["prompt"] = f"Repeated replacement {i}"
        watch.replace(path, record)
        change = watch.updated("run:" + record["run_id"], record["prompt"], single_row=True)
        delays.append(change["seconds"])
    after = watch.listing_counters("end-repeated")
    new = scale.worker_accounting(worker, log, after["cut"], watch.timeout)
    counts = scale.counter_delta(before["counts"], after["counts"])
    clones = new["cloned_rows"] - old["cloned_rows"]
    report("repeated", updates=count, seconds=sum(delays), max_seconds=max(delays),
           p95_seconds=sorted(delays)[(95 * count - 1) // 100], counts=counts, clones=clones)
    if clones or counts["full_walks"] or counts["point_upserts"] != count or watch.listing_failures:
        raise RuntimeError("Repeated saved updates required reconciliation")


def idle(watch):
    before = watch.listing_counters("idle")
    start = time.monotonic()
    samples = []
    while time.monotonic() - start < min(watch.timeout, 11):
        time.sleep(.1)
        sent = time.monotonic()
        after = watch.listing_counters("ping")
        samples.append(time.monotonic() - sent)
        if after["counts"]["full_walks"] > before["counts"]["full_walks"]:
            break
    report("idle", seconds=time.monotonic() - start, probes=len(samples),
           max_ping_seconds=max(samples), counts=scale.counter_delta(before["counts"], after["counts"]))


def replay(hgs, spool, generations):
    # Reuse the private passive service fixture, including its manager/SSH stubs.
    # Keep the Unix socket short even inside a managed scratch run.
    os.environ["HGS_TEST_BIN"] = str(hgs)
    sys.path.insert(0, str(ROOT / "tests"))
    from test_desktop_feed import Feed
    fixture = Feed()
    original = tempfile.tempdir
    try:
        tempfile.tempdir = "/tmp"
        fixture.setUp()
        fixture.serve()
        process, hello, replies = fixture.feed()
        if not hello["value"]["accepted"]:
            raise RuntimeError("Private desktop refused the feed")
        for generation in range(1, generations + 1):
            spool.seek(0)
            rows = charged = 0
            for line in spool:
                frame = json.loads(line)
                # Mirror desktop-catalog::charge for this ASCII fixture only.
                items = frame.get("items", []) if frame.get("topic") == "catalog" else []
                batch_bytes = sum(
                    len(item["key"].encode()) + 64
                    + len(json.dumps(item["row"], ensure_ascii=False, separators=(",", ":")).encode())
                    for item in items
                )
                packet = dict(t="watch", computer="peer", generation=generation, frame=frame)
                process.stdin.write(json.dumps(packet, separators=(",", ":")) + "\n")
                process.stdin.flush()
                receipt = replies.get(timeout=10)
                if receipt["t"] != "feed_receipt":
                    raise RuntimeError("Missing desktop receipt")
                if not receipt["value"]["accepted"]:
                    report("desktop", generation=generation, accepted=False, rows_before_refusal=rows,
                           charged_before=charged, charged_if_accepted=charged + batch_bytes,
                           page=frame.get("page"), receipt=receipt["value"])
                    return
                rows += len(items)
                charged += batch_bytes
            status = fixture.cli("desktop", "status", "--json")
            report("desktop", generation=generation, accepted=True, rows=rows, estimated_charge=charged, projection=status["catalog_projection"],
                   complete=status["passive_feed"]["sources"][0]["complete"])
    finally:
        tempfile.tempdir = original
        if not fixture.doCleanups():
            raise RuntimeError("Private desktop cleanup failed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--hgs", type=Path, required=True)
    parser.add_argument("--scratch-parent", type=Path, required=True)
    parser.add_argument("--rows", type=int, required=True)
    parser.add_argument("--generations", type=int, choices=range(1, 5), default=3)
    parser.add_argument("--repeat", type=int, default=0,
                        help="Verify up to 100 successive independent updates to the first saved binding")
    parser.add_argument("--preview", action="store_true", help="Time the local startup labels")
    parser.add_argument("--force-rebuild", action="store_true",
                        help="Also invalidate a global input with the first single replacement")
    args = parser.parse_args()
    if not 0 <= args.repeat <= 100:
        parser.error("--repeat must be between 0 and 100")
    if not sys.platform.startswith("linux") or not 3 <= args.rows <= 100_000:
        parser.error("Linux and 3 to 100,000 rows required")
    hgs = args.hgs.resolve(strict=True)
    with hgs.open("rb") as binary:
        report("input", rows=args.rows, hgs_sha256=hashlib.file_digest(binary, "sha256").hexdigest())
    if shutil.disk_usage(args.scratch_parent).free < args.rows * 350_000 + (256 << 20):
        parser.error("Insufficient scratch space")
    generator = scale.generator(ROOT)
    with tempfile.TemporaryDirectory(dir=args.scratch_parent) as tmp:
        root = Path(tmp).resolve()
        previous = os.umask(0o077)
        try:
            generator.generate(root, args.rows, 0)
        finally:
            os.umask(previous)
        env = dict(generator.environment(root), ZERUS_WATCH_PROFILE="1")
        for name in ("CONFIG", "STATE", "CACHE", "DATA"):
            env[f"XDG_{name}_HOME"] = str(root / name.lower())
        (root / "config/projects.local").write_text("".join(
            f"project-{i:03}=/srv/example/project-{i:03}\n" for i in range(100)))
        paths = sorted((root / "state").glob("*.json"))
        with tempfile.TemporaryFile(mode="w+", dir=root) as spool:
            with scale.counted_worker(hgs, env, root, 240) as (worker, log):
                watch = scale.Watch(hgs, env, root, 240, private_log=True)
                try:
                    if args.preview:
                        preview(hgs, env, watch)
                    initial(watch, spool, args.rows)
                    if args.repeat:
                        sustained(watch, worker, log, paths[0], args.repeat)
                    replace(watch, worker, log, paths[:1], force=args.force_rebuild)
                    replace(watch, worker, log, paths[1:3])
                    if len(paths) >= 23:
                        replace(watch, worker, log, paths[3:23])
                    idle(watch)
                    watch.close()
                finally:
                    watch.stop()
                page = [hgs, "ls", "--json", "--local", "--no-archives", "--paged", "--page-size", "128"]
                for _ in range(3):
                    start = time.monotonic()
                    result = subprocess.run(page, env=env, stdin=subprocess.DEVNULL,
                                            capture_output=True, timeout=20, check=True)
                    report("page", seconds=time.monotonic() - start, rows=len(json.loads(result.stdout)["sessions"]))
            replay(hgs, spool, args.generations)


if __name__ == "__main__":
    main()
