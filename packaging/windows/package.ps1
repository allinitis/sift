# A zip of a release build. Run on Windows after cargo build --release:
#   powershell -File packaging\windows\package.ps1
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..\..")
$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.*)"').Matches[0].Groups[1].Value
$out = "target\package"
$arch = if ($env:PROCESSOR_ARCHITECTURE -eq "ARM64") { "arm64" } else { "x64" }
$name = "sift-windows-$arch"
$dir = Join-Path $out $name
if (Test-Path $dir) { Remove-Item -Recurse -Force $dir }
New-Item -ItemType Directory -Force $dir | Out-Null
Copy-Item target\release\sift-app.exe (Join-Path $dir "sift-app.exe")
Copy-Item target\release\sift.exe (Join-Path $dir "sift.exe")
@"
sift $version

  sift-app.exe              the app (double-click)
  sift.exe self-test %USERPROFILE%
                            writes a report to send back (sizes and names only)

Windows may warn that it doesn't know this app: More info -> Run anyway.
To see system folders, right-click sift-app.exe -> Run as administrator.
"@ | Set-Content (Join-Path $dir "README.txt")
Compress-Archive -Force $dir (Join-Path $out "$name.zip")
Write-Output (Join-Path $out "$name.zip")
