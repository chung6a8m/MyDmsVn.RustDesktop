#requires -Version 7.3
[CmdletBinding(DefaultParameterSetName = 'Create')]
param(
    [Parameter(Mandatory, ParameterSetName = 'Create')][string]$Destination,
    [Parameter(ParameterSetName = 'Create')][string]$DataDirectory = "$env:LOCALAPPDATA\MyDmsVn\data",
    [Parameter(Mandatory, ParameterSetName = 'Verify')][string]$VerifyDirectory
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if (!$IsWindows) { throw 'Use this backup script on Windows.' }

function Assert-ApplicationStopped {
    if (Get-Process -Name 'mydmsvn-desktop' -ErrorAction SilentlyContinue) {
        throw 'Close every MyDmsVn desktop window and wait for the process to exit before backing up.'
    }
}

function Assert-RegularDirectoryPath([string]$Directory) {
    while ($Directory) {
        $item = Get-Item -LiteralPath $Directory -Force -ErrorAction SilentlyContinue
        if ($item -and ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw 'Backup paths cannot pass through a junction or link.'
        }
        $parent = [IO.Directory]::GetParent($Directory)
        if (!$parent) { break }
        $Directory = $parent.FullName
    }
}

function Get-Inventory([string]$Directory) {
    $root = Get-Item -LiteralPath $Directory -Force
    if (!$root.PSIsContainer -or ($root.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw 'Expected a regular directory for the backup inventory.'
    }
    Get-ChildItem -LiteralPath $root.FullName -Recurse -Force | Sort-Object FullName | ForEach-Object {
        if ($_.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Backup data contains a junction or link.' }
        if (!$_.PSIsContainer) {
            [pscustomobject]@{
                path = [IO.Path]::GetRelativePath($root.FullName, $_.FullName).Replace('\', '/')
                bytes = $_.Length
                sha256 = (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
            }
        }
    }
}

function Assert-MatchingInventory([object[]]$Expected, [object[]]$Actual) {
    if ($Expected.Count -ne $Actual.Count -or ($Expected.Count -gt 0 -and
        @(Compare-Object -ReferenceObject $Expected -DifferenceObject $Actual -Property path, bytes, sha256 -CaseSensitive).Count -ne 0)) {
        throw 'Backup file inventory or SHA-256 does not match.'
    }
}

if ($PSCmdlet.ParameterSetName -eq 'Verify') {
    $backup = (Get-Item -LiteralPath $VerifyDirectory -Force).FullName
    Assert-RegularDirectoryPath $backup
    $manifest = Get-Content -LiteralPath (Join-Path $backup 'BACKUP-MANIFEST.json') -Raw | ConvertFrom-Json
    if ($manifest.schemaVersion -ne 1) { throw 'Unknown backup manifest version.' }
    $actual = @(Get-Inventory (Join-Path $backup 'data'))
    Assert-MatchingInventory @($manifest.files) $actual
    Write-Host "Verified $($actual.Count) backed-up files."
    return
}

Assert-ApplicationStopped
$sourceItem = Get-Item -LiteralPath $DataDirectory -Force
$source = $sourceItem.FullName.TrimEnd('\', '/')
$backup = [IO.Path]::GetFullPath($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Destination)).TrimEnd('\', '/')
Assert-RegularDirectoryPath $source
Assert-RegularDirectoryPath $backup
if (Test-Path -LiteralPath $backup) { throw 'Choose a new destination for this backup.' }
if ($backup.StartsWith("$source\", [StringComparison]::OrdinalIgnoreCase) -or
    $source.StartsWith("$backup\", [StringComparison]::OrdinalIgnoreCase)) {
    throw 'The backup destination and live data directory must be separate.'
}

$expected = @(Get-Inventory $source)
[void][IO.Directory]::CreateDirectory($backup)
$copied = Join-Path $backup 'data'
Copy-Item -LiteralPath $source -Destination $copied -Recurse -Force
Assert-ApplicationStopped
$actual = @(Get-Inventory $copied)
Assert-MatchingInventory $expected $actual
Assert-MatchingInventory $expected @(Get-Inventory $source)
Assert-ApplicationStopped

[ordered]@{
    schemaVersion = 1
    verifiedUtc = [DateTime]::UtcNow.ToString('o')
    files = $actual
} | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $backup 'BACKUP-MANIFEST.json') -Encoding utf8

Write-Host "Copied and verified $($actual.Count) files."
