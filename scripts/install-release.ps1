& {
    param([string]$Prefix = (Join-Path $env:USERPROFILE '.local'))

    $ErrorActionPreference = 'Stop'
    if ($env:OS -ne 'Windows_NT' -or [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne 'X64') {
        throw 'The prebuilt Windows installer supports Windows x64.'
    }

    $Repo = 'https://github.com/Thanawatttt/Zyra'
    $Release = Invoke-RestMethod 'https://api.github.com/repos/Thanawatttt/Zyra/releases/latest'
    $Tag = [string]$Release.tag_name
    if ($Tag -cnotmatch '^v[0-9][0-9A-Za-z._-]*$') {
        throw 'No published Zyra release was found.'
    }
    $Version = $Tag.Substring(1)
    $Archive = "zyra-$Version-windows-x86_64.zip"
    $Temporary = Join-Path ([System.IO.Path]::GetTempPath()) ('zyra-' + [guid]::NewGuid())
    $Zip = Join-Path $Temporary $Archive
    $Manifest = Join-Path $Temporary 'SHA256SUMS.txt'
    $Staged = $null

    try {
        New-Item -ItemType Directory -Path $Temporary | Out-Null
        Invoke-WebRequest -UseBasicParsing -Uri "$Repo/releases/download/$Tag/$Archive" -OutFile $Zip
        Invoke-WebRequest -UseBasicParsing -Uri "$Repo/releases/download/$Tag/SHA256SUMS.txt" -OutFile $Manifest

        $Pattern = '^([a-fA-F0-9]{64})\s+\*?' + [regex]::Escape($Archive) + '$'
        $Entries = @(Select-String -LiteralPath $Manifest -Pattern $Pattern)
        $Actual = (Get-FileHash -Algorithm SHA256 -LiteralPath $Zip).Hash
        if ($Entries.Count -ne 1 -or $Actual -ine $Entries[0].Matches[0].Groups[1].Value) {
            throw 'Zyra archive checksum did not match the release manifest.'
        }
        $Extracted = Join-Path $Temporary 'extracted'
        Expand-Archive -LiteralPath $Zip -DestinationPath $Extracted
        $Binary = Join-Path $Extracted 'zyra.exe'
        if (-not (Test-Path -LiteralPath $Binary -PathType Leaf)) {
            throw 'The Zyra archive does not contain zyra.exe.'
        }

        $Directory = Join-Path $Prefix 'bin'
        New-Item -ItemType Directory -Force -Path $Directory | Out-Null
        $Destination = Join-Path $Directory 'zyra.exe'
        $Staged = Join-Path $Directory ('.zyra-' + [guid]::NewGuid() + '.tmp')
        Copy-Item -LiteralPath $Binary -Destination $Staged
        if (Test-Path -LiteralPath $Destination) {
            [System.IO.File]::Replace($Staged, $Destination, [NullString]::Value)
        } else {
            [System.IO.File]::Move($Staged, $Destination)
        }

        $UserPath = [Environment]::GetEnvironmentVariable('Path', 'User')
        if (($UserPath -split ';') -notcontains $Directory) {
            $UserPath = (@($UserPath, $Directory) | Where-Object { $_ }) -join ';'
            [Environment]::SetEnvironmentVariable('Path', $UserPath, 'User')
        }
        if (($env:Path -split ';') -notcontains $Directory) {
            $env:Path = (@($env:Path, $Directory) | Where-Object { $_ }) -join ';'
        }
        Write-Output "Installed Zyra $Version to $Destination"
    } finally {
        if ($Staged -and (Test-Path -LiteralPath $Staged)) {
            Remove-Item -LiteralPath $Staged -Force
        }
        if (Test-Path -LiteralPath $Temporary) {
            Remove-Item -LiteralPath $Temporary -Recurse -Force
        }
    }
}
