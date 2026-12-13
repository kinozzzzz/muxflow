#Requires -Version 5.1
<#
.SYNOPSIS
Install, configure, diagnose or launch Muxflow in WSL2/WSLg.
.EXAMPLE
.\muxflow.ps1 -Action Install -Package .\muxflow-0.1.45-linux-x86_64.tar.gz
.EXAMPLE
.\muxflow.ps1 -Action Configure -Rendering Software
.EXAMPLE
.\muxflow.ps1 -Action CheckSsh -SshTarget devbox
#>
[CmdletBinding()]
param(
    [ValidateSet('Install', 'Configure', 'Check', 'Launch', 'Diagnose', 'CheckSsh', 'Uninstall')]
    [string] $Action = 'Launch',
    [ValidatePattern('^[a-zA-Z0-9][a-zA-Z0-9 ._-]*$')]
    [string] $Distribution = 'Ubuntu-24.04',
    [ValidatePattern('^(latest|[0-9]+\.[0-9]+\.[0-9]+(-rc\.[0-9]+)?)$')]
    [string] $Version = 'latest',
    [ValidateSet('Saved', 'Auto', 'Software')]
    [string] $Rendering = 'Saved',
    [switch] $SoftwareRendering,
    [string] $Package,
    [ValidatePattern('^([a-fA-F0-9]{64})?$')]
    [string] $PackageSha256,
    [ValidatePattern('^[a-zA-Z0-9_][a-zA-Z0-9_.@:%+-]*$')]
    [string] $SshTarget
)

$ErrorActionPreference = 'Stop'
if ($env:OS -ne 'Windows_NT') {
    throw 'Run this entry point from Windows PowerShell. On Linux, use release/get.sh.'
}
if ($Package -and ($Action -ne 'Install' -or $PSBoundParameters.ContainsKey('Version'))) {
    throw '-Package is for Install and cannot be combined with -Version.'
}
if ($PackageSha256 -and -not $Package) { throw '-PackageSha256 requires -Package.' }
if (($Action -eq 'CheckSsh') -ne [bool]$SshTarget) { throw 'Use -SshTarget with -Action CheckSsh.' }
if ($SoftwareRendering -and $PSBoundParameters.ContainsKey('Rendering')) { throw 'Choose -Rendering or -SoftwareRendering, not both.' }
$wsl = Get-Command wsl.exe -ErrorAction SilentlyContinue
if (-not $wsl) {
    throw 'WSL is missing. Run wsl --install -d Ubuntu-24.04, restart if requested, then finish Ubuntu first-run setup.'
}

function Encode-Argument([string] $Value) {
    [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($Value))
}
$packageArg = '-'
$packageHash = '-'
if ($Package) {
    $item = Get-Item -LiteralPath $Package
    if ($item.PSIsContainer -or -not $item.Name.EndsWith('.tar.gz') -or $item.FullName -match '[\r\n]') {
        throw '-Package must name a .tar.gz file.'
    }
    $packageHash = (Get-FileHash -LiteralPath $item.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($PackageSha256 -and $packageHash -ne $PackageSha256.ToLowerInvariant()) { throw 'Package SHA256 does not match -PackageSha256.' }
    $sidecar = $item.FullName + '.sha256'
    if (Test-Path -LiteralPath $sidecar) {
        $checksum = [IO.File]::ReadAllText($sidecar)
        if ($checksum -notmatch '^([a-fA-F0-9]{64})\s' -or $Matches[1].ToLowerInvariant() -ne $packageHash) {
            throw 'Package SHA256 does not match its .sha256 file.'
        }
    }
    $packageArg = Encode-Argument $item.FullName
}
$sshArg = if ($SshTarget) { Encode-Argument $SshTarget } else { '-' }
$source = [IO.File]::ReadAllText((Join-Path $PSScriptRoot 'wsl.sh')).Replace("`r`n", "`n")
$encoded = Encode-Argument $source
$mode = if ($SoftwareRendering) { 'software' } else { $Rendering.ToLowerInvariant() }
$operation = $Action.ToLowerInvariant()
# Only base64/validated ASCII tokens enter the shell command. A regular temp
# file lets Install persist the exact launcher that came with the test package.
# No double quotes cross the Windows PowerShell 5.1 native argument boundary.
$command = 'umask 077; p=$(mktemp /tmp/muxflow-wsl.XXXXXXXX) || exit 1; trap ''rm -f -- $p'' EXIT; printf %s {0} | base64 -d > $p || exit 1; bash $p {1} {2} {3} {4} {5} {6}; exit $?' -f $encoded, $operation, $mode, $Version, $packageArg, $packageHash, $sshArg
# Windows CreateProcess has a 32767-character command-line limit.
if ($command.Length -gt 28000) { throw 'Launcher or argument is too large for the Windows command line.' }
& $wsl.Source --distribution $Distribution --cd '~' --exec bash -c $command
if ($LASTEXITCODE -ne 0) {
    throw "Muxflow $Action failed (exit $LASTEXITCODE). Check the diagnostic above; use -Action Diagnose for runtime details."
}
