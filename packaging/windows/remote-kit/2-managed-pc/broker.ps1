<#
Runs the build broker of this computer (hgs-executor broker-serve) as a
start-up task, after its configuration exists. The setup agent writes the
configuration (services/artifact-executor/README.md, "Broker pull"); this
script only runs it and opens its ports to private networks.

  powershell -NoProfile -ExecutionPolicy Bypass -File broker.ps1 -Config D:\Broker\broker.json
  powershell -NoProfile -ExecutionPolicy Bypass -File broker.ps1 -Config D:\Broker\broker.json -Remove

Run by an administrator, the task starts with Windows whether or not anyone
is signed in (as the current account, no stored password); otherwise it runs
at this account's sign-in. Either way it restarts after a failure and is
started again every 5 minutes if it has stopped. With -NoSignIn (a person who reaches the
computer only over SSH) it starts the broker now, detached, and registers no
task. The firewall rule (administrator) admits each listen port only from
private ranges, which covers Nebula, Firezone, Tailscale and a plain LAN.
#>
param(
    [Parameter(Mandatory = $true)][string]$Config,
    [string]$Executor = '',
    [string]$TaskName = 'Zerus Broker',
    [switch]$NoSignIn,
    [switch]$Remove
)
$ErrorActionPreference = 'Stop'
function Say([string]$text, [string]$color = 'Gray') { Write-Host $text -ForegroundColor $color }

$Config = (Resolve-Path -LiteralPath $Config).Path
$name = "$TaskName ($env:USERNAME)"
$rule = "$TaskName (private networks)"
# Elevated: a firewall rule needs a full administrator token, not only membership.
$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)

if ($Remove) {
    Get-ScheduledTask -TaskName $name -ErrorAction SilentlyContinue | Stop-ScheduledTask -ErrorAction SilentlyContinue
    Get-ScheduledTask -TaskName $name -ErrorAction SilentlyContinue | Unregister-ScheduledTask -Confirm:$false
    if ($isAdmin) { Get-NetFirewallRule -DisplayName $rule -ErrorAction SilentlyContinue | Remove-NetFirewallRule }
    Say "Broker task and firewall rule removed." Green
    return
}

if (-not $Executor) {
    $candidates = @(
        (Join-Path (Split-Path $Config) 'hgs-executor.exe'),
        (Join-Path $env:LOCALAPPDATA 'ZerusExecutor\bin\hgs-executor.exe'),
        (Join-Path $env:LOCALAPPDATA 'Programs\zerus-windows-x86_64\hgs-executor.exe')
    )
    $hgs = Get-Command hgs.exe -ErrorAction SilentlyContinue
    if ($hgs) { $candidates += (Join-Path (Split-Path $hgs.Source) 'hgs-executor.exe') }
    $Executor = $candidates | Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
    if (-not $Executor) { throw 'hgs-executor.exe not found; pass -Executor with its path' }
}
$Executor = (Resolve-Path -LiteralPath $Executor).Path

# The configuration must load and name its listen addresses.
$cfg = Get-Content -LiteralPath $Config -Raw | ConvertFrom-Json
if (-not $cfg.listen) { throw 'the configuration lists no listen address' }
$ports = @($cfg.listen | ForEach-Object { ($_ -split ':')[-1] } | Sort-Object -Unique)
& $Executor broker-connection $Config | Out-Null
if ($LASTEXITCODE -ne 0) { throw 'the broker configuration does not load; run: hgs-executor broker-connection CONFIG' }

if ($isAdmin) {
    Get-NetFirewallRule -DisplayName $rule -ErrorAction SilentlyContinue | Remove-NetFirewallRule
    New-NetFirewallRule -DisplayName $rule -Direction Inbound -Protocol TCP -LocalPort $ports -Program $Executor `
        -RemoteAddress 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16, 100.64.0.0/10, fc00::/7 -Action Allow | Out-Null
    Say "Firewall: TCP $($ports -join ', ') open to private networks only." Green
} else {
    Say "Not an administrator: no firewall rule. An administrator runs this script once more for it." Yellow
}

$arguments = "--headless `"$Executor`" broker-serve `"$Config`""
$conhost = "$env:SystemRoot\System32\conhost.exe"
$folder = Split-Path $Config
if ($NoSignIn) {
    Get-Process hgs-executor -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $Executor } |
        Where-Object { (Get-CimInstance Win32_Process -Filter "ProcessId=$($_.Id)" -ErrorAction SilentlyContinue).CommandLine -match 'broker-serve' } |
        Stop-Process -Force
    Start-Process -FilePath $conhost -ArgumentList $arguments -WorkingDirectory $folder -WindowStyle Hidden
    Say "Broker started without a task (it stops at the next restart)." Green
    return
}
# The account name from its SID: over SSH USERDOMAIN can read WORKGROUP.
$me = [Security.Principal.WindowsIdentity]::GetCurrent().Name
# Every 5 minutes the task is started again; a running broker ignores it, a
# stopped one comes back (a crash, or an exit the restart setting misses).
$watch = New-ScheduledTaskTrigger -Daily -At 12am
$watch.Repetition = (New-ScheduledTaskTrigger -Once -At 12am -RepetitionInterval (New-TimeSpan -Minutes 5) `
    -RepetitionDuration (New-TimeSpan -Days 1)).Repetition
$settings = New-ScheduledTaskSettingsSet -MultipleInstances IgnoreNew -ExecutionTimeLimit ([TimeSpan]::Zero) -RestartCount 999 `
    -RestartInterval (New-TimeSpan -Minutes 1) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -StartWhenAvailable
if ($isAdmin) {
    # Runs from start-up whether or not anyone is signed in, as this account
    # without a stored password (S4U: local files and listening, no network
    # shares). Outside a sign-in there is no console, so the executor runs
    # directly and its exit code reaches the task.
    $action = New-ScheduledTaskAction -Execute $Executor -Argument "broker-serve `"$Config`"" -WorkingDirectory $folder
    $start = New-ScheduledTaskTrigger -AtStartup
    $start.Delay = 'PT1M'
    $triggers = @($start, $watch)
    $principal = New-ScheduledTaskPrincipal -UserId $me -LogonType S4U -RunLevel Limited
} else {
    $action = New-ScheduledTaskAction -Execute $conhost -Argument $arguments -WorkingDirectory $folder
    $triggers = @((New-ScheduledTaskTrigger -AtLogOn -User $me), $watch)
    $principal = New-ScheduledTaskPrincipal -UserId $me -LogonType Interactive -RunLevel Limited
    Say "Not an administrator: the broker runs only while $me is signed in. An administrator runs this script once more to start it with Windows." Yellow
}
Get-ScheduledTask -TaskName $name -ErrorAction SilentlyContinue | Stop-ScheduledTask -ErrorAction SilentlyContinue
# A broker started by an earlier task or by hand holds the port: stop it first.
Get-Process hgs-executor -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $Executor } |
    Where-Object { (Get-CimInstance Win32_Process -Filter "ProcessId=$($_.Id)" -ErrorAction SilentlyContinue).CommandLine -match 'broker-serve' } |
    Stop-Process -Force
Register-ScheduledTask -TaskName $name -Action $action -Trigger $triggers -Settings $settings -Principal $principal -Force | Out-Null
Start-ScheduledTask -TaskName $name
Start-Sleep -Seconds 3
$task = Get-ScheduledTask -TaskName $name
Say "Task '$name' registered and $($task.State.ToString().ToLower())." Green
Say "Clients connect with: hgs-executor broker-connection `"$Config`"" Gray
