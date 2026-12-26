#requires -Version 7.4
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+$')][string]$Version,
    [Parameter(Mandatory)][int]$AndroidCode,
    [Parameter(Mandatory)][string]$Notes,
    [Parameter(Mandatory)][string]$Folder
)

$ErrorActionPreference = 'Stop'
$directory = (Resolve-Path -LiteralPath $Folder).Path
$root = Split-Path -Parent $PSScriptRoot
function Get-ReleaseItem([string]$Name) {
    $path = Join-Path $directory $Name
    $hash = Get-FileHash -LiteralPath $path -Algorithm SHA256
    [ordered]@{name=$Name; size=(Get-Item -LiteralPath $path).Length; sha256=$hash.Hash.ToLowerInvariant()}
}
$manifest = [ordered]@{
    version=$Version
    androidCode=$AndroidCode
    notes=$Notes
    windows=(Get-ReleaseItem "Slate-Windows-$Version.exe")
    android=(Get-ReleaseItem "Slate-Android-$Version.apk")
}
$bytes = [Text.Encoding]::UTF8.GetBytes(($manifest | ConvertTo-Json -Compress -Depth 3))
if ($bytes.Length -gt 32768) { throw 'Update description too long.' }
$path = Join-Path $env:LOCALAPPDATA 'SlateTabletSigning/update-signing-v1.dpapi'
$private = [Security.Cryptography.ProtectedData]::Unprotect([IO.File]::ReadAllBytes($path), $null, 'CurrentUser')
$rsa = [Security.Cryptography.RSA]::Create()
try {
    $offset = 0
    $rsa.ImportPkcs8PrivateKey($private,[ref]$offset)
    $win = [IO.File]::ReadAllBytes((Join-Path $root 'apps/windows/src/native/update-public.der'))
    $android = [IO.File]::ReadAllText((Join-Path $root 'apps/android/app/src/main/res/raw/update_public.txt')).Trim()
    if ([Convert]::ToBase64String($win) -cne [Convert]::ToBase64String($rsa.ExportRSAPublicKey()) -or
        $android -cne [Convert]::ToBase64String($rsa.ExportSubjectPublicKeyInfo())) {
        throw 'Signing key differs from the keys trusted by the applications.'
    }
    $hash = [System.Security.Cryptography.HashAlgorithmName]::SHA256
    $padding = [System.Security.Cryptography.RSASignaturePadding]::Pkcs1
    $signature = $rsa.SignData($bytes, $hash, $padding)
    if (!$rsa.VerifyData($bytes, $signature, $hash, $padding)) { throw 'Signature verification failed.' }
    [IO.File]::WriteAllBytes((Join-Path $directory 'slate-update.json'),$bytes)
    [IO.File]::WriteAllBytes((Join-Path $directory 'slate-update.sig'),$signature)
} finally {
    [Array]::Clear($private,0,$private.Length)
    $rsa.Dispose()
}
