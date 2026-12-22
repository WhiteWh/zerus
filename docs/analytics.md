# Local and fleet analytics

The local event ledger, bounded read API, desktop settings and Android views are
implemented in source. Independent acceptance and maintained rollout remain
outstanding. A source build does not establish that an installed computer or
gateway supports analytics; clients check capabilities before sending requests.

Each computer owns its statistics. **Installed Zerus desktop apps enable local
agent analytics and token detail by default** during startup. Explicit choices
on that computer survive upgrades and restarts. CLI-only computers still
require configuration. A read never starts collection. Desktop and Android
request summaries over existing authorized connections. The relay transports bounded requests and
results through its request journal; it has no independent analytics collector.
Speech statistics use their existing, separate store and collection setting.

## Privacy and collection

`src/analytics/` accepts fixed event types, provider/producer enums, numeric
measurements and exact native metadata identities. The private ledger stores
hashed deduplication/correlation identities; it never stores prompts, replies,
code, command arguments, paths, account labels, email addresses, raw errors or
transcript text. Identities are not derived from content. Schema-1 summaries expose
the stable computer UUID but no session, run, conversation, request or account
identity. Diagnostics additionally remove computer UUIDs and configured names.

Collection runs from native events, existing provider snapshots, terminal delivery
and recovery producers. Analytics reads never poll sessions. The file adapter incrementally
extracts reviewed metadata from bounded native JSON records. Such files can
contain text, but the adapter neither retains that text nor uses it for identity,
classification or diagnostics. It validates conversation identity and file
identity, refuses a final-path symlink, and retains a hashed file identity and
byte cursor instead of a path. Missing or conflicting evidence reduces coverage.

When collection is off, producers do not read native files for analytics or add
analytics events. A summary does not create storage, initialize a computer
catalog, enable collection, perform housekeeping or alter native state. A
computer without an existing valid stable UUID reports identity unavailable.
Analytics failures do not change the outcome of input delivery or native work.

## Local controls and retention

The private ledger is `$HGS_STATE_DIR/analytics/analytics.sqlite3`, under the
existing HGS state directory. Desktop **Settings > Storage > Analytics** exposes
local collection enablement, retention from 1 through 90 UTC days, and explicit
purge. Shortening retention requires confirmation. Purge performs a fresh local
read, asks for confirmation and requires the same source epoch. Desktop controls
apply only to the local computer; remote CLI reads, remote views and Android
are read-only.

Disabling preserves retained aggregates. Toggling collection closes pending
intervals and usage baselines, establishes a history boundary and changes the
source epoch, so an offline/disabled interval is never counted as work. Purge
removes local agent aggregates, deduplication records, cursors, baselines and
pending intervals, changes the source epoch and reports `history_purged`. It
preserves the collection setting. It does not purge speech, native input receipts,
conversations or any other computer's history. Native no-replay receipts remain
outside analytics.

| Bound | Implemented limit |
| --- | --- |
| Event/dedup metadata admission and retention | 14 days, up to the greater of 200,000 or twice the enabled detail row allowance |
| Daily aggregates | Default 90 UTC days; configurable 1–90 |
| Pending intervals, usage epochs and native cursors | 10,000 each. Usage epochs can grow to the enabled detail row allowance when larger |
| Pending interval lifetime | At most 24 hours before expiry |
| SQLite database pages | Up to 294,912 pages of 4 KiB (1,152 MiB) including shared metadata and detail. No preallocation. Rollback journals need separate transaction space |
| Native extraction per invocation | Up to 64 KiB for the Codex header, 64 KiB of observations plus one boundary byte, 64 records and a 50 ms processing deadline |
| Summary request | 4 KiB JSON, inclusive range of 1–90 UTC days |
| Summary response | Fewer than 1 MiB, at most 1,080 daily buckets |

Native observers use nonblocking SQLite writes. The extraction deadline does
not bound OS file I/O or guarantee end-to-end hook latency. A first observation
starts near the tail rather than backfilling an entire transcript; bounded skips,
replacement files and interrupted coverage are explicit gaps.

Expiry uses indexed timestamps and capped background deletion batches, including
while collection is disabled. Expired daily buckets are excluded from reads
immediately even if physical cleanup awaits the worker. Event, usage and cursor
cleanup removes at most 1,000 expired rows per table per pass. The event admission
window is no longer than the deduplication lifetime, so old native replay cannot
become a new event after its tombstone expires. Events before a collection/purge
boundary or more than five minutes in the future are rejected. Quota exhaustion
does not silently evict recent deduplication identities to admit more events.

Daily queries use the `(day, provider, producer)` primary key and a hard row
limit. A single read transaction pins metadata and buckets to one source
revision. UI pagination is over that bounded snapshot, so incoming events do
not reorder an already displayed page; refreshing replaces the snapshot.

## Desktop token usage

Open **Analytics** in the sidebar (Ctrl+6 or ⌘6). **Tokens** starts with
the last 24 hours across all observed profiles on this computer. Choose a
configured machine or **All configured computers** to include SSH peers.
**Accounts > Token usage** selects the profile and its computer for one
visit. Changing the computer resets the token filters. Missing labels use
the selected catalogs without launching quota checks.

**Activity**, **Reliability** and **Voice** use the same computer selector
and daily UTC reports. The date popup supports 7, 30 and 90 days or a custom
range. The provider selector narrows the daily rows. The headline totals
remain scoped to the computers and dates. Select a daily row for grouped
metrics and sampled durations. Voice shows one card per processing computer
with requests, timing and any reported errors. Cards omit missing counters
and retain reported zeros. Open **Coverage** (**Agent coverage** on Voice)
for gaps, sample counts and last-known agent results. The voice and agent
reads can have different freshness. Use the document icon to review the
aggregate diagnostic export before saving.

Analytics centers the report at 1,200 px by default and fits narrower windows.
Drag either edge to resize it, or double-click the edge to reset it.
**Settings > Appearance > Analytics width** controls the saved width (720–2,400 px)
and full-width mode independently of Overview.

On first installed desktop startup a background task enables daily counters
and detail together. An existing daily-only installation with collection on
keeps its retention and gains token detail. An explicit daily opt-out or
any saved detail policy takes precedence. Development bundles, replays,
remote requests and mobile clients never set these defaults. Collection
starts at the new boundary. Old transcripts and daily totals are not imported.

Use **Settings > Storage > Collect token usage by profile and session** for
detail and **Settings > Storage > Analytics > Collect content-free agent
analytics** for the master switch. Turning the master switch off disables
both. To resume detail after that, enable the master switch first.

The detailed view measures observed usage and can differ from provider billing.
A Codex
cumulative counter starts with a baseline. Each valid increase belongs to
the later timestamp. Missing or inconsistent cache splits go to Unclassified.
Claude message updates contribute only increments for their request. Input
excludes cache reads and writes. Reasoning is included in Output. A dash
means unavailable. Partial coverage is always visible. The info panel shows
the first and last retained observations, known reasoning coverage and the
unassigned amount. A skipped line, large attachment, interrupted baseline,
unsupported provider or missed hook can leave gaps.

| Additional source | Token observation |
| --- | --- |
| Kimi | Main wire usage records only. Mirrored step and message metadata are ignored. |
| Antigravity | Model planner responses with a step index and timestamp. Cache writes are unavailable. |
| Qwen Code | Matching assistant UUID and session, with native usage metadata. Prompt includes cached tokens. Only a consistent split identifies reasoning. |
| DeepSeek | Session token projections already received in a listing or inspection. |
| OpenCode | Session counters, with disjoint output and reasoning added once. |
| Hermes | The exact hook-bound session's input, output and cache counters in a compatible local SQLite session table. |

DeepSeek, OpenCode and Hermes start with a cumulative baseline. Increases
belong to the later observation. Missing or decreasing totals cannot start
a charge. DeepSeek and OpenCode reuse recent snapshots (within five minutes)
through a nonblocking 128-item queue. Overload, short-lived processes and
incompatible native versions can leave gaps. No extra provider calls are
made to complete the report. Shell sessions have no native token counter.
Activity, quota percentages and context size do not imply spend.
The daily schema retains its existing provider vocabulary. Antigravity,
Qwen Code and Hermes report under `other` there and separately in Tokens.

Use local time (the system zone) or UTC. The calendar follows the Zerus
language. Pick the first and last day in the same panel, or type dates as
`YYYY-MM-DD`. To edit one endpoint, focus its field. Down Arrow moves into
the calendar. Arrow keys move by day or week, Page Up and Page Down by month
(hold Shift for years). Enter selects a day. **Apply range** commits the
selection and Escape discards it. One to three calendar
days open **By hour**. Switch to **By day** above the chart to compare daily
totals for the same dates and filters. Longer ranges open by day. The rolling
**24 hours** preset always shows 24 one-hour intervals. Select a day for
its hours, or an hour to filter totals. Select an account for its sessions
and a session for its account split. The category ring keeps the unfiltered
denominator for category percentages. A filter includes any checked value
within one dimension and must match all constrained dimensions. Table search
and paging affect only the visible rows. Back restores the previous scope.

The chart offers **Machines** when at least two distinct computers contribute
tokens in the selected range and filters. Select a computer in the legend
to see its sessions. Focusing one hour keeps the computers and colors of
the full chart. Narrowing the report to one computer returns the chart to
**Categories** if it was grouped by computer.

Attribution identifies a local profile. It cannot verify a billing identity.
For tracked agents launched without an explicit profile or home override,
Zerus uses the native profile recorded implicitly at launch. It never uses
the current catalog default to infer a profile. This rule excludes model
servers and gateways. **Unassigned** includes usage without a known profile
and deltas across a detected profile switch. Historical readings keep their
original attribution.
Reusing one profile for another login does not separate those logins.

The desktop token report matches profiles in the selected computer catalogs
without waiting for a quota check. A matched profile shows its email when
available, then its catalog name or profile ID. Hover for the profile,
provider, computer and known sign-in method. An unmatched profile shows
the provider and a short pseudonym. The current subscription key cannot
identify a historical reading.

Right-click an account in the chart legend or table and choose **Set display
name…** to give it a local name. **Reset** restores the automatic label.
Search accepts either name. The last 256 custom names are desktop preferences
keyed by the source computer and profile pseudonym. They stay on the viewing
computer and leave profiles, totals, filters and stored facts unchanged.
Clearing detail on the source detaches its old names from future readings.

Model IDs retain the reported
version when an eligible native record supplies it. Unknown versions stay
unknown. Detail uses per-installation salted hashes with separate domains for
profiles and conversations. Clearing detail rotates the salt. Schema 1,
mobile, SSH summaries and exported diagnostics never include these links.

The optional extension shares the local ledger's transaction and hard page
limit. It uses no additional session watcher. Native hooks record incremental
facts and their cursor together. A backlog over 256 KiB with detail enabled
restarts at the tail with a coverage gap and a new detail baseline. The
detail budget accepts whole numbers from 1 to 1,024 MiB (default 64).
Each observation costs 1 KiB against this logical allowance, including an
index reserve. This gives 1,024 through 1,048,576 rows subject to the
separate ledger and admission limits above.
Database size includes daily data, indexes, metadata and reusable SQLite
pages. Expiry is 1–30 days, initially 14 or the shorter daily retention.
A shortened policy discards older detail on confirmation. Clearing detail
preserves daily counters. Purging private analytics removes both. Turning
collection off stops detail and preserves retained history until expiry.
The separate downloaded-files policy in Storage keeps its existing protections.

Only the desktop's local CLI channel uses `hgs analytics --json --token-usage`.
Check for that exact help marker first. The UI can request `status`, `read`,
`configure` and `clear`. Changes need the reviewed epoch and confirmation.
The native startup task additionally requires the `usage-defaults-v1`
marker for its idempotent `initialize` action. A single write transaction
checks for prior choices and sets defaults only when eligible.
Read windows use inclusive `from` and exclusive `until` Unix milliseconds.
The CLI reads the time index in pages of 1,024 observations under 1 MiB.
A cursor pins an insertion ceiling, policy epoch, retention floor and
eviction counter for up to one minute. New observations wait for refresh.
An eviction or a policy change invalidates the cursor.

The desktop reads token charts via `hgs [@host] analytics --json --token-report`
after probing for `token-report-v1`. Remote forwarding enforces `--read-only`
and requires the owner's stable machine UUID. Only `action: read` is allowed.
Supply 2–33 increasing Unix millisecond boundaries in `bins` including both
endpoints. For longer hourly charts, the client requests adjacent half-open
windows and admits a computer only after all windows succeed. Switching to
daily totals reuses the loaded hours. Each owner scans at most 8,192 facts per page plus lookahead and
returns at most 1,024 groups under 1 MiB. The cursor expires after five
minutes. Group keys are bin start, provider, hashed session and profile, and
model. Counts are Input, Output, Cache read, Cache write, reasoning,
unclassified input and Output with known reasoning. This dedicated read
includes the installation salt to match catalog labels. Treat these
pseudonyms as linkable on that machine. No raw session or profile identifiers,
transcripts or labels are part of the report.

The open report reads up to 32 routes sequentially with a one-minute
scheduling budget and one in-flight request per local or remote lane.
A Web Worker admits only complete sources, deduplicates by computer UUID
and scopes session and profile keys to their computer. Unavailable, duplicate
and oversized sources are marked in Coverage. A view keeps at most 131,072
group rows across all machines. Narrow the period or select one computer
if it exceeds that bound. The worker returns 20 table rows and eight picker
options at a time and releases the snapshot on close.

### Forecasts and weekly navigation

Daily charts longer than seven days shade alternating calendar weeks from
Monday through Sunday in the report time zone. Hover or focus a week label
for its recorded total. Select it to open the visible part of that week,
then select a day for its hours. **Back** restores the previous report.
The detail range still spans at most 30 days.

For periods ending today, the token estimate uses the chart's filtered bins.
Focusing an hour narrows the breakdown and leaves the chart in context.
The rolling 24-hour view repeats the last 24 hours. An hourly calendar view
or a single day projects today's pace to the next midnight once two hours
have elapsed. Longer daily views forecast the next seven calendar days
from up to 21 complete days in the selected range. A weekday or weekend
estimate uses its own group mean when at least two such days are available,
otherwise the overall mean. Covered days with zero recorded tokens count.
The weekly forecast needs three complete days and some measured usage.
The calculation excludes days cut by collection, eviction or retention
and skips projections for disabled or unavailable sources and incomplete
fleet reads. The estimate sits beside the chart interval. Select the seven-day
estimate to toggle dashed future bars. They never enter recorded totals.

**Account limits** sits between the chart and **Breakdown**. Each account
has one row. An exhausted window comes first, then the earliest predicted
exhaustion. A healthy account shows its weekly budget when available.
Expand the account to see its other windows. **At risk** and the account
or provider search only filter this panel. Search covers all matching
accounts, with up to 40 rendered per page. The header counts accounts
without recent readings separately. The chart shows a reset marker only
for one eligible account with an unambiguous weekly reset timestamp.

The allowance uses the provider's full account limit. Project, model and
session filters select relevant profiles but cannot divide the subscription.
The marker on the pace bar is the remaining quota percentage
divided by the days to reset, capped at the entire remainder for the last
day. Short windows only show the remaining allowance. Average usage since
the window began estimates demand at reset, which can exceed 100%, and
when the limit would run out. The first 8% of a window is too early to
extrapolate. Percentages have no assumed conversion to tokens or money.

Analytics reuses the Accounts cache and accepts only readings under six
minutes old with a known window and future reset. Only **Refresh all account
limits** requests provider checks. The report worker matches numeric slots
to filtered rows. Account readings stay in memory on the desktop and
forecasts require no extra history scans or writes.

## CLI and mobile read contracts

First probe the selected executable's help for `hgs [@host] analytics --json`.
Older executables may interpret an unknown command as a session launch. The
command reads one JSON object from stdin and returns one schema-1 summary:

```sh
hgs analytics --json <<'JSON'
{"schema":1,"action":"summary","from":"2026-10-01","through":"2026-10-07"}
JSON
```

`hgs @configured-peer analytics --json` uses the same summary request over the
existing authorized SSH route. This schema-1 route only returns summaries.
Configure and purge requests are rejected before accessing analytics state. Dates
must be canonical `YYYY-MM-DD`, from year 0001 onward. `through` is inclusive.
Reversed or over-90-day ranges, unknown fields, unknown actions and unsupported
schemas are rejected. There is no raw event-list endpoint or arbitrary grouping
expression.

Explicit local CLI configuration requires the epoch from a fresh summary:

```json
{"schema":1,"action":"configure","expected_epoch":"00000000-0000-0000-0000-000000000000","enabled":true,"retention_days":90}
```

The nil epoch in this example is valid only for the initial empty store; use the
actual returned epoch for an existing store. Both settings are required.
Configuration changes rotate the epoch. A local purge request has exactly these
fields, with `expected_epoch` replaced by the current summary's value:

```json
{"schema":1,"action":"purge","expected_epoch":"11111111-1111-4111-8111-111111111111","confirm":true}
```

A stale epoch rejects the mutation. Unknown delivery of a change requires a new
read and review, not automatic replay. Configure/purge replies contain a summary
for the latest 30 UTC days; summary requests always use their explicit range.

Mobile uses the existing authorized `/v1/requests` envelope with a computer
target, `session: ""`, `operation: "analytics_read"`, and exactly this payload:

```json
{"schema":1,"from":"2026-10-01","through":"2026-10-07"}
```

Both the gateway and selected computer must advertise `analytics_read`. The
connector supplies `action: "summary"`, retains the existing one-hop routing
boundary, bounds output and verifies machine/range identity. The mobile operation
does not accept configure/purge or a session target. Android additionally checks
request/receipt identity and parses the response off the UI thread. Neither
analytics transport nor views alter notifications or read marks.

## Summary schema and measures

| Field | Contract |
| --- | --- |
| `schema`, `source` | `1`, `"agent"` |
| `machine_id` | Canonical non-nil computer UUID |
| `source_epoch`, `revision` | Canonical UUID and nonnegative revision; replace a source snapshot on reset |
| `generated_at` | Numeric Unix seconds, including fractional seconds |
| `range` | Exact requested `from` and `through` dates |
| `collection` | Boolean `enabled`, `event_retention_days: 14`, `retention_days: 1..90` |
| `coverage` | Nullable Unix-second `start`/`end`, fixed gap/unsupported codes, `partial`, and optional per-provider coverage |
| `unresolved_waits` | Optional `{observed: integer, complete: false}` for retained waits observed within the latest 24 hours; not a complete live-session count or a total for the selected historical range |
| `buckets` | Daily rows ordered by `date`, `provider`, `producer` |

An absent store returns nil `source_epoch`, revision zero, collection disabled,
null coverage bounds, no buckets and all measures unsupported. An empty bucket
set or absent counter does not prove zero activity. Coverage bounds record first
and last accepted observations, not a guarantee of continuous coverage within the
requested range. The current adapters always report partial coverage. A
per-provider `supported` entry means at least one qualifying observation exists;
it does not promise every event, producer or token component is available.

Bucket dimensions are UTC date; provider `codex`, `claude`, `kimi`, `dsh`,
`opencode` or `other`; and producer `main` or `child`. Counters are optional
nonnegative exact JSON integers, bounded by 9,007,199,254,740,991:

| Family | Counter keys |
| --- | --- |
| Turns | `turn_started`, `turn_completed`, `turn_interrupted` |
| Known duration | `work_ms`, `approval_wait_ms`, `input_wait_ms` |
| Matched waits | `approval_requested`, `approval_resolved`, `input_requested`, `input_resolved` |
| Delivery | `delivery_submitted`, `delivery_failed`, `delivery_uncertain` |
| Recovery | `recovery_attempt`, `recovery_succeeded`, `recovery_exhausted` |
| Failures | `failure_authentication`, `failure_rate_limit`, `failure_quota`, `failure_policy`, `failure_network`, `failure_service`, `failure_unknown` |
| Usage | `input_tokens`, `output_tokens`, `cache_tokens`, `reasoning_tokens` |

`histograms.work_ms`, when present, contains `version: 1`, millisecond
`bounds: [100,1000,10000,60000,600000]`, six `counts`, `count`, and `sum`.
The final bin is overflow; counts sum to `count`. Whole interval samples belong
to the completion day while duration totals split across UTC midnight. Clients
may merge matching histograms or show means; they do not average machine
percentiles or invent percentiles from duration totals.

Fixed gap codes are `collection_disabled`, `history_purged`, `retention_boundary`,
`quota_exhausted`, `observation_gap`, `clock_discontinuity`, `missing_identity`
and `unsupported_provider`. Measure codes are `turns`, `work_ms`,
`approval_wait_ms`, `input_wait_ms`, `delivery`, `recovery`, `failures`, `tokens`,
`cost` and `background_jobs`. Clients present unrecognized coverage codes as
generic unknown information without echoing arbitrary server text.

## Accuracy and current adapter limits

Durations require matching correlation identity and monotonic clock generation
within the same native run/process lifetime. Codex live boundaries additionally
require an exact `turn_id` shared by the validated main hook and native record;
matching a hook name and nearby timestamp alone is insufficient. Historical
records discovered together do not establish elapsed work. A clock discontinuity, missing boundary
or expired interval yields unknown duration. A recorded approval/input wait
invalidates the overlapping work interval until work-resumption proof is
available, avoiding counting waiting time as work. Durations exceeding a day or
whose wall and monotonic elapsed times disagree by more than five seconds are
discarded. Monotonic observations are currently available on Unix; other platforms
can retain supported counts without manufacturing duration.

| Source | Implemented coverage and limitation |
| --- | --- |
| Codex native records | Partial main-producer turn lifecycle and conversation cumulative usage. Work duration requires the same exact turn ID in validated main hooks and native records, plus live process generation and matching monotonic boundaries. Current hooks can omit that ID, so work duration is largely unsupported unless this proof is present. Initial usage establishes a baseline; it does not backfill prior consumption. |
| Claude native records | Partial main-producer assistant end-turn counts and per-request usage. No complete native start/interruption or work-duration coverage is claimed. Request identity deduplicates repeated usage observations. |
| Native children | Codex/Claude native extraction does not collect child turns or usage. The schema can represent `child`, but its presence is not evidence of complete child coverage. |
| Kimi and hook waits | Only reviewed hooks with exact event/turn/tool identity and durable source timestamp qualify. Kimi queued `UserPromptSubmit` is not a turn start. Approval/input waits are largely unsupported in current native hooks when IDs or timestamps are absent. `QuestionAnswered` can use its durable numeric receipt time; a matching request is still required. |
| Other provider lifecycle | Token evidence from provider snapshots does not establish lifecycle or duration support. Independently supported delivery/recovery observations remain distinguishable. |
| Delivery | Current integration records terminal input receipt outcomes. It is not a count of every native or mobile protocol submission; schema support for `delivery_failed` does not establish a wired producer for every failure path. |
| Recovery | Durable recovery-worker transition identity, attempt number and timestamp establish attempts/success/exhaustion. Reason text is ignored. |

Cumulative token observations become deltas only within the exact native scope
and counter epoch. Counter resets, retired epochs and delayed observations cannot
revive already counted totals. Unknown token components stay absent. Cache tokens
are a component of usage, not an additional charge to add to input/output totals.
Account quota percentages are not token counters. No adapter infers monetary
cost, user activity, background jobs or work from process existence, CPU usage,
session status or text. Failures use fixed native error categories, never keyword
matching in prose. `cost` and `background_jobs` remain explicitly unsupported.

## Fleet views and diagnostics

Desktop **Analytics** reads the local computer and configured
SSH peers. It offers UTC dates, computer/provider selection, daily rows in
50-row pages, known durations, typed failures and supported token values. Android
**Settings > Computer analytics**, before About, offers 7/30/90-day UTC ranges,
computer/provider/producer filters and a bounded lazy daily list. Both perform
I/O and parsing off the UI thread and keep bounded in-memory snapshots. Desktop
reads at most 32 configured routes sequentially. Android reads at most 32 unique
computers and three routes per computer, with two computers in flight. Omitted,
unavailable, unsupported and stale coverage is visible.

Both views pool compatible work histograms after computer deduplication. Android
does so for both
the selected overview and daily/provider rows. It adds each fixed bin, sample
count and duration sum, then derives the weighted mean from the combined sum
and count. Reported samples are explicitly partial; absent histograms do not add
zero-duration samples. A sum beyond the safe integer bound makes that projection
unavailable instead of wrapping or displaying a fabricated mean.

Fleet totals select one whole snapshot per stable computer UUID and source.
Repeated reads and multiple routes never add the same buckets twice. Within an
epoch, lower revisions cannot replace newer ones. A different epoch requires a
newer generation time; equal-time ambiguous resets are rejected. Accepted resets
replace all prior buckets, including an empty post-purge summary. Clients retain
up to 64 retired epochs per computer in memory and reject delayed replies from
those epochs even if their generation timestamp is newer. At that bound they
refuse further replacement rather than evict a tombstone. These guards last for
the view/cache lifetime, not across application restarts.

Last-known values retain their age and partial status. Desktop excludes stale
replies from current totals. Android labels its totals as known values including
explicitly marked last-known replies, and shows the current-reply count alongside
each computer's age. Neither presentation claims a complete fleet.
Changing the date range discards incompatible cached buckets. Raw responses,
remote stderr and arbitrary provider fields are not used as display or export
text. No background analytics upload is added.

Diagnostics require an explicit review followed by export/share. Desktop previews
allowlisted aggregate values with computer ordinals before saving a local JSON
file. Android previews a smaller health summary: build code, requested dates,
read states, bucket counts, collection/coverage flags and fixed codes. Android's
diagnostic excludes usage values as well as computer identities. Neither export
contains logs, transcripts, account details, native IDs or private configuration.
Android's existing Firebase Usage analytics and crash-reporting switches remain
independent; this view and export do not upload through Firebase.

## Separate speech statistics

The optional speech service maintains a daily aggregate table in its private
SQLite database. `hgs speech --json` with `{"action":"stats"}` returns schema 1,
`enabled`, `retention_days: 90`, daily rows and totals. The native response groups
by UTC day and configured profile ID. Analytics views discard profile IDs,
combine allowed numeric fields and filter to the selected UTC range.

| Field | Meaning |
| --- | --- |
| `submitted` | Accepted unique inference jobs |
| `completed`, `failed`, `cancelled`, `uncertain` | Jobs reaching each terminal state |
| `audio_ms` | Audio duration accepted for processing |
| `queue_ms` | Recorded wait before processing |
| `processing_ms` | Recorded processing time |
| `error_codes` | Counts by fixed error category |

Counters change transactionally with job state. Repeated submissions with the
same identity and repeated status reads do not increment them. Each processing
computer's selected speech response replaces its previous snapshot. Multiple
routes to that computer are not added together, and voice jobs are never added
to agent turn totals. A phone recording and its processing on a computer are one
submitted job. Recordings cancelled before submission are absent. Incomplete
jobs can make submitted exceed terminal outcomes. Accepted audio duration and
total queue/processing time have units; these totals do not supply percentiles.

Host configuration `analytics_enabled: false` stops new speech aggregate writes;
agent collection controls do not change it. Existing rows age out within the
retention period; disabling does not erase them. Aggregates outlive the shorter
audio/transcript lifetimes. Transcript results default to 24 hours; the relay
removes completed speech status reads after 120 seconds and submitted audio when
the connector acknowledges acceptance. Durable mutation identity receipts retain
no audio. See [speech host](../services/speech/README.md).
