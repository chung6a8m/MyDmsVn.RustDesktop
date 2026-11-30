#requires -Version 7.3
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$OutputDirectory,
    [string]$ExpectedVersion,
    [string]$ExpectedCommit = $env:GITHUB_SHA
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false

if (!$IsWindows) { throw 'This package must be built on Windows.' }

$target = 'x86_64-pc-windows-msvc'
$root = Split-Path -Parent $PSScriptRoot
$destination = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)
$summary = [ordered]@{ suites = 0; passed = 0; failed = 0; ignored = 0 }
$checks = [Collections.Generic.List[object]]::new()

function Get-CheckedCommit {
    $revision = [string](& git rev-parse HEAD)
    if ($LASTEXITCODE -ne 0 -or $revision -cnotmatch '\A[0-9a-f]{40}\z') {
        throw 'Cannot determine the exact source commit.'
    }
    $changes = @(& git status --porcelain --untracked-files=normal)
    if ($LASTEXITCODE -ne 0 -or $changes.Count -ne 0) {
        throw 'Build from a clean checkout so the package can identify its exact source.'
    }
    $revision
}

function Invoke-BuildCheck([string]$Name, [string[]]$Arguments, [switch]$SummarizeTests) {
    Write-Host "cargo $($Arguments -join ' ')"
    $timer = [Diagnostics.Stopwatch]::StartNew()
    & cargo @Arguments 2>&1 | ForEach-Object {
        $line = $_.ToString()
        Write-Host $line
        if ($SummarizeTests) {
            $match = [regex]::Match($line, '^test result: ok\. ([0-9]+) passed; ([0-9]+) failed; ([0-9]+) ignored;')
            if ($match.Success) {
                $summary.suites += 1
                $summary.passed += [int]$match.Groups[1].Value
                $summary.failed += [int]$match.Groups[2].Value
                $summary.ignored += [int]$match.Groups[3].Value
            }
        }
    }
    if ($LASTEXITCODE -ne 0) { throw "Build check $Name failed." }
    if ($SummarizeTests -and ($summary.passed -eq 0 -or $summary.failed -ne 0)) {
        throw 'A passing, non-empty workspace test run is required.'
    }
    $timer.Stop()
    $checks.Add([ordered]@{
        name = $Name
        command = "cargo $($Arguments -join ' ')"
        status = 'PASS'
        seconds = [Math]::Round($timer.Elapsed.TotalSeconds, 2)
    })
}

Push-Location -LiteralPath $root
try {
    $commit = Get-CheckedCommit
    if ($ExpectedCommit -and $ExpectedCommit -cne $commit) { throw 'Checked-out commit does not match the expected commit.' }

    $metadataJson = & cargo metadata --locked --no-deps --format-version 1
    if ($LASTEXITCODE -ne 0) { throw 'Cargo metadata failed.' }
    $metadata = $metadataJson | ConvertFrom-Json
    $package = @($metadata.packages | Where-Object { $_.name -ceq 'mydmsvn-desktop' })
    if ($package.Count -ne 1) { throw 'Expected one mydmsvn-desktop Cargo package.' }
    $version = $package[0].version
    if ($ExpectedVersion -and $ExpectedVersion -cne $version) { throw 'Requested version does not match Cargo metadata.' }
    $toolchain = [string](& rustc --version)
    if ($LASTEXITCODE -ne 0) { throw 'Cannot determine the Rust compiler version.' }

    Invoke-BuildCheck 'format' @('fmt', '--all', '--', '--check')
    Invoke-BuildCheck 'clippy' @('clippy', '--workspace', '--all-targets', '--locked', '--', '-D', 'warnings')
    Invoke-BuildCheck 'workspaceTests' @('test', '--workspace', '--locked', '--', '--color', 'never') -SummarizeTests
    Invoke-BuildCheck 'releaseBuild' @('build', '--locked', '--release', '-p', 'mydmsvn-desktop', '--target', $target)
    if ((Get-CheckedCommit) -cne $commit) { throw 'Checked-out commit changed during the build.' }

    $githubRun = $null
    if ($env:GITHUB_ACTIONS -ceq 'true' -and $env:GITHUB_RUN_ID -match '^[0-9]+$') {
        $githubRun = [ordered]@{
            repository = $env:GITHUB_REPOSITORY
            runId = $env:GITHUB_RUN_ID
            attempt = $env:GITHUB_RUN_ATTEMPT
            url = "$env:GITHUB_SERVER_URL/$env:GITHUB_REPOSITORY/actions/runs/$env:GITHUB_RUN_ID"
        }
    }
    $evidence = [ordered]@{
        schemaVersion = 1
        package = 'mydmsvn-desktop'
        version = $version
        commit = $commit
        target = $target
        builtUtc = [DateTime]::UtcNow.ToString('o')
        runnerOs = [Runtime.InteropServices.RuntimeInformation]::OSDescription
        rustc = $toolchain
        checks = $checks.ToArray()
        testSummary = $summary
        githubRun = $githubRun
        manualWindowsAndLiveHostCoverage = 'NOT_RUN_BY_PACKAGING'
    }

    $stem = "mydmsvn-desktop-v$version-windows-x64-$commit"
    $zipName = "$stem.zip"
    $exe = 'mydmsvn-desktop.exe'
    $license = 'NotoSans-OFL.txt'
    $inner = @($exe, $license, 'COMMIT.txt', 'BUILD-EVIDENCE.json')
    $sandbox = [IO.Directory]::CreateTempSubdirectory('mydmsvn-release-').FullName
    $assembly = [IO.Directory]::CreateDirectory((Join-Path $sandbox 'package')).FullName
    $zip = Join-Path $sandbox $zipName
    try {
        Copy-Item -LiteralPath (Join-Path $metadata.target_directory "$target/release/$exe") -Destination $assembly
        Copy-Item -LiteralPath (Join-Path $root "crates/desktop/assets/$license") -Destination $assembly
        Set-Content -LiteralPath (Join-Path $assembly 'COMMIT.txt') -Value $commit -Encoding ascii
        $evidence | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $assembly 'BUILD-EVIDENCE.json') -Encoding utf8
        $checksums = $inner | ForEach-Object {
            $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $assembly $_)).Hash.ToLowerInvariant()
            "$hash  $_"
        }
        Set-Content -LiteralPath (Join-Path $assembly 'SHA256SUMS.txt') -Value $checksums -Encoding ascii
        $archiveMembers = ($inner + 'SHA256SUMS.txt') | ForEach-Object { Join-Path $assembly $_ }
        Compress-Archive -LiteralPath $archiveMembers -DestinationPath $zip
        $zipHash = (Get-FileHash -Algorithm SHA256 -LiteralPath $zip).Hash.ToLowerInvariant()
        Set-Content -LiteralPath "$zip.sha256" -Value "$zipHash  $zipName" -Encoding ascii
        & (Join-Path $PSScriptRoot 'Verify-WindowsRelease.ps1') -ZipPath $zip -ExpectedCommit $commit -ExpectedVersion $version

        [void][IO.Directory]::CreateDirectory($destination)
        if ((Test-Path -LiteralPath (Join-Path $destination $zipName)) -or
            (Test-Path -LiteralPath (Join-Path $destination "$zipName.sha256"))) {
            throw 'A package already exists at the destination. Use a new output path.'
        }
        Move-Item -LiteralPath @($zip, "$zip.sha256") -Destination $destination
        if ($env:GITHUB_OUTPUT) {
            "artifact_name=$stem" | Add-Content -LiteralPath $env:GITHUB_OUTPUT -Encoding utf8
        }
    } finally {
        foreach ($filename in @($zip, "$zip.sha256") + (($inner + 'SHA256SUMS.txt') | ForEach-Object { Join-Path $assembly $_ })) {
            if (Test-Path -LiteralPath $filename) { Remove-Item -LiteralPath $filename }
        }
        Remove-Item -LiteralPath $assembly
        Remove-Item -LiteralPath $sandbox
    }
} finally { Pop-Location }
