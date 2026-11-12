# Milestone 5 acceptance: the color index, the Colors screen and the collage tray (headless).
#
# Every app run uses a fresh temp cache (DV_CACHE_DIR), deleted at the end, so the first run is a
# cold color index and the later ones are warm.
#
# Runs (DV_TIMING=1, stderr to target\accept-colors-<name>.err):
#   1. cold     --at 240, no events: the last "dv: color index <n> entries" line and a
#               "dv: palette in <ms> ms" line. Stand-in: n >= 15 (its photo count).
#   2. palette  tap nav-colors at 8, tree at 14: the pal-* swatches (14 on the real drive, >= 3
#               on the stand-in). The script picks pal-3 (or the last one if there are fewer).
#   3. query    tap nav-colors at 8, that pal-* at 10, snap target\accept-colors.png, tree at 14:
#               colors-view, at least one cres-* tile, a "<Name> leads in N photo(s)" header and a
#               "dv: color query <n> hits in <ms> ms" line (real drive: under 50 ms).
#   4. collage  the same taps plus the first cadd-* at 12: tray-item-0 exists.
#   5. clear    the same plus tray-copy at 13 and tray-clear at 14, tree at 16: no panic and
#               tray-item-0 is gone.
#
# Real drive (default, -Root F:\): exits 2 "drive not attached" when the root is missing.
# -StandIn: builds the shared stand-in (tests\acceptance\_standin.ps1: 12 + 3 generated JPEGs of
# distinct hues), substs it to a free letter in Q..Z and removes both in `finally`.

param(
    [string]$Root = 'F:\',
    # Virtual seconds for the cold run; raise it when a large drive's previews need longer.
    [double]$ColdAt = 240,
    # Use an optimized build (target\release); the query-time target is for release code.
    [switch]$Release,
    [switch]$StandIn
)

$ErrorActionPreference = 'Stop'
$repo = Resolve-Path (Join-Path $PSScriptRoot '..\..')
Set-Location $repo
. (Join-Path $PSScriptRoot '_standin.ps1')

$exe = if ($Release) { 'target\release\driveviewer.exe' } else { 'target\debug\driveviewer.exe' }
$size = '1440x1000'
$scriptJson = 'target\accept-colors-events.json'
$failures = New-Object System.Collections.Generic.List[string]
$summary = New-Object System.Collections.Generic.List[string]

class AcceptAbort : System.Exception { AcceptAbort([string]$m) : base($m) {} }

function Abort($msg) { throw [AcceptAbort]::new($msg) }
function Check([bool]$ok, [string]$what) {
    if ($ok) {
        Write-Host "  ok   $what" -ForegroundColor Green
    } else {
        Write-Host "  FAIL $what" -ForegroundColor Red
        $script:failures.Add($what)
    }
}

function Run-Headless([string]$name, [double]$at, $events, [string]$SnapPath) {
    $tree = "target\accept-colors-$name.json"
    $err = "target\accept-colors-$name.err"
    Remove-Item $tree, $err -ErrorAction SilentlyContinue
    $argList = @('--tree', $tree, '--size', $size, '--theme', 'dark', '--at', "$at")
    if ($SnapPath) { $argList = @('--snap', $SnapPath) + $argList }
    if ($events) {
        $json = @{ events = @($events) } | ConvertTo-Json -Depth 5
        [IO.File]::WriteAllText((Join-Path $repo $scriptJson), $json)
        $argList += @('--script', $scriptJson)
    }
    $env:DV_TIMING = '1'
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $quoted = $argList | ForEach-Object { if ($_ -match '\s') { '"' + $_ + '"' } else { $_ } }
    $p = Start-Process -FilePath $exe -ArgumentList $quoted -PassThru -NoNewWindow -Wait `
        -RedirectStandardError $err -RedirectStandardOutput "target\accept-colors-$name.out"
    Write-Host ("run {0}: --at {1}, {2:N1} s wall, exit {3}" -f $name, $at, $sw.Elapsed.TotalSeconds, $p.ExitCode)
    $log = if (Test-Path $err) { @(Get-Content $err) } else { @() }
    $panic = $log | Where-Object { $_ -match 'panicked|^script: ' } | Select-Object -First 1
    if ($p.ExitCode -ne 0 -or $panic) {
        $log | Select-Object -Last 15 | ForEach-Object { Write-Host "    $_" }
        Abort "run $name failed (exit $($p.ExitCode)) $panic"
    }
    if (-not (Test-Path $tree)) { Abort "run $name wrote no tree at $tree" }
    $elements = @((Get-Content $tree -Raw | ConvertFrom-Json).elements)
    return [pscustomobject]@{ Log = $log; Elements = $elements }
}

function Has-Key($elements, [string]$key) {
    [bool]($elements | Where-Object { $_.key -eq $key } | Select-Object -First 1)
}

function Keys-Matching($elements, [string]$regex) {
    ,@($elements | Where-Object { $_.key -and $_.key -match $regex } | ForEach-Object { $_.key } | Select-Object -Unique)
}

function Tap([double]$t, [string]$key) { @{ t = $t; type = 'tap'; key = $key } }

function Run-Acceptance {
    Write-Host 'Building dv-app...'
    if ($Release) { cargo build -q --release -p dv-app } else { cargo build -q -p dv-app }
    if ($LASTEXITCODE -ne 0) { Abort 'cargo build failed' }

    # --- 1. Cold index --------------------------------------------------------------------
    Write-Host 'Cold index:'
    $r1 = Run-Headless 'cold' $ColdAt $null
    $idx = $r1.Log | Where-Object { $_ -match '^dv: color index (\d+) entries' } | Select-Object -Last 1
    $pal = $r1.Log | Where-Object { $_ -match '^dv: palette in (\d+) ms' } | Select-Object -Last 1
    $entries = -1
    if ($idx -and $idx -match '^dv: color index (\d+) entries') { $entries = [int]$Matches[1]; Write-Host "  $idx" }
    if ($pal) { Write-Host "  $pal" }
    $summary.Add("color index: $entries entries (cold, --at $ColdAt)")
    if ($pal -and $pal -match '(\d+) ms') { $summary.Add("palette: $($Matches[1]) ms") }
    if ($StandIn) {
        Check ($entries -ge 15) "color index reaches the stand-in's 15 photos ($entries)"
    } else {
        Check ($entries -ge 0) "a 'dv: color index' line was logged ($entries)"
    }
    Check ([bool]$pal) "a 'dv: palette in <ms> ms' line was logged"
    # This drive's serial (other attached drives, such as F: beside a stand-in, also show).
    $letter = $Root.Substring(0, 1).ToUpper()
    $headEl = $r1.Elements | Where-Object { ($_.text -eq "${letter}:" -or $_.text -eq "Drive $letter") -and $_.path -match '/drive-head-([0-9A-F]{8})/' } | Select-Object -First 1
    if (-not $headEl) { Abort "no drive-head-* for ${letter}: in the Library tree" }
    $null = $headEl.path -match '/drive-head-([0-9A-F]{8})/'
    $serial = $Matches[1]
    Write-Host "  ${letter}: is serial $serial"

    # --- 2. Palette strip ------------------------------------------------------------------
    Write-Host 'Palette:'
    $nav = @(Tap 8 'nav-colors')
    $r2 = Run-Headless 'palette' 14 $nav
    $pals = Keys-Matching $r2.Elements '^pal-\d+$'
    Write-Host "  swatches: $($pals.Count)"
    if ($StandIn) { Check ($pals.Count -ge 3) "at least 3 pal-* swatches ($($pals.Count))" }
    else { Check ($pals.Count -eq 14) "14 pal-* swatches ($($pals.Count))" }
    if ($pals.Count -eq 0) { Abort 'no pal-* swatch to search' }
    $pick = "pal-$([Math]::Min(3, $pals.Count - 1))"
    Write-Host "  picked $pick"
    $summary.Add("palette swatches: $($pals.Count); searched $pick")

    # --- 3. Query -------------------------------------------------------------------------
    Write-Host 'Query:'
    $q = $nav + @(Tap 10 $pick)
    $r3 = Run-Headless 'query' 14 $q -SnapPath 'target\accept-colors.png'
    $els = $r3.Elements
    Check (Has-Key $els 'colors-view') 'colors-view exists'
    $cres = Keys-Matching $els '^cres-'
    Check ($cres.Count -ge 1) "at least one cres-* tile ($($cres.Count))"
    $mine = Keys-Matching $els "^cres-$serial-"
    Write-Host "  cres-* tiles: $($cres.Count), $($mine.Count) on ${letter}:"
    $head = $els | Where-Object { $_.text -and $_.text -match ' leads in [\d,]+ photos?$' } | Select-Object -First 1
    Check ([bool]$head) 'a "<Name> leads in N photo(s)" header'
    if ($head) { Write-Host "  $($head.text)"; $summary.Add("header: $($head.text)") }
    $ql = $r3.Log | Where-Object { $_ -match '^dv: color query (\d+) hits in (\d+) ms' } | Select-Object -Last 1
    Check ([bool]$ql) "a 'dv: color query <n> hits in <ms> ms' line was logged"
    if ($ql -and $ql -match '^dv: color query (\d+) hits in (\d+) ms') {
        $qms = [int]$Matches[2]
        Write-Host "  $ql"
        $summary.Add("color query: $($Matches[1]) hits in $qms ms")
        $all = @($r3.Log | Where-Object { $_ -match '^dv: color query \d+ hits in (\d+) ms' } | ForEach-Object { [int]($_ -replace '^.* in (\d+) ms.*$', '$1') } | Sort-Object)
        $stats = "{0} queries this run: min {1}, median {2}, max {3} ms" -f $all.Count, $all[0], $all[[int][Math]::Floor($all.Count / 2)], $all[-1]
        Write-Host "  $stats"
        $summary.Add($stats)
        if (-not $StandIn) { Check ($qms -lt 50) "color query under 50 ms ($qms)" }
    }
    $adds = Keys-Matching $els '(^|-)cadd-'
    if ($adds.Count -eq 0) { Abort 'no cadd-* button in the query tree' }
    # Prefer a photo on this drive.
    $add = @(@($adds | Where-Object { $_ -match "(^|-)cadd-$serial-" }) + $adds)[0]
    Write-Host "  cadd: $add"

    # --- 4. Collage -----------------------------------------------------------------------
    Write-Host 'Collage:'
    $c = $q + @(Tap 12 $add)
    $r4 = Run-Headless 'collage' 14 $c
    Check (Has-Key $r4.Elements 'tray-item-0') 'tray-item-0 exists after the cadd tap'

    # --- 5. Copy paths, Clear -------------------------------------------------------------
    Write-Host 'Copy paths and Clear:'
    $r5 = Run-Headless 'clear' 16 ($c + @((Tap 13 'tray-copy'), (Tap 14 'tray-clear')))
    Check $true 'tray-copy and tray-clear ran with no panic'
    Check (-not (Has-Key $r5.Elements 'tray-item-0')) 'tray-item-0 is gone after Clear'
    Check (Has-Key $r5.Elements 'colors-view') 'still on the Colors screen'
}

# --- Entry -------------------------------------------------------------------------------------
$exitCode = 0
$si = $null
$cacheDir = Join-Path $env:TEMP ("dv-accept-cache-" + [guid]::NewGuid().ToString('N').Substring(0, 8))
$prevCacheDir = $env:DV_CACHE_DIR
$prevTiming = $env:DV_TIMING
try {
    if ($StandIn) {
        $si = New-ColorStandIn
        $Root = $si.Root
    } elseif (-not (Test-Path $Root)) {
        Write-Host "drive not attached: $Root is missing. Plug in the 4TB SanDisk drive, pass -Root, or run with -StandIn." -ForegroundColor Yellow
        exit 2
    }
    New-Item -ItemType Directory -Force $cacheDir | Out-Null
    $env:DV_CACHE_DIR = $cacheDir
    Write-Host "cache: $cacheDir"
    Run-Acceptance
}
catch [AcceptAbort] {
    Write-Host "FAIL: $($_.Exception.Message)" -ForegroundColor Red
    $exitCode = 1
}
catch {
    Write-Host "FAIL: $($_.Exception.Message)" -ForegroundColor Red
    $exitCode = 1
}
finally {
    Remove-ColorStandIn $si
    if ($null -eq $prevCacheDir) { Remove-Item Env:\DV_CACHE_DIR -ErrorAction SilentlyContinue } else { $env:DV_CACHE_DIR = $prevCacheDir }
    if ($null -eq $prevTiming) { Remove-Item Env:\DV_TIMING -ErrorAction SilentlyContinue } else { $env:DV_TIMING = $prevTiming }
    Remove-Item -Recurse -Force -LiteralPath $cacheDir -ErrorAction SilentlyContinue
}

if ($exitCode -ne 0) { exit $exitCode }
Write-Host ''
$summary | ForEach-Object { Write-Host $_ }
if ($failures.Count -gt 0) {
    Write-Host ("FAIL: {0} assertion(s): {1}" -f $failures.Count, ($failures -join '; ')) -ForegroundColor Red
    exit 1
}
Write-Host 'PASS' -ForegroundColor Green
exit 0
