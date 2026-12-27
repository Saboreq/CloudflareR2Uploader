# Builds one program in release mode and returns the path Cargo reports for it.
# Cargo looks for .cargo/config.toml (static C runtime) and rust-toolchain.toml from the current folder
# upwards, not from the package, so this has to run in the repository.
function Build-CargoProgram {
    [CmdletBinding()]
    [OutputType([string])]
    param(
        [Parameter(Mandatory)][string]$RepositoryRoot,
        [Parameter(Mandatory)][string]$Cargo,
        [Parameter(Mandatory)][string[]]$Arguments
    )

    Push-Location -LiteralPath $RepositoryRoot
    try {
        $messages = & $Cargo build --release --locked --message-format=json-render-diagnostics @Arguments
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed with exit code $LASTEXITCODE." }
    }
    finally {
        Pop-Location
    }

    $programs = @(foreach ($message in $messages) {
        $artifact = $message | ConvertFrom-Json -AsHashtable
        if ($artifact.reason -ceq 'compiler-artifact' -and $artifact.executable) { $artifact.executable }
    })
    if ($programs.Count -ne 1 -or -not (Test-Path -LiteralPath $programs[0] -PathType Leaf)) {
        throw 'Cargo did not report exactly one program.'
    }
    return $programs[0]
}

# The tool that signs and checks update manifests.
function Build-UpdateSigner {
    [CmdletBinding()]
    [OutputType([string])]
    param(
        [Parameter(Mandatory)][string]$RepositoryRoot,
        [Parameter(Mandatory)][string]$Cargo
    )

    return Build-CargoProgram -RepositoryRoot $RepositoryRoot -Cargo $Cargo `
        -Arguments @('--manifest-path', (Join-Path $RepositoryRoot 'crates\update-signer\Cargo.toml'), '--bins')
}
