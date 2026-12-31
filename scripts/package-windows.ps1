# SPDX-License-Identifier: LGPL-2.1-or-later
# Adapted from AudioCaps main (commit e7a7113) scripts/package-windows.ps1.
# Packages the Windows release zip from a release build, then checks it: the CLI reports the right
# version, neither binary needs the Visual C++ runtime, the CLI runs by itself from Command Prompt and
# PowerShell, and the C example builds with MSVC against the shipped header and import library and runs
# from a clean folder, on this system.
# Output: target\dist\displaycaps-<version>-windows-x86_64.zip and its .sha256.
# Run in the Windows dev guest, from the repository root:
#   cargo build --release --locked -p displaycaps-cli
#   cargo build --release --locked -p displaycaps-ffi
#   (one command each: displaycaps.exe and displaycaps.dll would write the same .pdb)
#   powershell -ExecutionPolicy Bypass -File scripts\package-windows.ps1
$ErrorActionPreference = 'Stop'
$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.*)"' | Select-Object -First 1).Matches[0].Groups[1].Value
$name = "displaycaps-$version-windows-x86_64"
$out = 'target\dist'
$d = "$out\$name"
if (Test-Path $out) { Remove-Item -Recurse -Force $out }
foreach ($sub in 'bin', 'lib', 'include', 'share\displaycaps\packs', 'share\doc\displaycaps') {
    New-Item -ItemType Directory -Force "$d\$sub" | Out-Null
}
Copy-Item target\release\displaycaps.exe, target\release\displaycaps.dll "$d\bin"
Copy-Item target\release\displaycaps.dll.lib "$d\lib\displaycaps.lib"
Copy-Item include\displaycaps.h "$d\include"
Copy-Item -Recurse schema "$d\share\displaycaps"
Copy-Item crates\displaycaps-rules\packs\rules-core.json, crates\displaycaps-rules\packs\quirks-core.json "$d\share\displaycaps\packs"
Copy-Item LICENSE, NOTICE, README.md, docs\CHANGELOG.md, docs\consumers.md, docs\rules.md, docs\WINDOWS.md "$d\share\doc\displaycaps"
Copy-Item -Recurse examples "$d\share\doc\displaycaps"

$fail = $false
$v = & "$d\bin\displaycaps.exe" --version
if ($v -notmatch "^displaycaps $([regex]::Escape($version)) ") { Write-Output "cli version FAIL: $v"; $fail = $true } else { Write-Output "cli version: $v" }

$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$vs = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath

# Nothing to install: only DLLs that are part of Windows may be needed (.cargo/config.toml links the
# Visual C++ runtime in).
foreach ($bin in 'displaycaps.exe', 'displaycaps.dll') {
    $deps = @(cmd /c "call `"$vs\VC\Auxiliary\Build\vcvars64.bat`" >nul && dumpbin /nologo /dependents `"$d\bin\$bin`"" |
        ForEach-Object { $_.Trim() } | Where-Object { $_ -match '^[\w.-]+\.dll$' })
    $extra = @($deps | Where-Object { $_ -match '^(vcruntime|msvcp|msvcr|concrt|ucrtbase|api-ms-win-crt)' })
    if (-not $deps.Count -or $extra.Count) { Write-Output "$bin needs FAIL: $($extra -join ', ') (of $($deps.Count))"; $fail = $true }
    else { Write-Output "$bin needs only Windows: $($deps -join ', ')" }
}

# The CLI alone in an empty folder, as someone who unzipped just the exe would run it.
$s = "$out\standalone"
New-Item -ItemType Directory -Force $s | Out-Null
Copy-Item "$d\bin\displaycaps.exe" $s
foreach ($command in 'probe', 'windows-facts') {
    foreach ($shell in 'cmd', 'powershell') {
        $o = if ($shell -eq 'cmd') { cmd /d /c "cd /d `"$s`" && displaycaps.exe $command" }
             else { powershell -NoProfile -Command "Set-Location '$s'; & .\displaycaps.exe $command; exit `$LASTEXITCODE" }
        $code = $LASTEXITCODE
        $j = $null
        try { $j = $o -join "`n" | ConvertFrom-Json } catch { }
        $build = if ($command -eq 'probe') { $j.environment.os.value.version_id } else { $j.os.build }
        if ($code -ne 0 -or -not $build) { Write-Output "standalone $command from ${shell}: FAIL (exit $code)"; $o | Select-Object -First 5; $fail = $true }
        else { Write-Output "standalone $command from ${shell}: ok (Windows build $build)" }
    }
}
Remove-Item -Recurse -Force $s

# The C example, built with MSVC against the package only, run from a clean folder.
$t = "$out\example"
New-Item -ItemType Directory -Force $t | Out-Null
Copy-Item "$d\bin\displaycaps.dll" $t
$cl = "call `"$vs\VC\Auxiliary\Build\vcvars64.bat`" >nul && cl /nologo /W4 /WX /I`"$d\include`" examples\c\probe.c /Fo`"$t\\`" /Fe`"$t\probe.exe`" /link `"$d\lib\displaycaps.lib`""
cmd /c $cl
if ($LASTEXITCODE -ne 0) { Write-Output 'C example build FAIL'; $fail = $true } else { Write-Output 'C example build (MSVC, /W4 /WX): ok' }
$o = & "$t\probe.exe" 2>&1
if ($LASTEXITCODE -ne 0 -or -not ($o -match '^schema 1\.')) {
    Write-Output 'C example on this system: FAIL'; $o | Select-Object -First 5; $fail = $true
} else {
    Write-Output "C example on this system: ok ($(@($o).Count) lines)"
}
Remove-Item -Recurse -Force $t

# The zip is written entry by entry with '/' separators, as the zip format requires. Compress-Archive in
# Windows PowerShell 5.1 stores '\', which other unzip tools take as part of the file name.
Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem
$root = (Resolve-Path $out).Path
$zip = [System.IO.Compression.ZipFile]::Open("$root\$name.zip", 'Create')
try {
    foreach ($f in Get-ChildItem -Recurse -File $d | Sort-Object FullName) {
        $entry = $f.FullName.Substring($root.Length + 1).Replace('\', '/')
        [void][System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $f.FullName, $entry, 'Optimal')
    }
} finally { $zip.Dispose() }
$zip = [System.IO.Compression.ZipFile]::OpenRead("$root\$name.zip")
try {
    $entries = @($zip.Entries | ForEach-Object { $_.FullName })
} finally { $zip.Dispose() }
$bad = @($entries | Where-Object { $_.Contains('\') -or -not $_.StartsWith("$name/") })
if ($bad.Count) { Write-Output "zip paths FAIL: $($bad[0])"; $fail = $true } else { Write-Output "zip paths: ok ($($entries.Count) entries, '/' separators, under $name/)" }
$h = (Get-FileHash -Algorithm SHA256 "$out\$name.zip").Hash.ToLower()
Set-Content -NoNewline -Encoding ascii -Path "$out\$name.zip.sha256" -Value "$h  $name.zip`n"
$files = (Get-ChildItem -Recurse -File $d).Count
Write-Output "files: $files; $h  $name.zip"
if ($fail) { Write-Output 'package: FAIL'; exit 1 } else { Write-Output 'package: PASS' }
