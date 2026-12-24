<#
.SYNOPSIS
  Runs INSIDE Windows Sandbox only (never on the host: once turned off on a real machine, Smart App
  Control cannot be turned back on). Turns Smart App Control off for this disposable sandbox so
  cargo's unsigned build scripts and the debug app can run, then reloads the Code Integrity policy.
  Output: C:\ma\sandbox\out\sac-off.log
#>
$ErrorActionPreference = 'Continue'
$log = 'C:\ma\sandbox\out\sac-off.log'
if (-not (Test-Path 'C:\ma\sandbox\managerassistant.wsb') -or $env:USERNAME -notin @('WDAGUtilityAccount', 'SYSTEM')) {
    'not inside Windows Sandbox; nothing changed' | Set-Content $log
    exit 1
}
$key = 'HKLM:\SYSTEM\CurrentControlSet\Control\CI\Policy'
"before: " + (Get-ItemProperty $key -ErrorAction SilentlyContinue).VerifiedAndReputablePolicyState | Set-Content $log
Set-ItemProperty $key -Name VerifiedAndReputablePolicyState -Value 0 -Type DWord
"after: " + (Get-ItemProperty $key).VerifiedAndReputablePolicyState | Add-Content $log
$ci = Join-Path $env:WINDIR 'System32\CiTool.exe'
if (Test-Path $ci) { & $ci --refresh --json 2>&1 | Out-String | Add-Content $log }
else { 'CiTool.exe not found; a sandbox restart may be needed' | Add-Content $log }
