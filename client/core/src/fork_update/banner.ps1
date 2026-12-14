
# -Quiet is for tests only; the updaters never pass it. No banner shows, and
# every build starts without a window.
if ($Quiet) { $PSDefaultParameterValues['Start-Process:WindowStyle'] = 'Hidden' }
$banner = $null
try {
    if ($Quiet) { throw 'quiet' }
    Add-Type -AssemblyName System.Windows.Forms, System.Drawing
    try { Add-Type -Namespace ZerusUpdate -Name Dpi -MemberDefinition '[DllImport("user32.dll")] public static extern bool SetProcessDPIAware();'; [void][ZerusUpdate.Dpi]::SetProcessDPIAware() } catch { }
    $graphics = [System.Drawing.Graphics]::FromHwnd([IntPtr]::Zero); $scale = $graphics.DpiX / 96; $graphics.Dispose()
    function Px([double]$value) { [int][Math]::Round($value * $scale) }
    function Rgb([int]$r, [int]$g, [int]$b) { [System.Drawing.Color]::FromArgb($r, $g, $b) }
    $banner = New-Object System.Windows.Forms.Form
    $banner.Text = 'Zerus update'
    $banner.FormBorderStyle = 'None'; $banner.TopMost = $true; $banner.ShowInTaskbar = $true; $banner.StartPosition = 'Manual'
    try { $banner.Icon = [System.Drawing.Icon]::ExtractAssociatedIcon((Join-Path $New 'hgs-tray.exe')) } catch { }
    $banner.BackColor = Rgb 58 61 68
    $banner.Padding = New-Object System.Windows.Forms.Padding(1)
    $banner.ClientSize = New-Object System.Drawing.Size((Px 380), (Px 104))
    $area = [System.Windows.Forms.Screen]::PrimaryScreen.WorkingArea
    $banner.Location = New-Object System.Drawing.Point(($area.Right - $banner.Width - (Px 16)), ($area.Bottom - $banner.Height - (Px 16)))
    $body = New-Object System.Windows.Forms.Panel
    $body.Dock = 'Fill'; $body.BackColor = Rgb 31 33 38
    $banner.Controls.Add($body)
    $heading = New-Object System.Windows.Forms.Label
    $heading.Text = "Updating Zerus to build $Build"; $heading.ForeColor = Rgb 236 238 241
    $heading.Font = New-Object System.Drawing.Font('Segoe UI Semibold', 10)
    $heading.SetBounds((Px 16), (Px 12), (Px 346), (Px 22))
    $status = New-Object System.Windows.Forms.Label
    $status.ForeColor = Rgb 178 182 189
    $status.Font = New-Object System.Drawing.Font('Segoe UI', 9)
    $status.SetBounds((Px 16), (Px 36), (Px 346), (Px 38))
    $track = New-Object System.Windows.Forms.Panel
    $track.BackColor = Rgb 51 54 61
    $track.SetBounds((Px 16), (Px 82), (Px 346), (Px 6))
    $fill = New-Object System.Windows.Forms.Panel
    $fill.BackColor = Rgb 76 141 255
    $fill.SetBounds(0, 0, 0, (Px 6))
    $track.Controls.Add($fill)
    $body.Controls.AddRange(@($heading, $status, $track))
    foreach ($control in @($banner, $body, $heading, $status, $track, $fill)) { $control.Add_Click({ $banner.Hide() }) }
    $banner.Show()
    [System.Windows.Forms.Application]::DoEvents()
} catch {
    $banner = $null
    if (!$Quiet) { Log "Could not show the update banner: $_" }
}
# Waits while the banner stays responsive.
function Pump([int]$milliseconds) {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    do {
        if ($banner -and $banner.Visible) { [System.Windows.Forms.Application]::DoEvents() }
        Start-Sleep -Milliseconds 50
    } while ($clock.ElapsedMilliseconds -lt $milliseconds)
}
function Step([string]$text, [int]$percent) {
    if (-not $banner) { return }
    $status.Text = $text
    $fill.Width = [int]($track.Width * [Math]::Min(100, [Math]::Max(0, $percent)) / 100)
    $banner.Refresh()
    [System.Windows.Forms.Application]::DoEvents()
}
# The result: a failure is logged and stays on screen longer, even after the
# banner was hidden.
function Finish([string]$text, [bool]$failed) {
    if ($failed) { Log $text }
    if (-not $banner) { return }
    if ($failed) {
        $fill.BackColor = Rgb 224 82 82; $status.ForeColor = Rgb 255 160 160
        if (-not $banner.Visible) { $banner.Show() }
    }
    Step $text 100
    Pump $(if ($failed) { 10000 } else { 2500 })
    $banner.Close()
}
function WaitExit([int]$id, [int]$seconds, [string]$message = 'Waiting for Zerus to close.') {
    $wait = [Diagnostics.Stopwatch]::StartNew()
    while ((Get-Process -Id $id -ErrorAction SilentlyContinue) -and $wait.Elapsed.TotalSeconds -lt $seconds) {
        $remaining = [Math]::Max(0, [int][Math]::Ceiling($seconds - $wait.Elapsed.TotalSeconds))
        Step "$remaining s remaining. $message" (10 + [int](10 * (1 - $remaining / $seconds)))
        Pump 500
    }
    -not (Get-Process -Id $id -ErrorAction SilentlyContinue)
}
# The file stays beside the installation through folder moves and junction
# changes. Only the open handle owns the lock, including during rollback.
function Get-UpdateLock([string]$path) {
    try {
        return [IO.File]::Open($path, [IO.FileMode]::OpenOrCreate, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None)
    } catch {
        $cause = $_.Exception.GetBaseException()
        if (($cause.HResult -band 0xffff) -in 32, 33) {
            Finish 'Another installer is already updating this installation.' $true
        } else {
            Log "Could not open the update lock at $path. $($cause.Message)"
            Finish 'Could not lock the installation. The update did not start.' $true
        }
        exit 1
    }
}
# Snapshot only image paths, IDs and process birth times. Never inspect
# arguments or signal holders. A name alone can cover several processes.
function Get-InstallationHolders([string]$folder) {
    $prefix = [IO.Path]::GetFullPath($folder).TrimEnd('\') + '\'
    foreach ($process in (Get-Process -ErrorAction Stop | Sort-Object Id)) {
        try {
            $path = $process.Path
            if (!$path -or !$path.StartsWith($prefix, [StringComparison]::OrdinalIgnoreCase)) { continue }
            $birth = try { $process.StartTime.ToFileTimeUtc() } catch { 'unknown' }
            [pscustomobject]@{
                label = "$([IO.Path]::GetFileName($path)) (PID $($process.Id))"
                detail = "PID $($process.Id), birth $birth, image $path"
            }
        } finally { $process.Dispose() }
    }
}
# The candidate inherits a one-launch correlation token. Only its qualified
# catalog entry can settle this start. Window creation and cached rows do not.
function StartQualifiedGui([string]$Path) {
    $script:startupNonce = [Guid]::NewGuid().ToString('N')
    $prior = $env:ZERUS_WINDOWS_UPDATE_PROOF
    try {
        $env:ZERUS_WINDOWS_UPDATE_PROOF = $script:startupNonce
        Start-Process -FilePath $Path -PassThru
    } finally {
        $env:ZERUS_WINDOWS_UPDATE_PROOF = $prior
    }
}
function HasStartupProof($process) {
    if (-not $env:LOCALAPPDATA -or $process.HasExited) { return $false }
    $path = Join-Path $env:LOCALAPPDATA 'hgdev\hgs-tray\hgs-tray.log'
    $entry = Get-Item -LiteralPath $path -ErrorAction SilentlyContinue
    if (-not $entry -or $entry.PSIsContainer -or
        ($entry.Attributes -band [IO.FileAttributes]::ReparsePoint)) { return $false }
    $file = $null
    try {
        $share = [IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete
        $file = [IO.File]::Open($path, [IO.FileMode]::Open, [IO.FileAccess]::Read, $share)
        $size = [int][Math]::Min(65536, $file.Length)
        [void]$file.Seek(-$size, [IO.SeekOrigin]::End)
        $buffer = [byte[]]::new($size)
        $count = 0
        while ($count -lt $buffer.Length) {
            $n = $file.Read($buffer, $count, $buffer.Length - $count)
            if ($n -eq 0) { break }
            $count += $n
        }
        $text = [Text.Encoding]::UTF8.GetString($buffer, 0, $count)
        $proof = '(?m)^\d+ zerus-client: startup pid=' + $process.Id +
            ' outcome=qualified reason=owned_live_catalog detail=' + $script:startupNonce + '\r?$'
        return ($text -cmatch $proof) -and -not $process.HasExited
    } catch { return $false } finally { if ($file) { $file.Dispose() } }
}
function Started($process) {
    $watch = [Diagnostics.Stopwatch]::StartNew()
    while ($watch.Elapsed.TotalSeconds -lt 85) {
        if ($process.HasExited) { return $false }
        if (HasStartupProof $process) { return $true }
        Step 'Waiting for the live Zerus catalog...' (70 + [int]($watch.Elapsed.TotalSeconds / 5))
        Pump 250
    }
    return $false
}

# Both host queries use the existing authenticated pipe. Neither starts a host.
function Read-HostReply([string]$folder, [string]$arguments) {
    $probe = New-Object Diagnostics.Process
    $probe.StartInfo.FileName = Join-Path $folder 'hgs.exe'
    $probe.StartInfo.Arguments = $arguments
    $probe.StartInfo.UseShellExecute = $false
    $probe.StartInfo.CreateNoWindow = $true
    $probe.StartInfo.RedirectStandardOutput = $true
    $probe.StartInfo.StandardOutputEncoding = [Text.Encoding]::UTF8
    $probe.StartInfo.RedirectStandardError = $true
    try {
        if (-not $probe.Start()) { throw 'Could not start the host query.' }
        $output = $probe.StandardOutput.ReadToEndAsync()
        $errors = $probe.StandardError.ReadToEndAsync()
        $clock = [Diagnostics.Stopwatch]::StartNew()
        while (!$probe.HasExited -or !$output.IsCompleted -or !$errors.IsCompleted) {
            if ($clock.Elapsed.TotalSeconds -ge 12) {
                if (!$probe.HasExited) { $probe.Kill() } # Only this short-lived query.
                throw 'Host query timed out.'
            }
            Pump 75
        }
        if ($probe.ExitCode -ne 0 -or !$output.Result -or $output.Result.Length -gt 2MB) {
            throw 'Host query failed.'
        }
        $output.Result | ConvertFrom-Json
    } finally { $probe.Dispose() }
}
function Get-SessionSnapshot([string]$folder) {
    $reply = Read-HostReply $folder '__host status'
    if ($reply.running -isnot [bool]) { throw 'No confirmed host status.' }
    if (!$reply.running) {
        if ($null -ne $reply.host -or $null -ne $reply.status) { throw 'Conflicting host status.' }
        Log 'No session host is running.'
        return $null
    }
    $count = $reply.status.sessions
    if (($count -isnot [int] -and $count -isnot [long]) -or $count -lt 0 -or
        ($reply.host.pid -isnot [int] -and $reply.host.pid -isnot [long]) -or $reply.host.pid -le 0) {
        throw 'Incomplete host status.'
    }
    $owner = Get-Process -Id $reply.host.pid -ErrorAction Stop
    [void]$owner.Handle
    if ($owner.HasExited -or [string]$owner.StartTime.ToFileTimeUtc() -cne $reply.host.created) {
        throw 'The session host changed during the check.'
    }
    $listing = (Read-HostReply $folder '__host call "{\"op\":\"list\"}"').ok
    if ($owner.HasExited -or $listing.panes -isnot [array] -or $listing.sessions -isnot [array] -or
        $listing.panes.Count -ne $count -or $listing.sessions.Count -ne $count) {
        throw 'Incomplete session host listing.'
    }
    $sessions = @{}
    foreach ($row in $listing.sessions) {
        if ($row.id -isnot [string] -or !$row.id -or $row.name -isnot [string] -or !$row.name -or
            $row.launch_id -isnot [string] -or !$row.launch_id -or $sessions.ContainsKey($row.id)) {
            throw 'Invalid session identity.'
        }
        $sessions[$row.id] = $row
    }
    $panes = @{}
    foreach ($pane in $listing.panes) {
        $row = $sessions[$pane.session_id]
        if (!$row -or $row.name -cne $pane.session -or $pane.pane -isnot [string] -or !$pane.pane -or
            ($pane.pid -isnot [int] -and $pane.pid -isnot [long]) -or $pane.pid -le 0 -or
            $pane.run_marker -isnot [string] -or $pane.dead -isnot [bool] -or $pane.dead -or
            $panes.ContainsKey($row.id)) {
            throw 'Incomplete or stopped terminal.'
        }
        $supervisor = Get-Process -Id $pane.pid -ErrorAction Stop
        [void]$supervisor.Handle
        if ($supervisor.HasExited) { throw 'Terminal supervisor exited.' }
        $panes[$row.id] = [pscustomobject]@{
            process = $supervisor
            pane = $pane.pane
            launch = $row.launch_id
            run = $pane.run_marker
        }
    }
    Log "Session host $($owner.Id), birth $($reply.host.created), $count terminals."
    [pscustomobject]@{ owner = $owner; panes = $panes }
}
function Test-SessionContinuity([string]$folder, $original, [ref]$next) {
    try {
        $current = Get-SessionSnapshot $folder
        if ($null -ne $next) { $next.Value = $current }
        if (!$original -or !$original.panes.Count) { return $true }
        if ($original.owner.HasExited) {
            Log "Session host $($original.owner.Id) exited with code $($original.owner.ExitCode)."
            return $false
        }
        if (!$current -or $current.owner.Id -ne $original.owner.Id) { return $false }
        foreach ($key in $original.panes.Keys) {
            $prior = $original.panes[$key]
            $live = $current.panes[$key]
            if (!$live -or $prior.process.HasExited -or $prior.process.Id -ne $live.process.Id -or
                $prior.pane -cne $live.pane -or $prior.launch -cne $live.launch -or $prior.run -cne $live.run) {
                Log "Terminal $key changed during the update."
                return $false
            }
        }
        return $true
    } catch {
        Log 'Could not confirm the session host and terminal inventory.'
        return $false
    }
}
# Resolve the CLI through the active folder each time. In a versioned
# installation the same junction names a different build after the switch.
function Get-InitialSessions([string]$folder) {
    try {
        Get-SessionSnapshot $folder
    } catch {
        Finish 'Could not verify the running session host. The current build is kept.' $true
        exit 1
    }
}
function Get-SessionsBeforeSwitch([string]$folder, $originals) {
    # Include terminals opened while the owner was preparing to quit.
    $beforeSwap = $null
    if (-not (Test-SessionContinuity $folder $originals ([ref]$beforeSwap))) {
        Start-Process -FilePath (Join-Path $folder 'hgs-tray.exe')
        Finish 'Could not confirm terminal continuity. The previous build reopened.' $true
        exit 1
    }
    $beforeSwap
}
function Confirm-UpdatedSessions([string]$folder, $beforeSwap, $started, [string]$rollback) {
    if (-not (Test-SessionContinuity $folder $beforeSwap)) {
        Finish "Could not confirm terminal continuity after startup. The previous build is kept at $rollback." $true
        exit 1
    }
    if ($started.HasExited) {
        Finish "Zerus exited during the terminal check. The previous build is kept at $rollback." $true
        exit 1
    }
}
