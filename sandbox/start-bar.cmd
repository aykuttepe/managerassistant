@echo off
setlocal
if not exist "C:\host\rustup\toolchains\stable-x86_64-pc-windows-msvc\bin\cargo.exe" (
  echo Run this command inside the ManagerAssistant Windows Sandbox.
  exit /b 1
)
if not exist "C:\ma\dist\index.html" (
  echo The host frontend build is missing. Run npm run build on the host.
  exit /b 1
)
powershell.exe -NoLogo -NoProfile -ExecutionPolicy Bypass -Command "if (Get-Process -Name 'managerassistant' -ErrorAction SilentlyContinue) { Write-Host 'Once eski ManagerAssistant penceresini kapatin.'; exit 2 }; . 'C:\ma\sandbox\env.ps1'; $ErrorActionPreference='Stop'; Set-Location -LiteralPath 'C:\ma\src-tauri'; & cargo.exe build --offline --locked --features tauri/custom-protocol; if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }; Start-Process -FilePath 'C:\ma-target\debug\managerassistant.exe'"
exit /b %ERRORLEVEL%
