[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$InputApk,
    [Parameter(Mandatory)][string]$OutputApk,
    [Parameter(Mandatory)][string]$ApkSignerJar
)

$ErrorActionPreference = 'Stop'
$inputPath = (Resolve-Path -LiteralPath $InputApk).Path
$signerPath = (Resolve-Path -LiteralPath $ApkSignerJar).Path
$outputPath = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputApk)
if ($inputPath -eq $outputPath) { throw 'Use a separate output path for the signed APK.' }
if (-not $env:LOCALAPPDATA) { throw 'The current Windows user has no Local AppData folder.' }

# Keep the signing key and its Windows-protected password outside the checkout.
$signingDirectory = Join-Path $env:LOCALAPPDATA 'SlateTabletSigning'
$keyPath = Join-Path $signingDirectory 'slate-tablet.p12'
$passwordPath = Join-Path $signingDirectory 'password.dpapi'
$hasKey = Test-Path -LiteralPath $keyPath -PathType Leaf
$hasPassword = Test-Path -LiteralPath $passwordPath -PathType Leaf
if ($hasKey -ne $hasPassword) {
    throw 'Slate Tablet signing files are incomplete. Recover the existing key and password before signing an update.'
}

$oldPassword = [Environment]::GetEnvironmentVariable('SLATE_APK_SIGNING_PASSWORD', 'Process')
try {
    if ($hasKey) {
        $password = Get-Content -LiteralPath $passwordPath -Raw | ConvertTo-SecureString
        $pointer = [Runtime.InteropServices.Marshal]::SecureStringToGlobalAllocUnicode($password)
        try {
            $env:SLATE_APK_SIGNING_PASSWORD = [Runtime.InteropServices.Marshal]::PtrToStringUni($pointer)
        } finally {
            [Runtime.InteropServices.Marshal]::ZeroFreeGlobalAllocUnicode($pointer)
            $password.Dispose()
        }
    } else {
        New-Item -ItemType Directory -Force -Path $signingDirectory | Out-Null
        $random = New-Object byte[] 32
        $rng = [Security.Cryptography.RandomNumberGenerator]::Create()
        try {
            $rng.GetBytes($random)
            $env:SLATE_APK_SIGNING_PASSWORD = [Convert]::ToBase64String($random)
        } finally {
            [Array]::Clear($random, 0, $random.Length)
            $rng.Dispose()
        }
        ConvertTo-SecureString $env:SLATE_APK_SIGNING_PASSWORD -AsPlainText -Force |
            ConvertFrom-SecureString | Set-Content -LiteralPath $passwordPath -NoNewline
        & keytool -genkeypair -storetype PKCS12 -keystore $keyPath -alias slate-tablet `
            -storepass:env SLATE_APK_SIGNING_PASSWORD -keypass:env SLATE_APK_SIGNING_PASSWORD `
            -keyalg RSA -keysize 3072 `
            -validity 12000 -dname 'CN=Slate Tablet'
        if ($LASTEXITCODE -ne 0) { throw 'Could not create the Slate Tablet signing key.' }
    }

    & java -jar $signerPath sign --ks $keyPath --ks-key-alias slate-tablet `
        --ks-pass env:SLATE_APK_SIGNING_PASSWORD --v4-signing-enabled false --out $outputPath $inputPath
    if ($LASTEXITCODE -ne 0) { throw 'Could not sign the Slate Tablet APK.' }
    & java -jar $signerPath verify --print-certs $outputPath
    if ($LASTEXITCODE -ne 0) { throw 'The signed Slate Tablet APK did not verify.' }
} finally {
    [Environment]::SetEnvironmentVariable('SLATE_APK_SIGNING_PASSWORD', $oldPassword, 'Process')
}
