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
# whisper-rs-sys bindgen için libclang: VS BuildTools "C++ Clang tools for Windows" bileşeni.
$llvm = Get-ChildItem 'C:\host\vs\*\*\VC\Tools\Llvm\x64\bin\libclang.dll' -ErrorAction SilentlyContinue |
    Select-Object -First 1
if ($llvm) { $env:LIBCLANG_PATH = $llvm.DirectoryName }
# whisper.cpp CMake derlemesi. VS'nin cmake.exe/ninja.exe'si x86 ve Sandbox'ta VC++ runtime yok:
# ikisi x86 CRT DLL'leriyle birlikte Sandbox içine kopyalanır (uygulamaya yerel DLL). PATH'e CRT
# eklenmez; x64 süreçler etkilenmesin. Eşlenmiş VS kayıtlı olmadığından generator Ninja.
$vsCmake = Get-ChildItem 'C:\host\vs\*\*\Common7\IDE\CommonExtensions\Microsoft\CMake' -Directory -ErrorAction SilentlyContinue |
    Select-Object -First 1
$crt86 = Get-ChildItem 'C:\host\vs\*\*\VC\Redist\MSVC\*\x86\Microsoft.VC*.CRT' -Directory -ErrorAction SilentlyContinue |
    Select-Object -Last 1
$tools = 'C:\ma-tools'
if ($vsCmake -and $crt86) {
    if (-not (Test-Path "$tools\CMake\bin\cmake.exe")) {
        robocopy $vsCmake.FullName $tools /E /NFL /NDL /NJH /NJS /NP | Out-Null
        foreach ($bin in "$tools\CMake\bin", "$tools\Ninja") {
            Copy-Item "$($crt86.FullName)\*.dll" $bin -Force
        }
    }
    $env:CMAKE = "$tools\CMake\bin\cmake.exe"
    $env:CMAKE_GENERATOR = 'Ninja'
    if ($env:PATH -notlike "$tools\Ninja;*") { $env:PATH = "$tools\Ninja;$env:PATH" }
}
