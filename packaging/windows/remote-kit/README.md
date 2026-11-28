# Zerus remote machine kit (Windows)

Turns a second Windows PC into a Zerus machine that you manage from your own
PC: SSH access by key, Zerus with its session host, and a local artifact
builder and executor with one build profile per SDK found there (Nintendo,
PlayStation, Xbox GDK, Android, and always the host itself).

The kit has two parts:

| Folder | Run it on | What it does |
| --- | --- | --- |
| `1-managing-pc` | the PC you manage **from** | builds the installer package for the other PC, then connects that PC from the report it sends back |
| `2-managed-pc` | the PC you manage (project, SDKs, devkits) | installs SSH, Zerus, the builder and the executor, and writes a report |

## Steps

1. **Managing PC:** double-click `1-managing-pc\MAKE-PACKAGE.cmd`.
   `zerus-managed-pc-installer.zip` appears on the Desktop.
2. Copy that zip to the managed PC.
3. **Managed PC:**
   1. Unpack the zip.
   2. Sign in as the person who will work there.
   3. Double-click `INSTALL.cmd`.

   `zerus-remote-<computer>-<user>.zip` appears on that person's Desktop.
4. Copy the report back.
5. **Managing PC:** drag the report onto `1-managing-pc\CONNECT.cmd`.
   The machine appears in Zerus under Machines and is checked.

From then on, sessions reach it as `hgs @<alias> …` and can launch agents
there (`hgs guide launch`). An agent on the managed PC needs its own CLI
(Claude Code, Codex, …) installed and signed in by the person there.

## Requirements

- **Network.** The managing PC reaches the managed PC on TCP 22: a shared LAN
  or a VPN (Tailscale, Firezone, WireGuard, …). The managed PC never connects
  back.
- **Windows.** Windows 10 or 11 x64 on both PCs.
- **Rights.** On the managed PC, administrator rights are needed once, for the
  SSH server. After that an ordinary account is enough.

## What it changes

**Managed PC, machine-wide (administrator, once):**

- the OpenSSH server: the Microsoft-signed MSI from the package, or the
  Windows component when the package has none;
- a firewall rule for TCP 22 from private address ranges only; the built-in
  OpenSSH rule is turned off;
- the managing PC's public key in `administrators_authorized_keys` when the
  person is an administrator.

**Managed PC, for the person (no administrator rights):**

- the managing PC's public key in `%USERPROFILE%\.ssh\authorized_keys`;
- Zerus in `%LOCALAPPDATA%\Programs\zerus-windows-x86_64`, with its session
  host started at sign-in (`hgs session-host autostart on`);
- the artifact executor in `%LOCALAPPDATA%\ZerusExecutor`, listening on
  127.0.0.1 only and started at sign-in by the task `Zerus Executor (<user>)`;
- Zerus profiles `zerus-artifact:<platform>` with their scenarios under
  `%USERPROFILE%\.local\state\hgs\sessions\artifact-executors`.

**Managing PC:**

- its SSH key: it creates `~/.ssh/id_ed25519` when it has none;
- the managed PC's host key from the report in `~/.ssh/known_hosts`;
- the machine entry (`hgs machine set`).

Re-running either part is safe: finished steps are kept, and identities and
profile settings are preserved. Reports contain no private keys or passwords.

## Build profiles

`zerus-artifact:<platform>` delivers the build folder (`artifact_relative`,
default `Build`) to the executor and runs the platform's scenario on its
device. These are found:

| Platform | Detected by | Default action |
| --- | --- | --- |
| Nintendo | `NINTENDO_SDK_ROOT`, `<drive>:\NintendoSDK`, `<drive>:\Nintendo` | `RunOnTarget.exe` on the first `.nsp` |
| PlayStation | `SCE_PROSPERO_SDK_DIR`, `SCE_ORBIS_SDK_DIR` | none |
| Xbox GDK | `GameDK`, `Program Files (x86)\Microsoft GDK` | none |
| Android | `ANDROID_HOME`, `ANDROID_SDK_ROOT`, `%LOCALAPPDATA%\Android\Sdk` | `adb install -r` on the first `.apk` |
| host | always | `zerus-run.ps1` in the build |

Set `parameters.command` in a profile to run your own deploy and test script
(relative to the build, or absolute); it gets the SDK root in the SDK's usual
variable. Scripts run as the signed-in person, not in a sandbox. The vendor
defaults are not qualified on real devkits; check them against your SDK.

An SDK in another place: run `installer.ps1 -SdkRoot X:\path` on the managed
PC.

## Removing it

On the managed PC:

1. As the person: `hgs session-host autostart off`.
2. As the person: delete the task `Zerus Executor (<user>)`, then the folders
   `%LOCALAPPDATA%\ZerusExecutor` and `%LOCALAPPDATA%\Programs\zerus-windows-x86_64`.
3. As an administrator: remove the firewall rule
   `Zerus SSH (private networks)`, and, if it is not needed otherwise, the
   OpenSSH server.

On the managing PC: remove the machine in Zerus (Machines, Remove from Zerus).
