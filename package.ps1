param(
    [switch]$SkipTests,
    [string]$BuildId
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $MyInvocation.MyCommand.Path
$previousBuildId = $env:ORANGE_BUILD_ID
$previousChannel = $env:ORANGE_UPDATE_CHANNEL
$previousLinker = $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER
$iscc = @(
    (Join-Path $env:LOCALAPPDATA "Programs\Inno Setup 6\ISCC.exe")
    (Join-Path ${env:ProgramFiles(x86)} "Inno Setup 6\ISCC.exe")
) | Where-Object { Test-Path $_ } | Select-Object -First 1

if (-not $iscc) {
    throw "Inno Setup 6 was not found. Install it with: winget install JRSoftware.InnoSetup"
}

Push-Location $root
try {
    $targetDirectory = Join-Path $root "target\package-build"
    . .\packaging\windows\build-environment.ps1
    Invoke-WithOrangeBuildTarget `
        -TargetDirectory $targetDirectory `
        -LockFileName "orange-package.lock" `
        -LockErrorMessage "Another Orange packaging process is already running." `
        -Action {
        . .\dev.ps1
        . .\packaging\windows\package-provenance.ps1
        . .\packaging\windows\stage-gstreamer.ps1
        if (-not $env:GSTREAMER_1_0_ROOT_MSVC_X86_64) {
            throw "The GStreamer development environment is unavailable."
        }

        $BuildId = Assert-PackageProvenance -Root $root -BuildId $BuildId
        if (-not $SkipTests) {
            Invoke-Native { cargo test --locked --workspace }
            if ($LASTEXITCODE -ne 0) {
                throw "Workspace tests failed."
            }
        }

        $env:ORANGE_BUILD_ID = $BuildId
        $env:ORANGE_UPDATE_CHANNEL = "beta"
        # .cargo/config.toml selects rust-lld to keep local iteration fast. Release
        # artifacts stay on link.exe, which is what every shipped beta used.
        $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER = "link.exe"
        Invoke-Native { cargo build --locked --release -p orange -p orange-client -p orange-updater }
        if ($LASTEXITCODE -ne 0) {
            throw "Release build failed."
        }

        $runtimeDirectory = Join-Path $targetDirectory "package"
        $runtimeTarget = Join-Path $runtimeDirectory "vcruntime140.dll"
        New-Item -ItemType Directory -Path $runtimeDirectory -Force | Out-Null
        $runtimePatterns = @(
            (Join-Path $env:ProgramFiles "Microsoft Visual Studio\*\*\VC\Redist\MSVC\*\x64\Microsoft.VC*.CRT\vcruntime140.dll")
            (Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\*\*\VC\Redist\MSVC\*\x64\Microsoft.VC*.CRT\vcruntime140.dll")
        )
        $runtimeSource = Get-ChildItem $runtimePatterns -ErrorAction SilentlyContinue |
            Sort-Object { $_.VersionInfo.FileVersionRaw } -Descending |
            Select-Object -First 1
        if (-not $runtimeSource) {
            throw "vcruntime140.dll was not found in the Visual Studio redistributable directories."
        }
        Copy-Item $runtimeSource.FullName $runtimeTarget -Force
        $signature = Get-AuthenticodeSignature $runtimeTarget
        if ($signature.Status -ne "Valid" -or $signature.SignerCertificate.Subject -notlike "*Microsoft Corporation*") {
            throw "The Microsoft Visual C++ runtime DLL signature is invalid."
        }

    # Carry the media runtime rather than downloading it during setup. This also
    # verifies the staged tree resolves every element on its own, which is the
    # only check that runs before the installer reaches somebody else's machine:
    # a dev build uses the system GStreamer and would never notice a gap here.
        $staged = Copy-GStreamerRuntime `
            -GStreamerRoot $env:GSTREAMER_1_0_ROOT_MSVC_X86_64 `
            -Destination (Join-Path $runtimeDirectory "gstreamer") `
            -Seed @(Join-Path $targetDirectory "release\orange.exe")
        Write-Host ("GStreamer: {0} plugins, {1} files, {2:N1} MB, {3} elements verified" -f
            $staged.Plugins, $staged.Files, ($staged.Bytes / 1MB), $staged.Elements) -ForegroundColor DarkGray

        $metadata = Invoke-Native { cargo metadata --no-deps --format-version 1 } | ConvertFrom-Json
        $version = ($metadata.packages | Where-Object name -eq "orange-client").version
        Assert-PackageProvenance -Root $root -BuildId $BuildId | Out-Null
        & $iscc "/DAppVersion=$version" ".\packaging\windows\orange.iss"
        if ($LASTEXITCODE -ne 0) {
            throw "Installer build failed."
        }

        Write-Host "Installer: $root\dist\orange-setup-$version.exe" -ForegroundColor Green
    }
}
finally {
    $env:ORANGE_BUILD_ID = $previousBuildId
    $env:ORANGE_UPDATE_CHANNEL = $previousChannel
    $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER = $previousLinker
    Pop-Location
}
