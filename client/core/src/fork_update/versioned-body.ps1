
function Point([string]$folder) {
    # A non-recursive delete removes only the junction.
    if (Test-Path -LiteralPath $Link) { [IO.Directory]::Delete($Link) }
    New-Item -ItemType Junction -Path $Link -Target $folder | Out-Null
}
$updateLock = Get-UpdateLock (Join-Path $Root '.update.lock')
try {
    $gui = Join-Path $Link 'hgs-tray.exe'
    $previous = ([string]((Get-Item -LiteralPath $Link).Target | Select-Object -First 1)).TrimEnd('\')
    $originals = Get-InitialSessions $Link
    Step 'Waiting for Zerus to close...' 10
    if (-not (WaitExit $ParentPid 120)) { Finish 'Zerus did not quit; the update waits for the next restart.' $true; exit 1 }
    $beforeSwap = Get-SessionsBeforeSwitch $Link $originals
    Step 'Switching to the new build...' 50
    try {
        if (Test-Path -LiteralPath $Target) {
            if ($Target.TrimEnd('\') -eq $previous) { throw 'The target is still the current build.' }
            $busy = @(Get-InstallationHolders $Target)
            if ($busy.Count) { throw "Target still in use: $($busy.detail -join ' | ')" }
            Remove-Item -LiteralPath $Target -Recurse -Force
        }
        Move-Item -LiteralPath $New -Destination $Target
        Point $Target
    } catch {
        $problem = "$_"
        if (-not (Test-Path -LiteralPath $Link)) { Point $previous }
        Start-Process -FilePath $gui; Finish "Could not switch to the new build: $problem" $true; exit 1
    }
    Step 'Starting Zerus...' 70
    try { $started = StartQualifiedGui $gui }
    catch { Log "Candidate launch failed: $_"; $started = $null }
    if (!$started -or -not (Started $started)) {
        if ($started -and -not $started.HasExited) {
            Finish "Zerus did not prove a live catalog and is still running. The previous build is kept at $previous." $true
            exit 1
        }
        Point $previous
        Start-Process -FilePath $gui
        Finish "The new build did not prove a live catalog. Current points to $previous again." $true
        exit 1
    }
    Confirm-UpdatedSessions $Link $beforeSwap $started $previous
    Log "Updated: current is $Target, the previous build stays in $previous."
    Remove-Item -LiteralPath $Stage -Recurse -Force -ErrorAction SilentlyContinue
    Get-ChildItem -LiteralPath $Root -Directory -Filter 'app-*' | Where-Object { $_.Name -ne (Split-Path -Leaf $Target) -and $_.Name -ne (Split-Path -Leaf $previous) } | ForEach-Object {
        $folder = $_.FullName
        try {
            $busy = @(Get-InstallationHolders $folder)
            if ($busy.Count) { Log "Kept $folder in use by $($busy.detail -join ' | ')" }
            else { Remove-Item -LiteralPath $folder -Recurse -Force }
        } catch { Log "Kept $folder. $_" }
    }
    if ($banner -and $banner.Visible) { Finish "Zerus build $Build is running." $false } elseif ($banner) { $banner.Close() }
} finally {
    $updateLock.Dispose()
}
