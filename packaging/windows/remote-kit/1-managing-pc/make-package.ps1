<#
Managing PC, step 1: builds the package for the managed PC.

  double-click MAKE-PACKAGE.cmd

Takes this PC's SSH public key (creates ~/.ssh/id_ed25519 if there is none),
downloads the current Zerus Windows build and the signed OpenSSH MSI, and
writes zerus-managed-pc-installer.zip to the Desktop. Send that zip to the
managed PC. Options: -Offline (no downloads: the managed PC downloads Zerus
itself, OpenSSH comes from Windows Update), -OutDir.
#>
param([switch]$Offline, [string]$OutDir = [Environment]::GetFolderPath('Desktop'))
$ErrorActionPreference = 'Stop'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
function Say([string]$t, [string]$c = 'Gray') { Write-Host $t -ForegroundColor $c }

$kit = Split-Path $PSScriptRoot
$source = Join-Path $kit '2-managed-pc'
$staging = Join-Path $env:TEMP 'zerus-managed-pc-installer'
if (Test-Path $staging) { Remove-Item -Recurse -Force $staging }
New-Item -ItemType Directory -Force -Path (Join-Path $staging 'payload') | Out-Null
foreach ($f in 'INSTALL.cmd', 'installer.ps1', 'README.md') { Copy-Item (Join-Path $source $f) $staging }
$payload = Join-Path $staging 'payload'

# 1. This PC's SSH public key
Say '== This PC''s SSH key' Cyan
$ssh = Join-Path $env:USERPROFILE '.ssh'
$pub = @('id_ed25519.pub', 'id_ecdsa.pub', 'id_rsa.pub') | ForEach-Object { Join-Path $ssh $_ } | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $pub) {
    New-Item -ItemType Directory -Force -Path $ssh | Out-Null
    $keygen = Join-Path $env:SystemRoot 'System32\OpenSSH\ssh-keygen.exe'
    if (-not (Test-Path $keygen)) { throw 'ssh-keygen not found: enable the Windows "OpenSSH Client" feature' }
    & $keygen -q -t ed25519 -N '""' -f (Join-Path $ssh 'id_ed25519') -C "zerus-$env:COMPUTERNAME"
    $pub = Join-Path $ssh 'id_ed25519.pub'
    Say "   created a new key $pub" Yellow
}
(Get-Content -LiteralPath $pub -Raw).Trim() | Set-Content -LiteralPath (Join-Path $payload 'authorized_keys') -Encoding ascii
Say "   $pub" Green

if (-not $Offline) {
    # 2. Zerus (fork feed, SHA-256 checked)
    Say '== Zerus for Windows' Cyan
    $feed = Invoke-RestMethod -UseBasicParsing 'https://github.com/WhiteWh/zerus/releases/latest/download/zerus-fork-feed.json'
    $zip = Join-Path $payload 'zerus-windows-x86_64.zip'
    Invoke-WebRequest -UseBasicParsing -Uri $feed.url -OutFile $zip
    if ((Get-FileHash $zip -Algorithm SHA256).Hash.ToLower() -ne $feed.sha256) { throw 'Zerus download does not match its published SHA-256' }
    Say "   build $($feed.build)" Green

    # 3. OpenSSH Server MSI (Microsoft-signed)
    Say '== OpenSSH for Windows' Cyan
    $rel = Invoke-RestMethod -UseBasicParsing 'https://api.github.com/repos/PowerShell/Win32-OpenSSH/releases/latest' -Headers @{ 'User-Agent' = 'zerus-installer' }
    $asset = $rel.assets | Where-Object { $_.name -like 'OpenSSH-Win64-*.msi' } | Select-Object -First 1
    if (-not $asset) { throw 'no OpenSSH-Win64 MSI in the latest Win32-OpenSSH release' }
    $msi = Join-Path $payload $asset.name
    Invoke-WebRequest -UseBasicParsing -Uri $asset.browser_download_url -OutFile $msi
    $sig = Get-AuthenticodeSignature $msi
    if ($sig.Status -ne 'Valid' -or $sig.SignerCertificate.Subject -notlike 'CN=Microsoft Corporation*') { throw 'OpenSSH MSI is not signed by Microsoft' }
    Say "   $($asset.name)" Green
}

# 4. Package
$out = Join-Path $OutDir 'zerus-managed-pc-installer.zip'
Remove-Item -LiteralPath $out -ErrorAction SilentlyContinue
Compress-Archive -Path (Join-Path $staging '*') -DestinationPath $out
Remove-Item -Recurse -Force $staging
Say ''
Say "Done: $out" Green
Say 'Send it to the managed PC, unpack it there and run INSTALL.cmd.' Cyan
Start-Process explorer.exe "/select,`"$out`""
