#Requires -Version 5.1
<#
.SYNOPSIS
Collect local preflight evidence and, optionally, guide a real Windows/WSLg test.
#>
[CmdletBinding()]
param(
    [ValidatePattern('^[a-zA-Z0-9][a-zA-Z0-9 ._-]*$')]
    [string] $Distribution = 'Ubuntu-24.04',
    [ValidatePattern('^[a-zA-Z0-9_][a-zA-Z0-9_.@:%+-]*$')]
    [string] $SshTarget,
    [string] $OutputDirectory = (Join-Path (Get-Location) 'muxflow-wsl-evidence'),
    [switch] $Interactive
)
$ErrorActionPreference = 'Stop'
if ($env:OS -ne 'Windows_NT') { throw 'Run acceptance on the Windows machine hosting WSLg.' }
$entry = Join-Path $PSScriptRoot 'muxflow.ps1'
$run = Join-Path $OutputDirectory ((Get-Date -Format 'yyyyMMdd-HHmmss') + '-' + [Guid]::NewGuid().ToString('N').Substring(0, 8))
$null = New-Item -ItemType Directory -Path $run
$run = (Resolve-Path -LiteralPath $run).Path

function Invoke-Probe([string] $Action, [string] $File, [hashtable] $Extra = @{}) {
    try {
        & $entry -Action $Action -Distribution $Distribution @Extra 2>&1 | Out-File -LiteralPath $File -Encoding utf8
        return 'passed'
    } catch {
        $_ | Out-String | Add-Content -LiteralPath $File -Encoding utf8
        return 'failed'
    }
}
$diagnostics = Invoke-Probe 'Diagnose' (Join-Path $run 'diagnostics.txt')
$ssh = 'not_run'
if ($SshTarget) { $ssh = Invoke-Probe 'CheckSsh' (Join-Path $run 'ssh-check.txt') @{ SshTarget = $SshTarget } }
$cases = @(
    @{ id = 'window'; prompt = 'Window has visible content; resizing, maximizing and display scaling work.' },
    @{ id = 'terminal'; prompt = 'Terminal typing, shortcuts, scrolling, selection and split panes work.' },
    @{ id = 'ime'; prompt = 'Chinese input, candidate selection and composition work in both terminal and editor.' },
    @{ id = 'clipboard'; prompt = 'Copy text in both directions between a Windows app and Muxflow.' },
    @{ id = 'local_session'; prompt = 'Create a test local tmux workspace; close/reopen the app and confirm it survives.' },
    @{ id = 'ssh_session'; prompt = 'Connect an SSH host, check/install its matching helper, and run a command in a pane.' },
    @{ id = 'files'; prompt = 'Upload a Windows file via /mnt/c, download it and compare SHA256; include spaces and Chinese names.' },
    @{ id = 'openers'; prompt = 'Open an http(s) link in the Windows browser; open a completed download and its folder in Explorer.' },
    @{ id = 'menu'; prompt = 'Launch Muxflow WSL from Start; configure Software/Auto and confirm the saved mode in its launch log.' },
    @{ id = 'resume'; prompt = 'Sleep/wake Windows and interrupt/restore network; confirm the remote terminal reconnects.' },
    @{ id = 'reinstall'; prompt = 'Reinstall the SAME local test package and confirm profiles/settings survive. Do not replace it with an older published build.' }
)
$manual = @($cases | ForEach-Object { [PSCustomObject]@{ id = $_.id; status = 'not_run'; notes = '' } })
if ($Interactive) {
    Write-Host 'The app will open separately. Use disposable test sessions/files; existing work is not modified by this script.'
    $launch = "& '" + $entry.Replace("'", "''") + "' -Distribution '" + $Distribution + "'"
    $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($launch))
    $null = Start-Process powershell.exe -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-EncodedCommand', $encoded)
    for ($i = 0; $i -lt $cases.Count; $i++) {
        Write-Host ("`n" + $cases[$i].prompt)
        do { $answer = (Read-Host 'Result: p=passed, f=failed, s=skipped').ToLowerInvariant() } while ($answer -notin @('p', 'f', 's'))
        $manual[$i].status = @{ p = 'passed'; f = 'failed'; s = 'skipped' }[$answer]
        if ($answer -ne 'p') { $manual[$i].notes = Read-Host 'Reason or observation' }
    }
}
$build = $null
if (Test-Path -LiteralPath (Join-Path $PSScriptRoot 'BUILD.json')) {
    $build = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'BUILD.json') -Raw | ConvertFrom-Json
}
$packageIdentity = 'not_run'
if ($build) {
    $diagnosticText = [IO.File]::ReadAllText((Join-Path $run 'diagnostics.txt'))
    $desktopMatch = [regex]::Match($diagnosticText, '(?m)^Desktop SHA256: ([a-f0-9]{64})\r?$')
    $helperMatch = [regex]::Match($diagnosticText, '(?m)^Helper SHA256: ([a-f0-9]{64})\r?$')
    $packageIdentity = if ($desktopMatch.Success -and $helperMatch.Success -and
        $desktopMatch.Groups[1].Value -eq $build.desktopSha256 -and
        $helperMatch.Groups[1].Value -eq $build.helperSha256) { 'passed' } else { 'failed' }
}
$allManualPassed = @($manual | Where-Object { $_.status -ne 'passed' }).Count -eq 0
$overall = if ($diagnostics -eq 'passed' -and $allManualPassed -and $ssh -ne 'failed' -and $packageIdentity -ne 'failed') { 'passed' } else { 'incomplete_or_failed' }
$report = [ordered]@{
    schemaVersion = 1
    timestampUtc = [DateTime]::UtcNow.ToString('o')
    windowsVersion = [Environment]::OSVersion.VersionString
    distribution = $Distribution
    build = $build
    packageIdentity = $packageIdentity
    preflight = $diagnostics
    sshAuthentication = $ssh
    manualChecks = $manual
    overall = $overall
}
$report | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath (Join-Path $run 'report.json') -Encoding utf8
Write-Host "Evidence saved locally: $run"
Write-Host "Overall: $overall. Nothing was uploaded. Inspect logs before sharing them."
# Automated checks never turn an unobserved GUI/IME/resume test into a pass.
$global:LASTEXITCODE = 0
if ($diagnostics -eq 'failed' -or $ssh -eq 'failed' -or $packageIdentity -eq 'failed' -or @($manual | Where-Object { $_.status -eq 'failed' }).Count -gt 0) { exit 1 }
