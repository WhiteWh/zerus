#!/usr/bin/env python3
"""Time private Watch catalogs at startup or with a fixed visible Git workload."""
import argparse
from contextlib import contextmanager
import importlib.util
import json
import os
from pathlib import Path
import shlex
import shutil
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


def startup(hgs, env, root, size, run, preview):
    """Time one new Watch process against a disposable catalog."""
    watch = scale.Watch(hgs, env, root, 240, private_log=True)
    try:
        catalog = watch.first_catalog(preview)
        if (catalog["unique_keys"] != size or catalog["rows"] != size
                or len(catalog["cursors"]) != 1 or catalog["listing_failures"]):
            raise RuntimeError("Incomplete or inconsistent first catalog")
        peak = scale.sample(watch.process)["peak_rss_bytes"]
        watch.close()
        starts = []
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
        if not starts or starts[-1]["outcome"] != "admitted":
            raise RuntimeError("Missing admission of the first catalog")
        admitted = starts[-1]
        print(json.dumps(dict(
            **({k: catalog[k] for k in ("preview_seconds", "preview_rows")} if preview else {}),
            run=run, rows=size, mode="warm" if run else "cold",
            attempts=len(starts), opens=sum(1 + s["start_wait_count"] for s in starts),
            admission_ms=admitted["finish_ms"], certificate_age_ms=admitted["certificate"]["age_ms"],
            assembly_ms=event["start_ms"] - admitted["finish_ms"],
            verification_ms=event["finish_ms"] - event["start_ms"],
            first_page_seconds=catalog["first_page_seconds"], catalog_seconds=catalog["seconds"],
            pages=catalog["pages"], output_bytes=catalog["output_bytes"], watch_peak_bytes=peak,
        )), flush=True)
    finally:
        watch.stop()


def measure(hgs, root, size, visible, startup_runs, foreground, preview):
    generator = scale.generator(ROOT)
    generator.generate(root, size, 0)
    env = {k: v for k, v in generator.environment(root).items() if not k.startswith("GIT_")}
    env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_CEILING_DIRECTORIES=str(root),
               ZERUS_WATCH_PROFILE="1")
    for name in ("CONFIG", "STATE", "CACHE", "DATA"):
        env[f"XDG_{name}_HOME"] = str(root / name.lower())
    git = shutil.which("git")
    paths = []
    for i, record in enumerate(sorted((root / "state").glob("*.json"))[:visible]):
        folder = root / f"checkout-{i}"
        subprocess.run([git, "init", "-q", "-b", "main", folder], env=env, check=True)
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

    worker = (auto_worker(hgs, env, root) if startup_runs and not foreground
              else scale.counted_worker(hgs, env, root, 240))
    with worker:
        if startup_runs:
            for run in range(startup_runs):
                startup(hgs, env, root, size, run, preview)
            return
        watch = scale.Watch(hgs, env, root, 240, private_log=True)
        try:
            baseline = watch.first_catalog()
            if baseline["unique_keys"] != size or baseline["rows"] != size or baseline["listing_failures"]:
                raise RuntimeError(f"Incomplete catalog: {baseline}")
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
    parser.add_argument("--foreground-worker", action="store_true",
                        help="Start the publisher before Watch for startup measurements")
    args = parser.parse_args()
    if not 0 <= args.startup_runs <= 20:
        parser.error("Use at most 20 startup runs")
    if not sys.platform.startswith("linux") and not (sys.platform == "darwin" and args.startup_runs):
        parser.error("Linux required for Git workloads, Linux or macOS for startup")
    if not 1 <= args.visible <= 48:
        parser.error("1 to 48 visible checkouts required")
    os.umask(0o077)
    for size in args.rows:
        if not args.visible <= size <= 100_000 or shutil.disk_usage(args.scratch_parent).free < size * 350_000 + (256 << 20):
            parser.error("Invalid catalog size or insufficient scratch space")
        with tempfile.TemporaryDirectory(dir=args.scratch_parent) as tmp:
            scale.compile_darwin_metrics(Path(tmp))
            measure(args.hgs.resolve(strict=True), Path(tmp).resolve(), size, args.visible,
                    args.startup_runs, args.foreground_worker, args.preview)


if __name__ == "__main__":
    main()
