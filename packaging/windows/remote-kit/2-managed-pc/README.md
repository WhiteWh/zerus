# Zerus remote machine kit: managed PC

This package was built on the managing PC (`MAKE-PACKAGE`) and carries its SSH
public key.

1. Unpack the zip into any folder.
2. Sign in to Windows as the person who will work on this machine.
3. Double-click **`INSTALL.cmd`**.

Administrator rights are needed only for the machine-wide part (SSH server and
firewall):

- when the SSH server is already set up, the installer does not ask;
- otherwise Windows asks once for confirmation or an administrator's password.

When an administrator runs `INSTALL.cmd`, it asks for whom to install:

- Enter installs for the administrator;
- another account name sets up the machine-wide part now, and that person's
  part installs by itself at their next sign-in (or at once, when they are
  signed in).

At the end `zerus-remote-<computer>-<user>.zip` appears on the person's
Desktop, with a copy in `C:\ProgramData\ZerusSetup\reports`. Send that file to
the managing PC.

What it installs:

- **Machine-wide:** the OpenSSH server (key login from the managing PC only,
  port 22 from private networks only).
- **For the person:**
  - Zerus, with its session host started at sign-in;
  - a local builder and artifact executor, connected over 127.0.0.1.
- **Build profiles:** one `zerus-artifact:<platform>` profile and device per
  SDK it finds (Nintendo, PlayStation, Xbox GDK, Android), and always `host`.

Re-running is safe: finished steps are kept, identities and profile settings
are preserved. An SDK in another place:

```powershell
.\installer.ps1 -SdkRoot X:\path\to\the\SDK
```

The report contains no private keys or passwords.
