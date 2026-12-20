<#
.SYNOPSIS
  Runs INSIDE Windows Sandbox via `wsb exec`: opens the test windows as a standard user and runs
  the live end-to-end tests (app policy + real window, and LM Studio when sandbox\live.env names
  a model). Output: C:\ma\sandbox\out\live.log and live-done.json.
#>
$ErrorActionPreference = 'Continue'
$out = 'C:\ma\sandbox\out'
. 'C:\ma\sandbox\env.ps1'
. 'C:\ma\sandbox\fakewin.ps1'

Remove-Item "$out\live.log", "$out\live-done.json" -Force -ErrorAction SilentlyContinue
Remove-Item env:MA_LIVE_MODEL -ErrorAction SilentlyContinue
if (Test-Path 'C:\ma\sandbox\live.env') {
    foreach ($line in Get-Content 'C:\ma\sandbox\live.env') {
        $k, $v = $line -split '=', 2
        if ($k -eq 'MA_LIVE_MODEL' -and $v) { $env:MA_LIVE_MODEL = $v.Trim() }
    }
}
# Agent tests need a standard user (launched apps must not be elevated): see agent.ps1.
$liveArgs = 'test live_ -- --ignored --nocapture --test-threads=1 --skip live_agent'
if (-not $env:MA_LIVE_MODEL) { $liveArgs += ' --skip live_lmstudio' }

Start-FakeWindows
Push-Location 'C:\ma\src-tauri'
cmd /c "`"$toolchain\cargo.exe`" $liveArgs > `"$out\live.log`" 2>&1"
$code = $LASTEXITCODE
Pop-Location
Stop-FakeWindows

@{ live = $code; model = "$env:MA_LIVE_MODEL" } | ConvertTo-Json | Set-Content -Encoding utf8 "$out\live-done.json"
exit $code
