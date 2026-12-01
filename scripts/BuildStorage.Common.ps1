#requires -Version 7.3

function ConvertTo-StoragePath([string]$Path, [string]$Base) {
    [IO.Path]::TrimEndingDirectorySeparator([IO.Path]::GetFullPath($Path, $Base))
}

function Test-StoragePathWithin([string]$Path, [string]$Parent) {
    $relative = [IO.Path]::GetRelativePath($Parent, $Path)
    return ![IO.Path]::IsPathRooted($relative) -and $relative -ne '..' -and $relative -notmatch '^\.\.[\\/]'
}

function Test-StorageOverlap([string]$First, [string]$Second) {
    (Test-StoragePathWithin $First $Second) -or (Test-StoragePathWithin $Second $First)
}

function Get-StorageItem([string]$Path) {
    try { Get-Item -LiteralPath $Path -Force -ErrorAction Stop }
    catch [System.Management.Automation.ItemNotFoundException] { return }
}

function Assert-StoragePathWithoutLinks([string]$Path) {
    for ($current = $Path; $current; $current = [IO.Path]::GetDirectoryName($current)) {
        try { $attributes = [IO.File]::GetAttributes($current) }
        catch [IO.FileNotFoundException], [IO.DirectoryNotFoundException] { continue }
        if ($attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Junction or link: $current" }
    }
}

function Assert-StorageRoot([string]$Path, [string]$Workspace) {
    $protected = @($Workspace, $HOME, [IO.Path]::GetPathRoot($Path), $env:LOCALAPPDATA) | Where-Object { $_ }
    $noContents = @()
    foreach ($base in @($env:CARGO_HOME, $env:RUSTUP_HOME)) {
        if ($base) { $noContents += ConvertTo-StoragePath $base $Workspace }
    }
    if ($env:LOCALAPPDATA) { $noContents += Join-Path $env:LOCALAPPDATA 'MyDmsVn/data' }
    $noContents += @((Join-Path $HOME '.cargo'), (Join-Path $HOME '.rustup'))
    foreach ($base in @($protected) + $noContents) {
        if (Test-StoragePathWithin $base $Path) { throw "Output root is too broad: $Path" }
    }
    foreach ($base in $noContents) {
        if (Test-StoragePathWithin $Path $base) { throw "Output is inside a protected directory: $Path" }
    }
    Assert-StoragePathWithoutLinks $Path
}

function Get-CargoStorage([string]$Directory, [string[]]$Configuration) {
    $arguments = @('metadata', '--locked', '--no-deps', '--format-version', '1')
    foreach ($override in $Configuration) { $arguments += @('--config', $override) }
    Push-Location -LiteralPath $Directory
    try {
        # Cargo diagnostics for arbitrary --config values may include the values themselves.
        $metadataText = & cargo @arguments 2>$null
        if ($LASTEXITCODE -ne 0) { throw "Cargo metadata failed in $Directory (exit $LASTEXITCODE)." }
        $metadata = $metadataText | ConvertFrom-Json
        if (!$metadata.PSObject.Properties['build_directory']) {
            throw 'Cargo metadata does not provide build_directory. Use the pinned workspace toolchain.'
        }
        $workspace = ConvertTo-StoragePath $metadata.workspace_root $Directory
        [pscustomobject]@{
            Workspace = $workspace
            TargetRoot = ConvertTo-StoragePath $metadata.target_directory $workspace
            BuildRoot = ConvertTo-StoragePath $metadata.build_directory $workspace
            Targets = @($metadata.packages.targets)
        }
    } finally { Pop-Location }
}

function Get-StorageWorktree([string]$Workspace) {
    $records = & git -C $Workspace worktree list --porcelain -z 2>$null
    if ($LASTEXITCODE -ne 0) { throw "Could not enumerate Git worktrees for $Workspace." }
    foreach ($record in (($records -join "`n") -split "`0")) {
        if ($record.StartsWith('worktree ')) { ConvertTo-StoragePath $record.Substring(9) $Workspace }
    }
}

function Get-StorageProfileName([string]$Profile) {
    switch ($Profile) {
        { $_ -in 'dev', 'test' } { 'debug' }
        { $_ -in 'release', 'bench' } { 'release' }
        default { $Profile }
    }
}

function Get-StorageArtifactKind([string]$RelativePath, [string[]]$ExportNames = @()) {
    $relative = $RelativePath.Replace('\', '/')
    $hashedArtifact = '(?:\.\w+)*\.(?:exe|pdb|dll|lib|rlib|rmeta|o|obj|exp|d|dwp|so|a|dylib|wasm|bc|ll|s)'
    $fingerprint = '(?:invoked\.timestamp|(?:dep-|output-)?(?:(?:lib|bin|test-(?:lib|bin|integration-test)|example)-[\w-]+|(?:run-)?build-script-build-script-build)(?:\.json)?)'
    $unit = '^build/[\w.-]+/(?<hash>[a-f0-9]{16})/'
    if ($relative -match "$($unit)out/[\w-]+-\k<hash>$hashedArtifact$" -or
        $relative -match "$($unit)out/build_script_build\.(?:exe|pdb|d)$" -or
        ($relative -match "$($unit)out/(?<export>[\w-]+)\.(?:exe|pdb|d)$" -and $Matches.export -in $ExportNames) -or
        $relative -match '^(deps|examples)/[\w-]+-[a-f0-9]{16}(?:\.\w+)*\.(?:exe|pdb|dll|lib|rlib|rmeta|o|obj|exp|d|dwp|so|a|dylib|wasm|bc|ll|s)$') {
        if ($relative -match '\.(exe|dll|pdb|dwp)$') { return 'Binaries and debug symbols' }
        return 'Compiled artifacts and dep-info'
    }
    if ($relative -match "$($unit)fingerprint/$fingerprint$" -or
        $relative -match "^\.fingerprint/[\w.-]+-[a-f0-9]{16}/$fingerprint$") { return 'Cargo fingerprints' }
    if ($relative -match "$($unit)run/(?:invoked\.timestamp|root-output|stderr|stdout)$" -or
        $relative -match '^build/(?:libsqlite3-sys|ring)/[a-f0-9]{16}/out/(?:[a-f0-9]{16}-[\w-]+\.(?:o|obj)|[\w-]+\.(?:a|lib))$' -or
        $relative -match '^build/libsqlite3-sys/[a-f0-9]{16}/out/bindgen\.rs$' -or
        $relative -match '^build/glutin_wgl_sys/[a-f0-9]{16}/out/wgl_(?:extra_)?bindings\.rs$' -or
        $relative -match '^build/khronos_api/[a-f0-9]{16}/out/webgl_exts\.rs$' -or
        $relative -match '^build/unicode-general-category/[a-f0-9]{16}/out/category\.rs$' -or
        $relative -match '^build/(?:serde|serde_core|thiserror)/[a-f0-9]{16}/out/private\.rs$') { return 'Build-script output' }
    if ($relative -match '^incremental/[\w-]+-[a-z0-9]+/s-[\w-]+(?:\.lock|/(?:[\w-]+\.(?:o|obj)|metadata\.rmeta|dep-graph\.bin|query-cache\.bin|work-products\.bin))$') {
        return 'Incremental'
    }
    if ($relative -match '^(?<name>[\w-]+)\.(?<ext>exe|pdb|d|dll|lib|rlib|rmeta|dwp|so|dylib|a|wasm)$' -and $Matches.name -in $ExportNames) {
        if ($Matches.ext -match '^(exe|dll|pdb|dwp)$') { return 'Binaries and debug symbols' }
        return 'Compiled artifacts and dep-info'
    }
}

function Get-StorageFiles([string]$Directory, [System.Collections.Generic.List[string]]$Problems) {
    try {
        $root = Get-StorageItem $Directory
        if (!$root) { return }
        if (!$root.PSIsContainer) { throw "Expected a directory: $Directory" }
    } catch { $Problems.Add($_.Exception.Message); return }
    $pending = [System.Collections.Generic.Stack[IO.DirectoryInfo]]::new()
    $pending.Push($root)
    while ($pending.Count -gt 0) {
        $folder = $pending.Pop()
        try {
            if ($folder.Attributes -band [IO.FileAttributes]::ReparsePoint) {
                $Problems.Add("Skipped junction or link: $($folder.FullName)")
                continue
            }
            foreach ($item in $folder.EnumerateFileSystemInfos()) {
                if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
                    $Problems.Add("Skipped junction or link: $($item.FullName)")
                } elseif ($item -is [IO.DirectoryInfo]) { $pending.Push($item) }
                else {
                    [pscustomobject]@{ Path = $item.FullName; Bytes = [long]$item.Length }
                }
            }
        } catch { $Problems.Add("Could not finish reading $($folder.FullName) ($($_.Exception.Message)).") }
    }
}

function Get-StorageExportNames($Storage) {
    foreach ($entry in $Storage.Targets | Where-Object { $_.kind -match '^(bin|lib|cdylib|staticlib)$' }) {
        $entry.name
        $entry.name.Replace('-', '_')
        "lib$($entry.name.Replace('-', '_'))"
    }
}

function Get-StorageProblems {
    ,([System.Collections.Generic.List[string]]::new())
}

function Get-StorageIdeRoot($Storage, [System.Collections.Generic.List[string]]$Problems) {
    $settings = [System.Collections.Generic.List[string]]::new()
    $settings.Add((Join-Path $Storage.Workspace '.vscode/settings.json'))
    if ($env:APPDATA) { $settings.Add((Join-Path $env:APPDATA 'Code/User/settings.json')) }
    $conventional = Join-Path $Storage.TargetRoot 'rust-analyzer'
    try {
        Assert-StoragePathWithoutLinks $conventional
        if (Get-StorageItem $conventional) { $conventional }
    } catch { $Problems.Add($_.Exception.Message) }
    foreach ($path in $settings) {
        try {
            Assert-StoragePathWithoutLinks $path
            if (!(Get-StorageItem $path)) { continue }
            $document = Get-Content -LiteralPath $path -Raw | ConvertFrom-Json -AsHashtable
            $extraEnv = $document['rust-analyzer.cargo.extraEnv']
            if ($extraEnv -is [System.Collections.IDictionary]) {
                foreach ($key in 'CARGO_TARGET_DIR', 'CARGO_BUILD_TARGET_DIR', 'CARGO_BUILD_BUILD_DIR') {
                    if ($extraEnv[$key]) {
                        ConvertTo-StoragePath $extraEnv[$key].Replace('${workspaceFolder}', $Storage.Workspace) $Storage.Workspace
                    }
                }
            }
            $idePath = $document['rust-analyzer.cargo.targetDir']
            if ($idePath -is [string] -and $idePath) {
                ConvertTo-StoragePath $idePath.Replace('${workspaceFolder}', $Storage.Workspace) $Storage.Workspace
            } elseif ($idePath -eq $true) { $conventional }
        } catch { $Problems.Add("Could not resolve rust-analyzer output settings from $path.") }
    }
}
