# SPDX-License-Identifier: LGPL-2.1-or-later
# DisplayCaps hardware test. Started by "Run test.cmd". Reads only; changes no setting.
# -Auto: no questions and short waits, for our own check of this script.
param([switch]$Auto)
$ErrorActionPreference = 'Continue'
$here = Split-Path $PSScriptRoot
$exe = Join-Path $PSScriptRoot 'displaycaps.exe'
$work = Join-Path $here 'results'
$send = Join-Path $here 'SEND THIS.zip'
$steps = @()
$answers = @()

function Say($text) { Write-Host ''; foreach ($l in $text) { Write-Host "  $l" } }
function Ask($question) {
  if ($Auto) { Say "$question (auto: yes)"; return $true }
  while ($true) {
    Write-Host ''; $a = Read-Host "  $question  Type Y or N, then press Enter"
    if ($a -match '^\s*y') { return $true }
    if ($a -match '^\s*n') { return $false }
  }
}
function Ready($text) { Say $text; if (-not $Auto) { [void](Read-Host '  Press Enter when that is done') } }

# What Windows itself says or the person sees, to compare with what the test reads. Enter skips one.
function Note($label, $questions) {
  if ($Auto) { return }
  foreach ($q in $questions) {
    Write-Host ''; $a = Read-Host "  $q"
    if ($a.Trim()) { $script:answers += "$label | $q | $($a.Trim())" }
  }
}

# One capture. Its own masking runs first; it leaves out what it can't mask.
function Snapshot($label) {
  Say 'Looking at your screens. This takes a few seconds...'
  $null = & $exe capture --label $label --out $work 2>&1
  if ($LASTEXITCODE -eq 0) { Say 'OK.' } else { Say 'That did not work. Please carry on with the next step.' }
  $script:steps += "$label : exit $LASTEXITCODE"
}

# Listens for display changes. The raw output names device ids, so only the kind, the time taken and
# the numbers of screens are kept.
function Listen($label, $seconds) {
  if ($Auto) { $seconds = 3 }
  $raw = Join-Path $env:TEMP "displaycaps-watch-$PID.txt"
  $err = Join-Path $env:TEMP "displaycaps-watch-$PID.err"
  $p = Start-Process -FilePath $exe -ArgumentList "watch --events 100 --seconds $seconds" -NoNewWindow -PassThru -RedirectStandardOutput $raw -RedirectStandardError $err
  for ($i = $seconds; $i -gt 0 -and -not $p.HasExited; $i--) {
    Write-Host ("`r  Listening: {0} seconds left   " -f $i) -NoNewline; Start-Sleep 1
  }
  if (-not $p.WaitForExit(15000)) { $p.Kill() }
  Write-Host ''
  $n = 0
  $out = foreach ($line in @(Get-Content $raw -ErrorAction SilentlyContinue)) {
    try { $e = $line | ConvertFrom-Json } catch { continue }
    $n++
    '{0}. {1}, {2:N0} ms, screens added {3}, removed {4}, changed {5}' -f $n, ($e.causes -join '+'), $e.latency_ms, @($e.diff.added).Count, @($e.diff.removed).Count, @($e.diff.changed).Count
  }
  @("$n change(s) noticed in $seconds seconds") + @($out) | Out-File (Join-Path $work "$label.txt") -Encoding utf8
  Remove-Item $raw, $err -ErrorAction SilentlyContinue
  Say "Noticed $n change(s)."
  $script:steps += "$label : $n change(s)"
}

# Which kinds of device share a screen's Windows container: kinds and numbers only, no names or ids.
function Containers($label) {
  Say 'Checking which devices belong to each screen. This can take a minute...'
  $null_id = '00000000-0000-0000-ffff-ffffffffffff'
  $by = @{}
  try {
    $devices = @(Get-PnpDevice -PresentOnly -Class Monitor, MEDIA, AudioEndpoint, USB, HIDClass, Net, Camera -ErrorAction SilentlyContinue)
    foreach ($d in $devices) {
      $c = (Get-PnpDeviceProperty -InstanceId $d.InstanceId -KeyName DEVPKEY_Device_ContainerId -ErrorAction SilentlyContinue).Data
      if (-not $c) { continue }
      $c = "$c".Trim('{}').ToLower()
      if (-not $by.ContainsKey($c)) { $by[$c] = @() }
      $by[$c] += $d.Class
    }
  } catch { }
  $n = 0
  $out = foreach ($c in $by.Keys) {
    if ($by[$c] -notcontains 'Monitor') { continue }
    $n++
    $kinds = ($by[$c] | Group-Object | Sort-Object Name | ForEach-Object { "$($_.Name) $($_.Count)" }) -join ', '
    if ($c -eq $null_id) { "container ${n}: part of the computer: Monitor $(@($by[$c] -eq 'Monitor').Count)" } else { "container ${n}: $kinds" }
  }
  @("$n container(s) with a screen") + @($out) | Out-File (Join-Path $work "$label.txt") -Encoding utf8
  $script:steps += "$label : $n container(s)"
}

$want = ((Get-Content (Join-Path $PSScriptRoot 'displaycaps.exe.sha256')) -split '\s+')[0]
if ((Get-FileHash $exe -Algorithm SHA256).Hash -ne $want) {
  Say 'The test program is damaged or was changed. Please copy the folder again.', 'Nothing was run.'
  exit 1
}
Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
Remove-Item $send -Force -ErrorAction SilentlyContinue
[void](New-Item -ItemType Directory $work)
$steps += "$(& $exe version)"
$steps += "Windows $([Environment]::OSVersion.Version)"

Say '--- STEP 1: your screens as they are now ---'
Snapshot '1-now'
Containers '1-devices'
Say 'Now a few short questions, so we can compare. Press Enter to skip one.'
Note '1-now' 'Did any screen flicker or go black while the test was looking (not before)? Y or N'
Say 'Open Settings > System > Display > Advanced display. Pick each screen at the top of that page.'
Note '1-now' @(
  'Screen 1: what does it say for the resolution and refresh rate ("Active signal mode")?',
  'Screen 1: what does it say for bit depth, colour format and colour space?',
  'Screen 1: how is it connected (HDMI, DisplayPort, USB-C, built in; through a receiver or dock)?',
  'Screen 2, if you have one: the same three things in one line',
  'Is HDR switched on for one of them? Which one?')

Say '--- STEP 2: HDR ---'
if (Ask 'Can one of your screens or TVs show HDR?') {
  Ready 'Open Settings > System > Display now, click the HDR screen, and find "Use HDR".', 'Do not switch it yet.'
  Say 'Now switch "Use HDR": on if it is off, off if it is on. The screen may go black for a moment.'
  Listen '2-hdr-switch' 40
  Snapshot '2-hdr-switched'
  Note '2-hdr' 'Is "Use HDR" on or off at this moment?'
  Ready 'You can switch "Use HDR" back to how you like it.'
}

Say '--- STEP 3: unplugging a screen ---'
if (Ask 'Can you unplug a monitor or TV cable and plug it back in?') {
  Ready 'Find the cable. If it is your only screen, it stays black until you plug it back in. That is fine.'
  Say 'Now unplug the cable, count to five, and plug it back in.'
  Listen '3-unplug' 60
}

Say '--- STEP 4: two screens ---'
if (Ask 'Can you connect a second screen (or do you have two now)?') {
  Ready 'Connect the second screen and wait until it shows a picture.'
  Snapshot '4-two-screens'
  Containers '4-devices'
}

Say '--- STEP 5: laptop ---'
if (Ask 'Is this a laptop?') {
  Ready 'Unplug other screens, so only the built-in one is on.'
  Snapshot '5-laptop-screen'
}

Note 'end' 'Anything odd you noticed? (please no names or addresses)'
$steps | Out-File (Join-Path $work 'steps.txt') -Encoding utf8
$answers | Out-File (Join-Path $work 'answers.txt') -Encoding utf8
Compress-Archive -Path (Join-Path $work '*') -DestinationPath $send -Force
if (Test-Path $send) {
  Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
  Say '------------------------------------------------------------', 'DONE. Please send back this one file from the test folder:', '', '    SEND THIS.zip', '------------------------------------------------------------'
  if (-not $Auto) { Start-Process explorer.exe "/select,`"$send`"" }
} else {
  Say 'The file could not be made. Please send back the folder "results" instead.'
  exit 1
}
