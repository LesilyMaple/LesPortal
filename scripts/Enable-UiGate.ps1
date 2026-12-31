# Never require a status that the default branch cannot produce. A new rule
# is additive, preserving existing repository and organization rules.
[CmdletBinding()]
param([switch]$Enable)
$ErrorActionPreference='Stop'
$repo='repos/LesilyMaple/LesPortal'
function Read-UiApi([string]$path) {
    $data = gh api "$repo/$path"
    if ($LASTEXITCODE) { throw "Cannot read $path" }
    return ($data | ConvertFrom-Json)
}
$sha=(Read-UiApi 'branches/main').commit.sha
$root=Split-Path -Parent $PSScriptRoot
foreach ($file in '.github/workflows/ui-policy.yml','.github/workflows/ui-lint.yml','crates/ui-lint/driver/reviewer.pub','crates/ui-lint/ui.policy') {
    $local=& git -C $root hash-object -- $file
    if ($LASTEXITCODE -or (Read-UiApi "contents/${file}?ref=$sha").sha -ne $local) { throw 'Publish the reviewed workflows and policy on main before activation.' }
}
$run=(Read-UiApi "commits/$sha/check-runs").check_runs | Where-Object { $_.name -ceq 'ui-lint' -and $_.conclusion -eq 'success' -and $_.app.slug -eq 'github-actions' } | Select-Object -First 1
$status=Read-UiApi "commits/$sha/statuses?per_page=100" | Where-Object { $_.context -ceq 'lesportal/ui-policy' } |
    Select-Object -First 1 | Where-Object { $_.creator.login -eq 'github-actions[bot]' -and $_.state -eq 'success' }
if (!$run -or !$status) { throw 'Run both reviewed workflows successfully on main first (workflow_dispatch).' }
if ((Read-UiApi 'rulesets') | Where-Object name -eq 'LesPortal UI') { throw 'Review the existing LesPortal UI ruleset first.' }
$document=@{name='LesPortal UI';target='branch';enforcement='active';bypass_actors=@()
    conditions=@{ref_name=@{include=@('refs/heads/main');exclude=@()}}
    rules=@(@{type='required_status_checks';parameters=@{strict_required_status_checks_policy=$true
        required_status_checks=@(@{context='ui-lint';integration_id=$run.app.id},@{context='lesportal/ui-policy';integration_id=$run.app.id})}})}
$json=$document | ConvertTo-Json -Depth 12
if (!$Enable) { $json; return }
$json | gh api --method POST "$repo/rulesets" --input -
if ($LASTEXITCODE) { throw 'Could not activate UI rules' }
