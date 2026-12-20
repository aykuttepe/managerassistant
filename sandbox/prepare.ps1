<#
.SYNOPSIS
  Runs on the HOST. Captures the MSVC/SDK environment, rewrites paths to the sandbox
  mapping and writes managerassistant.wsb. Read-only host folders: rustup, cargo, VS, Windows Kits.
#>
$ErrorActionPreference = 'Stop'
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$project = Split-Path -Parent $here
$vsRoot = 'C:\Program Files (x86)\Microsoft Visual Studio'
$kitsRoot = 'C:\Program Files (x86)\Windows Kits'

$vcvars = Get-ChildItem $vsRoot -Recurse -Filter vcvars64.bat -ErrorAction SilentlyContinue |
    Select-Object -First 1 -ExpandProperty FullName
if (-not $vcvars) { throw 'vcvars64.bat not found' }

$keep = 'PATH','LIB','INCLUDE','LIBPATH','VCINSTALLDIR','VCToolsInstallDir','VCToolsVersion',
        'WindowsSdkDir','WindowsSDKVersion','UCRTVersion','UniversalCRTSdkDir','VSINSTALLDIR','Platform'
$envMap = [ordered]@{}
foreach ($line in (cmd /c "`"$vcvars`" >nul 2>&1 && set")) {
    $k, $v = $line -split '=', 2
    if ($keep -contains $k) {
        if ($k -eq 'PATH') {
            # Only toolchain entries; the sandbox keeps its own system PATH.
            $v = (($v -split ';') | Where-Object { $_ -like "$vsRoot*" -or $_ -like "$kitsRoot*" }) -join ';'
        }
        $envMap[$k] = $v.Replace($vsRoot, 'C:\host\vs').Replace($kitsRoot, 'C:\host\kits')
    }
}
New-Item -ItemType Directory -Force (Join-Path $here 'out') | Out-Null
$envMap | ConvertTo-Json | Set-Content -Encoding utf8 (Join-Path $here 'msvc-env.json')

$u = $env:USERPROFILE
$wsb = @"
<Configuration>
  <MemoryInMB>16384</MemoryInMB>
  <Networking>Enable</Networking>
  <ClipboardRedirection>Disable</ClipboardRedirection>
  <PrinterRedirection>Disable</PrinterRedirection>
  <MappedFolders>
    <MappedFolder><HostFolder>$project</HostFolder><SandboxFolder>C:\ma</SandboxFolder><ReadOnly>false</ReadOnly></MappedFolder>
    <MappedFolder><HostFolder>$u\.rustup</HostFolder><SandboxFolder>C:\host\rustup</SandboxFolder><ReadOnly>true</ReadOnly></MappedFolder>
    <MappedFolder><HostFolder>$u\.cargo</HostFolder><SandboxFolder>C:\host\cargo</SandboxFolder><ReadOnly>true</ReadOnly></MappedFolder>
    <MappedFolder><HostFolder>$vsRoot</HostFolder><SandboxFolder>C:\host\vs</SandboxFolder><ReadOnly>true</ReadOnly></MappedFolder>
    <MappedFolder><HostFolder>$kitsRoot</HostFolder><SandboxFolder>C:\host\kits</SandboxFolder><ReadOnly>true</ReadOnly></MappedFolder>
  </MappedFolders>
  <LogonCommand>
    <Command>powershell.exe -NoProfile -ExecutionPolicy Bypass -File C:\ma\sandbox\build.ps1</Command>
  </LogonCommand>
</Configuration>
"@
$wsbPath = Join-Path $here 'managerassistant.wsb'
Set-Content -Encoding utf8 -Path $wsbPath -Value $wsb
"Wrote $wsbPath"
