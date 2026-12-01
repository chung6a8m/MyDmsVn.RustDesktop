#requires -Version 7.3
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$ZipPath,
    [string]$ExpectedCommit,
    [string]$ExpectedVersion
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$zip = Get-Item -LiteralPath $ZipPath
$sidecar = Get-Item -LiteralPath "$($zip.FullName).sha256"
if ($zip.PSIsContainer -or $sidecar.PSIsContainer -or $sidecar.Length -gt 1024) {
    throw 'Expected a ZIP file and its SHA-256 sidecar.'
}

$sidecarText = (Get-Content -LiteralPath $sidecar.FullName -Raw).TrimEnd("`r", "`n")
$outer = [regex]::Match($sidecarText, '\A([0-9a-f]{64})  ([A-Za-z0-9_.+-]+)\z')
if (!$outer.Success -or $outer.Groups[2].Value -cne $zip.Name) {
    throw 'The SHA-256 sidecar does not identify this ZIP.'
}

function Read-Member([IO.Compression.ZipArchiveEntry]$Entry, [long]$MaxBytes) {
    if ($Entry.Length -gt $MaxBytes) { throw "Metadata member $($Entry.Name) exceeds its allowed size." }
    $reader = [IO.StreamReader]::new($Entry.Open(), [Text.UTF8Encoding]::new($false, $true), $false)
    try { $reader.ReadToEnd() } finally { $reader.Dispose() }
}

$file = [IO.File]::Open($zip.FullName, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
try {
    $outerDigest = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($file)).ToLowerInvariant()
    if ($outerDigest -cne $outer.Groups[1].Value) { throw 'ZIP SHA-256 does not match.' }
    $file.Position = 0
    $archive = [IO.Compression.ZipArchive]::new($file, [IO.Compression.ZipArchiveMode]::Read, $true)
    try {
        $files = @('mydmsvn-desktop.exe', 'NotoSans-OFL.txt', 'COMMIT.txt', 'BUILD-EVIDENCE.json')
        $expectedMembers = $files + 'SHA256SUMS.txt'
        $members = [Collections.Generic.Dictionary[string, IO.Compression.ZipArchiveEntry]]::new([StringComparer]::Ordinal)
        foreach ($entry in $archive.Entries) {
            if ($entry.FullName -cnotin $expectedMembers -or !$members.TryAdd($entry.FullName, $entry)) {
                throw 'The ZIP has an unexpected or duplicate member.'
            }
        }
        if ($members.Count -ne $expectedMembers.Count) { throw 'The ZIP is missing required members.' }

        $checksumText = (Read-Member $members['SHA256SUMS.txt'] 4096).TrimEnd("`r", "`n")
        $hashes = [Collections.Generic.Dictionary[string, string]]::new([StringComparer]::Ordinal)
        foreach ($line in ($checksumText -split '\r?\n')) {
            $match = [regex]::Match($line, '\A([0-9a-f]{64})  ([A-Za-z0-9_.-]+)\z')
            if (!$match.Success -or $match.Groups[2].Value -cnotin $files -or !$hashes.TryAdd($match.Groups[2].Value, $match.Groups[1].Value)) {
                throw 'The per-file checksum manifest is invalid.'
            }
        }
        if ($hashes.Count -ne $files.Count) { throw 'The per-file checksum manifest is incomplete.' }
        foreach ($name in $files) {
            $stream = $members[$name].Open()
            try {
                $digest = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($stream)).ToLowerInvariant()
                if ($digest -cne $hashes[$name]) { throw "SHA-256 does not match for $name." }
            } finally { $stream.Dispose() }
        }

        $commit = (Read-Member $members['COMMIT.txt'] 128).TrimEnd("`r", "`n")
        $evidence = Read-Member $members['BUILD-EVIDENCE.json'] 65536 | ConvertFrom-Json
        $version = $evidence.version
        $versionPattern = '\A(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(?:-[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*)?(?:\+[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*)?\z'
        if ($commit -cnotmatch '\A[0-9a-f]{40}\z' -or $version -cnotmatch $versionPattern -or
            $evidence.schemaVersion -ne 1 -or $evidence.package -cne 'mydmsvn-desktop' -or
            $evidence.commit -cne $commit -or $evidence.target -cne 'x86_64-pc-windows-msvc' -or
            $zip.Name -cne "mydmsvn-desktop-v$version-windows-x64-$commit.zip" -or
            ($ExpectedCommit -and $ExpectedCommit -cne $commit) -or ($ExpectedVersion -and $ExpectedVersion -cne $version)) {
            throw 'Package version, commit, target or archive name does not match.'
        }
        $checks = @('format', 'clippy', 'workspaceTests', 'releaseBuild')
        if (@($evidence.checks).Count -ne $checks.Count) { throw 'Required build evidence is missing.' }
        foreach ($name in $checks) {
            $entries = @($evidence.checks | Where-Object { $_.name -ceq $name -and $_.status -ceq 'PASS' })
            if ($entries.Count -ne 1) { throw "Expected passing build evidence for $name." }
        }
        if ($evidence.testSummary.passed -le 0 -or $evidence.testSummary.failed -ne 0 -or $evidence.testSummary.ignored -lt 0) {
            throw 'The package does not report a passing test run.'
        }
        [pscustomobject]@{
            Version = $version
            Commit = $commit
            Target = $evidence.target
            ZipSHA256 = $outerDigest
            Passed = $evidence.testSummary.passed
            Ignored = $evidence.testSummary.ignored
        }
    } finally { $archive.Dispose() }
} finally { $file.Dispose() }
