# Zerus remote machine kit: managing PC

## 1. Build the package for the managed PC

Double-click **`MAKE-PACKAGE.cmd`**. It:

- takes this PC's SSH public key, or creates `~/.ssh/id_ed25519` when there
  is none;
- downloads the current Zerus Windows build from the fork feed and checks its
  SHA-256;
- downloads the latest Microsoft-signed OpenSSH MSI and checks its signature;
- writes `zerus-managed-pc-installer.zip` to the Desktop.

Send that zip to the managed PC.

Without internet: `make-package.ps1 -Offline`. The managed PC then downloads
Zerus itself and installs SSH through Windows Update, which is slower.

## 2. Connect the managed PC

When `zerus-remote-<computer>-<user>.zip` comes back, drag it onto
**`CONNECT.cmd`**. It:

- lists the steps that failed over there, if any;
- pins the SSH host key from the report in `~/.ssh/known_hosts`;
- picks the reported address that answers on port 22;
- adds the computer to Zerus (`hgs machine set`) and checks it
  (`hgs machine check`).

To choose the address or the name yourself:

```powershell
.\connect.ps1 -Report <zip> -Address 10.0.0.7 -Alias lab-pc
```
