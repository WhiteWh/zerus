# Rust mobile connector

`zerus-mobile-connector` will replace the Python connector in
`services/mobile/zerus_mobile` (design:
`docs/superpowers/specs/2026-10-15-rust-mobile-connector-design.md`). Phones,
relays and `hgs` must not be able to tell the two apart, except in the
deliberate divergences below.

The Rust connector also implements opt-in encrypted API v2 workspaces. Settings
offers explicit Create, Join by computer invitation and Change workspace; phone
invitations are separate. Private payloads, snapshots and receipts use the shared
[encrypted workspace protocol](../../../docs/encrypted-workspaces.md), while the
relay keeps routing and bounded service metadata. Protected configurations use
independent private state and never fall back to plaintext API v1. Their native
dispatch requires the `guarded-local-v1` identity guard. Windows executes local
operations; Unix gateways also retain their verified direct SSH routes. Existing
API v1 configurations and the Python connector keep their previous contracts.

This build runs the relay runtime with the read operations and the session
mutations: it heartbeats the projected native listing, long-polls the relay,
runs `inspect`, `process_output`, `mark_read`, `history`, `catalog`, `dirs` and
`worktrees`, and the mutations of `src/mutations.rs` (send with inline
attachments, answer, interrupt, send_now, settings, the context commands with
their preflight, the DeepSeek child-send preflight, process_stop, lifecycle
operations, recovery_action and set_mobile_delivery), and the terminal,
attachment and file reads, voice, speech and speech configuration of
`src/media.rs`, `src/files.rs` and `src/speech.rs`, and the launch, directory
and worktree creations of `src/launch.rs`, and the archive pages of
`src/archives.rs` exactly as Python does, journals every outcome and uploads
it. As a one-hop gateway (`src/fleet.rs`) it discovers its direct peers
through `hgs swarm mobile-peers`, lists them in its heartbeats, sends each
peer's heartbeat and runs routed requests in that peer's context through
`hgs swarm mobile-peer`, rechecking the route at every call. Every black-box
module runs against it (`tests/ported.json`, with the operations it implements
under `rust_operations`); an unknown operation is refused with Python's
`unsupported operation` receipt. Arch packages, signed macOS bundles and new Windows portable ZIPs include
this binary; source installs build it only when requested or when updating an
existing Rust copy. Installation does not start or switch a gateway. Follow the
explicit [per-computer cutover](../../../docs/mobile-deployment.md#move-a-computer-to-the-rust-connector)
procedure; existing Python gateways remain supported until they move.

In encrypted workspaces, the local computer publishes before peer discovery.
Each successful local refresh can start one guarded inventory and a complete
route manifest. Up to four peers collect listings concurrently. Their uploads
run one at a time in completion order and recheck each binding before release.
Local refreshes continue while that batch runs. The connector waits one poll
interval after polling peers, then uses the next successful local refresh.
It never queues missed polls or sends a partial manifest that would withdraw
the other routes.

On Unix, each inventory checks the login shell, CLI and machine identity.
On compatible POSIX routes the connector can use a [single SSH command for
frequent reads](../../../docs/mobile-architecture.md#one-hop-implementation-contract).
The remote helper must first return its protocol version and the expected
machine UUID on that connection. Other calls keep the separate capability
probe. Both paths reload the enabled route and compare connection options
before sending input. The remote helper verifies the machine at dispatch.
No failed handshake retries the operation.

When both CLIs advertise `mobile-peer-catalog-v1` and the peer supports task
exchange, one guarded read collects projects, task digests and, when due,
the account catalog. The peer accepts only the fixed projections and no
input. Older peers and failed batch reads fall back to the individual calls.
Phone support for [compressed computer snapshots](../../../docs/encrypted-workspaces.md#compressed-computer-snapshots)
is negotiated independently for each encrypted reader.

With native `hooks-health-v1`, `hooks_status` reads content-free configuration and
observed-callback metadata for an exact current session/run/conversation. Unknown
native trust/effective settings remain unknown. No account-wide or repair call
is transported; CLI hook repair remains explicit and native-only. The connector's
`src/hooks.rs` is unrelated: it contains non-default black-box test seams.

With native `Mobile Git status ABI: git-status-v1`, the Rust connector also
advertises the computer-scoped `git_status` read. Its exact payload is
`{request_id,path}` with an empty session; v1 uses the existing POSIX mobile
folder contract: a leading slash, no controls and at most 4096 UTF-8 bytes.
Windows Git transport is unsupported and unqualified in this version. It invokes only
`hgs git-status --path PATH --json`, without stdin, within 25 seconds (hgs bounds
each of its Git reads to 2 seconds, 19 seconds in all). A
32 KiB whitelist projection keeps checkout/publication metadata, with absent
counts remaining absent and no file lists or remote URLs. The result is
`{schema:1,request_id,requested_path,snapshot}`: `requested_path` preserves the
original argument while the native snapshot may report a canonical path.
The read uses the existing verified one-hop route and a separate indexed
journal class within the shared read quota. Delivered terminal rows expire
after one hour; existing persisted SQL predicates and mutation tombstones stay
unchanged. The Python connector does not list or advertise this operation.

The Rust-only `send_receipt` READ requires the exact `delivery-receipt-v1`
native help line. It carries `{schema:1,request_id,intent,intent_sha256}`;
`request_id` identifies this read, never a new send. The immutable intent is
`{schema:1,computer_id,machine_id,session_id,session,provider,native_encoding,payload}`.
`payload` is the original ordinary text-only send payload, with its original
UUID, exact text and all original options. Text remains bounded to 64 KiB;
attachments must be absent or empty. The original historical name is data,
never a route to its current holder. The listed original run must still map
unambiguously to the same durable session ID.
A cold peer context refuses until its ordinary background snapshot is ready;
receipt recovery never forces a listing, reconciliation or provider RPC.

`intent_sha256` is SHA-256 of sorted-key compact ASCII-escaped canonical JSON,
without Unicode normalization or trimming. `native_digest` is a different
digest computed with the unchanged native producer encoding. `native_encoding`
freezes `python_default` for direct native stdin or `compact` for the v1 mobile
peer helper's reserialization. DeepSeek/OpenCode retain their existing compact
`[original_name,payload]` digest. The shared exact-byte vectors live in
`../vectors/send_receipt/intents.json`; CRLF is an encoding control, while the
existing send admission still refuses carriage returns.

The connector invokes the same reader through the stable closed
`hgs __state delivery receipt ORIGINAL_NAME --json` entry, within five seconds
and an 8 KiB result cap. A downgraded executable refuses that unknown operation
instead of treating a cached capability as a session launch. The reader checks
the physical machine directly without an older outer guard initializing state. It validates every returned identity and
digest, then projects body-free `submitted` proof or `unknown`. An error is a
failed read, never evidence that the original was Not sent. This read has its
own journal UUID and the shared read quota; delivered results expire after one
hour through indexed cleanup. The original uncertain mutation and native
receipt remain unchanged. v2 authenticates the same READ operation and retains
its permanent encrypted identity. Phone settlement ships separately.

With the exact native help line
`Mobile repository acquisition ABI: repository-acquisition-v1`, this Rust connector
also advertises `repository_check`, `repository_clone` and `repository_status`.
These computer-scoped operations use an empty session and
`{request_id,expected_machine_id,url,parent,name}`. Status adds `clone_request_id`
with the original native clone UUID while retaining a fresh read request ID.
Parent is an absolute POSIX path (check alone also accepts `~`); URL admission
allows SSH/HTTPS and configured SSH aliases, rejecting local/Windows paths,
remote helpers and embedded credentials. Native admission remains authoritative.

The connector always enters the native immutable-machine guard, including a
non-fleet local target, and invokes only `repository check|clone|status`. Clone
uses the exact mutation request UUID and the existing native owned-directory,
worker and encoded-receipt custody. Status verifies that original UUID and the
SHA-256 fingerprint of `[url,parent,name]`; results whitelist schema, outer/original
IDs, machine, status, canonical parent/path/name and a bounded failure detail.
The entire encoded projection, including escaping and long paths, is bounded to
16 KiB; native output has a separate 32 KiB read bound for receipt/newline overhead.
Internal staging paths and arbitrary native fields are not forwarded.
Read-only check may resolve a parent alias and reports the canonical destination.
The phone shows a changed destination and requires another explicit Clone and start
before any mutation. Clone/status require the exact confirmed canonical parent/name.

The clone wrapper has a 75-second whole-call budget; only its fixed one-hop native
route gets 80 seconds. Both remain inside the connector's 90-second stop allowance.
A timeout stops the owned wrapper, whose existing native worker cancels only its
Git operation; partial files remain. Reads have 30-second budgets. A lost/expired
relay receipt is recovered with an explicit native status read, never another clone.
The original mutation tombstone is retained. Check/status share the bounded read
quota and have separate additive indexed one-hour retention; persisted legacy
index predicates are unchanged. Python and Windows-local mobile gateways do not
offer these operations; the phone refuses acquisition on them.

The optional `clear_context` field `dismiss_prompt` is a strict Boolean. Either
value requires the distinct `clear_context_dismiss` feature, offered only for an
exact trimmed native HELP line `Mobile clear-context ABI: dismiss-prompt-v1`.
For `true`, a fresh inspect must match the exact session/run/conversation,
remain unarchived and report the actual Boolean `clear_context_dismiss: true`.
Phase or question-source hints do not grant eligibility. The original payload
reaches native unchanged; omitted ordinary clear and `compact_context` keep their
existing validation. Durable duplicate/replay handling precedes the new gate,
so capability loss never authorizes another mutation identity. Both connectors
support this additive field; it does not change native clear behavior.

With a CLI that pages archives (`archives --json` in its help), heartbeats
list live sessions only (`ls --json --local --no-archives`) plus a bounded
preview of recent archives, read again when the listing's archive revision
changes and otherwise every 300 s (15 s after a failure), and `archive_list`
serves checked pages. An archive a page, a read or `hgs archives lookup`
admitted stays admitted for an hour, bounded to 2,000; any other archive is
looked up natively before anything runs for it, and a confirmed restore or
forget revokes it. Without the marker, heartbeats keep the legacy listing with
archives and report `mobile_archive.available=false`. The runtime vectors
compare both heartbeats with Python: `heartbeat-legacy.json` and the paged
`heartbeat-snapshot` of `projections.jsonl`.

### Conditional chat inspections

An enrolled V2 phone can add `inspect_sync_v1` inside the signed and encrypted
request's `encrypted_transport` binding on a parent `inspect` read with an
empty payload. The hint contains a `known` object and a `processes` boolean.
The gateway strips the binding before native dispatch. Ordinary validation,
the bounded native read, the durable full receipt and request identity all
stay in place. The relay and native CLI need no changes.

On success the receipt may include `inspect_sync_v1.revisions`, mapping each
present message source to an opaque SHA-256 digest of its session name, session
ID, run, conversation, field name and value. The eligible fields are `events`,
`message_events`, `provider_messages`, `attachment_messages` and
`user_message_bodies`. A matching entry in `known` allows that field to be
omitted. A field absent from both result and revisions is absent now. The
phone rejects references without the matching live base. Current status,
questions, read evidence and permissions are always taken from the new result.
With `processes: false`, the result can omit `processes.items`, setting
`mobile_deferred` to true and `complete` to false inside `processes`.
The separate background work summary remains current.

For result JSON of at least 4 KiB the gateway uses level-one zlib compression
when it saves space after base64url encoding. In that case the result is
`{}` and `inspect_sync_v1.zlib` holds the compressed result inside the sealed
receipt. The phone verifies the envelope before expanding at most 1 MiB.
Earlier gateways and recovery before sealing may send the original full
receipt. Once sealed, exact retries reuse the stored ciphertext.

### Encrypted snapshot refresh

Every successful v2 heartbeat posts the route manifest and complete presence
and notification signals, including withdrawals. The connector also checks
each reader's current authorization. After an explicit successful snapshot
acknowledgement, an unchanged route and recipient can skip the full encrypted
upload until the first heartbeat at or after 30 seconds. This does not delay
new replies, questions, session changes, read state or membership changes.

For ordinary listings, only host metrics and each row's goal observation
clock are ignored when comparing the prepared packet. Every upload retains
the original values. Tiered inventory compares the exact packet, including
its retained revision. The comparison also covers the current membership,
recipient identity, reader opt-in and deadline.

The connector keeps at most 4,096 acknowledgements in memory, one per journal
snapshot slot. A failed heartbeat clears them. Withdrawal discards the
affected slots. After restart the connector publishes a full snapshot even
if it can reuse the journal's ciphertext. An unconfirmed upload invalidates
the previous acknowledgement before any retry. The relay and phone formats
are unchanged.

### Opt-in encrypted inventory

The local encrypted gateway accepts `inventory_reader` as a computer-scoped
READ with an empty session and payload `{schema:1,request_id}`. The request ID
matches the authenticated envelope and the body. The gateway records the
authenticated Phone device, key generation and opt-in time for 24 hours. An
exact replay returns the retained encrypted receipt without renewing the
opt-in. The opt-in schema first appears in the journal when a Phone opts in.
The read-only checker accepts a dormant journal or the exact inventory schema
with a first-opt-in record signed by the configured gateway and tied to the
original authenticated request in the journal. The live connector requires
the same proof before a lease can authorize tiered listing or paging. Reader
expiry and result retention leave that proof intact. Routes to peer computers
keep their existing inventory protocol.

An opted-in phone receives the existing bytes whenever the legacy heartbeat
fits, including its validated archive preview. When the current inventory
overflows, the gateway can send a tiered snapshot to that recipient. It keeps
each input, error and completed signal row full. A pending question also keeps
its row full when its notification was muted or acknowledged. Light rows carry
only `name`, `run_id`, `conversation_id`, `phase`, `activity`, `reply_id`,
`mobile_unread_reply`, `allowed_actions` and `relay_scope_id`. The remaining
full rows are chosen by recency. The tier leaves 64 KiB of the 1 MiB plaintext
budget in reserve. `snapshot.inventory` is `{schema:1,revision,total,full,light}`
and counts only current sessions.

`inventory_rows` is a computer-scoped READ with payload
`{schema:1,request_id,revision,after}`. Pass null for the first cursor and the
previous result's `next_after` thereafter. It reads the retained snapshot's
original full rows for the light identities, in lexical scope ID order. A result
contains `{schema:1,revision,rows,next_after}` and is limited to 64 rows and
256 KiB. Null `next_after` means the page is final. A row that cannot fit a
page produces a refusal when reached. Reads retain the existing authenticated
request ID and encrypted journal replay contract.

The fail-closed rules are:

1. Signal rows and light rows together over the cap, or a listing beyond the retained bound: `Failure::Retry`, as today.
2. A phone without a live opt-in never receives a partial row.
3. A page for another revision returns no rows. A connector that has just restarted answers unavailable until its next listing.
4. An old connector answers `unsupported operation`. A journal written by the current build must replay unchanged.
5. A new phone that meets a row without `inventory` treats it as today's complete row. For a light row it shows "details not loaded" and invents nothing.

The retained listing is in memory and bounded at 32 MiB. A revision refusal
includes the current revision when one is available. The approved old-connector
equivalence covers the exact `unsupported operation` and
`Encrypted request class does not match the native operation` refusals for these
READs. Manifest presence is the primary indication. Future phone clients use a
bounded record tied to that connector build to suppress further opt-ins after
the documented refusals. Authentication, revision, journal and transport errors
retain their own meanings.

Encrypted computer packets keep the existing 1 MiB plaintext limit. After all
scope and task advertisements are encoded, a validated paged-archive preview
may retain a shorter prefix of recent archives to fit that packet. Its
`mobile_archive.loaded` and `partial` describe the prefix actually sent;
`available` and `total` stay unchanged. Archive browsing still uses the same
checked `archive_list` pages, even when no preview row fits. Current session
rows, their order and facts, and project/account/capability catalogs stay exact.
An already fitting packet is byte-for-byte unchanged. Unknown preview metadata,
ambiguous archive identities, legacy unpaged archives, or a packet whose current
rows and required metadata alone exceed the limit still refuse as before.
This preview budget is not a paged transport for an oversized current inventory.

## Build and test

```sh
cd services/mobile/connector
cargo +1.100.1 fmt --check
cargo +1.100.1 clippy --locked --all-targets -- -D warnings
cargo +1.100.1 test --locked
```

The unit and integration tests replay the golden vectors in
`services/mobile/vectors` (`config.jsonl`, `identities.json`,
`request_hash.jsonl`, `operations.json`, `journal_traces.jsonl`,
`journal_expect.json` and the journal fixtures; `tests/runtime_vectors.rs`
adds `validation/*.jsonl`, `projections.jsonl`, `sizes.jsonl` and
`receipts.json` for the runtime) and drive the built binary.
`tests/handoff.rs` also runs the Python `Journal` and `hgs status` against the
same state directory; it needs two variables, and fails without them when
`CI=true`:

| Variable | Meaning |
|---|---|
| `ZERUS_CONNECTOR_TEST_PYTHON` | A Python 3.11+ interpreter with aiohttp, for example the venv of `pip install ./services/mobile`. The tests add `services/mobile` to its `PYTHONPATH`. |
| `ZERUS_CONNECTOR_TEST_HGS` | A built `hgs`, such as `target/debug/hgs` after `cargo +1.100.1 build --locked --bin hgs`. |

The black-box suites (`services/mobile/tests/BLACKBOX.md`) run against a
build with the test seams:

```sh
cargo +1.100.1 build --locked --features test-hooks
ZERUS_CONNECTOR_COMMAND=$PWD/target/debug/zerus-mobile-connector \
  python -m unittest discover -s ../tests -p 'test_bb_*.py' -v
```

`cargo test` rebuilds that binary without the feature, so build it again
after testing. Only the modules listed in `services/mobile/tests/ported.json`
run then; that is every black-box module except the harness self-test, which
runs in every mode.

The parity gate (design slice C7) adds three parts, all in CI's connector job
(`BLACKBOX.md` has the details):

- **Differential traces.** Both suite runs set `ZERUS_CONNECTOR_TRACE_DIR`,
  and `python3 ../tests/differential.py compare PYTHON_DIR RUST_DIR` fails on
  any difference in native argv, parsed stdin, environment keys, relay uploads,
  heartbeats and final journal rows that `differential-allowlist.json` does
  not attribute to one of the divergences below.
- **Journal handoffs.** `test_bb_handoff` passes one state directory from
  Python to Rust and back under SIGKILLed mutations, replays, conflicting
  redeliveries, tombstones, the outbox and foreign bindings, against this
  tree's Python and each rollback baseline in
  `services/mobile/tests/rollback-baselines.json`.
- **Soak.** `ZERUS_CONNECTOR_SOAK_SECONDS=300` runs `test_bb_soak`: Terminal
  screens at four a second with `poll_interval` 1 must leave resident memory
  and open descriptors flat. `test_bb_check.py` runs only in that mode: it reads the journal of a
running Python connector with `--check`. `test_bb_runtime.py` holds the
runtime's own contracts (TLS roots, proxy variables, redirects, output caps,
stop signals and divergences a, b, g and h) with reads as the vehicle.

### Test seams

The non-default `test-hooks` feature compiles two settings in; without it
the variable names are not even in the binary, which CI checks on every
build, and packages never enable it.

| Variable | Meaning |
|---|---|
| `ZERUS_CONNECTOR_TEST_NATIVE_TIMEOUT` | The default native timeout in seconds, Python's 45 s otherwise. Calls with their own budget (2, 3, 5, 25 s) keep it. |
| `ZERUS_CONNECTOR_TEST_CLOCK_SCALE` | Divides the spacing between attempts of a result the relay refuses (30 s, divergence b) and the wait before a relay that refused the gateway gets the manifest again (300 s, divergence d). |

## Command line

```
zerus-mobile-connector --config PATH [--allow-insecure-localhost]
zerus-mobile-connector --check [--json] --config PATH [--allow-insecure-localhost]
zerus-mobile-connector --version
```

`--config=PATH` also works and a repeated option keeps its last value, as with
Python's argparse. A usage error exits 2. A refused start logs only
`ERROR: Connector could not start; verify private configuration and journal
availability` and exits 1: the reason can name private paths, so `--check`
reports it instead.

### `--check`

A read-only report for a cutover or a support question. It creates and
modifies nothing, even beside a running connector: it reads the
configuration, inspects the state directory and its files with `lstat`, probes
`connector.lock` with the shared lock `hgs status` uses (only when the file
exists), and reads the journal in one short read-only transaction, never with
`integrity_check` or `quick_check`. A hot rollback journal is reported, not
recovered; while a connector holds the lock, a journal that looks hot belongs
to its write in progress, and the check reports `busy` instead. The Python
connector's 5 s busy timeout never expires because of a check, which holds its
read lock for milliseconds.

The report covers the configuration (validity, the first refusal and every
divergence finding below), the effective values, the state directory and
files, the lock (`absent`, `free`, or `held` while a connector runs), and the
journal: whether its binding matches the configuration, the schema (`current`,
or `legacy` with the steps the next start takes), unexpected objects, and row
counts by state and delivery, including the `running` rows a drain waits for.
`--json` prints the same report as a JSON object. The exit status is 0 when the
connector would accept the configuration and journal, otherwise 1. The report
names local paths and the relay URL but never the node token; keep raw output
local.

## Runtime

One tokio `current_thread` runtime runs two loops, as Python's two tasks do:

- **Heartbeat**, every `poll_interval` (backing off to 60 s after a failure):
  `hgs ls --json --local` with `peers` and `ended_launches` removed,
  `desktop_presence` sent beside the snapshot as `presence` (dropped for 300 s
  after a relay refuses the field), `process_work.sampled_at` removed, plus
  `mobile_projects` (`swarm get` every 15 s, kept stale after a failure),
  `mobile_accounts` (`account ls` every 30 s and one background `account
  inspect` at a time, each account at most every 300 s), `mobile_attention`
  on live tracked Codex sessions and `mobile_capabilities`.
  Every other listing key is forwarded, as Python forwards it;
  `test_bb_heartbeat` fails on any key nobody reviewed. A heartbeat beyond the
  relay's 1 MiB or JSON limits is not sent. On a computer whose `hgs --help`
  shows `Event stream ABI: watch-v1` and paged archives, the main connector
  follows one `hgs watch --json` (`watch_listing.rs`) and takes the listing
  from its catalog rows and `catalog.meta`, composed as
  `ls --json --local --no-archives` prints them, while the stream is live
  (a frame within 30 s). Presence durations age from the last metadata frame,
  independently of stream heartbeats and session deltas. Presence is omitted
  when missing or malformed, or when metadata is older than 120 s; the other
  live listing fields remain available. This does not change the relay's historical last-activity
  timer for `away_N`. Before then, after the stream ends (restarted after
  5, 15 and 60 s, then every 5 minutes), for peers and for requests routed to
  this computer, it runs `ls` as before. Windows hosts keep `ls`.
- **Encrypted local snapshots** use a fresh guarded listing even when watch
  is available. On Linux and macOS with paged archives and the exact
  `Mobile listing ABI: guarded-snapshot-v1` help line, the connector reads
  `mobile identity` on first use and runs
  `hgs --expect-machine UUID ls --json --local --no-archives --mobile-snapshot`.
  Each call verifies the UUID and must return it in `guarded_snapshot_v1`.
  A failed observation triggers a fresh identity check. A changed machine
  stops the connector generation. Older CLIs keep the separate identity read.
  The listing skips ended-launch evidence and may include `mobile_attention_v1`
  from the current question index. Each complete set has at most 64 items
  containing only question ID and hash (1–256 bytes each) and an optional
  true flag. An empty set clears cached cards. Missing or invalid sets, peers
  and older CLIs use the rotating fallback of up to two inspections per
  heartbeat. Both versioned fields stay local. Answer checks are unchanged.
- **Requests**: upload undelivered receipts, then long-poll
  (`wait=1` until the first capability probe, else 25) and run each claimed
  request in claim order, then upload again. The probe reads `hgs --help`
  (3 s) at most every 300 s with Python's frozen marker table.

The relay client is hyper over HTTP/1.1 with rustls (ring) and the system
roots: `SSL_CERT_FILE` and `SSL_CERT_DIR` when set, otherwise the platform
store (the Keychain on macOS). It ignores proxy variables, never follows a
redirect, sends `Content-Type: application/json` and a `Content-Length` with
every POST and no `Content-Encoding`, gives each call 35 s, and caps answers at
8 MiB (polls at 30,412,800 bytes). Without a usable root every HTTPS call fails
as an unavailable relay, after one warning; nothing falls back.

Native calls run `hgs_path` (PATH lookup) with the connector's environment
minus the calling agent's 23 identity keys, stdin always a pipe with the JSON
payload, stdout and stderr each capped at 8 MiB (stderr is read and
discarded; either one over the cap fails the call), and Python's exit-status
and JSON rules. A timeout kills only the direct child and drains its pipes for
0.5 s. On macOS one gate serialises spawning, whose pipes become close-on-exec
only after creation; Linux needs none.

SIGTERM and SIGINT stop claiming and end the heartbeat; the request in
progress finishes its native call within that call's own timeout (the longest
is 45 s, below systemd's 90 s stop timeout), no further native call starts,
its outcome is journaled and the process exits 0. A second signal exits at
once (status 128 plus the signal) without touching the child, leaving its row
`running` for restart recovery. A journal failure stops the connector with
status 1, as it stops Python's.

Video messages add `voice_video` only when native help contains `voice-video-v1`
and the ordinary voice ABI. The optional bounded MP4 travels with derived PCM
in the same `voice_submit`, under its existing durable UUID. Old native binaries
refuse video before invocation; a mismatched video acknowledgement remains
uncertain. `test_bb_voice` exercises the same media/replay contract against both
connector implementations. See [voice and video messages](../../../docs/voice-messages.md).

The phone's task exchange is this connector's own addition, which the Python
connector never offers
(`docs/superpowers/specs/2026-10-18-task-replication-loro-design.md`, "Phone").
When native help names `hgs task exchange|digests --json`, `task_exchange` is
advertised, for a peer as well when its hgs names it. The request, checked
with the relay's own payload rules, runs `hgs task exchange --json` (30 s) with
its payload on stdin on the machine the route names; its delivered receipt
leaves the journal after two minutes as a short read (`TASK_READ_SQL`, beside
the frozen Python predicates, so the journal schema is unchanged; the prune
finds them through `journal_operation`, never by walking delivered mutation
tombstones). hgs answers a refusal on stdout with a failing exit status, and
its reason becomes the receipt's error. With an initialized swarm catalog every
15 s, `hgs task digests --json` (5 s) adds each project's `tasks_digest`. A
project without one in a heartbeat is unknown this time (another command held
it, or the read failed), not empty. After a rollback
to Python only the exchanges of the last two minutes stay in the journal, as
Python's mutation tombstones. `tests/task_exchange.rs` and
`test_bb_task_exchange` pin it.

When native help also names `hgs task mobile-send|mobile-cancel|mobile-done
--json`, the connector offers the phone's Send now (`task_send`), Cancel
(`task_cancel`) and Done list (`task_done`), each with its payload on stdin on
the machine the route names. Send now and Cancel are mutations: the journal
runs each identity once, hgs's JSON refusal before anything happened fails the
receipt with its reason, and any other outcome once the call began (a prompt
sent but not recorded, a crash, a timeout) is uncertain. `task_done` is a short
read like the exchange (`TASK_READ_SQL`).

The additional exact help line `Mobile task identity ABI: task-session-identity-v2`
advertises `task_session_identity_v2` only when those native task operations are
available. Action-request schema 2 adds the required nonempty opaque `session_id`
to `task_send`; the CLI passes it unchanged to the existing `--session-id` guard.
For `task_done`, schema 2 requires a session filter containing `machine`, the
label hint `session`, and `session_id`. Labels may be stale; a missing immutable
identity never falls back to a matching label. Results keep the schema-1 envelope.

Phones select schema 2 only when the selected target computer advertises the
feature and the relay accepts it; older routes retain their existing schema-1
requests upfront. A schema-2 refusal or uncertain outcome never causes a
schema-1 retry. The request UUID and the payload remain the original ones on
recovery. `task_cancel`, project exchange, and replicated document schemas and
write limits are unchanged. This is additive protocol support, not a deployment
or upgrade of a live gateway.

## Divergences from the Python connector

Each divergence is listed in the design; this build implements every row.
Row c is retired: Python now reads a peer `attachment_read` through the peer
as Rust does. None survives a rollback to Python.

| # | Python | Rust | Tests |
|---|---|---|---|
| a | Archive-aware startup now waits for the first capability probe before listing and claiming; a failed later probe disables every optional operation for 300 s. | Claims also wait for the first probe, at most 3 s; a failed later probe keeps the previous flags. | `test_bb_runtime.DivergenceTests.test_claims_wait_for_the_first_capability_probe`, `runtime_vectors::a_failed_probe_keeps_the_previous_flags` |
| b | A result the relay refuses with 400, 413 or 422 is retried before every poll, so it blocks every later claim. | That row gets three attempts at least 30 s apart, polls shorten to keep that schedule, then it is marked delivered locally with "Relay rejected a stored result; preserving local outcome"; other rows and claims go on. A new receipt is made acceptable first: an error is cut to 4,096 code points, a non-string error becomes "native command reported an error that was not text", and a receipt whose canonical form with its request_id exceeds 1 MiB becomes "native result exceeds relay size limit" without its result (failed for reads, uncertain for mutations). | `test_bb_runtime.DivergenceTests.test_a_refused_read_result_is_retired_after_three_spaced_attempts`, `runtime_vectors::receipts_fit_python_and_the_relay` |
| d | A relay that refuses the extended heartbeat (400, 404 or 422) or the peer heartbeat endpoint (405) turns gateway sharing off until restart. | The manifest and peer heartbeats are offered again after 300 s. | `test_bb_gateway_downgrade.GatewayDowngradeTests.test_rust_shares_the_gateway_again_after_its_retry_time` |
| e | No checks on `connector.json`. | Refused unless owned by the effective uid and not group- or world-writable, because `hgs_path` is executed; a group- or world-readable file only logs a warning. | `binary::check_reports_reviewed_divergences_as_refusals`, `binary::main_outcomes_match_the_python_connector` (`main-world-writable-config`), `test_bb_check` |
| f | `state_dir` goes through `expanduser`, so `~user` works. | `~`, `~/...`, absolute and working-directory-relative paths work; `~user` is refused. | `config_vectors` (`state-tilde-user`), `binary` (`main-unknown-home-user`), `test_bb_check` |
| g | A stored NaN, Infinity or lone surrogate re-uploads as JSON the relay refuses, which blocks the outbox. | Rows upload as stored text. A row the relay could not accept (not strict JSON within its depth 32 and 50,000 values, not a valid receipt, or over 1 MiB) uploads as "the stored native result could not be uploaded; this request will not execute again", failed for reads and uncertain for mutations; the row itself is never rewritten. | `test_bb_runtime.DivergenceTests.test_a_stored_row_the_relay_cannot_accept_uploads_a_substitute`, `runtime_vectors::stored_rows_upload_as_stored_or_as_a_fixed_substitute` |
| h | No SIGTERM handler: the process dies, an in-flight `hgs` child finishes on its own, and the next start fails the read or doubts the mutation. SIGINT cancels the call in progress and kills its child. | SIGTERM and SIGINT: stop claiming, let the native call in progress finish within its own timeout, journal its real outcome, exit 0. A second signal leaves Python's state. | `test_bb_runtime.StopTests`, `test_bb_signals` (with the mutations of C3), `runtime_vectors::no_native_call_starts_once_the_connector_stops`, `runtime_vectors::every_native_budget_ends_before_systemd_stops_the_unit` |
| i | A non-ASCII transport host is IDNA-encoded. | Refused at startup. | `config_vectors::relay_urls_and_bindings_match_the_python_connector`, `binary::check_reports_reviewed_divergences_as_refusals`, `test_bb_check` |
| j | argparse accepts prefixes such as `--conf` and `--allow`. | Only the exact spellings; anything else exits 2. | `cli` unit tests, `binary` (`main-prefix-abbreviation`), `test_bb_check` |
| k | `poll_interval: true` passes the number check; a falsy non-string `state_dir` (`false`, `0`, `[]`, `{}`) means the default. | A boolean `poll_interval` and a non-string, non-null `state_dir` are refused; `null` and `""` still mean the default. | `config_vectors` (`poll-true`, `state-zero`, `state-false`), `test_bb_check` |

## Compatibility notes

- `connector.json` is read with the acceptance of Python's `json.loads`:
  `NaN` and `Infinity`, lone surrogate escapes and repeated keys (the last
  wins) are accepted, integers of more than 4,300 digits refused, so a file the
  Python connector starts with never stops this one. Only nesting deeper than
  1,000 levels, which Python 3.14 still reads, is refused. A known key whose
  string holds a lone surrogate is refused as invalid: no Rust string, UTF-8
  URL or path can carry one, and Python fails on such values at its first use.
- Relay URLs follow Python's `urllib.parse.urlsplit` and `checked_url`
  exactly; the vectors pin both. A non-ASCII host is refused (i), so Python's
  NFKC check of such hosts has no counterpart.
- The journal is the Python connector's file, opened in place: the same file
  checks (the state directory and its files are never symlinks, while a
  symlinked parent such as a linked `~/.local` is fine), DDL text, legacy
  upgrade, restart recovery, pragmas (`synchronous` FULL, `secure_delete` ON,
  a 5 s busy timeout, foreign keys off), rollback journal mode, retention and
  caps, `user_version` 0 and no other objects.
  Receipts are stored with Python's key order and spelling for `state`,
  `result` and `error`; nested native results are sorted, which keeps their
  length.
- A claim batch is parsed strictly, at the relay's limits plus its envelope
  (depth 34, 50,064 values). Python reads `NaN` there and rejects only the
  request that holds it (`request_envelopes.jsonl`,
  `batch-nan-only-rejects-one`); here that batch is refused whole. The relay
  never sends one: it re-encodes every request canonically.
- Native output is parsed strictly as well: `NaN`, `Infinity` and lone
  surrogates, which `hgs` never prints, are invalid JSON here, and serde_json
  refuses nesting deeper than 128 levels, where Python reads up to its
  recursion limit. A number beyond the double range (`1e400`), which Python
  reads as infinity, makes a receipt the generic "connector could not record
  native outcome".
- Where malformed native output would raise a Python TypeError outside every
  handler (an unhashable `state`, `archive_id` or `name` in the listing),
  which stops Python's heartbeat task, the value is treated as absent.
  Account balances and credits accept ASCII digits only, where Python's `\d`
  also matches other decimal digits.
- An archive page whose integer `archived_at` exceeds the double range is
  refused with the generic receipt, as Python's OverflowError gives; in the
  heartbeat preview it reports the preview as unavailable, where Python's
  heartbeat would fail.
- An operation of a later slice is refused after its claim, before any
  validation, so its receipt is `unsupported operation` where Python would
  report a validation error or run it.
- Two OpenCode extensions exist only here (`CONNECTOR_ONLY` and the
  `opencode_launch_effort` feature in `capabilities.rs`). `CONNECTOR_ONLY` is a
  table of each relay operation only this connector executes, the native gate
  that advertises it and whether it is a read or a mutation;
  `services/mobile/tests/rust-only-operations.json` mirrors it for the relay
  tests, the black-box suites and `differential.py`. `remove_queued` is
  advertised with the scoped session-action marker that gates the other
  session actions and journaled as a mutation, so an in-flight one recovers
  as uncertain after a restart. That marker predates queue removal, so an
  older hgs (for example on a one-hop peer) is advertised too and refuses the
  request, leaving an uncertain receipt; only `remove_queued` in the session's
  `allowed_actions` shows that hgs can remove the message, and phones require
  it. Python never lists either extension, so a rollback to Python withdraws
  them from phones; `differential.py` projects both. Python's own restart
  recovery does not know `remove_queued`: a removal that a killed Rust
  connector left running would become failed there, not uncertain, while hgs
  still never resends the message.
- Both implementations take an exclusive `flock(2)` on `connector.lock`, so
  they never run on one journal at once, and `hgs status` reports either one as
  running.
- Only this connector selects a session by its durable ID (zerus-ucck
  P1c-2b). An explicit mutation adds `--session-id ID` right after the name:
  `send`, `send_now`, `answer`, `interrupt`, `settings`, `clear_context` and
  `compact_context`, and the scoped actions `pause`, `resume`, `rename`,
  `fork`, `archive`, `forget`, `terminate` and `remove_queued`. The ID is the
  `session_id` of the latest listing's row for the request's
  `expected_run_id`.
  - Every CLI on the call's path must list the markers. The CLI itself needs
    `session-id-selector-v1`. A call through a mobile peer entry point (a peer
    context, or a request routed to this computer) also needs
    `mobile-peer-session-id-v1` on that CLI, and a peer's call needs it on the
    gateway's CLI too.
  - Restore, archived conversations, `process_stop`, `recovery_action`,
    `set_mobile_delivery` and every read keep the name.
  - Only the CLI's refusal of that exact ID while it resolves the ID, before
    the command runs, becomes the failed receipt "native session changed;
    refresh before action". That refusal is the whole standard error, one
    line, with its exact status: 1 for `hgs: Session ID ID is OTHER, not NAME`
    and `hgs: No live or saved session has ID ID`; 5 for `hgs: Several
    sessions carry ID ID: NAMES`.
  - Every other failure after the write began stays uncertain. That includes
    `Session ID ID no longer names NAME`, which a command's later read can
    also report after its effect. A peer hop reports the ambiguity with
    status 1, so there it stays uncertain too.
  - Phones, the relay, API v1, request identities and the journal are
    unchanged. The Python connector keeps the name form, so a rollback only
    drops the selection.

## Dependencies

The protocol library of `../relay` without its `server` feature (codec,
envelope validation, operation sets), serde_json with `arbitrary_precision`
for byte-exact request hashes, rusqlite with bundled SQLite (as in `hgs`, so
gateways do not depend on the system library's version and options), and
rustix for the effective uid, `flock` and `O_NOFOLLOW` through safe calls.
Conditional inspection results use miniz_oxide for zlib compression.
rustix needs no libc on Linux and replaces both fs2 and nix, whose closures
are larger.

The runtime adds tokio (current_thread runtime, processes, signals, timers),
hyper 1 with hyper-util's pooled client (HTTP/1.1 only), http-body-util,
rustls with ring through hyper-rustls, rustls-native-certs for the system
roots, and futures-util's function forms of `select` and `join`, so tokio
needs no proc-macro crates. There is no reqwest, url crate, IDNA, OpenSSL or
aws-lc-rs. The media operations add base64 0.22, the relay's version, to read
file ranges, recordings and sealed credentials as Python's strict
`base64.b64decode(validate=True)` does.

## Windows local gateway

See [Windows gateway setup](../../../docs/mobile-deployment.md#windows-gateway)
and the [design](../../../docs/superpowers/specs/2026-10-20-windows-mobile-gateway-design.md).
The bundled connector exposes `--manage status|save|start|stop --config PATH`
with bounded JSON stdin/stdout for the desktop. Status is read-only and redacts
credentials. Save and Start pin the configuration revision; Stop also pins the
current random generation. Neither control names a PID or kills a tree. Save
requires the connector to be stopped. The native executable always comes from
beside the running connector, including after a portable folder moves.

Windows uses protected current-user/SYSTEM/Administrators DACLs, reparse-point
refusal, single-link files and Windows file locks. Unix retains its existing
0700/0600, uid and flock rules. Windows native calls use hgs.exe pipes and its
SSH adapter; ssh.exe is never spawned directly. The session host remains outside
the connector/GUI lifetime. Windows Ctrl+C or a generation-bound Stop drains the
in-flight request before exit. Unsupported media/path/peer/provider operations
are refused after duplicate lookup and before any native call.

Native Windows validation (no skips count as qualification):

```sh
cargo +1.100.1 test --locked --manifest-path services/mobile/connector/Cargo.toml --test windows_gateway
cargo +1.100.1 clippy --locked --manifest-path services/mobile/connector/Cargo.toml --all-targets -- -D warnings
```

`tests/windows_scope.rs` runs policy and durable refusal controls on Unix; it
is not evidence of Windows ACL/process behavior. `tests/windows_gateway.rs`
runs the actual Windows ACL, hard-link, lock, revision, credential rotation and
stop-generation controls without contacting a relay. The isolated Windows host
and HTTPS transport suite is described in CONTRIBUTING.md.

### Encrypted result cache pressure

The encrypted outbox keeps permanent request IDs, signed request digests/headers,
relay-delivery markers and timestamps after releasing result ciphertext. A
repeat of the same ID never authorizes native execution, including a Read whose
result cache has been released. Native request identities and outcomes are not
changed by cache reclamation.

Before admitting a new sealed result, a pressure turn targets its actual encoded
size within the existing 256 MiB result limit. Only relay-delivered, fully stored
Read result caches at least 120 seconds past their relay-delivery timestamp are
eligible. This grace is not an acknowledgement of durable receipt by a phone.
Paused clients can lose an old Read response; ordinary supported refresh creates
a fresh safe Read identity. Mutation and Control requests are never resent or
shortened by this policy. All-too-young, protected or unprovable caches can still
exhaust the bound; the connector then retains the pending native receipt and
continues bounded local pressure turns at the normal 250 ms poll cadence while
its publisher heartbeat continues. Local quota pressure does not accumulate the
network retry delay. Transport failures retain their exponential backoff, capped
at 60 seconds; storage and identity conflicts remain fatal.

After a claimed encrypted request is processed and its durable result is
flushed, the request loop yields and immediately starts its next authenticated
claim. It does not add the 250 ms idle pause to successful queued work. Empty
long polls and local cache pressure retain their 250 ms pacing, and network
failures retain their existing backoff. This changes neither the claim order
nor the permanent identity and no-replay checks.

Legacy adoption uses the journal's existing authenticated-admission contract:
`receive_before` authenticates/decrypts the request before `encrypted_reserve`,
and rejects signed Read/non-READS requests before any native dispatch. The a2
`seal_receipt` copies the accepted class into a Computer-signed Result. The full
request envelope/signature is not stored, so adoption does not claim to verify
that signature again or infer a plaintext operation from ciphertext. It requires
an exact typed stored Request/Read header and a full, cryptographically verified
Result/Read envelope from the current authorized gateway, matching workspace,
request/route/gateway, Phone/Computer identities, key generations and known
membership heads. Duplicate/malformed JSON, invalid signatures, class/routing
mismatches and unknown or retired keys remain conservative. This trusts the
existing private, profile-bound journal writer contract; it is not provenance
for an arbitrary foreign database or a different historical writer.

An additive `read_cache_class` column records unexamined/verified/conservative
classification; partial indexes advance past rejected legacy rows and select
oldest verified caches. Each call examines at most 64 candidates/8 MiB, refunds
at most 64 caches/8 MiB and checks a 20 ms original deadline between rows. The
first finite candidate
and first eligible trim row can each progress even if setup already exhausted
the deadline; no deadline is renewed and no SQL/crypto preemption is claimed.
New reader limits and budgets use `length(CAST(... AS BLOB))`, including
malformed non-ASCII JSON. Existing counters/triggers stay unchanged: valid signed
wire envelopes are ASCII. This is a bound on materialized signature inputs,
not a bound on SQLite planner/metadata page I/O. One candidate is at most 2 MiB
plus an 8 KiB header; parsing/signature verification
runs outside a SQLite transaction and is not preempted mid-row. Previously
classified caches are reclaimed before more signature work, avoiding adoption
starvation. Each classification has an exact immutable-byte CAS; each eviction
is an independent committed `result=NULL` update, and the existing result trigger
refunds the exact bytes once. Neither insufficient admission nor cancellation of
a later turn rolls those commits back. The existing exclusive journal lock
fences concurrent connector owners; restart/handoff retains committed progress.
No identity, native receipt, quota counter, snapshot or timestamp is reset.

Only typed `JournalError::Refused(RETAINED_LIMIT)` becomes transport retry;
conflicts, SQLite and I/O failures remain fatal. Reclaim does not shrink the
SQLite file, change its journal mode, run VACUUM, decrypt stored result payloads
or restore evicted ciphertext. An older executable ignores the additive column
but cannot restore released Read caches.

### Explicit recovery after an unobserved failed Start

After a managed Linux Start observes its worker, acknowledgement may wait for
temporary private-Store contention within the same original 15-second deadline.
It rechecks the record/config revisions and exact native process, service and
generation before saving. Waiting submits no further Start job. Timeout or a
changed binding keeps the existing reservation unacknowledged; it never grants
permission to repeat an inactive unknown Start.

Ordinary Start never repeats an unknown managed-service reservation. On Linux,
an operator may pass `failed_start_revision` to `--workspace start`: it must be
the SHA256 of the exact current private `legacy-service-handover.json` record,
in addition to the existing `expected_revision` configuration guard. This is a
separate explicit recovery request, not an automatic retry or a UI fallback.

Recovery requires the same verified unit and marked definition, an inactive/dead
unit with MainPID zero and exit status 1, no previously observed managed
generation, no pending identity transfer, a valid control record whose PID is
absent, and a free matching receipt-directory lock. A running, activating,
changed, cleanly stopped or ambiguous service remains refused. Any cancellation
of an existing manager restart job must be coordinated separately; this operation
submits no stop/restart/kill job.

Before consuming that exact reservation, the connector durably records a
`failed-start-recovery-<revision>.json` proof. The original revision cannot be
reused after a lost response. Normal Start then updates only its marked
definition when needed and establishes a new verified process/generation.
Profiles, phone identity, native receipts, request IDs and the journal stay in
place. Storage failure or incomplete recovery requires reconciliation; it never
authorizes another automatic attempt.


The negotiated `send_outcome` and `send_outcome_receipt` pair preserves the
native terminal-negative ABI without changing ordinary `send`. Both the Rust
and retained Python connectors verify the native help markers, exact original
payload digest and full frozen identity. The Rust connector also requires its
peer gateway to advertise the same capability. No negative is inferred from a
native diagnostic or exit code. See the relay README and shared outcome vectors
for the API-v1 wrappers, original-only proof read and journal retention.
