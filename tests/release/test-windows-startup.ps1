#requires -Version 7.2
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Executable,
    [string]$EvidenceDirectory = 'tmp/windows-native/startup'
)
$ErrorActionPreference = 'Stop'
if (-not $IsWindows) { throw 'Run the startup regression on native Windows.' }
$Executable = (Resolve-Path -LiteralPath $Executable).Path
$EvidenceDirectory = [IO.Path]::GetFullPath($EvidenceDirectory)
$null = New-Item -ItemType Directory -Force -Path $EvidenceDirectory
$oldBacktrace = $env:RUST_BACKTRACE
$env:RUST_BACKTRACE = 'full'

function Show-Diagnostics([string]$Prefix) {
    foreach ($stream in @('stdout', 'stderr')) {
        $path = Join-Path $EvidenceDirectory "$Prefix-$stream.log"
        if (Test-Path -LiteralPath $path) { Get-Content -LiteralPath $path | Write-Output }
    }
}

$process = $null
try {
    $process = Start-Process -FilePath $Executable -ArgumentList '--check-fonts' `
        -WorkingDirectory (Split-Path $Executable) -PassThru `
        -RedirectStandardOutput (Join-Path $EvidenceDirectory 'fonts-stdout.log') `
        -RedirectStandardError (Join-Path $EvidenceDirectory 'fonts-stderr.log')
    $null = $process.Handle
    if (-not $process.WaitForExit(30000)) { throw 'Native font check timed out.' }
    $process.WaitForExit()
    Show-Diagnostics 'fonts'
    if ($process.ExitCode -ne 0) { throw "Native font check exited with code $($process.ExitCode)." }
    $output = Get-Content -LiteralPath (Join-Path $EvidenceDirectory 'fonts-stdout.log') -Raw
    if ($output -notmatch '(?m)^MUXFLOW_FONT_CHECK_OK\s*$') { throw 'Native font check did not report success.' }
    $process.Dispose()
    $process = $null

    # Launch the actual GUI executable, not a mocked or headless text system.
    $process = Start-Process -FilePath $Executable -WorkingDirectory (Split-Path $Executable) -PassThru `
        -RedirectStandardOutput (Join-Path $EvidenceDirectory 'window-stdout.log') `
        -RedirectStandardError (Join-Path $EvidenceDirectory 'window-stderr.log')
    $null = $process.Handle
    $deadline = [DateTime]::UtcNow.AddSeconds(30)
    $window = [IntPtr]::Zero
    while ([DateTime]::UtcNow -lt $deadline) {
        $process.Refresh()
        if ($process.HasExited) {
            Show-Diagnostics 'window'
            throw "Desktop exited before opening a window, code $($process.ExitCode)."
        }
        $window = $process.MainWindowHandle
        if ($window -ne [IntPtr]::Zero) { break }
        Start-Sleep -Milliseconds 200
    }
    if ($window -eq [IntPtr]::Zero) { throw 'Desktop did not create a visible top-level window.' }
    if ($process.WaitForExit(3000)) {
        Show-Diagnostics 'window'
        throw "Desktop exited immediately after opening a window, code $($process.ExitCode)."
    }
    if (-not $process.CloseMainWindow()) { throw 'Could not request normal desktop shutdown.' }
    if (-not $process.WaitForExit(10000)) { throw 'Desktop did not close after its window was closed.' }
    $process.WaitForExit()
    Show-Diagnostics 'window'
    if ($process.ExitCode -ne 0) { throw "Desktop shutdown failed with code $($process.ExitCode)." }
    [ordered]@{
        schema = 1
        executableSha256 = (Get-FileHash -LiteralPath $Executable -Algorithm SHA256).Hash.ToLowerInvariant()
        nativeFonts = 'passed'
        windowOpenedAndClosed = 'passed'
        guiAcceptance = 'not_run'
    } | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $EvidenceDirectory 'STARTUP_CHECK.json') -Encoding utf8
    Write-Output 'Native embedded fonts and real-window startup regression passed.'
} finally {
    if ($null -ne $process) {
        if (-not $process.HasExited) {
            $process.Kill($true)
            $null = $process.WaitForExit(5000)
        }
        $process.Dispose()
    }
    $env:RUST_BACKTRACE = $oldBacktrace
}
