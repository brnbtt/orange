$ErrorActionPreference = "Stop"

$root = Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
$helper = Join-Path $PSScriptRoot "build-environment.ps1"
if (-not (Test-Path -LiteralPath $helper -PathType Leaf)) {
    throw "Build environment helper is absent"
}
. $helper

function Assert-Equal {
    param([string]$Expected, [string]$Actual, [string]$Message)
    if ($Expected -cne $Actual) { throw "$Message (expected '$Expected', got '$Actual')" }
}

function Assert-SourceOrder {
    param([string]$Source, [string[]]$Fragments, [string]$Message)
    $position = -1
    foreach ($fragment in $Fragments) {
        $position = $Source.IndexOf($fragment, $position + 1, [StringComparison]::Ordinal)
        if ($position -lt 0) { throw $Message }
    }
}

$hadTarget = Test-Path Env:CARGO_TARGET_DIR
$previousTarget = $env:CARGO_TARGET_DIR
$previousPath = $env:Path
$temp = Join-Path ([IO.Path]::GetTempPath()) ("orange build environment " + [guid]::NewGuid().ToString("N"))
$main = Join-Path $temp "main repository"
$worktree = Join-Path $temp "linked worktree"
try {
    New-Item -ItemType Directory -Path $main | Out-Null
    & git -C $main init --quiet
    & git -C $main config user.email "test@orange.invalid"
    & git -C $main config user.name "Orange Test"
    Set-Content -LiteralPath (Join-Path $main "tracked.txt") -Value "fixture" -Encoding ASCII
    & git -C $main add tracked.txt
    & git -C $main commit --quiet -m initial
    & git -C $main worktree add --quiet --detach $worktree
    if ($LASTEXITCODE -ne 0) { throw "Could not create linked worktree fixture" }

    Remove-Item Env:CARGO_TARGET_DIR -ErrorAction SilentlyContinue
    $normalTarget = Set-OrangeDevelopmentCargoTarget -Root $main
    Remove-Item Env:CARGO_TARGET_DIR -ErrorAction SilentlyContinue
    $worktreeTarget = Set-OrangeDevelopmentCargoTarget -Root $worktree
    $expectedShared = Join-Path $main "target\worktree-shared"
    Assert-Equal $expectedShared $normalTarget "normal checkout target"
    Assert-Equal $expectedShared $worktreeTarget "linked worktree target"

    $preset = Join-Path $temp "preset target with spaces"
    $env:CARGO_TARGET_DIR = $preset
    Assert-Equal $preset (Set-OrangeDevelopmentCargoTarget -Root $worktree) "preset target"

    $nonGit = Join-Path $temp "not a repository"
    New-Item -ItemType Directory -Path $nonGit | Out-Null
    Remove-Item Env:CARGO_TARGET_DIR -ErrorAction SilentlyContinue
    Assert-Equal (Join-Path $nonGit "target\worktree-shared") (Set-OrangeDevelopmentCargoTarget -Root $nonGit) "non-Git fallback"

    $packageTarget = Join-Path $worktree "target\package-build"
    Remove-Item Env:CARGO_TARGET_DIR -ErrorAction SilentlyContinue
    Invoke-WithOrangeBuildTarget -TargetDirectory $packageTarget -LockFileName "orange-package.lock" -LockErrorMessage "package locked" -Action {
        Assert-Equal $packageTarget $env:CARGO_TARGET_DIR "scoped package target"
        if (-not (Test-Path -LiteralPath (Join-Path $packageTarget "orange-package.lock") -PathType Leaf)) {
            throw "package lock file is missing"
        }
        try {
            $secondLock = [IO.File]::Open((Join-Path $packageTarget "orange-package.lock"), "Open", "ReadWrite", "None")
            $secondLock.Dispose()
            throw "package lock was not exclusive"
        } catch {
            if ($_.Exception.Message -eq "package lock was not exclusive") { throw }
        }
    }
    if (Test-Path Env:CARGO_TARGET_DIR) { throw "unset target was not restored after success" }

    $heldLock = [IO.File]::Open((Join-Path $packageTarget "orange-package.lock"), "Open", "ReadWrite", "None")
    $env:CARGO_TARGET_DIR = $preset
    try {
        try {
            Invoke-WithOrangeBuildTarget -TargetDirectory $packageTarget -LockFileName "orange-package.lock" -LockErrorMessage "package locked" -Action {
                throw "contended package workflow ran"
            }
            throw "package lock contention was ignored"
        } catch {
            if ($_.Exception.Message -cne "package locked") { throw }
        }
    } finally {
        $heldLock.Dispose()
    }
    Assert-Equal $preset $env:CARGO_TARGET_DIR "preset target was not preserved on lock contention"

    $dev = Get-Content -LiteralPath (Join-Path $root "dev.ps1") -Raw
    $package = Get-Content -LiteralPath (Join-Path $root "package.ps1") -Raw
    $beta = Get-Content -LiteralPath (Join-Path $root "publish-beta.ps1") -Raw
    $iss = Get-Content -LiteralPath (Join-Path $PSScriptRoot "orange.iss") -Raw
    Assert-SourceOrder $dev @(
        '. (Join-Path $PSScriptRoot "packaging\windows\build-environment.ps1")',
        'Set-OrangeDevelopmentCargoTarget -Root $PSScriptRoot',
        'Write-Host "Cargo target $env:CARGO_TARGET_DIR"'
    ) "dev.ps1 does not use the target resolver"
    Assert-SourceOrder $package @(
        '$targetDirectory = Join-Path $root "target\package-build"',
        'Invoke-WithOrangeBuildTarget',
        '. .\dev.ps1',
        'cargo test --locked --workspace',
        'cargo build --locked --release',
        '$runtimeDirectory = Join-Path $targetDirectory "package"',
        'cargo metadata --no-deps --format-version 1',
        'Assert-PackageProvenance -Root $root -BuildId $BuildId | Out-Null',
        '& $iscc'
    ) "package workflow is not contained in a dedicated target"
    Assert-SourceOrder $beta @(
        'test-build-environment.ps1',
        'test-installer.ps1',
        'package.ps1'
    ) "beta publication does not run build environment preflight"
    if ($iss -notmatch 'target\\package-build\\release\\orange-tray\.exe' -or
        $iss -notmatch 'target\\package-build\\package\\gstreamer\\\*') {
        throw "installer does not reference package build artifacts"
    }
} finally {
    $env:Path = $previousPath
    if ($hadTarget) { $env:CARGO_TARGET_DIR = $previousTarget }
    else { Remove-Item Env:CARGO_TARGET_DIR -ErrorAction SilentlyContinue }
    if (Test-Path -LiteralPath $main) {
        & git -C $main worktree remove --force $worktree 2>$null
    }
    Remove-Item -LiteralPath $temp -Recurse -Force -ErrorAction SilentlyContinue
}

Write-Host "RESULT: build environment behavior passed"
