# Watch catalog memory and transport, 2026-12-18

The [startup prefix](2026-12-18-watch-prefix.md) makes initial rows
available while Watch assembles the rest. The full catalog still crosses
the pipe on each new connection. On one synthetic page 75 of 84 fields
matched across 177 saved rows, including provider settings and action
hints.

## What changes

* Watch groups the verified bodies of eligible saved rows during the
  indexed walk. Each block holds at most 32 rows and 64 KiB before
  compression. Each row keeps its own header, digest and slice. A page
  reader keeps one decoded block at a time. A point update replaces only
  that row. A surviving slice can retain the original compressed block.
  Live rows, oversized bodies and groups with little gain stay independent.
* The desktop opts in after a Watch hello advertising `catalog.lz4`.
  The writer compresses a single regular catalog snapshot at a time
  outside the queue lock. It keeps the plain page when the Base64 block
  with overhead saves less than one eighth or the body falls outside
  8–512 KiB. No dictionary or earlier page is required. Old peers continue
  to exchange ordinary Watch v1 frames.
* The writer budgets the plain body. The desktop reserves a full page
  plus envelope allowance before decoding, checks the expanded length
  and accepts only regular catalog snapshots. A bad block ends that source.
  Page, cursor, revision, order and the final membership boundary survive
  the round trip. Selecting a session needs no additional detail request.
  Deltas, Activity, Git subscriptions and preview frames stay plain.

## Reproduce

Build the candidate and keep a Dev 5991 CLI from `53de2b462` at
`$REFERENCE`. The optional benchmark decoder uses system liblz4, independent
of the Rust codec. Product binaries do not need system liblz4.

```sh
cargo build --locked --release --bin hgs
nice -n 8 taskset -c 2-7 python3 -B scripts/bench/watch-git.py \
  --hgs "$PWD/target/release/hgs" --compare-hgs "$REFERENCE" \
  --scratch-parent /tmp --rows 100000 10000 --startup-runs 2 \
  --without-jobs --shared-checkouts --preview --compact

for binary in "$REFERENCE" "$PWD/target/release/hgs"
do
  nice -n 8 taskset -c 2-7 python3 -B scripts/bench/desktop-preview.py \
    --hgs "$binary" --scratch-parent /tmp --rows 10000 --progressive --search
done
```

## Watch on Arch

The reference, candidate, candidate and reference use the same synthetic
records in 48 checkouts. Each process starts with an empty index (cold)
or reopens the preceding ready index (warm). The harness checks contiguous
pages, a single cursor, unique keys, a fingerprint of order and status,
preview identities and each checkout through the last Git update.

Times in milliseconds include starting Watch, decoding with Python and
checking the fixture through the indicated page. Output counts stdout bytes
at snapshot completion, including any interleaved frames. Peak RSS covers
the Watch process through Git settlement. MB are decimal. Each range covers
two runs per version. The first regular page had 179 rows cold and 176 warm.

| Sessions | Index | Build | Page one | First 2,048 | Completion | Compressed pages | Output MB | Peak MB |
| ---: | :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| 100,000 | cold | Dev 5991 | 9,617–9,796 | 9,731–9,901 | 17,376–17,533 | 0 | 295.46–295.47 | 785.2–786.2 |
| 100,000 | warm | Dev 5991 | 58–61 | 155–162 | 7,485–7,582 | 0 | 295.61 | 775.1–776.8 |
| 100,000 | cold | candidate | 9,897–10,057 | 10,006–10,166 | 17,163–17,756 | 569 | 21.22 | 507.5–507.7 |
| 100,000 | warm | candidate | 57–58 | 162–165 | 7,568–7,743 | 569 | 16.34 | 496.5–498.8 |
| 10,000 | cold | Dev 5991 | 796–802 | 904–914 | 1,515–1,532 | 0 | 29.54 | 160.0–160.4 |
| 10,000 | warm | Dev 5991 | 53–57 | 159–161 | 738–787 | 0 | 29.69 | 150.5–150.6 |
| 10,000 | cold | candidate | 800–802 | 907–932 | 1,510–1,576 | 58 | 1.62–2.47 | 124.1–126.9 |
| 10,000 | warm | candidate | 57 | 162–164 | 768–793 | 58 | 1.70 | 117.2–118.1 |

At 100,000 sessions, warm stdout fell by 94% and Watch peak RSS fell
by about 36%. The first 176 rows retained their earlier latency. Full
local completion can take slightly longer. Cold starts still wait for
index admission, which took 9.56–10.00 s before the first regular page.
The separate 32-row cold preview arrived at 405–408 ms.

An earlier series overlapped local compilation. At 100,000 sessions the
warm baseline completed in 7.96–9.17 s and the candidate took 8.42–9.90 s.
Peak RSS was 776–783 MB and 511–516 MB respectively. The table above
uses a fresh series without concurrent local builds. These short runs
measure the size reduction much better than small timing differences.

## Slow reader and selection

For a paced reader, repeat the Watch command with `--rows 10000`,
`--reader-mib 10` and `--probe-activity`. The reader sleeps for each
line's byte count divided by 10 MiB/s before parsing. This adds delay
to the existing local costs. It does not model SSH, packet loss or a
particular network. The comparison ran under background load.

| Sessions | Index | Build | Page one | First 2,048 | Completion | Compressed pages | Output MB | Peak MB |
| ---: | :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| 10,000 | cold | Dev 5991 | 760–847 | 1,713–1,869 | 4,158–4,286 | 0 | 29.53–29.56 | 160.7–162.6 |
| 10,000 | warm | Dev 5991 | 273–283 | 1,369–1,555 | 3,755–3,990 | 0 | 29.69 | 150.9–151.5 |
| 10,000 | cold | candidate | 818–820 | 1,001–1,005 | 1,978–1,979 | 58 | 1.62 | 125.9–126.7 |
| 10,000 | warm | candidate | 100–230 | 256–364 | 1,169–1,182 | 58 | 1.70 | 117.8–118.2 |

The earlier paced trial had warm index admission times of 243 ms for
the candidate and 1–62 ms for Dev 5991. That difference delayed the
first regular page to 352–359 ms versus 148–210 ms, despite lower byte
counts. Full completion still improved from 4.03–4.04 s to 1.60–1.61 s.
Watch compression cannot remove delays before the index is ready.

For the separate unpaced selection test use `--rows 10000`,
`--startup-runs 1` and `--probe-activity`. Each trial selects every
fourth session up to 40 distinct saved rows after Git settles. Measure
from subscribe through the matching Activity state, verify the key and
name and unsubscribe. The two p95 values were 5.71 and 5.81 ms on Dev
5991 and 5.82 and 5.86 ms on the candidate. A separate 2.5 s pause
before reading stdout preserved all 4,096 rows and all 24 pages on both
cold and warm starts. Plain and negotiated streams had the same order
and status for 650 saved sessions, one live session and an optional
untracked terminal.

## Desktop service

The private desktop test uses 24 shell jobs per saved session, no
repositories and an empty projection. It goes through the Rust desktop
source and the local relay. At 10,000 sessions, the first loading page
arrived at 1.45 s on Dev 5991 and 1.53 s on the candidate. Completion took
4.17 and 4.32 s respectively, one run each. Both read 2,048 loading rows
in 16 calls and found the last name in two reads.

At 100,000 sessions we repeated the private desktop test in reverse
order. The first pair overlapped compilation and other checks. The
second pair ran without concurrent local builds or other benchmarks.
Each trial creates a fresh fixture. Times are seconds from launch,
except the final name search in milliseconds.

| Load | Build | Sample | First loading page | 2,048 loading rows | First committed page | All rows | Search ms |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| Other work | Dev 5991 | 0.68 | 10.90 | 11.22 | 28.69 | 40.17 | 269 |
| Other work | candidate | 0.75 | 12.41 | 12.74 | 30.46 | 42.41 | 289 |
| No builds | Dev 5991 | 0.66 | 10.56 | 10.85 | 27.96 | 39.21 | 259 |
| No builds | candidate | 0.67 | 10.68 | 10.97 | 27.76 | 39.22 | 266 |

The Rust client and desktop service still receive complete rows.
These figures exclude WebView paint and total GUI memory. The disk
index, desktop database and relay payload format are unchanged.
Datasets with many live sessions, large unique prompts or fewer repeated
fields can save substantially less. Each retained block is bounded, but
the number of headers and blocks still scales with session count.
