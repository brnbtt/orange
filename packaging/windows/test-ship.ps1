# Runs the real ship.ps1 in a throwaway repository with a local "origin" and
# fake az, gh and cargo commands. Nothing here can push, publish or build Orange.
$ErrorActionPreference = "Stop"
$root = Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
$git = Split-Path (Get-Command git -ErrorAction Stop).Source
$temp = Join-Path $env:TEMP ("orange-ship-test-" + [guid]::NewGuid().ToString("N"))
$repo = Join-Path $temp "repo"
$fake = Join-Path $temp "bin"
$powershell = Join-Path $PSHOME "powershell.exe"
$previousPath = $env:Path
$previousGitConfig = $env:GIT_CONFIG_GLOBAL

function Assert($condition, [string]$message) { if (-not $condition) { throw $message } }

function Invoke-Repo {
    $ErrorActionPreference = "Continue"
    & git -C $repo @args 2>&1 | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "fixture git $args failed" }
}

# Piped on purpose: cargo's progress on stderr used to end the run right here.
function Invoke-Ship([string]$Arguments) {
    Remove-Item -LiteralPath "$fake\cargo.txt" -ErrorAction SilentlyContinue
    $ErrorActionPreference = "Continue"
    & $powershell -NoProfile -ExecutionPolicy Bypass -Command "& '$repo\ship.ps1' $Arguments -Confirm:`$false 2>&1 | Out-String -Width 400" 2>&1 | Out-String
}

function Get-Head { "$(& git -C $repo rev-parse HEAD)".Trim() }
function Get-CargoCalls {
    if (Test-Path "$fake\cargo.txt") { Get-Content -LiteralPath "$fake\cargo.txt" -Raw } else { "" }
}

try {
    New-Item -ItemType Directory -Path "$repo\packaging\windows", $fake -Force | Out-Null
    foreach ($file in "ship.ps1", "publish-beta.ps1", "packaging\windows\build-environment.ps1") {
        Copy-Item -LiteralPath (Join-Path $root $file) -Destination (Join-Path $repo $file)
    }
    Set-Content "$repo\dev.ps1" "# fixture" -Encoding ASCII
    # Publishing stops at packaging, which is after everything under test.
    Set-Content "$repo\package.ps1" 'param([switch]$SkipTests, [string]$BuildId) throw "fixture stops at packaging"' -Encoding ASCII
    foreach ($name in "test-build-environment", "test-installer", "test-beta-publish") {
        Set-Content "$repo\packaging\windows\$name.ps1" "# fixture" -Encoding ASCII
    }
    Set-Content "$repo\Cargo.toml" "[workspace.package]`r`nversion = `"1.2.3`"" -Encoding ASCII
    Set-Content "$repo\Cargo.lock" "# fixture" -Encoding ASCII
    # The release container exists; no installer blob does.
    Set-Content "$fake\az.cmd" "@echo off`r`nif `"%2`"==`"container`" (echo {}& exit /b 0)`r`nexit /b 1" -Encoding ASCII
    Set-Content "$fake\gh.cmd" "@exit /b 0" -Encoding ASCII
    Set-Content "$fake\cargo.cmd" (@(
        "@echo off", "echo    Compiling fixture 1>&2", "echo %* >> `"%~dp0cargo.txt`"",
        "if `"%1`"==`"metadata`" echo {`"packages`":[{`"name`":`"orange-client`",`"version`":`"1.2.3`"}]}",
        "exit /b 0") -join "`r`n") -Encoding ASCII
    $env:Path = "$fake;$git;$env:SystemRoot\System32"
    # This machine's own git identity must not answer for the fixture's.
    Set-Content "$temp\gitconfig" "" -Encoding ASCII
    $env:GIT_CONFIG_GLOBAL = "$temp\gitconfig"

    & git init --quiet --bare "$temp\origin.git"
    & git init --quiet $repo
    Invoke-Repo config user.email "test@orange.invalid"
    Invoke-Repo config user.name "Orange Test"
    Invoke-Repo config core.autocrlf false
    Invoke-Repo checkout -b main
    Invoke-Repo add .
    Invoke-Repo commit -m initial
    Invoke-Repo remote add origin "$temp\origin.git"
    Invoke-Repo push origin main
    $start = Get-Head

    # Each of these used to fail only after the bump was committed or pushed.
    $output = Invoke-Ship "-SkipTests -Notes ('two' + [char]10 + 'lines')"
    Assert ($output -match "must be one line") "multi-line notes were not refused: $output"
    Invoke-Repo checkout -b topic
    $output = Invoke-Ship "-SkipTests -Notes 'Fixture'"
    Assert ($output -match "Ship from main") "a topic branch was not refused: $output"
    Invoke-Repo checkout main
    Invoke-Repo commit --allow-empty -m ahead
    Invoke-Repo push origin main
    Invoke-Repo reset --hard $start
    $output = Invoke-Ship "-SkipTests -Notes 'Fixture'"
    Assert ($output -match "does not contain origin/main") "a stale main was not refused: $output"
    Invoke-Repo merge --ff-only origin/main
    $ready = Get-Head
    Invoke-Repo config --unset user.email
    Invoke-Repo config user.useConfigOnly true
    $output = Invoke-Ship "-SkipTests -Notes 'Fixture'"
    Assert ($output -match "no name and email") "a missing git identity was not refused: $output"
    Invoke-Repo config user.email "test@orange.invalid"
    Assert ((Get-Head) -ceq $ready -and -not (& git -C $repo status --porcelain)) "a refused ship changed the repository"
    Write-Host "PASS: Bad notes, a topic branch, a stale main and a missing git identity are refused before anything changes"

    $output = Invoke-Ship "-SkipTests -Notes 'Fixture'"
    Assert ($output -match "fixture stops at packaging") "ship did not reach packaging: $output"
    Assert ((Get-CargoCalls) -notmatch "(?m)^test ") "-SkipTests still ran the test suite"
    Assert ((Get-Content "$repo\Cargo.toml" -Raw) -match 'version = "1\.2\.4"') "the version was not bumped"
    Assert ("$(& git --git-dir "$temp\origin.git" rev-parse main)".Trim() -ceq (Get-Head)) "the bump was not pushed"
    Write-Host "PASS: -SkipTests skips the suite, and piped cargo progress does not stop a ship"

    Invoke-Repo reset --hard HEAD~1
    Invoke-Repo push --force origin main
    $output = Invoke-Ship "-Major -Notes 'Fixture'"
    Assert ((Get-CargoCalls) -match "(?m)^test --locked --workspace") "the suite did not run by default: $output"
    Assert ((Get-Content "$repo\Cargo.toml" -Raw) -match 'version = "2\.0\.0"') "-Major did not ship 2.0.0: $output"
    Write-Host "PASS: The suite runs unless it is skipped, and -Major resets the minor and patch numbers"
    Write-Host "RESULT: ship checks passed"
} finally {
    $env:Path = $previousPath
    $env:GIT_CONFIG_GLOBAL = $previousGitConfig
    Remove-Item -LiteralPath $temp -Recurse -Force -ErrorAction SilentlyContinue
}