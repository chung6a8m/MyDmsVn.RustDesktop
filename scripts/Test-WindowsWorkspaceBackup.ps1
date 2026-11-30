#requires -Version 7.3
[CmdletBinding()]
param()

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$sandbox = [IO.Directory]::CreateTempSubdirectory('mydmsvn-backup-test-').FullName
$source = Join-Path $sandbox 'source'
$backup = Join-Path $sandbox 'backup'
$alias = Join-Path $sandbox 'alias'
$copy = Join-Path $backup 'data'
$script = Join-Path $PSScriptRoot 'Backup-WindowsWorkspace.ps1'
$relative = @('workspace.sqlite3', 'workspace.sqlite3-wal', 'workspace.sqlite3-shm',
    'pending.sqlite3', 'pending.sqlite3-journal', 'layout/scope.json')

try {
    [void][IO.Directory]::CreateDirectory((Join-Path $source 'layout'))
    foreach ($name in $relative) {
        Set-Content -LiteralPath (Join-Path $source $name) -Value "fixture $name"
    }
    & $script -DataDirectory $source -Destination $backup
    & $script -VerifyDirectory $backup
    $manifest = Get-Content -LiteralPath (Join-Path $backup 'BACKUP-MANIFEST.json') -Raw | ConvertFrom-Json
    if ($manifest.files.Count -ne $relative.Count -or @($relative | Where-Object { $_ -cnotin $manifest.files.path }).Count -ne 0) {
        throw 'The backup missed a fixture file.'
    }

    Add-Content -LiteralPath (Join-Path $copy 'pending.sqlite3-journal') -Value 'changed sidecar'
    $rejected = $false
    try {
        & $script -VerifyDirectory $backup
    } catch {
        $rejected = $_.Exception.Message -like '*SHA-256 does not match*'
    }
    if (!$rejected) { throw 'The verifier accepted a changed sidecar.' }

    New-Item -ItemType Junction -Path $alias -Target $sandbox | Out-Null
    $rejected = $false
    try {
        & $script -DataDirectory $source -Destination (Join-Path $alias 'backup')
    } catch {
        $rejected = $_.Exception.Message -like '*junction or link*'
    }
    if (!$rejected) { throw 'A junction in the backup destination path was accepted.' }
    Write-Host 'Windows workspace backup tests passed.'
} finally {
    if (Test-Path -LiteralPath $alias) { [IO.Directory]::Delete($alias) }
    foreach ($directory in @($source, $copy)) {
        foreach ($name in $relative) {
            $filename = Join-Path $directory $name
            if (Test-Path -LiteralPath $filename) { Remove-Item -LiteralPath $filename }
        }
        foreach ($path in @((Join-Path $directory 'layout'), $directory)) {
            if (Test-Path -LiteralPath $path) { Remove-Item -LiteralPath $path }
        }
    }
    $evidence = Join-Path $backup 'BACKUP-MANIFEST.json'
    if (Test-Path -LiteralPath $evidence) { Remove-Item -LiteralPath $evidence }
    if (Test-Path -LiteralPath $backup) { Remove-Item -LiteralPath $backup }
    Remove-Item -LiteralPath $sandbox
}
