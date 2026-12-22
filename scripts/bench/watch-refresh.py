#!/usr/bin/env python3
"""Measure saved bursts, idle latency and repeated private desktop replacements."""
import argparse
from contextlib import closing
from concurrent.futures import ThreadPoolExecutor
import hashlib
import importlib.util
import json
import math
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time


ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("watch_scale", Path(__file__).with_name("watch-scale.py"))
scale = importlib.util.module_from_spec(spec)
spec.loader.exec_module(scale)


def report(phase, **data):
    print(json.dumps(dict(phase=phase, **data)), flush=True)


def prepare_seeds(hgs, env, root, size):
    """Simulate previously settled writers in this private generated fixture."""
    with scale.counted_worker(hgs, env, root, 240) as (worker, log):
        deadline = time.monotonic() + 240
        while not (scale.last_counter(log, scale.WORKER_ACCOUNTING) or {}).get("cut"):
            if worker.poll() is not None or time.monotonic() >= deadline:
                raise RuntimeError("Private seed census did not finish")
            time.sleep(.05)
    # Keep only public projections with their actual native stamps. The
    # measured worker starts without a certified store or coverage record.
    metadata = root / "state/listing-metadata"
    previous = metadata.rename(root / "initial-metadata")
    (root / "state/listing-coverage-v1").rename(root / "initial-coverage")
    metadata.mkdir(mode=0o700)
    prepared = metadata / "index.sqlite3"
    prepared.touch(mode=0o600, exist_ok=False)
    with closing(sqlite3.connect(previous / "index.sqlite3")) as shared, \
            closing(sqlite3.connect(prepared)) as target:
        shared.backup(target)
        target.execute("ATTACH DATABASE ? AS census", (str(previous / "certified/index.sqlite3"),))
        with target:
            target.execute("INSERT OR REPLACE INTO main.sources SELECT * FROM census.sources")
            target.execute("UPDATE main.meta SET writes=?,revision=? WHERE id=1", (size, size))
            count, = target.execute("SELECT COUNT(*) FROM main.sources WHERE tombstone=0 AND issue IS NULL").fetchone()
            if count != size:
                raise RuntimeError("Incomplete fixture projections")
    report("seeded", rows=size)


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


def initial(watch, spool, size, forward=None):
    deadline = time.monotonic() + watch.timeout
    keys, pages, cursor = set(), 0, None
    while True:
        frame = watch.next(deadline)
        if not frame:
            continue
        if frame.get("t") == "error":
            report("baseline_error", code=frame.get("code"), message=str(frame.get("message", ""))[:240])
        arrived = time.monotonic() - watch.started
        # Preserve sequence numbers and every frame up to the final page.
        spool.write(json.dumps(frame, separators=(",", ":")) + "\n")
        if forward:
            forward(frame)
        if frame.get("topic") != "catalog" or frame["t"] != "snapshot":
            continue
        if frame["page"] != pages or (cursor is not None and frame["cursor"] != cursor):
            raise RuntimeError("Discontinuous baseline")
        cursor = frame["cursor"]
        if not pages:
            report("first_page", seconds=arrived, rows=len(frame["items"]))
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
    return keys


def cpu_seconds(process):
    # Linux process totals include all threads. The name can contain spaces
    # and parentheses. Fields 14 and 15 follow the final ')' and state.
    fields = Path(f"/proc/{process.pid}/stat").read_bytes().rsplit(b")", 1)[1].split()
    return (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")


def paced_updates(watch, forward, fixture, child, output, keys, rate, worker, worker_log):
    """Offer 1,000 independent writes on a clock, without waiting for each delta."""
    paths = sorted((watch.root / "state").glob("*.json"))[:1000]
    updates = [(path, json.loads(path.read_bytes())) for path in paths]
    expected, starts = {}, {}
    for i, (_, row) in enumerate(updates):
        row["updated"] += 1
        row["prompt"] = f"Burst marker {rate}-{i}"
        expected["run:" + row["run_id"]] = row["prompt"]
    if len(expected) != 1000 or not expected.keys() <= keys:
        raise RuntimeError("Missing or repeated source in the paced fixture")

    def ping(label):
        watch.process.stdin.write(json.dumps({"op": "ping", "id": label}) + "\n")
        watch.process.stdin.flush()

    def barrier(label):
        ping(label)
        deadline = time.monotonic() + 10
        while True:
            frame = watch.next(deadline)
            if frame:
                forward(frame)
                if frame["t"] == "pong" and frame["id"] == label:
                    return scale.last_counter(watch.stderr, b"ZERUS_WATCH_COUNTERS=")["counts"]

    stop = threading.Event()
    lock = threading.Lock()

    def produce():
        start = time.monotonic()
        for i, (path, row) in enumerate(updates):
            if stop.wait(max(0, start + i / rate - time.monotonic())):
                return
            with lock:
                watch.replace(path, row)
                starts["run:" + row["run_id"]] = watch.update_started
            if i % max(1, rate // 5) == 0:
                ping(str(time.monotonic_ns()))

    before = barrier("paced-start")
    processes = {"watch": watch.process, "publisher": worker}
    started_cpu = {name: cpu_seconds(process) for name, process in processes.items()}
    first = scale.last_counter(worker_log, scale.WORKER_ACCOUNTING)
    deadline = time.monotonic() + len(expected) / rate + 60
    seen, delays, receipts, pings, arrivals = set(), [], [], [], []
    cursor, largest, deltas = -1, 0, 0
    with ThreadPoolExecutor(max_workers=1) as pool:
        writer = pool.submit(produce)
        try:
            while len(seen) < len(expected):
                if writer.done():
                    writer.result()
                frame = watch.next(deadline)
                if not frame:
                    continue
                now = time.monotonic()
                forward(frame)
                received = time.monotonic()
                if frame["t"] == "pong":
                    pings.append(now - int(frame["id"]) / 1e9)
                if frame.get("topic") != "catalog":
                    continue
                if frame["t"] != "delta" or frame["cursor"] < cursor:
                    raise RuntimeError(f"Unexpected catalog {frame['t']} at cursor {frame.get('cursor')} after {cursor}")
                cursor = frame["cursor"]
                deltas += 1
                largest = max(largest, len(frame["upsert"]))
                for item in frame["upsert"]:
                    key = item["key"]
                    if key not in seen and key in expected and item["row"].get("prompt") == expected[key]:
                        with lock:
                            started = starts[key]
                        arrivals.append(now)
                        delays.append(now - started)
                        receipts.append(received - started)
                        seen.add(key)
            writer.result()
        finally:
            stop.set()
    counts = scale.counter_delta(before, barrier("paced-end"))
    cpu = {name: round(cpu_seconds(process) - started_cpu[name], 3) for name, process in processes.items()}
    # Sample the publisher independently. Watch can deliver a new prompt
    # before its applied cut catches up. Do not wait for a particular cut.
    last = scale.last_counter(worker_log, scale.WORKER_ACCOUNTING)
    publisher = None
    if first and last and first.get("cut") and last.get("cut"):
        start_cut, end_cut = first["cut"], last["cut"]
        if all(start_cut[k] == end_cut[k] for k in ("epoch", "database")):
            publisher = dict(revisions=end_cut["high_water"] - start_cut["high_water"],
                             cloned_rows=last["cloned_rows"] - first["cloned_rows"])
    found, options = set(), {}
    while True:
        page = fixture.read(child, output, **options)
        if not page["accepted"] or not page["complete"] or page["authority"]:
            raise RuntimeError("Paced desktop page did not preserve display-only coverage")
        for item in page["items"]:
            key = item["key"]
            if key in found or (key in expected and item["row"].get("prompt") != expected[key]):
                raise RuntimeError("Duplicate or stale desktop item")
            found.add(key)
        if not page["next_cursor"]:
            break
        options = {"cursor": page["next_cursor"]}
    if found != keys or watch.listing_failures:
        raise RuntimeError("Desktop membership changed or Watch listing failed")

    def stats(values):
        ordered = sorted(value * 1000 for value in values)
        return [round(ordered[math.ceil(q * len(ordered)) - 1], 3) for q in (.5, .95, .99, 1)]

    progress = [min(starts.values()), *arrivals]
    report("paced", rate=rate, received=len(seen), stored_rows=len(found), publisher=publisher,
           deltas=deltas, largest=largest, cpu_seconds=cpu,
           longest_gap_ms=round(max(b - a for a, b in zip(progress, arrivals)) * 1000, 3),
           write_seconds=max(starts.values()) - min(starts.values()), counts=counts, pings=len(pings),
           percentiles=[50, 95, 99, 100], watch_ms=stats(delays), feed_ms=stats(receipts), ping_ms=stats(pings))


def desktop_startup(hgs, watch, spool, size, rates, worker, worker_log):
    """Forward live frames, then read the first complete page through desktop IPC."""
    os.environ["HGS_TEST_BIN"] = str(hgs)
    sys.path.insert(0, str(ROOT / "tests"))
    from test_desktop_catalog_relay import CatalogRelay
    fixture = CatalogRelay()
    original = tempfile.tempdir
    try:
        tempfile.tempdir = "/tmp"
        fixture.setUp()
        fixture.serve()
        process, hello, replies = fixture.feed()
        if not hello["value"]["accepted"]:
            raise RuntimeError("Private desktop refused the feed")

        encode_seconds = 0.0
        receipt_seconds = 0.0
        longest_receipt = 0.0
        packets = 0

        def forward(frame):
            nonlocal encode_seconds, receipt_seconds, longest_receipt, packets
            start = time.monotonic()
            packet = json.dumps(dict(t="watch", computer="peer", generation=1, frame=frame)) + "\n"
            sending = time.monotonic()
            encode_seconds += sending - start
            process.stdin.write(packet)
            process.stdin.flush()
            receipt = replies.get(timeout=5)
            elapsed = time.monotonic() - sending
            receipt_seconds += elapsed
            longest_receipt = max(longest_receipt, elapsed)
            packets += 1
            if not (receipt["t"] == "feed_receipt" and receipt["value"]["accepted"]
                    and receipt["value"]["display_only"] and not receipt["value"]["durable"]):
                raise RuntimeError("Unexpected desktop feed receipt")

        keys = initial(watch, spool, size, forward)
        child, _, output = fixture.relay()
        page = fixture.read(child, output)
        elapsed = time.monotonic() - watch.started
        if not (page["accepted"] and page["complete"] and page["display_only"] and not page["authority"]
                and page["items"] and all(item["key"] in keys for item in page["items"])):
            raise RuntimeError("Desktop did not expose a complete display page")
        if page["next_cursor"]:
            fixture.read(child, output, op="catalog_close", cursor=page["next_cursor"])
        status = fixture.cli("desktop", "status", "--json")
        if status["catalog_projection"]["stored_rows"] != size or not status["passive_feed"]["sources"][0]["complete"]:
            raise RuntimeError("Desktop did not publish the entire fixture")
        report("desktop_first_page", rows=len(page["items"]), seconds=elapsed, stored_rows=size)
        report("desktop_forward", packets=packets, python_encode_seconds=encode_seconds,
               write_through_receipt_seconds=receipt_seconds, longest_receipt_seconds=longest_receipt)
        for rate in rates:
            paced_updates(watch, forward, fixture, child, output, keys, rate, worker, worker_log)
    finally:
        tempfile.tempdir = original
        if not fixture.doCleanups():
            raise RuntimeError("Private desktop cleanup failed")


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
    parser.add_argument("--seeded", action="store_true", help="Prime only the shared public source projections")
    parser.add_argument("--distinct-transcripts", action="store_true",
                        help="Give each saved session a matching synthetic Codex transcript")
    parser.add_argument("--desktop-startup", action="store_true",
                        help="Measure the live passive feed through the first desktop read and exit")
    parser.add_argument("--paced", nargs="+", type=int, default=[],
                        help="After --desktop-startup, replace 1,000 distinct prompts at each rate (writes/s)")
    parser.add_argument("--force-rebuild", action="store_true",
                        help="Also invalidate a global input with the first single replacement")
    args = parser.parse_args()
    if args.paced and (not args.desktop_startup or args.rows < 1000 or len(set(args.paced)) != len(args.paced)
                       or not all(2 <= rate <= 250 for rate in args.paced)):
        parser.error("--paced requires --desktop-startup, at least 1,000 rows and distinct rates of 2 to 250")
    if not 0 <= args.repeat <= 100:
        parser.error("--repeat must be between 0 and 100")
    if not sys.platform.startswith("linux") or not 3 <= args.rows <= 100_000:
        parser.error("Linux and 3 to 100,000 rows required")
    hgs = args.hgs.resolve(strict=True)
    with hgs.open("rb") as binary:
        report("input", rows=args.rows, distinct_transcripts=args.distinct_transcripts,
               hgs_sha256=hashlib.file_digest(binary, "sha256").hexdigest())
    if shutil.disk_usage(args.scratch_parent).free < args.rows * 350_000 + (256 << 20):
        parser.error("Insufficient scratch space")
    generator = scale.generator(ROOT)
    with tempfile.TemporaryDirectory(dir=args.scratch_parent) as tmp:
        root = Path(tmp).resolve()
        previous = os.umask(0o077)
        try:
            generator.generate(root, args.rows, 0, distinct_transcripts=args.distinct_transcripts)
        finally:
            os.umask(previous)
        env = dict(generator.environment(root), ZERUS_WATCH_PROFILE="1")
        for name in ("CONFIG", "STATE", "CACHE", "DATA"):
            env[f"XDG_{name}_HOME"] = str(root / name.lower())
        (root / "config/projects.local").write_text("".join(
            f"project-{i:03}=/srv/example/project-{i:03}\n" for i in range(100)))
        paths = sorted((root / "state").glob("*.json"))
        if args.seeded:
            prepare_seeds(hgs, env, root, args.rows)
        with tempfile.TemporaryFile(mode="w+", dir=root) as spool:
            with scale.counted_worker(hgs, env, root, 240, prepared=args.seeded) as (worker, log):
                watch = scale.Watch(hgs, env, root, 240, private_log=True, max_frames=8 if args.desktop_startup else 0)
                try:
                    if args.preview:
                        preview(hgs, env, watch)
                    if args.desktop_startup:
                        desktop_startup(hgs, watch, spool, args.rows, args.paced, worker, log)
                        report("startup_worker", **scale.sample(worker))
                        report("scan_cache", entries=sum(1 for _ in (root / "state/scan-cache").glob("*.json")))
                        watch.close()
                        return
                    initial(watch, spool, args.rows)
                    report("startup_worker", **scale.sample(worker))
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
