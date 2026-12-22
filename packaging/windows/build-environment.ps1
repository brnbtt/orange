# Runs a native command whose exit code, not its stderr, says whether it worked.
#
# Windows PowerShell turns redirected native stderr into error records, and
# ErrorActionPreference=Stop makes the first one fatal. Cargo reports ordinary
# progress there, so a caller piping a script through `2>&1` killed it mid-run.
# Read $LASTEXITCODE afterwards.
function Invoke-Native {
    param([Parameter(Mandatory = $true)][scriptblock]$Command)
    $ErrorActionPreference = "Continue"
    & $Command
}

function Set-OrangeDevelopmentCargoTarget {
    param([Parameter(Mandatory = $true)][string]$Root)

    if ($env:CARGO_TARGET_DIR) { return $env:CARGO_TARGET_DIR }

    try {
        $gitCommonDirectory = (& git -C $Root rev-parse --path-format=absolute --git-common-dir 2>$null)
        if ($LASTEXITCODE -ne 0 -or [string]::IsNullOrWhiteSpace($gitCommonDirectory)) {
            throw "Git common directory is unavailable"
        }
        $repositoryRoot = Split-Path -Parent $gitCommonDirectory.Trim()
        $env:CARGO_TARGET_DIR = Join-Path $repositoryRoot "target\worktree-shared"
    } catch {
        $env:CARGO_TARGET_DIR = Join-Path $Root "target\worktree-shared"
    }
    return $env:CARGO_TARGET_DIR
}

function Invoke-WithOrangeBuildTarget {
    param(
        [Parameter(Mandatory = $true)][string]$TargetDirectory,
        [Parameter(Mandatory = $true)][string]$LockFileName,
        [Parameter(Mandatory = $true)][string]$LockErrorMessage,
        [Parameter(Mandatory = $true)][scriptblock]$Action
    )

    $hadTarget = Test-Path Env:CARGO_TARGET_DIR
    $previousTarget = $env:CARGO_TARGET_DIR
    $workflowLock = $null
    try {
        New-Item -ItemType Directory -Path $TargetDirectory -Force | Out-Null
        try {
            $workflowLock = [IO.File]::Open(
                (Join-Path $TargetDirectory $LockFileName),
                [IO.FileMode]::OpenOrCreate,
                [IO.FileAccess]::ReadWrite,
                [IO.FileShare]::None)
        } catch {
            throw $LockErrorMessage
        }
        $env:CARGO_TARGET_DIR = $TargetDirectory
        & $Action
    } finally {
        if ($workflowLock) { $workflowLock.Dispose() }
        if ($hadTarget) { $env:CARGO_TARGET_DIR = $previousTarget }
        else { Remove-Item Env:CARGO_TARGET_DIR -ErrorAction SilentlyContinue }
    }
}
