# Builds MudcrabWiiUPortSetup.exe: the converter, the packer and the Wii U app, inside one
# installer. Run from PowerShell:
#   powershell -ExecutionPolicy Bypass -File C:\Users\olive\Documents\mudcrab-wiiu\installer\build-installer.ps1
# Optional: -UpdateRepo "yourname/mudcrab-wiiu-port" (the GitHub repository the installer checks
# for newer versions).
param([string]$UpdateRepo = "")
$ErrorActionPreference = "Stop"

$installer = $PSScriptRoot
$root = Split-Path -Parent $installer
$payload = Join-Path $installer "payload"
$dist = Join-Path $installer "dist"
New-Item -ItemType Directory -Force $payload, $dist | Out-Null

function Step($text) { Write-Host ""; Write-Host "== $text" -ForegroundColor Cyan }
function Check($what) { if ($LASTEXITCODE -ne 0) { throw "$what failed (exit code $LASTEXITCODE)" } }

Step "1/4 Building the converter"
Push-Location (Join-Path $root "mudcrab")
cargo build --release -p converter; Check "Building the converter"
Pop-Location
Copy-Item (Join-Path $root "mudcrab\target\release\converter.exe") $payload -Force

Step "2/4 Building the packer"
Push-Location (Join-Path $root "packer")
cargo build --release; Check "Building the packer"
Pop-Location
Copy-Item (Join-Path $root "packer\target\release\wiiu-pack.exe") $payload -Force

Step "3/4 Building the Wii U app (devkitPro)"
$bash = "C:\devkitPro\msys2\usr\bin\bash.exe"
if (-not (Test-Path $bash)) { throw "devkitPro's MSYS2 was not found at $bash" }
$runtime = Join-Path $root "runtime"
$msysPath = "/" + $runtime.Substring(0, 1).ToLower() + ($runtime.Substring(2) -replace '\\', '/')
& $bash -lc "cd '$msysPath' && make clean && make"; Check "Building the Wii U app"
Copy-Item (Join-Path $runtime "mudcrab_wiiu.wuhb") $payload -Force

Step "4/4 Building the installer"
$env:MUDCRAB_PAYLOAD = $payload
if ($UpdateRepo) { $env:MUDCRAB_UPDATE_REPO = $UpdateRepo } else { Remove-Item Env:MUDCRAB_UPDATE_REPO -ErrorAction SilentlyContinue }
Push-Location $installer
cargo build --release; Check "Building the installer"
Pop-Location
# Named with its version as people see it ("1.0" for 1.0.0), e.g. MudcrabWiiUPortSetup-1.0.exe.
$version = (Select-String -Path (Join-Path $installer "Cargo.toml") -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
if ($version -match '^(\d+\.\d+)\.0$') { $version = $Matches[1] }
$exe = Join-Path $dist "MudcrabWiiUPortSetup-$version.exe"
Copy-Item (Join-Path $installer "target\release\MudcrabWiiUPortSetup.exe") $exe -Force
$size = [math]::Round((Get-Item $exe).Length / 1MB, 1)
Write-Host ""
Write-Host "Done: version $version installer, $exe ($size MB)" -ForegroundColor Green
if (-not $UpdateRepo) { Write-Host "(No -UpdateRepo given: this installer will not check for updates.)" -ForegroundColor Yellow }
