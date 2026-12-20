<#
.SYNOPSIS
  Runs INSIDE Windows Sandbox via `wsb exec`: opens the test windows and starts the built app as
  the STANDARD user ma_tester (so that apps the agent launches are not elevated) for a manual
  UI test. Notepad is registered first (Windows Sandbox has none).
#>
$ErrorActionPreference = 'Continue'
. 'C:\ma\sandbox\fakewin.ps1'
if (-not (Get-Command notepad.exe -ErrorAction SilentlyContinue) -and (Test-Path 'C:\ma\sandbox\tools\notepad\notepad.exe')) {
    Copy-Item 'C:\ma\sandbox\tools\notepad' 'C:\Tools\notepad' -Recurse -Force
    $key = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\notepad.exe'
    New-Item $key -Force | Out-Null
    Set-ItemProperty $key -Name '(default)' -Value 'C:\Tools\notepad\notepad.exe'
}
Get-Process managerassistant, notepad -ErrorAction SilentlyContinue | Stop-Process -Force
$app = 'C:\Users\Public\ma-app'
New-Item -ItemType Directory $app -Force | Out-Null
Copy-Item 'C:\ma-target\debug\managerassistant.exe' "$app\managerassistant.exe" -Force
Start-FakeWindows
$cred = Get-TesterCredential
Start-Process "$app\managerassistant.exe" -Credential $cred -WorkingDirectory $app
Start-Sleep -Seconds 8
$p = Get-Process managerassistant -IncludeUserName -ErrorAction SilentlyContinue
"app: " + ($p | ForEach-Object { "$($_.Id) $($_.UserName)" }) | Set-Content C:\ma\sandbox\out\app-user.txt
