# build.ps1 - release build of all PhoneCam-rust components.
#
# Requirements (must be in PATH):
#   * cargo / rustc (stable-x86_64-pc-windows-gnu)
#   * MinGW: gcc, windres, ar  (icons are embedded via windres+ar)
#
# Result:
#   dist\              - ready app folder (installed layout)
#   PhoneCamSetup.exe  - installer (embeds dist contents)
#
# Run:  powershell -ExecutionPolicy Bypass -File build.ps1

$ErrorActionPreference = "Stop"
$root = $PSScriptRoot
Set-Location $root

function Need($name) {
    if (-not (Get-Command $name -ErrorAction SilentlyContinue)) {
        throw "Missing $name in PATH. Need rustup (cargo) and MinGW (gcc, windres, ar)."
    }
}
Need cargo
Need windres
Need ar

# 1. server + launcher
cargo build --release -p phonecam-server -p phonecam-launcher
if ($LASTEXITCODE -ne 0) { throw "cargo build (server+launcher) failed" }

# 2. dist - app folder (file names as in the installed version)
$dist = Join-Path $root "dist"
if (Test-Path $dist) { Remove-Item $dist -Recurse -Force }
New-Item -ItemType Directory -Path $dist | Out-Null
New-Item -ItemType Directory -Path (Join-Path $dist "dll") | Out-Null

$assets = Join-Path $root "assets"

Copy-Item (Join-Path $root "target\release\phonecam-launcher.exe") (Join-Path $dist "Phone Cam.exe")
Copy-Item (Join-Path $root "target\release\phonecam-server.exe")   (Join-Path $dist "Phone Cam server.exe")
Copy-Item (Join-Path $assets "phone.html")  $dist
Copy-Item (Join-Path $assets "preview.html") $dist
Copy-Item (Join-Path $assets "phonecam.ico") $dist
Copy-Item (Join-Path $assets "README.md")    $dist
Copy-Item (Join-Path $assets "dll\obs-virtualcam-module64.dll") (Join-Path $dist "dll\obs-virtualcam-module64.dll")
Copy-Item (Join-Path $assets "dll\obs-virtualcam-module32.dll") (Join-Path $dist "dll\obs-virtualcam-module32.dll")

# 3. payload - flat staging copy for installer embedding
$payload = Join-Path $root "payload"
if (Test-Path $payload) { Remove-Item $payload -Recurse -Force }
New-Item -ItemType Directory -Path $payload | Out-Null

Copy-Item (Join-Path $dist "Phone Cam.exe")        (Join-Path $payload "PhoneCam.exe")
Copy-Item (Join-Path $dist "Phone Cam server.exe") (Join-Path $payload "server.exe")
Copy-Item (Join-Path $dist "phone.html")   $payload
Copy-Item (Join-Path $dist "preview.html") $payload
Copy-Item (Join-Path $dist "phonecam.ico") $payload
Copy-Item (Join-Path $dist "README.md")    $payload
Copy-Item (Join-Path $dist "dll\obs-virtualcam-module64.dll") (Join-Path $payload "obs64.dll")
Copy-Item (Join-Path $dist "dll\obs-virtualcam-module32.dll") (Join-Path $payload "obs32.dll")

# 4. installer
$env:PC_PAYLOAD = $payload
cargo build --release -p phonecam-installer
if ($LASTEXITCODE -ne 0) { throw "cargo build (installer) failed" }
Copy-Item (Join-Path $root "target\release\phonecam-installer.exe") (Join-Path $root "PhoneCamSetup.exe")

Write-Host ""
Write-Host "Done:"
Write-Host ("  " + $dist)
Write-Host ("  " + (Join-Path $root "PhoneCamSetup.exe"))