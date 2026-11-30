$ErrorActionPreference = 'Stop'

$Repo = 'xxb/tdu'
$Target = 'x86_64-pc-windows-msvc'
$Archive = "tdu-$Target.zip"
$BinName = 'tdu.exe'

$Arch = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture
if ($Arch -ne [System.Runtime.InteropServices.Architecture]::X64 -and
    $Arch -ne [System.Runtime.InteropServices.Architecture]::Arm64) {
    throw "Unsupported Windows architecture: $Arch"
}

if ($env:TDU_VERSION -and $env:TDU_VERSION.Trim().Length -gt 0) {
    $Version = $env:TDU_VERSION.Trim()
    if (-not $Version.StartsWith('v')) {
        $Version = "v$Version"
    }
    $BaseUrl = "https://github.com/$Repo/releases/download/$Version"
} else {
    $BaseUrl = "https://github.com/$Repo/releases/latest/download"
}

if ($env:TDU_INSTALL_DIR -and $env:TDU_INSTALL_DIR.Trim().Length -gt 0) {
    $InstallDir = $env:TDU_INSTALL_DIR.Trim()
} else {
    $InstallDir = Join-Path $env:LOCALAPPDATA 'tdu\bin'
}

$TempDir = Join-Path ([System.IO.Path]::GetTempPath()) ("tdu-install-" + [System.Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path $TempDir | Out-Null

try {
    $ArchivePath = Join-Path $TempDir $Archive
    $SumsPath = Join-Path $TempDir 'SHA256SUMS.txt'

    Write-Host "Downloading $Archive..."
    Invoke-WebRequest -Uri "$BaseUrl/$Archive" -OutFile $ArchivePath -UseBasicParsing
    Invoke-WebRequest -Uri "$BaseUrl/SHA256SUMS.txt" -OutFile $SumsPath -UseBasicParsing

    $ExpectedLine = Get-Content -Path $SumsPath | Where-Object { $_ -match "\s+$([regex]::Escape($Archive))$" } | Select-Object -First 1
    if (-not $ExpectedLine) {
        throw "Checksum entry for $Archive not found in SHA256SUMS.txt."
    }
    $ExpectedHash = ($ExpectedLine -split '\s+')[0].ToLowerInvariant()
    $ActualHash = (Get-FileHash -Path $ArchivePath -Algorithm SHA256).Hash.ToLowerInvariant()

    if ($ExpectedHash -ne $ActualHash) {
        throw "SHA256 mismatch for ${Archive}: expected $ExpectedHash, got $ActualHash."
    }
    Write-Host 'Verified SHA256 checksum.'

    $ExtractDir = Join-Path $TempDir 'extract'
    Expand-Archive -Path $ArchivePath -DestinationPath $ExtractDir -Force

    $SourceBin = Join-Path $ExtractDir $BinName
    if (-not (Test-Path $SourceBin)) {
        throw "Binary '$BinName' not found inside $Archive."
    }

    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    $DestBin = Join-Path $InstallDir $BinName
    Copy-Item -Path $SourceBin -Destination $DestBin -Force

    $UserPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    $PathEntries = if ($UserPath) { $UserPath -split ';' | Where-Object { $_ -ne '' } } else { @() }
    if ($PathEntries -notcontains $InstallDir) {
        $NewPath = (@($PathEntries) + $InstallDir) -join ';'
        [Environment]::SetEnvironmentVariable('Path', $NewPath, 'User')
        Write-Host "Added '$InstallDir' to your User PATH (restart terminal to take effect)."
    }

    $VersionOutput = & $DestBin --version
    Write-Host "Installed $VersionOutput to $DestBin"
} finally {
    if (Test-Path $TempDir) {
        Remove-Item -Path $TempDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
