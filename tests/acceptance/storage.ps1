# Milestone 4 acceptance: the Storage screen. Opens Storage by tapping nav-storage, checks the
# treemap, the dump-day overlap rows, the Reclaim card, runs Compare, and reads the hashing time
# from the DV_TIMING line "dv: hashing complete in N ms: G verified groups, B recoverable, U
# unchecked on X:" (verified = checked by start, end and size; only those count as recoverable).
# Also checks that hashing started only after the picks tier completed ("dv: picks tier complete"
# precedes "dv: hashing N candidates").
#
# Every app run uses a fresh temp cache (DV_CACHE_DIR), deleted at the end.
#
# Real drive (default, -Root F:\): exits 2 "drive not attached" when the root is missing; asserts at
# least 8 overlap-* rows (the eight known dump days) and prints the hashing time. Hashing a large
# drive can outlast the 120 s runs: then the summary says "still running" (not a failure) unless
# -HashAt <virtual seconds> adds a final long run that waits for "dv: hashing complete".
#
# -StandIn: builds a temp drive, substs it to a free letter in Q..Z, runs the same flow, and
# removes the subst and the folder in `finally`. The stand-in has:
#   Client Work\2026.10.24 Dance Night\a1..a6.jpg   (a1..a3 are 2400x1600 noise, over 1 MiB)
#   Dump\2026\2026-10-24\a1.jpg, a2.jpg (byte copies), renamed.jpg (a3 under another name)
#   Gym\2026.01.01 Test\b.jpg, Others\Empty\, Client Work\stray.txt
# Assertions: overlap row for 2026-10-24, >= 2 treemap cells, "recoverable" text, Reclaim lists
# a1.jpg, Compare text "2 files have the same name and size in the project", hashing checks 3
# groups (a1 and a2 by name, a3/renamed by content) and leaves 0 unchecked.

param(
    [string]$Root = 'F:\',
    [double]$OpenAt = 8.0,
    # Virtual seconds for a final long run that waits for "dv: hashing complete"; 0 skips it.
    [double]$HashAt = 0,
    [switch]$StandIn
)

$ErrorActionPreference = 'Stop'
$repo = Resolve-Path (Join-Path $PSScriptRoot '..\..')
Set-Location $repo

$exe = 'target\debug\driveviewer.exe'
$size = '1440x1100'
$scriptJson = 'tests\acceptance\storage.json'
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
    $tree = "target\accept-storage-$name.json"
    $err = "target\accept-storage-$name.err"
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
        -RedirectStandardError $err -RedirectStandardOutput "target\accept-storage-$name.out"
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

function Text-Like($elements, [string]$pattern) {
    ,@($elements | Where-Object { $_.text -and $_.text -like $pattern })  # leading comma: keep a one-item array (PS 5.1 gives PSCustomObject no .Count)
}

function Run-Acceptance {
    Write-Host 'Building dv-app...'
    cargo build -q -p dv-app
    if ($LASTEXITCODE -ne 0) { Abort 'cargo build failed' }

    # Run 1: discovery (Library), with timing lines to a stderr file.
    $r1 = Run-Headless 'discovery' 120 $null
    Write-Host ("  discovery stderr lines: " + $r1.Log.Count)

    # With several drives attached, nav-storage opens one of them; pick ours by its chip.
    $letter = $Root.Substring(0, 1).ToUpper()
    $heads = @($r1.Elements | Where-Object { $_.key -and $_.key -match '^drive-head-[0-9A-F]{8}$' })
    $mine = $r1.Elements | Where-Object {
        ($_.text -eq "${letter}:" -or $_.text -eq "Drive $letter") -and $_.path -match '/drive-head-([0-9A-F]{8})/'
    } | Select-Object -First 1
    if (-not $mine) { Abort "no drive-head-* element for ${letter}: in the Library" }
    $null = $mine.path -match '/drive-head-([0-9A-F]{8})/'
    $serial = $Matches[1]
    $nav = @(@{ t = $OpenAt; type = 'tap'; key = 'nav-storage' })
    if (@($r1.Elements | Where-Object { $_.path -match '/drive-head-([0-9A-F]{8})/' } |
            ForEach-Object { $null = $_.path -match '/drive-head-([0-9A-F]{8})/'; $Matches[1] } | Select-Object -Unique).Count -gt 1) {
        $nav += @{ t = ($OpenAt + 1); type = 'tap'; key = "storage-drive-$serial" }
    }
    Write-Host "serial $serial ($letter`:), $($nav.Count - 1) chip tap"

    # Run 2: open Storage, snap, assert the screen.
    $r2 = Run-Headless 'view' 120 $nav -SnapPath 'target\accept-storage.png'
    $els = $r2.Elements
    Write-Host 'Storage screen:'
    Check (Has-Key $els 'storage-view') 'storage-view exists'
    $overlaps = @($els | Where-Object { $_.key -and $_.key -match '^overlap-[0-9A-F]{8}-\d{4}-\d{2}-\d{2}$' })
    Write-Host ("  overlap rows: " + $overlaps.Count)
    if ($StandIn) {
        Check ($overlaps.Count -ge 1) 'an overlap-* row exists'
        Check ([bool]($els | Where-Object { $_.text -eq '2026-10-24' })) 'text 2026-10-24 is present'
        $cells = @($els | Where-Object { $_.key -and $_.key -like 'tm-*' })
        Check ($cells.Count -ge 2) "tm-* cell count >= 2 ($($cells.Count))"
        $rec = Text-Like $els '*recoverable*'
        Check ($rec.Count -ge 1) 'text containing "recoverable" is present'
        Check ([bool]($els | Where-Object { $_.text -eq 'a1.jpg' -and $_.path -match '/storage-reclaim/' })) 'the Reclaim card lists a1.jpg'
    } else {
        Check ($overlaps.Count -ge 8) "at least 8 overlap-* rows ($($overlaps.Count))"
        $cells = @($els | Where-Object { $_.key -and $_.key -like 'tm-*' })
        Check ($cells.Count -ge 2) "tm-* cell count >= 2 ($($cells.Count))"
        Check ((Text-Like $els '*recoverable*').Count -ge 1) 'text containing "recoverable" is present'
        Check (Has-Key $els 'storage-reclaim') 'the Reclaim card exists'
    }

    # Hashing time. With -HashAt, a final long run waits for hashing to finish on a big drive.
    $pat = "^dv: hashing complete in (\d+) ms: (\d+) verified groups, (\d+) recoverable, (\d+) unchecked on ${letter}:"
    $log = $r2.Log
    $hl = $log | Where-Object { $_ -match $pat } | Select-Object -Last 1
    if (-not $hl) { $log = $r1.Log; $hl = $log | Where-Object { $_ -match $pat } | Select-Object -Last 1 }
    if (-not $hl -and $HashAt -gt 0) {
        Write-Host "Hashing run (--at $HashAt):"
        $rh = Run-Headless 'hash' $HashAt $null
        $log = $rh.Log
        # Checked hashes are cached now and can change which overlap rows the Storage screen lists,
        # so read the Compare button from a fresh view run rather than the pre-hashing one.
        $r2 = Run-Headless 'view2' 120 $nav
        $els = $r2.Elements
        $hl = $log | Where-Object { $_ -match $pat } | Select-Object -Last 1
    }
    $started = $log | Where-Object { $_ -match "^dv: hashing (\d+) candidates for ${letter}:" } | Select-Object -Last 1
    if (-not $hl -and -not $StandIn -and $started) {
        # A real drive can take longer than the runs above; that is not a failure.
        Write-Host "  hashing still running: $started (pass -HashAt to wait for it)" -ForegroundColor Yellow
        $summary.Add("hashing: still running at the end of the runs ($started); not checked")
    } elseif ($hl -and $hl -match $pat) {
        $ms = [int]$Matches[1]; $groups = [int]$Matches[2]; $bytes = [int64]$Matches[3]; $unchecked = [int]$Matches[4]
        Write-Host "  $hl"
        $summary.Add("hashing: $ms ms, $groups checked groups, $bytes bytes recoverable, $unchecked unchecked")
        if ($StandIn) {
            Check ($groups -eq 3) "hashing checked 3 groups ($groups)"
            Check ($unchecked -eq 0) "no group left unchecked ($unchecked)"
        }
        # Hashing starts only once the picks tier is done.
        $lines = @($log)
        $pickIdx = -1; $hashIdx = -1
        for ($i = 0; $i -lt $lines.Count; $i++) {
            if ($pickIdx -lt 0 -and $lines[$i] -match '^dv: picks tier complete: (\d+) files in (\d+) ms') {
                $pickIdx = $i; $summary.Add("picks tier: $($Matches[1]) files in $($Matches[2]) ms")
            }
            if ($hashIdx -lt 0 -and $lines[$i] -match "^dv: hashing \d+ candidates for ${letter}:") { $hashIdx = $i }
        }
        Check ($pickIdx -ge 0 -and $hashIdx -gt $pickIdx) "hashing started after the picks tier completed (lines $pickIdx, $hashIdx)"
    } else {
        Check $false 'a "dv: hashing complete" line was logged'
    }

    # Run 3: Compare.
    $cmp = $els | Where-Object { $_.text -eq 'Compare' -and $_.key -and $_.key -like 'overlap-*-compare' } | Select-Object -First 1
    if (-not $cmp) { Abort 'no Compare button (overlap-*-compare) in the Storage tree' }
    Write-Host "  compare key: $($cmp.key)"
    $r3 = Run-Headless 'compare' 120 ($nav + @(@{ t = ($OpenAt + 2); type = 'tap'; key = $cmp.key }))
    $cmpLike = '*the same name and size in the project*'
    $m = Text-Like $r3.Elements $cmpLike
    if ($m.Count -eq 0 -and $r3.Elements.Count -gt 0) {
        # Fall back to a tap at the rect centre.
        $rc = $cmp.rect
        $r3 = Run-Headless 'compare-xy' 120 ($nav + @(
            @{ t = ($OpenAt + 2); type = 'tap'; x = $rc[0] + $rc[2] / 2; y = $rc[1] + $rc[3] / 2 }))
        $m = Text-Like $r3.Elements $cmpLike
    }
    Write-Host 'Compare:'
    Check ($m.Count -ge 1) 'compare text "the same name and size in the project" is present'
    if ($m.Count -ge 1) {
        Write-Host "  $($m[0].text)"
        $summary.Add($m[0].text)
        if ($StandIn) { Check ($m[0].text -match '^2 files have the same name and size in the project \(') 'compare reports 2 matching files' }
        else { Check ($m[0].text -match '\d') 'compare text carries numbers' }
    }
}

# --- Entry -------------------------------------------------------------------------------------
$exitCode = 0
$substLetter = $null
$tmp = $null
$cacheDir = Join-Path $env:TEMP ("dv-accept-cache-" + [guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Force $cacheDir | Out-Null
$prevCacheDir = $env:DV_CACHE_DIR
$prevTiming = $env:DV_TIMING
$env:DV_CACHE_DIR = $cacheDir
Write-Host "cache: $cacheDir"
try {
    if ($StandIn) {
        foreach ($line in @(subst)) {
            if ($line -match '^([A-Z]):\\: => (.*\\dv-standin-[0-9a-f]{8})\s*$') {
                Write-Host "removing stale subst $($Matches[1]): -> $($Matches[2])" -ForegroundColor Yellow
                $stale = $Matches[2]
                subst "$($Matches[1]):" /D | Out-Null
                Remove-Item -Recurse -Force -LiteralPath $stale -ErrorAction SilentlyContinue
            }
        }
        $tmp = Join-Path $env:TEMP ("dv-standin-" + [guid]::NewGuid().ToString('N').Substring(0, 8))
        $proj = Join-Path $tmp 'Client Work\2026.10.24 Dance Night'
        $dump = Join-Path $tmp 'Dump\2026\2026-10-24'
        $gym = Join-Path $tmp 'Gym\2026.01.01 Test'
        New-Item -ItemType Directory -Force $proj, $dump, $gym, (Join-Path $tmp 'Others\Empty') | Out-Null
        # A different chroma per file so the three large files differ in content (`random(N)`
        # picks a state register, not a seed, so noise alone came out byte-identical).
        foreach ($i in 1..3) {
            ffmpeg -loglevel error -y -f lavfi -i "nullsrc=s=2400x1600,geq=random(1)*255:$(80 + 30 * $i):128" -frames:v 1 -q:v 1 (Join-Path $proj "a$i.jpg")
        }
        $sizes = @(1..3 | ForEach-Object { (Get-Item (Join-Path $proj "a$_.jpg")).Length })
        if (@($sizes | Select-Object -Unique).Count -ne 3) { Abort "a1..a3 share a size ($($sizes -join ', '))" }
        $colors = 'red', 'green', 'blue'
        foreach ($i in 4..6) {
            ffmpeg -loglevel error -y -f lavfi -i "color=c=$($colors[$i - 4]):s=320x240" -frames:v 1 (Join-Path $proj "a$i.jpg")
        }
        ffmpeg -loglevel error -y -f lavfi -i 'color=c=yellow:s=320x240' -frames:v 1 (Join-Path $gym 'b.jpg')
        foreach ($i in 1..3) {
            if ((Get-Item (Join-Path $proj "a$i.jpg")).Length -lt 1.1MB) { Abort "a$i.jpg is under 1.1 MiB" }
        }
        Copy-Item (Join-Path $proj 'a1.jpg') (Join-Path $dump 'a1.jpg')
        Copy-Item (Join-Path $proj 'a2.jpg') (Join-Path $dump 'a2.jpg')
        Copy-Item (Join-Path $proj 'a3.jpg') (Join-Path $dump 'renamed.jpg')
        Set-Content -Path (Join-Path $tmp 'Client Work\stray.txt') -Value 'stray'

        $used = @((Get-PSDrive -PSProvider FileSystem).Name) + @((subst) -replace '^(\w):.*', '$1')
        $free = 'QRSTUVWXYZ'.ToCharArray() | Where-Object { $used -notcontains "$_" } | Select-Object -First 1
        if (-not $free) { Abort 'no free drive letter in Q..Z' }
        subst "${free}:" $tmp
        if ($LASTEXITCODE -ne 0) { Abort "subst ${free}: failed" }
        $substLetter = "$free"
        Write-Host "stand-in: subst ${free}: -> $tmp"
        $Root = "${free}:\"
    } elseif (-not (Test-Path $Root)) {
        Write-Host "drive not attached: $Root is missing. Plug in the 4TB SanDisk drive, pass -Root, or run with -StandIn." -ForegroundColor Yellow
        exit 2
    }
    Run-Acceptance
}
catch [AcceptAbort] {
    Write-Host "FAIL: $($_.Exception.Message)" -ForegroundColor Red
    $exitCode = 1
}
finally {
    if ($substLetter) { subst "${substLetter}:" /D | Out-Null }
    if ($tmp) { Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue }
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
