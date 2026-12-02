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
5. **Restarting the broker interrupts every running transfer.** Pulls wait out
   a short restart (item 21); publishes from other computers fail. Before you
   stop `broker-serve` to apply a configuration change, check on the broker's
   computer that nobody is connected and nothing is publishing:
   `Get-NetTCPConnection -LocalPort <port> -State Established` lists the
   connected clients, and no `hgs-executor` process with `broker-publish` or
   `broker-pull` in its command line may be running.
6. **A scheduled task that only launches the broker shows `Ready`, not
   `Running`, after a start.** After every restart, check the `broker-serve`
   process and that the listen port answers: a start that silently did nothing
   (item 27) leaves the broker down.
7. **One device, one broker.** Brokers do not see each other's reservations: a
   device listed in two brokers can be reserved twice. List a device only in
   the broker of the computer it is connected to.

## Jobs and devices

8. **Check the result of every `broker-job` and `broker-test` call**, a finish
   especially. A finish that failed (for example while the configuration was
   invalid, or because a script passed a wrong configuration path) leaves the
   job `running` on the page and keeps its device. `broker-test` prints the job
   it finished (`job`, `state`, counts, `device`): no such JSON line means the
   job was not finished. After a test, read `<state>\jobs\<id>.json` and check
   that `state` is no longer `running` and that the device is `free`. Close a
   stale job with `broker-job CONFIG finish ID failed message="..."`.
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
12. **A device tool can fail with exit code 0.** Some installation tools print
    a failure (for example "same or higher version is already installed") and
    still exit with 0. The device then runs the previous build, and the run
    looks like a failed test of the new one. Decide each device step by the
    tool's success line, not its exit code. To install the same version again,
    uninstall it first when the tool has no option to force the installation.
13. **Give every device tool call inside a test job a time limit.** A device
    tool (for example a frame-capture command line) can hang forever. The
    script then never reaches its cleanup, the test job stays `running` and
    its device stays held for hours. Start such tools as separate processes,
    wait for them with a limit and kill them when it runs out. To recover a
    stuck run, kill only the hung tool process: the script then reaches its
    `broker-test` or cleanup step and releases the device itself. Killing the
    script's own process skips its cleanup.

## Publishing

14. **Publish only a finished folder.** `broker-publish` reads the output folder
    as it is at that moment: files a producer is still writing end up
    half-written in the generation.
15. **Older broker builds failed with `rename ... .cacnk: Access is denied`** on
    outputs with repeated data (many identical files or chunks). Current builds
    write a repeated chunk once and keep a verified copy already in the store.
    If you still see it, the executable is old: report it to the broker's
    operator and never delete store files.
16. **A large package travels as its changed chunks only to a client that has
    the previous version at the same path.** A repacked package, encrypted or
    signed ones included, can share most of its chunks with the previous build
    (one whose executable alone was rebuilt shared 98%); `broker-publish`
    shows it as `stored_new` against `bytes`. A pull into a destination that
    holds the previous version of the same file fetches only the missing
    chunks and rebuilds the file in place, so the destination keeps one
    version. A pull into a new destination, or of a file under a new name,
    downloads it whole. Publish a new build as a new generation of the same
    output with the same file names, or, to keep both versions on a client,
    copy the previous file to the new file's path in the new destination
    before the pull (a copy, not a link: the file is rebuilt in place).
    Between sites the bandwidth can be as low as 8-30 MB/s: one to two hours
    for 60 GB downloaded whole.
17. **Large outputs** (around a million files, 150 GB and more) take tens of
    minutes to publish. Never run two publishes of the same output at once.

## Clients on other computers

18. **Use a client executable that matches the broker.** An older
    `hgs-executor` from an executor installation answers `unsupported command`
    to `broker-*`, and an older client lacks the retries of item 21. Copy the
    broker's executable into a separate client folder; do not replace an
    installed executor. Compare the SHA-256 of the executable you actually run
    with the broker's.
19. **Client identity:** `hgs-executor identity-init <folder>\identity-init.json`
    (file content `{}`) creates `<folder>\identity` and prints its
    `fingerprint`, also kept in `identity\public.json`. The operator admits it
    with `broker-access CONFIG add NAME FINGERPRINT`; with a broker that takes
    access requests the client can ask from its web page instead.
20. **The web page's broker list** is the client's `brokers.json`
    (`"brokers": [{name, endpoint, broker_fingerprint}]`). Adding a broker there,
    or with the page's Add, makes it appear on the left.
21. **`broker-pull` waits out a dropped connection or a broker restart** for
    about two minutes: a request that could not connect, timed out or broke
    off (a whole file, a bundle of small files, a delta, a catalog page) is
    repeated, and each repetition is logged on stderr as `...; retrying in
    5s`. A connection that stays open but carries no data for two minutes (a
    link that died silently) is broken off the same way, logged as `the broker
    sent nothing for too long`. A file continues from its partial copy; a bundle asks again only for
    the files it did not install. After a longer outage the pull ends with the
    last error: run it again; it verifies the partial file and continues. A
    partial file continues only for the content it was started for: after a
    new generation replaced that file, the pull starts it again. In `cmd`, do
    not read `%ERRORLEVEL%` on the same line after `&`: it is expanded before
    the command runs.
22. **Watching a pull of a large file:** the partial file's size shown by
    Explorer or `dir` lags far behind while the file is being written. Follow
    the process's write counter instead (`WriteTransferCount` of its
    `Win32_Process`) or the pull's log.

## Your own scripts around the broker (Windows)

23. **PowerShell variable names are case-insensitive:** `$p = Start-Process ...`
    overwrites `$P` (for example a log path), and a later `Add-Content $P`
    writes into a file named after the process object. A loop does the same:
    `foreach ($c in ...)` overwrites `$C`, for example the path to
    `broker.json`.
24. **`Select-String` takes the pattern first and the path second:**
    `Select-String $file -SimpleMatch "text"` searches for the file name. Name
    `-Path` and `-Pattern` explicitly.
25. **Do not replace a running `.bat` file:** `cmd` reads it line by line while
    it runs. Write the new version next to it and switch after the run, or stop
    only the top `cmd` (its children keep running) and start the new file.
26. **A long pull or publish started over SSH with `Start-Process` ends with
    the SSH session**, without any output. Start it as an independent process,
    with its output redirected to a log: `Invoke-CimMethod Win32_Process
    -MethodName Create -Arguments @{CommandLine='cmd /c "... > log.txt 2>&1"'}`,
    or from a scheduled task.
27. **Names with spaces or brackets do not survive `ssh ... "powershell -File
    script.ps1 -Name ..."`:** the quoting falls apart between the two shells,
    so a scheduled task named like `Build Broker (user)` arrives split, and
    `Start-ScheduledTask` finds nothing. Let the script find such names itself
    (`Get-ScheduledTask | Where-Object TaskName -like "Build Broker*"`) instead
    of passing them. `-EncodedCommand` is only a fallback: antivirus software
    may block an encoded command, and the `ssh` that sent it, when the command
    touches security settings (for example antivirus exclusions).
