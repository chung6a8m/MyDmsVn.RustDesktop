#Requires -Version 7.4
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'LiveFixture.ps1')

$directory = New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString('N')))
$configPath = Join-Path $directory.FullName 'fixture.json'
$statePath = Join-Path $directory.FullName 'state.json'
$fixture = @{
    origin = 'https://localhost:44403'
    operationMode = 'web5'
    desktopApiEnabled = $true
    web6Enabled = $false
    backendRevision = '489c74df3fdee0cad5b31b74dbf5c527e3b53fe5'
    containerId = 'a' * 64
    schema = 13
    ids = @{ warehouseId = 1; secondWarehouseId = 2; productId = 3; employeeId = 4; customerId = 5 }
    writer = @{ username = 'test-writer'; password = 'synthetic-writer-value' }
    denied = @{ username = 'test-denied'; password = 'synthetic-denied-value' }
}

function Write-Config {
    $fixture | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $configPath -Encoding utf8
}

function Assert-Rejected([string] $Scenario) {
    try { $null = Read-LiveFixtureLaunchConfiguration $configPath }
    catch {
        if ($_.Exception.Message -like '*synthetic-*') { throw 'Validation disclosed a fixture value.' }
        return
    }
    throw "Expected validation to reject $Scenario."
}

function Assert-StateRejected([string] $ExpectedMessage) {
    try { $null = Read-LiveFixtureState $statePath $fixture.origin $fixture.containerId }
    catch {
        if ($_.Exception.Message -like $ExpectedMessage) { return }
        throw
    }
    throw "Expected fixture state refusal matching $ExpectedMessage."
}

try {
    Assert-Rejected 'a missing fixture file'
    Write-Config
    Assert-StateRejected 'No live fixture state*'
    $state = @{
        origin = 'https://localhost:44403'
        backendRevision = $fixture.backendRevision
        phase = 'healthy'
        name = 'rdlive-123456789abc'
        id = 'a' * 64
        sqlPort = 14330
        hostPid = 12345
        hostCreatedUtc = '2026-12-01T05:00:00.0000000Z'
    }
    $state | ConvertTo-Json | Set-Content -LiteralPath $statePath -Encoding utf8
    $registered = Read-LiveFixtureState $statePath $fixture.origin $fixture.containerId
    if ($registered.hostPid -ne 12345) { throw 'Registered Host PID was not preserved.' }

    $state.origin = 'https://localhost:44404'
    $state | ConvertTo-Json | Set-Content -LiteralPath $statePath -Encoding utf8
    Assert-StateRejected 'The private configuration does not match*'
    $state.origin = $fixture.origin
    $state.id = 'b' * 64
    $state | ConvertTo-Json | Set-Content -LiteralPath $statePath -Encoding utf8
    Assert-StateRejected 'The private configuration does not match*'
    $state.id = $fixture.containerId
    $state.phase = 'host-starting'
    $state | ConvertTo-Json | Set-Content -LiteralPath $statePath -Encoding utf8
    Assert-StateRejected 'The registered live fixture is incomplete*'

    $launch = Read-LiveFixtureLaunchConfiguration $configPath
    if ($launch.ContainerId -cne ('a' * 64)) { throw 'Fixture container identity was not preserved.' }
    $settings = $launch.Environment
    $expected = @{
        RD_LIVE_ORIGIN = 'https://localhost:44403'
        RD_LIVE_OPERATION_MODE = 'web5'
        RD_LIVE_USERNAME = 'test-writer'
        RD_LIVE_PASSWORD = 'synthetic-writer-value'
        RD_LIVE_DENIED_USERNAME = 'test-denied'
        RD_LIVE_DENIED_PASSWORD = 'synthetic-denied-value'
        RD_LIVE_WAREHOUSE_ID = '1'
        RD_LIVE_SECOND_WAREHOUSE_ID = '2'
        RD_LIVE_PRODUCT_ID = '3'
        RD_LIVE_EMPLOYEE_ID = '4'
        RD_LIVE_CUSTOMER_ID = '5'
    }
    if ($settings.Count -ne $expected.Count) { throw 'Unexpected child environment size.' }
    foreach ($name in $expected.Keys) {
        if ($settings[$name] -cne $expected[$name]) { throw "Unexpected child environment entry $name." }
    }

    foreach ($origin in @('https://example.invalid:44403', 'http://localhost:44403', 'https://localhost:44403/path',
            'https://localhost:65536', 'https://localhost@elsewhere.invalid:44403')) {
        $fixture.origin = $origin
        Write-Config
        Assert-Rejected 'a non-fixture origin'
    }
    $fixture.origin = 'https://localhost:44403'
    $fixture.web6Enabled = $true
    Write-Config
    Assert-Rejected 'an incompatible application mode'

    $fixture.web6Enabled = $false
    $fixture.ids.productId = 0
    Write-Config
    Assert-Rejected 'an invalid seeded ID'

    '{ "value": "synthetic-fixture-marker"' | Set-Content -LiteralPath $configPath -Encoding utf8
    Assert-Rejected 'malformed JSON'
    Write-Host 'Live harness configuration checks passed (synthetic data only).'
}
finally {
    if (Test-Path -LiteralPath $configPath) { Remove-Item -LiteralPath $configPath }
    if (Test-Path -LiteralPath $statePath) { Remove-Item -LiteralPath $statePath }
    Remove-Item -LiteralPath $directory.FullName
}
