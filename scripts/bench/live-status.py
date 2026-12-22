#!/usr/bin/env python3
"""Measure a fake agent's real hooks through the local desktop service and WebKit."""

import argparse
import contextlib
import hashlib
import json
import math
import os
from pathlib import Path
import queue
import runpy
import secrets
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import uuid

ROOT = Path(__file__).resolve().parents[2]


def now():
    return time.time_ns() / 1e6


@contextlib.contextmanager
def process(fixture, argv, **env):
    child = subprocess.Popen(argv, env={**fixture.env, **env}, cwd=fixture.root,
                             pass_fds=(fixture.custody.writer,), stdin=subprocess.DEVNULL,
                             stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True, errors="replace")
    messages = queue.Queue(maxsize=64)
    overflow = threading.Event()

    def listen():
        for line in child.stderr:
            try:
                if line.startswith("zerus-client perf: live-status "):
                    messages.put_nowait(json.loads(line.split("live-status ", 1)[1]))
                elif line.startswith("ZERUS_DESKTOP_LIVE="):
                    messages.put_nowait(json.loads(line.split("=", 1)[1]))
            except queue.Full:
                overflow.set()

    thread = threading.Thread(target=listen, daemon=True)
    thread.start()
    try:
        yield child, messages
        if overflow.is_set():
            raise RuntimeError("Too many outstanding status reports")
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


@contextlib.contextmanager
def hold_publisher(fixture, milliseconds):
    """Force one gate collision in the private fixture, outside startup."""
    import fcntl
    with (fixture.root / "state/listing-metadata/writer.lock").open("r+b") as gate:
        fcntl.flock(gate, fcntl.LOCK_EX)
        release = threading.Timer(milliseconds / 1000, fcntl.flock, (gate, fcntl.LOCK_UN))
        release.start()
        try:
            yield
        finally:
            release.join()


def seed_history(path, count):
    """Fill the private fixture before starting Watch, using the existing journal schema."""
    with contextlib.closing(sqlite3.connect(path.as_uri() + "?mode=rw", uri=True)) as db:
        db.execute("""WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<?)
            INSERT INTO events(name,conversation,payload)
            SELECT 'codex/bench/history-' || (i%100), 'past-' || (i%2000), ? FROM n""",
                   (count, json.dumps(dict(type="PreToolUse", tool="Read", text="x" * 256))))
        db.commit()


def process_cpu(process):
    """CPU in seconds for one process, excluding children."""
    if sys.platform == "darwin":
        value = subprocess.check_output(["ps", "-p", str(process.pid), "-o", "time="],
                                        env=dict(os.environ, LC_ALL="C"), text=True)
        return sum(float(part) * 60**i for i, part in enumerate(reversed(value.strip().split(":"))))
    fields = Path(f"/proc/{process.pid}/stat").read_bytes().rsplit(b")", 1)[1].split()
    return (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")


class HookJournal:
    """Check only the fixture's new events after timing each complete group."""

    def __init__(self, path, runs, tools):
        self.uri = path.as_uri() + "?mode=ro"
        self.runs = {row["run_id"] for row in runs.values()}
        self.tools = tools
        self.background = {}
        self.times = {"journal_first": [], "journal_last": [], "journal_span": []}
        with contextlib.closing(sqlite3.connect(self.uri, uri=True)) as db:
            self.cursor = db.execute("SELECT coalesce(max(seq),0) FROM events").fetchone()[0]

    def read(self, limit):
        """Check interleaved background hooks without keeping their history."""
        selected = []
        cursor = self.cursor
        background = self.background.copy()
        with contextlib.closing(sqlite3.connect(self.uri, uri=True)) as db:
            end = db.execute("SELECT coalesce(max(seq),0) FROM events").fetchone()[0]
            while cursor < end:
                page = db.execute("""SELECT seq, json_extract(payload,'$.run_id'),
                        json_extract(payload,'$.type'), json_extract(payload,'$.at')
                    FROM events WHERE seq>? AND seq<=? ORDER BY seq LIMIT 256""", (cursor, end)).fetchall()
                if not page:
                    raise RuntimeError("Missing benchmark journal interval")
                for row in page:
                    if row[0] != cursor + 1:
                        raise RuntimeError("Gap in synthetic journal")
                    cursor, run, kind, _ = row
                    if run in background:
                        index = background[run]
                        if kind != ("PreToolUse", "PostToolUse", "Stop")[index % 3]:
                            raise RuntimeError("Unexpected background hook sequence")
                        background[run] += 1
                    else:
                        if len(selected) >= limit:
                            raise RuntimeError("Unexpected extra foreground hook")
                        selected.append(row)
        return selected, cursor, background

    def check(self, activity, start):
        if self.tools:
            expected = ["PreToolUse"] if activity == "busy" else ["PostToolUse", "Stop"]
        else:
            expected = ["UserPromptSubmit"] if activity == "busy" else ["Stop"]
        rows, cursor, background = self.read(len(expected) * len(self.runs))
        observed = {run: [] for run in self.runs}
        for _, run, kind, _ in rows:
            observed.setdefault(run, []).append(kind)
        if observed != dict.fromkeys(self.runs, expected):
            raise RuntimeError(f"Unexpected hook sequence for {activity} after {self.cursor}")
        first, last = rows[0][3] * 1000, rows[-1][3] * 1000
        if not start <= first <= last:
            raise RuntimeError("Unexpected hook timestamps")
        self.cursor, self.background = cursor, background
        self.last_by_run = {run: (seq, at * 1000 - start) for seq, run, _, at in rows}
        self.times["journal_first"].append(first - start)
        self.times["journal_last"].append(last - start)
        self.times["journal_span"].append(last - first)
        if self.tools and activity == "idle":
            post = max(t for _, _, kind, t in rows if kind == "PostToolUse") * 1000
            self.times.setdefault("last_post_tool", []).append(post - start)
            self.times.setdefault("last_stop", []).append(last - start)

    def exits(self, root, start, locks=False):
        """Check each current pair after Watch delivery, outside the timed interval."""
        waiting = {run: root / ("tool-exits-" + str(uuid.UUID(run))) for run in self.runs}
        pairs = {}
        self.locks = {}

        def complete():
            for run, path in waiting.copy().items():
                try:
                    started, post, stop, *extra = json.loads(path.read_text())
                except FileNotFoundError:
                    continue
                if started / 1e6 < start:
                    continue
                if not started <= post <= stop:
                    raise RuntimeError("Unexpected tool hook exit timestamps")
                if locks:
                    if len(extra) != 1 or len(extra[0]) != 2:
                        raise RuntimeError("Expected one lock trace per hook. Check the CLI build.")
                    self.locks[run] = [hook_lock_sample(sample, begin, end, start)
                                       for sample, begin, end in zip(extra[0], (started, post), (post, stop))]
                pairs[run] = (started, post, stop)
                del waiting[run]
            return not waiting

        wait_for(complete, [], timeout=5)
        self.stop_exits = {run: t / 1e6 - start for run, (_, _, t) in pairs.items()}
        self.times.setdefault("last_post_exit", []).append(max(p for _, p, _ in pairs.values()) / 1e6 - start)
        self.times.setdefault("last_stop_exit", []).append(max(self.stop_exits.values()))
        self.times.setdefault("post_duration", []).extend((p - s) / 1e6 for s, p, _ in pairs.values())
        self.times.setdefault("stop_duration", []).extend((t - p) / 1e6 for _, p, t in pairs.values())
        if locks:
            for samples in self.locks.values():
                for kind, sample in zip(("post", "stop"), samples):
                    for field, value in sample.items():
                        self.times.setdefault(f"{kind}_{field}", []).append(value)


def hook_lock_sample(raw, begin, end, start):
    """Validate monotonic durations against the calling agent's wall clock."""
    fields = ("acquired", "wait", "held", "recovery", "terminal", "publish")
    values = {k: raw[k + "_us"] for k in fields}
    if (any(type(v) is not int or v < 0 for v in values.values())
            or sum(values[k] for k in ("recovery", "terminal", "publish")) > values["held"]
            or values["acquired"] - values["wait"] < begin // 1000
            or values["acquired"] + values["held"] > end // 1000):
        raise RuntimeError("Hook lock timings outside this hook invocation")
    sample = {k: v / 1000 for k, v in values.items()}
    sample["acquired"] -= start
    return sample


def group_locks(locks, run, focus):
    metrics = {f"focus_{kind}_{key}": value for kind, sample in zip(("post", "stop"), locks[run])
               for key, value in sample.items()}
    spans = [(s["acquired"], s["acquired"] + s["held"]) for pair in locks.values() for s in pair]
    metrics["hooks_held"] = sum(end - begin for begin, end in spans)
    if focus:
        start = focus["focus_dispatch"]
        end = start + focus["focus_read"]
        metrics["hooks_during_read"] = sum(max(0, min(stop, end) - max(begin, start)) for begin, stop in spans)
    return metrics


def verify_tools(paths, activity, i):
    for path, run_id in paths:
        row = json.loads(path.read_bytes())
        tools = row.get("active_tools") or {}
        if (row["run_id"] != run_id or row["activity"] != activity
                or set(tools) != ({"bench"} if activity == "busy" else set())):
            raise RuntimeError(f"Unexpected active tools in group {i}")


@contextlib.contextmanager
def background_load(fixture, runs, journal, interval_ms):
    """Schedule round-robin tool cycles independently of the foreground display."""
    peers = [(name, binding["run_id"]) for name, binding in runs.items()]
    journal.background = {run: 0 for _, run in peers}
    sent = journal.background.copy()
    receipts = {run: fixture.root / ("tool-exits-" + str(uuid.UUID(run))) for _, run in peers}
    stop = threading.Event()
    errors = []
    stats = dict(interval_ms=interval_ms, skipped=0)
    start = time.monotonic()

    def drive():
        slot = 0
        period = interval_ms / 1000
        try:
            while not stop.wait(max(0, start + slot * period - time.monotonic())):
                current = max(slot, int((time.monotonic() - start) / period))
                stats["skipped"] += current - slot
                slot = current + 1
                name, run = peers[current % len(peers)]
                # Never queue a second cycle behind a slow agent.
                if sent[run]:
                    try:
                        receipts[run].unlink()
                    except FileNotFoundError:
                        stats["skipped"] += 1
                        continue
                fixture.t("send-keys", "-t", "=" + name + ":", "bench-tool-start", "Enter",
                          "bench-tool-stop-timed", "Enter")
                sent[run] += 1
        except Exception as error:
            errors.append(error)

    worker = threading.Thread(target=drive, daemon=True)
    worker.start()
    try:
        yield stats
    finally:
        stop.set()
        worker.join(timeout=10)
        if worker.is_alive():
            raise RuntimeError("Background load did not stop")
    if errors:
        raise errors[0]
    stats.update(cycles=sum(sent.values()), seconds=round(time.monotonic() - start, 3))
    wait_for(lambda: all(not sent[run] or path.exists() for run, path in receipts.items()), [])
    _, _, observed = journal.read(0)
    if not stats["cycles"] or observed != {run: count * 3 for run, count in sent.items()}:
        raise RuntimeError("Missing background tool cycles")


def transitions(args, fixture, names, times, after_group=None, before_group=None, journal=None):
    tool_paths = [(binding_file(fixture.root / "state", name, row), row["run_id"])
                  for name, row in names.items()] if args.tool_events else []
    if args.journal and journal is None:
        journal = HookJournal(fixture.root / "state/events.sqlite3", names, args.tool_events)
    for i in range(args.events):
        activity, status = ("busy", "working") if i % 2 == 0 else ("idle", "ready")
        if args.jitter:
            time.sleep(((i * 137) % 501) / 1000)
        command = []
        action = activity
        if args.tool_events:
            action = "bench-tool-start" if activity == "busy" else "bench-tool-stop"
            if args.tool_exits and activity == "idle":
                action = "bench-tool-stop-locks" if args.hook_locks else "bench-tool-stop-timed"
        for name in names:
            if command:
                command.append(";")
            command.extend(["send-keys", "-t", "=" + name + ":", action, "Enter"])
        stall = i == 2 and args.hold_publisher_ms
        if before_group:
            before_group(i)
        with hold_publisher(fixture, stall) if stall else contextlib.nullcontext():
            start = now()
            fixture.t(*command)
            yield i, activity, status, start
        verify_tools(tool_paths, activity, i)
        if args.journal:
            journal.check(activity, start)
            if args.tool_exits and activity == "idle":
                journal.exits(fixture.root, start, args.hook_locks)
        if after_group:
            after_group(i, status, start, journal)
    if args.journal:
        times.update({key: distribution(values) for key, values in journal.times.items()})


def binding_stamp(stat):
    return [stat.st_dev, stat.st_ino, *divmod(stat.st_mtime_ns, 10**9),
            stat.st_size, list(divmod(stat.st_ctime_ns, 10**9))]


def index_position(fixture, runs, activity, accounting=None, stamps=None):
    """Wait outside the measured interval for the matching published snapshot."""
    path = fixture.root / "state/listing-metadata/certified/index.sqlite3"
    with contextlib.closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
        def published():
            rows = db.execute(f"""SELECT m.generation,m.revision,json_extract(s.seed,'$.record.run_id'),
                    json_extract(s.seed,'$.record.activity'), m.epoch, g.high_water, s.stamp
                FROM meta m JOIN generations g ON g.generation=m.generation AND g.complete=1
                CROSS JOIN snapshots s INDEXED BY snapshots_session
                WHERE m.id=1 AND m.ready=1 AND s.generation=m.generation
                  AND json_extract(s.seed,'$.record.session_id') IN ({','.join('?' for _ in runs)})""",
                              [binding["session_id"] for binding in runs.values()]).fetchall()
            if len(rows) == len(runs) and {row[2:4] for row in rows} == {
                    (binding["run_id"], activity) for binding in runs.values()}:
                # All peers can be idle in an older cut while their last
                # start/finish cycle is still waiting for publication.
                if stamps and any(not row[6] or json.loads(row[6]) != stamps[row[2]] for row in rows):
                    return
                generation, revision, _, _, epoch, high_water, _ = rows[0]
                if accounting is None:
                    return generation, revision, None
                file = path.stat()
                cut = dict(epoch=epoch, generation=generation, high_water=high_water,
                           database=[file.st_dev, file.st_ino])
                return generation, revision, accounting(cut)

        return wait_for(published, [])


def accounting_delta(before, after):
    """Older binaries report only cloned rows. Never infer zero restarts."""
    def delta(old, new):
        if type(old) is not int or type(new) is not int or not 0 <= old <= new:
            raise RuntimeError("Invalid or decreasing worker counter")
        return new - old

    change = {"cloned_rows": delta(before["cloned_rows"], after["cloned_rows"])}
    if "worker_started_at" not in before and "worker_started_at" not in after:
        return change
    if not before.get("worker_started_at") or before["worker_started_at"] != after.get("worker_started_at"):
        raise RuntimeError("Listing worker changed during the measurement")
    for group in ("clones", "censuses"):
        old, new = before.get(group), after.get(group)
        if not isinstance(old, dict) or not isinstance(new, dict) or old.keys() - new.keys():
            raise RuntimeError("Missing worker counters")
        change[group] = {key: diff for key, value in new.items() if (diff := delta(old.get(key, 0), value))}
    return change


def advances(fixture, runs, activity, initial, accounting=None, stamps=None):
    generation, revision, counts = index_position(fixture, runs, activity, accounting, stamps)
    change = dict(generations=generation - initial[0], revisions=revision - initial[1])
    if accounting is not None:
        change.update(accounting_delta(initial[2], counts))
    return change


def raise_revision_floor(fixture, runs, baseline):
    """Model history retention while Watch still holds the pre-burst cursor."""
    _, through, _ = index_position(fixture, runs, "busy")
    if through <= baseline[1]:
        raise RuntimeError("The first group did not advance the fixture index")
    path = fixture.root / "state/listing-metadata/certified/index.sqlite3"
    with contextlib.closing(sqlite3.connect(path.as_uri() + "?mode=rw", uri=True)) as db:
        # Simulate the read floor only. Keep the actual records, including
        # any predecessor evidence still needed by the active point proof.
        with db:
            db.execute("UPDATE source_change_state SET floor=max(floor,?) WHERE id=1", (through,))


@contextlib.contextmanager
def publisher_trace(fixture):
    """Aggregate the private publisher trace without retaining gap identities."""
    if sys.platform not in ("linux", "darwin"):
        yield None
        return
    stats = {"counts": {}, "max_wait_us": 0}
    path = fixture.root / "state/listing-metadata/publisher-trace.sock"
    with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as trace:
        trace.bind(str(path))
        trace.settimeout(.1)
        done = threading.Event()

        def listen():
            while not done.is_set():
                try:
                    fields = trace.recv(128).split()
                except socket.timeout:
                    continue
                if len(fields) != 6 or fields[0] != b"1" or not fields[4].isdigit():
                    continue
                event = b"/".join(fields[1:4]).decode("ascii", "replace")
                counts = stats["counts"]
                if event in counts or len(counts) < 32:
                    counts[event] = counts.get(event, 0) + 1
                stats["max_wait_us"] = max(stats["max_wait_us"], int(fields[4]))

        thread = threading.Thread(target=listen, daemon=True)
        thread.start()
        try:
            yield stats
        finally:
            done.set()
            thread.join()
            path.unlink(missing_ok=True)


def elapsed_ms(report, previous):
    return {k: round((v - previous["timing_us"][k]) / 1000, 1)
            for k, v in report.get("timing_us", {}).items()}


def binding_file(state, name, binding):
    """Look up one synthetic binding without enumerating the saved catalog."""
    leaf = hashlib.sha256(name.encode()).hexdigest() + ".json"
    for path in (state / "sessions" / (binding["session_id"] + ".json"), state / "bindings" / leaf, state / leaf):
        if path.is_file() and json.loads(path.read_bytes()).get("run_id") == binding["run_id"]:
            return path
    raise RuntimeError("Missing live fixture binding")


def check_late_delta(frame, keys, activity, other_keys=()):
    if frame["t"] != "delta" or frame.get("remove") or not frame.get("upsert"):
        raise RuntimeError(f"Unexpected late catalog change: {frame['t']}")
    for row in frame["upsert"]:
        if row["key"] in other_keys and not row["row"].get("run_id") and not row["row"].get("activity"):
            continue
        if row["key"] not in keys or row["row"]["activity"] != activity:
            raise RuntimeError("Late catalog row has an unexpected key or activity")


def refresh_times(before, after, seq, journal_ms, delivery_ms):
    """Only attribute a delivery with a single matching observation and row read."""
    prev, last = before["last_refresh"], after["last_refresh"]
    seen, start, finish = (last[key] / 1000 for key in ("seen_us", "start_us", "finish_us"))
    if (last["observations"] != prev["observations"] + 1 or last["journal_seq"] != seq
            or after["counts"]["row_refreshes"] != before["counts"]["row_refreshes"] + 1
            or after["counts"].get("walk_updates") != before["counts"].get("walk_updates")
            or after["counts"]["full_walks"] != before["counts"]["full_walks"]
            or not journal_ms <= seen <= start <= finish <= delivery_ms):
        return None
    return dict(journal_to_watch_poll=seen - journal_ms, poll_to_read=start - seen,
                read_to_apply=finish - start, apply_to_delivery=delivery_ms - finish)


def focus_times(before, after, activity, group_ms, delivery_ms, seq, journal_ms):
    """Track one actual row transition. It can beat its own journal poll."""
    prev, row = before.get("focus"), after.get("focus")
    if not prev or not row:
        return None
    start, finish = (row[k] / 1000 for k in ("start_us", "finish_us"))
    if (row["changes"] != prev["changes"] + 1 or row["busy"] != (activity == "busy")
            or not before["counts"]["row_refreshes"] < row["refresh"] <= after["counts"]["row_refreshes"]
            or not group_ms <= start <= finish <= delivery_ms):
        return None
    sample = dict(focus_dispatch=start - group_ms, focus_read=finish - start, focus_delivery=delivery_ms - finish)
    if row["wait_us"] is not None:
        if not 0 <= row["wait_us"] <= row["finish_us"] - row["start_us"]:
            return None
        sample["focus_lock"] = row["wait_us"] / 1000
    polls = [seen / 1000 for low, high, seen in row["polls"] if low < seq <= high]
    if len(polls) == 1 and group_ms <= journal_ms <= polls[0] <= start:
        sample.update(focus_journal_to_poll=polls[0] - journal_ms, focus_poll_to_read=start - polls[0])
    return sample


def walk_observation(before, after, start_ms, delivery_ms):
    """Report one completed walk overlapping the group, without assigning causality."""
    walk = after.get("walk")
    if not walk:
        return None
    launches = after["counts"]["full_walks"] - before["counts"]["full_walks"]
    previous = before.get("walk")
    held = (not launches and previous and not previous["finish_us"]
            and previous["start_us"] == walk["start_us"])
    if launches != 1 and not held:
        return None
    queued, start, finish = (walk[key] / 1000 for key in ("queued_us", "start_us", "finish_us"))
    if not (0 < queued <= start <= finish <= delivery_ms and start_ms < finish):
        return None
    return dict(cause=walk["cause"], accepted=walk["accepted"], source_revision=walk["source_revision"],
                journal_seq=walk["journal_seq"], queued_ms=queued - start_ms, start_ms=start - start_ms,
                finish_ms=finish - start_ms, overlap_ms=finish - max(start_ms, start))


def watch_only(args, fixture, runs, accounting=None, worker=None):
    """Isolate catalog rebuilds from the extra stages of a desktop run."""
    watch_type = runpy.run_path(str(Path(__file__).with_name("watch-scale.py")))["Watch"]
    run = runs[next(reversed(runs))]["run_id"]
    focus_key = "run:" + run
    env = dict(fixture.env, ZERUS_WATCH_PROFILE="1")
    if args.stages:
        env["ZERUS_WATCH_PROFILE_RUN"] = run
    watch = watch_type(args.hgs, env, fixture.root, 120, private_log=True, max_frames=16)
    try:
        initial = watch.first_catalog()
        expected = args.saved + len(runs) + args.other_terminals
        if initial["unique_keys"] != expected or initial["rows"] != expected:
            raise RuntimeError(f"Incomplete initial catalog. Expected {expected}, saw {initial['unique_keys']} unique keys in {initial['rows']} rows")
        # Startup can follow its snapshot with live terminal details. Drain
        # only idle upserts for our agents before sampling the counters.
        keys = {"run:" + binding["run_id"] for binding in runs.values()}
        other_keys = {f"name:unrelated{i}" for i in range(args.other_terminals)}

        def drain(seconds, expected="idle"):
            deadline = time.monotonic() + seconds
            while time.monotonic() < deadline:
                frame = watch.next(deadline)
                if frame and frame.get("topic") == "catalog":
                    check_late_delta(frame, keys, expected, other_keys)

        cpu = {}
        worker_cpu = {}

        def idle_interval(seconds, expected, field):
            start = process_cpu(watch.process)
            if worker:
                worker_start = process_cpu(worker)
            drain(seconds, expected)
            cpu[field] = round(process_cpu(watch.process) - start, 3)
            if worker:
                worker_cpu[field] = round(process_cpu(worker) - worker_start, 3)

        drain(1)
        if args.idle_before:
            idle_interval(args.idle_before, "idle", "idle_seconds")
        samples = []
        baseline = index_position(fixture, runs, "idle", accounting)
        before = previous = watch.listing_counters(1)
        if args.stages and "last_refresh" not in before:
            raise RuntimeError("This Watch build does not report refresh stages")
        if (args.during_walk or args.start_during_walk) and "walk" not in before:
            raise RuntimeError("This Watch build does not report walk dispatch")
        if args.idle_before or args.idle_after:
            active = process_cpu(watch.process)
            if worker:
                worker_active = process_cpu(worker)
            active_start = time.monotonic()
        late_rows = 0

        def count_late(frame):
            # The journal and final index checks can overlap another
            # publication of the same live state. Reject any regression.
            nonlocal late_rows
            check_late_delta(frame, keys, activity, other_keys)
            late_rows += len(frame["upsert"])

        stages = []
        walks = []
        deliveries = {}
        during = 0

        def wait_for_walk(i):
            # Change a global input in the private fixture, leaving all rows
            # intact. Wait outside the sample for an actual dispatch.
            nonlocal previous
            if args.start_during_walk and i:
                return
            (fixture.root / "state/favorites.json").write_text("{}" + " " * (i % 2))
            deadline = time.monotonic() + 30
            while time.monotonic() < deadline:
                report = watch.listing_counters(f"walk-{i}", deadline,
                    check_catalog=lambda frame: check_late_delta(frame, keys, "busy" if i % 2 else "idle", other_keys))
                walk = report["walk"]
                if walk["start_us"] > previous["walk"]["start_us"] and not walk["finish_us"]:
                    previous = report
                    return
                time.sleep(.05)
            raise RuntimeError("No replacement walk in progress")

        def after_group(i, status, start, journal):
            nonlocal previous, during
            deliveries.setdefault(status, []).append(samples[-1])
            if journal:
                deliveries.setdefault("last_event_to_" + status, []).append(
                    samples[-1] - journal.times["journal_last"][-1])
                if args.tool_exits and status == "ready":
                    deliveries.setdefault("last_exit_to_ready", []).append(
                        samples[-1] - journal.times["last_stop_exit"][-1])
            report = watch.listing_counters(200 + i, check_catalog=count_late if journal else None)
            if args.stages:
                seq, journal_offset = journal.last_by_run[run]
                focus = focus_times(previous, report, activity, start, focus_delivery, seq, start + journal_offset)
                metrics = dict(focus_watch=focus_delivery - start, **(focus or {}))
                if args.tool_exits and activity == "idle":
                    metrics["focus_exit_to_watch"] = focus_delivery - start - journal.stop_exits[run]
                    if args.hook_locks:
                        metrics.update(group_locks(journal.locks, run, focus))
                for field, value in metrics.items():
                    deliveries.setdefault(field, []).append(value)
                if args.verbose:
                    print("focus", i, status, json.dumps(metrics), flush=True)
                current = report.get("walk")
                delivery = start + samples[-1]
                if (current and 0 < current["start_us"] / 1000 <= delivery
                        and (not current["finish_us"] or delivery < current["finish_us"] / 1000)):
                    during += 1
                sample = refresh_times(previous, report, journal.cursor, start + journal.times["journal_last"][-1],
                                       start + samples[-1])
                if sample is not None:
                    stages.append(sample)
                walk = walk_observation(previous, report, start, start + samples[-1])
                if walk is not None:
                    walks.append(walk["overlap_ms"])
                    if args.verbose:
                        print("walk", i, journal.cursor, json.dumps(walk), flush=True)
            if args.verbose:
                print(i, status, round(samples[-1], 1), elapsed_ms(report, previous),
                      report["counts"]["full_walks"] - previous["counts"]["full_walks"], flush=True)
            if args.revision_gap and not i:
                raise_revision_floor(fixture, runs, baseline)
            if args.during_walk:
                # The early delta is useful only if a successful replacement
                # cannot roll it back. Keep checking late frames through the
                # first confirmed walk, including any required retries.
                deadline = time.monotonic() + 40
                while not report["walk"]["accepted"]:
                    if time.monotonic() >= deadline:
                        raise RuntimeError("No replacement accepted after live delivery")
                    time.sleep(.1)
                    report = watch.listing_counters(f"settled-{i}", deadline, check_catalog=count_late)
            previous = report

        trace = publisher_trace(fixture) if args.trace_publishers else contextlib.nullcontext()
        with trace as publishers:
            times = {}
            callback = after_group if args.verbose or args.stages or args.tool_exits else None
            gate = wait_for_walk if args.during_walk or args.start_during_walk else None
            for i, activity, status, start in transitions(args, fixture, runs, times, callback, gate):
                pending = keys.copy()
                deadline = time.monotonic() + 30
                while pending:
                    frame = watch.next(deadline)
                    if not frame or frame.get("topic") != "catalog":
                        continue
                    if frame["t"] != "delta" or frame.get("remove"):
                        raise RuntimeError(f"Unexpected catalog frame in group {i}: {frame['t']} "
                                           f"code={frame.get('code')} fatal={frame.get('fatal')} "
                                           f"removed={len(frame.get('remove', []))}")
                    for row in frame["upsert"]:
                        key = row["key"]
                        if key not in keys:
                            continue
                        if row["row"]["activity"] == activity:
                            if key == focus_key and key in pending:
                                focus_delivery = now()
                            pending.discard(key)
                        elif key not in pending:
                            raise RuntimeError("Activity regressed within a burst")
                samples.append(now() - start)
        if stages:
            times.update({k: distribution([sample[k] for sample in stages]) for k in stages[0]})
        times.update({k: distribution(values) for k, values in deliveries.items()})
        if args.idle_before or args.idle_after:
            cpu["active_wall_seconds"] = round(time.monotonic() - active_start, 3)
            cpu["active_seconds"] = round(process_cpu(watch.process) - active, 3)
            if worker:
                worker_cpu["active_seconds"] = round(process_cpu(worker) - worker_active, 3)
        index = advances(fixture, runs, activity, baseline, accounting)
        report = watch.listing_counters(2, check_catalog=count_late if args.journal else None)
        counters = report["counts"]
        if args.idle_after:
            # Keep the active interval and its counters independent of the
            # final settling time. Reject stale deltas during both waits.
            drain(1, activity)
            idle_interval(args.idle_after, activity, "after_seconds")
            settled = watch.listing_counters(3, check_catalog=count_late)
            final = settled["counts"]
            cpu["after_walks"] = final["full_walks"] - counters["full_walks"]
            if "walk" in settled:
                cpu["last_walk_accepted"] = settled["walk"]["accepted"]
                cpu["after_retries"] = final["publication_retries"] - counters["publication_retries"]
                if args.start_during_walk and not cpu["last_walk_accepted"]:
                    raise RuntimeError("No accepted replacement by the end of the quiet interval")
                if args.revision_gap and not any(final[k].get("revision_gap", 0) > before["counts"][k].get("revision_gap", 0)
                                                     for k in ("scheduled", "coalesced")):
                    raise RuntimeError("Watch did not observe the requested retention gap")
            if "quiet_polls" in final:
                cpu["after_quiet_polls"] = final["quiet_polls"] - counters["quiet_polls"]
        print(json.dumps(dict(platform=sys.platform, jitter=args.jitter, tool_events=args.tool_events,
                              tool_exits=args.tool_exits, saved=args.saved, canonical_saved=args.canonical_saved, events=len(samples),
                              live=len(runs), index=index, extra_walks=counters["full_walks"] - before["counts"]["full_walks"],
                              publishers=publishers, hold_publisher_ms=args.hold_publisher_ms, idle_before=args.idle_before,
                              cumulative_ms=elapsed_ms(report, before), late_rows=late_rows,
                              history_events=args.history_events, watch_cpu=cpu, worker_cpu=worker_cpu,
                              idle_after=args.idle_after,
                              stage_samples=len(stages) if args.stages else None,
                              focus_reads=len(deliveries.get("focus_read", [])) if args.stages else None,
                              hook_locks=args.hook_locks, other_terminals=args.other_terminals,
                              lock_matches=len(deliveries.get("hooks_during_read", [])) if args.hook_locks else None,
                              focus_polls=len(deliveries.get("focus_poll_to_read", [])) if args.stages else None,
                              forced_walk=args.during_walk,
                              start_during_walk=args.start_during_walk,
                              revision_gap=args.revision_gap,
                              delivered_during_walk=during if args.stages and "walk" in before else None,
                              walk_samples=len(walks) if args.stages else None,
                              walk_overlap_ms=distribution(walks) if walks else None,
                              refreshes=counters["row_refreshes"] - before["counts"]["row_refreshes"],
                              ms=dict(watch=distribution(samples), **times), counts=counters)), flush=True)
    finally:
        try:
            watch.close()
        finally:
            watch.stop()


def stage_times(event, cursor, activity, start, hook):
    write = event["write_us"] / 1000
    queued = event["queue_us"] / 1000
    service_end = event["end_us"] / 1000
    received = service_end - write - queued
    if (event["cursor"] <= cursor or event["busy"] != (activity == "busy")
            or received < start or min(write, queued) < 0):
        raise RuntimeError(f"Unexpected Watch transition for {activity}: {event}")
    return dict(watch=received - start, hook_to_watch=received - hook, service_queue=queued,
                service_write=write, service_end=service_end - start)


def certified(index, source, run_id, activity, stamp):
    # One indexed lookup in a short transaction. A live read can reach
    # the service before publication or even skip a whole activity cycle.
    row = index.execute("""SELECT json_extract(s.seed,'$.record.run_id'),
            json_extract(s.seed,'$.record.activity'), s.stamp
        FROM meta m JOIN snapshots s ON s.generation=m.generation AND s.source=?
        WHERE m.id=1 AND m.ready=1""", (source,)).fetchone()
    return bool(row and row[:2] == (run_id, activity) and row[2] and json.loads(row[2]) == stamp)


def completion_times(sample, journal, run):
    # One row may reach the renderer while other agents still hold the
    # state lock. Pair its exit with its own timestamps before aggregating.
    stop = journal.stop_exits[run]
    journal_stop = journal.last_by_run[run][1]
    if journal_stop > stop:
        raise RuntimeError("The selected Stop journal event follows its exit")
    result = dict(stop_exit=stop, journal_to_exit=stop - journal_stop)
    for key in ("watch", "service_end", "catalog", "first_visible", "total"):
        if key in sample:
            result["exit_to_" + key] = sample[key] - stop
    return result


def frame_times(event, seq, expected, status, start, catalog):
    applied, first, frame = event["applied"], event["first"], event["frame"]
    if (event["status"] != status or event["seq"] != seq or event["rows"] != expected
            or not start <= applied <= first <= frame):
        raise RuntimeError(f"Unexpected frame for {status}: {event}")
    sample = dict(apply=applied - catalog, first_visible=first - start, first=first - applied,
                  frames=frame - applied, total=frame - start)
    if batch := event.get("batch"):
        received, decoded, applying = batch["received"], batch["decoded"], batch["applying"]
        if not start <= received <= decoded <= applying <= applied:
            raise RuntimeError("The live batch does not belong to this transition")
        sample.update(service_to_ipc=received - catalog, decode=decoded - received,
                      batch_wait=applying - decoded, batch_apply=applied - applying)
    return sample


def measure(args, fixture, runs, db, service, reports, accounting):
    # Keep one fixed badge for frame timing. Check every other live key
    # independently in the service, even when it is outside the viewport.
    name = next(reversed(runs))
    binding = runs[name]
    key = "run:" + binding["run_id"]
    keys = ["run:" + row["run_id"] for row in runs.values()]
    expected = args.saved + len(keys) + args.other_terminals

    def complete(activity):
        rows = db.execute(f"""SELECT r.key, json_extract(r.json, '$.activity') FROM desktop_catalog_sources s
            JOIN desktop_catalog_generations g ON g.id=s.visible
            JOIN desktop_catalog_rows r ON r.generation=g.id
            WHERE s.computer='' AND s.complete=1 AND g.rows=? AND r.key IN ({','.join('?' for _ in keys)})""",
                          [expected, *keys])
        return dict(rows) == dict.fromkeys(keys, activity)

    def current():
        row = db.execute("""SELECT r.json, g.rows FROM desktop_catalog_sources s
            JOIN desktop_catalog_generations g ON g.id=s.visible
            JOIN desktop_catalog_rows r ON r.generation=g.id AND r.key=?
            WHERE s.computer='' AND s.complete=1""", (key,)).fetchone()
        if row and row[1] == expected:
            return json.loads(row[0])["activity"]

    def catalog_ready():
        return complete("idle")

    wait_for(catalog_ready, [service], timeout=120)
    state = fixture.root / "state"
    binding_path = binding_file(state, name, binding)
    source = binding_path.relative_to(state).as_posix()
    window = contextlib.nullcontext((None, None))
    if args.gui:
        label = f"{name.split('/')[-1]}:{expected}" + (":select" if args.select else "")
        window = process(fixture, [args.gui], ZERUS_CLIENT_HGS=str(args.hgs), ZERUS_CLIENT_DESKTOP_SERVICE="1",
                         ZERUS_CLIENT_PERF="live-status", ZERUS_CLIENT_PERF_LABEL=label)
    with window as (gui, messages), contextlib.ExitStack() as stack:
        children = [service, gui] if gui else [service]
        if args.stages:
            path = state / "listing-metadata/certified/index.sqlite3"
            index = stack.enter_context(contextlib.closing(
                sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)))
            cursor = -1

        def frame():
            while not messages.empty():
                entry = messages.get_nowait()
                if entry.get("timeout"):
                    raise RuntimeError(entry)
                if "frame" in entry:
                    if args.select and not entry.get("selected"):
                        raise RuntimeError("The timed session must be selected")
                    return entry

        if gui:
            initial = wait_for(frame, children, timeout=120)
            if initial["status"] != "ready" or initial["rows"] != expected:
                raise RuntimeError(initial)
            seq = initial["seq"]
        samples = []
        time.sleep(1)
        baseline = index_position(fixture, runs, "idle", accounting)
        active = stack.enter_context(contextlib.ExitStack())
        publishers = active.enter_context(publisher_trace(fixture)) if args.trace_publishers else None
        times = {}
        def finish(i, status, start, journal):
            sample = samples[-1]
            if status == "ready":
                for field in ("watch", "all_catalog", "service_end", "total"):
                    if field in sample:
                        sample["ready_" + field] = sample[field]
                if args.tool_exits:
                    sample.update(completion_times(sample, journal, binding["run_id"]))
            if args.verbose:
                print(i, status, {k: round(v, 1) for k, v in sample.items()}, flush=True)

        foreground = runs
        load_stats = None
        journal = None
        if args.background_ms:
            foreground = {name: binding}
            peers = {k: v for k, v in runs.items() if k != name}
            journal = HookJournal(state / "events.sqlite3", foreground, True)
            load_stats = active.enter_context(background_load(fixture, peers, journal, args.background_ms))
        for i, activity, status, start in transitions(args, fixture, foreground, times, finish, journal=journal):
            def recorded():
                with binding_path.open("rb") as stream:
                    record = json.load(stream)
                    if record["run_id"] == binding["run_id"] and record["activity"] == activity:
                        return os.fstat(stream.fileno()) if args.stages else True

            stat = wait_for(recorded, children)
            hook = now()
            published = None
            stamp = None
            if args.stages:
                # Match the actual file read above, even if a probe overtook
                # the previous publication and the activity has cycled back.
                stamp = binding_stamp(stat)

            def committed():
                nonlocal published
                if stamp and published is None and certified(index, source, binding["run_id"], activity, stamp):
                    published = now()
                return current() == activity

            wait_for(committed, children)
            catalog = now()
            sample = dict(hook=hook - start, catalog=catalog - start)
            if len(foreground) > 1:
                wait_for(lambda: complete(activity), children)
                sample["all_catalog"] = now() - start
            if args.stages:
                report = wait_for(lambda: reports.get_nowait() if not reports.empty() else None, children)
                sample.update(stage_times(report, cursor, activity, start, hook))
                cursor = report["cursor"]
                if published is not None:
                    sample["hook_to_index"] = published - hook
                    sample["index_to_watch"] = start + sample["watch"] - published
                catalog = start + sample["service_end"]
            if gui:
                event = wait_for(frame, children)
                seq += 1
                sample.update(frame_times(event, seq, expected, status, start, catalog))
            samples.append(sample)
        active.close()
        stamps = None
        if args.background_ms:
            wait_for(lambda: complete("idle"), children)
            paths = [(binding_file(state, k, v), v["run_id"]) for k, v in runs.items()]
            verify_tools(paths, "idle", args.events)
            stamps = {run: binding_stamp(path.stat()) for path, run in paths}
        fields = sorted({key for sample in samples for key in sample})
        times.update({k: distribution([s[k] for s in samples if k in s]) for k in fields})
        observed = sum("hook_to_index" in sample for sample in samples) if args.stages else None
        print(json.dumps(dict(platform=sys.platform, gui=bool(gui), jitter=args.jitter, live=len(keys), saved=args.saved,
                              other_terminals=args.other_terminals, canonical_saved=args.canonical_saved,
                              events=len(samples), background=load_stats,
                              tool_events=args.tool_events, tool_exits=args.tool_exits, hook_locks=args.hook_locks,
                              selected=args.select, batch_samples=sum("decode" in sample for sample in samples),
                              history_events=args.history_events,
                              index=advances(fixture, runs, activity, baseline, accounting, stamps), index_samples=observed,
                              publishers=publishers,
                              ms=times)), flush=True)


def desktop(args, fixture, runs, accounting=None):
    profile = {"ZERUS_DESKTOP_LIVE_PROFILE": runs[next(reversed(runs))]["run_id"]} if args.stages else {}
    with process(fixture, [args.hgs, "desktop", "serve", "--background"], **profile) as (service, reports):
        def ready():
            return json.loads(fixture.hgs("desktop", "status", "--json"))["running"]

        wait_for(ready, [service])
        path = fixture.root / "state/desktop/state.sqlite3"
        with contextlib.closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
            measure(args, fixture, runs, db, service, reports, accounting)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--hgs", type=Path, required=True)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--gui", type=Path, help="Native client executable. Omit for service-only timing.")
    mode.add_argument("--watch-only", action="store_true", help="Run Watch alone and report its listing counters.")
    parser.add_argument("--jitter", action="store_true", help="Vary the pause between events from 0 to 500 ms.")
    parser.add_argument("--events", type=int, default=40)
    parser.add_argument("--live", type=int, default=1, help="Switch this many agents together. For GUI timing keep the last agent visible.")
    parser.add_argument("--other-terminals", type=int, default=0,
                        help="Add up to 1000 unrelated tmux sessions sharing one window to the fixture.")
    parser.add_argument("--background-ms", type=int, default=0,
                        help="Schedule one background tool cycle every 40–5000 ms across all other agents.")
    parser.add_argument("--saved", type=int, default=0)
    parser.add_argument("--canonical-saved", type=int, default=0,
                        help="Require a canonical record check for this many of the saved sessions.")
    parser.add_argument("--history-events", type=int, default=0, help="Preload up to 50,000 synthetic Activity events.")
    parser.add_argument("--verbose", action="store_true")
    parser.add_argument("--journal", action="store_true", help="Check hook order and measure first to last event in each group.")
    parser.add_argument("--stages", action="store_true", help="Time desktop delivery or Watch refresh stages with --watch-only --journal.")
    walks = parser.add_mutually_exclusive_group()
    walks.add_argument("--during-walk", action="store_true", help="Start each group during an indexed replacement walk.")
    walks.add_argument("--start-during-walk", action="store_true",
                       help="Start a burst during one replacement and check recovery after idle.")
    parser.add_argument("--revision-gap", action="store_true",
                        help="Raise the private revision floor after the first group during a replacement.")
    parser.add_argument("--select", action="store_true", help="Open the timed session before measuring the GUI.")
    parser.add_argument("--tool-events", action="store_true", help="Alternate tool start and completion.")
    parser.add_argument("--tool-exits", action="store_true", help="Measure the actual completion of both tool hooks.")
    parser.add_argument("--hook-locks", action="store_true", help="Time foreground hook state lock waits and holds.")
    parser.add_argument("--count-clones", action="store_true", help="Count copied rows and available clone and census reasons between certified cuts.")
    parser.add_argument("--trace-publishers", action="store_true", help="Count publisher retries and gaps.")
    parser.add_argument("--hold-publisher-ms", type=int, default=0,
                        help="Hold the fixture writer gate once at the third round, up to 1000 ms.")
    parser.add_argument("--idle-before", type=int, default=0,
                        help="Measure idle and active Watch CPU after startup. Supply the idle interval in seconds.")
    parser.add_argument("--idle-after", type=int, default=0,
                        help="Measure Watch CPU after the last group settles, in seconds.")
    args = parser.parse_args()
    if args.events < 1 or args.saved < 0:
        parser.error("Expected positive events and nonnegative saved sessions")
    if not 0 <= args.canonical_saved <= args.saved:
        parser.error("--canonical-saved must be between zero and --saved")
    if not 0 <= args.other_terminals <= 1000:
        parser.error("Expected 0–1000 unrelated terminal sessions")
    if args.background_ms and (not 40 <= args.background_ms <= 5000 or args.watch_only or args.live < 2
                               or not args.tool_exits or not args.stages or args.events % 2):
        parser.error("--background-ms requires 40–5000, desktop, --live >= 2, --tool-exits, --stages and even groups")
    if not 0 <= args.history_events <= 50000:
        parser.error("Expected 0–50,000 history events.")
    if args.select and not args.gui:
        parser.error("--select requires --gui")
    if args.hook_locks and not (args.tool_exits and args.stages):
        parser.error("--hook-locks requires --stages --tool-exits")
    if args.tool_exits and not (args.tool_events and args.journal and args.events >= 2):
        parser.error("--tool-exits requires --tool-events --journal and at least two groups")
    if args.stages and args.watch_only and not args.journal:
        parser.error("--stages with --watch-only requires --journal")
    if args.during_walk and not (args.watch_only and args.stages and args.journal):
        parser.error("--during-walk requires --watch-only --stages --journal")
    if args.start_during_walk and not (args.watch_only and args.stages and args.journal and args.idle_after):
        parser.error("--start-during-walk requires --watch-only --stages --journal --idle-after")
    if args.revision_gap and not (args.start_during_walk and args.events >= 2):
        parser.error("--revision-gap requires --start-during-walk and at least two groups")
    if args.trace_publishers and sys.platform not in ("linux", "darwin"):
        parser.error("--trace-publishers requires Linux or macOS")
    if args.hold_publisher_ms and (not args.trace_publishers or args.events < 3 or not 1 <= args.hold_publisher_ms <= 1000):
        parser.error("--hold-publisher-ms requires --trace-publishers, at least 3 events and 1–1000 ms")
    if args.idle_before and (not args.watch_only or args.idle_before < 0):
        parser.error("--idle-before requires --watch-only and positive seconds")
    if args.idle_after and (not args.watch_only or args.idle_after < 0):
        parser.error("--idle-after requires --watch-only and positive seconds")
    if not 1 <= args.live <= 32:
        parser.error("Expected 1–32 live sessions.")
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
        (root / "state").mkdir(mode=0o700, exist_ok=True)
        name = fixture.start("codex", "latency-" + secrets.token_hex(6))
        binding = fixture.binding(name)
        runs = {name: binding}
        for _ in range(1, args.live):
            other = fixture.start("codex", "latency-" + secrets.token_hex(6))
            runs[other] = fixture.binding(other)
        if args.other_terminals:
            # Share one persistent pane. Keep batches small because tmux
            # can allocate a temporary PTY before joining the group.
            fixture.t("new-session", "-d", "-s", "unrelated0", "sleep 3600")
            batch = 4 if sys.platform == "darwin" else 8
            for first in range(1, args.other_terminals, batch):
                command = []
                for i in range(first, min(first + batch, args.other_terminals)):
                    command.extend(["new-session", "-d", "-t", "unrelated0", "-s", f"unrelated{i}", ";"])
                try:
                    fixture.t(*command)
                except subprocess.CalledProcessError as error:
                    raise RuntimeError(f"Creating unrelated terminals failed at {first}: {error.stderr[:200]}") from None
                if sys.platform == "darwin":
                    time.sleep(.1)
            inventory = fixture.t("list-panes", "-a", "-F", "#{session_name} #{pane_id}").splitlines()
            peers = [line.split()[1] for line in inventory if line.startswith("unrelated")]
            if len(peers) != args.other_terminals or len(set(peers)) != 1:
                raise RuntimeError("Unexpected terminal inventory")
        if args.history_events:
            seed_history(root / "state/events.sqlite3", args.history_events)
        if args.saved:
            runpy.run_path(str(Path(__file__).with_name("search-scale.py")))["generate"](
                root, args.saved, 0, with_jobs=False, distinct_transcripts=True, canonical_saved=args.canonical_saved)
        if args.count_clones:
            # Switch only this private fixture to the same foreground worker
            # used by watch-scale. Match counters to exact committed cuts.
            scale = runpy.run_path(str(Path(__file__).with_name("watch-scale.py")))
            scale["disable_worker"](args.hgs, fixture.env, root)
            metadata = root / "state/listing-metadata"
            (metadata / "enabled").unlink(missing_ok=True)
            (metadata / "disabled").unlink()
            env = dict(fixture.env, ZERUS_WATCH_PROFILE="1")
            with scale["counted_worker"](args.hgs, env, root, 120, prepared=True) as (worker, log):
                def counters(cut):
                    return scale["worker_accounting"](worker, log, cut, 10)

                if args.watch_only:
                    return watch_only(args, fixture, runs, counters, worker)
                return desktop(args, fixture, runs, counters)
        fixture.hgs("listing-index", "enable", "--json")
        if args.watch_only:
            return watch_only(args, fixture, runs)
        return desktop(args, fixture, runs)
    finally:
        fixture.tearDown()


if __name__ == "__main__":
    main()
