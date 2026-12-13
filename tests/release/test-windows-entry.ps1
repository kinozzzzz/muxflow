# Run on Windows PowerShell 5.1 and PowerShell 7. WSL is replaced by an argv
# recorder; real filesystem hashing and the noninteractive report path are used.
$ErrorActionPreference = 'Stop'
$entry = Join-Path $PSScriptRoot '../../release/windows/muxflow.ps1'
$global:MuxflowTestCaptured = @()
$global:MuxflowTestExit = 0
$global:MuxflowTestCalls = 0
function Invoke-FakeWsl {
    $global:MuxflowTestCaptured = $args
    $global:MuxflowTestCalls++
    $global:LASTEXITCODE = $global:MuxflowTestExit
}
function Get-Command {
    param([string] $Name, [string] $ErrorAction)
    if ($Name -ne 'wsl.exe') { throw "Unexpected lookup: $Name" }
    return [PSCustomObject]@{ Source = 'Invoke-FakeWsl' }
}
function Assert-True($condition, $message) { if (-not $condition) { throw $message } }
function Assert-Rejected([scriptblock] $Call) {
    $before = $global:MuxflowTestCalls
    $rejected = $false
    try { & $Call } catch { $rejected = $true }
    Assert-True $rejected 'Invalid input was accepted'
    Assert-True ($before -eq $global:MuxflowTestCalls) 'Rejected input reached WSL'
}
& $entry -Action Check -Distribution 'Ubuntu Test'
Assert-True ($global:MuxflowTestCaptured[0] -eq '--distribution' -and $global:MuxflowTestCaptured[1] -eq 'Ubuntu Test') 'Distribution was split or lost'
Assert-True ($global:MuxflowTestCaptured[2] -eq '--cd' -and $global:MuxflowTestCaptured[3] -eq '~') 'WSL must start in Linux home'
Assert-True ($global:MuxflowTestCaptured[4] -eq '--exec' -and $global:MuxflowTestCaptured[5] -eq 'bash' -and $global:MuxflowTestCaptured[6] -eq '-c') 'Unexpected interpreter'
Assert-True ($global:MuxflowTestCaptured.Count -eq 8) 'Bash source must be one argument'
Assert-True ($global:MuxflowTestCaptured[7] -match 'printf %s ([A-Za-z0-9+/=]+) \| base64 -d') 'Missing source envelope'
$decoded = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($Matches[1]))
$expected = [IO.File]::ReadAllText((Join-Path $PSScriptRoot '../../release/windows/wsl.sh')).Replace("`r`n", "`n")
Assert-True ($decoded -ceq $expected) 'Bash source changed during argument encoding'
Assert-True ($global:MuxflowTestCaptured[7].Contains('bash $p check saved latest - - -; exit $?')) 'Default arguments were lost'
Assert-True ($global:MuxflowTestCaptured[7].Length -lt 28000) 'Source exceeded command-line budget'
& $entry -Action Configure -Rendering Software
Assert-True ($global:MuxflowTestCaptured[7].Contains('configure software latest')) 'Saved renderer was lost'
& $entry -Action Launch -SoftwareRendering
Assert-True ($global:MuxflowTestCaptured[7].Contains('launch software latest')) 'One-launch override was lost'
& $entry -Action CheckSsh -SshTarget user@devbox
Assert-True ($global:MuxflowTestCaptured[7].Contains('checkssh saved latest - - dXNlckBkZXZib3g=')) 'SSH target was not encoded'
Assert-Rejected { & $entry -Version '1.2.3;calc' }
Assert-Rejected { & $entry -SshTarget devbox }
Assert-Rejected { & $entry -Action CheckSsh }
Assert-Rejected { & $entry -Action CheckSsh -SshTarget '-oProxyCommand=calc' }
Assert-Rejected { & $entry -Rendering Auto -SoftwareRendering }

$temp = Join-Path ([IO.Path]::GetTempPath()) ('muxflow-entry-test-' + [Guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $temp
try {
    $package = Join-Path $temp ("package space '" + [char]0x62A5 + '.tar.gz')
    [IO.File]::WriteAllText($package, 'hashing fixture only; WSL is mocked')
    $hash = (Get-FileHash -LiteralPath $package -Algorithm SHA256).Hash.ToLowerInvariant()
    [IO.File]::WriteAllText($package + '.sha256', $hash + '  package.tar.gz' + "`n")
    & $entry -Action Install -Package $package
    $encodedPath = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($package))
    Assert-True ($global:MuxflowTestCaptured[7].Contains("install saved latest $encodedPath $hash -")) 'Package path or checksum was lost'
    Assert-Rejected { & $entry -Action Install -Package $package -Version 0.1.45 }
    Assert-Rejected { & $entry -Action Check -Package $package }
    Assert-Rejected { & $entry -Action Install -Package $package -PackageSha256 ('0' * 64) }
    [IO.File]::WriteAllText($package + '.sha256', ('0' * 64) + '  package.tar.gz')
    Assert-Rejected { & $entry -Action Install -Package $package }

    # A diagnostics-only run must never manufacture a GUI acceptance pass.
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot '../../release/windows/acceptance.ps1') -Destination $temp
    [IO.File]::WriteAllText((Join-Path $temp 'muxflow.ps1'), 'param($Action, $Distribution) Write-Output "simulated preflight"')
    & (Join-Path $temp 'acceptance.ps1') -OutputDirectory (Join-Path $temp 'evidence')
    $reportFile = Get-ChildItem -LiteralPath (Join-Path $temp 'evidence') -Filter report.json -Recurse
    $report = Get-Content -LiteralPath $reportFile.FullName -Raw | ConvertFrom-Json
    Assert-True ($report.overall -eq 'incomplete_or_failed') 'Unobserved Windows session was marked passed'
    Assert-True (@($report.manualChecks | Where-Object { $_.status -ne 'not_run' }).Count -eq 0) 'Manual checks must stay not_run'
    $desktopHash = 'a' * 64
    $helperHash = 'b' * 64
    $stub = 'param($Action, $Distribution) Write-Output "Desktop SHA256: ' + $desktopHash + '"; Write-Output "Helper SHA256: ' + $helperHash + '"'
    [IO.File]::WriteAllText((Join-Path $temp 'muxflow.ps1'), $stub)
    @{ desktopSha256 = $desktopHash; helperSha256 = $helperHash } | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $temp 'BUILD.json') -Encoding utf8
    & (Join-Path $temp 'acceptance.ps1') -OutputDirectory (Join-Path $temp 'matching-evidence')
    $reportFile = Get-ChildItem -LiteralPath (Join-Path $temp 'matching-evidence') -Filter report.json -Recurse
    $report = Get-Content -LiteralPath $reportFile.FullName -Raw | ConvertFrom-Json
    Assert-True ($report.packageIdentity -eq 'passed' -and $report.overall -ne 'passed') 'Matching binaries do not prove GUI acceptance'
    @{ desktopSha256 = $desktopHash; helperSha256 = ('c' * 64) } | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $temp 'BUILD.json') -Encoding utf8
    & (Join-Path $temp 'acceptance.ps1') -OutputDirectory (Join-Path $temp 'mismatched-evidence')
    $reportFile = Get-ChildItem -LiteralPath (Join-Path $temp 'mismatched-evidence') -Filter report.json -Recurse
    $report = Get-Content -LiteralPath $reportFile.FullName -Raw | ConvertFrom-Json
    Assert-True ($report.packageIdentity -eq 'failed' -and $report.overall -ne 'passed') 'Mismatched helper was accepted'

} finally {
    Remove-Item -LiteralPath $temp -Recurse -Force
}
$global:MuxflowTestExit = 23
$failed = $false
try { & $entry } catch { $failed = $_.Exception.Message.Contains('exit 23') }
Assert-True $failed 'WSL failure was not propagated'
# GitHub's shell wrapper propagates LASTEXITCODE, even after a caught failure.
$global:LASTEXITCODE = 0
Write-Output 'Windows entry-point and acceptance-report tests passed.'
