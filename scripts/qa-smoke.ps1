param(
    [switch]$Release,
    [string]$OutDir
)

$ErrorActionPreference = 'Stop'

$repoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $repoRoot
try {
    $meta = cargo metadata --no-deps --format-version 1 | ConvertFrom-Json
    $targetDir = $meta.target_directory
    $profile = if ($Release) { "release" } else { "debug" }
    $appExe = Join-Path $targetDir "$profile\kratos-app.exe"

    if ($Release) {
        cargo build --release -p kratos-app --locked
    } else {
        cargo build -p kratos-app --locked
    }
    if ($LASTEXITCODE -ne 0) {
        throw "kratos-app build failed"
    }

    if (-not $OutDir) {
        $OutDir = Join-Path ([System.IO.Path]::GetTempPath()) "mori-qa-smoke-screens"
    }
    python (Join-Path $PSScriptRoot "qa-smoke.py") --app-exe $appExe --out-dir $OutDir
    if ($LASTEXITCODE -ne 0) {
        throw "Visual QA smoke failed"
    }
    Write-Host "QA screenshots saved to $OutDir"
} finally {
    Pop-Location
}
