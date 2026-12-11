# Build broker: notes for agents

Practical rules for building, publishing, delivering and testing through the
build broker (`hgs-executor broker-*`). Read them together with `README.md` and
with the `AGENT.md` an operator may keep in a broker's own folder. Each item
names a situation any broker user meets, what goes wrong in it and how to
avoid it; numbers in it are examples from real runs.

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
   `"parts": [{"name": "level1", "prefixes": ["content/levels/level1/"]}]`.
   Other fields in a part (`prefix`, `path`, `include`) are rejected as
   `unknown field`. Prefixes are relative to the output's `path`. A file
   outside every prefix belongs to no part: when consumers need "everything
   else", add an explicit part (for example `common`) whose prefixes are the
   complement.
4. **`workers` exists only at the top level** of the configuration and affects
   the whole broker, not one output.
5. **Restarting the broker interrupts every running transfer.** Pulls wait out
   a short restart (item 31); publishes from other computers fail. Before you
   stop `broker-serve` to apply a configuration change, check on the broker's
   computer that nobody is connected and nothing is publishing:
   `Get-NetTCPConnection -LocalPort <port> -State Established` lists the
   connected clients, and no `hgs-executor.exe` process with `broker-publish`
   or `broker-pull` in its command line may be running (item 39 says how to
   look without finding your own query).
6. **A scheduled task that only launches the broker shows `Ready`, not
   `Running`, after a start.** After every restart, check the `broker-serve`
   process and that the listen port answers: a start that silently did nothing
   (item 38) leaves the broker down.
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
    the device is `free`. A device a job holds is refused to every other job,
    also one with the same `by=`: two scripts of one agent never share it.
    Wait for the device by retrying `start` (item 15), not by reading the
    device's state: `expected_end` and `overdue` are estimates, and a device
    past its expected end is still held.
11. **A restarted script loses the id of the job it started.** Find the job in
    the broker's state (read only: `<state>\jobs\*.json` with
    `"state":"running"`) and finish it, or the page shows it running.
12. **An external tool can fail with exit code 0.** Some tools report a failure
    only in their output and still exit with 0. The step then looks
    successful and the next step runs against the old state: after an
    installation that did not happen, the device runs the previous build and
    the test looks like a failure of the new one. Decide each step by the
    tool's success line, not its exit code. To install the same version again,
    remove it first when the tool cannot force the installation.
13. **Give every external tool step inside a job that holds a device a time
    limit.** Any long tool step (installing, launching, capturing, collecting
    logs) can hang forever. The script then never reaches its cleanup, the job
    stays `running` and the device stays held for hours. Start such a tool as
    a separate process, wait for it with a limit and kill it when the limit
    runs out. To recover a stuck run, kill only the hung tool process, not the
    script: the script then reaches its `broker-test` or cleanup step and
    releases the device itself. Killing the script's own process skips its
    cleanup. As a last resort the broker ends a job that holds a device past
    its limit as `failed` and releases the device: `limit_minutes=` given at
    `start`, else the device's `job_limit_minutes`, else 240 minutes, counted
    from the start. A run that may take longer names its limit at `start`; a
    running job moves it with `update ID limit_minutes=N`.
14. **Leave the device as you found it.** A test that installs another build
    puts the previous one back inside the same job, before the device is
    released. Otherwise the next user tests the wrong build without noticing
    (item 12 shows how easily that goes unseen).
15. **Waiting for a busy device.** `start ... device=NAME` is refused with
    `device is busy: held by ...` while another job holds the device. A script
    that must run polls every couple of minutes up to an upper limit, neither
    failing at once nor looping tightly, and at the limit gives up with a
    clear message naming the holder.
16. **A script stopped by force leaves its device job open.**
    `Stop-Process -Force`, killing the process tree or closing its window does
    not run the script's `finally` or cleanup step, so a test job started with
    `device=` stays `running` and the device stays held. Every later test
    script then waits for the device (item 15) without any error. Before you
    stop a test or measurement script, check whether it has started its job:
    `broker-device CONFIG list` shows the device's `job` and `purpose`. Stop
    only a script that is still waiting for the device, never one that holds
    it; for a hung tool inside such a script, see item 13. If it has happened,
    finish the job yourself with `broker-job CONFIG finish ID failed
    message="..."`, then check that `broker-device CONFIG list` shows the
    device `free`. For a busy device the listing also shows `job_updated` and
    `job_silent_minutes` (when its job last started, updated or finished, and
    how long ago) and `ends_by` (when the broker ends the job itself, item 13);
    the web page marks a job silent for 15 minutes or more. Long silence hints
    at a killed script, but a long quiet step looks the same: ask the holder
    before you finish someone else's job.

## Delivering a large rebuilt artifact to another site

Any large artifact rebuilt with a small change (an application package, an
installer, an archive, a disk image, generated data, application binaries)
usually shares most of its chunks with the previous build. Delivered right,
only the changed chunks cross the link: in one run a 57 GB package arrived as
about 1 GB instead of a two-hour download. Packed or encrypted artifacts often
share their chunks too, but not all of them (item 18).

17. **Check at publication what will really travel.** `broker-publish`
    compares every file with its previous version, as a client holding the
    previous generation would, and says so: `against generation P: 56.4 GB
    reused (98.1%), 1.1 GB new data for a client holding it` (`reuse` and
    `new_bytes` in the result). The generation keeps the figure, the page
    shows it, and a pull's first line repeats it: `...; 1.1 GB of it is new
    against generation P`. `stored_new` is something else: how much the
    broker's store grew. New data far beyond the change behind it means every
    client is about to download the artifact whole: find out why (item 18)
    before anyone pulls it.
18. **Do not publish a package that is encrypted or compressed as a whole;
    publish what goes into it.** Some formats encrypt with a key stream that
    depends on the position in the file, or compress the whole stream: a
    change of a few kilobytes that shifts the content rewrites every byte
    after it. In one run 20 KB of change made a 57 GB package travel whole,
    three to four hours between sites, although the 54 GB archive inside it
    was identical apart from that shift. The broker warns about such a file:
    `its bytes look encrypted or compressed as a whole`, and about such a
    generation: `only 0.2% of this generation matches generation P`. Publish
    the package's inputs (its unpacked folder) instead and build the package
    on the receiving side (item 22). Other encrypted formats encrypt in blocks
    that follow the content and share their chunks well; the publication's
    reuse line tells which kind you have.
19. **Let the broker stop a costly mistake.** On an output that is large and
    usually changes little, set `hold_new_gb` (more new data than this) or
    `hold_reuse_below` (a percentage of reuse): a publication beyond it is
    `held`. Clients keep getting the previous generation, and the pull says
    `the newer generation ... is held until broker-confirm`. The publication
    prints the exact command (`confirm` in its result). When the change
    really was that large, the broker's operator runs it; otherwise fix the
    packaging and publish again. A held publication is not a failed one: a
    publishing script goes on with the other outputs of the same build, and
    reports the hold at its end. For a set (item 23) that is what keeps it
    whole: clients keep the previous complete set until the held output is
    confirmed, and then get the whole new set at once. `broker-confirm` says
    whether the set is now complete (`build=B2: DATA ready, CODE missing`).
20. **Give the client a local base.** The client sends only what it lacks from
    a local file, the seed:
    - Publish the new build as a new generation of the same output, with the
      same file names. A pull into the destination that holds the previous
      build rebuilds each changed file in place from its old bytes; the
      destination then keeps one version.
    - To keep both builds on a client (a separate output, or a separate
      destination), list the previous build's folder in the pull's
      `seed_from`, which is a list of folders even for one:
      `"seed_from": ["D:\\old-build"]`. A missing file is built from the file with
      the same relative path there, or else the same file name; the seed is
      only read. The same
      works for the first pull of a new output when the client already has
      the content in another form, for example unpacked from an earlier
      package: list that folder.
    - Without either, copy the previous file to the new file's path in the new
      destination before the first pull (a copy, not a link: the file is
      rebuilt in place). A copy on the same local disk costs seconds to minutes
      even for tens of gigabytes, far less than any download: when in doubt,
      give the pull a seed.
21. **Read the pull's first lines before it costs hours.** For every large file
    the pull says what will travel: `reusing 56.4 GB from seed ..., fetching
    1.1 GB`, or `no local copy to reuse; downloading 57.5 GB whole`. A whole
    download you did not expect means the base is missing: stop the pull and
    give it one (item 20). The result shows `delta` (files rebuilt from a seed)
    and `reused_bytes`.
22. **Build the artifact where it is used.** A pull configuration's
    `after_pull` (a program and its arguments) runs in the destination once
    the whole pull has succeeded, for example the packager that turns the
    pulled inputs into a local package. It gets the output, generation,
    destination and a file with the pull's result in `HGS_PULL_*` variables,
    runs again only when a later pull changed something or it failed before,
    and is stopped after `after_pull_minutes` (120 by default). A failure fails
    the pull; the pulled files stay.
23. **Outputs that must match travel as a set.** Code and the data built with
    it are often separate outputs, and a client must never combine code of one
    build with data of another. Publish each output with the same label value
    (`build=1234`) and pull them with one configuration: `"set": {"label":
    "build", "outputs": [{"output": ..., "destination": ...}, ...]}`. Either
    the configuration's own `output` and `destination` are the set's first
    output and `outputs` lists the others, or the configuration names no
    output and `outputs` lists them all. The pull takes
    the newest value every output has ready; while one output still lacks it
    (not published, or held), the pull takes the previous complete set and
    says so: `the newest set build=B2 is incomplete (DATA ready, CODE
    missing); pulling build=B1`, also in `set_note` of its result. Automation
    that must not run on an older build sets `"require_newest": true` in the
    set: such a pull then fails instead. Check `set_note` or the pulled build
    before a long run. `after_pull` runs once, after the whole set.
24. **Plan the bandwidth of whole downloads.** Between sites a link can carry
    as little as 8-30 MB/s: one to two hours for 60 GB.

## Publishing

25. **Publish only a finished folder.** `broker-publish` reads the output folder
    as it is at that moment: files a producer is still writing end up
    half-written in the generation.
26. **Older broker builds failed with `rename ... .cacnk: Access is denied`** on
    outputs with repeated data (many identical files or chunks). Current builds
    write a repeated chunk once and keep a verified copy already in the store.
    If you still see it, the executable is old: report it to the broker's
    operator and never delete store files.
27. **Large outputs** (around a million files, 150 GB and more) take tens of
    minutes to publish. Never run two publishes of the same output at once.
28. **A client loop waiting for a publication:** `broker-pull` answers `no
    ready generation` until the publication finishes, and says whether one is
    running: `a publication of it has been running since <UTC time>`, or `no
    publication of it is running`. Keep waiting in the first case; in the
    second, nothing is coming and the loop should report it rather than wait
    for hours. A generation `held until the broker's admin runs
    broker-confirm` (item 19) is not coming by itself either: report it.
    Poll every few minutes, not in a tight loop.

## Clients on other computers

29. **Use a client executable that matches the broker.** An older
    `hgs-executor` from an executor installation answers `unsupported command`
    to `broker-*`, and an older client lacks the protections of item 31. Copy
    the broker's executable into a separate client folder; do not replace an
    installed executor. Compare the SHA-256 of the executable you actually run
    with the broker's.
30. **Client identity:** `hgs-executor identity-init <folder>\identity-init.json`
    (file content `{}`) creates `<folder>\identity` and prints its
    `fingerprint`, also kept in `identity\public.json`. The operator admits it
    with `broker-access CONFIG add NAME FINGERPRINT`; with a broker that takes
    access requests the client can ask from its web page instead.
31. **`broker-pull` rides out network trouble by itself.** A request that could
    not connect, timed out or broke off (a whole file, a bundle of small
    files, a delta, a catalog page) is repeated for about two minutes of
    failures in a row; an attempt that received data starts the two minutes
    again, so a transfer that breaks now and then over hours goes on. Each
    repetition is logged as `...; retrying in 5s`. A connection that stays open
    but carries nothing for two minutes (a link that died silently) is broken
    off and resumed: `the broker sent nothing for too long`. So is one that
    slowed to a trickle, far below the rate this pull reached before: `the
    connection slowed to a crawl`. A file continues from its partial copy; a
    bundle asks again only for the files it did not install. After a longer
    outage the pull ends with the last error: run it again; it verifies the
    partial file and continues. A partial file continues only for the content
    it was started for: after a new generation replaced that file, the pull
    starts it again. In `cmd`, do not read `%ERRORLEVEL%` on the same line
    after `&`: it is expanded before the command runs.
32. **Watch a pull by what it reports.** Every 30 seconds the pull logs a
    progress line: files and bytes done of the total, bytes received of what
    the files under way need, the current rate, an estimate of the time left
    and the bytes reused from local files. `broker-pull PULLCONFIG status`
    prints the same from another shell, and says `stopped` when the pulling
    process ended without finishing. A client's web page shows the bytes
    received and the rate, with the latest line about the transfer (what will
    travel, a retry). Do not judge progress by the partial file's size or by
    the process's I/O counters: on Windows the size shown can lag far behind
    (14 GB shown while 46 GB were written), and both can stall for minutes
    while data flows. The network adapter's receive rate is a last
    resort.
33. **The web page's broker list** is the client's `brokers.json`
    (`"brokers": [{name, endpoint, broker_fingerprint}]`). Adding a broker there,
    or with the page's Add, makes it appear on the left.

## Several sites, several clocks

34. **Compare times in UTC.** Computers at different sites often keep
    different time zones, and some clocks are simply wrong; comparing local
    times of a publication on one computer with a pull on another can invent
    a gap of hours. The broker records generations (`created`) and jobs
    (`started`, `finished`) in UTC, and pull log lines start with a UTC time.
    Convert your own script's times to UTC (`(Get-Date).ToUniversalTime()`)
    before you correlate them.

## Your own scripts around the broker (Windows)

35. **PowerShell variable names are case-insensitive:** `$p = Start-Process ...`
    overwrites `$P` (for example a log path), and a later `Add-Content $P`
    writes into a file named after the process object. A loop does the same:
    `foreach ($c in ...)` overwrites `$C`, for example the path to
    `broker.json`.
36. **`Select-String` takes the pattern first and the path second:**
    `Select-String $file -SimpleMatch "text"` searches for the file name. Name
    `-Path` and `-Pattern` explicitly.
37. **Do not replace a running `.bat` file:** `cmd` reads it line by line while
    it runs. Write the new version next to it and switch after the run, or stop
    only the top `cmd` (its children keep running) and start the new file.
38. **Names with spaces or brackets do not survive `ssh ... "powershell -File
    script.ps1 -Name ..."`:** the quoting falls apart between the two shells,
    so a scheduled task named like `Build Broker (user)` arrives split, and
    `Start-ScheduledTask` finds nothing. Let the script find such names itself
    (`Get-ScheduledTask | Where-Object TaskName -like "Build Broker*"`) instead
    of passing them. `-EncodedCommand` is only a fallback: antivirus software
    may block an encoded command, and the `ssh` that sent it, when the command
    touches security settings (for example antivirus exclusions).
39. **Looking for a process by its command line finds your own query.**
    `Get-CimInstance Win32_Process | Where-Object CommandLine -like
    '*broker-pull*'` also matches the shell running that very query: "a pull
    is still running" can be a false alarm, and a script that kills what it
    finds can kill itself. Filter by the program as well
    (`Name -eq 'hgs-executor.exe'`) or leave out your own process (`$PID` and
    its parent).
40. **On a Windows SSH server the default shell is `cmd`.** In `ssh host
    "powershell -File a.ps1; Get-Content log | select -Last 5"`, `cmd` splits
    the line: `;` is no separator for it, and `|` pipes PowerShell's output
    into a `cmd` program (`'select' is not recognized`). The first command may
    run while the rest silently does not. Put the whole chain inside one
    `powershell -Command "..."`, or in a script file.
41. **Windows PowerShell 5.1 sends text piped to a native program as ASCII**
    (`$OutputEncoding`): every character outside ASCII arrives as `?`. Hand
    such text (JSON on stdin, a message with non-ASCII words) to a native
    command through a UTF-8 file, or set `$OutputEncoding =
    [System.Text.UTF8Encoding]::new($false)` first.
42. **A long pull or publish started over SSH with `Start-Process` ends with
    the SSH session**, without any output. Start it as an independent process,
    with its output redirected to a log: `Invoke-CimMethod Win32_Process
    -MethodName Create -Arguments @{CommandLine='cmd /c "... > log.txt 2>&1"'}`,
    or from a scheduled task.
