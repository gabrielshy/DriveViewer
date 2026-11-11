# Milestone 2b acceptance: a drive that arrives while the app runs gets a header and shelves;
# when it goes away it greys out with "Disconnected". The drive is a `subst` letter over a temp
# folder, so no hardware is needed.
#
# Headless duration: Rune's virtual clock runs faster than wall time (measured: --at 60 lasts
# about 12 s, --at 150 about 42 s; a --script mark does not extend the run past --at). --at 120
# keeps the app alive well past the removal at 15 s wall. The script checks it is still running.

$ErrorActionPreference = 'Stop'
$root = Resolve-Path (Join-Path $PSScriptRoot '..\..')
Set-Location $root

function Fail($msg) {
    Write-Host "FAIL: $msg" -ForegroundColor Red
    exit 1
}

function UnixMs { [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds() }

Write-Host 'Building dv-app...'
cargo build -q -p dv-app
if ($LASTEXITCODE -ne 0) { Fail 'cargo build failed' }

# A tiny fake drive: one bucket, one dated project, two JPEGs.
$tmp = Join-Path $env:TEMP ("dv-accept-" + [guid]::NewGuid().ToString('N').Substring(0, 8))
$proj = Join-Path $tmp 'Trip\2026.01.01 Test'
New-Item -ItemType Directory -Force $proj | Out-Null
ffmpeg -loglevel error -y -f lavfi -i color=c=red:s=64x48 -frames:v 1 (Join-Path $proj 'a.jpg')
ffmpeg -loglevel error -y -f lavfi -i color=c=blue:s=64x48 -frames:v 1 (Join-Path $proj 'b.jpg')
if (-not (Test-Path (Join-Path $proj 'b.jpg'))) { Fail 'ffmpeg could not make the test JPEGs' }

# First free letter from Q to Z.
$used = (Get-PSDrive -PSProvider FileSystem).Name + ((subst) -replace '^(\w):.*', '$1')
$letter = 'QRSTUVWXYZ'.ToCharArray() | Where-Object { $used -notcontains "$_" } | Select-Object -First 1
if (-not $letter) { Fail 'no free drive letter in Q..Z' }

$png = 'target\accept-arrival.png'
$json = 'target\accept-arrival.json'
$err = 'target\accept.err'
Remove-Item $png, $json, $err -ErrorAction SilentlyContinue

$env:DV_TIMING = '1'
# An isolated cache, deleted at the end: the run never touches the user's stars or previews.
$cacheDir = Join-Path $env:TEMP ("dv-accept-cache-" + [guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Force $cacheDir | Out-Null
$prevCacheDir = $env:DV_CACHE_DIR
$env:DV_CACHE_DIR = $cacheDir
$substActive = $false
$sw = [Diagnostics.Stopwatch]::StartNew()
try {
    $proc = Start-Process -FilePath 'target\debug\driveviewer.exe' -PassThru -NoNewWindow `
        -ArgumentList '--snap', $png, '--tree', $json, '--size', '1440x900', '--theme', 'dark', '--at', '120.0' `
        -RedirectStandardError $err

    while ($sw.Elapsed.TotalSeconds -lt 5) { Start-Sleep -Milliseconds 100 }
    subst "${letter}:" $tmp
    $substActive = $true
    $arrivedAt = UnixMs
    Write-Host ("subst {0}: -> {1} at {2:N1} s" -f $letter, $tmp, $sw.Elapsed.TotalSeconds)

    while ($sw.Elapsed.TotalSeconds -lt 15) { Start-Sleep -Milliseconds 100 }
    if ($proc.HasExited) { Fail 'the headless run ended before the removal at 15 s; raise --at' }
    subst "${letter}:" /D
    $substActive = $false
    $removedAt = UnixMs
    Write-Host ("subst {0}: /D at {1:N1} s" -f $letter, $sw.Elapsed.TotalSeconds)

    $proc.WaitForExit()
}
finally {
    if ($substActive) { subst "${letter}:" /D | Out-Null }
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
    # Give the app a moment to release the cache files if it is still exiting.
    if ($proc -and -not $proc.HasExited) { $proc.WaitForExit(30000) | Out-Null }
    if ($null -eq $prevCacheDir) { Remove-Item Env:\DV_CACHE_DIR -ErrorAction SilentlyContinue } else { $env:DV_CACHE_DIR = $prevCacheDir }
    Remove-Item -Recurse -Force -LiteralPath $cacheDir -ErrorAction SilentlyContinue
}
$wall = $sw.Elapsed.TotalSeconds

$log = if (Test-Path $err) { Get-Content $err } else { @() }
Write-Host ''
$log | Where-Object { $_ -like 'dv:*' } | Select-Object -First 12 | ForEach-Object { Write-Host $_ }
$arrivalSecs = $null
foreach ($l in $log) {
    if ($null -eq $arrivalSecs -and $l -match "^dv: drive arrived ${letter}: .* at unix ms (\d+)") {
        $arrivalSecs = ([int64]$Matches[1] - $arrivedAt) / 1000
        Write-Host ("arrival to header: {0:N2} s after subst" -f $arrivalSecs)
    }
    if ($l -match "^dv: drive removed ${letter}: .* at unix ms (\d+)") {
        Write-Host ("removal to Disconnected: {0:N2} s after subst /D" -f (([int64]$Matches[1] - $removedAt) / 1000))
    }
}
Write-Host ("wall time: {0:N1} s" -f $wall)

$panics = $log | Where-Object { $_ -match 'panicked' }
if ($panics) { Fail ("stderr reports a panic: " + ($panics | Select-Object -First 1)) }
if ($null -eq $arrivalSecs) { Fail "no 'dv: drive arrived ${letter}:' line in $err" }
if ($arrivalSecs -ge 2.5) { Fail ("arrival to header took {0:N2} s; the limit is 2.5 s" -f $arrivalSecs) }

if (-not (Test-Path $json)) { Fail "no tree at $json" }
$elements = (Get-Content $json -Raw | ConvertFrom-Json).elements

function HeadOf($el) {
    if ($el.path -match '/(drive-head-[0-9A-F]{8})/') { $Matches[1] } else { $null }
}

$q = $elements | Where-Object { $_.text -eq "${letter}:" -or $_.text -eq "Drive $letter" } |
    Where-Object { HeadOf $_ } | Select-Object -First 1
if (-not $q) { Fail "no drive-head-* element for ${letter}: (letter text '${letter}:' or label 'Drive $letter')" }
$qHead = HeadOf $q
Write-Host "found $qHead for ${letter}:"

$disc = $elements | Where-Object { $_.text -eq 'Disconnected' -and (HeadOf $_) -eq $qHead }
if (-not $disc) { Fail "no 'Disconnected' text in $qHead after the removal" }
Write-Host "$qHead shows Disconnected"

# The last good tree stays on screen after removal: the drive's shelf keeps its element.
$serial = $qHead.Substring('drive-head-'.Length)
$shelf = $elements | Where-Object { $_.path -match "/shelf-$serial-Trip(/|$)" } | Select-Object -First 1
if (-not $shelf) { Fail "no shelf-$serial-Trip element after the removal" }
Write-Host "shelf-$serial-Trip still shown after removal"

if (Test-Path 'F:\') {
    $f = $elements | Where-Object { $_.text -eq 'F:' -and (HeadOf $_) } | Select-Object -First 1
    if (-not $f) { Fail 'F: is attached but has no drive-head-* element' }
    Write-Host "found $(HeadOf $f) for F:"
}

Write-Host 'PASS' -ForegroundColor Green
exit 0
