# Baut die Setup-Datei fuer ein GitHub-Release nach target\release.
# Sie braucht keine Visual-C++-Laufzeit und enthaelt keine Pfade des Rechners,
# auf dem sie gebaut wurde.
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
Set-Location $root

# Die EXE enthaelt die Lizenztexte aller Bibliotheken.
& "$PSScriptRoot\licenses.ps1"

$home1 = $env:USERPROFILE
$home2 = $home1.Replace('\', '/')
$flags = @(
    '-Ctarget-feature=+crt-static',
    "--remap-path-prefix=$root=ferrosharp",
    "--remap-path-prefix=$home1=home",
    "--remap-path-prefix=$home2=home"
)
$before = $env:CARGO_ENCODED_RUSTFLAGS
try {
    # Im Unterschied zu RUSTFLAGS sind hier Leerzeichen in Pfaden erlaubt.
    $env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]0x1f
    cargo build --release --locked
    if ($LASTEXITCODE -ne 0) { throw 'Der Build ist fehlgeschlagen.' }
} finally {
    $env:CARGO_ENCODED_RUSTFLAGS = $before
}

$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }
$setup = Join-Path $target 'release\ferrosharp-setup.exe'
Copy-Item (Join-Path $target 'release\ferrosharp.exe') $setup -Force

$text = [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes((Resolve-Path $setup)))
$wide = [Text.Encoding]::Unicode.GetString([IO.File]::ReadAllBytes((Resolve-Path $setup)))
foreach ($private in "\Users\$env:USERNAME", "/Users/$env:USERNAME") {
    if ($text.Contains($private) -or $wide.Contains($private)) {
        throw "Die Setup-Datei enthaelt den Pfad $private."
    }
}
Get-Item $setup | Select-Object FullName, Length, @{ n = 'Version'; e = { $_.VersionInfo.ProductVersion } }
"SHA-256: $((Get-FileHash $setup).Hash.ToLower())"
