# Schreibt THIRD-PARTY-LICENSES.txt neu: alle Bibliotheken und Schriften, die in
# der EXE stecken, mit ihren Lizenztexten. Noetig nach jeder Aenderung an den
# Abhaengigkeiten, ein Test erinnert daran.
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
Set-Location $root
[Console]::OutputEncoding = [Text.Encoding]::UTF8

# Andere Lizenzen muss sich erst ein Mensch ansehen.
$allowed = '0BSD', 'Apache-2.0', 'BSD-2-Clause', 'BSD-3-Clause', 'BSL-1.0', 'ISC', 'MIT',
    'OFL-1.1', 'Ubuntu-font-1.0', 'Unicode-3.0', 'Unlicense', 'Zlib'
$target = 'x86_64-pc-windows-msvc'

function Read-License($path) {
    [IO.File]::ReadAllText($path, [Text.Encoding]::UTF8).Replace("`r`n", "`n").Trim("`n", ' ', [char]0xFEFF)
}

$tree = cargo tree --locked --target $target -e 'normal,no-proc-macro' --prefix none -f '{p}'
if ($LASTEXITCODE -ne 0) { throw 'cargo tree ist fehlgeschlagen.' }
$used = @{}
$tree | ForEach-Object { $parts = $_ -split ' '; if ($parts.Count -ge 2) { $used["$($parts[0]) $($parts[1].TrimStart('v'))"] = $true } }
$json = (cargo metadata --format-version 1 --locked --filter-platform $target) -join ''
if ($LASTEXITCODE -ne 0) { throw 'cargo metadata ist fehlgeschlagen.' }
$packages = ($json | ConvertFrom-Json).packages |
    Where-Object { $_.name -ne 'ferrosharp' -and $used["$($_.name) $($_.version)"] } |
    Sort-Object name, version

$found = @{}
foreach ($p in $packages) {
    $ids = $p.license -split '[()/ ]+' | Where-Object { $_ -and $_ -notin 'AND', 'OR' }
    # Bei einer Auswahl genuegt eine erlaubte Lizenz, sonst zaehlt jede.
    $unknown = @($ids | Where-Object { $_ -notin $allowed })
    $choice = $p.license -notmatch ' AND ' -and @($ids | Where-Object { $_ -in $allowed }).Count -gt 0
    if (-not $p.license -or ($unknown.Count -gt 0 -and -not $choice)) {
        throw "Bitte die Lizenz von $($p.name) pruefen: $($p.license)"
    }
    $dir = Split-Path $p.manifest_path
    $files = @(Get-ChildItem $dir -File | Where-Object { $_.Name -match '^(licen[sc]e|copying|copyright|notice|unlicense)' -and $_.Name -notmatch 'GPL' })
    $mit = @($files | Where-Object { $_.Name -match 'MIT' })
    if ($p.license -notmatch ' AND ' -and $mit.Count -gt 0) { $files = $mit + @($files | Where-Object { $_.Name -match '^notice' }) }
    if ($p.name -eq 'epaint_default_fonts') { $files += Get-ChildItem "$dir\fonts\*.txt" }
    $found["$($p.name) $($p.version)"] = @($files | ForEach-Object { Read-License $_.FullName })
}
$all = $found.Values | ForEach-Object { $_ }
$apache = $all | Where-Object { $_ -match '^\s*Apache License\s+Version 2\.0' } | Sort-Object Length -Descending | Select-Object -First 1
$boost = $all | Where-Object { $_ -match '^\s*Boost Software License' } | Select-Object -First 1
if (-not $apache -or -not $boost) { throw 'Ein Standardtext fehlt.' }

# Gleiche Texte erscheinen nur einmal.
$texts = [ordered]@{}
function Add-License($name, $text) {
    $key = ($text -replace '\s+', ' ').Trim()
    if (-not $texts.Contains($key)) { $texts[$key] = @{ Text = $text; Names = @() } }
    if ($name -notin $texts[$key].Names) { $texts[$key].Names += $name }
}
$list = @()
foreach ($p in $packages) {
    $name = "$($p.name) $($p.version)"
    $list += "  $name  ($($p.license))"
    $own = $found[$name]
    # Manche Pakete nennen die Lizenz nur beim Namen.
    if ($own.Count -eq 0 -or $p.name -eq 'epaint_default_fonts') {
        if ($p.license -match 'Apache-2\.0') { $own += $apache }
        elseif ($p.license -match 'BSL-1\.0') { $own += $boost }
        else { throw "Der Lizenztext von $name fehlt." }
        $authors = ($p.authors -replace '\s*<[^>]*>', '') -join ', '
        $list[-1] += ", Autoren: $authors"
    }
    $own | ForEach-Object { Add-License $name $_ }
}
$rust = 'Rust-Standardbibliothek'
Add-License $rust $apache

$line = '=' * 78
$out = @(
    'FerroSharp enthält die folgenden Bibliotheken und Schriften anderer Autoren.',
    'Darunter stehen die zugehörigen Lizenztexte. Bei einer Auswahl mit "OR" gilt',
    'die Lizenz, deren Text hier abgedruckt ist.',
    '',
    "  $rust  (MIT OR Apache-2.0), Autoren: The Rust Project Contributors"
) + $list
foreach ($entry in $texts.Values) {
    $out += '', $line, ("Gilt für: " + ($entry.Names -join ', ')), $line, '', $entry.Text
}
$file = Join-Path $root 'THIRD-PARTY-LICENSES.txt'
[IO.File]::WriteAllText($file, ($out -join "`n") + "`n", (New-Object Text.UTF8Encoding $false))
"$($packages.Count) Bibliotheken, $($texts.Count) Lizenztexte, $((Get-Item $file).Length) Bytes"
