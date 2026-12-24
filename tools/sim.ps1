# Runs PrismDesk against a simulated phone: no hardware needed.
#
#   powershell -File tools\sim.ps1                                    dashboard
#   powershell -File tools\sim.ps1 --mirror --serial SIM0PIXEL9PRO    one mirror
#
# Needs ffmpeg on PATH the first time, to make the test clips. While it runs,
# edit %TEMP%\prismdesk-sim\devices.txt to plug and unplug phones; every control
# message the "phone" receives is in control-<serial>.log beside it.
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$dir = Join-Path $env:TEMP "prismdesk-sim"
New-Item -ItemType Directory -Force -Path $dir | Out-Null

foreach ($clip in @(@("portrait", "728x1600"), @("landscape", "1600x728"))) {
  $out = Join-Path $dir "$($clip[0]).h264"
  if (Test-Path $out) { continue }
  if (-not (Get-Command ffmpeg -ErrorAction SilentlyContinue)) {
    throw "ffmpeg isn't on PATH. It makes the test clips (winget install Gyan.FFmpeg)."
  }
  # One slice per picture and no B-frames, like a phone's encoder.
  ffmpeg -v error -y -f lavfi -i "testsrc2=s=$($clip[1]):r=60" -t 6 -pix_fmt yuv420p `
    -c:v libx264 -preset veryfast -bf 0 -g 60 -x264-params "slices=1:sliced-threads=0" -f h264 $out
  if ($LASTEXITCODE -ne 0) { throw "ffmpeg failed" }
}

$env:Path = "$root\tools\gnu-shim;$env:Path"
$env:PRISMDESK_SIM_DIR = $dir
Push-Location $root
try {
  cargo build -p pd-engine -p sim-adb
  if ($LASTEXITCODE -ne 0) { throw "build failed" }
  $env:PRISMDESK_ADB = "$root\target\debug\sim-adb.exe"
  & "$root\target\debug\pd-engine.exe" @args
} finally {
  Pop-Location
}
