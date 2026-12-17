#!/usr/bin/env python3
"""Measure a cold local desktop through its own Watch and retained catalog relay."""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import shutil
import sys
import tempfile
import time
import uuid


ROOT = Path(__file__).resolve().parents[2]


def measure(fixture, size):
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

    def read(cursor=None):
        request = dict(op="catalog_page", request_id=str(uuid.uuid4()), computer="", cursor=cursor)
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
    while True:
        fixture.assertTrue(page["complete"] and "preview" not in page and page["online"] and not page["authority"])
        for item in page["items"]:
            key = item["key"]
            if key in keys:
                raise RuntimeError("Duplicate key in static catalog")
            if key in preview:
                fixture.assertEqual(preview[key], item["row"]["name"])
            keys.add(key)
        if not page["next_cursor"]:
            break
        page = read(page["next_cursor"])
    fixture.assertEqual(len(keys), size)
    fixture.assertTrue(preview.keys() <= keys)
    print(json.dumps(dict(rows=size, preview_rows=len(preview), preview_seconds=preview_seconds,
                          first_page_seconds=first, catalog_seconds=time.monotonic() - started)), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--hgs", type=Path, required=True)
    parser.add_argument("--rows", type=int, default=10_000)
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
        measure(fixture, args.rows)
    finally:
        if not fixture.doCleanups():
            raise RuntimeError("Private service cleanup failed")


if __name__ == "__main__":
    main()
