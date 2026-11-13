# Milestone 5 acceptance: a drag out of the REAL app (driveviewer.exe) copies a photo into Explorer.
#
# 1. -StandIn builds the stand-in drive (tests\acceptance\_standin.ps1); otherwise -Root is used
#    (default F:\, exit 2 when missing). Always with a fresh temp DV_CACHE_DIR.
# 2. Two headless runs at the window's size in points (-W x -H): the Library tree (finds the
#    project's card-* rect) and the project tree after tapping that card (the first ptile-* rect).
#    These also warm the cache, so the windowed app starts with previews ready. Elements are
#    taken for -Root's drive serial only (other drives, such as F: beside a stand-in, are
#    ignored); with -Project auto (the default) the first card of that drive inside the window
#    is used, and a JPEG tile is preferred. Copying out of the drive only reads it.
# 3. Starts target\debug\driveviewer.exe windowed (DV_DRAG_TRACE=1, stderr to
#    target\accept-dragout-app.err), sizes its client area to W x H points at the screen's DPI,
#    places it at 0,0 and an Explorer window on an empty temp folder to its right.
# 4. Drives the real mouse with SendInput: clicks the card, waits 2 s, presses on the first tile,
#    moves in 20 steps to Explorer's file area and releases. Polls 15 s for the JPEG.
# Passes when the copy exists with the source's size and the source is still there.
#
# Hands off the mouse while it runs (about 10 s of mouse movement); the cursor goes back where it
# was. Closes only its own app process and its own Explorer window.

param(
    [string]$Root = 'F:\',
    [string]$Bucket = 'Client Work',
    # 'auto': the first project card of the drive that sits inside the window.
    [string]$Project = 'auto',
    [int]$W = 1100,
    [int]$H = 760,
    [switch]$StandIn
)

$ErrorActionPreference = 'Stop'
$repo = Resolve-Path (Join-Path $PSScriptRoot '..\..')
Set-Location $repo
. (Join-Path $PSScriptRoot '_standin.ps1')

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class DvApp {
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
    [StructLayout(LayoutKind.Sequential)] struct MOUSEINPUT { public int dx, dy; public uint mouseData, dwFlags, time; public IntPtr extra; }
    [StructLayout(LayoutKind.Sequential)] struct INPUT { public uint type; public MOUSEINPUT mi; }
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr h, ref POINT p);
    [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern uint GetDpiForSystem();
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int cx, int cy, uint flags);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int cmd);
    [DllImport("user32.dll")] public static extern bool GetCursorPos(out POINT p);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern int GetSystemMetrics(int i);
    [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr ctx);
    [DllImport("user32.dll")] public static extern IntPtr WindowFromPoint(POINT p);
    [DllImport("user32.dll")] public static extern IntPtr GetAncestor(IntPtr h, uint flags);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassName(IntPtr h, System.Text.StringBuilder s, int n);
    public delegate bool EnumProc(IntPtr h, IntPtr l);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc p, IntPtr l);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr h, System.Text.StringBuilder s, int n);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    // The process's visible top-level window with this title. Process.MainWindowHandle can name
    // the "PseudoConsoleWindow" that redirected output brings along instead of the app window.
    public static IntPtr FindByTitle(uint pid, string title) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((h, l) => {
            uint p; GetWindowThreadProcessId(h, out p);
            if (p != pid || !IsWindowVisible(h)) return true;
            var t = new System.Text.StringBuilder(256);
            GetWindowText(h, t, 256);
            if (t.ToString() == title) { found = h; return false; }
            return true;
        }, IntPtr.Zero);
        return found;
    }
    public static string ClassAt(int x, int y) {
        POINT p; p.X = x; p.Y = y;
        var sb = new System.Text.StringBuilder(256);
        GetClassName(WindowFromPoint(p), sb, 256);
        return sb.ToString();
    }
    [DllImport("user32.dll")] static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
    public static bool Front(IntPtr h) {
        keybd_event(0x12, 0, 0, UIntPtr.Zero);
        keybd_event(0x12, 0, 2, UIntPtr.Zero);
        return SetForegroundWindow(h);
    }
    [DllImport("user32.dll", SetLastError = true)] static extern uint SendInput(uint n, INPUT[] inputs, int size);
    const uint MOVE = 0x0001, LEFTDOWN = 0x0002, LEFTUP = 0x0004, ABSOLUTE = 0x8000, VIRTUALDESK = 0x4000;
    static int Norm(int v, int origin, int extent) { return (int)Math.Round((v - origin) * 65535.0 / (extent - 1)); }
    public static uint Mouse(int x, int y, uint buttons) {
        int vx = GetSystemMetrics(76), vy = GetSystemMetrics(77), vw = GetSystemMetrics(78), vh = GetSystemMetrics(79);
        INPUT[] i = new INPUT[1];
        i[0].type = 0;
        i[0].mi.dx = Norm(x, vx, vw);
        i[0].mi.dy = Norm(y, vy, vh);
        i[0].mi.dwFlags = MOVE | ABSOLUTE | VIRTUALDESK | buttons;
        uint sent = SendInput(1, i, Marshal.SizeOf(typeof(INPUT)));
        if (sent != 1) throw new Exception("SendInput refused the input (error " + Marshal.GetLastWin32Error() + ")");
        return sent;
    }
    public static void Move(int x, int y) { Mouse(x, y, 0); }
    public static void Down(int x, int y) { Mouse(x, y, LEFTDOWN); }
    public static void Up(int x, int y) { Mouse(x, y, LEFTUP); }
}
'@

# Per-monitor-v2 DPI awareness: window rects, ClientToScreen and SendInput all in physical pixels.
[DvApp]::SetProcessDpiAwarenessContext([IntPtr]::new(-4)) | Out-Null

$exe = 'target\debug\driveviewer.exe'
$size = "${W}x${H}"
$scriptJson = 'target\accept-dragout-app-events.json'
$out = 'target\accept-dragout-app.out'
$err = 'target\accept-dragout-app.err'
$failed = $false
$pressed = $false
$shot = $null
function Fail($msg) { Write-Host "FAIL: $msg" -ForegroundColor Red; $script:failed = $true }

function Run-Headless([string]$name, [double]$at, $events) {
    $tree = "target\accept-dragout-app-$name.json"
    $herr = "target\accept-dragout-app-$name.err"
    Remove-Item $tree, $herr -ErrorAction SilentlyContinue
    $argList = @('--tree', $tree, '--size', $size, '--theme', 'dark', '--at', "$at")
    if ($events) {
        $json = @{ events = @($events) } | ConvertTo-Json -Depth 5
        [IO.File]::WriteAllText((Join-Path $repo $scriptJson), $json)
        $argList += @('--script', $scriptJson)
    }
    $quoted = $argList | ForEach-Object { if ($_ -match '\s') { '"' + $_ + '"' } else { $_ } }
    $p = Start-Process -FilePath $exe -ArgumentList $quoted -PassThru -NoNewWindow -Wait `
        -RedirectStandardError $herr -RedirectStandardOutput "target\accept-dragout-app-$name.out"
    $log = if (Test-Path $herr) { @(Get-Content $herr) } else { @() }
    $bad = $log | Where-Object { $_ -match 'panicked|^script: ' } | Select-Object -First 1
    if ($p.ExitCode -ne 0 -or $bad -or -not (Test-Path $tree)) { throw "headless run $name failed (exit $($p.ExitCode)) $bad" }
    return @((Get-Content $tree -Raw | ConvertFrom-Json).elements)
}

function Center($el) { $r = $el.rect; return @(($r[0] + $r[2] / 2), ($r[1] + $r[3] / 2)) }

$si = $null
$proc = $null
$shellWindow = $null
$target = $null
$cacheDir = Join-Path $env:TEMP ("dv-accept-cache-" + [guid]::NewGuid().ToString('N').Substring(0, 8))
$prevCacheDir = $env:DV_CACHE_DIR
$prevTrace = $env:DV_DRAG_TRACE
$cursor = New-Object DvApp+POINT
[DvApp]::GetCursorPos([ref]$cursor) | Out-Null
$mouseSeconds = 0.0
try {
    if ($StandIn) {
        $si = New-ColorStandIn
        $Root = $si.Root
    } elseif (-not (Test-Path $Root)) {
        Write-Host "drive not attached: $Root is missing. Pass -Root or run with -StandIn." -ForegroundColor Yellow
        exit 2
    }
    $others = @(Get-Process driveviewer -ErrorAction SilentlyContinue)
    if ($others.Count -gt 0) { throw "another driveviewer is running (pid $($others.Id -join ', ')); close it first" }
    New-Item -ItemType Directory -Force $cacheDir | Out-Null
    $env:DV_CACHE_DIR = $cacheDir

    Write-Host 'Building dv-app...'
    cargo build -q -p dv-app
    if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }

    # --- Headless layout at the same size --------------------------------------------------
    $letter = $Root.Substring(0, 1).ToUpper()
    $lib = Run-Headless 'library' 20 $null
    $head = $lib | Where-Object {
        ($_.text -eq "${letter}:" -or $_.text -eq "Drive $letter") -and $_.path -match '/drive-head-([0-9A-F]{8})/'
    } | Select-Object -First 1
    if (-not $head) { throw "no drive-head-* for ${letter}: in the Library tree" }
    $null = $head.path -match '/drive-head-([0-9A-F]{8})/'
    $serial = $Matches[1]
    if ($Project -eq 'auto') {
        # The first card of this drive whose centre is inside the window.
        $card = $lib | Where-Object { $_.key -and $_.key.StartsWith("card-$serial-") -and ($_.rect[1] + $_.rect[3] / 2) -lt ($H - 20) } | Select-Object -First 1
        if (-not $card) { throw "no card-$serial-* inside the ${H} pt window (the drive's shelf may be below another drive's)" }
        $cardKey = $card.key
    } else {
        $cardKey = "card-$serial-$Bucket-$Project"
        $card = $lib | Where-Object { $_.key -eq $cardKey } | Select-Object -First 1
        if (-not $card) { throw "no $cardKey in the Library tree" }
    }
    $proj = Run-Headless 'project' 14 @(@{ t = 8.0; type = 'tap'; key = $cardKey })
    $tiles = @($proj | Where-Object { $_.key -and $_.key -match "^ptile-$serial-" -and ($_.rect[1] + $_.rect[3] / 2) -lt ($H - 20) })
    # A JPEG when one is on screen (smaller and quicker to copy than a RAW), else the first tile.
    $tile = @($tiles | Where-Object { $_.key -match '\.jpe?g$' }) + $tiles | Select-Object -First 1
    if (-not $tile) { throw 'no ptile-* in the project tree' }
    $rel = $tile.key -replace '^ptile-[0-9A-F]{8}-', ''
    $source = Join-Path $Root $rel
    if (-not (Test-Path -LiteralPath $source)) { throw "the tile's source $source does not exist" }
    $srcSize = (Get-Item -LiteralPath $source).Length
    $cardPt = Center $card; $tilePt = Center $tile
    if ($cardPt[1] -gt $H -or $tilePt[1] -gt $H) { throw "card or tile is below the ${H} pt viewport" }
    Write-Host ("card {0} at {1:N0},{2:N0} pt; tile {3} at {4:N0},{5:N0} pt ({6} bytes)" -f $cardKey, $cardPt[0], $cardPt[1], $tile.key, $tilePt[0], $tilePt[1], $srcSize)

    # --- The real app ---------------------------------------------------------------------
    $env:DV_DRAG_TRACE = '1'
    Remove-Item $out, $err -ErrorAction SilentlyContinue
    $proc = Start-Process -FilePath $exe -PassThru -RedirectStandardOutput $out -RedirectStandardError $err
    $app = [IntPtr]::Zero
    $sw = [Diagnostics.Stopwatch]::StartNew()
    while ($app -eq [IntPtr]::Zero -and $sw.Elapsed.TotalSeconds -lt 20) {
        Start-Sleep -Milliseconds 200
        $proc.Refresh()
        if ($proc.HasExited) { throw "the app exited at once (exit $($proc.ExitCode))" }
        $app = [DvApp]::FindByTitle([uint32]$proc.Id, 'DriveViewer')
    }
    if ($app -eq [IntPtr]::Zero) { throw 'the app window never appeared' }
    [DvApp]::ShowWindow($app, 9) | Out-Null # SW_RESTORE
    Start-Sleep -Milliseconds 300
    $scale = [DvApp]::GetDpiForWindow($app) / 96.0
    # Size the client area to W x H points: add the non-client margins, if any.
    $wr = New-Object DvApp+RECT; $cr = New-Object DvApp+RECT
    $SWP_SHOWWINDOW = 0x0040
    # The margins can change once the window settles (0 on one run, 24x12 on others), so
    # measure and resize until the client area is right.
    $wantW = [int][Math]::Round($W * $scale); $wantH = [int][Math]::Round($H * $scale)
    foreach ($attempt in 1..4) {
        [DvApp]::GetWindowRect($app, [ref]$wr) | Out-Null
        [DvApp]::GetClientRect($app, [ref]$cr) | Out-Null
        if ($attempt -gt 1 -and [Math]::Abs($cr.Right - $wantW) -le 2 -and [Math]::Abs($cr.Bottom - $wantH) -le 2) { break }
        $padW = ($wr.Right - $wr.Left) - $cr.Right; $padH = ($wr.Bottom - $wr.Top) - $cr.Bottom
        [DvApp]::SetWindowPos($app, [IntPtr]::Zero, 0, 0, $wantW + $padW, $wantH + $padH, $SWP_SHOWWINDOW) | Out-Null
        Start-Sleep -Milliseconds 500
    }
    [DvApp]::GetWindowRect($app, [ref]$wr) | Out-Null
    [DvApp]::GetClientRect($app, [ref]$cr) | Out-Null
    $origin = New-Object DvApp+POINT
    [DvApp]::ClientToScreen($app, [ref]$origin) | Out-Null
    Write-Host ("app: dpi scale {0}, window {1},{2}-{3},{4}, client {5}x{6} px = {7:N1}x{8:N1} pt at {9},{10}" -f `
            $scale, $wr.Left, $wr.Top, $wr.Right, $wr.Bottom, $cr.Right, $cr.Bottom, ($cr.Right / $scale), ($cr.Bottom / $scale), $origin.X, $origin.Y)
    if ([Math]::Abs($cr.Right / $scale - $W) -gt 2 -or [Math]::Abs($cr.Bottom / $scale - $H) -gt 2) {
        throw "client area is not ${W}x${H} pt (screen too small?)"
    }
    Start-Sleep -Seconds 8 # scan and previews

    # Explorer on an empty folder, to the right of the app.
    $target = Join-Path $env:TEMP ('dv-dragout-app-target-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
    New-Item -ItemType Directory -Force $target | Out-Null
    $targetName = Split-Path -Leaf $target
    Start-Process explorer.exe -ArgumentList "`"$target`""
    $shell = New-Object -ComObject Shell.Application
    $sw.Restart()
    while (-not $shellWindow -and $sw.Elapsed.TotalSeconds -lt 10) {
        Start-Sleep -Milliseconds 200
        foreach ($win in @($shell.Windows())) {
            try { if ((Split-Path -Leaf $win.Document.Folder.Self.Path) -eq $targetName) { $shellWindow = $win } } catch {}
        }
    }
    if (-not $shellWindow) { throw 'the Explorer window never appeared' }
    $explorer = [IntPtr]::new([long]$shellWindow.HWND)
    Start-Sleep -Milliseconds 500
    $screenW = [DvApp]::GetSystemMetrics(0)
    $ex = $wr.Right + 10
    $ew = [Math]::Max(500, $screenW - $ex)
    if ($ex + 300 -gt $screenW) { $ex = $screenW - $ew }
    [DvApp]::ShowWindow($explorer, 9) | Out-Null
    [DvApp]::SetWindowPos($explorer, [IntPtr]::Zero, $ex, 100, $ew, [int](($wr.Bottom - $wr.Top) * 0.8), $SWP_SHOWWINDOW) | Out-Null
    $e = New-Object DvApp+RECT
    [DvApp]::GetWindowRect($explorer, [ref]$e) | Out-Null
    Write-Host ("explorer {0},{1}-{2},{3}" -f $e.Left, $e.Top, $e.Right, $e.Bottom)

    $cx = $origin.X + [int]($cardPt[0] * $scale); $cy = $origin.Y + [int]($cardPt[1] * $scale)
    $sx = $origin.X + [int]($tilePt[0] * $scale); $sy = $origin.Y + [int]($tilePt[1] * $scale)
    $tx = [int]($e.Left + ($e.Right - $e.Left) * 0.6); $ty = [int]($e.Top + ($e.Bottom - $e.Top) * 0.65)
    # Bring Explorer then the app forward, and check nothing covers the three points. Windows may
    # refuse the foreground to a background script now and then, so try a few times.
    $covered = $null
    foreach ($attempt in 1..5) {
        [DvApp]::Front($explorer) | Out-Null
        Start-Sleep -Milliseconds 200
        [DvApp]::Front($app) | Out-Null
        Start-Sleep -Milliseconds 600
        $covered = $null
        foreach ($check in @(@($cx, $cy, $app, 'the card'), @($sx, $sy, $app, 'the tile'), @($tx, $ty, $explorer, 'Explorer'))) {
            $pt = New-Object DvApp+POINT; $pt.X = $check[0]; $pt.Y = $check[1]
            $under = [DvApp]::GetAncestor([DvApp]::WindowFromPoint($pt), 2)
            if ($under -ne $check[2] -and -not $covered) {
                $who = Get-Process | Where-Object { $_.MainWindowHandle -eq $under } | Select-Object -First 1
                $covered = "another window covers {0} at {1},{2}: class {3}, process {4}" -f $check[3], $pt.X, $pt.Y, [DvApp]::ClassAt($pt.X, $pt.Y), $(if ($who) { "$($who.ProcessName) '$($who.MainWindowTitle)'" } else { "hwnd $under" })
            }
        }
        if (-not $covered) { break }
        Write-Host "  attempt ${attempt}: $covered" -ForegroundColor Yellow
    }
    if ($covered) { throw $covered }

    # --- Mouse ----------------------------------------------------------------------------
    $mouse = [Diagnostics.Stopwatch]::StartNew()
    [DvApp]::Move($cx, $cy); Start-Sleep -Milliseconds 150
    [DvApp]::Down($cx, $cy); Start-Sleep -Milliseconds 80
    [DvApp]::Up($cx, $cy)
    Start-Sleep -Seconds 2
    [DvApp]::Move($sx, $sy); Start-Sleep -Milliseconds 300
    [DvApp]::Down($sx, $sy); $pressed = $true; Start-Sleep -Milliseconds 120
    foreach ($k in 1..4) { [DvApp]::Move($sx + 5 * $k, $sy); Start-Sleep -Milliseconds 40 }
    $fx = $sx + 20
    foreach ($k in 1..20) {
        [DvApp]::Move([int]($fx + ($tx - $fx) * $k / 20), [int]($sy + ($ty - $sy) * $k / 20))
        Start-Sleep -Milliseconds 40
    }
    foreach ($k in 1..5) { [DvApp]::Move($tx + ($k % 2), $ty); Start-Sleep -Milliseconds 60 }
    # What sits under the drop point (DirectUIHWND is Explorer's file view), and a screenshot
    # held in memory: it is saved only when the run fails (it shows the whole desktop).
    Write-Host ("drop point {0},{1}: window class {2}" -f $tx, $ty, [DvApp]::ClassAt($tx, $ty))
    try {
        Add-Type -AssemblyName System.Drawing
        $shot = New-Object System.Drawing.Bitmap ([DvApp]::GetSystemMetrics(0)), ([DvApp]::GetSystemMetrics(1))
        $g = [System.Drawing.Graphics]::FromImage($shot)
        $g.CopyFromScreen(0, 0, 0, 0, $shot.Size)
        $g.Dispose()
    } catch { Write-Host "  (no screenshot: $($_.Exception.Message))" }
    [DvApp]::Up($tx, $ty); $pressed = $false
    $mouseSeconds = $mouse.Elapsed.TotalSeconds
    [DvApp]::SetCursorPos($cursor.X, $cursor.Y) | Out-Null
    Write-Host ("mouse interaction: {0:N1} s" -f $mouseSeconds)
    if ($mouseSeconds -ge 15) { Fail "mouse interaction took $mouseSeconds s" }

    $copied = Join-Path $target (Split-Path -Leaf $rel)
    $sw.Restart()
    while (-not (Test-Path -LiteralPath $copied) -and $sw.Elapsed.TotalSeconds -lt 15) { Start-Sleep -Milliseconds 100 }
    $jpgs = @(Get-ChildItem -LiteralPath $target -File -ErrorAction SilentlyContinue)
    if (Test-Path -LiteralPath $copied) {
        # Timing: milliseconds from mouse release to the file showing up in the target folder.
        Write-Host ("timing: release to file appearing {0:N0} ms; size at that moment {1} of {2} bytes" -f $sw.Elapsed.TotalMilliseconds, (Get-Item -LiteralPath $copied).Length, $srcSize)
        # Explorer creates the copy at full size at once and fills it in, so wait until it lets go
        # of the file (an exclusive open succeeds), then compare the size and the last 64 KiB.
        $done = $false
        while (-not $done -and $sw.Elapsed.TotalSeconds -lt 60) {
            try { ([IO.File]::Open($copied, 'Open', 'Read', 'None')).Dispose(); $done = $true } catch { Start-Sleep -Milliseconds 200 }
        }
        if (-not $done) { Fail 'Explorer still holds the copy after 60 s' }
        $got = (Get-Item -LiteralPath $copied).Length
        $tail = {
            param($path)
            $fs = [IO.File]::Open($path, 'Open', 'Read', 'ReadWrite')
            try {
                $n = [int][Math]::Min(65536, $fs.Length); $buf = New-Object byte[] $n
                $null = $fs.Seek(-$n, 'End'); $null = $fs.Read($buf, 0, $n)
                [BitConverter]::ToString([Security.Cryptography.SHA256]::Create().ComputeHash($buf))
            } finally { $fs.Dispose() }
        }
        if ((& $tail $copied) -ne (& $tail $source)) { Fail 'the copy''s last 64 KiB differ from the source' }
        Write-Host ("copied: {0} after {1:N1} s, {2} bytes" -f $copied, $sw.Elapsed.TotalSeconds, $got)
        if ($got -ne $srcSize) { Fail "copy is $got bytes, source $srcSize" }
    } else {
        Fail ("no {0} in the target after 15 s (folder holds: {1})" -f (Split-Path -Leaf $rel), (($jpgs | ForEach-Object Name) -join ', '))
    }
    if (Test-Path -LiteralPath $source) { Write-Host "source intact: $source" } else { Fail "the source is gone: $source" }
} catch {
    Fail $_.Exception.Message
} finally {
    # A run that died between press and release would leave the button down and an OLE drag
    # live on the desktop: release it over the app's own tile, which accepts no drop.
    if ($pressed) { [DvApp]::Up($sx, $sy); Write-Host 'released the button left down mid-drag' }
    if ($shot) {
        if ($failed) { try { $shot.Save((Join-Path $repo 'target\accept-dragout-app-drop.png')) } catch {} }
        $shot.Dispose()
    }
    [DvApp]::SetCursorPos($cursor.X, $cursor.Y) | Out-Null
    if ($shellWindow) { try { $shellWindow.Quit() } catch {} }
    if ($proc -and -not $proc.HasExited) {
        $proc.CloseMainWindow() | Out-Null
        if (-not $proc.WaitForExit(5000)) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue; Write-Host 'app killed after CloseMainWindow timed out' }
    }
    Start-Sleep -Milliseconds 500
    if ($target) { Remove-Item -Recurse -Force -LiteralPath $target -ErrorAction SilentlyContinue }
    Remove-ColorStandIn $si
    if ($null -eq $prevCacheDir) { Remove-Item Env:\DV_CACHE_DIR -ErrorAction SilentlyContinue } else { $env:DV_CACHE_DIR = $prevCacheDir }
    if ($null -eq $prevTrace) { Remove-Item Env:\DV_DRAG_TRACE -ErrorAction SilentlyContinue } else { $env:DV_DRAG_TRACE = $prevTrace }
    Remove-Item -Recurse -Force -LiteralPath $cacheDir -ErrorAction SilentlyContinue
    Write-Host '--- app stderr (dv-dragout / panics) ---'
    if (Test-Path $err) { Get-Content $err | Where-Object { $_ -match 'dv-dragout|drag|panick' } | Select-Object -Last 20 }
}

if ($failed) { exit 1 }
Write-Host 'PASS: the photo was dragged from the app into Explorer, same size, source intact' -ForegroundColor Green
exit 0
