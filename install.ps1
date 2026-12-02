$ErrorActionPreference = "Stop"

$Repo = "dhuruvm/graverburg"
$BinName = "graverburg.exe"
$Version = if ($env:GRAVERBURG_VERSION) { $env:GRAVERBURG_VERSION } else { "latest" }
$InstallDir = if ($env:GRAVERBURG_INSTALL_DIR) {
    $env:GRAVERBURG_INSTALL_DIR
} else {
    Join-Path $env:LOCALAPPDATA "Programs\graverburg\bin"
}

function Write-Log([string]$Message) {
    Write-Host "[graverburg] $Message"
}

function Install-FromSource {
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        throw "Prebuilt binary unavailable and 'cargo' is not installed. Install Rust 1.95+ from https://rustup.rs or run: cargo install --git https://github.com/$Repo.git graverburg-cli --locked"
    }
    Write-Log "Installing from source via Cargo..."
    & cargo install --git "https://github.com/$Repo.git" graverburg-cli --locked
    if ($LASTEXITCODE -ne 0) {
        throw "cargo install failed with exit code $LASTEXITCODE"
    }
    Write-Log "Installed via Cargo."
}

if ($env:GRAVERBURG_FROM_SOURCE -eq "1") {
    Install-FromSource
    exit 0
}

$Arch = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture
$Target = switch ($Arch) {
    "X64"   { "x86_64-pc-windows-msvc" }
    "Arm64" { "aarch64-pc-windows-msvc" }
    default { $null }
}

if (-not $Target) {
    Write-Log "Unsupported architecture ($Arch) for prebuilt binaries; falling back to Cargo source install."
    Install-FromSource
    exit 0
}

$Archive = "graverburg-$Target.zip"
$BaseUrl = if ($Version -eq "latest") {
    "https://github.com/$Repo/releases/latest/download"
} else {
    "https://github.com/$Repo/releases/download/$Version"
}

$TmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("graverburg-install-" + [System.Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $TmpDir -Force | Out-Null

try {
    $ArchivePath = Join-Path $TmpDir $Archive
    $ShaPath = Join-Path $TmpDir "$Archive.sha256"

    Write-Log "Downloading graverburg ($Target, $Version)..."
    try {
        Invoke-WebRequest -Uri "$BaseUrl/$Archive" -OutFile $ArchivePath -UseBasicParsing
    } catch {
        Write-Log "Prebuilt release not found at $BaseUrl/$Archive; falling back to Cargo source install."
        Install-FromSource
        exit 0
    }

    try {
        Invoke-WebRequest -Uri "$BaseUrl/$Archive.sha256" -OutFile $ShaPath -UseBasicParsing
        $Expected = ((Get-Content $ShaPath -Raw).Trim() -split '\s+')[0].ToLowerInvariant()
        $Actual = (Get-FileHash -Path $ArchivePath -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($Expected -ne $Actual) {
            throw "Checksum mismatch: expected $Expected, got $Actual"
        }
        Write-Log "SHA-256 checksum verified"
    } catch {
        if ($_.Exception.Message -like "Checksum mismatch*") {
            throw
        }
    }

    Expand-Archive -Path $ArchivePath -DestinationPath $TmpDir -Force
    $ExeSource = Get-ChildItem -Path $TmpDir -Filter $BinName -Recurse | Select-Object -First 1
    if (-not $ExeSource) {
        throw "Failed to locate $BinName inside $Archive"
    }

    New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
    $ExeDest = Join-Path $InstallDir $BinName
    Copy-Item -Path $ExeSource.FullName -Destination $ExeDest -Force
    Write-Log "Installed graverburg to $ExeDest"

    $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
    $PathEntries = if ($UserPath) { $UserPath -split ';' | Where-Object { $_ } } else { @() }
    if ($PathEntries -notcontains $InstallDir) {
        $NewPath = ($PathEntries + $InstallDir) -join ';'
        [Environment]::SetEnvironmentVariable("Path", $NewPath, "User")
        $env:Path = "$env:Path;$InstallDir"
        Write-Log "Added $InstallDir to your User PATH (restart your terminal if needed)."
    }

    & $ExeDest --version
} finally {
    Remove-Item -Path $TmpDir -Recurse -Force -ErrorAction SilentlyContinue
}
