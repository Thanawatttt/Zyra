param(
    [ValidateSet('x86_64', 'aarch64')]
    [string[]]$Architecture = @('x86_64', 'aarch64')
)

$ErrorActionPreference = 'Stop'
$Repo = Split-Path -Parent $PSScriptRoot
$HostTriple = ((rustc -vV | Select-String '^host: ').Line -replace '^host: ', '')
$RustRoot = rustc --print sysroot
$Linker = Join-Path $RustRoot "lib/rustlib/$HostTriple/bin/rust-lld.exe"
if (-not (Test-Path -LiteralPath $Linker -PathType Leaf)) { throw "Rust LLD is missing at $Linker" }
Get-Command zig -ErrorAction Stop | Out-Null
$Tools = New-Item -ItemType Directory -Force -Path (Join-Path $Repo 'target/musl-tools')
$Archiver = Join-Path $Tools.FullName 'zig-ar.cmd'
"@echo off", 'zig ar %*' | Set-Content -Encoding ascii -LiteralPath $Archiver
$Saved = @{}
$BuildArgs = @('build', '--release', '--locked', '--manifest-path', (Join-Path $Repo 'Cargo.toml'))

try {
    foreach ($Arch in $Architecture) {
        $Triple = "$Arch-unknown-linux-musl"
        $Prefix = $Triple.Replace('-', '_')
        $CargoPrefix = 'CARGO_TARGET_' + $Prefix.ToUpperInvariant()
        $Compiler = Join-Path $Tools.FullName "$Arch-cc.cmd"
        "@echo off", "zig cc -target $Arch-linux-musl %*" | Set-Content -Encoding ascii -LiteralPath $Compiler
        $Variables = @{
            "CC_$Prefix" = $Compiler
            "AR_$Prefix" = $Archiver
            "CFLAGS_$Prefix" = "-target $Arch-linux-musl"
            ("${CargoPrefix}_LINKER") = $Linker
            ("${CargoPrefix}_RUSTFLAGS") = '-C linker-flavor=ld.lld'
        }
        foreach ($Name in $Variables.Keys) {
            if (-not $Saved.ContainsKey($Name)) { $Saved[$Name] = [Environment]::GetEnvironmentVariable($Name) }
            [Environment]::SetEnvironmentVariable($Name, $Variables[$Name])
        }
        rustup target add $Triple
        if ($LASTEXITCODE -ne 0) { throw "Could not install Rust target $Triple" }
        $BuildArgs += @('--target', $Triple)
    }
    cargo @BuildArgs
    if ($LASTEXITCODE -ne 0) { throw 'Linux musl build failed' }
} finally {
    foreach ($Name in $Saved.Keys) { [Environment]::SetEnvironmentVariable($Name, $Saved[$Name]) }
}

