param(
    [switch]$Test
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

$repoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $repoRoot
try {
    Invoke-Check "cargo fmt" { cargo fmt --all --check }
    Invoke-Check "lizard complexity (-C 10)" { python -m lizard -l rust -C 10 -w -x "crates/kratos-command-safety/*" crates tools }
    Invoke-Check "clippy.toml sync" { python tools/clippy-config-check.py }
    Invoke-Check "loose-state-check" { cargo run -q -p loose-state-check --locked }
    Invoke-Check "no-comments-check" { cargo run -q -p no-comments-check --locked }
    Invoke-Check "no-telemetry-check" { cargo run -q -p no-telemetry-check --locked }
    Invoke-Check "unused-icons-check" { cargo run -q -p unused-icons-check --locked }
    Invoke-Check "clippy all-targets" { cargo clippy --workspace --all-targets --locked -- -D warnings }
    Invoke-Check "clippy lib/bins strict" { cargo clippy --workspace --lib --bins --locked -- -D warnings -D clippy::unwrap_used -D clippy::panic_in_result_fn }
    if ($Test) {
        Invoke-Check "cargo test workspace" { cargo test --workspace --locked }
    }
    Write-Host "All checks passed."
} finally {
    Pop-Location
}
