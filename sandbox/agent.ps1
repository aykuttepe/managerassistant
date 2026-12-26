<#
.SYNOPSIS
  Runs INSIDE Windows Sandbox via `wsb exec`: builds the test binary, copies it to a public
  folder and runs the autonomous-agent live tests as the STANDARD user ma_tester, so that the
  apps the agent launches are not elevated. Output: C:\ma\sandbox\out\agent.log, agent-done.json.
  The model name comes from sandbox\live.env (MA_LIVE_MODEL=...); without it only the
  model-free input test runs.
#>
$ErrorActionPreference = 'Continue'
$out = 'C:\ma\sandbox\out'
$pub = 'C:\Users\Public\ma-agent'
. 'C:\ma\sandbox\env.ps1'
. 'C:\ma\sandbox\fakewin.ps1'

Remove-Item "$out\agent.log", "$out\agent-done.json" -Force -ErrorAction SilentlyContinue
$model = ''
if (Test-Path 'C:\ma\sandbox\live.env') {
    foreach ($line in Get-Content 'C:\ma\sandbox\live.env') {
        $k, $v = $line -split '=', 2
        if ($k -eq 'MA_LIVE_MODEL' -and $v) { $model = $v.Trim() }
    }
}

Push-Location 'C:\ma\src-tauri'
$json = & "$toolchain\cargo.exe" test --lib --no-run --message-format=json 2> "$out\agent-build.log"
Pop-Location
$exe = ($json | ForEach-Object { try { $_ | ConvertFrom-Json } catch {} } |
    Where-Object { $_.reason -eq 'compiler-artifact' -and $_.executable -and $_.target.name -eq 'managerassistant_lib' } |
    Select-Object -Last 1).executable
if (-not $exe) {
    'test binary not found' | Set-Content "$out\agent.log"
    @{ input = -1; agent = -1 } | ConvertTo-Json | Set-Content -Encoding utf8 "$out\agent-done.json"
    exit 1
}

Remove-Item $pub -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory $pub | Out-Null
Copy-Item $exe "$pub\ma-tests.exe"
Get-ChildItem (Split-Path $exe) -Filter *.dll | Copy-Item -Destination $pub
# whisper.cpp dinamik CRT ister (MSVCP140.dll); standart kullanıcının PATH'inde VS yok. Yerel kopya.
$crt64 = Get-ChildItem 'C:\host\vs\*\*\VC\Redist\MSVC\*\x64\Microsoft.VC*.CRT' -Directory -ErrorAction SilentlyContinue |
    Select-Object -Last 1
if ($crt64) { Copy-Item "$($crt64.FullName)\*.dll" $pub -Force }
Set-Content -Path "$pub\model.txt" -Value $model -Encoding ascii

function Invoke-AgentTest([string]$filter, $cred) {
    Get-Process notepad -ErrorAction SilentlyContinue | Stop-Process -Force
    $o = "$pub\$filter.out"; $e = "$pub\$filter.err"
    # Not -Wait: it also waits for child processes, i.e. the Notepad the test launched.
    $p = Start-Process "$pub\ma-tests.exe" -Credential $cred -WorkingDirectory $pub -PassThru `
        -ArgumentList "$filter --ignored --nocapture --test-threads=1" `
        -RedirectStandardOutput $o -RedirectStandardError $e
    $null = $p.Handle  # keeps ExitCode readable after the process exits
    if (-not $p.WaitForExit(300000)) { $p.Kill(); "timeout after 300 s" | Add-Content $e }
    "===== $filter (exit $($p.ExitCode))" | Add-Content "$out\agent.log" -Encoding utf8
    Get-Content $o, $e -Encoding utf8 -ErrorAction SilentlyContinue | Add-Content "$out\agent.log" -Encoding utf8
    Get-Process notepad -ErrorAction SilentlyContinue | Stop-Process -Force
    $p.ExitCode
}

# Windows Sandbox has no Notepad. Install the host's signed copy (sandbox\tools\notepad, copied by
# the host side) to a public folder and register it under App Paths, so ShellExecute("notepad.exe")
# resolves exactly as on a normal Windows install. The app allowlist itself is unchanged.
if (-not (Get-Command notepad.exe -ErrorAction SilentlyContinue) -and (Test-Path 'C:\ma\sandbox\tools\notepad\notepad.exe')) {
    Copy-Item 'C:\ma\sandbox\tools\notepad' 'C:\Tools\notepad' -Recurse -Force
    $key = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\notepad.exe'
    New-Item $key -Force | Out-Null
    Set-ItemProperty $key -Name '(default)' -Value 'C:\Tools\notepad\notepad.exe'
}

Start-FakeWindows
$cred = Get-TesterCredential
$r = @{ model = $model }
$r.input = Invoke-AgentTest 'live_agent_input' $cred
if ($model) {
    $r.agent = Invoke-AgentTest 'live_agent_writes_error_code' $cred
    # Ayrı süreç: önceki testin açtığı Not Defteri kapatılır, pencere sayımı temiz başlar.
    $r.switch = Invoke-AgentTest 'live_agent_writes_into_open_window' $cred
    $r.beside = Invoke-AgentTest 'live_agent_writes_beside_full_document' $cred
    $r.finds = Invoke-AgentTest 'live_agent_finds_error_window_itself' $cred
}
Stop-FakeWindows
$r | ConvertTo-Json | Set-Content -Encoding utf8 "$out\agent-done.json"
