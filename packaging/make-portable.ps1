# Builds the portable PrismDesk package (no installer): a self-contained folder
# + zip that runs from anywhere. Run:  powershell -File packaging\make-portable.ps1
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root
$env:Path = "$root\tools\gnu-shim;$env:Path"   # GNU toolchain shim (see .cargo/config.toml)

Write-Host "==> Building release binary..."
cargo build -p pd-engine --bin pd-engine --release
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

# One version for everything: [workspace.package] in Cargo.toml.
$ver = (Select-String -Path "Cargo.toml" -Pattern '^version\s*=\s*"([^"]+)"' |
        Select-Object -First 1).Matches.Groups[1].Value

# Embed the app icon + version metadata into the exe (Explorer file icon).
# The GNU toolchain has no resource compiler, so patch the built exe with rcedit.
$rcedit = Join-Path $root "tools\bin\rcedit.exe"
if (-not (Test-Path $rcedit)) {
  Write-Host "==> Downloading rcedit..."
  New-Item -ItemType Directory -Force -Path (Split-Path $rcedit) | Out-Null
  Invoke-WebRequest "https://github.com/electron/rcedit/releases/download/v2.0.0/rcedit-x64.exe" -OutFile $rcedit
}
Write-Host "==> Embedding icon + version metadata..."
& $rcedit "$root\target\release\pd-engine.exe" `
  --set-icon "$root\crates\pd-engine\assets\icon\prismdesk.ico" `
  --set-version-string "ProductName" "PrismDesk" `
  --set-version-string "FileDescription" "PrismDesk - Android screen mirroring & control" `
  --set-version-string "CompanyName" "Amrut Gawade" `
  --set-version-string "LegalCopyright" "(c) 2026 Amrut Gawade" `
  --set-file-version "$ver.0" --set-product-version "$ver.0"

if ($LASTEXITCODE -ne 0) { throw "rcedit failed" }

# Assemble under target\ (ours to wipe); finished packages go to dist\, where
# earlier releases are left alone.
$dist  = Join-Path $root "dist"
$stage = Join-Path $root "target\package"
$app   = Join-Path $stage "PrismDesk"
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force -Path $dist, (Join-Path $app "platform-tools") | Out-Null

Write-Host "==> Assembling $app ..."
Copy-Item "$root\target\release\pd-engine.exe" (Join-Path $app "PrismDesk.exe")
Copy-Item "$root\assets\server\scrcpy-server-v3.3.1.jar" $app
Copy-Item "$root\crates\pd-engine\assets\icon\prismdesk.ico" $app
Copy-Item "$root\LICENSE" (Join-Path $app "LICENSE.txt")

# Bundle adb so there is nothing else to install.
$pt = "C:\platform-tools"
foreach ($f in "adb.exe", "AdbWinApi.dll", "AdbWinUsbApi.dll", "NOTICE.txt") {
  $src = Join-Path $pt $f
  if (-not (Test-Path $src)) {
    throw "$src not found. Unzip Google's platform-tools to $pt (https://developer.android.com/tools/releases/platform-tools)."
  }
  Copy-Item $src (Join-Path $app "platform-tools")
}

@"
PrismDesk $ver
See and control your Android phone from Windows.

START
  1. On the phone, turn on USB debugging (Settings > Developer options).
  2. Connect the phone by USB and tap Allow.
  3. Open PrismDesk.exe and click Start mirroring.
  To go wireless, click Connect over Wi-Fi.

IN THE MIRROR WINDOW
  Click taps, drag swipes, the wheel scrolls, right-click goes back.
  Type to send text. Drop an .apk to install it, or any file to copy it over.
  F11 full screen, Ctrl+S screenshot, Ctrl+R record, Ctrl+M mute.
  The Help page lists every shortcut.

NEEDS
  64-bit Windows 10 or 11, and a GPU that decodes H.264 video.

Made by Amrut Gawade, https://amrut.is-a.dev
MIT licensed. Third-party licenses are in THIRD-PARTY.txt.
Not affiliated with Google or Genymobile.
"@ | Set-Content -Encoding UTF8 (Join-Path $app "README.txt")

& "$PSScriptRoot\third-party.ps1" -Out (Join-Path $app "THIRD-PARTY.txt")

$zip = Join-Path $dist "PrismDesk-$ver-portable-win64.zip"
Write-Host "==> Zipping -> $zip"
Compress-Archive -Path $app -DestinationPath $zip -Force

Write-Host "`nPortable package ready:"
Get-ChildItem -Recurse -File $app | ForEach-Object {
  "   {0}  ({1:N0} bytes)" -f $_.FullName.Substring($app.Length + 1), $_.Length
}
Write-Host ("ZIP: {0}  ({1:N0} bytes)" -f $zip, (Get-Item $zip).Length)
