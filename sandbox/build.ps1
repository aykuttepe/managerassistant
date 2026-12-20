<#
.SYNOPSIS
  Runs INSIDE Windows Sandbox (LogonCommand). Builds and tests the Rust crate, writes logs to
  C:\ma\sandbox\out, then waits for out\rerun.flag to run again incrementally.
  Create out\stop.flag to end the loop.
#>
$ErrorActionPreference = 'Continue'
$out = 'C:\ma\sandbox\out'
New-Item -ItemType Directory -Force $out | Out-Null
Remove-Item "$out\*" -Force -ErrorAction SilentlyContinue

function Write-Status([string]$msg) {
    "$(Get-Date -Format HH:mm:ss) $msg" | Add-Content -Encoding utf8 "$out\status.log"
}

# --- Environment -----------------------------------------------------------------------------
. 'C:\ma\sandbox\env.ps1'

Write-Status 'copying cargo registry'
robocopy 'C:\host\cargo\registry' "$env:CARGO_HOME\registry" /E /NFL /NDL /NJH /NJS /NP | Out-Null
"SAC state: " + (Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\CI\Policy' -Name VerifiedAndReputablePolicyState -ErrorAction SilentlyContinue).VerifiedAndReputablePolicyState |
    Add-Content "$out\env.log"
& "$toolchain\cargo.exe" --version 2>&1 | Add-Content "$out\env.log"
& "$toolchain\rustc.exe" --version 2>&1 | Add-Content "$out\env.log"
(Get-Command link.exe -ErrorAction SilentlyContinue).Source | Add-Content "$out\env.log"
"elevated: " + ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator) |
    Add-Content "$out\env.log"

function Invoke-Cargo([string]$name, [string[]]$cargoArgs) {
    Write-Status "start $name"
    Push-Location 'C:\ma\src-tauri'
    $log = "$out\$name.log"
    # cmd redirection keeps cargo's UTF-8 bytes (PowerShell 5.1 '*>' would write UTF-16).
    cmd /c "`"$toolchain\cargo.exe`" $($cargoArgs -join ' ') > `"$log`" 2>&1"
    $code = $LASTEXITCODE
    Pop-Location
    Write-Status "end $name exit=$code"
    return $code
}

# Test windows run as a disposable standard user (see fakewin.ps1).
. 'C:\ma\sandbox\fakewin.ps1'

# LM Studio bridge (sandbox side). The host side is tools/lmstudio-bridge-host.mjs.
Remove-Item 'C:\ma\sandbox\bridge\*' -Force -ErrorAction SilentlyContinue
Start-Process powershell -WindowStyle Hidden -ArgumentList '-NoProfile', '-ExecutionPolicy', 'Bypass',
    '-File', 'C:\ma\sandbox\lmstudio-bridge.ps1'

function Invoke-Round([int]$round) {
    Write-Status "=== round $round ==="
    $r = [ordered]@{ round = $round }
    $r.check = Invoke-Cargo 'check' @('check', '--all-targets', '--message-format', 'short')
    if ($r.check -eq 0) {
        $r.clippy = Invoke-Cargo 'clippy' @('clippy', '--all-targets', '--message-format', 'short')
        $r.test = Invoke-Cargo 'test' @('test')

        # Live end-to-end tests through the app's own selection policy on real windows.
        # Separate process, so edits to live.ps1/fakewin.ps1 apply without restarting the sandbox.
        Write-Status 'start live'
        powershell -NoProfile -ExecutionPolicy Bypass -File 'C:\ma\sandbox\live.ps1' | Out-Null
        $r.live = $LASTEXITCODE
        Write-Status "end live exit=$($r.live)"

        # App build with embedded frontend (dist/ is built on the host).
        # A running instance from launch.flag would lock the exe.
        Stop-Process -Name managerassistant -ErrorAction SilentlyContinue
        $r.app = Invoke-Cargo 'app' @('build', '--features', 'tauri/custom-protocol')
    }
    $r | ConvertTo-Json | Set-Content -Encoding utf8 "$out\done-$round.json"
}

$round = 1
Invoke-Round $round
while (-not (Test-Path "$out\stop.flag")) {
    if (Test-Path "$out\rerun.flag") {
        Remove-Item "$out\rerun.flag" -Force
        $round++
        Invoke-Round $round
    }
    if (Test-Path "$out\launch.flag") {
        Remove-Item "$out\launch.flag" -Force
        Write-Status 'launching app and fake windows'
        Start-FakeWindows
        Start-Process 'C:\ma-target\debug\managerassistant.exe'
        Start-Sleep -Seconds 12
        Add-Type -AssemblyName System.Windows.Forms, System.Drawing
        $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
        $bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
        $g = [System.Drawing.Graphics]::FromImage($bmp)
        $g.CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
        $bmp.Save("$out\screen.png", [System.Drawing.Imaging.ImageFormat]::Png)
        $g.Dispose(); $bmp.Dispose()
        Write-Status 'screenshot saved'
    }
    Start-Sleep -Seconds 2
}
Write-Status 'stopped'
