#Requires -Version 7.4
$ErrorActionPreference = 'Stop'
if ($args.Count -eq 0) { throw 'Pass the Cargo subcommand and arguments.' }
. (Join-Path $PSScriptRoot 'LiveFixture.ps1')

$privateConfig = Join-Path (Get-LiveStateDirectory) 'private/fixture.json'
$launch = Read-LiveFixtureLaunchConfiguration $privateConfig
$settings = $launch.Environment
& (Join-Path $PSScriptRoot 'fixture.ps1') Check -ExpectedOrigin $settings.RD_LIVE_ORIGIN -ExpectedContainerId $launch.ContainerId
$start = [Diagnostics.ProcessStartInfo]::new()
$start.FileName = (Get-Command cargo -CommandType Application | Select-Object -First 1).Source
$start.WorkingDirectory = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '../..'))
$start.UseShellExecute = $false
foreach ($cargoArgument in $args) { $start.ArgumentList.Add([string] $cargoArgument) }
foreach ($name in $settings.Keys) { $start.Environment[$name] = $settings[$name] }
$start.Environment['RUST_TEST_THREADS'] = '1'

$child = [Diagnostics.Process]::Start($start)
try { $child.WaitForExit(); exit $child.ExitCode }
finally { $child.Dispose() }
