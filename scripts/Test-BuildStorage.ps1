#requires -Version 7.3
[CmdletBinding()]
param()

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$sandbox = [IO.Directory]::CreateTempSubdirectory('mydmsvn-build-storage-test-').FullName
$workspace = Join-Path $sandbox 'workspace'
$measure = Join-Path $PSScriptRoot 'Measure-BuildStorage.ps1'
$clean = Join-Path $PSScriptRoot 'Clean-BuildStorage.ps1'
$hash = '0123456789abcdef'
$envKeys = @('CARGO_TARGET_DIR', 'CARGO_BUILD_TARGET_DIR', 'CARGO_BUILD_BUILD_DIR', 'CARGO_BUILD_TARGET')
$original = @{}
foreach ($key in $envKeys) {
    $original[$key] = [Environment]::GetEnvironmentVariable($key, 'Process')
    if (Test-Path -LiteralPath "Env:$key") { Remove-Item -LiteralPath "Env:$key" }
}

function Write-Fixture([string]$Relative, [string]$Contents = 'fixture') {
    $path = Join-Path $sandbox $Relative
    [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($path))
    [IO.File]::WriteAllText($path, $Contents)
}

function Assert-That([bool]$Condition, [string]$Description) {
    if (!$Condition) { throw $Description }
}

function Assert-Refused([scriptblock]$Action, [string]$Reason) {
    try { & $Action | Out-Null }
    catch { if ($_.Exception.Message -like $Reason) { return }; throw }
    throw "Expected the operation to fail with $Reason."
}

$compiler = @(
    "workspace/target/debug/build/storage_fixture/$hash/out/libstorage_fixture-$hash.rlib",
    "workspace/target/debug/build/storage_fixture/$hash/fingerprint/lib-storage_fixture.json",
    "workspace/target/debug/build/storage_fixture/$hash/out/retired_test-$hash.exe",
    "workspace/target/debug/build/storage_fixture/$hash/out/retired_test-$hash.pdb",
    "workspace/target/debug/build/storage_fixture/$hash/run/root-output",
    "workspace/target/debug/deps/old_test-$hash.exe",
    'workspace/target/debug/incremental/storage_fixture-ab1/s-a1-b2/metadata.rmeta'
)
$protected = @(
    "workspace/target/debug/build/storage_fixture/$hash/out/workspace.sqlite3-wal",
    "workspace/target/debug/build/storage_fixture/$hash/out/pending.sqlite3-shm",
    "workspace/target/debug/build/storage_fixture/$hash/out/unknown.exe",
    'workspace/target/debug/incremental/storage_fixture-ab1/s-a1-b2/draft.json',
    'workspace/target/debug/.cargo-lock',
    'workspace/target/rd-live/fixture.ps1',
    'workspace/target/rd-live/private/pending.sqlite3',
    'workspace/target/roadmap/evidence.log',
    'workspace/target/artifacts/backup.zip',
    "outside/deps/outside-$hash.exe"
)
$junction = Join-Path $workspace 'target/debug/examples'

try {
    Write-Fixture 'workspace/Cargo.toml' @'
[package]
name = "storage_fixture"
version = "0.1.0"
edition = "2024"
'@
    Write-Fixture 'workspace/src/lib.rs' ''
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot '../rust-toolchain.toml') -Destination $workspace
    & git init --quiet $workspace
    Assert-That ($LASTEXITCODE -eq 0) 'Could not initialize the fixture Git directory.'
    foreach ($path in $compiler + $protected) { Write-Fixture $path }
    New-Item -ItemType Junction -Path $junction -Target (Join-Path $sandbox 'outside') | Out-Null

    $before = & $measure -WorkspaceDirectory $workspace -Profile test -WarningAction SilentlyContinue
    Assert-That ($before.TargetDirectory -eq (Join-Path $workspace 'target')) 'Incorrect effective target directory.'
    Assert-That ($before.BuildDirectory -eq $before.TargetDirectory) 'Incorrect effective build directory.'
    Assert-That ($before.Roots.Count -eq 1 -and $before.Roots[0].References.Count -eq 2) 'The same roots were counted twice.'
    Assert-That (!$before.Complete -and $before.Problems -match 'Skipped junction') 'The partial crawl was not reported.'
    Assert-That ($before.Roots[0].AvailableFreeBytes -gt 0) 'Volume free space is missing.'
    Assert-That ($before.LogicalBytes -eq (($compiler.Count + $protected.Count - 1) * 7)) 'Unexpected logical bytes or junction traversal.'

    $preview = & $clean -WorkspaceDirectory $workspace -Profile test -WarningAction SilentlyContinue
    Assert-That ($preview.Candidates.Count -eq $compiler.Count -and $preview.PlannedLogicalBytes -eq ($compiler.Count * 7) -and $preview.DeletedLogicalBytes -eq 0) 'Default preview selected unexpected files.'
    $whatIf = & $clean -WorkspaceDirectory $workspace -Profile test -Apply -WhatIf -WarningAction SilentlyContinue
    Assert-That ($whatIf.Candidates.Count -eq $compiler.Count -and $whatIf.PlannedLogicalBytes -eq $preview.PlannedLogicalBytes -and $whatIf.DeletedLogicalBytes -eq 0) 'WhatIf did not retain the full plan.'
    foreach ($path in $compiler + $protected) { Assert-That (Test-Path -LiteralPath (Join-Path $sandbox $path)) "Preview changed $path." }

    $env:CARGO_BUILD_TARGET = 'x86_64-pc-windows-msvc'
    $targeted = & $clean -WorkspaceDirectory $workspace -Profile test
    Assert-That ($targeted.ProfilePaths[0] -eq (Join-Path $workspace 'target/x86_64-pc-windows-msvc/debug')) 'Configured target did not scope cleanup.'
    Assert-That ($targeted.Candidates.Count -eq 0) 'Cleanup selected host files from an explicit target scope.'
    $env:CARGO_BUILD_TARGET = $null

    Write-Fixture 'workspace/.cargo/config.toml' ('[build]' + "`n" + 'target-dir = "target/from-config"')
    $env:CARGO_BUILD_BUILD_DIR = 'target/intermediate'
    $split = & $measure -WorkspaceDirectory $workspace
    Assert-That ($split.TargetDirectory -eq (Join-Path $workspace 'target/from-config')) 'The target directory config was ignored.'
    Assert-That ($split.BuildDirectory -eq (Join-Path $workspace 'target/intermediate')) 'The build directory environment setting was ignored.'
    $env:CARGO_TARGET_DIR = (Join-Path $workspace 'target')
    $nested = & $measure -WorkspaceDirectory $workspace -WarningAction SilentlyContinue
    Assert-That ($nested.TargetDirectory -eq (Join-Path $workspace 'target')) 'The target directory environment setting did not override config.'
    Assert-That ($nested.LogicalBytes -eq $before.LogicalBytes) 'Nested output directories double-counted files.'
    $env:CARGO_BUILD_BUILD_DIR = $null

    $env:CARGO_TARGET_DIR = $workspace
    Assert-Refused { & $clean -WorkspaceDirectory $workspace } '*too broad*'
    $env:CARGO_TARGET_DIR = (Join-Path $sandbox 'outside')
    Write-Fixture 'outside/debug/.cargo-lock'
    Write-Fixture "outside/debug/deps/external-$hash.exe"
    Assert-Refused { & $clean -WorkspaceDirectory $workspace -Apply } '*possibly shared*'
    $env:CARGO_TARGET_DIR = (Join-Path $workspace 'target')

    $lockPath = Join-Path $workspace 'target/debug/.cargo-lock'
    $testLock = [IO.File]::Open($lockPath, 'Open', 'ReadWrite', 'None')
    try {
        Assert-Refused { & $clean -WorkspaceDirectory $workspace -Profile test -Apply -WarningAction SilentlyContinue } '*process cannot access the file*'
    } finally { $testLock.Dispose() }
    $applied = & $clean -WorkspaceDirectory $workspace -Profile test -Apply -WarningAction SilentlyContinue
    Assert-That ($applied.DeletedLogicalBytes -eq ($compiler.Count * 7)) 'The cleanup byte count is incorrect.'
    foreach ($path in $compiler) { Assert-That (!(Test-Path -LiteralPath (Join-Path $sandbox $path))) "Compiler output remains: $path." }
    foreach ($path in $protected) { Assert-That ([IO.File]::ReadAllText((Join-Path $sandbox $path)) -ceq 'fixture') "Cleanup changed $path." }
    Assert-That (Test-Path -LiteralPath $junction) 'The junction was removed.'
    Assert-That (Test-Path -LiteralPath (Join-Path $sandbox "outside/debug/deps/external-$hash.exe")) 'The shared path was changed.'
    Write-Host 'Build storage measurement, preview and cleanup tests passed.'
} finally {
    foreach ($key in $envKeys) { Set-Item -LiteralPath "Env:$key" -Value $original[$key] }
    if (Test-Path -LiteralPath $junction) { [IO.Directory]::Delete($junction) }
    $absolute = (Resolve-Path -LiteralPath $sandbox).ProviderPath
    $temp = [IO.Path]::TrimEndingDirectorySeparator([IO.Path]::GetTempPath())
    if ([IO.Path]::GetDirectoryName($absolute) -eq $temp -and (Split-Path $absolute -Leaf) -like 'mydmsvn-build-storage-test-*') {
        Remove-Item -LiteralPath $absolute -Recurse -Force
    }
}
