# Creates throwaway certificates for crates/update-signer/tests/signing.rs. They protect nothing.
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [string]$Folder
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 2.0

$password = 'throwaway'
New-Item -ItemType Directory -Path $Folder -Force | Out-Null
$Folder = (Resolve-Path -LiteralPath $Folder).Path

function Save-Certificate([string]$Name, $Request, [switch]$PublicOnly) {
    $now = [DateTimeOffset]::UtcNow
    $certificate = $Request.CreateSelfSigned($now.AddMinutes(-1), $now.AddDays(1))
    if ($PublicOnly) {
        $certificate = [Security.Cryptography.X509Certificates.X509Certificate2]::new($certificate.RawData)
    }
    $bytes = $certificate.Export([Security.Cryptography.X509Certificates.X509ContentType]::Pkcs12, $password)
    [IO.File]::WriteAllBytes((Join-Path $Folder $Name), $bytes)
}

function New-RsaRequest($Key) {
    return [Security.Cryptography.X509Certificates.CertificateRequest]::new('CN=Test', $Key,
        [Security.Cryptography.HashAlgorithmName]::SHA256, [Security.Cryptography.RSASignaturePadding]::Pkcs1)
}

$good = [Security.Cryptography.RSA]::Create(3072)
$weak = [Security.Cryptography.RSA]::Create(1024)
$elliptic = [Security.Cryptography.ECDsa]::Create([Security.Cryptography.ECCurve+NamedCurves]::nistP256)
Save-Certificate 'good.pfx' (New-RsaRequest $good)
Save-Certificate 'weak.pfx' (New-RsaRequest $weak)
Save-Certificate 'public-only.pfx' (New-RsaRequest $good) -PublicOnly
Save-Certificate 'elliptic.pfx' ([Security.Cryptography.X509Certificates.CertificateRequest]::new(
        'CN=Test', $elliptic, [Security.Cryptography.HashAlgorithmName]::SHA256))
[IO.File]::WriteAllText((Join-Path $Folder 'public-key.txt'),
    [Convert]::ToBase64String($good.ExportSubjectPublicKeyInfo()))
