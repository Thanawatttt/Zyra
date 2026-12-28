param(
    [string]$Binary,
    [string]$Prefix = (Join-Path $env:USERPROFILE '.local')
)

$ErrorActionPreference = 'Stop'
$Repo = Split-Path -Parent $PSScriptRoot
if (-not $Binary) {
    cargo build --manifest-path (Join-Path $Repo 'Cargo.toml') --release --locked
    if ($LASTEXITCODE -ne 0) { throw 'Zyra build failed' }
    $Target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $Repo 'target' }
    $Binary = Join-Path $Target 'release/zyra.exe'
}
if (-not (Test-Path -LiteralPath $Binary -PathType Leaf)) { throw "Binary not found at $Binary" }
$Directory = Join-Path $Prefix 'bin'
New-Item -ItemType Directory -Force -Path $Directory | Out-Null
$Destination = Join-Path $Directory 'zyra.exe'
Copy-Item -LiteralPath $Binary -Destination $Destination -Force
Write-Output "Installed $Destination"
