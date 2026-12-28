param([string]$Prefix = (Join-Path $env:USERPROFILE '.local'))

$Destination = Join-Path $Prefix 'bin/zyra.exe'
if (Test-Path -LiteralPath $Destination -PathType Leaf) {
    Remove-Item -LiteralPath $Destination -ErrorAction Stop
    Write-Output "Removed $Destination"
}
