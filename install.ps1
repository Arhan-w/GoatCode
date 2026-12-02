$ErrorActionPreference = "Stop"

$Repo = if ($env:IBEX_REPO) { $env:IBEX_REPO } else { "Arhan-w/ibex" }
$FallbackRepo = "Arhan-w/GoatCode"
$Branch = if ($env:IBEX_BRANCH) { $env:IBEX_BRANCH } else { "main" }
$InstallDir = if ($env:IBEX_INSTALL_DIR) { $env:IBEX_INSTALL_DIR } else { Join-Path $env:USERPROFILE ".ibex\bin" }
$VendorDir = if ($env:IBEX_VENDOR_DIR) { $env:IBEX_VENDOR_DIR } else { Join-Path $env:USERPROFILE ".ibex\ide-vendor" }
$Target = Join-Path $InstallDir "ibex.exe"
$AliasTarget = Join-Path $InstallDir "goat.exe"

New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null

Write-Host "Installing ibex into $InstallDir..." -ForegroundColor Cyan

$InstalledFromRelease = $false
$Candidates = @(
  @{ Repo = $Repo; Zip = "ibex-windows-x64-ide.zip"; Bin = "ibex-windows-x64.exe" },
  @{ Repo = $FallbackRepo; Zip = "goat-windows-x64-ide.zip"; Bin = "goat-windows-x64.exe" }
)

foreach ($cand in $Candidates) {
  $ZipUrl = "https://github.com/$($cand.Repo)/releases/latest/download/$($cand.Zip)"
  $ZipTmp = Join-Path $env:TEMP $cand.Zip
  try {
    Invoke-WebRequest -Uri $ZipUrl -OutFile $ZipTmp -UseBasicParsing
    $ExtractDir = Join-Path $env:TEMP ("ibex-extract-" + [System.Guid]::NewGuid().ToString("N"))
    Expand-Archive -Path $ZipTmp -DestinationPath $ExtractDir -Force
    Remove-Item $ZipTmp -Force -ErrorAction SilentlyContinue

    $ExtractedBin = Get-ChildItem -Path $ExtractDir -Filter "*.exe" -File | Select-Object -First 1
    if ($null -ne $ExtractedBin) {
      Copy-Item $ExtractedBin.FullName $Target -Force
      Copy-Item $Target $AliasTarget -Force
      $ExtractedVendor = Join-Path $ExtractDir "ide-vendor"
      if (Test-Path $ExtractedVendor) {
        New-Item -ItemType Directory -Force -Path $VendorDir | Out-Null
        Copy-Item -Path (Join-Path $ExtractedVendor "*") -Destination $VendorDir -Recurse -Force
      }
      Remove-Item $ExtractDir -Recurse -Force -ErrorAction SilentlyContinue
      $InstalledFromRelease = $true
      break
    }
    Remove-Item $ExtractDir -Recurse -Force -ErrorAction SilentlyContinue
  } catch {
    $BinUrl = "https://github.com/$($cand.Repo)/releases/latest/download/$($cand.Bin)"
    try {
      Invoke-WebRequest -Uri $BinUrl -OutFile $Target -UseBasicParsing
      Copy-Item $Target $AliasTarget -Force
      $InstalledFromRelease = $true
      break
    } catch {
      # Continue to next candidate or source build
    }
  }
}

if (-not $InstalledFromRelease) {
  Write-Host "No prebuilt Windows release binary found; building ibex from source..." -ForegroundColor Yellow
  $TempDir = Join-Path $env:TEMP ("ibex-src-" + [System.Guid]::NewGuid().ToString("N"))
  New-Item -ItemType Directory -Force -Path $TempDir | Out-Null

  try {
    if (Get-Command git -ErrorAction SilentlyContinue) {
      git clone --depth 1 --branch $Branch "https://github.com/$Repo.git" "$TempDir\src"
      $SrcRoot = "$TempDir\src"
    } else {
      $ZipUrl = "https://github.com/$Repo/archive/refs/heads/$Branch.zip"
      $ZipFile = Join-Path $TempDir "src.zip"
      Invoke-WebRequest -Uri $ZipUrl -OutFile $ZipFile -UseBasicParsing
      Expand-Archive -Path $ZipFile -DestinationPath $TempDir -Force
      $SrcRoot = (Get-ChildItem -Path $TempDir -Directory | Select-Object -First 1).FullName
    }

    $RepoVendor = Join-Path $SrcRoot "src\ide\vendor\vs"
    if (Test-Path $RepoVendor) {
      New-Item -ItemType Directory -Force -Path $VendorDir | Out-Null
      Copy-Item -Path $RepoVendor -Destination $VendorDir -Recurse -Force
    }

    Push-Location $SrcRoot
    if ((Get-Command cargo -ErrorAction SilentlyContinue) -and (Test-Path "rust\Cargo.toml")) {
      Write-Host "Building native Rust binaries via Cargo..." -ForegroundColor Cyan
      cargo build --release --manifest-path rust\Cargo.toml
      $BinDir = if (Test-Path "target\release\ibex.exe") { "target\release" } else { "rust\target\release" }
      Copy-Item "$BinDir\ibex.exe" $Target -Force
      if (Test-Path "$BinDir\goat.exe") {
        Copy-Item "$BinDir\goat.exe" $AliasTarget -Force
      } else {
        Copy-Item $Target $AliasTarget -Force
      }
    } else {
      if (-not (Get-Command bun -ErrorAction SilentlyContinue)) {
        Write-Host "Installing Bun runtime to compile ibex..." -ForegroundColor Cyan
        powershell -ExecutionPolicy Bypass -Command "irm bun.sh/install.ps1 | iex"
        $env:PATH = "$env:USERPROFILE\.bun\bin;$env:PATH"
      }
      bun install --production
      bun build src/index.ts --compile --outfile $Target
      Copy-Item $Target $AliasTarget -Force
    }
    Pop-Location
  } finally {
    Remove-Item -Recurse -Force $TempDir -ErrorAction SilentlyContinue
  }
}

$CurrentPath = [Environment]::GetEnvironmentVariable("Path", "User")
if (-not ($CurrentPath -split ";" | Where-Object { $_ -eq $InstallDir })) {
  $NewPath = if ([string]::IsNullOrWhiteSpace($CurrentPath)) { $InstallDir } else { "$CurrentPath;$InstallDir" }
  [Environment]::SetEnvironmentVariable("Path", $NewPath, "User")
  Write-Host "Added $InstallDir to your User PATH." -ForegroundColor Green
}

Write-Host ""
Write-Host "ibex installed successfully!" -ForegroundColor Green
Write-Host "  Binary: $Target"
Write-Host "  Alias:  $AliasTarget"
Write-Host ""
Write-Host "Open a new terminal and run: ibex" -ForegroundColor Cyan
