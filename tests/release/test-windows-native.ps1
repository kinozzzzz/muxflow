#requires -Version 7.2
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
. (Join-Path $PSScriptRoot '../../release/windows/native/common.ps1')

function Assert-Rejected([scriptblock]$Action) {
    $rejected = $false
    try { & $Action } catch { $rejected = $true }
    if (-not $rejected) { throw 'Expected rejection.' }
}

$temporary = Join-Path ([IO.Path]::GetTempPath()) ('muxflow-native-test-' + [Guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $temporary
try {
    $file = Join-Path $temporary 'not a Linux binary.exe'
    [IO.File]::WriteAllBytes($file, [byte[]]@(0x7F, 0x45, 0x4C, 0x46))
    Assert-Rejected { Assert-WindowsExecutable $file }

    $bytes = [byte[]]::new(128)
    [BitConverter]::GetBytes([uint16]0x5A4D).CopyTo($bytes, 0)
    [BitConverter]::GetBytes([uint32]64).CopyTo($bytes, 0x3C)
    [BitConverter]::GetBytes([uint32]0x00004550).CopyTo($bytes, 64)
    [BitConverter]::GetBytes([uint16]0x8664).CopyTo($bytes, 68)
    [BitConverter]::GetBytes([uint16]0x0002).CopyTo($bytes, 86)
    [BitConverter]::GetBytes([uint16]0x020B).CopyTo($bytes, 88)
    [IO.File]::WriteAllBytes($file, $bytes)
    Assert-WindowsExecutable $file

    # Reject a DLL, another CPU architecture and an out-of-bounds PE header.
    [BitConverter]::GetBytes([uint16]0x2002).CopyTo($bytes, 86)
    [IO.File]::WriteAllBytes($file, $bytes)
    Assert-Rejected { Assert-WindowsExecutable $file }
    [BitConverter]::GetBytes([uint16]0x0002).CopyTo($bytes, 86)
    [BitConverter]::GetBytes([uint16]0xAA64).CopyTo($bytes, 68)
    [IO.File]::WriteAllBytes($file, $bytes)
    Assert-Rejected { Assert-WindowsExecutable $file }
    [BitConverter]::GetBytes([uint32]::MaxValue).CopyTo($bytes, 0x3C)
    [IO.File]::WriteAllBytes($file, $bytes)
    Assert-Rejected { Assert-WindowsExecutable $file }

    Set-Content -LiteralPath (Join-Path $temporary 'rust-toolchain.toml') -Value '[toolchain]', 'channel = "1.97.1"'
    if ((Get-PinnedRustVersion $temporary) -ne '1.97.1') { throw 'Lost the pinned Rust version.' }
    Set-Content -LiteralPath (Join-Path $temporary 'rust-toolchain.toml') -Value '[toolchain]', 'channel = "stable"'
    Assert-Rejected { Get-PinnedRustVersion $temporary }

    $pwsh = (Get-Process -Id $PID).Path
    Invoke-CheckedNative $pwsh @('-NoProfile', '-Command', 'exit 0')
    Assert-Rejected { Invoke-CheckedNative $pwsh @('-NoProfile', '-Command', 'exit 23') }
} finally {
    Remove-Item -LiteralPath $temporary -Recurse -Force
}
$global:LASTEXITCODE = 0
Write-Output 'Native Windows development script tests passed.'
