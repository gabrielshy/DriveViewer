# Milestone 6 acceptance: background launch, raise on arrival, close to tray, second launch,
# clean quit.
#
#  1. `driveviewer.exe --background` runs with no visible window (an already attached drive,
#     such as F:, must not raise it).
#  2. A new drive (`subst` over a temp folder with two JPEGs) shows the window by itself; the
#     latency from `subst` to a visible "DriveViewer" window is printed.
#  3. WM_CLOSE hides the window; the process keeps running (close to tray).
#  4. A second `driveviewer.exe` exits within 5 s and the first window shows again.
#  5. `subst /D`, then `driveviewer.exe driveviewer://quit` quits the first process cleanly
#     (Stop-Process only as a fallback, which fails the step); no driveviewer process remains.
#
# The cache is an isolated temp folder (DV_CACHE_DIR); its log.txt is printed at the end.

$ErrorActionPreference = 'Stop'
$root = Resolve-Path (Join-Path $PSScriptRoot '..\..')
Set-Location $root

$failures = New-Object System.Collections.Generic.List[string]
function Step($n, $ok, $msg) {
    if ($ok) {
        Write-Host "step ${n}: PASS - $msg" -ForegroundColor Green
    } else {
        Write-Host "step ${n}: FAIL - $msg" -ForegroundColor Red
        $failures.Add("step ${n}: $msg")
    }
}

Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

public static class DvWin {
    public delegate bool EnumProc(IntPtr hwnd, IntPtr lParam);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr lParam);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowText(IntPtr hwnd, StringBuilder s, int n);
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr hwnd, uint msg, IntPtr w, IntPtr l);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetClassName(IntPtr hwnd, StringBuilder s, int n);
    [DllImport("user32.dll")] public static extern int GetWindowLong(IntPtr hwnd, int index);
    const int GWL_EXSTYLE = -20;
    const int WS_EX_TOOLWINDOW = 0x80;

    // Visible top-level windows of a process, split into ones a user sees in the taskbar and
    // Alt-Tab (not tool windows) and tool windows (winit's event target, the debug build's
    // pseudo console), as "hwnd|class|title".
    public static List<string> VisibleSplit(uint pid, bool tool) {
        var found = new List<string>();
        EnumWindows((h, l) => {
            uint p;
            GetWindowThreadProcessId(h, out p);
            if (p == pid && IsWindowVisible(h)) {
                bool isTool = (GetWindowLong(h, GWL_EXSTYLE) & WS_EX_TOOLWINDOW) != 0;
                if (isTool == tool) {
                    var c = new StringBuilder(256);
                    GetClassName(h, c, c.Capacity);
                    found.Add(h.ToInt64() + "|" + c + "|" + Title(h));
                }
            }
            return true;
        }, IntPtr.Zero);
        return found;
    }

    public static string Title(IntPtr h) {
        var sb = new StringBuilder(256);
        GetWindowText(h, sb, sb.Capacity);
        return sb.ToString();
    }

    // Visible top-level windows of a process, as "hwnd|title".
    public static List<string> Visible(uint pid) {
        var found = new List<string>();
        EnumWindows((h, l) => {
            uint p;
            GetWindowThreadProcessId(h, out p);
            if (p == pid && IsWindowVisible(h)) found.Add(h.ToInt64() + "|" + Title(h));
            return true;
        }, IntPtr.Zero);
        return found;
    }

    // Every top-level window of a process titled `title`, visible or not.
    public static List<long> Titled(uint pid, string title) {
        var found = new List<long>();
        EnumWindows((h, l) => {
            uint p;
            GetWindowThreadProcessId(h, out p);
            if (p == pid && Title(h) == title) found.Add(h.ToInt64());
            return true;
        }, IntPtr.Zero);
        return found;
    }
}
'@

function VisibleMain($procId) {
    @([DvWin]::Visible([uint32]$procId) | Where-Object { $_ -match '\|DriveViewer$' })
}

$exe = Join-Path $root 'target\debug\driveviewer.exe'

# 0. No running app (it would take the single-instance pipe), then build.
$running = Get-Process driveviewer -ErrorAction SilentlyContinue
if ($running) {
    # Never kill it: it may be the user's own tray app in the middle of a write.
    Write-Host "FAIL: DriveViewer is running (pid $($running.Id -join ', ')); quit it from the tray first" -ForegroundColor Red
    exit 1
}
Write-Host 'Building dv-app...'
cargo build -q -p dv-app
if ($LASTEXITCODE -ne 0) { Write-Host 'FAIL: cargo build failed' -ForegroundColor Red; exit 1 }

$tag = [guid]::NewGuid().ToString('N').Substring(0, 8)
$tmp = Join-Path $env:TEMP "dv-bg-drive-$tag"
$cacheDir = Join-Path $env:TEMP "dv-bg-cache-$tag"
New-Item -ItemType Directory -Force $cacheDir | Out-Null
$prevCacheDir = $env:DV_CACHE_DIR
$env:DV_CACHE_DIR = $cacheDir
$substActive = $false
$letter = $null
$proc = $null
$latency = $null
try {
    # 1. Background launch: alive, no visible window.
    $proc = Start-Process -FilePath $exe -ArgumentList '--background' -PassThru
    $null = $proc.Handle # keeps the exit code readable after exit
    Start-Sleep -Seconds 4
    $alive = -not $proc.HasExited
    $user = if ($alive) { @([DvWin]::VisibleSplit([uint32]$proc.Id, $false)) } else { @() }
    $tool = if ($alive) { @([DvWin]::VisibleSplit([uint32]$proc.Id, $true)) } else { @() }
    $f = if (Test-Path 'F:\') { ' (F: attached)' } else { '' }
    Step 1 ($alive -and $user.Count -eq 0) ("alive: $alive; visible windows: $($user.Count) $($user -join '; ')$f; ignored visible tool windows: $($tool.Count) ($((@($tool | ForEach-Object { ($_ -split '\|')[1] })) -join ', '))")
    if (-not $alive) { throw 'the background process exited' }

    # 2. A new drive raises the window.
    $proj = Join-Path $tmp 'Client Work\2026.01.01 Test'
    New-Item -ItemType Directory -Force $proj | Out-Null
    ffmpeg -loglevel error -y -f lavfi -i color=c=red:s=64x48 -frames:v 1 (Join-Path $proj 'a.jpg')
    ffmpeg -loglevel error -y -f lavfi -i color=c=blue:s=64x48 -frames:v 1 (Join-Path $proj 'b.jpg')
    if (-not (Test-Path (Join-Path $proj 'b.jpg'))) { throw 'ffmpeg could not make the test JPEGs' }
    $used = (Get-PSDrive -PSProvider FileSystem).Name + ((subst) -replace '^(\w):.*', '$1')
    $letter = 'QRSTUVWXYZ'.ToCharArray() | Where-Object { $used -notcontains "$_" } | Select-Object -First 1
    if (-not $letter) { throw 'no free drive letter in Q..Z' }
    $sw = [Diagnostics.Stopwatch]::StartNew()
    subst "${letter}:" $tmp
    $substActive = $true
    while ($sw.Elapsed.TotalSeconds -lt 6) {
        if ((VisibleMain $proc.Id).Count -gt 0) { $latency = $sw.Elapsed.TotalMilliseconds; break }
        Start-Sleep -Milliseconds 25
    }
    Step 2 ($null -ne $latency) $(if ($null -ne $latency) { "window visible {0:N0} ms after subst ${letter}:" -f $latency } else { "no visible DriveViewer window within 6 s of subst ${letter}:" })

    # 3. WM_CLOSE hides the window; the process stays. The window turns visible before its
    # first frame (GPU and surface creation still run on the UI thread, over a second in a debug
    # build) and a close posted meanwhile waits for that, so let it settle first, as a user's
    # click on a drawn close button would.
    Start-Sleep -Milliseconds 1500
    $hwnds = @([DvWin]::Titled([uint32]$proc.Id, 'DriveViewer'))
    $visHwnd = (VisibleMain $proc.Id | Select-Object -First 1)
    $target = if ($visHwnd) { [int64]($visHwnd -split '\|')[0] } elseif ($hwnds.Count -gt 0) { $hwnds[0] } else { 0 }
    $sw3 = [Diagnostics.Stopwatch]::StartNew()
    if ($target -ne 0) { [DvWin]::PostMessage([IntPtr]$target, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero) | Out-Null }
    $hiddenMs = $null
    while ($sw3.Elapsed.TotalSeconds -lt 2) {
        if ($null -eq $hiddenMs -and (VisibleMain $proc.Id).Count -eq 0) { $hiddenMs = $sw3.Elapsed.TotalMilliseconds }
        Start-Sleep -Milliseconds 25
    }
    $alive = -not $proc.HasExited
    $visCount = if ($alive) { (VisibleMain $proc.Id).Count } else { -1 }
    $hid = if ($null -ne $hiddenMs) { "hidden after {0:N0} ms" -f $hiddenMs } else { 'never hidden' }
    Step 3 ($target -ne 0 -and $alive -and $visCount -eq 0) "WM_CLOSE sent to $target; $hid; alive after 2 s: $alive; visible DriveViewer windows: $visCount"

    # 4. A second launch exits and brings the first window back.
    $second = Start-Process -FilePath $exe -PassThru
    $exited = $second.WaitForExit(5000)
    if (-not $exited) { $second | Stop-Process -Force -ErrorAction SilentlyContinue }
    $back = $false
    $sw4 = [Diagnostics.Stopwatch]::StartNew()
    while ($sw4.Elapsed.TotalSeconds -lt 5) {
        if ((VisibleMain $proc.Id).Count -gt 0) { $back = $true; break }
        Start-Sleep -Milliseconds 50
    }
    Step 4 ($exited -and $back) ("second launch exited: $exited; first window visible again: $back" + $(if ($back) { " ({0:N0} ms)" -f $sw4.Elapsed.TotalMilliseconds } else { '' }))

    # 5. Remove the drive, quit through the quit link, no process left.
    subst "${letter}:" /D
    $substActive = $false
    Start-Sleep -Milliseconds 500
    $sw5 = [Diagnostics.Stopwatch]::StartNew()
    $quitter = Start-Process -FilePath $exe -ArgumentList 'driveviewer://quit' -PassThru
    $quitterDone = $quitter.WaitForExit(5000)
    $graceful = $proc.WaitForExit(8000)
    $quitMs = $sw5.Elapsed.TotalMilliseconds
    if (-not $graceful) { $proc | Stop-Process -Force -ErrorAction SilentlyContinue; $proc.WaitForExit(3000) | Out-Null }
    Start-Sleep -Milliseconds 300
    $left = @(Get-Process driveviewer -ErrorAction SilentlyContinue)
    $code = if ($graceful) { $proc.ExitCode } else { 'n/a' }
    Step 5 ($graceful -and $quitterDone -and $left.Count -eq 0 -and $code -eq 0) ("quit link: quitter exited $quitterDone, app exited gracefully $graceful" + $(if ($graceful) { " in {0:N0} ms, exit code $code" -f $quitMs } else { ' (Stop-Process used)' }) + "; driveviewer processes left: $($left.Count)")
}
catch {
    $failures.Add("aborted: $_")
    Write-Host "ABORTED: $_" -ForegroundColor Red
}
finally {
    if ($substActive -and $letter) { subst "${letter}:" /D | Out-Null }
    Get-Process driveviewer -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 300
    Remove-Item -Recurse -Force -LiteralPath $tmp -ErrorAction SilentlyContinue
    $logFile = Join-Path $cacheDir 'log.txt'
    if (Test-Path $logFile) {
        Write-Host ''
        Write-Host 'log.txt:'
        Get-Content $logFile | Select-Object -Last 25 | ForEach-Object { Write-Host "  $_" }
        $panics = @(Select-String -LiteralPath $logFile -Pattern 'panic' -SimpleMatch)
        if ($panics.Count -gt 0) { $failures.Add("log.txt records a panic: $($panics[0].Line)") }
    }
    if ($null -eq $prevCacheDir) { Remove-Item Env:\DV_CACHE_DIR -ErrorAction SilentlyContinue } else { $env:DV_CACHE_DIR = $prevCacheDir }
    Remove-Item -Recurse -Force -LiteralPath $cacheDir -ErrorAction SilentlyContinue
}

Write-Host ''
if ($failures.Count -eq 0) {
    Write-Host ('PASS (subst to visible: {0:N0} ms)' -f $latency) -ForegroundColor Green
    exit 0
}
$failures | ForEach-Object { Write-Host "FAIL: $_" -ForegroundColor Red }
exit 1
