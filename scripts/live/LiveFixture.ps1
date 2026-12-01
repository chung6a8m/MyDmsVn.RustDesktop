$script:LiveBackendRevision = '489c74df3fdee0cad5b31b74dbf5c527e3b53fe5'

function Assert-LivePathHasNoReparsePoint([string] $Path) {
    for ($part = [IO.Path]::GetFullPath($Path); $part; $part = [IO.Path]::GetDirectoryName($part)) {
        if (Test-Path -LiteralPath $part) {
            if ((Get-Item -LiteralPath $part -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) {
                throw 'The live fixture path must not use a junction or symbolic link.'
            }
        }
    }
}

function Get-LiveStateDirectory {
    $local = [Environment]::GetFolderPath([Environment+SpecialFolder]::LocalApplicationData)
    if (-not $local) { throw 'Could not resolve the Windows local application data directory.' }
    $directory = Join-Path $local 'MyDmsVn/rd-live'
    Assert-LivePathHasNoReparsePoint $directory
    $directory
}

function Get-LiveBackendDirectory {
    if (-not $env:RD_LIVE_BACKEND_DIR -or -not [IO.Path]::IsPathFullyQualified($env:RD_LIVE_BACKEND_DIR)) {
        throw 'Set RD_LIVE_BACKEND_DIR to the absolute path of the pinned backend source.'
    }
    $directory = [IO.Path]::GetFullPath($env:RD_LIVE_BACKEND_DIR)
    $sourceArchive = Join-Path $directory 'source.tar'
    if (Test-Path -LiteralPath $sourceArchive -PathType Leaf) {
        # A tar emitted by git archive has its commit in the leading global PAX header.
        $prefix = [byte[]]::new(1024)
        $stream = [IO.File]::OpenRead($sourceArchive)
        try { $stream.ReadExactly($prefix) }
        finally { $stream.Dispose() }
        $content = [Text.Encoding]::ASCII.GetString($prefix, 512, 512)
        if ($prefix[156] -ne [byte][char]'g' -or $content -cnotmatch "(?m)^[0-9]+ comment=$script:LiveBackendRevision\n") {
            throw 'The backend archive does not identify the pinned source commit.'
        }
    }
    elseif (Test-Path -LiteralPath (Join-Path $directory '.git')) {
        $revision = & git -C $directory rev-parse HEAD
        if ($LASTEXITCODE -ne 0 -or $revision -cne $script:LiveBackendRevision) {
            throw 'The backend checkout must use the pinned source commit.'
        }
        $changes = & git -C $directory status --porcelain --untracked-files=no
        if ($LASTEXITCODE -ne 0 -or $changes) { throw 'The pinned backend checkout has tracked changes.' }
    }
    else {
        throw 'Provide an exact backend checkout or an extracted git archive with its original source.tar.'
    }
    if (-not (Test-Path -LiteralPath (Join-Path $directory 'Directory.Packages.props') -PathType Leaf)) {
        throw 'Backend sources are missing from the selected directory.'
    }
    $directory
}

function Test-LiveFixtureOrigin($Origin) {
    $uri = [uri] $null
    $Origin -is [string] -and $Origin -cmatch '^https://localhost:[1-9][0-9]{0,4}$' -and
        [uri]::TryCreate($Origin, [UriKind]::Absolute, [ref] $uri)
}

function Read-LiveFixtureState([string] $Path, [string] $ExpectedOrigin, [string] $ExpectedContainerId) {
    Assert-LivePathHasNoReparsePoint $Path
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) { throw 'No live fixture state. Start the isolated fixture first.' }
    try { $state = Get-Content -LiteralPath $Path -Raw | ConvertFrom-Json -AsHashtable }
    catch { throw 'Could not read the registered live fixture state.' }

    $hostPid = 0
    $sqlPort = 0
    if ($state.phase -cne 'healthy' -or $state.backendRevision -cne $script:LiveBackendRevision -or
        -not (Test-LiveFixtureOrigin $state.origin) -or $state.name -cnotmatch '^rdlive-[0-9a-f]{12}$' -or
        $state.id -isnot [string] -or $state.id -cnotmatch '^[0-9a-f]{64}$' -or -not $state.hostCreatedUtc -or
        -not [int]::TryParse([string] $state.hostPid, [ref] $hostPid) -or $hostPid -le 0 -or
        -not [int]::TryParse([string] $state.sqlPort, [ref] $sqlPort) -or $sqlPort -lt 1 -or $sqlPort -gt 65535) {
        throw 'The registered live fixture is incomplete or unhealthy.'
    }
    if (($ExpectedOrigin -and $state.origin -cne $ExpectedOrigin) -or
        ($ExpectedContainerId -and $state.id -cne $ExpectedContainerId)) {
        throw 'The private configuration does not match the registered fixture origin or container.'
    }
    $state.hostPid = $hostPid
    $state.sqlPort = $sqlPort
    $state
}

function Read-LiveFixtureLaunchConfiguration([string] $Path) {
    Assert-LivePathHasNoReparsePoint $Path
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        throw 'Start the isolated fixture before running Cargo with fixture credentials.'
    }
    try { $fixture = Get-Content -LiteralPath $Path -Raw | ConvertFrom-Json -AsHashtable }
    catch { throw 'Could not read the private fixture configuration.' }

    if (-not (Test-LiveFixtureOrigin $fixture.origin) -or $fixture.containerId -isnot [string] -or
        $fixture.containerId -cnotmatch '^[0-9a-f]{64}$' -or
        $fixture.operationMode -cne 'web5' -or $fixture.desktopApiEnabled -cne $true -or
        $fixture.web6Enabled -cne $false -or $fixture.schema -ne 13 -or
        $fixture.backendRevision -cne $script:LiveBackendRevision) {
        throw 'The private configuration must describe the pinned isolated localhost WEB5 fixture.'
    }
    foreach ($identity in @($fixture.writer, $fixture.denied)) {
        if ($identity.username -isnot [string] -or [string]::IsNullOrWhiteSpace($identity.username) -or
            $identity.password -isnot [string] -or [string]::IsNullOrWhiteSpace($identity.password)) {
            throw 'The private fixture configuration has incomplete credentials.'
        }
    }
    $settings = @{
        RD_LIVE_ORIGIN = $fixture.origin
        RD_LIVE_OPERATION_MODE = $fixture.operationMode
        RD_LIVE_USERNAME = $fixture.writer.username
        RD_LIVE_PASSWORD = $fixture.writer.password
        RD_LIVE_DENIED_USERNAME = $fixture.denied.username
        RD_LIVE_DENIED_PASSWORD = $fixture.denied.password
    }
    $seedKeys = @{
        RD_LIVE_WAREHOUSE_ID = 'warehouseId'
        RD_LIVE_SECOND_WAREHOUSE_ID = 'secondWarehouseId'
        RD_LIVE_PRODUCT_ID = 'productId'
        RD_LIVE_EMPLOYEE_ID = 'employeeId'
        RD_LIVE_CUSTOMER_ID = 'customerId'
    }
    foreach ($name in $seedKeys.Keys) {
        $id = 0
        $value = $fixture.ids.($seedKeys[$name])
        if (-not [int]::TryParse([string] $value, [ref] $id) -or $id -le 0) {
            throw 'The private fixture configuration has an invalid seeded ID.'
        }
        $settings[$name] = [string] $id
    }
    [pscustomobject] @{ ContainerId = $fixture.containerId; Environment = $settings }
}
