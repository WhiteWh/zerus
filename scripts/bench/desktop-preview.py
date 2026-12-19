#!/usr/bin/env python3
"""Measure a cold local desktop through its own Watch and retained catalog relay."""
import argparse
from contextlib import closing
import importlib.util
import json
import os
from pathlib import Path
import select
import shutil
import sqlite3
import sys
import tempfile
import time
import uuid


ROOT = Path(__file__).resolve().parents[2]


def cpu_seconds(process):
    # Linux stat fields 14 and 15, after the parenthesized process name.
    fields = (Path("/proc") / str(process.pid) / "stat").read_text().rsplit(")", 1)[1].split()
    return (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")


def measure(fixture, size, search, progressive, trace_staging=False, variants=False, loading_search=False,
            profile_ingest=False):
    fixture.setUp()
    fixture.env.pop("ZERUS_DESKTOP_PROFILE", None)
    if profile_ingest:
        fixture.env["ZERUS_DESKTOP_PROFILE"] = "1"
    fixture.env.update(HGS_PEERS="", XDG_RUNTIME_DIR=str(fixture.root), XDG_SESSION_TYPE="wayland",
                       DBUS_SESSION_BUS_ADDRESS="unix:path=" + str(fixture.root / "no-bus"),
                       WAYLAND_DISPLAY="missing-wayland", PATH=str(fixture.root / ".local/bin") + ":/usr/bin:/bin")
    for key in ("CONFIG", "STATE", "CACHE", "DATA"):
        fixture.env[f"XDG_{key}_HOME"] = str(fixture.root / key.lower())
    spec = importlib.util.spec_from_file_location("search_scale", Path(__file__).with_name("search-scale.py"))
    generator = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(generator)
    generator.generate(fixture.root, size, 0)
    started = time.monotonic()
    service, _ = fixture.serve(background=True)
    child, _, replies = fixture.relay()

    staging = {}
    if trace_staging:
        # Sample only maintained counters. A new read snapshot per observation
        # avoids pinning the WAL during the rest of the walk.
        monitor = sqlite3.connect((fixture.desktop / "state.sqlite3").as_uri() + "?mode=ro",
                                  uri=True, timeout=0, isolation_level=None)
        fixture.addCleanup(monitor.close)
        staging = dict(samples=0, busy=0, high_water=0, seconds={})

    last_progress = None

    def observe():
        nonlocal last_progress
        if not trace_staging:
            return
        try:
            row = monitor.execute(
                "SELECT g.rows FROM desktop_catalog_sources s "
                "JOIN desktop_catalog_generations g ON g.id=s.staged WHERE s.computer=''").fetchone()
        except sqlite3.OperationalError as error:
            if getattr(error, "sqlite_errorcode", None) not in (sqlite3.SQLITE_BUSY, sqlite3.SQLITE_LOCKED):
                raise
            staging["busy"] += 1
            return
        if row:
            count, = row
            elapsed = time.monotonic() - started
            fixture.assertLessEqual(staging["high_water"], count)
            fixture.assertLessEqual(count, size)
            staging["samples"] += 1
            if count > staging["high_water"]:
                if last_progress is not None:
                    gap = round(elapsed - last_progress, 3)
                    if gap > staging.get("max_pause_seconds", 0):
                        staging.update(max_pause_seconds=gap, pause_after_rows=staging["high_water"])
                if count > 2048:
                    staging.setdefault("beyond_prefix_seconds", round(elapsed, 3))
                last_progress = elapsed
                staging["high_water"] = count
            for percent in (25, 50, 75, 95):
                if count * 100 >= size * percent:
                    staging["seconds"].setdefault(str(percent), round(elapsed, 3))

            if loading_search and "probe" not in staging and size // 4 <= count < size // 2:
                probe_staged_name(count)

    def read(cursor=None, query=None, start=False, close=False):
        request = dict(op="catalog_page", request_id=str(uuid.uuid4()), computer="", cursor=cursor)
        if close:
            request["op"] = "catalog_close"
        if start:
            request["progressive"] = True
        if query is not None:
            request["window"] = dict(query=query)
        child.stdin.write(json.dumps(request) + "\n")
        child.stdin.flush()
        result = replies.get(timeout=10)
        fixture.assertEqual(result["request_id"], request["request_id"])
        return result["value"]

    def probe_staged_name(count):
        # Independent display read. Do not spend the original walk's quota
        # or keep a SQLite snapshot open during a relay call.
        row = monitor.execute(
            "SELECT json FROM desktop_catalog_rows WHERE generation="
            "(SELECT staged FROM desktop_catalog_sources WHERE computer='') "
            "ORDER BY id DESC LIMIT 1").fetchone()
        if not row:
            return
        name = json.loads(row[0])["name"]
        text = name.rsplit("/", 1)[-1][1:] if loading_search == "fragment" else name
        staging["probe"] = dict(observed_rows=count, **probe_name(name, text, staged=True))

    def probe_name(name, text, staged=False, *, first_match=False):
        # A fresh cursor isolates each query and its promoted IDs.
        cursor = None if staged else read()["next_cursor"]
        before = time.monotonic()
        demand = ordinary = 0.0
        sequential = 0
        for n in range(1, 33):
            window = n % 5 != 0
            start = time.monotonic()
            result = read(cursor, text if window else None, start=staged and n == 1)
            if window:
                demand += time.monotonic() - start
            else:
                sequential += 1
                ordinary += time.monotonic() - start
            fixture.assertTrue(result["accepted"] and not result["authority"])
            fixture.assertEqual(bool(result.get("loading")), staged)
            fixture.assertEqual(result["complete"], not staged)
            if staged:
                fixture.assertTrue(result["last_known"])
            cursor = result["next_cursor"]
            names = [item["row"]["name"] for item in result["items"]]
            if window:
                fixture.assertTrue(all(text.lower() in value.lower() for value in names))
                if name is None and not first_match:
                    fixture.assertFalse(names)
            found = (window and names) if first_match else name in names
            exhausted = window and not result["window_more"]
            if found or exhausted:
                fixture.assertEqual(bool(found), name is not None or first_match)
                stats = dict(reads=n, ms=round((time.monotonic() - before) * 1000, 2), via_window=window,
                             search_reads=n - sequential, search_ms=round(demand * 1000, 2),
                             sequential_ms=round(ordinary * 1000, 2))
                if cursor:
                    fixture.assertTrue(read(cursor, close=True)["closed"])
                return stats
            fixture.assertTrue(cursor)
        raise AssertionError("Search probe exceeded its read budget")

    preview = {}
    preview_seconds = None
    loading = {}
    loading_seconds = None
    loading_last = None
    loading_reads = 0
    loading_bytes = 0
    loading_slowest = 0
    while time.monotonic() - started < 240:
        before = time.monotonic()
        page = read(start=progressive and not loading_reads)
        if page.get("loading"):
            while True:
                loading_reads += 1
                loading_slowest = max(loading_slowest, time.monotonic() - before)
                observe()
                fixture.assertTrue(page["accepted"] and page["loading"] and page["online"]
                                   and page["last_known"] and not page["complete"] and not page["authority"]
                                   and page["projection"] is None and page["start_revision"] is None
                                   and page["revision"] is None and len(page["items"]) <= 128)
                fixture.assertLessEqual(loading_reads, 32)
                loading_bytes += len(json.dumps(page, separators=(",", ":"), ensure_ascii=False).encode())
                if page["items"]:
                    loading_last = time.monotonic() - started
                    if not loading:
                        loading_seconds = loading_last
                    for item in page["items"]:
                        fixture.assertNotIn(item["key"], loading)
                        loading[item["key"]] = item["row"]["name"]
                if not page["next_cursor"]:
                    break
                if not page["items"]:
                    time.sleep(0.025)
                before = time.monotonic()
                page = read(page["next_cursor"])
            fixture.assertLessEqual(len(loading), 2048)
            continue
        if page.get("preview") and not preview:
            preview_seconds = time.monotonic() - started
            fixture.assertTrue(page["online"] and page["last_known"] and not page["items"]
                               and not page["authority"] and not page["complete"]
                               and page["projection"] is None and page["revision"] is None)
            preview = {i["key"]: i["row"]["name"] for i in page["preview"]}
            fixture.assertEqual(len(preview), len(page["preview"]))
        if page.get("items"):
            break
        observe()
        time.sleep(0.05)
    else:
        raise TimeoutError("No complete local catalog")
    first = time.monotonic() - started
    if trace_staging:
        if last_progress is not None:
            staging["last_progress_to_regular_seconds"] = round(first - last_progress, 3)
        before_delivery = cpu_seconds(service), cpu_seconds(child), time.process_time()
        # Process totals to the first regular page, including pipe traffic.
        # These are logical bytes. They do not measure physical disk traffic.
        proc = Path("/proc") / str(service.pid)
        io = dict(line.split() for line in (proc / "io").read_text().splitlines())
        staging["service_rchar"] = int(io["rchar:"])
        staging["service_wchar"] = int(io["wchar:"])
        status = (proc / "status").read_text().splitlines()
        staging["service_peak_kib"] = next(int(line.split()[1]) for line in status if line.startswith("VmHWM:"))
    keys = set()
    stats = {}
    pending = None
    if search:
        # Target the actual last insertion, independently of native sort,
        # scan order, event time or the order of generated filenames.
        with closing(sqlite3.connect((fixture.desktop / 'state.sqlite3').as_uri() + '?mode=ro', uri=True)) as db:
            row, = db.execute("SELECT json FROM desktop_catalog_rows WHERE generation="
                              "(SELECT visible FROM desktop_catalog_sources WHERE computer='') "
                              "ORDER BY id DESC LIMIT 1").fetchone()
        name = pending = json.loads(row)["name"]
    query_started = time.monotonic()
    reads = burst = transferred = 0
    slowest = 0
    while True:
        fixture.assertTrue(page["complete"] and "preview" not in page and page["online"] and not page["authority"])
        if pending and burst:
            fixture.assertIn("window_more", page)
            fixture.assertTrue(all(pending in i["row"]["name"] for i in page["items"]))
        for item in page["items"]:
            key = item["key"]
            if key in keys:
                raise RuntimeError("Duplicate key in static catalog")
            if key in preview:
                fixture.assertEqual(preview[key], item["row"]["name"])
            if key in loading:
                fixture.assertEqual(loading[key], item["row"]["name"])
            keys.add(key)
            if pending and pending in item["row"]["name"]:
                stats = dict(search_ms=round((time.monotonic() - query_started) * 1000, 2),
                             reads=reads, rows=len(keys), bytes=transferred, max_read_ms=round(slowest * 1000, 2),
                             via_window="window_more" in page)
                pending = None
        if not page["next_cursor"]:
            break
        burst = burst + 1 if pending and burst < 4 else 0
        before = time.monotonic()
        page = read(page["next_cursor"], pending if burst else None)
        if pending:
            slowest = max(slowest, time.monotonic() - before)
            transferred += len(json.dumps(page, separators=(",", ":"), ensure_ascii=False).encode())
            reads += 1
    fixture.assertEqual(len(keys), size)
    fixture.assertIsNone(pending)
    if loading_search:
        fixture.assertIn("probe", staging)
    fixture.assertTrue(preview.keys() <= keys)
    fixture.assertTrue(loading.keys() <= keys)
    elapsed = time.monotonic() - started
    if trace_staging:
        # Exclude the first regular page and all later variant probes.
        after_delivery = cpu_seconds(service), cpu_seconds(child), time.process_time()
        staging["delivery"] = dict(
            seconds=round(elapsed - first, 3),
            **{name: round(end - start, 3) for name, start, end in zip(
                ("service_cpu", "relay_cpu", "reader_cpu"), before_delivery, after_delivery)}
        )
    if profile_ingest:
        # Only one numeric summary, emitted before the first committed read.
        fixture.assertTrue(select.select([service.stderr], [], [], 1)[0], "No desktop profile")
        lines = os.read(service.stderr.fileno(), 65536).splitlines()
        profiles = [json.loads(line.split(b"=", 1)[1]) for line in lines
                    if line.startswith(b"ZERUS_DESKTOP_STAGE=")]
        fixture.assertEqual(len(profiles), 1)
        ingest = profiles[0]
        fixture.assertEqual(ingest["rows"], size)
        fixture.assertLess(ingest["read_ahead"], ingest["pages"])
        fixture.assertLessEqual(ingest["peak_apply_us"], ingest["apply_us"])
        fixture.assertLessEqual(ingest["bind_us"] + ingest["execute_us"] + ingest["commit_us"],
                                ingest["apply_us"])
        staging["ingest"] = ingest
    if variants:
        tag = name.rsplit("/", 1)[-1]
        stats["tag"] = probe_name(name, tag)
        stats["substring"] = probe_name(name, tag[1:])
        stats["interior"] = probe_name(name, tag[3:-1].upper())
        stats["missing"] = probe_name(None, "session-zzzzz")
        stats["common"] = probe_name(None, "sess", first_match=True)
    print(json.dumps(dict(rows=size, preview_rows=len(preview), preview_seconds=preview_seconds,
                          loading_rows=len(loading), loading_seconds=loading_seconds, loading_last=loading_last,
                          loading_reads=loading_reads, loading_bytes=loading_bytes,
                          max_loading_read_ms=round(loading_slowest * 1000, 2),
                          first_page_seconds=first, catalog_seconds=elapsed, search=stats,
                          **({"staging": staging} if trace_staging else {}))), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--hgs", type=Path, required=True)
    parser.add_argument("--rows", type=int, default=10_000)
    parser.add_argument("--search", action="store_true", help="Request the last stored name after page one")
    parser.add_argument("--search-variants", action="store_true", help="Test tag, partial, missing and common queries on fresh cursors")
    parser.add_argument("--progressive", action="store_true", help="Read the first snapshot while it is being indexed")
    parser.add_argument("--trace-staging", action="store_true", help="Sample staged counts and CPU during delivery")
    parser.add_argument("--profile-ingest", action="store_true", help="Split local Watch input and SQLite time")
    probe = parser.add_mutually_exclusive_group()
    probe.add_argument("--loading-search", action="store_const", const="name",
                       help="Probe a staged name at one quarter of the walk")
    probe.add_argument("--loading-fragment", dest="loading_search", action="store_const", const="fragment",
                       help="Probe a staged partial name at one quarter of the walk")
    parser.add_argument("--scratch-parent", type=Path, required=True)
    args = parser.parse_args()
    if not sys.platform.startswith("linux") or not 1 <= args.rows <= 100_000:
        parser.error("Use Linux and 1 to 100,000 rows")
    if (args.loading_search or args.search_variants) and args.rows < 10_000:
        parser.error("Use at least 10,000 rows for the search probes")
    if shutil.disk_usage(args.scratch_parent).free < args.rows * 350_000 + (512 << 20):
        parser.error("Insufficient scratch space")
    os.umask(0o077)
    tempfile.tempdir = str(args.scratch_parent.resolve(strict=True))
    os.environ["HGS_TEST_BIN"] = str(args.hgs.resolve(strict=True))
    sys.path.insert(0, str(ROOT / "tests"))
    from test_desktop_catalog_relay import CatalogRelay
    fixture = CatalogRelay()
    try:
        measure(fixture, args.rows, args.search or args.search_variants, args.progressive,
                args.trace_staging or args.loading_search or args.profile_ingest,
                args.search_variants, args.loading_search, args.profile_ingest)
    finally:
        if not fixture.doCleanups():
            raise RuntimeError("Private service cleanup failed")


if __name__ == "__main__":
    main()
