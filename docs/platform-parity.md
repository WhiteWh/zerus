# Platform parity review, 16 December 2026

The host running the agent determines which operations are possible. A Mac
controlling a Linux session can use the Linux host's capabilities. The desktop
client and the mobile gateway have separate responsibilities. This comparison
covers implemented paths in the source tree. Public packages can lag behind.

## Desktop hosts

| Workflow | Linux | macOS | Windows |
| --- | --- | --- | --- |
| Local terminal sessions | tmux | tmux | Optional native host with ConPTY |
| Remote sessions, Activity, replies, tasks | Shared desktop client | Shared desktop client | Shared desktop client |
| Send, reply, compact and continue, resume after handoff | Desktop service | Desktop service with live CLI verification | Desktop service with suspended CLI verification |
| Queued task messages and notes with attachments | Desktop service | Desktop service | Desktop service with private local storage |
| Local repository clone and detached agent launch | Desktop service | Desktop service | Desktop service on local drives |
| Forward a child's question to its parent | Supported | Supported | Supported when routing is enabled |
| Create a linked worktree through the local service | Git bound to directory descriptors | Separate writes in held directories for supported Git layouts | Drive paths with pinned Git directories |
| Delete files left after Git removal | Explicit guarded action | Explicit action with protected directory removal | Explicit action on bounded private local trees |
| Large session lists | Certified paged CLI inventory | Certified paged CLI inventory with FSEvents | Native host inventory |
| Project folders | Manage | Manage | Device-local drive and UNC folders with live host verification |
| Local mobile gateway | Full | Full | Local Codex, Claude and Kimi, drive folders, launch, worktrees, documents and attachments with matching CLI |
| Voice messages | Optional speech service | Optional speech service | Local session host and [optional Windows speech service](../services/speech/README.md#windows-local-service) |
| Current install guidance | Arch packages or source | Signed application, Homebrew or source | Setup and portable ZIP tracked separately |

Service-owned actions require the selected service, its original authority
and the relevant capability. A running service alone does not establish
readiness. See [desktop handoffs](../client/src-tauri/src/desktop_service.rs),
[Windows registration](desktop-windows-mode.md), [Windows project folders](windows-project-folders.md)
and [Windows gateway](mobile-deployment.md#windows-gateway).

### What changed on Windows

A selected, authorized [desktop service](desktop-windows-mode.md) can retain
local sends, answers, compact and continue, and resume and send. The service
can also route a supported child's ordinary question to its parent when the
person enables the setting. The Windows installation still defaults to passive.

The service also handles [task messages](desktop-task-message.md) submitted
as queue entries or notes, including large attachments. Immediate sends and
reopening a task use the direct path on all three platforms. A local
[clone](desktop-creation-clone.md), worktree and [detached launch](desktop-creation-launch.md)
each have a separate receipt. A lost reply triggers a lookup of the original
request. The service never repeats an uncertain step. External terminals and
remote computers keep their existing routes.

[Worktree creation](desktop-creation-worktree.md) uses local drive paths.
Network shares stay on the direct path. [Leftover removal](reference.md)
requires a fresh, explicit review. Windows retains the whole reviewed tree
before deleting anything and refuses links, shared files, additional streams
and trees over 4,096 entries.

The desktop now writes local project associations without changing Swarm data.
Mobile folder requests use local drives. The gateway checks each capability
against the installed CLI. Earlier builds keep their smaller operation set.
The session host supervises local voice deliveries separately from recovery.
A private Windows test verified cancellation, duplicate submissions, transcript
delivery and restart after an interrupted recognition job. The HTTP adapter
used a loopback endpoint. Profile editing and peer routing remain unavailable
through the Windows gateway.

### What changed on Mac

- The service supports the background messaging and question workflows in the table.
  [CLI verification](../client/core/src/macos_notify/peer/installation/same_image.rs)
  runs before the parent releases original input.
- [Worktree creation](desktop-creation-worktree.md) checks the repository
  layout before publishing a new directory. The files backend supports relative
  worktree links and a restricted set of per-checkout settings. Active sparse
  checkouts, reftable, custom paths and hooks in per-checkout settings still
  require an existing checkout.
- [Leftover cleanup](native-macos-leftover-qualification.md) keeps the branch
  and requires a fresh review. A failed protection check leaves the original
  folder for manual review.
- After an external Homebrew upgrade, the running GUI checks the installed
  bundle locally. Settings shows the app, CLI and service separately.
  [Recovery](installation.md) is per component. A GUI rollback retains the
  installed CLI.

The direct command [send-verified](reference.md) checks an established local
Codex launch using original process identities and the tmux pane on both Unix
hosts. Desktop, mobile, team and tracked-agent sends keep their existing routes.

A private Apple Silicon run of the [inventory fixture](../tests/test_listing_index.py)
built the first certified generation for 20,000 saved sessions in 8.8 seconds.
A metadata-only change refreshed the witness without replacing the generation.
This measures one synthetic catalog on a development Mac. It does not measure
the time to draw the desktop or guarantee a cold-start time on other hardware.

## Updates and remote files

- The desktop resolves links using the session computer's platform and rechecks
  that computer before downloading. An offline peer or unknown platform cannot
  supply a download. Drive paths, file URIs and relative names have separate tests.
- [Update guidance](../client/core/src/updates.rs) follows the selected Stable
  or Nightly Arch package. The VCS package keeps its development workflow.
  Windows compares Nightly sequences when the installation metadata matches the
  running build. Older ZIPs without a stamped release lack that comparison.
- A partial Mac replacement identifies the affected executable or metadata.
  [Recovery](installation.md) uses the known installed cask, independently of
  the chosen update channel. The app never runs the Homebrew command itself.

## Mobile clients

Android and iOS are companion clients. Both depend on the selected gateway
for session actions, terminal access, attachments and voice. Android uses FCM
or a foreground connection and checks the installed build's channel on first
use. An existing channel preference survives an upgrade. iOS uses APNs and
TestFlight distribution. The [Android send path](../mobile/android/app/src/main/java/app/zerus/mobile/OutgoingSend.kt)
and [iOS delivery contract](../mobile/ios/README.md) each allow 45 seconds for attachment preparation
and a separate 45 seconds for submission and receipt acquisition. A failure
before submission stays unsent. An unknown transport outcome retains the
request identity. Both clients accept drive links as well as file URIs.

## Remaining verification and platform limits

| Priority | Workflow | Next check |
| --- | --- | --- |
| P3 | Windows interactive checks | Native drive, loopback UNC, ConPTY and synthetic Media Foundation H.264/AAC tests passed. Check visible Explorer windows in a signed-in desktop and microphone capture with an installed model. [Windows project folder coverage](windows-project-folders.md#native-pc-qualification) includes the private PC procedure. |
| P1 | Windows setup and updates | The installed Settings grant, manual relaunch and service reconnect passed. Background service startup after a full boot passed with the GUI closed. Check [Windows integration](desktop-windows-mode.md#windows-integration), automatic GUI relaunch after a confirmed refresh and Fast Startup in the signed-in profile. |
| P2 | Windows service handoff | Windows tests close a separate attachment sender during delivery and reopen the editor from disk after process exit. The editor keeps the attachment until the original receipt settles. Check the full flow through the installed window with a real queued task. |
| P2 | Interrupted Homebrew switch | The signed fixture, service replacement and recovery tests cover the separate steps. Check a real interrupted cask switch with a draft and a live session in an isolated Mac account. |
| P3 | Additional Mac Git layouts | Active sparse checkout and reftable require distinct index and reference publication support. Use an existing checkout for those repositories. |
| P3 | Mobile delivery | Exercise a slow upload, lost response and reconnect on both physical phones. Confirm that the original receipt is recovered without a second send. |
