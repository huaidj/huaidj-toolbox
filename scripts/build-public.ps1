#Requires -Version 7.2
# SPDX-License-Identifier: GPL-3.0-or-later
[CmdletBinding()]
param(
    [ValidateSet('Build','Test','Check')][string]$Operation = 'Build',
    [string[]]$Package = @('huaidj-dj-tools','huaidj-prepare-cli','huaidj-audio-check-native','huaidj-style-classifier'),
    [ValidateSet('release','debug')][string]$Profile = 'release',
    [string]$BuildRoot = $env:MIXTAPE_BUILD_ROOT,
    [string]$VendorDir = $env:MIXTAPE_VENDOR_DIR,
    [string]$OpenSslDir = $env:OPENSSL_DIR,
    [string]$VsInstallDir,
    [string]$TargetDir = $env:CARGO_TARGET_DIR,
    [string]$CargoExecutable,
    [string]$RustcExecutable,
    [string]$RustdocExecutable,
    [string]$ReceiptPath,
    [switch]$Online,
    [switch]$LibraryOnly,
    [switch]$PlanOnly
)
$ErrorActionPreference = 'Stop'
$savedEnvironment = @{}
$exitCode = 1
$shouldWriteReceipt = $false
$record = [ordered]@{schema='mixtape.public-build.v1';status='INPUT_ERROR';source_write=$false;published=$false;clean_machine_verified=$false}
# Decode every captured or pipeline-read tool stream as UTF-8. The default is
# the console codepage (GBK on this machine), so PowerShell-side parsing of
# UTF-8 tool output — e.g. cargo JSON carrying non-ASCII package descriptions
# (crates/beatgrid, crates/source-discovery, crates/update-core) — fails with
# corrupt bytes. Bytes copied with CopyToAsync (Invoke-CargoCaptured) are
# unaffected either way; this pins everything that goes through a text decode.
[Console]::OutputEncoding=[Text.UTF8Encoding]::new($false)
$OutputEncoding=[Text.UTF8Encoding]::new($false)
function Set-BuildEnvironment([string]$Name, [AllowNull()][object]$Value) {
    if (-not $savedEnvironment.ContainsKey($Name)) { $savedEnvironment[$Name] = [Environment]::GetEnvironmentVariable($Name,'Process') }
    if ($null -eq $Value) { Remove-Item -LiteralPath ('Env:'+$Name) -ErrorAction SilentlyContinue }
    else { [Environment]::SetEnvironmentVariable($Name,[string]$Value,'Process') }
}
function Physical-Path([string]$Value) {
    if ([string]::IsNullOrWhiteSpace($Value)) { throw 'An explicit path is required.' }
    $full = [IO.Path]::GetFullPath($Value)
    if ($full.StartsWith('\\')) { throw 'Use a local drive for the Windows native build.' }
    $current = [IO.Path]::GetPathRoot($full)
    foreach ($part in $full.Substring($current.Length).Split([char[]]@('\','/'),[StringSplitOptions]::RemoveEmptyEntries)) {
        $current = Join-Path $current $part
        if (Test-Path -LiteralPath $current) {
            $item = Get-Item -LiteralPath $current -Force
            if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
                $resolved = $item.ResolveLinkTarget($true)
                if ($null -eq $resolved) { throw 'A build path has an unresolved link.' }
                $current = $resolved.FullName
            }
        }
    }
    return [IO.Path]::GetFullPath($current).TrimEnd('\')
}
function Existing-Directory([string]$Value,[string]$Label) {
    $path = Physical-Path $Value
    if (-not (Test-Path -LiteralPath $path -PathType Container)) { throw "$Label is not an existing directory." }
    return $path
}
function Executable-Path([string]$Value,[string]$Default) {
    if ([string]::IsNullOrWhiteSpace($Value)) {
        $command = Get-Command $Default -CommandType Application -ErrorAction SilentlyContinue
        if ($null -eq $command) { throw "Install $Default or provide its executable path." }
        $Value = $command.Source
    }
    # rustup dispatches cargo/rustc by the invoked shim filename. Resolving a
    # file symlink to rustup.exe would silently choose a different command.
    $path = [IO.Path]::GetFullPath($Value)
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { throw "$Default is not an existing executable." }
    return $path
}
function File-Fact([string]$Path) {
    $item=Get-Item -LiteralPath $Path
    return [ordered]@{path=$item.FullName;sha256=(Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant();bytes=$item.Length}
}
function Write-Receipt {
    if ($ReceiptPath) {
        $parent=Split-Path -Parent $ReceiptPath
        if (-not (Test-Path -LiteralPath $parent -PathType Container)) { throw 'The explicit receipt parent must already exist.' }
        $json=$record | ConvertTo-Json -Depth 12
        $stream=[IO.File]::Open($ReceiptPath,[IO.FileMode]::CreateNew,[IO.FileAccess]::Write,[IO.FileShare]::Read)
        try { $writer=[IO.StreamWriter]::new($stream,[Text.UTF8Encoding]::new($false));$writer.WriteLine($json);$writer.Flush() } finally { $stream.Dispose() }
    }
}
function Invoke-CargoCaptured([string[]]$Arguments,[string]$Directory,[string]$Label) {
    $outLog=Join-Path $Directory ($Label+'.stdout.log');$errLog=Join-Path $Directory ($Label+'.stderr.log')
    $info=[Diagnostics.ProcessStartInfo]::new();$info.FileName=$cargo;$info.WorkingDirectory=$Directory
    foreach ($argument in $Arguments) { [void]$info.ArgumentList.Add($argument) }
    $info.UseShellExecute=$false;$info.CreateNoWindow=$true;$info.RedirectStandardOutput=$true;$info.RedirectStandardError=$true
    $process=[Diagnostics.Process]::Start($info);$outStream=[IO.File]::Open($outLog,[IO.FileMode]::CreateNew);$errStream=[IO.File]::Open($errLog,[IO.FileMode]::CreateNew)
    try {
        $outTask=$process.StandardOutput.BaseStream.CopyToAsync($outStream);$errTask=$process.StandardError.BaseStream.CopyToAsync($errStream)
        $process.WaitForExit();[void]$outTask.GetAwaiter().GetResult();[void]$errTask.GetAwaiter().GetResult();$code=$process.ExitCode
    } finally { $outStream.Dispose();$errStream.Dispose();$process.Dispose() }
    return [ordered]@{exit_code=$code;arguments=$Arguments;stdout_log=(File-Fact $outLog);stderr_log=(File-Fact $errLog)}
}
function Write-ScannerContract([string]$Directory) {
    # Cargo targets are mutable and can be rebuilt with another package feature
    # set. Freeze the byte stream that consumers actually pin in this invocation.
    $builtScanner=File-Fact (Join-Path (Join-Path $target $Profile) 'HuaiDJAudioCheck.exe')
    $scannerPath=Join-Path $Directory 'HuaiDJAudioCheck.exe'
    [IO.File]::Copy($builtScanner.path,$scannerPath,$false)
    $scanner=File-Fact $scannerPath
    if ($scanner.sha256 -ne $builtScanner.sha256) { throw 'The frozen scanner differs from its compiled output.' }
    $version=[regex]::Match([IO.File]::ReadAllText((Join-Path $source 'crates/audio-check-native/Cargo.toml')),'(?m)^version\s*=\s*"([^"]+)"').Groups[1].Value
    if (-not $version) { throw 'The scanner package version is missing.' }
    $path=Join-Path $Directory 'SCANNER_PACKAGE_MANIFEST.json'
    $contract=[ordered]@{schema='urn:mixtape:audio-check:package:1';version=$version;exe_sha256=$scanner.sha256;exe_size_bytes=$scanner.bytes}
    $stream=[IO.File]::Open($path,[IO.FileMode]::CreateNew,[IO.FileAccess]::Write)
    try { $writer=[IO.StreamWriter]::new($stream,[Text.UTF8Encoding]::new($false));$writer.WriteLine(($contract | ConvertTo-Json));$writer.Flush() } finally { $stream.Dispose() }
    return [ordered]@{scanner=$scanner;manifest=(File-Fact $path);version=$version}
}
try {
    if (-not $IsWindows) { throw 'This entry builds Windows x64 MSVC tools. PowerShell 7.2+ on Windows is required.' }
    $source=Existing-Directory (Join-Path $PSScriptRoot '..') 'Source checkout'
    $manifest=Join-Path $source 'Cargo.toml';$lock=Join-Path $source 'Cargo.lock'
    if (-not (Test-Path -LiteralPath $manifest -PathType Leaf) -or -not (Test-Path -LiteralPath $lock -PathType Leaf)) { throw 'The source checkout must include Cargo.toml and Cargo.lock.' }
    if ([string]::IsNullOrWhiteSpace($BuildRoot)) { throw 'Provide -BuildRoot on your data drive (or MIXTAPE_BUILD_ROOT).' }
    $build=Physical-Path $BuildRoot
    if ($build -eq [IO.Path]::GetPathRoot($build).TrimEnd('\')) { throw 'BuildRoot must be a dedicated directory, not a drive root.' }
    # U3-A defaults: a public checkout carries its own vendor snapshot and the
    # bundled static OpenSSL; use them when no explicit -VendorDir/-OpenSslDir
    # (or MIXTAPE_VENDOR_DIR/OPENSSL_DIR) was provided.
    $vendorFromCheckout=$false;$opensslFromCheckout=$false
    if ([string]::IsNullOrWhiteSpace($VendorDir)) {
        $candidate=Join-Path $source 'vendor'
        if ($null -ne (Get-Item -Path (Join-Path $candidate '*/.cargo-checksum.json') -ErrorAction SilentlyContinue | Select-Object -First 1)) { $VendorDir=$candidate;$vendorFromCheckout=$true }
    }
    if ([string]::IsNullOrWhiteSpace($OpenSslDir)) {
        $candidate=Join-Path $source 'third_party/openssl-static-win64'
        if (Test-Path -LiteralPath (Join-Path $candidate 'lib/libssl.lib') -PathType Leaf) { $OpenSslDir=$candidate;$opensslFromCheckout=$true }
    }
    $native=Existing-Directory $OpenSslDir 'OpenSSL installation'
    foreach ($name in @('include/openssl/opensslv.h','lib/libssl.lib','lib/libcrypto.lib')) {
        if (-not (Test-Path -LiteralPath (Join-Path $native $name) -PathType Leaf)) { throw "OpenSSL requires $name for a static x64 build." }
    }
    if (-not $Online -and [string]::IsNullOrWhiteSpace($VendorDir)) { throw 'Offline builds need -VendorDir; use -Online explicitly to allow Cargo registry access.' }
    $vendor=$null;if ($VendorDir) { $vendor=Existing-Directory $VendorDir 'Exact Cargo vendor directory' }
    $cargo=Executable-Path $CargoExecutable 'cargo.exe';$rustc=Executable-Path $RustcExecutable 'rustc.exe';$rustdoc=Executable-Path $RustdocExecutable 'rustdoc.exe'
    if ($Package.Count -eq 0) { throw 'Choose at least one Cargo package.' }
    foreach ($name in $Package) { if ($name -notmatch '^[a-zA-Z0-9_-]+$') { throw 'Cargo package names contain only letters, digits, underscore and hyphen.' } }
    $hash=[Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes($source.ToLowerInvariant()))
    $checkoutKey=[Convert]::ToHexString($hash).Substring(0,20).ToLowerInvariant()
    if ($TargetDir) {
        $target=Physical-Path $TargetDir
        if ((Split-Path -Leaf $target) -ne $checkoutKey) { throw "TargetDir must end in this checkout key ($checkoutKey); choose BuildRoot for an automatically isolated target." }
    } else { $target=Join-Path (Join-Path $build 'CargoTargets') $checkoutKey }
    $cargoHome=Join-Path (Join-Path $build 'CargoHomes') $checkoutKey
    $temporary=Join-Path (Join-Path $build 'Temp') $checkoutKey
    $invocations=Join-Path (Join-Path $build 'Invocations') $checkoutKey
    $vcvars=$null
    if (-not $VsInstallDir -and -not (Get-Command cl.exe -ErrorAction SilentlyContinue)) {
        $vswhere=Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/Installer/vswhere.exe'
        if (Test-Path -LiteralPath $vswhere -PathType Leaf) { $VsInstallDir=(& $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath | Select-Object -First 1) }
    }
    if ($VsInstallDir) {
        $vs=Existing-Directory $VsInstallDir 'Visual Studio installation';$vcvars=Join-Path $vs 'VC/Auxiliary/Build/vcvars64.bat'
        if (-not (Test-Path -LiteralPath $vcvars -PathType Leaf)) { throw 'Visual Studio must include the x64 C++ build tools.' }
        if ($vcvars -match '["%\r\n]') { throw 'The compiler setup path cannot contain quotes, percent or newlines.' }
    } elseif (-not (Get-Command cl.exe -ErrorAction SilentlyContinue)) { throw 'Run in an x64 Developer PowerShell or provide -VsInstallDir; no compiler will be installed automatically.' }
    if ($ReceiptPath) {
        $ReceiptPath=Physical-Path $ReceiptPath
        if (Test-Path -LiteralPath $ReceiptPath) { throw 'The receipt destination already exists; use a new filename.' }
        if (-not (Test-Path -LiteralPath (Split-Path -Parent $ReceiptPath) -PathType Container)) { throw 'The explicit receipt parent must already exist.' }
        $shouldWriteReceipt=$true
    }
    $record.status='PLAN_VALIDATED';$record.operation=$Operation;$record.profile=$Profile;$record.packages=$Package
    $record.vendor_from_checkout=$vendorFromCheckout;$record.openssl_from_checkout=$opensslFromCheckout
    $record.source=$source;$record.checkout_key=$checkoutKey;$record.manifest=File-Fact $manifest;$record.cargo_lock=File-Fact $lock
    $record.target=$target;$record.cargo_home=$cargoHome;$record.temp=$temporary;$record.vendor=$vendor;$record.online_allowed=[bool]$Online
    $record.openssl_header=File-Fact (Join-Path $native 'include/openssl/opensslv.h');$record.openssl_libraries=@(File-Fact (Join-Path $native 'lib/libssl.lib');File-Fact (Join-Path $native 'lib/libcrypto.lib'))
    $record.compiler_setup=$vcvars;$record.cargo_executable=$cargo;$record.rustc_executable=$rustc
    if ($PlanOnly) {
        $record.data_created=$false;$exitCode=0
    } else {
        foreach ($dir in @($target,$cargoHome,$temporary,$invocations)) { [void][IO.Directory]::CreateDirectory($dir) }
        $invocation=Join-Path $invocations ([DateTime]::UtcNow.ToString('yyyyMMddTHHmmssfffffff')+'-'+$PID)
        [void][IO.Directory]::CreateDirectory($invocation)
        if (-not $ReceiptPath) { $ReceiptPath=Join-Path $invocation 'BUILD_RECEIPT.json' }
        $shouldWriteReceipt=$true
        if ($vcvars) {
            $info=[Diagnostics.ProcessStartInfo]::new();$info.FileName=$env:ComSpec;$info.Arguments='/d /s /c ""'+$vcvars+'" >nul && set"'
            $info.UseShellExecute=$false;$info.CreateNoWindow=$true;$info.RedirectStandardOutput=$true;$info.RedirectStandardError=$true
            # Pin the decode of the vcvars64 output to UTF-8 as well; the
            # console default would be the local codepage.
            $info.StandardOutputEncoding=[Text.UTF8Encoding]::new($false)
            $info.StandardErrorEncoding=[Text.UTF8Encoding]::new($false)
            $process=[Diagnostics.Process]::Start($info);$stdoutTask=$process.StandardOutput.ReadToEndAsync();$stderrTask=$process.StandardError.ReadToEndAsync();$process.WaitForExit()
            $compilerEnvironment=$stdoutTask.GetAwaiter().GetResult();$compilerError=$stderrTask.GetAwaiter().GetResult()
            if ($process.ExitCode -ne 0) { throw "Compiler initialization failed (exit $($process.ExitCode))." }
            foreach ($line in $compilerEnvironment.Split("`n")) {
                if ($line -match '^(PATH|INCLUDE|LIB|LIBPATH|VCToolsInstallDir|WindowsSdkDir|WindowsSDKVersion|VSCMD_ARG_TGT_ARCH|VSCMD_ARG_HOST_ARCH)=(.*)$') { Set-BuildEnvironment $Matches[1] $Matches[2].TrimEnd("`r") }
            }
            $process.Dispose()
        }
        $compiler=Get-Command cl.exe -CommandType Application -ErrorAction SilentlyContinue
        if ($null -eq $compiler) { throw 'The initialized compiler is not available.' }
        Set-BuildEnvironment 'CARGO_HOME' $cargoHome;Set-BuildEnvironment 'CARGO_TARGET_DIR' $target
        Set-BuildEnvironment 'RUSTC' $rustc;Set-BuildEnvironment 'RUSTDOC' $rustdoc;Set-BuildEnvironment 'RUSTC_WRAPPER' $null;Set-BuildEnvironment 'RUSTC_WORKSPACE_WRAPPER' $null
        Set-BuildEnvironment 'RUSTFLAGS' '-C target-feature=+crt-static';Set-BuildEnvironment 'CARGO_ENCODED_RUSTFLAGS' $null;Set-BuildEnvironment 'CARGO_BUILD_TARGET' $null
        Set-BuildEnvironment 'OPENSSL_DIR' $native;Set-BuildEnvironment 'OPENSSL_STATIC' '1';Set-BuildEnvironment 'TEMP' $temporary;Set-BuildEnvironment 'TMP' $temporary
        Set-BuildEnvironment 'RUSTUP_AUTO_INSTALL' '0'
        foreach ($name in @('MIXTAPE_BUILT_SCANNER_SHA256','MIXTAPE_BUILT_SCANNER_MANIFEST_SHA256','MIXTAPE_BUILT_SCANNER_VERSION')) { Set-BuildEnvironment $name $null }
        $rustVersion=(& $rustc -vV | Out-String).Trim()
        if ($LASTEXITCODE -ne 0 -or $rustVersion -notmatch '(?m)^host: x86_64-pc-windows-msvc\r?$') { throw 'Use an already installed x64 MSVC Rust toolchain.' }
        $cargoVersion=(& $cargo --version | Out-String).Trim();if ($LASTEXITCODE -ne 0) { throw 'Cargo cannot run.' }
        $record.rust_version=$rustVersion;$record.cargo_version=$cargoVersion;$record.compiler=$compiler.Source
        $cargoArgs=@()
        if ($vendor) {
            $config=Join-Path $invocation 'cargo-config.toml';$vendorText=$vendor.Replace('\','/').Replace('"','\"')
            [IO.File]::WriteAllText($config,"[source.crates-io]`nreplace-with = `"huaidj-public-vendor`"`n[source.huaidj-public-vendor]`ndirectory = `"$vendorText`"`n",[Text.UTF8Encoding]::new($false))
            $cargoArgs+=@('--config',$config);$record.config=File-Fact $config
        }
        $configArgs=@($cargoArgs)
        $commonArgs=@('--manifest-path',$manifest,'--locked')
        if (-not $Online) { $commonArgs+='--offline' };if ($Profile -eq 'release') { $commonArgs+='--release' }
        $scannerBinding=$null
        $needsScannerBinding=$Operation -in @('Build','Test') -and (
            $Package -contains 'huaidj-dj-tools' -or $Package -contains 'huaidj-prepare-cli' -or $Package -contains 'huaidj-audio-prepare')
        if ($needsScannerBinding) {
            $bootstrapArgs=$configArgs+@('build')+$commonArgs
            foreach ($name in @($Package)+@('huaidj-audio-check-native') | Select-Object -Unique) { $bootstrapArgs+=@('-p',$name) }
            $bootstrapArgs+=@('--bin','HuaiDJAudioCheck')
            $bootstrap=Invoke-CargoCaptured $bootstrapArgs $invocation 'scanner-bootstrap'
            $record.scanner_bootstrap=$bootstrap
            if ($bootstrap.exit_code -ne 0) {
                $failure=[Exception]::new('The scanner bootstrap Cargo invocation failed.')
                $failure.Data['CargoExitCode']=$bootstrap.exit_code;throw $failure
            }
            $scannerBinding=Write-ScannerContract $invocation
            $record.scanner_manifest=$scannerBinding.manifest;$record.source_built_scanner=$scannerBinding.scanner
            $record.scanner_tools_manifest=File-Fact (Join-Path $source 'crates/audio-check-native/TOOLS_MANIFEST.json')
            Set-BuildEnvironment 'MIXTAPE_BUILT_SCANNER_SHA256' $scannerBinding.scanner.sha256
            Set-BuildEnvironment 'MIXTAPE_BUILT_SCANNER_MANIFEST_SHA256' $scannerBinding.manifest.sha256
            Set-BuildEnvironment 'MIXTAPE_BUILT_SCANNER_VERSION' $scannerBinding.version
            $record.scanner_binding='EXACT_COMPILE_TIME_PAIR'
        }
        $cargoArgs=$configArgs+@($Operation.ToLowerInvariant())+$commonArgs
        foreach ($name in $Package) { $cargoArgs+=@('-p',$name) }
        if ($LibraryOnly) { $cargoArgs+='--lib' } elseif ($Operation -eq 'Build') { $cargoArgs+='--bins' }
        $cargoResult=Invoke-CargoCaptured $cargoArgs $invocation 'cargo';$exitCode=$cargoResult.exit_code
        $record.status=if ($exitCode -eq 0) {'CARGO_SUCCEEDED'} else {'CARGO_FAILED'};$record.cargo_exit_code=$exitCode
        $record.arguments=$cargoArgs;$record.invocation=$invocation;$record.stdout_log=$cargoResult.stdout_log;$record.stderr_log=$cargoResult.stderr_log;$record.data_created=$true
        if ($scannerBinding -and (File-Fact $scannerBinding.scanner.path).sha256 -ne $scannerBinding.scanner.sha256) { throw 'The scanner changed after its compile-time binding; build evidence is not accepted.' }
        if ((File-Fact $manifest).sha256 -ne $record.manifest.sha256 -or (File-Fact $lock).sha256 -ne $record.cargo_lock.sha256) { throw 'Source manifest or lock changed during this invocation; build evidence is not accepted.' }
        $record.artifacts=@()
        if ($exitCode -eq 0 -and $Operation -eq 'Build' -and -not $LibraryOnly) {
            $names=@();if ($Package -contains 'huaidj-dj-tools') {$names+=@('HuaiDJAudioPrepare','HuaiDJLibraryOrganize','HuaiDJLibraryHealth','HuaiDJToolbox')};if ($Package -contains 'huaidj-prepare-cli') {$names+='HuaiDJPrepare'}
            if ($Package -contains 'huaidj-audio-check-native') { $names+='HuaiDJAudioCheck' }
            if ($Package -contains 'huaidj-style-classifier') { $names+='HuaiDJStyle' }
            if ($Package -contains 'huaidj-audio-check-native' -and -not $scannerBinding) {
                $scannerOnly=Write-ScannerContract $invocation
                $record.scanner_manifest=$scannerOnly.manifest
                $record.scanner_tools_manifest=File-Fact (Join-Path $source 'crates/audio-check-native/TOOLS_MANIFEST.json')
                $scannerBinding=$scannerOnly
            }
            $artifactDirectory=Join-Path $invocation 'artifacts';[void][IO.Directory]::CreateDirectory($artifactDirectory)
            foreach ($name in $names) {
                $builtPath=if ($name -eq 'HuaiDJAudioCheck' -and $scannerBinding) { $scannerBinding.scanner.path } else { Join-Path (Join-Path $target $Profile) ($name+'.exe') }
                $sourceArtifact=File-Fact $builtPath;$frozenPath=Join-Path $artifactDirectory ($name+'.exe')
                [IO.File]::Copy($builtPath,$frozenPath,$false);$frozen=File-Fact $frozenPath
                if ($frozen.sha256 -ne $sourceArtifact.sha256) { throw 'A frozen product artifact differs from its compiled output.' }
                $record.artifacts+=$frozen
            }
            $record.artifact_directory=$artifactDirectory
        }
    }
} catch {
    $record.status='INPUT_OR_BUILD_ERROR';$record.message=$_.Exception.Message;$exitCode=1
    if ($_.Exception.Data.Contains('CargoExitCode')) { $exitCode=[int]$_.Exception.Data['CargoExitCode'];$record.cargo_exit_code=$exitCode;$record.status='CARGO_FAILED' }
} finally {
    foreach ($name in $savedEnvironment.Keys) {
        if ($null -eq $savedEnvironment[$name]) { Remove-Item -LiteralPath ('Env:'+$name) -ErrorAction SilentlyContinue }
        else { [Environment]::SetEnvironmentVariable($name,[string]$savedEnvironment[$name],'Process') }
    }
}
$record.environment_restored=$true
if ($shouldWriteReceipt) {
    $record.receipt=$ReceiptPath
    try { Write-Receipt } catch { $record.status='RECEIPT_ERROR';$record.message=$_.Exception.Message;$exitCode=1 }
}
$outputEncodingBefore=[Console]::OutputEncoding
try {
    [Console]::OutputEncoding=[Text.UTF8Encoding]::new($false)
    [Console]::WriteLine(($record | ConvertTo-Json -Depth 12))
} finally { [Console]::OutputEncoding=$outputEncodingBefore }
exit $exitCode
