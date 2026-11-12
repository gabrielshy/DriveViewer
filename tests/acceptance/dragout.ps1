# Milestone 5 acceptance: dragging a file out of the app copies it into an Explorer folder.
#
# Launches the `dragout` example (one "Drag me to Explorer" element, dragging a temp file it
# creates at startup), opens Explorer on a fresh empty temp folder, places both windows side by
# side, then drives the real mouse with SendInput: press on the element, move in steps to the
# Explorer file area, release. Passes when the file appears in the folder within 5 s AND the
# source file still exists (the drag only ever offers copy).
#
# This moves the real mouse cursor for a few seconds; don't touch the mouse while it runs. The
# cursor goes back where it was afterwards. Output of the example (with DV_DRAG_TRACE=1) lands in
# target\accept-dragout.out / .err.

$ErrorActionPreference = 'Stop'
$root = Resolve-Path (Join-Path $PSScriptRoot '..\..')
Set-Location $root

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class DvInput {
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
    [StructLayout(LayoutKind.Sequential)] struct MOUSEINPUT { public int dx, dy; public uint mouseData, dwFlags, time; public IntPtr extra; }
    // 40 bytes on x64, the size SendInput insists on: MOUSEINPUT is the union's largest member.
    [StructLayout(LayoutKind.Sequential)] struct INPUT { public uint type; public MOUSEINPUT mi; }
    [DllImport("user32.dll", SetLastError = true)] public static extern IntPtr FindWindow(string cls, string title);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int cx, int cy, uint flags);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int cmd);
    [DllImport("user32.dll")] public static extern bool GetCursorPos(out POINT p);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern int GetSystemMetrics(int i);
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")] public static extern IntPtr WindowFromPoint(POINT p);
    [DllImport("user32.dll")] public static extern IntPtr GetAncestor(IntPtr h, uint flags);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);

    // Windows only lets the foreground process hand the foreground on; a tap of Alt (the
    // documented way input unlocks it) lets this script bring a window forward.
    public static bool Front(IntPtr h) {
        keybd_event(0x12, 0, 0, UIntPtr.Zero);
        keybd_event(0x12, 0, 2, UIntPtr.Zero);
        return SetForegroundWindow(h);
    }
    [DllImport("user32.dll", SetLastError = true)] static extern uint SendInput(uint n, INPUT[] inputs, int size);

    const uint MOVE = 0x0001, LEFTDOWN = 0x0002, LEFTUP = 0x0004, ABSOLUTE = 0x8000, VIRTUALDESK = 0x4000;

    static int Norm(int v, int origin, int extent) {
        return (int)Math.Round((v - origin) * 65535.0 / (extent - 1));
    }
    public static uint Mouse(int x, int y, uint buttons) {
        int vx = GetSystemMetrics(76), vy = GetSystemMetrics(77), vw = GetSystemMetrics(78), vh = GetSystemMetrics(79);
        INPUT[] i = new INPUT[1];
        i[0].type = 0;
        i[0].mi.dx = Norm(x, vx, vw);
        i[0].mi.dy = Norm(y, vy, vh);
        i[0].mi.dwFlags = MOVE | ABSOLUTE | VIRTUALDESK | buttons;
        return SendInput(1, i, Marshal.SizeOf(typeof(INPUT)));
    }
    public static uint Move(int x, int y) { return Mouse(x, y, 0); }
    public static uint Down(int x, int y) {
        uint sent = Mouse(x, y, LEFTDOWN);
        if (sent != 1) throw new Exception("SendInput refused the press (error " + Marshal.GetLastWin32Error() + ")");
        return sent;
    }
    public static uint Up(int x, int y) { return Mouse(x, y, LEFTUP); }
}
'@

# Physical pixels everywhere (window rectangles and SendInput agree on a scaled display).
[DvInput]::SetProcessDPIAware() | Out-Null

function Fail($msg) {
    Write-Host "FAIL: $msg" -ForegroundColor Red
    $script:failed = $true
}

$failed = $false
$exe = 'target\debug\examples\dragout.exe'
$out = 'target\accept-dragout.out'
$err = 'target\accept-dragout.err'
$source = Join-Path $env:TEMP 'dv-dragout-source\dv-dragout-test.txt'
$name = Split-Path $source -Leaf

Write-Host 'Building the dragout example...'
cargo build -q -p dv-app --example dragout
if ($LASTEXITCODE -ne 0) { Write-Host 'FAIL: cargo build failed' -ForegroundColor Red; exit 1 }

$target = Join-Path $env:TEMP ('dv-dragout-target-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Force $target | Out-Null
$targetName = Split-Path -Leaf $target
Remove-Item $out, $err -ErrorAction SilentlyContinue

$cursor = New-Object DvInput+POINT
[DvInput]::GetCursorPos([ref]$cursor) | Out-Null
$proc = $null
$shellWindow = $null
$topmost = [IntPtr]::new(-1)
$notTopmost = [IntPtr]::new(-2)
try {
    $env:DV_DRAG_TRACE = '1'
    $proc = Start-Process -FilePath $exe -PassThru -NoNewWindow -RedirectStandardOutput $out -RedirectStandardError $err

    # The example's window.
    $app = [IntPtr]::Zero
    $sw = [Diagnostics.Stopwatch]::StartNew()
    while ($app -eq [IntPtr]::Zero -and $sw.Elapsed.TotalSeconds -lt 20) {
        Start-Sleep -Milliseconds 100
        # [NullString]: PowerShell would pass $null as "" and match no class.
        $app = [DvInput]::FindWindow([NullString]::Value, 'DV dragout harness')
    }
    if ($app -eq [IntPtr]::Zero) { throw 'the example window never appeared' }

    # Explorer on the empty target folder; found through Shell.Application so closing it later
    # closes only this window (or tab), never the user's other Explorer windows.
    Start-Process explorer.exe -ArgumentList "`"$target`""
    $shell = New-Object -ComObject Shell.Application
    $sw.Restart()
    while (-not $shellWindow -and $sw.Elapsed.TotalSeconds -lt 10) {
        Start-Sleep -Milliseconds 200
        foreach ($w in @($shell.Windows())) {
            # By the unique folder name: %TEMP% may be a short (8.3) path, Explorer's is long.
            try { if ((Split-Path -Leaf $w.Document.Folder.Self.Path) -eq $targetName) { $shellWindow = $w } } catch {}
        }
    }
    if (-not $shellWindow) { throw 'the Explorer window never appeared' }
    $explorer = [IntPtr]::new([long]$shellWindow.HWND)
    Start-Sleep -Milliseconds 500

    # Side by side, above everything else for the duration of the test.
    $SWP_NOSIZE = 0x0001; $SWP_SHOWWINDOW = 0x0040
    [DvInput]::ShowWindow($explorer, 9) | Out-Null # SW_RESTORE
    [DvInput]::SetWindowPos($app, $topmost, 80, 120, 0, 0, $SWP_NOSIZE -bor $SWP_SHOWWINDOW) | Out-Null
    $a = New-Object DvInput+RECT
    [DvInput]::GetWindowRect($app, [ref]$a) | Out-Null
    [DvInput]::SetWindowPos($explorer, $topmost, $a.Right + 40, 120, 900, 640, $SWP_SHOWWINDOW) | Out-Null
    # Explorer forward first, then the example, so both sit above everything else.
    [DvInput]::Front($explorer) | Out-Null
    Start-Sleep -Milliseconds 200
    [DvInput]::Front($app) | Out-Null
    Start-Sleep -Milliseconds 600
    $e = New-Object DvInput+RECT
    [DvInput]::GetWindowRect($app, [ref]$a) | Out-Null
    [DvInput]::GetWindowRect($explorer, [ref]$e) | Out-Null
    Write-Host ("example  {0},{1} - {2},{3}" -f $a.Left, $a.Top, $a.Right, $a.Bottom)
    Write-Host ("explorer {0},{1} - {2},{3}" -f $e.Left, $e.Top, $e.Right, $e.Bottom)

    # Press in the middle of the example (the element is centred), lower half of Explorer's
    # file area as the drop point.
    $sx = [int](($a.Left + $a.Right) / 2); $sy = [int](($a.Top + $a.Bottom) / 2) + 10
    $tx = [int]($e.Left + ($e.Right - $e.Left) * 0.65); $ty = [int]($e.Top + ($e.Bottom - $e.Top) * 0.6)
    foreach ($check in @(@($sx, $sy, $app, 'the example'), @($tx, $ty, $explorer, 'Explorer'))) {
        $pt = New-Object DvInput+POINT; $pt.X = $check[0]; $pt.Y = $check[1]
        $under = [DvInput]::GetAncestor([DvInput]::WindowFromPoint($pt), 2) # GA_ROOT
        if ($under -ne $check[2]) { throw "another window covers $($check[3]) at $($pt.X),$($pt.Y)" }
    }

    [DvInput]::Move($sx, $sy) | Out-Null
    Start-Sleep -Milliseconds 150
    [DvInput]::Down($sx, $sy) | Out-Null
    Start-Sleep -Milliseconds 120
    # A few short steps first, past the 6 pt threshold, so the drag starts near the element.
    foreach ($k in 1..4) {
        [DvInput]::Move($sx + 5 * $k, $sy) | Out-Null
        Start-Sleep -Milliseconds 40
    }
    $fx = $sx + 20
    $steps = 20
    foreach ($k in 1..$steps) {
        $x = [int]($fx + ($tx - $fx) * $k / $steps); $y = [int]($sy + ($ty - $sy) * $k / $steps)
        [DvInput]::Move($x, $y) | Out-Null
        Start-Sleep -Milliseconds 40
    }
    # Hover a moment so the target sees DragOver, then let go.
    foreach ($k in 1..5) {
        [DvInput]::Move($tx + ($k % 2), $ty) | Out-Null
        Start-Sleep -Milliseconds 60
    }
    [DvInput]::Up($tx, $ty) | Out-Null

    $copied = Join-Path $target $name
    $sw.Restart()
    while (-not (Test-Path $copied) -and $sw.Elapsed.TotalSeconds -lt 5) { Start-Sleep -Milliseconds 100 }
    if (Test-Path $copied) {
        Write-Host ("copied: {0} after {1:N1} s" -f $copied, $sw.Elapsed.TotalSeconds)
    } else {
        Fail "no $name in $target after 5 s"
        # Diagnosis only (still a failure): did the copy land late?
        while (-not (Test-Path $copied) -and $sw.Elapsed.TotalSeconds -lt 15) { Start-Sleep -Milliseconds 200 }
        if (Test-Path $copied) { Write-Host ("  (it arrived late, after {0:N1} s)" -f $sw.Elapsed.TotalSeconds) }
        else { Write-Host '  (still missing after 15 s)' }
    }
    if (Test-Path $source) { Write-Host "source intact: $source" } else { Fail "the source file is gone: $source" }
    Start-Sleep -Milliseconds 300
} catch {
    Fail $_.Exception.Message
} finally {
    [DvInput]::SetCursorPos($cursor.X, $cursor.Y) | Out-Null
    Remove-Item Env:DV_DRAG_TRACE -ErrorAction SilentlyContinue
    if ($shellWindow) { try { $shellWindow.Quit() } catch {} }
    if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
    Start-Sleep -Milliseconds 300
    Remove-Item -Recurse -Force $target -ErrorAction SilentlyContinue
    Write-Host '--- example stdout ---'
    if (Test-Path $out) { Get-Content $out }
    Write-Host '--- example stderr (DV_DRAG_TRACE) ---'
    if (Test-Path $err) { Get-Content $err | Where-Object { $_ -match 'dv-dragout' } }
}

if ($failed) { exit 1 }
Write-Host 'PASS: the file was copied into Explorer and the source is intact' -ForegroundColor Green
exit 0
