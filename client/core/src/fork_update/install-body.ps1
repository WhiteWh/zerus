
# Never ask a broker to quit: a disconnected client can still have work on
# the peer. Allow its own idle timer to run and refuse a busy installation.
function WaitIdle([int]$seconds) {
    $wait = [Diagnostics.Stopwatch]::StartNew()
    $last = ''
    while ($true) {
        $holders = @(Get-InstallationHolders $Install)
        if (!$holders.Count) {
            if ($last) { Log "Installation released after $([int]$wait.Elapsed.TotalSeconds) s." }
            return $true
        }
        $remaining = [Math]::Max(0, [int][Math]::Ceiling($seconds - $wait.Elapsed.TotalSeconds))
        $current = $holders.detail -join ' | '
        if ($current -cne $last) {
            Log "Waiting for programs using the installation ($remaining s remaining): $current"
            $last = $current
        }
        $label = $holders[0].label
        if ($holders.Count -gt 1) { $label += " and $($holders.Count - 1) more" }
        if (!$remaining) {
            $script:blockedBy = $label
            Log "Timed out after $seconds s waiting for $current"
            return $false
        }
        $percent = 25 + [int](15 * (1 - $remaining / $seconds))
        Step "$remaining s remaining. Waiting for $label to close." $percent
        Pump 500
    }
}
$updateLock = Get-UpdateLock ($Install.TrimEnd('\') + '.update.lock')
try {
    $gui = Join-Path $Install 'hgs-tray.exe'
    $originals = Get-InitialSessions $Install
    Step 'Waiting for Zerus to close...' 10
    if (-not (WaitExit $ParentPid 240 'Choose Quit from the Zerus tray menu.')) {
        Finish 'Zerus stayed open. Choose Quit from the tray menu during the next update.' $true
        exit 1
    }
    # The peer broker can drain its clients and then wait for its two-minute idle timeout.
    if (-not (WaitIdle 190)) {
        Finish "Update timed out. $script:blockedBy still running." $true
        Start-Process -FilePath $gui
        exit 1
    }
    $beforeSwap = Get-SessionsBeforeSwitch $Install $originals
    Step 'Setting the current build aside...' 45
    # The old rollback copy goes only once the current build can move; a scanner or
    # indexer may hold the folder for a moment, so the move is tried for 20 seconds.
    $aside = $Install.TrimEnd('') + '.aside'
    $problem = $null
    for ($try = 0; $try -lt 40; $try++) {
        # A new process may have started during the final session checks.
        $late = @(Get-InstallationHolders $Install)
        if ($late.Count) {
            Log "Installation acquired during the switch: $($late.detail -join ' | ')"
            $problem = "$($late[0].label) is running."
            break
        }
        try { Move-Item -LiteralPath $Install -Destination $aside; $problem = $null; break }
        catch { $problem = "$_"; Pump 500 }
    }
    if ($problem) { Start-Process -FilePath $gui; Finish "Could not set the current build aside: $problem" $true; exit 1 }
    try {
        if (Test-Path -LiteralPath $Previous) { Remove-Item -LiteralPath $Previous -Recurse -Force }
        Move-Item -LiteralPath $aside -Destination $Previous
    } catch { Log "Kept the current build as $aside`: $_"; $Previous = $aside }
    Step 'Moving the new build in...' 60
    try { Move-Item -LiteralPath $New -Destination $Install }
    catch {
        $problem = "$_"
        Move-Item -LiteralPath $Previous -Destination $Install
        Start-Process -FilePath $gui; Finish "Could not move the new build in: $problem" $true; exit 1
    }
    Step 'Starting Zerus...' 70
    try { $started = StartQualifiedGui $gui }
    catch { Log "Candidate launch failed: $_"; $started = $null }
    if (!$started -or -not (Started $started)) {
        if (($started -and -not $started.HasExited) -or -not (WaitIdle 30)) {
            Finish "Zerus did not prove a live catalog. It is still running or holding files. The previous build is kept at $Previous." $true
            exit 1
        }
        Step 'Startup was not qualified. Restoring the previous build...' 90
        $failed = $Install.TrimEnd('\') + '.failed-' + [Guid]::NewGuid().ToString('N')
        Move-Item -LiteralPath $Install -Destination $failed
        Move-Item -LiteralPath $Previous -Destination $Install
        Start-Process -FilePath $gui
        Finish 'The new build did not prove a live catalog. The previous build runs again.' $true
        exit 1
    }
    Confirm-UpdatedSessions $Install $beforeSwap $started $Previous
    Log "Updated to the build in $Install."
    Remove-Item -LiteralPath $Stage -Recurse -Force -ErrorAction SilentlyContinue
    if ($banner -and $banner.Visible) { Finish "Zerus build $Build is running." $false } elseif ($banner) { $banner.Close() }
} finally {
    $updateLock.Dispose()
}
