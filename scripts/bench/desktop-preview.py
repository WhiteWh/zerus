#!/usr/bin/env python3
"""Measure a cold local desktop through its own Watch and retained catalog relay."""
import argparse
from contextlib import closing
import importlib.util
import json
import os
from pathlib import Path
import shutil
import sqlite3
import sys
import tempfile
import time
import uuid


ROOT = Path(__file__).resolve().parents[2]


def measure(fixture, size, search):
    fixture.setUp()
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
    fixture.serve(background=True)
    child, _, replies = fixture.relay()

    def read(cursor=None, query=None):
        request = dict(op="catalog_page", request_id=str(uuid.uuid4()), computer="", cursor=cursor)
        if query is not None:
            request["window"] = dict(query=query)
        child.stdin.write(json.dumps(request) + "\n")
        child.stdin.flush()
        result = replies.get(timeout=10)
        fixture.assertEqual(result["request_id"], request["request_id"])
        return result["value"]

    preview = {}
    preview_seconds = None
    while time.monotonic() - started < 240:
        page = read()
        if page.get("preview") and not preview:
            preview_seconds = time.monotonic() - started
            fixture.assertTrue(page["online"] and page["last_known"] and not page["items"]
                               and not page["authority"] and not page["complete"]
                               and page["projection"] is None and page["revision"] is None)
            preview = {i["key"]: i["row"]["name"] for i in page["preview"]}
            fixture.assertEqual(len(preview), len(page["preview"]))
        if page.get("items"):
            break
        time.sleep(0.05)
    else:
        raise TimeoutError("No complete local catalog")
    first = time.monotonic() - started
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
        pending = json.loads(row)["name"]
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
    fixture.assertTrue(preview.keys() <= keys)
    print(json.dumps(dict(rows=size, preview_rows=len(preview), preview_seconds=preview_seconds,
                          first_page_seconds=first, catalog_seconds=time.monotonic() - started, search=stats)), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--hgs", type=Path, required=True)
    parser.add_argument("--rows", type=int, default=10_000)
    parser.add_argument("--search", action="store_true", help="Request the last stored name after page one")
    parser.add_argument("--scratch-parent", type=Path, required=True)
    args = parser.parse_args()
    if not sys.platform.startswith("linux") or not 1 <= args.rows <= 100_000:
        parser.error("Use Linux and 1 to 100,000 rows")
    if shutil.disk_usage(args.scratch_parent).free < args.rows * 350_000 + (512 << 20):
        parser.error("Insufficient scratch space")
    os.umask(0o077)
    tempfile.tempdir = str(args.scratch_parent.resolve(strict=True))
    os.environ["HGS_TEST_BIN"] = str(args.hgs.resolve(strict=True))
    sys.path.insert(0, str(ROOT / "tests"))
    from test_desktop_catalog_relay import CatalogRelay
    fixture = CatalogRelay()
    try:
        measure(fixture, args.rows, args.search)
    finally:
        if not fixture.doCleanups():
            raise RuntimeError("Private service cleanup failed")


if __name__ == "__main__":
    main()
