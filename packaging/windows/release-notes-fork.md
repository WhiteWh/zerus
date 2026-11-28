Windows portable build @BUILD@ of the WhiteWh/zerus fork (`whitewh/main` at `@COMMIT@`).

## Downloads

| File | What it is |
| --- | --- |
| `zerus-windows-x86_64.zip` | Zerus for Windows: desktop (`hgs-tray.exe`), `hgs` CLI and `hgs-executor.exe`. Unpack and start `hgs-tray.exe`; fork builds update themselves from then on. |
| `zerus-remote-kit-windows.zip` | **Remote machine kit**: turns a second Windows PC into a Zerus machine you manage from your own. Start with its `README.md`. |
| `hgs-executor-windows-x86_64.zip` | The artifact executor alone, for a test host without the desktop, with its multi-person installer. |
| `zerus-fork-feed.json` | The update feed fork builds read. |

## Managing another Windows PC (remote machine kit)

1. On your PC: `1-managing-pc\MAKE-PACKAGE.cmd` builds `zerus-managed-pc-installer.zip` with your SSH key, this Zerus build and OpenSSH.
2. On the other PC: unpack it and run `INSTALL.cmd` as the person who works there. No administrator rights are needed once its SSH server exists.
3. Back on your PC: drag the report it writes onto `1-managing-pc\CONNECT.cmd`. The PC appears under Machines.

The installer also finds the SDKs on that PC (Nintendo, PlayStation, Xbox GDK, Android) and makes one `zerus-artifact:<platform>` build profile for each, plus `host`. Builds and devkit runs stay on that PC; your PC only needs to reach it on TCP 22 (LAN or VPN).

## What the fork adds

- **Windows as a full peer**: SSH peers, a session host that runs without the desktop, and a persistent channel for fast remote sends (`docs/fork-windows-peers.md`).
- **Artifact executor**: delivers large builds by desync and runs scenarios on test hosts and devkits (`services/artifact-executor/README.md`).
- **Multi-person executor host**: several people's devices share one host; each person's jobs run in their own AppContainer and nobody reads another's jobs (`install-shared-executor.ps1`). It is on in builds whose AppContainer qualification passed on the release runner.
- **Self-updating Windows builds** from this fork's feed, with one rollback copy (`docs/fork-updates.md`).

Source: https://github.com/WhiteWh/zerus/tree/@COMMIT@
