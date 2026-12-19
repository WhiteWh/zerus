#!/usr/bin/env python3
"""Measure a fake agent's real hooks through the local desktop service and WebKit."""

import argparse
import contextlib
import json
import math
import os
from pathlib import Path
import queue
import runpy
import secrets
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time

ROOT = Path(__file__).resolve().parents[2]


def now():
    return time.time_ns() / 1e6


@contextlib.contextmanager
def process(fixture, argv, **env):
    child = subprocess.Popen(argv, env={**fixture.env, **env}, cwd=fixture.root,
                             pass_fds=(fixture.custody.writer,), stdin=subprocess.DEVNULL,
                             stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True, errors="replace")
    messages = queue.Queue()

    def listen():
        for line in child.stderr:
            if line.startswith("zerus-client perf: live-status "):
                messages.put(json.loads(line.split("live-status ", 1)[1]))

    thread = threading.Thread(target=listen, daemon=True)
    thread.start()
    try:
        yield child, messages
    finally:
        if child.poll() is None:
            child.terminate()
        child.wait(timeout=15)
        thread.join(timeout=3)
        child.stderr.close()


def wait_for(check, children, timeout=30):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        for child in children:
            if child.poll() is not None:
                raise RuntimeError(f"{child.args[0]} exited ({child.returncode})")
        result = check()
        if result:
            return result
        time.sleep(.005)
    raise TimeoutError(check.__name__)


def distribution(samples):
    ordered = sorted(samples)
    return {f"p{q}": round(ordered[math.ceil(q / 100 * len(samples)) - 1], 1)
            for q in (50, 95, 99, 100)}


def transitions(args, fixture, name):
    time.sleep(1)
    for i in range(args.events):
        activity, status = ("busy", "working") if i % 2 == 0 else ("idle", "ready")
        if args.jitter:
            time.sleep(((i * 137) % 501) / 1000)
        start = now()
        fixture.t("send-keys", "-t", "=" + name + ":", activity, "Enter")
        yield i, activity, status, start


def watch_only(args, fixture, name, binding):
    """Isolate catalog rebuilds from the extra stages of a desktop run."""
    watch_type = runpy.run_path(str(Path(__file__).with_name("watch-scale.py")))["Watch"]
    watch = watch_type(args.hgs, dict(fixture.env, ZERUS_WATCH_PROFILE="1"), fixture.root,
                       120, private_log=True, max_frames=16)
    try:
        initial = watch.first_catalog()
        if initial["unique_keys"] != args.saved + 1 or initial["rows"] != args.saved + 1:
            raise RuntimeError("Incomplete initial catalog")
        samples = []
        key = "run:" + binding["run_id"]
        for i, activity, status, start in transitions(args, fixture, name):
            deadline = time.monotonic() + 30
            while True:
                frame = watch.next(deadline)
                if not frame or frame.get("topic") != "catalog":
                    continue
                if frame["t"] != "delta" or frame.get("remove"):
                    raise RuntimeError("Unexpected catalog replacement or removal")
                if any(row["key"] == key and row["row"]["activity"] == activity for row in frame["upsert"]):
                    break
            samples.append(now() - start)
            if args.verbose:
                print(i, status, round(samples[-1], 1), flush=True)
        counters = watch.listing_counters(1)["counts"]
        print(json.dumps(dict(platform=sys.platform, jitter=args.jitter, saved=args.saved, events=len(samples),
                              ms=dict(watch=distribution(samples)), counts=counters)), flush=True)
    finally:
        try:
            watch.close()
        finally:
            watch.stop()


def measure(args, fixture, name, binding, db, service):
    key = "run:" + binding["run_id"]

    def current():
        row = db.execute("""SELECT r.json, g.rows FROM desktop_catalog_sources s
            JOIN desktop_catalog_generations g ON g.id=s.visible
            JOIN desktop_catalog_rows r ON r.generation=g.id AND r.key=?
            WHERE s.computer='' AND s.complete=1""", (key,)).fetchone()
        if row and row[1] == args.saved + 1:
            return json.loads(row[0])["activity"]

    def catalog_ready():
        return current() == "idle"

    wait_for(catalog_ready, [service], timeout=120)
    state = fixture.root / "state"
    binding_path = next(path for folder in (state / "sessions", state / "bindings", state)
                        for path in folder.glob("*.json")
                        if json.loads(path.read_text()).get("run_id") == binding["run_id"])
    window = contextlib.nullcontext((None, None))
    if args.gui:
        window = process(fixture, [args.gui], ZERUS_CLIENT_HGS=str(args.hgs), ZERUS_CLIENT_DESKTOP_SERVICE="1",
                         ZERUS_CLIENT_PERF="live-status", ZERUS_CLIENT_PERF_LABEL=name.split("/")[-1])
    with window as (gui, messages):
        children = [service, gui] if gui else [service]

        def frame():
            while not messages.empty():
                entry = messages.get_nowait()
                if entry.get("timeout"):
                    raise RuntimeError(entry)
                if "frame" in entry:
                    return entry

        if gui:
            initial = wait_for(frame, children)
            if initial["status"] != "ready":
                raise RuntimeError(initial)
            seq = initial["seq"]
        samples = []
        for i, activity, status, start in transitions(args, fixture, name):
            def recorded():
                record = json.loads(binding_path.read_bytes())
                return record["run_id"] == binding["run_id"] and record["activity"] == activity

            wait_for(recorded, children)
            hook = now()

            def committed():
                return current() == activity

            wait_for(committed, children)
            catalog = now()
            sample = dict(hook=hook - start, catalog=catalog - start)
            if gui:
                event = wait_for(frame, children)
                seq += 1
                if (event["status"] != status or event["seq"] != seq or event["applied"] < start
                        or event["rows"] != args.saved + 1):
                    raise RuntimeError(f"Unexpected frame for {status}: {event}")
                sample.update(apply=event["applied"] - catalog, first=event["first"] - event["applied"],
                              frames=event["frame"] - event["applied"], total=event["frame"] - start)
            if args.verbose:
                print(i, status, {k: round(v, 1) for k, v in sample.items()}, flush=True)
            samples.append(sample)
        print(json.dumps(dict(platform=sys.platform, gui=bool(gui), jitter=args.jitter, saved=args.saved, events=len(samples),
                              ms={k: distribution([s[k] for s in samples]) for k in samples[0]})), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--hgs", type=Path, required=True)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--gui", type=Path, help="Native client executable. Omit for service-only timing.")
    mode.add_argument("--watch-only", action="store_true", help="Run Watch alone and report its listing counters.")
    parser.add_argument("--jitter", action="store_true", help="Vary the pause between events from 0 to 500 ms.")
    parser.add_argument("--events", type=int, default=40)
    parser.add_argument("--saved", type=int, default=0)
    parser.add_argument("--verbose", action="store_true")
    args = parser.parse_args()
    if args.events < 1 or args.saved < 0:
        parser.error("Expected positive events and nonnegative saved sessions")
    args.hgs = args.hgs.resolve(strict=True)
    if args.gui:
        args.gui = args.gui.resolve(strict=True)
    # Keep private tmux and desktop socket paths below the Darwin limit.
    tempfile.tempdir = "/private/tmp" if sys.platform == "darwin" else "/tmp"
    os.environ["HGS_TEST_BIN"] = str(args.hgs)
    sys.path.insert(0, str(ROOT / "tests"))
    import test_pause
    fixture = test_pause.Harness()
    fixture.setUp()
    try:
        root = fixture.root
        for key in list(fixture.env):
            if key.startswith(("ZERUS_", "XDG_")) or key in ("WAYLAND_DISPLAY", "DEEPSEEK_HOME"):
                del fixture.env[key]
        fixture.env.update(CFFIXED_USER_HOME=str(root), XDG_CONFIG_HOME=str(root / ".config"),
                           XDG_CACHE_HOME=str(root / ".cache"), XDG_DATA_HOME=str(root / ".local/share"),
                           XDG_STATE_HOME=str(root / ".local/state"), XDG_RUNTIME_DIR=str(root),
                           TMPDIR=tempfile.tempdir)
        if sys.platform == "linux":
            fixture.env.update(GDK_BACKEND="x11", ZERUS_CLIENT_HEADLESS="1", NO_AT_BRIDGE="1",
                               DBUS_SESSION_BUS_ADDRESS="unix:path=" + str(root / "absent-bus"))
        if args.saved:
            runpy.run_path(str(Path(__file__).with_name("search-scale.py")))["generate"](
                root, args.saved, 0, with_jobs=False, distinct_transcripts=True)
        name = fixture.start("codex", "latency-" + secrets.token_hex(6))
        binding = fixture.binding(name)
        fixture.hgs("listing-index", "enable", "--json")
        if args.watch_only:
            return watch_only(args, fixture, name, binding)
        with process(fixture, [args.hgs, "desktop", "serve", "--background"]) as (service, _):
            def ready():
                return json.loads(fixture.hgs("desktop", "status", "--json"))["running"]

            wait_for(ready, [service])
            path = root / "state/desktop/state.sqlite3"
            with contextlib.closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
                measure(args, fixture, name, binding, db, service)
    finally:
        fixture.tearDown()


if __name__ == "__main__":
    main()
