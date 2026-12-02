# Build broker: notes for agents

Practical rules learned while building, publishing and testing through the build
broker (`hgs-executor broker-*`). Read them together with `README.md` and with
the `AGENT.md` an operator may keep in a broker's own folder. Each item says
what goes wrong and how to avoid it.

## Configuration (`broker.json`)

1. **The file is shared.** Other people and agents edit it too (devices,
   outputs). Read the current file right before an edit, change only your part
   and keep a `.bak-<reason>` copy.
2. **Check a changed configuration on a copy before it replaces the real one:**
   `hgs-executor broker-connection <copy.json>` or
   `hgs-executor broker-device <copy.json> list`. JSON means the file loads; a
   line starting with `broker:` is the error. A broken `broker.json` stops
   `broker-serve` from starting and makes every `broker-job` and
   `broker-publish` call fail.
3. **Output parts:**
   `"parts": [{"name": "Level1", "prefixes": ["Game/Content/Maps/Level1/"]}]`.
   Other fields in a part (`prefix`, `path`, `include`) are rejected as
   `unknown field`. Prefixes are relative to the output's `path`. A file
   outside every prefix belongs to no part: when consumers need "everything
   else", add an explicit part (for example `common`) whose prefixes are the
   complement.
4. **`workers` exists only at the top level** of the configuration and affects
   the whole broker, not one output.
5. **Restarting the broker interrupts every running transfer** (pulls and
   publishes from other computers). Before you stop `broker-serve` to apply a
   configuration change, make sure nobody is pulling or publishing.
6. **A scheduled task that only launches the broker shows `Ready`, not
   `Running`, after a start.** Check the `broker-serve` process and that the
   listen port answers.
7. **One device, one broker.** Brokers do not see each other's reservations: a
   device listed in two brokers can be reserved twice. List a device only in
   the broker of the computer it is connected to.

## Jobs and devices

8. **Check the result of every `broker-job` call**, `finish` especially. A
   `finish` that failed (for example while the configuration was invalid)
   leaves the job `running` on the page. Close a stale job with
   `broker-job CONFIG finish ID failed message="..."`.
9. **In `cmd`, `for /f ('...')` treats `=` as a separator:** `start NAME
   stage=build` arrives as `stage build` and the broker answers `expected
   KEY=VALUE, got "stage"`. Escape it: `stage^=build branch^=%BR%`.
10. **A test job with `device=` is the reservation.** Reserving the same device
    with `broker-device reserve` as well makes the broker refuse your own test
    job (`device is busy: held by ...`). Use the test job alone, finish it in a
    cleanup step that also runs when the test fails or hangs, then check that
    the device is `free`.
11. **A restarted script loses the id of the job it started.** Find the job in
    the broker's state (read only: `<state>\jobs\*.json` with
    `"state":"running"`) and finish it, or the page shows it running.

## Publishing

12. **Publish only a finished folder.** `broker-publish` reads the output folder
    as it is at that moment: files a producer is still writing end up
    half-written in the generation.
13. **Older broker builds failed with `rename ... .cacnk: Access is denied`** on
    outputs with repeated data (many identical files or chunks). Current builds
    write a repeated chunk once and keep a verified copy already in the store.
    If you still see it, the executable is old: report it to the broker's
    operator and never delete store files.
14. **Encrypted or signed packages do not deduplicate.** Any change to such a
    package produces entirely new bytes: the broker stores it whole again and
    every client downloads it whole again. Plan the bandwidth (between sites it
    can be as low as 8-30 MB/s, one to two hours for 60 GB) and avoid
    republishing a package for a small change.
15. **Large outputs** (around a million files, 150 GB and more) take tens of
    minutes to publish. Never run two publishes of the same output at once.

## Clients on other computers

16. **Use a client executable that matches the broker.** An older
    `hgs-executor` from an executor installation answers `unsupported command`
    to `broker-*`. Copy the broker's executable into a separate client folder;
    do not replace an installed executor.
17. **Client identity:** `hgs-executor identity-init <folder>\identity-init.json`
    (file content `{}`) creates `<folder>\identity` and prints its
    `fingerprint`, also kept in `identity\public.json`. The operator admits it
    with `broker-access CONFIG add NAME FINGERPRINT`; with a broker that takes
    access requests the client can ask from its web page instead.
18. **`broker-pull` resumes a dropped file by itself** for about a minute
    (network, broker restart). After a longer outage it ends with `transfer
    interrupted; pull again to resume`: run it again; it verifies the partial
    file and continues. A partial file continues only for the content it was
    started for: after a new generation replaced that file, the pull starts it
    again. In `cmd`, do not read `%ERRORLEVEL%` on the same line after `&`: it
    is expanded before the command runs.
19. **The web page's broker list** is the client's `brokers.json`
    (`"brokers": [{name, endpoint, broker_fingerprint}]`). Adding a broker there,
    or with the page's Add, makes it appear on the left.

## Your own scripts around the broker (Windows)

20. **PowerShell variable names are case-insensitive:** `$p = Start-Process ...`
    overwrites `$P` (for example a log path), and a later `Add-Content $P`
    writes into a file named after the process object.
21. **`Select-String` takes the pattern first and the path second:**
    `Select-String $file -SimpleMatch "text"` searches for the file name. Name
    `-Path` and `-Pattern` explicitly.
22. **Do not replace a running `.bat` file:** `cmd` reads it line by line while
    it runs. Write the new version next to it and switch after the run, or stop
    only the top `cmd` (its children keep running) and start the new file.
