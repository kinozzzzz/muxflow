# Shared by the native development entry point and its contract tests.
Set-StrictMode -Version Latest

function Invoke-CheckedNative {
    param([string]$Program, [string[]]$Arguments = @())
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "$Program failed with exit code $LASTEXITCODE."
    }
}

function Assert-WindowsExecutable {
    param([Parameter(Mandatory)][string]$Path)
    $stream = [IO.File]::OpenRead($Path)
    $reader = [IO.BinaryReader]::new($stream)
    try {
        if ($stream.Length -lt 64 -or $reader.ReadUInt16() -ne 0x5A4D) {
            throw 'The build output is not a Windows PE executable.'
        }
        $stream.Position = 0x3C
        $offset = $reader.ReadUInt32()
        if ($offset -lt 64 -or $offset -gt ($stream.Length - 26)) {
            throw 'The build output has an invalid PE header offset.'
        }
        $stream.Position = $offset
        if ($reader.ReadUInt32() -ne 0x00004550 -or $reader.ReadUInt16() -ne 0x8664) {
            throw 'The build output must be a native x86-64 Windows executable.'
        }
        $stream.Position = $offset + 22
        $characteristics = $reader.ReadUInt16()
        if (($characteristics -band 0x0002) -eq 0 -or ($characteristics -band 0x2000) -ne 0) {
            throw 'The build output is not an executable application.'
        }
        if ($reader.ReadUInt16() -ne 0x020B) {
            throw 'The build output must use the PE32+ optional header.'
        }
    } finally {
        $reader.Dispose()
    }
}

function Get-PinnedRustVersion {
    param([string]$Repository)
    $toolchain = Get-Content -LiteralPath (Join-Path $Repository 'rust-toolchain.toml') -Raw
    $match = [regex]::Match($toolchain, '(?m)^channel\s*=\s*"(\d+\.\d+\.\d+)"\s*$')
    if (-not $match.Success) { throw 'rust-toolchain.toml must pin an exact stable Rust version.' }
    return $match.Groups[1].Value
}
