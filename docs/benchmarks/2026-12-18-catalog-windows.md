# Session searches during catalog load, 2026-12-18

The [startup preview](2026-12-18-startup-preview.md) can show a few names
early. Searching for an arbitrary row previously required waiting for its
insertion page. With a published projection the desktop can now request
matching rows on the existing cursor while the rest of the catalog streams.

## Correctness and cost

The service maintains a temporary SQLite index on the actor connection.
Insert, update, rollback and bounded collection follow the catalog transaction.
No startup migration or scan of a retained generation is required. The index
adds writes, temporary storage and CPU. The counts and ranking triggers share
one row projection only on an exact input match up to 64 KiB.

A ranked read seeks by generation, priority, descending time and row ID.
Even an unsuccessful query yields after 4,096 candidates. The service uses
the first 1,024 bytes on character boundaries of each searchable name,
title, branch and summary. Host matching is local. For a project, the
client looks at up to 2,048 saved layout entries and requests at most 48
matching names at once. Large selections, missing saved ranks, local marks
and later changes can leave matches for the normal stream.

Each demand response participates in the existing per-key revision checks.
Filter changes replace queued interest. They never replace membership or
advance the change journal. The native integration test holds the final
sequential page and checks the requested row in the window batch before
releasing it. Source freshness still requires completion and catch-up.

## Method

The Arch fixture generates private saved sessions with 24 synthetic shell
jobs each. It starts an isolated Watch, desktop service and catalog relay.
After the first ordinary page a read-only query on the fixture selects the
last insertion in the published generation. The timer starts after choosing
that name. It includes all subsequent relay requests up to the match, with a
sequential page after four demand reads. Bytes count re-encoded response
values excluding the envelope and first page. The fixture then drains the
walk, checking exact unique membership and all preview identities.

## Results on Arch

Single release runs on the same host. Other builds ran during some tests.
These observations cover the service and relay. UI frame timings and
latency percentiles are outside this test. The control is the installed Dev 5959 with ordinary
paging. Its final insertion arrives on the final page. The new runs include
the additional search.

| Rows | Version | Preview | First regular page | Last insertion after first page | Full walk |
| ---: | --- | ---: | ---: | ---: | ---: |
| 10,000 | Dev 5959 | 0.765 s | 5.052 s | 3.880 s | 8.933 s |
| 10,000 | On-demand pages | 0.733 s | 4.930 s | 14.49 ms | 6.502 s |
| 100,000 | Dev 5959 | 0.700 s | 47.512 s | 39.693 s | 87.205 s |
| 100,000 | On-demand pages | 0.682 s | 44.985 s | 303.17 ms | 59.203 s |

At 10,000 sessions the match arrived with 129 rows seen after two more
requests (4,002 bytes). At 100,000 it arrived with 769 rows seen after 27
requests (1,896,907 bytes including five regular pages). Each walk yielded
all expected keys once. Query time excludes the client's input debounce,
the wait for an in-flight page, projection in Tauri and painting.

On Unix each relay request opens a local connection. The listener used to
sleep for 50 ms on an empty accept queue. In an intermediate run with the
new index but that sleep still present, 27 reads took 1,319.55 ms and the
100,000-row walk took 94.212 s. Waiting for socket readiness now wakes
immediately on arrival with the same 50 ms idle shutdown check. The Windows
pipe path is unchanged.

Cold publication remains expensive. The first regular page still took
about 45 seconds for 100,000 sessions. Demand reads can start once a
projection is available. The preview does not support arbitrary searches.
The desktop still mirrors the complete catalog in the background for
membership, actions, notifications and change reconciliation. These
measurements do not establish peak index memory, CPU under live workload
or macOS latency.

## Reproduction

Run each size separately with the private fixture. Omit `--search` for a
sequential control on an older binary.

```sh
cargo build --release --locked --bin hgs
python3 -B scripts/bench/desktop-preview.py --hgs target/release/hgs \
  --scratch-parent /tmp --rows 10000 --search
python3 -B scripts/bench/desktop-preview.py --hgs target/release/hgs \
  --scratch-parent /tmp --rows 100000 --search
```
