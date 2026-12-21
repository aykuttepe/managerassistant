<#
.SYNOPSIS
  Runs INSIDE Windows Sandbox via `wsb exec`: one check/clippy/test round without the build loop
  (build.ps1) or live tests. Logs: C:\ma\sandbox\out\rust-*.log, rust-done.json.
#>
$ErrorActionPreference = 'Continue'
$out = 'C:\ma\sandbox\out'
. 'C:\ma\sandbox\env.ps1'
Remove-Item "$out\rust-*.log", "$out\rust-done.json" -Force -ErrorAction SilentlyContinue
# Crates fetched on the host after the sandbox started.
robocopy 'C:\host\cargo\registry' "$env:CARGO_HOME\registry" /E /XO /NFL /NDL /NJH /NJS /NP | Out-Null
"LIBCLANG_PATH=$env:LIBCLANG_PATH" | Set-Content -Encoding utf8 "$out\rust-env.log"
(Get-Command cmake.exe -ErrorAction SilentlyContinue).Source | Add-Content "$out\rust-env.log"

$r = [ordered]@{}
Push-Location 'C:\ma\src-tauri'
foreach ($step in @(
        @{ name = 'check'; args = 'check --all-targets --message-format short' },
        @{ name = 'clippy'; args = 'clippy --all-targets --message-format short -- -D warnings' },
        @{ name = 'test'; args = 'test --lib' })) {
    cmd /c "`"$toolchain\cargo.exe`" $($step.args) > `"$out\rust-$($step.name).log`" 2>&1"
    $r[$step.name] = $LASTEXITCODE
    if ($LASTEXITCODE -ne 0) { break }
}
Pop-Location
$r | ConvertTo-Json | Set-Content -Encoding utf8 "$out\rust-done.json"
