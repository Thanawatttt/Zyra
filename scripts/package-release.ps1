param(
    [string]$OutDir = "target/dist"
)

$ErrorActionPreference = 'Stop'
$Repo = Split-Path -Parent $PSScriptRoot
$Version = ((Select-String -Path (Join-Path $Repo 'Cargo.toml') -Pattern '^version\s*=\s*"([^"]+)"').Matches[0].Groups[1].Value)
$Dist = New-Item -ItemType Directory -Force -Path (Join-Path $Repo $OutDir)
$Manifest = @()

$Artifacts = @(
    @{ Path = "target/release/zyra.exe"; Archive = "zyra-$Version-windows-x86_64.zip" },
    @{ Path = "target/x86_64-unknown-linux-musl/release/zyra"; Archive = "zyra-$Version-linux-x86_64-musl.tar.gz" },
    @{ Path = "target/aarch64-unknown-linux-musl/release/zyra"; Archive = "zyra-$Version-linux-aarch64-musl.tar.gz" }
)

foreach ($Item in $Artifacts) {
    $Bin = Join-Path $Repo $Item.Path
    if (-not (Test-Path -LiteralPath $Bin -PathType Leaf)) {
        Write-Warning "Skipping missing artifact: $Bin"
        continue
    }
    $Out = Join-Path $Dist $Item.Archive
    if ($Item.Archive.EndsWith('.zip')) {
        Compress-Archive -Path $Bin, (Join-Path $Repo 'LICENSE'), (Join-Path $Repo 'README.md') -DestinationPath $Out -Force
    } else {
        $BinDir = Split-Path -Parent $Bin
        $BinName = Split-Path -Leaf $Bin
        tar -czf $Out -C $BinDir $BinName -C $Repo LICENSE README.md
        if ($LASTEXITCODE -ne 0) { throw "Failed to package $Out" }
    }
    $Hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $Out).Hash.ToLowerInvariant()
    $Manifest += "$Hash  $($Item.Archive)"
}

$SumsPath = Join-Path $Dist "SHA256SUMS.txt"
$Manifest | Set-Content -Encoding ascii -LiteralPath $SumsPath
Write-Host "Wrote $SumsPath ($($Manifest.Count) artifacts)"
