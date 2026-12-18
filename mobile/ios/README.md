# Zerus iOS

## Using the workspace

Use **All projects** in Sessions to choose a project, including one without
sessions. The star filters the current list. Swipe a session or open its menu
to change its favorite on the computer. A change requires a live session and
support from both the computer and relay. When the result is unclear, check
the original request in Drafts. A newer confirmed star takes precedence over
an older list that was already on its way.

Open the sync indicator for the last observation, relay details, individual
computer status and a manual refresh. The encrypted local index keeps up to
1,000 sessions, preferring favorites, and a bounded snapshot of projects.
Saved rows can be read offline. Reconnecting checks live permissions before
offering an action.

Rotate the phone with a conversation open to see the session list alongside
it on wide screens. The sidebar button gives the conversation the full width.
Accessibility text sizes keep a single reader. In a short window, open the
info button beside the composer to see context details.

Tap a draft preview to expand it. Confirm **Delete** to remove a failed
outgoing message and its unshared attachments from this phone. **Remove from
Drafts** for an uncertain delivery hides the warning and preserves the
original receipt in Activity. Neither action cancels or repeats a send.
Messages still being sent cannot be removed.

## Delivery

Main Claude, Codex and Kimi sends opt into `send_outcome` only when the relay and
computer advertise both outcome operations. The encrypted outbox saves the exact
bounded original binding before the first POST, including the digest of text and
attachment bytes. A matching closed `native_input_lock` negative becomes **Not
sent**; Review prepares an editable draft whose next explicit send gets a new
UUID. Missing, legacy, malformed or foreign proof stays unknown with the original
UUID. Recovery uses a fresh read UUID and never reposts the message. The existing
Not sent actions and translations are reused.

Native Swift and SwiftUI companion for the Zerus gateway protocol in
[the mobile architecture](../../docs/mobile-architecture.md). It targets full
feature parity with the [Android client](../android/README.md) and keeps the same
delivery-safety rules: a request is saved before transport, an uncertain result
is only checked through its original receipt, and cached history never
authorizes an action. iOS 18 or later is supported; the bundle ID is
`app.zerus.mobile`, shared by local Dev, TestFlight and App Store builds.

Encrypted API v2 workspaces use a separate `ze1.` phone invitation from an
enrolled computer. It pins the inviter's keys and membership head; its secret is
never sent to the relay. The phone durably saves its identity, service bearer
and exact signed candidate before enrollment. **Resume pairing** reuses that
saved candidate, including CryptoKit's randomized Ed25519 signature. Refresh
only checks receipts and signed membership history.

Ordinary message and answer sends acquire their submission and original receipt within one
45-second deadline, matching Android's acquisition bound. Expiry or a lost
response keeps the original message and request identity unconfirmed; nothing is
resent. A refusal during submission stays distinct from an error while reading
its later receipt. Durable settlement runs after the transport clock ends and
keeps the delivery flight until the accepted write finishes. Attachment preparation
has a separate 45-second budget before transport, forwarding cancellation to the
file worker while it waits for the store or reads and encodes the bounded sealed
files. Preparation failure keeps the saved original as Not sent; transport expiry
keeps it unconfirmed. Preparation performs no submission. Android uses the same
answer acquisition bound and cancellation checks during attachment reads; both clients give ordinary sends separate 45-second budgets for preparation and transport. Neither phone times out an accepted durable settlement.
Answer receipt checks also use one 45-second read deadline and retain the
original saved answer on failure; repeated checks never submit it again.

CryptoKit provides RFC 9180 HPKE and Ed25519. A native SQLite journal stores the
protected identity under a per-connection ThisDeviceOnly Keychain wrapping key,
commits membership state/history/head indexes together, and reserves exact
ciphertext before HTTP. A separate versioned connection item prevents an older
app from treating protected credentials as plaintext API v1 connections. Missing
or invalid protected state refuses transport. Legacy API v1 connections retain
their existing behavior.

**Forget encrypted connection** deletes the phone's wrapping key and retains
saved drafts. Remove the phone from **Phones** on an enrolled computer to revoke
it throughout the workspace. Previously received plaintext cannot be erased;
recorded ciphertext is exposed by later compromise of its recipient's key.
There is no forward-secrecy claim. See the
[wire contract](../../services/mobile/crypto/README.md).

Shared protocol fixtures, HTTP tests and real SQLite package tests cover key
substitution, membership history, exact ciphertext retry and receipt-only
recovery. Mac package tests exercise CryptoKit, and unsigned simulator builds
check the app integration. Physical iPhone Keychain lifecycle and protected-data
behavior require separate device qualification.

Design and roadmap: [iOS architecture and foundation](../../docs/superpowers/specs/2026-10-16-ios-foundation-design.md)
(epic `zerus-gfph` in Beads).

OpenCode launch and session settings group the computer's model short list by
provider, with search above eight models and read-only Default, Favorite and Free
marks. Selection only stages the form; launch and Apply keep their existing
native identity and effort-membership checks. Accounts shows the computer's
bounded provider details, retained catalog state and truncation notices. Opening
these views never starts the service, fetches a full catalog, edits a favorite or
manages provider credentials.

New session uses one full-screen form: Computer is selected inline, followed by
Working folder / Git repository, project, account/agent and session name. Repository
URLs suggest an editable Clone to path; Browse chooses the parent. Source toggles
retain drafts, machine changes discard machine-bound paths/accounts, and explicit
project/Inbox choices survive only in the same workspace/swarm. Worktree keeps
Auto / None, options and the resulting path without routine explanatory paragraphs.
Cloning requires the Rust connector's additive mobile acquisition operations.
The original mutation and native clone UUID remain bound through reconnects;
uncertain recovery only checks status and offers Use checkout, never replaying
clone or launching automatically. See the [Android contract](../android/README.md#project-and-account-selection).

Repository recovery selects the attempt for the current Clone to destination and
pages other unresolved attempts in bounded groups. Each Check original result
reads that attempt's original native clone UUID; choosing another destination
keeps it recoverable. A read-only check may resolve a parent alias (for example,
`/var/tmp` to `/private/var/tmp` on macOS). The form shows that canonical path and
requires a fresh explicit Clone and start before creating it; mutation and status
receipts must keep the confirmed exact destination.

## Layout

- `ZerusKit/` is a Swift package with the platform-neutral core: JSON values,
  protocol models, policies ported from the Kotlin client, the relay client and
  sealed persistence. It uses Foundation, CryptoKit, Security, SQLite3 and
  UniformTypeIdentifiers, plus the project task replica from
  `crates/replica-ffi` (module `ZerusReplica`, built by
  `scripts/build-replica.sh`), so its tests run on a Mac with `swift test`.
- `Zerus/` holds the SwiftUI app and platform services. `Zerus.xcodeproj` uses
  file-system synchronized folders, so new files are picked up without editing
  the project.
- `Config/` holds the xcconfig files and the Info.plist additions.
- `scripts/` builds and installs Dev builds.

## Private data on the phone

Paired gateways and their device credentials form one Keychain item that is
available after first unlock on this device only, never synchronized or restored
to another phone. Other private state (drafts, outgoing messages, read positions)
is sealed with AES-GCM under a Keychain key, written atomically, protected until
first unlock and excluded from backup. Each sealed file authenticates its own
name. Selected files are copied into separate sealed files whose names, types
and digests are authenticated; a message sends their verified bytes, and a copy
is removed only when no draft or outgoing message still references it. Opened
attachments and computer files are verified against their digest into bounded
caches (100 MiB, one day) and leave the app only through Quick Look, Share or an
explicit Save to Files. Voice and round video recordings use the same sealed
store: a stopped recording is a durable preview, nothing is uploaded before an
explicit Send, and an unconfirmed upload is only ever checked by its original
identity. Speech provider API keys are entered only in memory and sealed for the
processing computer before upload. Notification state (event cursor, posted card
evidence and preferences) is sealed like other private state; push wakes carry
no conversation content. Production builds require HTTPS; the relay client never follows redirects
and keeps no cookies or cached responses.

## Build and test

Local builds require Xcode 26 or later. CI and TestFlight use Xcode 27.2.
ZerusKit links the project task replica. Build it with Rust 1.100.1 and the
Apple targets below.

```sh
rustup toolchain install 1.100.1 --profile minimal \
  --target aarch64-apple-ios,aarch64-apple-ios-sim,x86_64-apple-ios,aarch64-apple-darwin,x86_64-apple-darwin
mobile/ios/scripts/build-replica.sh             # once, and after the replica's crates change
cd mobile/ios/ZerusKit && swift test          # core tests on the Mac
xcodebuild -project mobile/ios/Zerus.xcodeproj -scheme Zerus \
  -destination 'generic/platform=iOS Simulator' CODE_SIGNING_ALLOWED=NO build
```

The shared Android contract fixtures in
`mobile/android/app/src/test/resources/` are read by the ZerusKit tests.

`build-replica.sh` builds `crates/replica-ffi` as a static library for the
iPhone, the simulator and macOS, wraps it in `ZerusReplicaFFI.xcframework` and
generates its UniFFI Swift bindings (module `ZerusReplica`) into
`ZerusKit/Replica/`, which git ignores. Xcode resolves the package before any
build phase runs, so the library must exist first. `dev-install.sh`,
`remote-dev-install.sh` (which also copies the crates to the Mac) and CI run
the script; the TestFlight workflow runs it in a step of its own, before any
signing secret is in the environment. An unchanged source and toolchain skip
the build.

## Project tasks

The Tasks button in a conversation's tools row, after Terminal, opens the
project's tasks full-screen, as on Android (`Zerus/Tasks/`, modelled by
ZerusKit's `TasksPresentation`); its badge counts the tasks In review. The
phone keeps a replica of every catalogued project's tasks in
`Application Support/task-replicas-v1/`, one folder per connection and swarm,
excluded from backup and protected until first unlock, without further
encryption; removing a connection removes its replicas. While the app is
active it checks every 15 seconds and exchanges a project with each online
computer that advertises `task_exchange` and names another digest
(`TaskSync`); edits are exchanged at once. Send now first exchanges the project
with the session's computer, then asks it for `task_send`, then exchanges
again; a receipt that cannot be confirmed, or a lost answer, holds Send now for
that task until an exchange with that computer completes. Cancel falls back to
another online computer of the project while the session's computer is out of
reach, without the cancel message. Done comes from a computer in pages of 50
(`task_done`): the last 7 days, then "Show older (N)", and with Only this
session only the tasks sent to it; opening a Done task fetches it into the
replica. The task input has no microphone, and tasks send no notifications.
See `docs/superpowers/specs/2026-10-20-task-tracker-ios-design.md`.

## Dev builds on an attached iPhone

On the Mac the phone is attached to, set the Apple Developer team once in the
ignored `Config/Local.xcconfig` (copy `Local.xcconfig.example`), in
`~/.config/zerus-ios/Local.xcconfig`, or in `ZERUS_IOS_TEAM_ID`. Xcode needs a
signed-in Apple ID of that team (Xcode → Settings → Accounts) to create the
development provisioning profile; alternatively provide an App Store Connect API
key through `ZERUS_IOS_ASC_KEY_PATH`, `ZERUS_IOS_ASC_KEY_ID` and
`ZERUS_IOS_ASC_ISSUER_ID`. Then:

```sh
mobile/ios/scripts/dev-install.sh                 # Release build, install and launch
mobile/ios/scripts/dev-install.sh --device NAME   # when several iPhones are attached
mobile/ios/scripts/dev-install.sh --simulator     # the booted simulator, Debug
```

Builds share one DerivedData folder in `~/Library/Caches/zerus-ios/` and wait
for each other through a lock, so parallel sessions do not corrupt it. A local
build reports `X.Y.Z-local` with its Git revision (`+dirty` for uncommitted
changes) in Settings → About and never claims a CI build number.

From another computer, build the current worktree (including uncommitted
changes) on that Mac:

```sh
mobile/ios/scripts/remote-dev-install.sh mac-ssh-alias
```

The wrapper copies `mobile/ios` to `~/Library/Caches/zerus-ios/src/` on the Mac
with `rsync` over `ssh -o BatchMode=yes` and runs `dev-install.sh` in a login
shell. The Mac's team must be configured in `~/.config/zerus-ios/Local.xcconfig`.

Debug builds accept `-zerus-demo` (open the read-only preview) and
`-zerus-tab NAME` launch arguments for screenshots, for example
`dev-install.sh --simulator -- -zerus-demo -zerus-tab machines`.

`-zerus-demo -zerus-open 0 -zerus-refresh-probe` scrolls away from the end of
the preview conversation and replays the same rows while action permissions
change. The app writes `zerus-refresh-probe.json` to its Documents folder.
The `iOS conversation refresh probe` workflow
(`scripts/ci/ios-refresh-probe.py`) runs on a disposable simulator. It requires
the conversation to stay verified, the reading position to drift by at most
one point, and the follow logic to stay idle. It also checks that permissions
update immediately, a changed question disables the old controls until the
new question appears, and cached data cannot enable those controls.

## TestFlight and the App Store

After successful Nightly verification, Dev builds go to TestFlight internal
testers and are submitted for [public beta](https://testflight.apple.com/join/fywRuW6y)
review. Stable builds are uploaded on demand for App Store review. Uploads use an App
Store Connect API key in a main-only environment. See
[iOS distribution](../../docs/ios-distribution.md) for the channels, the one-time
setup and the submission checklist.

## Versions

`DEV_VERSION` names the next planned iOS release; `Config/Base.xcconfig`
repeats it as `MARKETING_VERSION` (checked by `scripts/ci/check-source.py`). App
Store versions are three integers, so a Dev build carries its CI sequence as the
build number and shows `X.Y.Z-dev.N` in About.

## App icon

`scripts/render-app-icon.swift` renders `Zerus/Assets.xcassets/AppIcon.appiconset/AppIcon.png`
from the Swarm blades of `packaging/desktop/icons/hgs-zerus-symbolic.svg`, with the
Android adaptive-icon transforms: a mint `#67E8CB` mark on ink `#101517`.
