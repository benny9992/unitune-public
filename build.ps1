param(
    [ValidateSet('Check','Test','Build','Run','Fmt','Clippy','Metadata','Cargo')]
    [string]$Task = 'Check',
    [string]$RustRoot = '',
    [string]$LlvmMingwRoot = '',
    [string]$CacheRoot = '',
    [switch]$Release,
    [switch]$Locked,
    [switch]$UseLld = $true,
    [string[]]$CargoArguments = @(),
    [string[]]$AppArguments = @()
)
$ErrorActionPreference = 'Stop'
$projectRoot = $PSScriptRoot
if (-not $RustRoot) {
    $localToolchain = Join-Path $projectRoot '..\tooling\rust'
    if (Test-Path -LiteralPath (Join-Path $localToolchain 'bin\cargo.exe')) {
        $RustRoot = [System.IO.Path]::GetFullPath($localToolchain)
    }
}
$savedVariables = @{}
foreach ($name in @('PATH','CARGO_HOME','RUSTC','RUSTDOC','CARGO_BUILD_JOBS','CARGO_INCREMENTAL','CARGO_ENCODED_RUSTFLAGS','CC_x86_64_pc_windows_gnu','AR_x86_64_pc_windows_gnu')) {
    $savedVariables[$name] = [Environment]::GetEnvironmentVariable($name, 'Process')
}
try {
    if ($RustRoot) {
        $env:PATH = (Join-Path $RustRoot 'bin') + [System.IO.Path]::PathSeparator + (Join-Path $RustRoot 'lib\rustlib\x86_64-pc-windows-gnu\bin\self-contained') + [System.IO.Path]::PathSeparator + $env:PATH
        $env:RUSTC = Join-Path $RustRoot 'bin\rustc.exe'
        $env:RUSTDOC = Join-Path $RustRoot 'bin\rustdoc.exe'
    }
    if (-not $LlvmMingwRoot) {
        $localLlvm = Join-Path $projectRoot '..\tooling\llvm-mingw-20261020-msvcrt-x86_64'
        if (Test-Path -LiteralPath (Join-Path $localLlvm 'bin\llvm-dlltool.exe')) { $LlvmMingwRoot = [System.IO.Path]::GetFullPath($localLlvm) }
    }
    if ($LlvmMingwRoot) {
        $env:PATH = $env:PATH + [System.IO.Path]::PathSeparator + (Join-Path $LlvmMingwRoot 'bin')
        $flagSeparator = [char]31
        $baseFlags = $env:CARGO_ENCODED_RUSTFLAGS
        if (-not $baseFlags -and $env:RUSTFLAGS) { $baseFlags = (($env:RUSTFLAGS -split '\s+' | Where-Object { $_ }) -join $flagSeparator) }
        $extraFlags = @('-C', ('dlltool=' + (Join-Path $LlvmMingwRoot 'bin\llvm-dlltool.exe')))
        if ($RustRoot) {
            if ($UseLld) {
                $extraFlags += @('-C', ('linker=' + (Join-Path $RustRoot 'lib\rustlib\x86_64-pc-windows-gnu\bin\gcc-ld\ld.lld.exe')), '-C', 'linker-flavor=ld', '-C', 'link-self-contained=yes')
            } else {
                $extraFlags += @('-C', ('linker=' + (Join-Path $RustRoot 'lib\rustlib\x86_64-pc-windows-gnu\bin\self-contained\x86_64-w64-mingw32-gcc.exe')), '-C', 'link-self-contained=yes')
            }
        }
        $newFlags = $extraFlags -join $flagSeparator
        $env:CARGO_ENCODED_RUSTFLAGS = $(if ($baseFlags) { $baseFlags + $flagSeparator + $newFlags } else { $newFlags })
        $env:CC_x86_64_pc_windows_gnu = Join-Path $LlvmMingwRoot 'bin\x86_64-w64-mingw32-clang.exe'
        $env:AR_x86_64_pc_windows_gnu = Join-Path $LlvmMingwRoot 'bin\llvm-ar.exe'
    }
    if (-not $CacheRoot -and $RustRoot) { $CacheRoot = Join-Path $projectRoot '..\tooling\cargo-home' }
    if ($CacheRoot) { $env:CARGO_HOME = [System.IO.Path]::GetFullPath($CacheRoot) }
    if (-not $env:CARGO_BUILD_JOBS) { $env:CARGO_BUILD_JOBS = '4' }
    if (-not $env:CARGO_INCREMENTAL -and $RustRoot) { $env:CARGO_INCREMENTAL = '0' }
    $cargoExe = (Get-Command cargo -ErrorAction Stop).Source
    function Invoke-WorkspaceCargo([string[]]$CargoArguments) {
        Write-Output ('cargo ' + ($CargoArguments -join ' '))
        Push-Location $projectRoot
        try { & $cargoExe @CargoArguments; if ($LASTEXITCODE -ne 0) { throw "Cargo exited with code $LASTEXITCODE" } }
        finally { Pop-Location }
    }
    $lockedArgs = @(); if ($Locked -or $Task -eq 'Check') { $lockedArgs = @('--locked') }
    switch ($Task) {
        'Check' {
            Invoke-WorkspaceCargo -CargoArguments @('fmt','--all','--','--check')
            Invoke-WorkspaceCargo -CargoArguments (@('test','--workspace') + $lockedArgs)
            Invoke-WorkspaceCargo -CargoArguments (@('clippy','--workspace','--all-targets') + $lockedArgs + @('--','-D','warnings'))
            Invoke-WorkspaceCargo -CargoArguments (@('build','--release') + $lockedArgs)
        }
        'Test' { Invoke-WorkspaceCargo -CargoArguments (@('test','--workspace') + $lockedArgs) }
        'Build' {
            $releaseArgs = @(); if ($Release) { $releaseArgs = @('--release') }
            Invoke-WorkspaceCargo -CargoArguments (@('build') + $releaseArgs + $lockedArgs)
        }
        'Run' {
            $releaseArgs = @(); if ($Release) { $releaseArgs = @('--release') }
            Invoke-WorkspaceCargo -CargoArguments (@('run','-p','ecuworkbench-app') + $releaseArgs + $lockedArgs + @('--') + $AppArguments)
        }
        'Fmt' { Invoke-WorkspaceCargo -CargoArguments @('fmt','--all','--','--check') }
        'Clippy' { Invoke-WorkspaceCargo -CargoArguments (@('clippy','--workspace','--all-targets') + $lockedArgs + @('--','-D','warnings')) }
        'Metadata' { Invoke-WorkspaceCargo -CargoArguments @('metadata','--format-version','1','--no-deps') }
        'Cargo' {
            if ($CargoArguments.Count -eq 0) { throw 'Specify -CargoArguments for the Cargo task.' }
            Invoke-WorkspaceCargo -CargoArguments $CargoArguments
        }
    }
}
finally {
    foreach ($name in $savedVariables.Keys) { [Environment]::SetEnvironmentVariable($name, $savedVariables[$name], 'Process') }
}
