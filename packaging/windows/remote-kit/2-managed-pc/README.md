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

## A person who never signs in

An account reached only over SSH (no Windows sign-in on this PC) has no
sign-in to start Zerus and the executor. Over SSH, an ordinary account cannot
use Task Scheduler or CIM at all, so its part must run in a scheduled task of
its own:

1. The account needs a password for Task Scheduler. A random one nobody
   learns is enough: the person logs in with their SSH key.
2. An administrator registers a one-time task under that account (logon type
   *Password*) that runs `installer.ps1 -SkipSystem -NoSignIn`. With
   `-NoSignIn` the installer starts the executor only for its check and
   registers no sign-in task.
3. The administrator then registers two start-up tasks under the account
   (logon type *Password*, trigger *At startup*):
   - `conhost.exe --headless "<executor>" executor-serve "<executor.json>"`;
   - `hgs.exe session-host keep`, also repeated every 10 minutes (it exits at
     once when a keeper already runs).

Changing the account's password later breaks these tasks: register them again
with the new one.

## Build broker (optional)

A computer that builds may also publish its outputs to people who fetch them
without Zerus: `hgs-executor broker-*` (services/artifact-executor/README.md,
"Broker pull"). After the broker configuration exists, `broker.ps1` runs it as a
task. Run by an administrator, the task starts with Windows whether or not
anyone is signed in, and the script opens the broker's ports to private
networks only; otherwise the broker runs while this account is signed in. A
stopped broker is started again within 5 minutes:

```
powershell -NoProfile -ExecutionPolicy Bypass -File broker.ps1 -Config D:\Broker\broker.json
```

`-NoSignIn` starts it now without a task (a person reached only over SSH);
`-Remove` removes the task and the firewall rule.

