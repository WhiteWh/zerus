<#
Managing PC, step 2: connects the managed PC from its report.

  drag zerus-remote-<computer>-<user>.zip onto CONNECT.cmd
  (or: CONNECT.cmd path\to\report.zip [-Address 10.x.x.x] [-Alias name])

Reads the report, pins the managed PC's SSH host key in ~/.ssh/known_hosts,
picks the address that answers on port 22, adds the computer to Zerus
(hgs machine set) and checks it (hgs machine check).
#>
param([Parameter(Mandatory = $true)][string]$Report, [string]$Address = '', [string]$Alias = '')
$ErrorActionPreference = 'Stop'
function Say([string]$t, [string]$c = 'Gray') { Write-Host $t -ForegroundColor $c }

$tmp = Join-Path $env:TEMP ('zerus-report-' + [guid]::NewGuid().ToString('N'))
Expand-Archive -LiteralPath $Report -DestinationPath $tmp
$r = Get-Content -LiteralPath (Join-Path $tmp 'report.json') -Raw | ConvertFrom-Json
Remove-Item -Recurse -Force $tmp

Say "Computer $($r.computer), user $($r.user)" Cyan
$failed = @($r.steps.PSObject.Properties | Where-Object { -not $_.Value.ok })
foreach ($f in $failed) { Say "   failed on that side: $($f.Name): $($f.Value.detail)" Yellow }

$user = ($r.user -split '\\')[-1]
$hostKey = "$($r.steps.system.detail.ssh_host_key)".Trim()
if (-not $hostKey) { throw 'the report has no SSH host key: the SSH server is not installed there' }

# Address: given, or the first private one that answers on 22
$candidates = if ($Address) { @($Address) } else {
    @($r.steps.system.detail.addresses | ForEach-Object { ($_ -split '=')[-1] } | Where-Object { $_ -match '^(10\.|192\.168\.|172\.(1[6-9]|2\d|3[01])\.|100\.)' })
}
$hostName = $null
foreach ($a in $candidates) {
    $c = New-Object Net.Sockets.TcpClient
    $ok = $c.ConnectAsync($a, 22).Wait(3000) -and $c.Connected
    $c.Close()
    Say "   $a`:22 $(if ($ok) { 'answers' } else { 'no answer' })"
    if ($ok) { $hostName = $a; break }
}
if (-not $hostName) { throw "no address answers on port 22 ($($candidates -join ', ')); pass -Address" }

# Host key, pinned from the report
$known = Join-Path $env:USERPROFILE '.ssh\known_hosts'
New-Item -ItemType Directory -Force -Path (Split-Path $known) | Out-Null
$type, $blob = ($hostKey -split '\s+')[0, 1]
$line = "$hostName $type $blob"
$existing = if (Test-Path $known) { @(Get-Content -LiteralPath $known) } else { @() }
$conflict = @($existing | Where-Object { $_ -like "$hostName $type *" -and $_ -ne $line })
if ($conflict) { throw "known_hosts already has a different $type key for $hostName; check it before replacing" }
if ($existing -notcontains $line) { Add-Content -LiteralPath $known -Value $line -Encoding ascii }
Say "   host key pinned ($type)" Green

# Zerus machine
if (-not $Alias) { $Alias = ("$($r.computer)-$user").ToLower() -replace '[^a-z0-9-]', '-' }
$hgs = (Get-Command hgs -ErrorAction SilentlyContinue).Source
if (-not $hgs) { $hgs = Join-Path $env:USERPROFILE '.local\bin\hgs.exe' }
$json = @{ hostname = $hostName; user = $user; enabled = $true } | ConvertTo-Json -Compress
# Windows PowerShell 5.1 drops the quotes of an argument passed to a native
# program; PowerShell 7.3+ passes them as they are.
if ($PSVersionTable.PSVersion.Major -lt 7 -or $PSNativeCommandArgumentPassing -eq 'Legacy') { $json = $json.Replace('"', '\"') }
& $hgs machine set $Alias --json $json
if ($LASTEXITCODE -ne 0) { throw "hgs machine set exited $LASTEXITCODE" }
Say "   added to Zerus as '$Alias'" Green
Say '== check (hgs machine check)' Cyan
& $hgs machine check $Alias
$code = $LASTEXITCODE
Say ''
if ($code -eq 0) { Say "DONE: '$Alias' is connected. Build profiles there: $(@($r.platforms | ForEach-Object name) + 'host' -join ', ')" Green }
else { Say "The check failed (code $code). The computer is added as '$Alias'; see the output above." Yellow }
