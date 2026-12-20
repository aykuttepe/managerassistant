# Dot-sourced INSIDE Windows Sandbox by build.ps1 and live.ps1: toolchain and MSVC environment.
$msvc = Get-Content 'C:\ma\sandbox\msvc-env.json' -Raw | ConvertFrom-Json
foreach ($p in $msvc.PSObject.Properties) {
    if ($p.Name -ne 'PATH') { Set-Item "env:$($p.Name)" $p.Value }
}
$toolchain = 'C:\host\rustup\toolchains\stable-x86_64-pc-windows-msvc\bin'
if ($env:PATH -notlike "$toolchain*") { $env:PATH = "$toolchain;$($msvc.PATH);$env:PATH" }
$env:RUSTC = "$toolchain\rustc.exe"
$env:CARGO_HOME = 'C:\cargo-home'
$env:CARGO_TARGET_DIR = 'C:\ma-target'
$env:CARGO_TERM_COLOR = 'never'
