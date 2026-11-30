#requires -Version 7.3
[CmdletBinding()]
param()

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$sandbox = [IO.Directory]::CreateTempSubdirectory('mydmsvn-package-test-').FullName
$commit = 'a' * 40
$stem = "mydmsvn-desktop-v0.1.0-windows-x64-$commit"
$zipPath = Join-Path $sandbox "$stem.zip"
$verifier = Join-Path $PSScriptRoot 'Verify-WindowsRelease.ps1'
$content = @{
    'mydmsvn-desktop.exe' = 'synthetic executable bytes'
    'NotoSans-OFL.txt' = 'synthetic license'
    'COMMIT.txt' = "$commit`n"
    'BUILD-EVIDENCE.json' = ([ordered]@{
        schemaVersion = 1
        package = 'mydmsvn-desktop'
        version = '0.1.0'
        commit = $commit
        target = 'x86_64-pc-windows-msvc'
        checks = @('format', 'clippy', 'workspaceTests', 'releaseBuild' | ForEach-Object {
            @{ name = $_; status = 'PASS' }
        })
        testSummary = @{ passed = 3; failed = 0; ignored = 1 }
    } | ConvertTo-Json -Depth 5)
}

function Get-TextDigest([string]$Text) {
    $hash = [Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes($Text))
    [Convert]::ToHexString($hash).ToLowerInvariant()
}

function Write-Archive([hashtable]$ArchiveContent) {
    $checksums = $content.Keys | Sort-Object | ForEach-Object {
        "$(Get-TextDigest $content[$_])  $_"
    }
    $stream = [IO.File]::Open($zipPath, [IO.FileMode]::Create)
    $archive = [IO.Compression.ZipArchive]::new($stream, [IO.Compression.ZipArchiveMode]::Create)
    try {
        $members = $ArchiveContent.Clone()
        $members['SHA256SUMS.txt'] = ($checksums -join "`n") + "`n"
        foreach ($name in $members.Keys) {
            $writer = [IO.StreamWriter]::new($archive.CreateEntry($name).Open(), [Text.UTF8Encoding]::new($false))
            try { $writer.Write($members[$name]) } finally { $writer.Dispose() }
        }
    } finally {
        $archive.Dispose()
    }
    $digest = (Get-FileHash -LiteralPath $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
    Set-Content -LiteralPath "$zipPath.sha256" -Value "$digest  $stem.zip" -Encoding ascii
}

function Assert-Rejected([scriptblock]$Action, [string]$Reason) {
    try { & $Action | Out-Null } catch { return }
    throw "Verifier accepted $Reason."
}

try {
    Write-Archive $content
    $valid = & $verifier -ZipPath $zipPath -ExpectedCommit $commit -ExpectedVersion '0.1.0'
    if ($valid.Version -ne '0.1.0' -or $valid.Commit -ne $commit) { throw 'Wrong verified identity.' }

    Assert-Rejected { & $verifier -ZipPath $zipPath -ExpectedCommit ('b' * 40) } 'a different expected commit'
    Assert-Rejected { & $verifier -ZipPath $zipPath -ExpectedVersion '0.1.1' } 'a different expected version'

    Set-Content -LiteralPath "$zipPath.sha256" -Value "$('0' * 64)  $stem.zip" -Encoding ascii
    Assert-Rejected { & $verifier -ZipPath $zipPath } 'a mismatched outer checksum'

    $tampered = $content.Clone()
    $tampered['mydmsvn-desktop.exe'] = 'replacement executable bytes'
    Write-Archive $tampered
    Assert-Rejected { & $verifier -ZipPath $zipPath } 'a mismatched inner checksum'

    $tampered = $content.Clone()
    $tampered['../untrusted.txt'] = 'this entry must never be extracted'
    Write-Archive $tampered
    Assert-Rejected { & $verifier -ZipPath $zipPath } 'an unexpected archive member'

    $content['BUILD-EVIDENCE.json'] = $content['BUILD-EVIDENCE.json'].Replace('"PASS"', '"FAIL"')
    Write-Archive $content
    Assert-Rejected { & $verifier -ZipPath $zipPath } 'failed check evidence with valid hashes'
    Write-Host 'Windows release verifier tests passed.'
} finally {
    foreach ($file in @($zipPath, "$zipPath.sha256")) {
        if (Test-Path -LiteralPath $file) { Remove-Item -LiteralPath $file }
    }
    Remove-Item -LiteralPath $sandbox
}
