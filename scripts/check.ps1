param(
    [switch]$Test,
    [switch]$Changed,
    [string]$Base = "origin/main"
)

$ErrorActionPreference = 'Stop'

function Invoke-Check {
    param(
        [string]$Label,
        [scriptblock]$Command
    )
    Write-Host "==> $Label"
    & $Command
    if ($LASTEXITCODE -ne 0) {
        throw "$Label failed with exit code $LASTEXITCODE"
    }
}

function Get-CargoTargetDir {
    $meta = cargo metadata --no-deps --format-version 1 | ConvertFrom-Json
    return $meta.target_directory
}

function Test-ToolBinaryFresh {
    param(
        [string]$BinaryPath,
        [string]$RepoRoot,
        [string]$Package
    )
    if (-not (Test-Path -LiteralPath $BinaryPath)) {
        return $false
    }
    $binTime = (Get-Item -LiteralPath $BinaryPath).LastWriteTimeUtc
    $lockPath = Join-Path $RepoRoot "Cargo.lock"
    if ((Test-Path -LiteralPath $lockPath) -and ((Get-Item -LiteralPath $lockPath).LastWriteTimeUtc -gt $binTime)) {
        return $false
    }
    $srcDir = Join-Path $RepoRoot "tools\$Package"
    foreach ($file in (Get-ChildItem -LiteralPath $srcDir -Recurse -File)) {
        if ($file.LastWriteTimeUtc -gt $binTime) {
            return $false
        }
    }
    return $true
}

function Invoke-CheckTool {
    param(
        [string]$RepoRoot,
        [string]$TargetDir,
        [string]$Package
    )
    $bin = Join-Path $TargetDir "debug\$Package.exe"
    if (Test-ToolBinaryFresh -BinaryPath $bin -RepoRoot $RepoRoot -Package $Package) {
        & $bin --root $RepoRoot
    } else {
        cargo run -q -p $Package --locked -- --root $RepoRoot
    }
}

function Get-ChangedPackages {
    param([string]$BaseRef)
    $files = @(
        (git diff --name-only "$BaseRef...HEAD" 2>$null)
        (git diff --name-only 2>$null)
        (git diff --cached --name-only 2>$null)
        (git ls-files --others --exclude-standard 2>$null)
    ) | Where-Object { $_ } | Sort-Object -Unique

    $pkgs = New-Object System.Collections.Generic.HashSet[string]
    foreach ($f in $files) {
        $norm = $f -replace '\\', '/'
        if ($norm -eq 'Cargo.toml' -or $norm -eq 'Cargo.lock') {
            return @('--workspace')
        }
        if ($norm -match '^(?:crates|tools)/([^/]+)/') {
            $name = $Matches[1]
            if ($name -ne 'kratos-command-safety') {
                [void]$pkgs.Add($name)
            }
        }
    }
    return @($pkgs)
}

function Test-HasNextest {
    return [bool](Get-Command cargo-nextest -ErrorAction SilentlyContinue)
}

$repoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $repoRoot
try {
    $targetDir = Get-CargoTargetDir
    Invoke-Check "cargo fmt" { cargo fmt --all --check }
    Invoke-Check "lizard complexity (-C 10)" { python -m lizard -l rust -C 10 -w -x "crates/kratos-command-safety/*" crates tools }
    Invoke-Check "clippy.toml sync" { python tools/clippy-config-check.py }
    foreach ($tool in "loose-state-check", "no-comments-check", "no-telemetry-check", "unused-icons-check") {
        Invoke-Check $tool { Invoke-CheckTool -RepoRoot $repoRoot -TargetDir $targetDir -Package $tool }
    }
    Invoke-Check "clippy all-targets" { cargo clippy --workspace --all-targets --locked -- -D warnings }
    Invoke-Check "clippy lib/bins strict" { cargo clippy --workspace --lib --bins --locked -- -D warnings -D clippy::unwrap_used -D clippy::panic_in_result_fn }

    $useNextest = Test-HasNextest
    if ($Test) {
        if ($useNextest) {
            Invoke-Check "cargo nextest workspace" { cargo nextest run --workspace --locked --no-fail-fast }
            Invoke-Check "cargo test doctests" { cargo test --workspace --doc --locked }
        } else {
            Invoke-Check "cargo test workspace" { cargo test --workspace --locked }
        }
    } elseif ($Changed) {
        $packages = Get-ChangedPackages -BaseRef $Base
        if ($packages.Count -eq 0) {
            Write-Host "==> No changed Rust crates to test."
        } elseif ($packages -contains '--workspace') {
            if ($useNextest) {
                Invoke-Check "cargo nextest workspace (Cargo.toml/lock changed)" { cargo nextest run --workspace --locked --no-fail-fast }
            } else {
                Invoke-Check "cargo test workspace (Cargo.toml/lock changed)" { cargo test --workspace --locked }
            }
        } else {
            $pkgArgs = @()
            foreach ($p in $packages) { $pkgArgs += @('-p', $p) }
            $label = "tests for changed crates: $($packages -join ', ')"
            if ($useNextest) {
                Invoke-Check "cargo nextest ($label)" { cargo nextest run @pkgArgs --locked --no-fail-fast }
            } else {
                Invoke-Check "cargo test ($label)" { cargo test @pkgArgs --locked }
            }
        }
    }
    Write-Host "All checks passed."
} finally {
    Pop-Location
}
