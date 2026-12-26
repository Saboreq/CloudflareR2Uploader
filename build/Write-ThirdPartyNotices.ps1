# Lists the Rust packages that end up in CloudflareR2Uploader.exe, from Cargo itself.
#
#   Write-ThirdPartyNotices.ps1                 updates the table in THIRD-PARTY-NOTICES.md
#   Write-ThirdPartyNotices.ps1 -Check          fails if that table is out of date
#   Write-ThirdPartyNotices.ps1 -LicenseTexts <file>   writes the licence texts for the installer
[CmdletBinding(DefaultParameterSetName = 'Update')]
param(
    [Parameter(Mandatory, ParameterSetName = 'Check')]
    [switch]$Check,
    [Parameter(Mandatory, ParameterSetName = 'Texts')]
    [string]$LicenseTexts
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 2.0

$repositoryRoot = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$noticesPath = Join-Path $repositoryRoot 'THIRD-PARTY-NOTICES.md'
$target = 'x86_64-pc-windows-msvc'

function Invoke-Cargo([string[]]$Arguments) {
    # rust-toolchain.toml counts only inside the repository.
    Push-Location -LiteralPath $repositoryRoot
    try {
        $output = & cargo @Arguments
        if ($LASTEXITCODE -ne 0) { throw "cargo $($Arguments[0]) failed with exit code $LASTEXITCODE." }
        return $output
    }
    finally {
        Pop-Location
    }
}

function Get-ShippedPackage {
    $metadata = Invoke-Cargo @('metadata', '--locked', '--format-version', '1', '--filter-platform', $target) |
        ConvertFrom-Json -AsHashtable
    $known = @{}
    foreach ($package in $metadata.packages) { $known["$($package.name) $($package.version)"] = $package }

    # Build tools and procedural macros run while compiling and are not part of the program.
    $lines = Invoke-Cargo @(
        'tree', '--locked', '-p', 'uploader-app', '--target', $target,
        '-e', 'normal,no-proc-macro', '--prefix', 'none', '--no-dedupe', '-f', '{p}')
    $names = [System.Collections.Generic.SortedSet[string]]::new([StringComparer]::Ordinal)
    foreach ($line in $lines) {
        if ($line -match '^(?<name>\S+) v(?<version>\S+)') { $null = $names.Add("$($Matches.name) $($Matches.version)") }
    }
    foreach ($name in $names) {
        # Packages without a source are our own.
        if ($known[$name].source) { $known[$name] }
    }
}

function Get-NoticeTable($Packages) {
    '| Crate | Version | Licence | Project |'
    '| --- | --- | --- | --- |'
    foreach ($package in $Packages) {
        $license = $package.license
        if (-not $license) { throw "$($package.name) states no licence. Look it up before shipping it." }
        $project = if ($package.repository) { $package.repository } else { "https://crates.io/crates/$($package.name)" }
        "| $($package.name) | $($package.version) | $license | $project |"
    }
}

function Get-LicenseFile($Package) {
    $folder = Split-Path -Parent $Package.manifest_path
    $folders = @($folder, (Join-Path $folder 'LICENSES')) | Where-Object { Test-Path -LiteralPath $_ -PathType Container }
    Get-ChildItem -LiteralPath $folders -File |
        Where-Object {
            $_.Directory.Name -ceq 'LICENSES' -or
            $_.Name -match '^(LICEN[SC]E|COPYING|COPYRIGHT|NOTICE|UNLICENSE)([-_.].*)?$'
        } |
        # Slint offers three licences. This project uses the royalty-free one.
        Where-Object { $_.Name -notin 'GPL-3.0-only.txt', 'LicenseRef-Slint-Software-3.0.md' } |
        Sort-Object Name
}

function Write-LicenseText($Packages, [string]$Path) {
    # Many packages share the same text, so every text appears once with its packages above it.
    $owners = [ordered]@{}
    $without = [System.Collections.Generic.List[string]]::new()
    foreach ($package in $Packages) {
        $label = "$($package.name) $($package.version)"
        $files = @(Get-LicenseFile $package)
        if ($files.Count -eq 0) { $without.Add("$label ($($package.license)) $($package.repository)") }
        foreach ($file in $files) {
            $text = [System.IO.File]::ReadAllText($file.FullName).Replace("`r`n", "`n").Trim()
            if (-not $owners.Contains($text)) { $owners[$text] = [System.Collections.Generic.List[string]]::new() }
            if (-not $owners[$text].Contains($label)) { $owners[$text].Add($label) }
        }
    }

    $rule = '=' * 78
    $builder = [System.Text.StringBuilder]::new()
    $null = $builder.Append("Licences of the Rust packages in Cloudflare R2 Uploader`n`n")
    if ($without.Count -gt 0) {
        $null = $builder.Append("These packages contain no licence file. Their licence is the one they state;`nits text appears below with other packages:`n`n")
        foreach ($line in $without) { $null = $builder.Append("  $line`n") }
        $null = $builder.Append("`n")
    }
    foreach ($entry in $owners.GetEnumerator()) {
        $null = $builder.Append("$rule`n$($entry.Value -join ', ')`n$rule`n`n$($entry.Key)`n`n")
    }
    $folder = Split-Path -Parent ([System.IO.Path]::GetFullPath($Path))
    [System.IO.Directory]::CreateDirectory($folder) | Out-Null
    [System.IO.File]::WriteAllText($Path, $builder.ToString(), [System.Text.UTF8Encoding]::new($false))
}

$packages = @(Get-ShippedPackage)
if ($packages.Count -eq 0) { throw 'Cargo listed no packages.' }

if ($LicenseTexts) {
    Write-LicenseText $packages $LicenseTexts
    Write-Host "Wrote the licences of $($packages.Count) packages to $LicenseTexts"
    return
}

$begin = '<!-- begin: written by build/Write-ThirdPartyNotices.ps1 -->'
$end = '<!-- end -->'
$current = [System.IO.File]::ReadAllText($noticesPath).Replace("`r`n", "`n")
$from = $current.IndexOf($begin, [StringComparison]::Ordinal)
$to = $current.IndexOf($end, [StringComparison]::Ordinal)
if ($from -lt 0 -or $to -lt $from) { throw 'THIRD-PARTY-NOTICES.md has lost its markers.' }
$table = (Get-NoticeTable $packages) -join "`n"
$updated = $current.Substring(0, $from) + "$begin`n$table`n" + $current.Substring($to)

if ($Check) {
    if ($updated -cne $current) { throw 'THIRD-PARTY-NOTICES.md is out of date. Run build/Write-ThirdPartyNotices.ps1.' }
    Write-Host "THIRD-PARTY-NOTICES.md lists all $($packages.Count) packages."
    return
}
[System.IO.File]::WriteAllText($noticesPath, $updated, [System.Text.UTF8Encoding]::new($false))
Write-Host "THIRD-PARTY-NOTICES.md lists $($packages.Count) packages."
