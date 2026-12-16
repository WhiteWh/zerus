# Native Service consumer activation

On Linux and macOS, Zerus Next uses the Service consumer when
`ZERUS_CLIENT_DESKTOP_SERVICE` is absent only after the maintained helper's
read-only status confirms an owned registration. A missing, obsolete or
unconfirmed registration keeps the existing guarded Native startup. Merely
installing an AUR package, app or cask never registers a user service. Run
`zerus-setup --desktop-service` on Linux, or plain `zerus-setup` on macOS,
first. `=1` explicitly selects Service;
`=0` requests the guarded Native/rollback path. Other explicit values do not
enable the consumer. A Native request still needs its existing takeover and
drain checks; the flag supplies no writer authority and never forces a handoff.
Windows keeps explicit opt-in via [Windows integration](desktop-windows-mode.md#windows-integration)
or `=1` and its maintained manual task transition.

The registration probe runs before the canonical responder captures its mode.
It uses the selected helper/CLI, checks the helper's help marker before the
status command, and retains the original children and pipes. Each read has a
three-second response budget. The status selects a source only; a fresh native
Grant and the existing helper checks still admit every manager effect.

The paired backend is prepared before the GUI starts, through the existing
installer/updater. The consumer selects that same backend, reads its native
configuration and registration, and obtains a fresh authenticated Service Grant.
Only a newly installed, implicitly passive registration has `mode_selection`
`default`. At this initial connection the native controller may select background
through the maintained helper. A running background registration is a no-op.
Ordinary updates preserve mode. Older records without provenance are `retained`;
an explicit passive selection or rollback remains paused until the owner chooses
**Resume background work**.

A revoked or rearm-required installation opens the limited consumer. Resume is
one explicit action: authenticated Rearm when needed, followed by the same
helper activation. If the current Service Grant is already valid, Resume only
selects background. The helper independently checks the original installed
frontend or foreground terminal, current Grant, selected CLI, configuration and
owned registration; local status and JSON are routing observations only.
Automatic read-only reconnection never grants, rearms, imports or activates.
There is no legacy GUI writer fallback, and automatic approvals stay off.

An existing Service/background installation stays on that path after the
default change. A Native installation needs a guided first consumer start and
explicit Resume when offered; changing the default does not silently clear a
revoke or an explicit passive choice. The paired backend must already be
prepared by the maintained installer before the GUI starts.

## Original activation and failure handling

The native controller reserves one activation UUID before spawning the original
helper. The helper durably records that UUID and its original Grant/image/
definition binding before any mode or manager change. A known completion can be
written only by that helper's retained process-local attempt. The controller
keeps the original child and both pipes charged through actual exit and EOF.
The same immutable record survives GUI/helper restart; an uncertain attempt is
looked up by its original UUID and is never offered again or upgraded from a
current readiness observation. The fixed journal retains at most 64 entries
within the existing 64 KiB registration-record bound. Byte admission may refuse
earlier: every admitted intent reserves room for its largest later review and
scoped completion. Exhaustion preserves all originals and the current mode;
status and original-ID lookup remain available. There is no journal reset or
identity eviction route.

- A helper refusal leaves the consumer usable. **Check result** looks up the
  original. A verified missing/not-started result offers Resume again; a missing
  helper or obsolete helper requires a maintained CLI/GUI update. Never clear a
  retained revoke or alter the registration by hand.
- A Grant timeout keeps its original ownership intent. **Check result** queries
  that original; activation waits for a confirmed current Grant. Revoked access
  offers explicit Resume, rather than silently rearming.
- A service crash after activation uses bounded read-only reconnect and keeps
  the last known catalog visible. **Retry now** checks the connection. It does
  not repeat the activation command; an uncertain activation stays on Check.

## Explicit review of an interrupted Unix activation

An interrupted activation keeps its original UUID, binding and **Unknown**
manager result. Reviewing it changes separate metadata only. It neither stops
nor starts a service, changes a Grant/revoke, joins or releases an original
resource charge, nor establishes that the previous manager effect succeeded.
Status, Retry and automatic reconnect never perform this review.

Use the updated maintained helper from a foreground terminal outside Zerus
agents. Select the same CLI, configuration and state as the registration, and
replace `UUID` with the original `activation_pending` UUID from helper status:

```sh
# Linux; adjust the installed prefix to match the selected CLI.
python3 "$HOME/.local/lib/zerus/install-linux-desktop-service.py" \
  review-activation --hgs "$HOME/.local/bin/hgs" --activation-id UUID --json

# macOS; APP is the selected installed Zerus app.
python3 "$APP/Contents/Resources/setup/install-macos-desktop-service.py" \
  "$APP/Contents/MacOS/hgs" --review-activation --activation-id UUID --json
```

Pass the original `--config-dir` and `--state-dir` when they are nondefault.
Do not select a mode in this command. The helper must acquire the same exclusive
registration lock that the original helper held through its effects and child
cleanup. A busy lock refuses; Review never kills that helper or its consumer.

New attempts capture the admitted native consumer's PID/birth, native machine
identity and kernel boot identity. Only a different native boot on that same
machine proves that all the original processes are gone. This source slice
does not expose a same-boot acknowledgement, even when the consumer has exited
and the helper lock has released: an abruptly killed helper might have left an
orphaned manager child or unconfirmed pipe cleanup.

Legacy records have no trustworthy process or boot ordering. Their first
explicit Review durably records a reboot barrier bound to the exact original
UUID/binding, machine and current kernel boot. It returns `reboot_required` and
does **not** acknowledge the attempt. **Restart the computer, then use Review
interrupted mode change again** (or repeat the exact helper command above).
The same reboot-barrier route applies to a new attempt from the current boot.
Only a genuinely different kernel boot on the same machine permits the
`reviewed_unknown` disposition. Same-boot, unavailable or inconsistent identity
evidence refuses. File dates and wall-clock age never substitute for the barrier.

The original result remains Unknown permanently, including after review and
restart. Automatic/default activation remains suppressed. Any later mode choice
is a separate explicit confirmation with a new request and complete fresh
native caller, current Grant, registration/manager and endpoint preflight.
Acknowledgement supplies no permission to replay or adopt the old operation.
In the Service consumer, open **Settings > Background service** and use **Review interrupted
mode change**. It displays the original UUID and configuration and asks for a
native confirmation. The first confirmation changes metadata only. If a reboot
barrier is needed, use **Restart**, then explicitly Review again. Shutdown with
Fast Startup may retain the same kernel boot and does not qualify.

After `reviewed_unknown`, Settings offers a separately confirmed background
choice (and a passive choice on Windows). Each choice retains one NEW request
UUID plus the exact reviewed UUID. A lost reply queries only that new original;
it never substitutes another request. Changed selection, configuration, helper
or original during either confirmation refuses. Generic Resume, Check result,
Retry, reconnect and GUI restart cannot confirm either action. Older maintained
helpers need an update before they can publish the scoped choice receipt.

The permanent default/manager latch stays set. Ordinary Service work becomes
eligible only after the new choice's native original-ID result is durably
settled to background and is still the latest applicable choice. Its exact
reviewed/new UUIDs, configuration and original completion scope stay historical.
A later GUI or service start can recover eligibility without another dialog:
a separate bounded native observation compares the requesting frontend Origin
with the existing coherent granted row, the same ownership journal/owner epoch,
current identity and the authenticated CURRENT service epoch/generation, with
no revoke or rearm requirement. It cannot synthesize this consumer's own issued
Grant receipt or relabel the choice's old endpoint. Older helpers, missing or
unavailable proof, a later interruption/passive choice or incarnation drift
leave eligibility closed.

Observation restores eligibility only; no first-watch, status, Retry, backoff,
report or scheduler callback queues Grant, imports, replay or manager work.
The existing second confirmed continuation alone can arm its imports or refresh
the SAME-origin Grant while retaining its epoch; independently requested normal
work still needs its own native admission and original custody. Read-only
restoration starts after the watch's first authenticated hello, so its bounded
queries do not delay the read connection. A modern helper that cannot yet be
classified keeps that watch, catalog and details connected read-only. Its mode
classification retries with bounded backoff. If preflight could not classify
that connection, its scheduling decision stays deferred across later successful
reads, reconnects and transient-loss recovery, including a busy read gate. A
background-selected host offers the existing Resume control; only that explicit
action or the existing separately confirmed continuation can reopen scheduling.
Healthy synchronous preflight retains its existing startup behavior. An explicit
mode continuation borrows and revalidates its own opaque native Prepared around
its slow Service preflight; the configuration must match that same Prepared.
Its own occupied read gate does not create a connection deferral. Only that same checked, settled background result may
clear an earlier deferral, never confirmation alone or an uncertain result.
A cancelled classifier can finish its original bounded read without delaying watch teardown;
its child/pipe resources stay retained through physical completion and it cannot
publish a late result. Missing authority still needs its existing explicit action.

Component controls model the confirmation response and manager/native caller
outcomes. The actual OS dialogs, installed Settings path, Windows Fast Startup
versus Restart BootId behavior and native PC qualification remain outstanding.

## Qt rollback

For a persistent rollback of the desktop-launched application, use the maintained
previous-version Qt rollback below. `=0` is a startup override for a new process,
not a saved desktop preference. `launchctl setenv` and systemd manager environment
changes do not provide a reboot-persistent selection. Do not hand-edit the
managed unit or plist to make that override permanent.

Use the existing updater/installer rollback. Before a current desktop service
can be replaced by Qt, the updater asks the maintained helper to select passive.
The helper's read-only status must confirm an existing managed registration;
the CLI's lifecycle ABI alone does not establish one. An unregistered host keeps
the plain revoke-only Qt path, without creating or enabling a desktop service.
That helper retains its original revoke UUID and original EOF hold across the
service transition and verified passive readiness. A refusal keeps Qt stopped.
The updater then reserves its own original final revoke UUID durably before
offering the authority reduction. An interrupted updater only reads that same
UUID; another invocation does not generate a replacement command or rerun the
mode helper while that result is unknown. The current-scope Root receipt must
confirm revocation and drain before Qt can proceed. An unknown result keeps the
current GUI/rollback copy available and prints the exact original request for
review. No raw manager stop, native-agent signal or replay is introduced.
The final-revoke journal lives beside the draft-snapshot directory. An interrupted
original at the older snapshot location stays on that same lookup-only path;
finding both locations requires review before any new offer.

A stale or invalid managed registration keeps Qt stopped. Inspect the helper's
record without deleting or repairing it: on Linux,
`$XDG_CONFIG_HOME/systemd/user/.hgs-desktop.zerus-registration.json` (default
`~/.config/systemd/user/`); on macOS,
`~/Library/LaunchAgents/.com.hgdev.hgs-desktop.zerus-registration.json`.
An owned, registered but stopped service is started in passive mode by this
rollback, so the helper can verify IPC and settle its original hold before Qt
starts. An unregistered host does not get a new service.

Cutover and rollback preserve accounts, catalogs, drafts, native agents, tmux
servers and DeepSeek hosts. Component tests use private manager/transport
fixtures and original child objects. The real Linux helper's mode-transition
test checks its written unit's `KillMode=process` and exact manager-call scope;
this does not qualify installed agent survival. Installed Linux/macOS delivery,
activation, presence and device acceptance remain separate release evidence.
