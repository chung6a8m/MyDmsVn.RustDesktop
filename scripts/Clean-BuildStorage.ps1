#requires -Version 7.3
[CmdletBinding(SupportsShouldProcess, ConfirmImpact = 'Medium')]
param(
    [string]$WorkspaceDirectory = (Get-Location).Path,
    [ValidatePattern('^[a-zA-Z0-9][a-zA-Z0-9_-]*$')][string]$Profile = 'dev',
    [ValidatePattern('^[a-zA-Z0-9][a-zA-Z0-9_.-]*$')][string]$Target,
    [string[]]$CargoConfig = @(),
    [switch]$Apply
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'BuildStorage.Common.ps1')

$start = ConvertTo-StoragePath $WorkspaceDirectory (Get-Location).Path
$storage = Get-CargoStorage $start $CargoConfig
$rootPaths = @($storage.TargetRoot, $storage.BuildRoot | Select-Object -Unique)
$exportNames = @(Get-StorageExportNames $storage)
$profileDirectory = Get-StorageProfileName $Profile
$profilePaths = @()
$problems = Get-StorageProblems
if (!$Target -and $env:CARGO_BUILD_TARGET) {
    if ($env:CARGO_BUILD_TARGET -notmatch '^[a-zA-Z0-9][a-zA-Z0-9_.-]*$') {
        throw 'Pass -Target for one target at a time when CARGO_BUILD_TARGET is a list or a custom target path.'
    }
    $Target = $env:CARGO_BUILD_TARGET
}

$relativeProfile = if ($Target) { Join-Path $Target $profileDirectory } else { $profileDirectory }
foreach ($root in $rootPaths) {
    Assert-StorageRoot $root $storage.Workspace
    $scope = ConvertTo-StoragePath $relativeProfile $root
    if ($scope -eq $root -or !(Test-StoragePathWithin $scope $root)) { throw "Invalid profile scope: $scope" }
    Assert-StoragePathWithoutLinks $scope
    $profilePaths += $scope
}

$seen = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
$candidates = @(foreach ($scope in $profilePaths) {
    foreach ($file in Get-StorageFiles $scope $problems) {
        $relative = [IO.Path]::GetRelativePath($scope, $file.Path).Replace('\', '/')
        $kind = Get-StorageArtifactKind $relative $exportNames
        if (!$kind) { continue }
        if ($seen.Add($file.Path)) { $file }
    }
})

$planned = [long](($candidates | ForEach-Object { $_.Bytes } | Measure-Object -Sum).Sum)
foreach ($issue in $problems) { Write-Warning $issue }
Write-Host "Compiler files selected: $($candidates.Count), $planned logical bytes."
foreach ($scope in $profilePaths) { Write-Host "Profile path: $scope" }
$deleted = [long]0
if (($Apply -or $WhatIfPreference) -and $candidates.Count -gt 0 -and
    $PSCmdlet.ShouldProcess(($profilePaths -join ', '), "Delete $($candidates.Count) compiler files ($planned logical bytes)")) {

    $conventionalRoot = Join-Path $storage.Workspace 'target'
    foreach ($root in $rootPaths) {
        if (!(Test-StoragePathWithin $root $conventionalRoot)) {
            throw "Execution requires workspace-local output under $conventionalRoot (possibly shared: $root)."
        }
    }
    foreach ($scope in $profilePaths) {
        Assert-StoragePathWithoutLinks $scope
        foreach ($name in 'rd-live', 'rd00b-backend', 'roadmap', 'artifacts', 'tmp') {
            $retained = Join-Path $conventionalRoot $name
            if (Test-StorageOverlap $scope $retained) { throw "Protected non-compiler output: $retained" }
        }
        $tracked = & git -C $storage.Workspace ls-files -- ([IO.Path]::GetRelativePath($storage.Workspace, $scope))
        if ($LASTEXITCODE -ne 0 -or $tracked) { throw "Cannot verify a compiler-only scope: $scope" }
    }
    if (@($problems | Where-Object { $_ -notlike 'Skipped junction or link:*' }).Count -gt 0) {
        throw 'A profile could not be read fully. No files were removed.'
    }

    foreach ($worktree in Get-StorageWorktree $storage.Workspace) {
        if ($worktree -eq $storage.Workspace) { continue }
        $other = Get-CargoStorage $worktree @()
        $otherProblems = Get-StorageProblems
        $otherIde = @(Get-StorageIdeRoot $other $otherProblems)
        if ($otherProblems.Count -gt 0) { throw "Cannot verify rust-analyzer scope for $worktree." }
        foreach ($otherRoot in @($other.TargetRoot, $other.BuildRoot) + $otherIde) {
            Assert-StoragePathWithoutLinks $otherRoot
            foreach ($scope in $profilePaths) {
                if (Test-StorageOverlap $scope $otherRoot) { throw "Profile may be shared with $worktree (output $otherRoot)." }
            }
        }
    }

    $active = @(Get-Process -ErrorAction Stop | Where-Object {
        if ($_.ProcessName -match '^(cargo(?:-clippy)?|rustc|rust-analyzer(?:-proc-macro-srv)?|clippy-driver|link|lld-link|mspdbsrv|mydmsvn-desktop)$') { return $true }
        $executable = $_.Path
        if (!$executable) { return $false }
        foreach ($scope in $profilePaths) {
            if (Test-StoragePathWithin $executable $scope) { return $true }
        }
        return $false
    })
    if ($active.Count -gt 0) { throw "Close active build, IDE and desktop processes before cleanup: $(($active.ProcessName | Sort-Object -Unique) -join ', ')." }

    $locks = [System.Collections.Generic.List[IO.FileStream]]::new()
    try {
        foreach ($scope in $profilePaths) {
            if (!(Get-StorageItem $scope)) { continue }
            $lockCount = $locks.Count
            foreach ($name in '.cargo-lock', '.cargo-artifact-lock', '.cargo-build-lock') {
                $path = Join-Path $scope $name
                if (!(Get-StorageItem $path)) { continue }
                Assert-StoragePathWithoutLinks $path
                $locks.Add([IO.File]::Open($path, 'Open', 'ReadWrite', 'None'))
            }
            if ($locks.Count -eq $lockCount) { throw "No Cargo profile lock marker found in $scope." }
        }
        foreach ($file in $candidates) {
            Assert-StoragePathWithoutLinks $file.Path
            $current = Get-StorageItem $file.Path
            if (!$current -or $current.PSIsContainer -or $current.Length -ne $file.Bytes -or
                !(@($profilePaths | Where-Object { Test-StoragePathWithin $file.Path $_ }).Count)) {
                throw "Cleanup stopped after deleting $deleted logical bytes because a selected file changed: $($file.Path)"
            }
            [IO.File]::Delete($file.Path)
            $deleted += $file.Bytes
        }
    } finally {
        foreach ($lock in $locks) { $lock.Dispose() }
    }
}

[pscustomobject]@{
    TargetDirectory = $storage.TargetRoot
    BuildDirectory = $storage.BuildRoot
    ProfilePaths = $profilePaths
    PlannedLogicalBytes = $planned
    DeletedLogicalBytes = $deleted
    Candidates = $candidates
    Problems = @($problems.ToArray())
}
