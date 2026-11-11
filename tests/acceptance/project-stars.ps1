# Milestone 3 acceptance: open a project, star two files of one group that are not picks, check
# they show in the starred strip, that a fresh run leads the project's contact sheet with them and
# lists them on the Starred screen, then unstar them again and check the picks are back.
#
# Every app run uses a fresh temp cache (DV_CACHE_DIR), deleted at the end, so the user's real
# cache (stars and previews under %LOCALAPPDATA%\DriveViewer) is never read or written. The
# unstar step is a functional check, not a cleanup: it taps only the star buttons whose tile the
# tree reports as starred.
#
# Real drive (default): the "4TB SanDisk" at F:, project "Client Work\2026.10.24 Dance Night",
# group RAW. Exits 2 when -Root is not attached. Pass -Root/-Bucket/-Project/-Group for another
# drive or project with the same layout.
#
# -StandIn: builds a temp folder with "Client Work\2026.10.24 Dance Night\RAW\" (12 generated
# JPEGs) and "Gym\2026.01.01 Test\a.jpg", substs it to a free letter in Q..Z, runs the same
# assertions there, then removes the subst and the folder (also on failure). It first removes any
# stale subst left by an earlier stand-in run that was killed (a letter mapped to dv-standin-*).
#
# Taps go by element key through Rune's --script loader; keys with spaces and backslashes work.
# If a key tap fails ("script: no element with key"), the run is retried tapping the element's
# centre from the tree's rect (-TapBy xy forces that mode from the start).
#
# Headless runs: --at 120 lasts about 40 s of wall time; the whole script takes three to five
# minutes.

param(
    [string]$Root = 'F:\',
    [string]$Bucket = 'Client Work',
    [string]$Project = '2026.10.24 Dance Night',
    [string]$Group = 'auto',
    [double]$OpenAt = 8.0,
    [ValidateSet('key', 'xy')]
    [string]$TapBy = 'key',
    [switch]$StandIn
)

$ErrorActionPreference = 'Stop'
$repo = Resolve-Path (Join-Path $PSScriptRoot '..\..')
Set-Location $repo

$exe = 'target\debug\driveviewer.exe'
$size = '1440x900'
$scriptJson = 'tests\acceptance\project-stars.json'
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

# One headless run. Writes the event script (when given) to $scriptJson and returns the stderr
# lines, the parsed tree elements, and whether a key tap missed its element (Abort otherwise on
# any failure).
function Run-Headless([string]$name, [double]$at, $events, [switch]$Snap, [switch]$AllowKeyMiss) {
    $tree = "target\accept-$name.json"
    $err = "target\accept-$name.err"
    Remove-Item $tree, $err -ErrorAction SilentlyContinue
    $argList = @('--tree', $tree, '--size', $size, '--theme', 'dark', '--at', "$at")
    if ($Snap) { $argList = @('--snap', "target\project-$name.png") + $argList }
    if ($events) {
        $json = @{ events = @($events) } | ConvertTo-Json -Depth 5
        [IO.File]::WriteAllText((Join-Path $repo $scriptJson), $json)
        $argList += @('--script', $scriptJson)
    }
    $env:DV_TIMING = '1'
    $sw = [Diagnostics.Stopwatch]::StartNew()
    # Start-Process joins the list with spaces, so arguments with spaces are quoted.
    $quoted = $argList | ForEach-Object { if ($_ -match '\s') { '"' + $_ + '"' } else { $_ } }
    $p = Start-Process -FilePath $exe -ArgumentList $quoted -PassThru -NoNewWindow -Wait `
        -RedirectStandardError $err -RedirectStandardOutput "target\accept-$name.out"
    Write-Host ("run {0}: --at {1}, {2:N1} s wall, exit {3}" -f $name, $at, $sw.Elapsed.TotalSeconds, $p.ExitCode)
    $log = if (Test-Path $err) { @(Get-Content $err) } else { @() }
    $miss = $log | Where-Object { $_ -match '^script: no element with key' } | Select-Object -First 1
    if ($miss -and $AllowKeyMiss) {
        Write-Host "    $miss" -ForegroundColor Yellow
        return [pscustomobject]@{ Log = $log; Elements = @(); KeyMiss = $true }
    }
    $panic = $log | Where-Object { $_ -match 'panicked|^script: ' } | Select-Object -First 1
    if ($p.ExitCode -ne 0 -or $panic) {
        $log | Select-Object -Last 15 | ForEach-Object { Write-Host "    $_" }
        Abort "run $name failed (exit $($p.ExitCode)) $panic"
    }
    if (-not (Test-Path $tree)) { Abort "run $name wrote no tree at $tree" }
    $elements = @((Get-Content $tree -Raw | ConvertFrom-Json).elements)
    return [pscustomobject]@{ Log = $log; Elements = $elements; KeyMiss = $false }
}

# A tap event on $key: by key, or (xy mode) at the centre of its rect in $elements.
function Tap([double]$t, [string]$key, $elements) {
    if ($script:TapBy -eq 'key') { return @{ t = $t; type = 'tap'; key = $key } }
    $el = $elements | Where-Object { $_.key -eq $key } | Select-Object -First 1
    if (-not $el) { Abort "no $key in the tree to tap by x,y" }
    $r = $el.rect
    return @{ t = $t; type = 'tap'; x = $r[0] + $r[2] / 2; y = $r[1] + $r[3] / 2 }
}

# The last ordered picks line for the project, as a list of rel_paths ($null when none).
function Last-Picks($log) {
    $prefix = "dv: picks $Bucket/${Project}: "
    $line = $log | Where-Object { $_.StartsWith($prefix) } | Select-Object -Last 1
    if (-not $line) { return $null }
    return @($line.Substring($prefix.Length) -split ', ')
}

function Has-Key($elements, [string]$key) {
    [bool]($elements | Where-Object { $_.key -eq $key } | Select-Object -First 1)
}

function Run-Acceptance {
    $projDir = Join-Path $Root (Join-Path $Bucket $Project)
    if (-not (Test-Path -LiteralPath $projDir)) { Abort "no project folder at $projDir" }
    $letter = $Root.Substring(0, 1).ToUpper()
    $shortName = $Project -replace '^\d{4}\.\d{2}\.\d{2}\s+', ''

    Write-Host 'Building dv-app...'
    cargo build -q -p dv-app
    if ($LASTEXITCODE -ne 0) { Abort 'cargo build failed' }

    # --- Run 1: discovery ------------------------------------------------------------------
    $r1 = Run-Headless 'tree0' 120 $null
    $head = $r1.Elements | Where-Object {
        ($_.text -eq "${letter}:" -or $_.text -eq "Drive $letter") -and $_.path -match '/drive-head-([0-9A-F]{8})/'
    } | Select-Object -First 1
    if (-not $head) { Abort "no drive-head-* element for ${letter}: in the Library" }
    $null = $head.path -match '/drive-head-([0-9A-F]{8})/'
    $serial = $Matches[1]
    $cardKey = "card-$serial-$Bucket-$Project"
    if (-not (Has-Key $r1.Elements $cardKey)) { Abort "no $cardKey in the Library tree" }
    $picks0 = Last-Picks $r1.Log
    if (-not $picks0) { Abort "no 'dv: picks $Bucket/${Project}:' line in run tree0" }
    Write-Host "serial $serial, card $cardKey"
    Write-Host ("picks before: " + ($picks0 -join ', '))

    # --- Run 2a: open the project and list its tiles ---------------------------------------
    $r2a = Run-Headless 'open' ($OpenAt + 4) @(Tap $OpenAt $cardKey $r1.Elements) -AllowKeyMiss
    if ($r2a.KeyMiss) {
        Write-Host 'key tap missed; switching to x,y taps from the tree rects' -ForegroundColor Yellow
        $script:TapBy = 'xy'
        $r2a = Run-Headless 'open' ($OpenAt + 4) @(Tap $OpenAt $cardKey $r1.Elements)
    }
    if (-not (Has-Key $r2a.Elements 'project-title')) { Abort 'the card tap did not open the Project screen' }
    if (Has-Key $r2a.Elements 'starred-strip') {
        Abort 'the project already has stars; this script only runs on a project with none (it would not know which stars to remove)'
    }
    $tilePrefix = "ptile-$serial-"
    # Group 'auto': the first group (document order) with two non-pick tiles that sit fully inside
    # the window (xy mode also leaves room for the strip, which pushes content down ~220 px).
    # A named group takes its first two non-pick tiles. Key taps do not depend on position, so
    # when no group qualifies in key mode the first two non-picks of any group are used.
    $slack = if ($script:TapBy -eq 'xy') { 220 } else { 0 }
    $winH = [int]($size -split 'x')[1]
    $tiles = @($r2a.Elements | Where-Object {
        $_.key -and $_.key.StartsWith($tilePrefix) -and $_.path -match '/group-\d+-' -and
        ($picks0 -notcontains $_.key.Substring($tilePrefix.Length))
    })
    $byGroup = [ordered]@{}
    foreach ($t in $tiles) {
        $null = $t.path -match '/(group-\d+-[^/]*)/'
        $g = $Matches[1]
        if ($Group -ne 'auto' -and $g -notmatch "^group-\d+-$([regex]::Escape($Group))$") { continue }
        if (-not $byGroup.Contains($g)) { $byGroup[$g] = @() }
        $byGroup[$g] += $t
    }
    $candidates = @()
    foreach ($g in $byGroup.Keys) {
        $fit = @($byGroup[$g] | Where-Object { $_.rect[1] -ge 0 -and $_.rect[1] + $_.rect[3] + $slack -le $winH })
        if ($Group -ne 'auto') { $candidates = @($byGroup[$g] | Select-Object -First 2); break }
        if ($fit.Count -ge 2) { $candidates = @($fit | Select-Object -First 2); break }
    }
    if ($candidates.Count -lt 2 -and $script:TapBy -eq 'key') {
        $candidates = @($tiles | Where-Object { $byGroup.Contains(($_.path -replace '^.*/(group-\d+-[^/]*)/.*$', '$1')) } | Select-Object -First 2)
    }
    if ($candidates.Count -lt 2) { Abort "fewer than two tappable non-pick ptile-* keys in group '$Group'" }
    $rels = @($candidates | ForEach-Object { $_.key.Substring($tilePrefix.Length) })
    if ($script:TapBy -eq 'xy') {
        foreach ($c in $candidates) {
            if ($c.rect[1] + $c.rect[3] + 220 -gt $winH) { Abort "tile $($c.key) sits too low to tap after the strip appears" }
        }
    }
    Write-Host ("starring: " + ($rels -join ', '))
    $starKeys = @($rels | ForEach-Object { "star-$serial-$_" })

    $starred = $false
    $firstMs = $null
    try {
        # --- Run 2b: star two files --------------------------------------------------------
        if ($script:TapBy -eq 'key') {
            $starEvents = @(
                (Tap $OpenAt $cardKey $null),
                (Tap ($OpenAt + 3) $starKeys[0] $null),
                (Tap ($OpenAt + 4) $starKeys[1] $null)
            )
            $starred = $true
            $r2 = Run-Headless 'starred' ($OpenAt + 12) $starEvents -Snap
        } else {
            # x,y mode: the first star adds the strip and moves the grid, so the second star is
            # tapped in a second run from the rects of a tree that already has the strip.
            $starred = $true
            $mid = Run-Headless 'starred-1' ($OpenAt + 6) @(
                (Tap $OpenAt $cardKey $r1.Elements), (Tap ($OpenAt + 3) $starKeys[0] $r2a.Elements))
            $r2 = Run-Headless 'starred' ($OpenAt + 12) @(
                (Tap $OpenAt $cardKey $r1.Elements), (Tap ($OpenAt + 3) $starKeys[1] $mid.Elements)) -Snap
        }
        Write-Host 'Run 2 (interaction):'
        $title = $r2.Elements | Where-Object { $_.key -eq 'project-title' } | Select-Object -First 1
        Check ([bool]$title -and $title.text -like "*$shortName*") "project-title reads '$($title.text)'"
        Check (Has-Key $r2.Elements 'starred-strip') 'starred-strip exists'
        foreach ($rel in $rels) { Check (Has-Key $r2.Elements "strip-ptile-$serial-$rel") "strip-ptile for $rel" }

        $opened = $r2.Log | Where-Object { $_ -match '^dv: project opened ' } | Select-Object -First 1
        $first = $r2.Log | Where-Object { $_ -match '^dv: first demand tile at (\d+) ms' } | Select-Object -First 1
        if ($first -match 'at (\d+) ms') { $firstMs = [int]$Matches[1] }
        Write-Host "  $opened"
        Write-Host "  $first"
        Check ($null -ne $firstMs -and $firstMs -le 1500) "first demand tile within 1,500 ms of the open ($firstMs ms; target 300 ms warm)"
        $summary.Add("open to first demand tile: $firstMs ms ($opened)")

        # --- Run 3: persistence ------------------------------------------------------------
        $r3 = Run-Headless 'persist' 60 @(Tap $OpenAt 'nav-starred' $r1.Elements)
        Write-Host 'Run 3 (persistence):'
        $picks3 = Last-Picks $r3.Log
        Write-Host ("  picks after: " + ($picks3 -join ', '))
        $lead = @($picks3 | Select-Object -First 2)
        Check ($lead.Count -eq 2 -and @($rels | Where-Object { $lead -contains $_ }).Count -eq 2) 'the two starred files lead the picks'
        Check (Has-Key $r3.Elements 'starred-view') 'starred-view exists'
        foreach ($rel in $rels) {
            $k = "ptile-$serial-$rel"
            Check ([bool]($r3.Elements | Where-Object { $_.key -eq $k -and $_.path -match '/starred-view/' })) "starred-view lists $k"
        }
        $summary.Add("picks after starring: " + ($lead -join ', '))
    }
    finally {
        if ($starred) {
            # --- Unstar: a functional check, driven by the current state -------------------
            # Open the project and tap only the test star buttons the tree reports as starred
            # (label "Unstar"), so a run that failed half way never toggles a star back on.
            Write-Host 'Unstar:'
            $cur = Run-Headless 'unstar-open' ($OpenAt + 4) @(Tap $OpenAt $cardKey $r1.Elements)
            $on = @($starKeys | Where-Object {
                    $k = $_
                    [bool]($cur.Elements | Where-Object { $_.key -eq $k -and $_.label -eq 'Unstar' } | Select-Object -First 1)
                })
            Write-Host ("  starred before the unstar: " + ($on -join ', '))
            Check ($on.Count -eq $starKeys.Count) "both test files read as starred ($($on.Count) of $($starKeys.Count))"
            if ($on.Count -eq 0) {
                $r4 = $cur
            } elseif ($script:TapBy -eq 'key') {
                $ev = @(Tap $OpenAt $cardKey $null)
                $t = $OpenAt + 3
                foreach ($k in $on) { $ev += Tap $t $k $null; $t += 1 }
                $r4 = Run-Headless 'unstar' ($OpenAt + 12) $ev
            } else {
                # x,y mode: each unstar moves the grid, so each tap reads its rect from the tree
                # of the run before.
                $i = 0
                foreach ($k in $on) {
                    $i++
                    $cur = Run-Headless "unstar-$i" ($OpenAt + 6) @(
                        (Tap $OpenAt $cardKey $r1.Elements), (Tap ($OpenAt + 3) $k $cur.Elements))
                }
                $r4 = $cur
            }
            $picks4 = Last-Picks $r4.Log
            Write-Host ("  picks after the unstar: " + ($picks4 -join ', '))
            $leadAfter = @($picks4 | Select-Object -First 2)
            Check (-not ($rels | Where-Object { $leadAfter -contains $_ })) 'the test stars no longer lead the picks'
            Check (($picks4 -join '|') -eq ($picks0 -join '|')) 'the picks are back to the original order'
            Check (-not (Has-Key $r4.Elements 'starred-strip')) 'no starred-strip after the unstar'
            $stillOn = @($starKeys | Where-Object {
                    $k = $_
                    [bool]($r4.Elements | Where-Object { $_.key -eq $k -and $_.label -eq 'Unstar' } | Select-Object -First 1)
                })
            Check ($stillOn.Count -eq 0) "every test star button reads Star again ($($stillOn.Count) still starred)"
            $summary.Add("picks after the unstar: " + ($leadAfter -join ', '))
        }
    }

    # Fresh process: the Starred screen must be empty of the test files.
    $r5 = Run-Headless 'verify' 60 @(Tap $OpenAt 'nav-starred' $r1.Elements)
    Write-Host 'Verify (fresh process):'
    $left = @($r5.Elements | Where-Object { $_.key -and $_.key.StartsWith($tilePrefix) -and $_.path -match '/starred-view/' } |
        ForEach-Object { $_.key.Substring($tilePrefix.Length) } | Where-Object { $rels -contains $_ })
    Check ($left.Count -eq 0) "no test stars left in the cache ($($left.Count) found)"
    $summary.Add("tap method: $script:TapBy")
}

# --- Entry -------------------------------------------------------------------------------------
$exitCode = 0
$substLetter = $null
$tmp = $null
# One isolated cache for every app run of this script: the runs share it (run 3 checks that
# run 2's stars persisted), and it is deleted at the end.
$cacheDir = Join-Path $env:TEMP ("dv-accept-cache-" + [guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Force $cacheDir | Out-Null
$prevCacheDir = $env:DV_CACHE_DIR
$env:DV_CACHE_DIR = $cacheDir
Write-Host "cache: $cacheDir"
try {
    if ($StandIn) {
        # Sweep: a stand-in run that was killed leaves its subst behind; drop any letter mapped
        # to a dv-standin-* folder, and the folder with it.
        foreach ($line in @(subst)) {
            if ($line -match '^([A-Z]):\\: => (.*\\dv-standin-[0-9a-f]{8})\s*$') {
                Write-Host "removing stale subst $($Matches[1]): -> $($Matches[2])" -ForegroundColor Yellow
                $stale = $Matches[2]
                subst "$($Matches[1]):" /D | Out-Null
                Remove-Item -Recurse -Force -LiteralPath $stale -ErrorAction SilentlyContinue
            }
        }
        $tmp = Join-Path $env:TEMP ("dv-standin-" + [guid]::NewGuid().ToString('N').Substring(0, 8))
        $raw = Join-Path $tmp 'Client Work\2026.10.24 Dance Night\RAW'
        $gym = Join-Path $tmp 'Gym\2026.01.01 Test'
        New-Item -ItemType Directory -Force $raw, $gym | Out-Null
        $colors = 'red', 'orange', 'yellow', 'green', 'teal', 'blue', 'navy', 'purple', 'magenta', 'brown', 'gray', 'white'
        for ($i = 0; $i -lt $colors.Count; $i++) {
            $out = Join-Path $raw ('DSC{0:D5}.JPG' -f ($i + 1))
            ffmpeg -loglevel error -y -f lavfi -i "color=c=$($colors[$i]):s=640x426" -frames:v 1 $out
        }
        ffmpeg -loglevel error -y -f lavfi -i 'color=c=red:s=640x426' -frames:v 1 (Join-Path $gym 'a.jpg')
        if (@(Get-ChildItem $raw -Filter *.JPG).Count -ne 12) { Abort 'ffmpeg could not make the 12 stand-in JPEGs' }

        $used = @((Get-PSDrive -PSProvider FileSystem).Name) + @((subst) -replace '^(\w):.*', '$1')
        $free = 'QRSTUVWXYZ'.ToCharArray() | Where-Object { $used -notcontains "$_" } | Select-Object -First 1
        if (-not $free) { Abort 'no free drive letter in Q..Z' }
        subst "${free}:" $tmp
        if ($LASTEXITCODE -ne 0) { Abort "subst ${free}: failed" }
        $substLetter = "$free"
        Write-Host "stand-in: subst ${free}: -> $tmp"
        $Root = "${free}:\"
        $Bucket = 'Client Work'
        $Project = '2026.10.24 Dance Night'
        $Group = 'RAW'
    } elseif (-not (Test-Path $Root)) {
        Write-Host "drive not attached: $Root is missing. Plug in the 4TB SanDisk drive, pass -Root for another letter, or run with -StandIn." -ForegroundColor Yellow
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
