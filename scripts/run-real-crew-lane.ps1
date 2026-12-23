param(
    [ValidateSet('all-claude', 'mixed', 'both', 'restart', 'harder', 'task', 'all')]
    [string]$Lane = 'both',
    [string]$ClaudeModel = 'haiku',
    [string]$CodexModel = 'gpt-6-luna'
)

$ErrorActionPreference = 'Stop'
Write-Warning 'Running real crew CLI lanes spends real usage on your Claude/Codex accounts.'

$env:KRATOS_REAL_CLAUDE_MODEL = $ClaudeModel
$env:KRATOS_REAL_CODEX_MODEL = $CodexModel

$filter = switch ($Lane) {
    'all-claude' { 'real_crew_all_claude_adds_a_function_and_reaches_ready' }
    'mixed' { 'real_crew_mixed_claude_builder_and_codex_reviewer_reaches_ready' }
    'both' { 'reaches_ready' }
    'restart' { 'real_crew_restarted_during_the_build_and_the_review_finishes_after_resume' }
    'harder' { 'harder_crew' }
    'task' { 'real_crew_does_a_task_in_a_clone' }
    'all' { '' }
}

$cargoArgs = @('test', '-p', 'kratos-engine', '--test', 'real_crew', '--locked')
if ($filter -ne '') {
    $cargoArgs += $filter
}
$cargoArgs += @('--', '--ignored', '--nocapture')

& cargo @cargoArgs
if ($LASTEXITCODE -ne 0) {
    exit $LASTEXITCODE
}
