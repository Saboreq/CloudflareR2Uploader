[CmdletBinding()]
param(
    [switch]$SkipTests,
    # The version comes from Cargo.toml. A given one has to be the same.
    [string]$Version,
    [string]$OutputDirectory = 'dist',
    [string]$UpdateBaseUrl = $env:CLOUDFLARE_R2_UPDATER_BASE_URL,
    [string]$UpdateManifestPublicKey = $env:CLOUDFLARE_R2_UPDATER_MANIFEST_PUBLIC_KEY,
    [switch]$RequireSignedUpdate,
    [string]$UpdatePrefix = 'cloudflare-r2-uploader',
    [string]$InnoSetupCompiler = $env:INNO_SETUP_COMPILER,
    [switch]$KeepStaging
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 2.0
. (Join-Path $PSScriptRoot 'InnoSetupRegistration.ps1')
. (Join-Path $PSScriptRoot 'CargoBuild.ps1')
. (Join-Path $PSScriptRoot 'PeImports.ps1')

$repositoryRoot = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$cargoManifest = Join-Path $repositoryRoot 'Cargo.toml'
$cargoVersion = if ((Get-Content -Raw -LiteralPath $cargoManifest) -match '(?ms)^\[workspace\.package\]\s*?^version = "(?<version>[^"]+)"') { $Matches.version }
if (-not $cargoVersion) { throw 'Cargo.toml has no [workspace.package] version.' }
if (-not $PSBoundParameters.ContainsKey('Version')) { $Version = $cargoVersion }

$resolvedOutput = if ([System.IO.Path]::IsPathRooted($OutputDirectory)) { [System.IO.Path]::GetFullPath($OutputDirectory) } else { [System.IO.Path]::GetFullPath((Join-Path $repositoryRoot $OutputDirectory)) }
$stagingRoot = Join-Path $repositoryRoot 'artifacts\release'
$packageName = "CloudflareR2Uploader-v$Version"
$stagingDirectory = Join-Path $stagingRoot ($packageName + '-payload')
$installerPath = Join-Path $resolvedOutput ($packageName + '-Setup.exe')
$installerScript = Join-Path $repositoryRoot 'installer\CloudflareR2Uploader.iss'

$publishableSemanticVersionPattern = '^(?<major>0|[1-9][0-9]*)\.(?<minor>0|[1-9][0-9]*)\.(?<patch>0|[1-9][0-9]*)(?:-(?:(?:0|[1-9][0-9]*|[0-9A-Za-z-]*[A-Za-z-][0-9A-Za-z-]*)(?:\.(?:0|[1-9][0-9]*|[0-9A-Za-z-]*[A-Za-z-][0-9A-Za-z-]*))*))?(?![\s\S])'
if ($Version.Length -gt 128 -or $Version -notmatch $publishableSemanticVersionPattern) {
    throw "Version '$Version' is not supported. Use SemVer such as 1.2.3 or 1.2.3-beta.1."
}
$versionMajor = [uint16]0
$versionMinor = [uint16]0
$versionPatch = [uint16]0
if (-not [uint16]::TryParse($Matches.major, [Globalization.NumberStyles]::None, [Globalization.CultureInfo]::InvariantCulture, [ref]$versionMajor) -or
    -not [uint16]::TryParse($Matches.minor, [Globalization.NumberStyles]::None, [Globalization.CultureInfo]::InvariantCulture, [ref]$versionMinor) -or
    -not [uint16]::TryParse($Matches.patch, [Globalization.NumberStyles]::None, [Globalization.CultureInfo]::InvariantCulture, [ref]$versionPatch)) {
    throw "Version '$Version' cannot be represented by Windows file-version metadata."
}
$numericVersion = '{0}.{1}.{2}.0' -f $versionMajor, $versionMinor, $versionPatch

$hasUpdateUrl = -not [string]::IsNullOrWhiteSpace($UpdateBaseUrl)
$hasUpdateKey = -not [string]::IsNullOrWhiteSpace($UpdateManifestPublicKey)
if ($RequireSignedUpdate -and -not ($hasUpdateUrl -and $hasUpdateKey)) {
    throw 'A signed update URL and public key are required for this release build.'
}
if ($hasUpdateUrl -ne $hasUpdateKey) {
    throw 'UpdateBaseUrl and UpdateManifestPublicKey must be supplied together.'
}

if ($hasUpdateUrl) {
    $parsedUpdateBase = $null
    if (-not [Uri]::TryCreate($UpdateBaseUrl.Trim(), [UriKind]::Absolute, [ref]$parsedUpdateBase) -or $parsedUpdateBase.Scheme -ne 'https' -or -not [string]::IsNullOrEmpty($parsedUpdateBase.UserInfo) -or -not [string]::IsNullOrEmpty($parsedUpdateBase.Query) -or -not [string]::IsNullOrEmpty($parsedUpdateBase.Fragment)) {
        throw 'UpdateBaseUrl must be an absolute HTTPS URL without embedded credentials, a query, or a fragment.'
    }
    $UpdateBaseUrl = $parsedUpdateBase.AbsoluteUri.TrimEnd('/')
}
if ($UpdatePrefix -notmatch '^[0-9A-Za-z][0-9A-Za-z._/-]*$' -or $UpdatePrefix.Contains('..')) { throw 'UpdatePrefix contains unsupported path characters.' }
$UpdatePrefix = $UpdatePrefix.Trim('/')

$requiredInnoSetupVersion = '6.7.1'
$InnoSetupCompiler = Resolve-InnoSetupCompilerRegistration `
    -RequestedCompiler $InnoSetupCompiler `
    -RequiredVersion $requiredInnoSetupVersion

# The program shows the version from Cargo.toml and compares it with the update manifest.
if ($Version -cne $cargoVersion) { throw "Version '$Version' differs from version '$cargoVersion' in Cargo.toml." }

$cargo = @(Get-Command cargo -CommandType Application -ErrorAction Stop)[0]

if ($hasUpdateUrl) {
    $signer = Build-UpdateSigner -RepositoryRoot $repositoryRoot -Cargo $cargo.Source
    $null = & $signer 'validate-public-key' '--public-key' $UpdateManifestPublicKey 2>&1
    if ($LASTEXITCODE -ne 0) {
        throw 'UpdateManifestPublicKey must be a canonical RSA SubjectPublicKeyInfo of at least 2048 bits.'
    }
}

# Every repository file the package needs is checked before anything is built, so a missing
# input fails in a second with an actionable message instead of surfacing as a raw
# Copy-Item error several minutes into the run.
$interLicense = 'src\CloudflareR2Uploader.Wpf\Resources\Fonts\Inter-LICENSE.txt'
$requiredInputs = @(
    'Cargo.lock',
    'LICENSE',
    'THIRD-PARTY-NOTICES.md',
    'installer\CloudflareR2Uploader.iss',
    'installer\app.ico',
    $interLicense
)
$missingInputs = @($requiredInputs | Where-Object { -not (Test-Path -LiteralPath (Join-Path $repositoryRoot $_) -PathType Leaf) })
if ($missingInputs.Count -gt 0) {
    throw ("These files are required to build the package but are missing from the repository: " +
        ($missingInputs -join ', ') +
        ". Restore them (git checkout -- <path>) and run this script again.")
}

try {
    Push-Location -LiteralPath $repositoryRoot
    try {
        & (Join-Path $PSScriptRoot 'Write-ThirdPartyNotices.ps1') -Check
        if (-not $SkipTests) {
            & $cargo.Source test --workspace --locked
            if ($LASTEXITCODE -ne 0) { throw "The tests failed with exit code $LASTEXITCODE." }
        }
        $sysroot = & rustc --print sysroot
        if ($LASTEXITCODE -ne 0) { throw 'rustc could not name its folder.' }
    }
    finally {
        Pop-Location
    }

    $program = Build-CargoProgram -RepositoryRoot $repositoryRoot -Cargo $cargo.Source `
        -Arguments @('-p', 'uploader-app', '--bin', 'CloudflareR2Uploader')
    Assert-StaticCRuntime -Path $program
    # Only the separate test program knows this name. It must never reach a user.
    if ([System.IO.File]::ReadAllText($program, [System.Text.Encoding]::Latin1).Contains('R2_TEST_DATA', [StringComparison]::Ordinal)) {
        throw 'This is the test program, not the normal one.'
    }

    if (Test-Path -LiteralPath $stagingDirectory) { Remove-Item -LiteralPath $stagingDirectory -Recurse -Force }
    $licenses = Join-Path $stagingDirectory 'licenses'
    New-Item -ItemType Directory -Path $licenses -Force | Out-Null
    Copy-Item -LiteralPath $program -Destination (Join-Path $stagingDirectory 'CloudflareR2Uploader.exe')
    Copy-Item -LiteralPath (Join-Path $repositoryRoot 'LICENSE') -Destination $stagingDirectory
    Copy-Item -LiteralPath (Join-Path $repositoryRoot 'THIRD-PARTY-NOTICES.md') -Destination $stagingDirectory
    Copy-Item -LiteralPath (Join-Path $repositoryRoot $interLicense) -Destination $licenses
    Copy-Item -LiteralPath (Join-Path $sysroot 'share/doc/rust/COPYRIGHT-library.html') -Destination (Join-Path $licenses 'Rust-standard-library.html')
    & (Join-Path $PSScriptRoot 'Write-ThirdPartyNotices.ps1') -LicenseTexts (Join-Path $licenses 'Rust-packages.txt')

    if ($hasUpdateUrl) {
        $manifestUrl = $UpdateBaseUrl + '/' + $UpdatePrefix + '/manifest.json'
        $source = [ordered]@{
            manifestUrl = $manifestUrl
            manifestPublicKey = $UpdateManifestPublicKey
        } | ConvertTo-Json
        [System.IO.File]::WriteAllText((Join-Path $stagingDirectory 'update-source.json'), $source + "`r`n", [System.Text.UTF8Encoding]::new($false))
        Write-Host "Update channel: $manifestUrl"
    } else {
        Write-Warning 'No update URL/public-key pair was supplied. This build will not perform automatic checks.'
    }

    # Exactly these files are installed. Anything else is a mistake.
    $expected = @(
        'CloudflareR2Uploader.exe',
        'LICENSE',
        'THIRD-PARTY-NOTICES.md',
        'licenses\Inter-LICENSE.txt',
        'licenses\Rust-packages.txt',
        'licenses\Rust-standard-library.html'
    )
    if ($hasUpdateUrl) { $expected += 'update-source.json' }
    $actual = @(Get-ChildItem -LiteralPath $stagingDirectory -Recurse -File | ForEach-Object { [System.IO.Path]::GetRelativePath($stagingDirectory, $_.FullName).Replace('/', '\') })
    $difference = @(Compare-Object ($expected | Sort-Object) ($actual | Sort-Object) -CaseSensitive)
    if ($difference.Count -gt 0) { throw "The installer payload is wrong: $(($difference | ForEach-Object { $_.SideIndicator + ' ' + $_.InputObject }) -join ', ')" }

    Add-Type -AssemblyName System.Drawing
    $applicationExecutable = Join-Path $stagingDirectory 'CloudflareR2Uploader.exe'
    $applicationIcon = [System.Drawing.Icon]::ExtractAssociatedIcon($applicationExecutable)
    if ($null -eq $applicationIcon) { throw 'Windows could not extract the embedded application icon.' }
    $applicationIcon.Dispose()
    $applicationInfo = [System.Diagnostics.FileVersionInfo]::GetVersionInfo($applicationExecutable)
    if ($applicationInfo.ProductName -cne 'Cloudflare R2 Uploader' -or
        $applicationInfo.ProductVersion -cne $Version -or
        $applicationInfo.FileMajorPart -ne $versionMajor -or
        $applicationInfo.FileMinorPart -ne $versionMinor -or
        $applicationInfo.FileBuildPart -ne $versionPatch) {
        throw "The program states the wrong product or version: $($applicationInfo.ProductName) $($applicationInfo.ProductVersion)."
    }

    if (-not (Test-Path -LiteralPath $resolvedOutput)) { New-Item -ItemType Directory -Path $resolvedOutput | Out-Null }
    Get-ChildItem -LiteralPath $resolvedOutput -File | Where-Object {
        $_.Name -like 'CloudflareR2Uploader-v*-Setup.exe' -or
        $_.Name -like 'CloudflareR2Uploader-v*-win.zip' -or
        $_.Name -like 'CloudflareR2Uploader-v*-win.zip.sha256'
    } | Remove-Item -Force
    $outputBaseFilename = [System.IO.Path]::GetFileNameWithoutExtension($installerPath)
    & $InnoSetupCompiler "/DAppVersion=$Version" "/DNumericVersion=$numericVersion" "/DPayloadDir=$stagingDirectory" "/DOutputDir=$resolvedOutput" "/DOutputBaseFilename=$outputBaseFilename" "/DRepositoryRoot=$repositoryRoot" $installerScript
    if ($LASTEXITCODE -ne 0) { throw "Inno Setup failed with exit code $LASTEXITCODE." }
    if (-not (Test-Path -LiteralPath $installerPath -PathType Leaf)) { throw 'Inno Setup did not produce the expected installer executable.' }

    $installerIcon = [System.Drawing.Icon]::ExtractAssociatedIcon($installerPath)
    if ($null -eq $installerIcon) { throw 'Windows could not extract the embedded installer icon.' }
    $installerIcon.Dispose()
    $versionInfo = [System.Diagnostics.FileVersionInfo]::GetVersionInfo($installerPath)
    if ($versionInfo.ProductName.Trim() -ne 'Cloudflare R2 Uploader' -or
        $versionInfo.FileDescription.Trim() -ne 'Cloudflare R2 Uploader Setup' -or
        $versionInfo.FileMajorPart -ne $versionMajor -or
        $versionInfo.FileMinorPart -ne $versionMinor -or
        $versionInfo.FileBuildPart -ne $versionPatch -or
        $versionInfo.FilePrivatePart -ne 0) {
        throw ('The generated EXE does not contain the expected Inno Setup release metadata. ' +
            'Actual numeric file version: {0}.{1}.{2}.{3}.' -f
            $versionInfo.FileMajorPart,
            $versionInfo.FileMinorPart,
            $versionInfo.FileBuildPart,
            $versionInfo.FilePrivatePart)
    }

    $releaseFiles = @(Get-ChildItem -LiteralPath $resolvedOutput -File | Where-Object { $_.Name -like 'CloudflareR2Uploader-v*' })
    if ($releaseFiles.Count -ne 1 -or $releaseFiles[0].Extension -ne '.exe') { throw 'The release output must contain exactly one versioned installer EXE.' }
    $hash = (Get-FileHash -LiteralPath $installerPath -Algorithm SHA256).Hash.ToLowerInvariant()
    Write-Host ('Release installer: {0} ({1:N0} bytes)' -f $installerPath, (Get-Item -LiteralPath $installerPath).Length)
    Write-Host ('SHA-256: {0}' -f $hash)
}
finally {
    if (-not $KeepStaging) {
        if (Test-Path -LiteralPath $stagingDirectory) { Remove-Item -LiteralPath $stagingDirectory -Recurse -Force }
    }
}
