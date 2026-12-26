#requires -Version 7.4
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
if (!$IsWindows -or !$env:USERPROFILE) { throw 'Build this release on Windows.' }
$root = Split-Path -Parent $PSScriptRoot
$source = Get-Content -LiteralPath (Join-Path $root 'apps/windows/src/native/updates.rs') -Raw
if ($source -notmatch 'const VERSION: &str = "(\d+\.\d+\.\d+)";') {
    throw 'Could not identify the Slate Windows release version.'
}
$version = $Matches[1]
$previous = $env:CARGO_ENCODED_RUSTFLAGS
Push-Location -LiteralPath $root
try {
    # Rust records paths to libraries in diagnostic strings even in optimized
    # executables. Put the more specific mapping last and support spaces.
    $paths = @($env:USERPROFILE, $root)
    $flags = foreach ($path in $paths) {
        $alias = if ($path -eq $root) { '/slate' } else { '/user' }
        "--remap-path-prefix=$path=$alias"
        "--remap-path-prefix=$($path.Replace('\','/'))=$alias"
    }
    $env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]31
    cargo build --quiet --locked --release -p slate-windows --target-dir target/windows-public
    if ($LASTEXITCODE) { throw 'Windows build failed.' }

    # Compare embedded UTF-8 and UTF-16LE paths, including unaligned strings.
    $bytes = [IO.File]::ReadAllBytes((Join-Path $root 'target/windows-public/release/Slate.exe'))
    $raw = [Text.Encoding]::Latin1.GetString($bytes)
    foreach ($path in $paths) {
        foreach ($form in @($path, $path.Replace('\','/'))) {
            foreach ($encoding in @([Text.Encoding]::UTF8, [Text.Encoding]::Unicode)) {
                $pattern = [Text.Encoding]::Latin1.GetString($encoding.GetBytes($form))
                if ($raw.Contains($pattern, [StringComparison]::OrdinalIgnoreCase)) {
                    throw 'Windows release still contains a private build path.'
                }
            }
        }
    }
    $folder = Join-Path $root "target/releases/$version"
    [IO.Directory]::CreateDirectory($folder) | Out-Null
    $output = Join-Path $folder "Slate-Windows-$version.exe"
    [IO.File]::WriteAllBytes($output, $bytes)
    Write-Output "Slate-Windows-$version.exe   SHA-256 $((Get-FileHash -LiteralPath $output).Hash)"
} finally {
    $env:CARGO_ENCODED_RUSTFLAGS = $previous
    Pop-Location
}
