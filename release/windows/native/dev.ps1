#requires -Version 7.2
<#
Native Windows development entry point for SSH-only desktop sessions.
TestBackend exercises native pipes, file publication and remote helper logic.
See docs/windows-native.md for build evidence and native acceptance gates.
#>
[CmdletBinding()]
param(
    [ValidateSet('Doctor', 'TestPortable', 'TestBackend', 'Check', 'Build', 'Run')]
    [string]$Action = 'Doctor',
    [ValidateSet('Debug', 'Release')]
    [string]$Configuration = 'Debug'
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
. (Join-Path $PSScriptRoot 'common.ps1')

if (-not $IsWindows) { throw 'Run this entry point in native Windows PowerShell 7, outside WSL.' }
if ([Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne 'X64') {
    throw 'The first native target is Windows x86-64.'
}
$repo = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '../../..'))
$target = 'x86_64-pc-windows-msvc'
$rust = Get-PinnedRustVersion $repo
$toolchain = "$rust-$target"
$runDirectory = Join-Path $repo ('tmp/windows-native/runs/' + [Guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $runDirectory
$oldTargetDirectory = $env:CARGO_TARGET_DIR
$env:CARGO_TARGET_DIR = Join-Path $repo 'tmp/windows-native/target'
$transcriptStarted = $false
Push-Location $repo
try {
    Start-Transcript -LiteralPath (Join-Path $runDirectory 'build.log') | Out-Null
    $transcriptStarted = $true
    foreach ($program in @('rustup.exe', 'git.exe', 'cl.exe', 'link.exe', 'rc.exe')) {
        if (-not (Get-Command $program -CommandType Application -ErrorAction SilentlyContinue)) {
            throw "Missing $program. Open a Visual Studio x64 Developer PowerShell with the C++ tools and Windows SDK installed."
        }
    }
    Invoke-CheckedNative rustup.exe @('run', $toolchain, 'rustc', '--version', '--verbose')
    if ($Configuration -eq 'Release') {
        $fxc = $env:GPUI_FXC_PATH
        if (-not $fxc) {
            $found = Get-Command fxc.exe -CommandType Application -ErrorAction SilentlyContinue
            if ($found) { $fxc = $found.Source }
        }
        if (-not $fxc -or -not (Test-Path -LiteralPath $fxc -PathType Leaf)) {
            throw 'Release GPUI shaders require Windows SDK fxc.exe in PATH or GPUI_FXC_PATH.'
        }
    }
    if ($Action -ne 'TestPortable' -and -not (Get-Command ssh.exe -CommandType Application -ErrorAction SilentlyContinue)) {
        throw 'Install the Windows OpenSSH Client optional feature before developing the desktop.'
    }
    if ($Action -eq 'Doctor') {
        Write-Output 'Native build prerequisites found. This is not a desktop compilation or GUI acceptance pass.'
        return
    }
    $cargo = @('run', $toolchain, 'cargo')
    if ($Action -eq 'TestPortable') {
        Invoke-CheckedNative rustup.exe ($cargo + @('test', '--locked', '-p', 'tmux-control', '--all-targets', '--target', $target))
        return
    }
    if ($Action -eq 'TestBackend') {
        Invoke-CheckedNative rustup.exe ($cargo + @('test', '--locked', '-p', 'desktop-core', '-p', 'remote-helper', '--lib', '--target', $target))
        return
    }
    # Never build the workspace: muxflow-host remains a Unix executable.
    $desktopArguments = @('--locked', '-p', 'muxflow-gpui', '--bin', 'muxflow-gpui', '--target', $target)
    $profile = 'debug'
    if ($Configuration -eq 'Release') {
        $desktopArguments += '--release'
        $profile = 'release'
    }
    Invoke-CheckedNative rustup.exe ($cargo + @('check') + $desktopArguments)
    if ($Action -eq 'Check') { return }
    Invoke-CheckedNative rustup.exe ($cargo + @('build') + $desktopArguments)
    $executable = Join-Path $env:CARGO_TARGET_DIR "$target/$profile/muxflow-gpui.exe"
    Assert-WindowsExecutable $executable
    $revision = & git.exe rev-parse HEAD
    if ($LASTEXITCODE -ne 0) { throw 'Could not read source revision.' }
    $changes = @(& git.exe status --porcelain --untracked-files=normal)
    if ($LASTEXITCODE -ne 0) { throw 'Could not determine worktree status.' }
    # Written only after this invocation successfully built and checked the PE.
    [ordered]@{
        schema = 1
        revision = $revision.Trim()
        dirty = $changes.Count -gt 0
        target = $target
        rust = $rust
        configuration = $Configuration
        executable = $executable
        sha256 = (Get-FileHash -LiteralPath $executable -Algorithm SHA256).Hash.ToLowerInvariant()
        guiAcceptance = 'not_run'
        distributionReady = $false
    } | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $runDirectory 'BUILD.json') -Encoding utf8
    Write-Output "NATIVE_EXE=$executable"
    if ($Action -eq 'Run') { Invoke-CheckedNative $executable }
} finally {
    if ($transcriptStarted) { Stop-Transcript | Out-Null }
    Pop-Location
    $env:CARGO_TARGET_DIR = $oldTargetDirectory
    Write-Output "NATIVE_EVIDENCE=$runDirectory"
}
