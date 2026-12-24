# Writes THIRD-PARTY.txt: every crate linked into PrismDesk.exe with its license,
# then each distinct license text once. Reads the crates cargo already fetched.
param([Parameter(Mandatory)] [string] $Out)
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$target = "x86_64-pc-windows-gnu"
Push-Location $root
try {
  $meta = cargo metadata --format-version 1 --locked --filter-platform $target | ConvertFrom-Json
  $linked = cargo tree -p pd-engine -e normal,no-proc-macro --target $target --prefix none --format "{p}" --locked
} finally {
  Pop-Location
}
$names = $linked | ForEach-Object { ($_ -split " ")[0..1] -join " " } | Sort-Object -Unique

$list = @()
$texts = [ordered]@{}
function Add-Text([string] $who, [string] $path) {
  $text = ([IO.File]::ReadAllText($path) -replace "`r`n", "`n").Trim()
  if (-not $texts.Contains($text)) { $texts[$text] = @() }
  $texts[$text] += $who
}

Add-Text "Geist and Geist Mono fonts" "$root\crates\pd-engine\assets\fonts\OFL.txt"
Add-Text "Lucide icons" "$root\crates\pd-engine\assets\fonts\LUCIDE-LICENSE.txt"
foreach ($p in $meta.packages | Where-Object { $_.source } | Sort-Object name) {
  if ($names -notcontains "$($p.name) v$($p.version)") { continue }
  $list += "  {0} {1}  ({2})" -f $p.name, $p.version, $p.license
  Get-ChildItem (Split-Path $p.manifest_path) -File |
    Where-Object { $_.Name -match "^(LICEN[CS]E|COPYING|NOTICE|UNLICENSE)" } |
    ForEach-Object { Add-Text $p.name $_.FullName }
}
if ($list.Count -eq 0) { throw "no crates found" }

$rule = "`n" + ("=" * 78) + "`n"
$body = @"
PrismDesk includes these third-party components.

  scrcpy server 3.3.1, Genymobile and Romain Vimont  (Apache-2.0)
  Android platform-tools (adb), Google  (see platform-tools\NOTICE.txt)
  Geist and Geist Mono fonts, Vercel  (OFL-1.1)
  Lucide icons  (ISC)

Rust crates:

$($list -join "`n")

The license texts follow, each headed by the components it covers. The Apache
License 2.0 text also covers the scrcpy server.
"@
foreach ($t in $texts.Keys) {
  $body += $rule + (($texts[$t] | Select-Object -Unique) -join ", ") + $rule + "`n" + $t + "`n"
}
[IO.File]::WriteAllText($Out, ($body -replace "`r?`n", "`r`n"), (New-Object Text.UTF8Encoding $true))
Write-Host "==> $($list.Count) crates, $($texts.Count) license texts -> $Out"
