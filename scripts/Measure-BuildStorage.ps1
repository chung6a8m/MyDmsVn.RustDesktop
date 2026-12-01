#requires -Version 7.3
[CmdletBinding()]
param(
    [string]$WorkspaceDirectory = (Get-Location).Path,
    [ValidatePattern('^[a-zA-Z0-9][a-zA-Z0-9_-]*$')][string]$Profile = 'dev',
    [ValidatePattern('^[a-zA-Z0-9][a-zA-Z0-9_.-]*$')][string]$Target,
    [string[]]$CargoConfig = @(),
    [long]$WarningBytes = 0,
    [long]$MinimumFreeBytes = 0
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'BuildStorage.Common.ps1')

$start = ConvertTo-StoragePath $WorkspaceDirectory (Get-Location).Path
$storage = Get-CargoStorage $start $CargoConfig
$problems = Get-StorageProblems
$locations = [System.Collections.Generic.Dictionary[string, System.Collections.Generic.List[string]]]::new(
    [StringComparer]::OrdinalIgnoreCase)

function Add-Location([string]$Directory, [string]$Label) {
    if (!$locations.ContainsKey($Directory)) { $locations[$Directory] = [System.Collections.Generic.List[string]]::new() }
    if ($Label -notin $locations[$Directory]) { $locations[$Directory].Add($Label) }
}

Add-Location $storage.TargetRoot 'Effective Cargo target'
Add-Location $storage.BuildRoot 'Effective Cargo intermediate build'
try {
    foreach ($worktree in Get-StorageWorktree $storage.Workspace) {
        if ($worktree -eq $storage.Workspace) { continue }
        try {
            $other = Get-CargoStorage $worktree @()
            Add-Location $other.TargetRoot "Worktree Cargo target ($worktree)"
            Add-Location $other.BuildRoot "Worktree Cargo intermediate build ($worktree)"
            foreach ($ide in Get-StorageIdeRoot $other $problems) { Add-Location $ide "Worktree rust-analyzer ($worktree)" }
        } catch { $problems.Add("Could not resolve worktree output ($worktree).") }
    }
} catch { $problems.Add($_.Exception.Message) }
foreach ($ide in Get-StorageIdeRoot $storage $problems) { Add-Location $ide 'Configured rust-analyzer output' }

$profileDirectory = Get-StorageProfileName $Profile
$exportNames = @(Get-StorageExportNames $storage)
$seen = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
$roots = foreach ($path in $locations.Keys | Sort-Object Length -Descending) {
    $groups = @{}
    $problemsBefore = $problems.Count
    $free = $null
    try {
        Assert-StorageRoot $path $storage.Workspace
        try { $free = [IO.DriveInfo]::new([IO.Path]::GetPathRoot($path)).AvailableFreeSpace }
        catch { $problems.Add("Could not read free space for $path ($($_.Exception.Message)).") }
        foreach ($file in Get-StorageFiles $path $problems) {
            if (!$seen.Add($file.Path)) { continue }
            $relative = [IO.Path]::GetRelativePath($path, $file.Path).Replace('\', '/')
            $parts = $relative -split '/'
            $top = $parts[0]
            $artifactPath = $null
            if ($parts.Count -gt 1 -and $top -in @('debug', 'release', $profileDirectory, 'dev-diagnostic')) {
                $artifactPath = $relative.Substring($top.Length + 1)
            } elseif ($parts.Count -gt 2 -and $top -match '^[\w.]+(?:-[\w.]+){2,}$' -and
                $parts[1] -in @('debug', 'release', $profileDirectory, 'dev-diagnostic')) {
                $top = "$top/$($parts[1])"
                $artifactPath = $relative.Substring($top.Length + 1)
            }
            $kind = if ($artifactPath) { Get-StorageArtifactKind $artifactPath $exportNames }
            if (!$kind) {
                $kind = if ($artifactPath) { 'Other in build/profile layout; retained' } else { 'Unclassified; retained' }
            }
            $label = "$top | $kind"
            if (!$groups.ContainsKey($label)) { $groups[$label] = [long]0 }
            $groups[$label] += $file.Bytes
        }
    } catch { $problems.Add($_.Exception.Message) }
    $total = [long](($groups.Values | Measure-Object -Sum).Sum)
    if ($MinimumFreeBytes -gt 0 -and $null -ne $free -and $free -lt $MinimumFreeBytes) {
        Write-Warning "Available space below requested minimum for $path ($free bytes)."
    }
    [pscustomobject]@{
        Path = $path
        References = @($locations[$path].ToArray())
        AvailableFreeBytes = $free
        LogicalBytes = $total
        Complete = $problems.Count -eq $problemsBefore
        Groups = @(foreach ($group in $groups.Keys | Sort-Object) {
            [pscustomobject]@{ Group = $group; LogicalBytes = $groups[$group] }
        })
    }
}

$total = [long](($roots | Measure-Object -Property LogicalBytes -Sum).Sum)
if ($WarningBytes -gt 0 -and $total -gt $WarningBytes) { Write-Warning "Measured build storage above threshold ($total bytes)." }
foreach ($issue in $problems) { Write-Warning $issue }

Push-Location -LiteralPath $start
try {
    $cargoVersion = & cargo --version
    if ($LASTEXITCODE -ne 0) { throw 'Could not read Cargo version.' }
    $rustVersion = & rustc --version --verbose
    if ($LASTEXITCODE -ne 0) { throw 'Could not read rustc version.' }
    $commit = & git rev-parse HEAD 2>$null
    if ($LASTEXITCODE -ne 0) { $commit = 'Unavailable' }
} finally { Pop-Location }

$hostTarget = (($rustVersion | Select-String '^host: ').Line -replace '^host: ')
$targetLabel = if ($Target) { $Target }
    elseif ($env:CARGO_BUILD_TARGET) { $env:CARGO_BUILD_TARGET }
    else { "$hostTarget (host; pass -Target for a configured target)" }
$measureCommand = "Measure-BuildStorage.ps1 -Profile $Profile"
if ($Target) { $measureCommand += " -Target $Target" }
[pscustomobject]@{
    Commit = $commit
    Cargo = $cargoVersion
    Rust = $rustVersion[0]
    Target = $targetLabel
    Profile = $Profile
    Command = $measureCommand
    CargoMetadataCommand = 'cargo metadata --locked --no-deps --format-version 1'
    CargoConfigOverrideCount = $CargoConfig.Count
    TargetDirectory = $storage.TargetRoot
    BuildDirectory = $storage.BuildRoot
    SizeMetric = 'Logical bytes per file path. Shared paths counted once. Hard links can count more than once.'
    LogicalBytes = $total
    Complete = $problems.Count -eq 0
    Problems = @($problems.ToArray())
    Roots = @($roots)
}
