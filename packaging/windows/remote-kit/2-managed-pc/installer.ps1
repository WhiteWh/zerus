<#
Zerus managed-PC installer: SSH access for the managing PC, Zerus, and a
local builder + artifact executor with one profile per detected platform
(Nintendo, PlayStation, Xbox GDK, Android; always the host itself).

Built by 1-managing-pc\make-package.ps1, which puts the managing PC's SSH
keys (payload\authorized_keys) and optionally Zerus and OpenSSH into payload.
Who runs it does not matter:

- Run by the person who will use the machine (no administrator rights needed):
  installs everything for that person. If the machine has no SSH server yet,
  Windows asks once for an administrator's password.
- Run by an administrator: asks for whom to install. For another person it
  sets up the machine-wide part now and the person's part runs by itself at
  that person's next sign-in (or at once, if they are signed in).

Re-running is safe. The report zerus-remote-<computer>-<user>.zip lands on the
person's Desktop and in C:\ProgramData\ZerusSetup\reports. Never collected:
private keys, passwords, project files.
#>
param(
    [ValidateSet('', 'System', 'User')][string]$Stage = '',
    [string]$ForUser = '',
    [string]$TargetUser = '',
    [string]$TargetSid = '',
    [string]$TargetProfile = '',
    [string]$StageFor = '',
    [string]$ResultFile = '',
    [switch]$FromTask,
    [string]$SdkRoot = '',
    [string]$ZerusDir = '',
    [string]$ExecutorRoot = '',
    [string]$StateRoot = '',
    [string]$OutDir = '',
    [int]$Port = 0,
    [string]$TaskName = 'Zerus Executor',
    [switch]$SkipSystem,
    [switch]$SkipZerus,
    # The person never signs in here (reached only over SSH): no sign-in task;
    # the executor starts for the check and an administrator registers its
    # start-up task (see README, "A person who never signs in").
    [switch]$NoSignIn
)
$ErrorActionPreference = 'Stop'
$here = $PSScriptRoot
$payload = Join-Path $here 'payload'
$setupHome = Join-Path $env:ProgramData 'ZerusSetup'
$setupTask = 'Zerus Setup'
$sshRule = 'Zerus SSH (private networks)'

function Say([string]$text, [string]$color = 'Gray') { Write-Host $text -ForegroundColor $color }
function Write-Json([string]$path, $value) { $value | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $path -Encoding ascii }
function Me { [Security.Principal.WindowsIdentity]::GetCurrent() }
function Resolve-Account([string]$name) {
    $name = $name.Trim().TrimStart('.\')
    $sid = $null
    foreach ($candidate in @($name, "$env:COMPUTERNAME\$name") | Select-Object -Unique) {
        try { $sid = (New-Object Security.Principal.NTAccount($candidate)).Translate([Security.Principal.SecurityIdentifier]).Value; break } catch { }
    }
    if (-not $sid) { throw "account '$name' not found" }
    $full = (New-Object Security.Principal.SecurityIdentifier($sid)).Translate([Security.Principal.NTAccount]).Value
    $profile = (Get-CimInstance Win32_UserProfile -Filter "SID='$sid'" -ErrorAction SilentlyContinue).LocalPath
    [pscustomobject]@{ Name = $full; Sid = $sid; Profile = $profile }
}
function Test-AdminMember([string]$sid) {
    if ($sid -eq [Security.Principal.WindowsIdentity]::GetCurrent().User.Value) {
        # Under UAC the group is deny-only and missing from .NET's list; whoami also
        # shows membership through a domain group, which sshd counts as administrator.
        if ((& "$env:SystemRoot\System32\whoami.exe" /groups /fo csv | Out-String) -match 'S-1-5-32-544') { return $true }
    }
    # A domain account may be an administrator through a domain group: ask for its
    # logon token (Kerberos S4U), which lists that membership as sshd sees it.
    try {
        $upn = ([ADSI]"LDAP://<SID=$sid>").Properties['userPrincipalName'].Value
        if ($upn) {
            $token = New-Object Security.Principal.WindowsIdentity($upn)
            return [bool]($token.Groups | Where-Object { $_.Value -eq 'S-1-5-32-544' })
        }
    } catch { }
    try {
        $members = @(Get-LocalGroupMember -SID 'S-1-5-32-544' -ErrorAction Stop | ForEach-Object { $_.SID.Value })
        return $members -contains $sid
    } catch {
        # Get-LocalGroupMember fails on orphaned or cloud members; ask ADSI instead
        $group = [ADSI]"WinNT://./$((New-Object Security.Principal.SecurityIdentifier('S-1-5-32-544')).Translate([Security.Principal.NTAccount]).Value.Split('\')[-1]),group"
        foreach ($m in @($group.Invoke('Members'))) {
            $bytes = $m.GetType().InvokeMember('objectSid', 'GetProperty', $null, $m, $null)
            if ($bytes -and (New-Object Security.Principal.SecurityIdentifier($bytes, 0)).Value -eq $sid) { return $true }
        }
        return $false
    }
}
function Get-ManagingKeys {
    $file = Join-Path $payload 'authorized_keys'
    if (-not (Test-Path $file)) { return @() }
    @(Get-Content -LiteralPath $file | ForEach-Object { $_.Trim() } | Where-Object { $_ -match '^(ssh-|ecdsa-|sk-)' })
}
function Add-Keys([string]$file, [string[]]$keys) {
    New-Item -ItemType Directory -Force -Path (Split-Path $file) | Out-Null
    $have = if (Test-Path $file) { @(Get-Content -LiteralPath $file) } else { @() }
    foreach ($k in $keys) { if ($have -notcontains $k) { Add-Content -LiteralPath $file -Value $k -Encoding ascii } }
}
function Get-ZerusZip {
    $local = Get-ChildItem -LiteralPath $payload -Filter 'zerus-windows-x86_64*.zip' -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($local) { return $local.FullName }
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    $feed = Invoke-RestMethod -UseBasicParsing 'https://github.com/WhiteWh/zerus/releases/latest/download/zerus-fork-feed.json'
    if ($feed.url -notlike 'https://github.com/WhiteWh/zerus/releases/download/*') { throw "unexpected Zerus download URL $($feed.url)" }
    $out = Join-Path $env:TEMP "zerus-windows-x86_64-$($feed.build).zip"
    if (-not (Test-Path $out) -or (Get-FileHash $out -Algorithm SHA256).Hash.ToLower() -ne $feed.sha256) {
        Invoke-WebRequest -UseBasicParsing -Uri $feed.url -OutFile $out
    }
    if ((Get-FileHash $out -Algorithm SHA256).Hash.ToLower() -ne $feed.sha256) { throw 'downloaded Zerus does not match its published SHA-256' }
    $out
}
function Test-SystemReady {
    $s = Get-Service sshd -ErrorAction SilentlyContinue
    $rule = Get-NetFirewallRule -DisplayName $sshRule -ErrorAction SilentlyContinue
    return ($s -and $s.Status -eq 'Running' -and $s.StartType -eq 'Automatic' -and $rule)
}

# =====================================================================
# Stage System (elevated): SSH server, firewall, key for the target user,
# cleanup of an earlier administrator install, optional hand-over task.
# =====================================================================
if ($Stage -eq 'System') {
    $r = [ordered]@{}
    function Step([string]$name, [scriptblock]$body) {
        try { $v = & $body; $r[$name] = [ordered]@{ ok = $true; detail = "$v" } }
        catch { $r[$name] = [ordered]@{ ok = $false; detail = $_.Exception.Message } }
    }
    Step 'sshd-installed' {
        if (Get-Service sshd -ErrorAction SilentlyContinue) { return 'already installed' }
        $msi = Get-ChildItem -LiteralPath $payload -Filter 'OpenSSH-Win64-*.msi' -ErrorAction SilentlyContinue | Select-Object -First 1
        if (-not $msi) {
            # no MSI in the package: the Windows component (slow, via Windows Update)
            $cap = Get-WindowsCapability -Online -Name 'OpenSSH.Server*' | Select-Object -First 1
            Add-WindowsCapability -Online -Name $cap.Name | Out-Null
            if (-not (Get-Service sshd -ErrorAction SilentlyContinue)) { throw 'sshd service missing after the Windows component install' }
            return 'installed the Windows component'
        }
        $sig = Get-AuthenticodeSignature $msi.FullName; if ($sig.Status -ne 'Valid' -or $sig.SignerCertificate.Subject -notlike 'CN=Microsoft Corporation*') { throw 'OpenSSH MSI is not signed by Microsoft' }
        $p = Start-Process msiexec.exe -ArgumentList "/i `"$($msi.FullName)`" /qn /norestart ADDLOCAL=Server" -Wait -PassThru
        if ($p.ExitCode -notin 0, 3010) { throw "msiexec exited $($p.ExitCode)" }
        if (-not (Get-Service sshd -ErrorAction SilentlyContinue)) { throw 'sshd service missing after MSI install' }
        "installed $($msi.Name)"
    }
    Step 'sshd-running' {
        Set-Service -Name sshd -StartupType Automatic
        Start-Service sshd
        (Get-Service sshd).Status
    }
    Step 'firewall-ssh' {
        Get-NetFirewallRule -Name 'OpenSSH-Server-In-TCP' -ErrorAction SilentlyContinue | Disable-NetFirewallRule
        if (-not (Get-NetFirewallRule -DisplayName $sshRule -ErrorAction SilentlyContinue)) {
            New-NetFirewallRule -DisplayName $sshRule -Direction Inbound -Protocol TCP -LocalPort 22 `
                -RemoteAddress 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16, 100.64.0.0/10 -Action Allow -Profile Any | Out-Null
        }
        'port 22 from private networks'
    }
    Step 'managing-key' {
        $keys = Get-ManagingKeys
        if (-not $keys) { return 'no managing keys in the package' }
        $done = @()
        $files = @()
        if ($TargetProfile -and (Test-Path $TargetProfile)) { $files += , @((Join-Path $TargetProfile '.ssh\authorized_keys'), $TargetSid) }
        if (Test-AdminMember $TargetSid) { $files += , @("$env:ProgramData\ssh\administrators_authorized_keys", '') }
        foreach ($pair in $files) {
            $file, $owner = $pair
            Add-Keys $file $keys
            $grants = @('/grant', '*S-1-5-32-544:F', '/grant', '*S-1-5-18:F')
            if ($owner) { $grants += @('/grant', "*${owner}:F") }
            & icacls $file /inheritance:r @grants | Out-Null
            if ($owner) { & icacls $file /setowner "*$owner" | Out-Null }
            $done += $file
        }
        Restart-Service sshd
        if ($done) { $done -join '; ' } else { 'the person has no profile yet; their own install adds the key' }
    }
    Step 'old-admin-install' {
        # An earlier version installed the executor for the administrator in C:\ZerusExecutor.
        $removed = @()
        foreach ($t in @(Get-ScheduledTask -TaskName 'Zerus Executor*' -ErrorAction SilentlyContinue)) {
            if ($t.Actions.Execute -like 'C:\ZerusExecutor\*') {
                Stop-ScheduledTask -InputObject $t -ErrorAction SilentlyContinue
                Unregister-ScheduledTask -InputObject $t -Confirm:$false
                $removed += "task of $($t.Principal.UserId)"
            }
        }
        Get-Process hgs-executor -ErrorAction SilentlyContinue | Where-Object { $_.Path -like 'C:\ZerusExecutor\*' } | Stop-Process -Force -ErrorAction SilentlyContinue
        if (Test-Path 'C:\ZerusExecutor') { Remove-Item -Recurse -Force 'C:\ZerusExecutor' -ErrorAction SilentlyContinue; $removed += 'C:\ZerusExecutor' }
        if ($removed) { $removed -join '; ' } else { 'nothing to remove' }
    }
    Step 'setup-folder' {
        New-Item -ItemType Directory -Force -Path (Join-Path $setupHome 'reports') | Out-Null
        & icacls (Join-Path $setupHome 'reports') /grant '*S-1-5-32-545:(OI)(CI)M' | Out-Null
        # The SSH server's folder is closed to ordinary users: publish its public host key for the report.
        $pub = "$env:ProgramData\ssh\ssh_host_ed25519_key.pub"
        if (Test-Path $pub) { Copy-Item -LiteralPath $pub -Destination (Join-Path $setupHome 'ssh_host_ed25519_key.pub') -Force }
        'ready'
    }
    if ($StageFor) {
        Step 'hand-over' {
            $copy = Join-Path $setupHome 'installer'
            if (Test-Path $copy) { Remove-Item -Recurse -Force $copy }
            New-Item -ItemType Directory -Force -Path $copy | Out-Null
            Copy-Item -Path (Join-Path $here '*') -Destination $copy -Recurse -Force
            & icacls $copy /grant '*S-1-5-32-545:(OI)(CI)RX' | Out-Null
            $script = Join-Path $copy 'installer.ps1'
            $action = New-ScheduledTaskAction -Execute 'powershell.exe' -Argument "-NoProfile -ExecutionPolicy Bypass -WindowStyle Minimized -File `"$script`" -Stage User -FromTask" -WorkingDirectory $copy
            $trigger = New-ScheduledTaskTrigger -AtLogOn -User $StageFor
            $principal = New-ScheduledTaskPrincipal -UserId $StageFor -LogonType Interactive -RunLevel Limited
            $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit (New-TimeSpan -Hours 1)
            Register-ScheduledTask -TaskName $setupTask -Action $action -Trigger $trigger -Principal $principal -Settings $settings -Force -ErrorAction Stop | Out-Null
            $signedIn = [bool](Get-CimInstance Win32_Process -Filter "Name='explorer.exe'" | Where-Object {
                    (Invoke-CimMethod -InputObject $_ -MethodName GetOwnerSid).Sid -eq $TargetSid })
            if ($signedIn) { Start-ScheduledTask -TaskName $setupTask; "started now in $StageFor's session" } else { "runs at $StageFor's next sign-in" }
        }
    }
    Write-Json $ResultFile $r
    return
}

# =====================================================================
# Stage User: everything for the signed-in person, no administrator rights.
# =====================================================================
if ($Stage -eq 'User') {
    if (-not $ZerusDir) { $ZerusDir = Join-Path $env:LOCALAPPDATA 'Programs\zerus-windows-x86_64' }
    if (-not $ExecutorRoot) { $ExecutorRoot = Join-Path $env:LOCALAPPDATA 'ZerusExecutor' }
    if (-not $StateRoot) { $StateRoot = Join-Path $env:USERPROFILE '.local\state\hgs\sessions' }
    if (-not $OutDir) { $OutDir = [Environment]::GetFolderPath('Desktop') }
    $marker = Join-Path $ExecutorRoot 'installed.ok'
    if ($FromTask -and (Test-Path $marker)) { return }

    $report = [ordered]@{ schema = 3; at = (Get-Date).ToString('o'); computer = $env:COMPUTERNAME; user = (Me).Name; steps = [ordered]@{} }
    function Step([string]$name, [scriptblock]$body) {
        Say "== $name" Cyan
        try {
            $v = & $body
            $report.steps[$name] = [ordered]@{ ok = $true; detail = $v }
            Say '   ok' Green
        } catch {
            $report.steps[$name] = [ordered]@{ ok = $false; detail = $_.Exception.Message }
            Say "   FAILED: $($_.Exception.Message)" Red
        }
    }
    function Read-Fingerprint([string]$identity) { (Get-Content -LiteralPath (Join-Path $identity 'public.json') -Raw | ConvertFrom-Json).fingerprint }

    Step 'system' {
        $os = Get-CimInstance Win32_OperatingSystem
        $s = Get-Service sshd -ErrorAction SilentlyContinue
        [ordered]@{
            windows = "$($os.Caption) $($os.Version)"
            administrator_member = (Test-AdminMember (Me).User.Value)
            addresses = @(Get-NetIPAddress -AddressFamily IPv4 | Where-Object { $_.IPAddress -notlike '127.*' -and $_.IPAddress -notlike '169.254.*' } | ForEach-Object { "$($_.InterfaceAlias)=$($_.IPAddress)" })
            networks = @(Get-NetConnectionProfile -ErrorAction SilentlyContinue | ForEach-Object { "$($_.InterfaceAlias)=$($_.NetworkCategory)" })
            sshd = if ($s) { "$($s.Status) $($s.StartType)" } else { 'missing' }
            ssh_host_key = "$(@("$env:ProgramData\ssh\ssh_host_ed25519_key.pub", (Join-Path $setupHome 'ssh_host_ed25519_key.pub')) | ForEach-Object { Get-Content -LiteralPath $_ -Raw -ErrorAction SilentlyContinue } | Select-Object -First 1)".Trim()
        }
    }

    Step 'ssh-key' {
        $keys = Get-ManagingKeys
        if (-not $keys) { throw 'no managing keys in the package (build it with 1-managing-pc\MAKE-PACKAGE.cmd)' }
        $file = Join-Path $env:USERPROFILE '.ssh\authorized_keys'
        Add-Keys $file $keys
        & icacls $file /inheritance:r /grant "*$((Me).User.Value):F" /grant '*S-1-5-18:F' /grant '*S-1-5-32-544:F' | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "icacls exited $LASTEXITCODE" }
        "$($keys.Count) key(s) for $env:USERNAME"
    }

    $hgs = Join-Path $env:USERPROFILE '.local\bin\hgs.exe'
    if (-not $SkipZerus) {
        Step 'zerus' {
            $parent = Split-Path $ZerusDir
            New-Item -ItemType Directory -Force -Path $parent | Out-Null
            if (-not (Test-Path (Join-Path $ZerusDir 'hgs.exe'))) {
                Expand-Archive -LiteralPath (Get-ZerusZip) -DestinationPath $parent -Force
            }
            & (Join-Path $ZerusDir 'hgs.exe') session-host install | Out-Null
            if ($LASTEXITCODE -ne 0) { throw "hgs session-host install exited $LASTEXITCODE" }
            & $hgs session-host autostart on | Out-Null
            if ($LASTEXITCODE -ne 0) { throw "hgs session-host autostart on exited $LASTEXITCODE" }
            [ordered]@{ folder = $ZerusDir; cli = $hgs; version = (& $hgs --version 2>&1 | Out-String).Trim() }
        }
    }

    $bin = Join-Path $ExecutorRoot 'bin'
    $exe = Join-Path $bin 'hgs-executor.exe'
    $config = Join-Path $ExecutorRoot 'executor.json'
    Step 'executor-binary' {
        New-Item -ItemType Directory -Force -Path $bin, (Join-Path $ExecutorRoot 'state') | Out-Null
        $source = Join-Path $ZerusDir 'hgs-executor.exe'
        if (-not (Test-Path $source)) {
            $tmp = Join-Path $env:TEMP 'zerus-executor-unpack'
            if (Test-Path $tmp) { Remove-Item -Recurse -Force $tmp }
            Expand-Archive -LiteralPath (Get-ZerusZip) -DestinationPath $tmp
            $source = Join-Path $tmp 'zerus-windows-x86_64\hgs-executor.exe'
        }
        Get-ScheduledTask -TaskName "$TaskName ($env:USERNAME)" -ErrorAction SilentlyContinue | Stop-ScheduledTask -ErrorAction SilentlyContinue
        Get-Process hgs-executor -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe } | Stop-Process -Force
        Start-Sleep -Seconds 1
        Copy-Item -LiteralPath $source -Destination $exe -Force
        (Get-FileHash $exe -Algorithm SHA256).Hash.ToLower()
    }

    $executorIdentity = Join-Path $ExecutorRoot 'identity'
    $builderDir = Join-Path $StateRoot 'artifact-executors\builder'
    $builderIdentity = Join-Path $builderDir 'identity'
    Step 'identities' {
        foreach ($pair in @(@($ExecutorRoot, $executorIdentity), @($builderDir, $builderIdentity))) {
            $dir, $identity = $pair
            New-Item -ItemType Directory -Force -Path $dir | Out-Null
            if (-not (Test-Path (Join-Path $identity 'public.json'))) {
                '{}' | Set-Content -LiteralPath (Join-Path $dir 'identity-init.json') -Encoding ascii
                & $exe identity-init (Join-Path $dir 'identity-init.json') | Out-Null
                if ($LASTEXITCODE -ne 0) { throw "identity-init failed in $dir" }
            }
        }
        [ordered]@{ executor = (Read-Fingerprint $executorIdentity); builder = (Read-Fingerprint $builderIdentity) }
    }
    try { $executorFp = Read-Fingerprint $executorIdentity; $builderFp = Read-Fingerprint $builderIdentity } catch { $executorFp = ''; $builderFp = '' }
    if (-not $executorFp -or -not $builderFp) {
        Say 'Without identities the rest cannot work; the report is collected anyway.' Red
        $report.ok = $false
    }

    # Platforms: each found SDK gets a device, a scenario and a Zerus profile.
    $platforms = @()
    Step 'platforms' {
        function First-Existing($paths) { @($paths | Where-Object { $_ -and (Test-Path $_) } | Select-Object -Unique) }
        function Env-All([string]$name) { @([Environment]::GetEnvironmentVariable($name, 'User'), [Environment]::GetEnvironmentVariable($name, 'Machine'), [Environment]::GetEnvironmentVariable($name, 'Process')) | Where-Object { $_ } }
        $drives = @(Get-PSDrive -PSProvider FileSystem | Where-Object { $_.Free -ne $null } | ForEach-Object Root)
        $found = @()

        # Nintendo (Switch): <root>\Tools\CommandLineTools
        $nin = @(Env-All 'NINTENDO_SDK_ROOT')
        if ($SdkRoot) { $nin = @($SdkRoot) + $nin }
        foreach ($d in $drives) {
            foreach ($b in 'NintendoSDK', 'Nintendo', 'Nintendo\SDK', 'SDK\Nintendo', 'SDK\NintendoSDK') {
                $p = Join-Path $d $b
                if (Test-Path $p) { $nin += $p; $nin += @(Get-ChildItem -LiteralPath $p -Directory -Recurse -Depth 3 -ErrorAction SilentlyContinue | ForEach-Object FullName) }
            }
        }
        $nin = @($nin | Where-Object { $_ -and (Test-Path (Join-Path $_ 'Tools\CommandLineTools')) } | Select-Object -Unique)
        if ($nin) { $found += [ordered]@{ name = 'switch'; device = 'switch-devkit'; adapter = 'nintendo-sdk'; sdk = $nin[0]; sdk_env = 'NINTENDO_SDK_ROOT'; default = 'Nintendo: RunOnTarget.exe on the first .nsp' } }

        # PlayStation
        foreach ($pair in @(@('ps5', 'SCE_PROSPERO_SDK_DIR'), @('ps4', 'SCE_ORBIS_SDK_DIR'))) {
            $root = @(First-Existing (Env-All $pair[1]))
            if ($root) { $found += [ordered]@{ name = $pair[0]; device = "$($pair[0])-devkit"; adapter = 'playstation-sdk'; sdk = $root[0]; sdk_env = $pair[1]; default = '' } }
        }

        # Xbox GDK
        $gdk = @(First-Existing (@(Env-All 'GameDK') + @(Env-All 'GameDKLatest') + "${env:ProgramFiles(x86)}\Microsoft GDK"))
        if ($gdk) { $found += [ordered]@{ name = 'xbox'; device = 'xbox-devkit'; adapter = 'xbox-gdk'; sdk = $gdk[0]; sdk_env = 'GameDK'; default = '' } }

        # Android
        $android = @(First-Existing (@(Env-All 'ANDROID_HOME') + @(Env-All 'ANDROID_SDK_ROOT') + (Join-Path $env:LOCALAPPDATA 'Android\Sdk')))
        $android = @($android | Where-Object { Test-Path (Join-Path $_ 'platform-tools\adb.exe') })
        if ($android) { $found += [ordered]@{ name = 'android'; device = 'android-device'; adapter = 'android-adb'; sdk = $android[0]; sdk_env = 'ANDROID_HOME'; default = 'Android: adb install -r on the first .apk' } }

        $script:platforms = $found
        if (-not $found) { return 'no console or mobile SDK found; only the host profile is created' }
        @($found | ForEach-Object { "$($_.name): $($_.sdk)" })
    }

    Step 'executor-config' {
        $chosen = $Port
        if (-not $chosen -and (Test-Path $config)) {
            try { $chosen = [int]((Get-Content $config -Raw | ConvertFrom-Json).peer.listen -split ':')[-1] } catch { $chosen = 0 }
        }
        if (-not $chosen) {
            $used = @(Get-NetTCPConnection -State Listen -ErrorAction SilentlyContinue | ForEach-Object LocalPort)
            $chosen = (7444..7499 | Where-Object { $used -notcontains $_ } | Select-Object -First 1)
        }
        $script:Port = $chosen
        Write-Json $config ([ordered]@{
                root = (Join-Path $ExecutorRoot 'state')
                peer = [ordered]@{ identity = $executorIdentity; fingerprint = $builderFp; listen = "127.0.0.1:$chosen"; read_idle_seconds = 30 }
                serve_seconds = 604800; memory_bytes = 1073741824; scenario_memory_bytes = 536870912; scenario_seconds = 3600; stash_bytes = 16777216
                devices = @($platforms | ForEach-Object { [ordered]@{ device_id = $_.device; adapter = $_.adapter } }) })
        "127.0.0.1:$chosen"
    }

    $executors = Join-Path $StateRoot 'artifact-executors'
    Step 'builder-profiles' {
        New-Item -ItemType Directory -Force -Path (Join-Path $executors 'profiles') | Out-Null
        # One generic scenario script: parameters.command (relative to the build,
        # or absolute) runs with the SDK root in its usual variable; without a
        # command the platform's default action runs, if it has one.
        $run = @(
            '$ErrorActionPreference = ''Stop'''
            '$p = Get-Content -LiteralPath $env:ZERUS_PARAMETERS_FILE -Raw | ConvertFrom-Json'
            '$log = Join-Path $env:ZERUS_RESULT_DIR ''run.log'''
            'if ($p.sdk_env -and $p.sdk_root) { Set-Item -Path ("Env:" + $p.sdk_env) -Value $p.sdk_root }'
            '$build = $env:ZERUS_ARTIFACT_ROOT'
            '"platform $($p.platform) device $env:ZERUS_DEVICE_ID build $build" | Out-File $log -Encoding utf8'
            'function First([string]$filter) { (Get-ChildItem -LiteralPath $build -Recurse -Filter $filter -ErrorAction SilentlyContinue | Select-Object -First 1).FullName }'
            'if ($p.command) {'
            '    $cmd = if ([IO.Path]::IsPathRooted($p.command)) { $p.command } else { Join-Path $build $p.command }'
            '    if ($cmd -like ''*.ps1'') { & $cmd @($p.arguments) *>> $log } else { & $cmd @($p.arguments) *>> $log }'
            '} elseif ($p.platform -eq ''switch'') {'
            '    $nsp = First ''*.nsp''; if (-not $nsp) { ''no .nsp in the build'' | Out-File $log -Append; exit 2 }'
            '    & (Join-Path $p.sdk_root ''Tools\CommandLineTools\RunOnTarget.exe'') $nsp @($p.arguments) *>> $log'
            '} elseif ($p.platform -eq ''android'') {'
            '    $apk = First ''*.apk''; if (-not $apk) { ''no .apk in the build'' | Out-File $log -Append; exit 2 }'
            '    & (Join-Path $p.sdk_root ''platform-tools\adb.exe'') install -r $apk *>> $log'
            '} elseif (Test-Path (Join-Path $build ''zerus-run.ps1'')) {'
            '    & (Join-Path $build ''zerus-run.ps1'') @($p.arguments) *>> $log'
            '} else {'
            '    ''no command: set parameters.command in the Zerus profile, or put zerus-run.ps1 into the build'' | Out-File $log -Append; exit 2'
            '}'
            '$code = $LASTEXITCODE'
            '"exit $code" | Out-File $log -Append -Encoding utf8'
            'exit $code'
        )
        $made = @()
        $all = @($platforms) + @([ordered]@{ name = 'host'; device = 'host'; adapter = 'host'; sdk = ''; sdk_env = ''; default = 'zerus-run.ps1 in the build' })
        foreach ($pl in $all) {
            $scenario = Join-Path $executors "scenarios\$($pl.name)"
            New-Item -ItemType Directory -Force -Path $scenario | Out-Null
            Write-Json (Join-Path $scenario 'scenario.json') ([ordered]@{
                    protocol = 1
                    instructions = "Run the delivered build on $($pl.device) with the installed SDK. Exit nonzero on failure. Keep logs in the result directory."
                    runtime = 'powershell'; entry = 'run.ps1'; arguments = @(); timeout_seconds = 3600; memory_bytes = 536870912; guided = $false; adapter = $pl.adapter })
            $run | Set-Content -LiteralPath (Join-Path $scenario 'run.ps1') -Encoding utf8
            $profilePath = Join-Path $executors "profiles\$($pl.name).json"
            $keep = $null
            if (Test-Path $profilePath) { try { $keep = (Get-Content $profilePath -Raw | ConvertFrom-Json) } catch { } }
            Write-Json $profilePath ([ordered]@{
                    helper = $exe; source = 'snapshot'
                    artifact_relative = if ($keep.artifact_relative) { $keep.artifact_relative } else { 'Build' }
                    controller = [ordered]@{
                        endpoint = "https://127.0.0.1:$Port"
                        peer = [ordered]@{ identity = $builderIdentity; fingerprint = $executorFp; read_idle_seconds = 30 }
                        slot = "$($pl.name)-dev"; device_id = $pl.device; scenario_root = $scenario; listen = '127.0.0.1:0'
                        average = 4194304; memory_bytes = 536870912; timeout_seconds = 86400
                        parameters = [ordered]@{
                            platform = $pl.name; sdk_root = "$($pl.sdk)"; sdk_env = "$($pl.sdk_env)"
                            command = if ($keep.controller.parameters.command) { $keep.controller.parameters.command } else { '' }
                            arguments = @() } } })
            $made += "zerus-artifact:$($pl.name) -> $($pl.device)$(if ($pl.default) { " (default: $($pl.default))" })"
        }
        $made
    }

    Step 'executor-autostart' {
        if ($NoSignIn) {
            Get-Process hgs-executor -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe } | Stop-Process -Force
            Remove-Item -LiteralPath (Join-Path $ExecutorRoot 'error.json'), (Join-Path $ExecutorRoot 'executor-offer.json') -ErrorAction SilentlyContinue
            Start-Process -FilePath "$env:SystemRoot\System32\conhost.exe" -ArgumentList "--headless `"$exe`" executor-serve `"$config`"" -WorkingDirectory $ExecutorRoot -WindowStyle Hidden
            $deadline = (Get-Date).AddSeconds(30)
            while (-not (Test-Path (Join-Path $ExecutorRoot 'executor-offer.json')) -and -not (Test-Path (Join-Path $ExecutorRoot 'error.json')) -and (Get-Date) -lt $deadline) { Start-Sleep -Seconds 1 }
            if (Test-Path (Join-Path $ExecutorRoot 'error.json')) { throw (Get-Content (Join-Path $ExecutorRoot 'error.json') -Raw) }
            if (-not (Test-Path (Join-Path $ExecutorRoot 'executor-offer.json'))) { throw 'the executor did not start within 30 s' }
            return "started for the check; no sign-in task (an administrator registers the start-up task)"
        }
        # the account name from its SID: over SSH USERDOMAIN can read WORKGROUP
        $me = (Me).Name
        # No console window: a visible one gets closed as clutter, which stops the executor
        $action = New-ScheduledTaskAction -Execute "$env:SystemRoot\System32\conhost.exe" -Argument "--headless `"$exe`" executor-serve `"$config`"" -WorkingDirectory $ExecutorRoot
        $triggers = @((New-ScheduledTaskTrigger -AtLogOn -User $me), (New-ScheduledTaskTrigger -Daily -At 6am))
        $settings = New-ScheduledTaskSettingsSet -MultipleInstances IgnoreNew -ExecutionTimeLimit ([TimeSpan]::Zero) -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 1) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
        $principal = New-ScheduledTaskPrincipal -UserId $me -LogonType Interactive -RunLevel Limited
        $name = "$TaskName ($env:USERNAME)"
        Register-ScheduledTask -TaskName $name -Action $action -Trigger $triggers -Settings $settings -Principal $principal -Force -ErrorAction Stop | Out-Null
        Remove-Item -LiteralPath (Join-Path $ExecutorRoot 'error.json'), (Join-Path $ExecutorRoot 'executor-offer.json') -ErrorAction SilentlyContinue
        Start-ScheduledTask -TaskName $name -ErrorAction Stop
        $deadline = (Get-Date).AddSeconds(30)
        while (-not (Test-Path (Join-Path $ExecutorRoot 'executor-offer.json')) -and -not (Test-Path (Join-Path $ExecutorRoot 'error.json')) -and (Get-Date) -lt $deadline) { Start-Sleep -Seconds 1 }
        if (Test-Path (Join-Path $ExecutorRoot 'error.json')) { throw (Get-Content (Join-Path $ExecutorRoot 'error.json') -Raw) }
        if (-not (Test-Path (Join-Path $ExecutorRoot 'executor-offer.json'))) { throw 'the executor did not start within 30 s' }
        "task '$name' running"
    }

    Step 'pairing-check' {
        $check = Join-Path $executors 'check'
        New-Item -ItemType Directory -Force -Path $check | Out-Null
        Remove-Item -LiteralPath (Join-Path $check 'capabilities.json'), (Join-Path $check 'error.json') -ErrorAction SilentlyContinue
        Write-Json (Join-Path $check 'controller.json') ([ordered]@{
                endpoint = "https://127.0.0.1:$Port"
                peer = [ordered]@{ identity = $builderIdentity; fingerprint = $executorFp; read_idle_seconds = 30 }
                job_id = '0123456789abcdef0123456789abcdef'; slot = 'host-dev'; device_id = 'host'; listen = '127.0.0.1:0'
                memory_bytes = 536870912; timeout_seconds = 3600; average = 4194304 })
        & $exe controller-capabilities (Join-Path $check 'controller.json') | Out-Null
        $caps = Get-Content -LiteralPath (Join-Path $check 'capabilities.json') -Raw -ErrorAction SilentlyContinue | ConvertFrom-Json
        if (-not $caps) { throw ('no answer: ' + (Get-Content (Join-Path $check 'error.json') -Raw -ErrorAction SilentlyContinue)) }
        $report.capabilities = $caps
        $missing = @($platforms | Where-Object { $d = $_.device; -not ($caps.devices | Where-Object { $_.device_id -eq $d }) } | ForEach-Object device)
        if ($missing) { throw "executor answered without $($missing -join ', ')" }
        "executor answers, devices: $(($caps.devices | ForEach-Object device_id) -join ', ')"
    }

    $report.fingerprints = [ordered]@{ executor = $executorFp; builder = $builderFp }
    $report.platforms = @($platforms | ForEach-Object { [ordered]@{ name = $_.name; device = $_.device; sdk = $_.sdk } })
    $report.ok = -not ($report.steps.Values | Where-Object { -not $_.ok })
    $name = "zerus-remote-$($env:COMPUTERNAME)-$($env:USERNAME)"
    $staging = Join-Path $env:TEMP $name
    if (Test-Path $staging) { Remove-Item -Recurse -Force $staging }
    New-Item -ItemType Directory -Force -Path $staging | Out-Null
    Write-Json (Join-Path $staging 'report.json') $report
    foreach ($f in @($config, (Join-Path $ExecutorRoot 'error.json')) + @(Get-ChildItem (Join-Path $executors 'profiles') -Filter *.json -ErrorAction SilentlyContinue | ForEach-Object FullName)) { if (Test-Path $f) { Copy-Item $f $staging } }
    $zipOut = Join-Path $OutDir "$name.zip"
    Remove-Item -LiteralPath $zipOut -ErrorAction SilentlyContinue
    Compress-Archive -Path (Join-Path $staging '*') -DestinationPath $zipOut
    Remove-Item -Recurse -Force $staging
    $shared = Join-Path $setupHome 'reports'
    if (Test-Path $shared) { Copy-Item $zipOut $shared -Force -ErrorAction SilentlyContinue }
    if ($report.ok) { Set-Content -LiteralPath $marker -Value $report.at -Encoding ascii }

    Say ''
    if ($report.ok) { Say 'ALL INSTALLED' Green } else { Say 'SOME STEPS FAILED (details are in the report)' Yellow }
    Say "Send this file to the managing PC: $zipOut" Cyan
    if (-not $FromTask) { Start-Process explorer.exe "/select,`"$zipOut`"" }
    return
}

# =====================================================================
# Entry: decide for whom, run the machine-wide part if needed, then the
# person's part here or hand it over to their sign-in.
# =====================================================================
Get-ChildItem -LiteralPath $here -Recurse -File | Unblock-File -ErrorAction SilentlyContinue
$current = Me
$meName = $current.Name
$iAmAdmin = Test-AdminMember $current.User.Value

$target = $null
if ($ForUser) {
    $target = Resolve-Account $ForUser
} elseif ($iAmAdmin) {
    Say ''
    Say "You are signed in as $meName (administrator)." Yellow
    Say 'Install for whom? Enter the account of the person who will work on this machine.'
    $users = @(Get-CimInstance Win32_UserProfile -Filter 'Special=False' -ErrorAction SilentlyContinue | ForEach-Object {
            try { (New-Object Security.Principal.SecurityIdentifier($_.SID)).Translate([Security.Principal.NTAccount]).Value } catch { } } | Where-Object { $_ })
    if ($users) { Say ('Accounts on this machine: ' + ($users -join ', ')) }
    while (-not $target) {
        $answer = Read-Host "Account name (Enter = $meName)"
        if (-not $answer.Trim()) { break }
        try { $target = Resolve-Account $answer } catch { Say $_.Exception.Message Red }
    }
}
if (-not $target) { $target = [pscustomobject]@{ Name = $meName; Sid = $current.User.Value; Profile = $env:USERPROFILE } }
$forMe = $target.Sid -eq $current.User.Value
Say "Installing for: $($target.Name)" Cyan

# Machine-wide part (one UAC prompt) when needed
$needSystem = -not $SkipSystem -and (-not (Test-SystemReady) -or -not $forMe -or ($iAmAdmin -and (Test-Path 'C:\ZerusExecutor')))
if ($needSystem) {
    Say 'The machine-wide part (SSH server, firewall) needs administrator rights. Confirm the Windows prompt.' Yellow
    $result = Join-Path $env:PUBLIC "zerus-system-$([guid]::NewGuid().ToString('N')).json"
    $argList = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$PSCommandPath`"", '-Stage', 'System',
        '-TargetUser', "`"$($target.Name)`"", '-TargetSid', $target.Sid, '-ResultFile', "`"$result`"")
    if ($target.Profile) { $argList += @('-TargetProfile', "`"$($target.Profile)`"") }
    if (-not $forMe) { $argList += @('-StageFor', "`"$($target.Name)`"") }
    try { Start-Process powershell -Verb RunAs -Wait -WindowStyle Hidden -ArgumentList ($argList -join ' ') } catch { Say "The elevation was declined: $($_.Exception.Message)" Red }
    if (Test-Path $result) {
        $sys = Get-Content -LiteralPath $result -Raw | ConvertFrom-Json
        Remove-Item -LiteralPath $result -ErrorAction SilentlyContinue
        foreach ($p in $sys.PSObject.Properties) {
            if ($p.Value.ok) { Say "   $($p.Name): ok ($($p.Value.detail))" Green } else { Say "   $($p.Name): FAILED $($p.Value.detail)" Red }
        }
    } elseif (-not (Test-SystemReady)) {
        Say 'The machine-wide part did not run: SSH will not work until an administrator runs the installer.' Red
    }
}

if ($forMe) {
    $userArgs = @{ Stage = 'User'; TaskName = $TaskName }
    foreach ($n in 'SdkRoot', 'ZerusDir', 'ExecutorRoot', 'StateRoot', 'OutDir') { if ((Get-Variable $n).Value) { $userArgs[$n] = (Get-Variable $n).Value } }
    if ($Port) { $userArgs.Port = $Port }
    if ($SkipZerus) { $userArgs.SkipZerus = $true }
    if ($NoSignIn) { $userArgs.NoSignIn = $true }
    & $PSCommandPath @userArgs
} else {
    Say ''
    Say "Done on the administrator side. The person's part installs by itself when $($target.Name) signs in" Green
    Say "(started now if they are signed in). The report lands on their Desktop and in $setupHome\reports." Green
}
