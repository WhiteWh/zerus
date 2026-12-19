#!/usr/bin/env python3
"""Check a private desktop's per-row updates and measure passive feed receipts."""
import argparse
from contextlib import closing
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import sys
import time


def measure(fixture, rows=10_000, vary_pages=False):
    fixture.setUp()
    service, _ = fixture.serve()
    process, _, frames = fixture.feed()

    def logical_writes():
        # Service only. Includes SQLite journals and IPC, not physical I/O.
        if sys.platform.startswith("linux"):
            lines = (Path("/proc") / str(service.pid) / "io").read_text().splitlines()
            return int(dict(line.split() for line in lines)["wchar:"])
        return None

    def send(frame):
        fixture.send(process, frames, dict(t="watch", computer="peer", generation=1, frame=frame))

    def item(n, revision):
        entry = fixture.item(n)
        row = entry["row"]
        row.update(name=f"codex/example/s-{n}-v{revision}", tracked=True, activity="busy", phase="input",
                   attention_signature=f"sig-{revision}", tool_detail='片段 "x"\n', last_event_at=n + revision / 100)
        if revision % 4 == 1:
            row["read"] = dict(conversation_id=row["conversation_id"], attention_signature=row["attention_signature"])
        elif revision % 4 == 2:
            row["notification_preferences"] = dict(
                conversation_id=row["conversation_id"], muted=True, revision=revision,
                suppressed=dict(reply_id=None, attention_signature=None, optional_question_ids=[],
                                main_attention=None, child_attention={}))
        elif revision % 4 == 3:
            row["state"] = "archived"
        return entry

    send(dict(v=1, t="hello", seq=1, machine_id="example-machine", host="example", hgs_version="1.56.0",
              stream="example-stream", heartbeat_ms=10000, max_frame_bytes=1 << 20, topics=["catalog"],
              limits=dict(activity_subscriptions=16, page_bytes=512 << 10, queue_bytes=4 << 20,
                          activity_tail=100, activity_read=200, control_line_bytes=64 << 10)))
    writes = logical_writes()
    pages = rows // 100
    page_ms = []
    offset = 0
    started = time.monotonic()
    for page in range(pages):
        # Exercise statement-cache churn and multi-group tails. Each pair
        # still contains 200 consecutive rows, with the same final revision.
        spread = page // 2 * 37 % 100 if vary_pages else 0
        count = 100 + (spread if page % 2 else -spread)
        frame = dict(v=1, t="snapshot", seq=page + 2, topic="catalog", page=page, last=page == pages - 1,
                     cursor=1, items=[item(n, 0) for n in range(offset, offset + count)])
        offset += count
        before = time.monotonic()
        send(frame)
        page_ms.append((time.monotonic() - before) * 1000)
    elapsed = time.monotonic() - started
    fixture.assertEqual(offset, rows)
    page_ms.sort()
    snapshot = dict(seconds=round(elapsed, 3), receipt_ms={
        f"p{p}": round(page_ms[pages * p // 100 - 1], 3) for p in (50, 95, 99)})
    if writes is not None:
        snapshot["service_wchar"] = logical_writes() - writes

    digest = hashlib.sha256()
    timings = []
    # Cycle the same 50 identities through read, muted, archived and awaiting input.
    expected_total = expected_attention = rows
    with closing(sqlite3.connect((fixture.desktop / "state.sqlite3").as_uri() + "?mode=ro", uri=True)) as db:
        for i in range(1000):
            revision = i // 50 + 1
            entry = item(i % 50, revision)
            frame = dict(v=1, t="delta", seq=i + pages + 2, topic="catalog", upsert=[entry], remove=[], cursor=i + 2)
            before = time.monotonic()
            send(frame)
            timings.append((time.monotonic() - before) * 1000)
            raw, flags, total, attention = db.execute(
                "SELECT c.json,c.shared_flags,g.visible_sessions,g.attention_sessions "
                "FROM desktop_catalog_sources s JOIN desktop_catalog_generations g ON g.id=s.visible "
                "JOIN desktop_catalog_rows c ON c.generation=g.id WHERE s.computer='peer' AND c.key=?",
                [entry["key"]]).fetchone()
            phase = revision % 4
            expected_total += (1, 0, 0, -1)[phase]
            expected_attention += (1, -1, 0, 0)[phase]
            fixture.assertEqual(json.loads(raw), entry["row"])
            fixture.assertEqual((flags, total, attention), ((3, 1, 1, 0)[phase], expected_total, expected_attention))
            digest.update(json.dumps([raw, flags, total, attention]).encode())
        fixture.assertEqual(db.execute("SELECT COUNT(*) FROM desktop_catalog_rows").fetchone()[0], rows)
    timings.sort()
    print(json.dumps(dict(rows=rows, snapshot=snapshot, updates=len(timings), sha256=digest.hexdigest(),
                          receipt_ms={f"p{p}": round(timings[p * 10 - 1], 3) for p in (50, 95, 99)})))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--hgs", type=Path, required=True)
    parser.add_argument("--rows", type=int, choices=(10_000, 100_000), default=10_000)
    parser.add_argument("--vary-pages", action="store_true", help="Cycle page sizes from 1 to 199 rows")
    args = parser.parse_args()
    os.umask(0o077)
    os.environ["HGS_TEST_BIN"] = str(args.hgs.resolve(strict=True))
    sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tests"))
    from test_desktop_catalog import Catalog
    fixture = Catalog()
    try:
        measure(fixture, args.rows, args.vary_pages)
    finally:
        if not fixture.doCleanups():
            raise RuntimeError("Private service cleanup failed")


if __name__ == "__main__":
    main()
