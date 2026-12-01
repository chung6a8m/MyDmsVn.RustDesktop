#Requires -Version 7.4
param(
    [Parameter(Mandatory)][ValidateSet('Start','Check','Stop','PrepareOracle','Stats','CertifySalesNoDispatch')][string] $Action,
    [guid] $OperationId,
    [string] $Identity,
    [string] $ExpectedOrigin,
    [string] $ExpectedContainerId
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'LiveFixture.ps1')
$stateDirectory = Get-LiveStateDirectory
$privateDir = Join-Path $stateDirectory 'private'
$buildDirectory = Join-Path $stateDirectory 'dotnet'
$stateFile = Join-Path $privateDir 'state.json'
Assert-LivePathHasNoReparsePoint $stateFile
$context = 'desktop-linux'
$image = 'mcr.microsoft.com/mssql/server:2022-CU27-GDR1-ubuntu-22.04'
$imageId = 'sha256:7fb2139341715e8a71843cfc2f02bab6e95f1c52c0fa9f9a6b2e7b761f060780'
$revision = $script:LiveBackendRevision

function Use-Docker {
    param([string[]] $Arguments)
    $result = & docker --context $context @Arguments 2>$null
    if ($LASTEXITCODE -ne 0) { throw "Docker step failed ($($Arguments[0]))." }
    $result
}

function Assert-LocalDocker {
    if ((& docker context inspect $context --format '{{.Endpoints.docker.Host}}' 2>$null) -cne 'npipe:////./pipe/dockerDesktopLinuxEngine') {
        throw 'Docker Desktop Linux context is not local.'
    }
}

function Read-OwnedContainer {
    param([object] $State, [switch] $Stopping)
    if ($State.name -cnotmatch '^rdlive-[0-9a-f]{12}$' -or $State.id -cnotmatch '^[0-9a-f]{64}$') {
        throw 'Invalid fixture identity.'
    }
    $record = Use-Docker @('inspect','--format','{{.Id}}|{{.Name}}|{{.Config.Hostname}}|{{.Image}}|{{index .Config.Labels "io.mydmsvn.rd-live.owner"}}',$State.id)
    if ($record -cne "$($State.id)|/$($State.name)|$($State.name)|$imageId|$($State.name)") {
        throw 'The saved identity does not match the owned disposable container.'
    }
    if ($Stopping) { return }
    $network = Use-Docker @('inspect','--format','{"running":{{.State.Running}},"ports":{{json .NetworkSettings.Ports}}}',$State.id) | ConvertFrom-Json
    if (-not $network.running) { throw 'The owned SQL container is stopped.' }
    $binding = $network.ports
    if ($binding.'1433/tcp'.Count -ne 1 -or $binding.'1433/tcp'[0].HostIp -cne '127.0.0.1' -or
        $binding.'1433/tcp'[0].HostPort -notmatch '^[1-9][0-9]{0,4}$') {
        throw 'The owned SQL container does not have the expected loopback binding.'
    }
    [int] $binding.'1433/tcp'[0].HostPort
}

function Find-HostProcess {
    param([object] $State)
    if (-not $State.hostPid) { return }
    $candidate = Get-CimInstance Win32_Process -Filter "ProcessId=$([int] $State.hostPid)"
    if ($candidate -and $candidate.ExecutablePath -eq $dotnet -and $candidate.CommandLine.Contains($hostAssembly) -and
        ([DateTime] $candidate.CreationDate).ToUniversalTime() -eq ([DateTimeOffset] $State.hostCreatedUtc).UtcDateTime) {
        Get-Process -Id $State.hostPid -ErrorAction SilentlyContinue
    }
}

function Invoke-Health {
    param([object] $State)
    $handler = [Net.Http.HttpClientHandler]::new()
    $handler.UseProxy = $false
    $handler.AllowAutoRedirect = $false
    $http = [Net.Http.HttpClient]::new($handler)
    $http.Timeout = [TimeSpan]::FromSeconds(3)
    try {
        $body = $http.GetStringAsync("$($State.origin)/api/v1/health").GetAwaiter().GetResult() | ConvertFrom-Json
        if ($body.data.status -cne 'ok') { throw 'Unexpected host health payload.' }
    }
    finally { $http.Dispose() }
}

function Write-State {
    param([object] $State)
    $State | ConvertTo-Json | Set-Content -LiteralPath $stateFile -Encoding utf8
}

function Build-Provisioner {
    Assert-LivePathHasNoReparsePoint $buildDirectory
    Push-Location $PSScriptRoot
    try {
        $project = Join-Path $PSScriptRoot 'provisioner/FixtureProvisioner.csproj'
        & $dotnet build $project --artifacts-path $buildDirectory -c Release -v quiet "-p:Backend=$archive" -p:NuGetAudit=false -p:Vps04Server=true
        if ($LASTEXITCODE -ne 0) { throw 'Could not build the isolated provisioner.' }
    }
    finally { Pop-Location }
}

function Invoke-Provisioner {
    param([object] $State, [string[]] $Arguments = @())
    $provisioner = Join-Path $buildDirectory 'bin/FixtureProvisioner/release/FixtureProvisioner.dll'
    & $dotnet $provisioner $State.name $State.sqlPort $privateDir $archive @Arguments
    if ($LASTEXITCODE -ne 0) { throw 'The isolated fixture provisioner refused or failed.' }
}

if ($PSBoundParameters.ContainsKey('OperationId') -and ($Action -ne 'Stats' -or $OperationId -eq [guid]::Empty)) {
    throw 'OperationId must be a non-empty GUID supplied only to Stats.'
}

if ($PSBoundParameters.ContainsKey('Identity') -ne ($Action -eq 'CertifySalesNoDispatch')) {
    throw 'Only the isolated Sales operator test accepts an exact identity.'
}
if ($PSBoundParameters.ContainsKey('ExpectedOrigin') -or $PSBoundParameters.ContainsKey('ExpectedContainerId')) {
    if ($Action -ne 'Check' -or -not (Test-LiveFixtureOrigin $ExpectedOrigin) -or
        $ExpectedContainerId -cnotmatch '^[0-9a-f]{64}$') {
        throw 'The expected fixture origin and container ID must be supplied together to Check.'
    }
}
if ($Action -eq 'Check') { $state = Read-LiveFixtureState $stateFile $ExpectedOrigin $ExpectedContainerId }

$archive = Get-LiveBackendDirectory
$hostAssembly = Join-Path $archive 'src/MyDmsVn.Server.AspNetCoreHost/bin/Release/net10.0/MyDmsVn.Server.AspNetCoreHost.dll'
$dotnet = (Get-Command dotnet -CommandType Application | Select-Object -First 1).Source
Assert-LocalDocker

if ($Action -in @('PrepareOracle','Stats','CertifySalesNoDispatch')) {
    $state = Get-Content -LiteralPath $stateFile -Raw | ConvertFrom-Json
    if ($state.phase -ne 'healthy' -or (Read-OwnedContainer $state) -ne $state.sqlPort) {
        throw 'An admitted owned SQL fixture is required.'
    }
    if ($Action -eq 'PrepareOracle') {
        Build-Provisioner
        Invoke-Provisioner $state @('prepare-oracle')
    }
    elseif ($Action -eq 'CertifySalesNoDispatch') {
        if ($env:RD_LIVE_ALLOW_OPERATOR -cne 'isolated-sales-no-dispatch-only') {
            throw 'Fixture operator is limited to the verified no-dispatch test.'
        }
        Invoke-Provisioner $state @('certify-sales-no-dispatch',$Identity)
    }
    else {
        $queryArguments = @('stats')
        if ($PSBoundParameters.ContainsKey('OperationId')) { $queryArguments += $OperationId.ToString('D') }
        Invoke-Provisioner $state $queryArguments
    }
    return
}

if ($Action -eq 'Check') {
    if ((Read-OwnedContainer $state) -ne $state.sqlPort) { throw 'The owned fixture SQL port has changed.' }
    if (-not (Find-HostProcess $state)) { throw 'The owned fixture host process is unavailable.' }
    $listeners = @(Get-NetTCPConnection -State Listen -LocalPort ([uri] $state.origin).Port -ErrorAction Stop |
        Where-Object LocalAddress -In @('127.0.0.1', '::1', '0.0.0.0', '::'))
    if ($listeners.Count -eq 0 -or ($listeners | Where-Object OwningProcess -NE $state.hostPid)) {
        throw 'The registered fixture host does not own the localhost listener.'
    }
    Invoke-Health $state
    Write-Host "Fixture healthy at $($state.origin) with SQL loopback, WEB5 and Desktop API."
    return
}

if ($Action -eq 'Stop') {
    if (-not (Test-Path -LiteralPath $stateFile)) { Write-Host 'No live fixture state.'; return }
    $state = Get-Content -LiteralPath $stateFile -Raw | ConvertFrom-Json
    Read-OwnedContainer $state -Stopping
    if ($p = Find-HostProcess $state) { Stop-Process -InputObject $p; $null = $p.WaitForExit(5000) }
    $null = Use-Docker @('rm','-f','-v',$state.id)
    $privateFiles = @('passwords.json','runtime-connection.txt','oracle-connection.txt','seed-ids.json','docker-sql.env','fixture.json',
        'sql-server-cert.pem','sql-server-key.pem','host.log','host-error.log')
    foreach ($filename in $privateFiles) {
        $path = Join-Path $privateDir $filename
        if (Test-Path -LiteralPath $path -PathType Leaf) { Remove-Item -LiteralPath $path }
    }
    Remove-Item -LiteralPath $stateFile
    Write-Host 'Removed the owned fixture process, SQL container and private files.'
    return
}

if (Test-Path -LiteralPath $stateFile) { throw 'Fixture state exists. Use Check or Stop first.' }
if (-not (Test-Path -LiteralPath $hostAssembly -PathType Leaf)) { throw 'Build the archived Release host before provisioning.' }
if ((Use-Docker @('info','--format','{{.OSType}}')) -cne 'linux') { throw 'This fixture requires the local Docker Desktop Linux engine.' }
if ((Use-Docker @('image','inspect','--format','{{.Id}}',$image)) -cne $imageId) { throw 'Expected pinned, cached SQL Server image.' }
& $dotnet dev-certs https --check --trust *> $null
if ($LASTEXITCODE -ne 0) { throw 'An existing trusted .NET development certificate is required.' }

$openssl = (Get-Command openssl -CommandType Application | Select-Object -First 1).Source
Build-Provisioner
$null = New-Item -ItemType Directory -Path $privateDir -Force
Assert-LivePathHasNoReparsePoint $privateDir
if (Get-ChildItem -LiteralPath $privateDir -Force) {
    throw 'Fixture private directory is not empty. Inspect the failed setup locally before starting again.'
}
$currentSid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
& icacls $privateDir /inheritance:r /grant:r "*${currentSid}:(OI)(CI)F" *> $null
if ($LASTEXITCODE -ne 0) { throw 'Could not restrict the private fixture directory.' }

function New-Secret {
    'Rd1!' + [Convert]::ToHexString([Security.Cryptography.RandomNumberGenerator]::GetBytes(24))
}

$passwords = [ordered]@{ sa = New-Secret; runtime = New-Secret; superuser = New-Secret; writer = New-Secret; denied = New-Secret }
$passwords | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $privateDir 'passwords.json') -Encoding utf8
$envFile = Join-Path $privateDir 'docker-sql.env'
@('ACCEPT_EULA=Y','MSSQL_PID=Developer','MSSQL_MEMORY_LIMIT_MB=2048',"MSSQL_SA_PASSWORD=$($passwords.sa)") | Set-Content -LiteralPath $envFile -Encoding ascii
$name = 'rdlive-' + [guid]::NewGuid().ToString('N').Substring(0,12)
$certificate = Join-Path $privateDir 'sql-server-cert.pem'
$key = Join-Path $privateDir 'sql-server-key.pem'
& $openssl req -newkey rsa:2048 -noenc -x509 -days 7 -subj '/CN=localhost' -addext 'subjectAltName=DNS:localhost,IP:127.0.0.1' -out $certificate -keyout $key *> $null
if ($LASTEXITCODE -ne 0) { throw 'Could not generate the disposable SQL TLS certificate.' }

$id = Use-Docker @('run','--detach','--name',$name,'--hostname',$name,'--pull','never',
    '--label',"io.mydmsvn.rd-live.owner=$name",'--publish','127.0.0.1::1433',
    '--memory','2600m','--cpus','1.75','--env-file',$envFile,$image)
$state = [pscustomobject] @{ name = $name; id = $id; hostPid = $null; hostCreatedUtc = $null; origin = $null;
    backendRevision = $revision; sqlPort = $null; phase = 'container-started' }
Write-State $state
Remove-Item -LiteralPath $envFile
$state.sqlPort = Read-OwnedContainer $state
Write-State $state

$null = Use-Docker @('cp',$certificate,"${id}:/tmp/rd-live-cert.pem")
$null = Use-Docker @('cp',$key,"${id}:/tmp/rd-live-key.pem")
$null = Use-Docker @('exec','--user','0',$id,'sh','-ec','
    install -m 444 -o mssql -g mssql /tmp/rd-live-cert.pem /var/opt/mssql/rd-live-cert.pem
    install -m 400 -o mssql -g mssql /tmp/rd-live-key.pem /var/opt/mssql/rd-live-key.pem
    rm /tmp/rd-live-cert.pem /tmp/rd-live-key.pem
    /opt/mssql/bin/mssql-conf set network.tlscert /var/opt/mssql/rd-live-cert.pem
    /opt/mssql/bin/mssql-conf set network.tlskey /var/opt/mssql/rd-live-key.pem
    /opt/mssql/bin/mssql-conf set network.forceencryption 1
')
Remove-Item -LiteralPath $key
$null = Use-Docker @('restart','--timeout','10',$id)
$state.sqlPort = Read-OwnedContainer $state
$state.phase = 'provisioning'
Write-State $state

Invoke-Provisioner $state

$portReservation = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
$portReservation.Start()
$port = $portReservation.LocalEndpoint.Port
$portReservation.Stop()
$origin = "https://localhost:$port"
$appEnvironment = @{}
$prefixedEnvironment = Get-ChildItem Env: | Where-Object Name -Match '^(MYDMSVN_|ASPNETCORE_|DOTNET_ENVIRONMENT$|Kestrel__|URLS$)'
foreach ($entry in $prefixedEnvironment) { $appEnvironment[$entry.Name] = $null }
$appEnvironment['DOTNET_ENVIRONMENT'] = 'Production'
$appEnvironment['ASPNETCORE_ENVIRONMENT'] = 'Production'
$appEnvironment['ASPNETCORE_URLS'] = $origin
$appEnvironment['MYDMSVN_WEB_ORIGIN'] = $origin
$appEnvironment['MYDMSVN_WEB_JWT_ISSUER'] = "$origin/fixture-issuer"
$appEnvironment['MYDMSVN_WEB_JWT_AUDIENCE'] = 'rd-live-test'
$appEnvironment['MYDMSVN_WEB_JWT_ACTIVE_KID'] = 'fixture'
$appEnvironment['MYDMSVN_WEB_JWT_KEYS'] = 'fixture:' + [Convert]::ToBase64String([Security.Cryptography.RandomNumberGenerator]::GetBytes(32))
$appEnvironment['MYDMSVN_WEB_OPERATION_MODE'] = 'web5'
$appEnvironment['MYDMSVN_WEB_DESKTOP_API'] = 'enabled'
$appEnvironment['MYDMSVN_WEB6_RESEND_ELIGIBILITY'] = 'disabled'
$appEnvironment['MYDMSVN_WEB_SQL_CONNECTION_STRING'] = Get-Content -LiteralPath (Join-Path $privateDir 'runtime-connection.txt') -Raw
$appEnvironment['MYDMSVN_WEB_SUPERUSER_USERNAME'] = 'rd_live_superuser'
$start = @{
    FilePath = $dotnet; ArgumentList = ('"' + $hostAssembly + '"'); WorkingDirectory = $privateDir
    Environment = $appEnvironment; WindowStyle = 'Hidden'; PassThru = $true
    RedirectStandardOutput = Join-Path $privateDir 'host.log'
    RedirectStandardError = Join-Path $privateDir 'host-error.log'
}
$process = Start-Process @start
$state.hostPid = $process.Id
$state.hostCreatedUtc = ([DateTime] (Get-CimInstance Win32_Process -Filter "ProcessId=$($process.Id)").CreationDate).ToUniversalTime().ToString('o')
$state.origin = $origin
$state.phase = 'host-starting'
Write-State $state
$appEnvironment.Clear()

$healthy = $false
for ($index = 0; $index -lt 30; $index++) {
    if ($process.HasExited) { throw 'The owned host exited before health. Inspect the private host log locally.' }
    try { Invoke-Health $state; $healthy = $true; break }
    catch { Start-Sleep -Seconds 1 }
}
if (-not $healthy) { throw 'The owned host did not become healthy over trusted HTTPS.' }

$ids = Get-Content -LiteralPath (Join-Path $privateDir 'seed-ids.json') -Raw | ConvertFrom-Json
$testConfig = @{ origin = $origin; containerId = $state.id; operationMode = 'web5'; desktopApiEnabled = $true; web6Enabled = $false;
    backendRevision = $revision; schema = 13; ids = $ids;
    writer = @{ username = 'rd_live_writer'; password = $passwords.writer };
    denied = @{ username = 'rd_live_denied'; password = $passwords.denied };
    superuser = @{ username = 'rd_live_superuser'; password = $passwords.superuser } }
$testConfig | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $privateDir 'fixture.json') -Encoding utf8
$state.phase = 'healthy'
Write-State $state
Write-Host "Fixture healthy at $origin with verified schema 13, WEB5 and Desktop API. Fixture setup only."
