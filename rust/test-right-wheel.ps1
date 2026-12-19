#Requires -Version 7.3
# Real mouse input on a local desktop. Refuse to send input outside the test window.
param(
    [Parameter(Mandatory)][string]$Integration,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe')
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'bench/ViewerUi.ps1')
if (!('ViewerWheelProbe' -as [type])) {
    Add-Type @'
using System;
using System.Threading;
using System.Runtime.InteropServices;
public static class ViewerWheelProbe {
    [StructLayout(LayoutKind.Sequential)] struct Point { public int X, Y; }
    [StructLayout(LayoutKind.Sequential)] struct Rect { public int Left, Top, Right, Bottom; }
    [DllImport("user32")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr value);
    [DllImport("user32")] static extern bool GetCursorPos(out Point point);
    [DllImport("user32")] static extern bool SetCursorPos(int x, int y);
    [DllImport("user32")] static extern bool SetWindowPos(IntPtr h, IntPtr after,
        int x,int y,int w,int height,uint flags);
    [DllImport("user32")] static extern bool GetWindowRect(IntPtr h, out Rect rect);
    [DllImport("user32")] static extern IntPtr WindowFromPoint(Point p);
    [DllImport("user32")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32")] static extern short GetAsyncKeyState(int key);
    [DllImport("user32")] static extern void mouse_event(uint flags, int dx, int dy, uint data, UIntPtr extra);
    [DllImport("user32")] static extern void keybd_event(byte key, byte scan, uint flags, UIntPtr extra);
    static bool Owned(IntPtr window, uint pid) =>
        GetWindowThreadProcessId(window, out var owner) != 0 && pid == owner;
    static void Check(Point target, uint pid, bool held, bool ctrl) {
        // The zoom check only needs a point inside the same central canvas
        // area. Allow minor mouse movement while still verifying PID and keys.
        if (!GetCursorPos(out var p) || Math.Abs(p.X-target.X) > 40 || Math.Abs(p.Y-target.Y) > 40 ||
            !Owned(WindowFromPoint(p), pid) || GetAsyncKeyState(1) < 0 ||
            (GetAsyncKeyState(2) < 0) != held || (GetAsyncKeyState(17) < 0) != ctrl ||
            GetAsyncKeyState(16) < 0 || GetAsyncKeyState(18) < 0)
            throw new Exception($"Pointer or modifier changed at {p.X},{p.Y}, expected {target.X},{target.Y}, owned={Owned(WindowFromPoint(p),pid)}, left={GetAsyncKeyState(1)}, right={GetAsyncKeyState(2)}/{held}, ctrl={GetAsyncKeyState(17)}/{ctrl}, shift={GetAsyncKeyState(16)}, alt={GetAsyncKeyState(18)}");
    }
    public static void Wheel(IntPtr hwnd, uint pid, int delta, bool chord, int wait, bool ctrl = false) {
        var context = SetThreadDpiAwarenessContext((IntPtr)(-4));
        try {
            if (!Owned(hwnd,pid) || !SetWindowPos(hwnd,(IntPtr)(-1),0,0,0,0,0x13))
                throw new Exception("Cannot place test viewer");
            Thread.Sleep(220);
            if (!Owned(hwnd,pid) || !GetWindowRect(hwnd, out var rect))
                throw new Exception("Wrong test window");
            var at = new Point { X = rect.Left + (rect.Right - rect.Left) / 3, Y = (rect.Top + rect.Bottom) / 2 };
            if (!Owned(WindowFromPoint(at),pid) || GetAsyncKeyState(1) < 0 || GetAsyncKeyState(2) < 0 ||
                !SetCursorPos(at.X, at.Y)) throw new Exception("Canvas obscured or mouse busy");
            Thread.Sleep(15);
            Check(at, pid, false, false);
            if (ctrl && !Owned(GetForegroundWindow(), pid)) {
                // Activate only the test canvas under the pointer.
                mouse_event(6,0,0,0,UIntPtr.Zero);
                Thread.Sleep(30);
                Check(at, pid, false, false);
            }
            if (ctrl && !Owned(GetForegroundWindow(), pid)) throw new Exception("Test viewer lost focus");
            if (ctrl) keybd_event(0xa2,0x1d,0,UIntPtr.Zero);
            if (chord) mouse_event(8,0,0,0,UIntPtr.Zero);
            try {
                Thread.Sleep(ctrl ? 15 : 60);
                Check(at, pid, chord, ctrl);
                if (ctrl && !Owned(GetForegroundWindow(), pid)) throw new Exception("Test viewer lost focus");
                if (delta != 0) mouse_event(0x800,0,0,unchecked((uint)delta),UIntPtr.Zero);
                Thread.Sleep(wait);
            } finally {
                if (chord) mouse_event(16,0,0,0,UIntPtr.Zero);
                if (ctrl) keybd_event(0xa2,0x1d,2,UIntPtr.Zero);
            }
        } finally { SetThreadDpiAwarenessContext(context); }
    }
}
'@
}
$dir = (New-Item -ItemType Directory -Path (Join-Path $PSScriptRoot ('target\wheel-' + [guid]::NewGuid().ToString('N')))).FullName
$image = Join-Path $dir '1.jpg'
Copy-Item -LiteralPath "$Integration\codecs\ultrahdr-Rgb.jpg" -Destination $image
Copy-Item -LiteralPath "$Integration\synthetic-hdr-pq-640x320.png" -Destination (Join-Path $dir '2.png')
$oldPrefs = $env:HDR_VIEWER_SETTINGS_DIR
$oldWorkflow = $env:WINAPP_UI_WORKFLOW_ID
$env:HDR_VIEWER_SETTINGS_DIR = Join-Path $dir 'prefs'
$env:WINAPP_UI_WORKFLOW_ID = [guid]::NewGuid().ToString('N')
$process = $null
function Read-WheelState([string]$Label) {
    Start-Sleep -Milliseconds 650
    if ($process.HasExited) { throw "Viewer exited during $Label" }
    $tree = & winapp ui inspect -a $process.Id --depth 14 2>&1 | Out-String -Width 500
    if ($LASTEXITCODE) { throw 'Cannot inspect window' }
    $tree | Set-Content (Join-Path $dir "$Label.txt")
    if ($tree -notmatch 'ZoomLevelText Text "([0-9.]+)%"') { throw "Missing zoom during $Label" }
    $zoom = [double]$Matches[1]
    if ($tree -notmatch 'ViewerFileName Text "([^"]+)"') { throw "Missing image during $Label" }
    $name = $Matches[1]
    $menu = $tree.Contains('CopyPathMenuItem') -or $tree.Contains('复制为路径')
    Write-Host "$Label $name $zoom% menu=$menu"
    return [pscustomobject]@{Zoom=$zoom;Name=$name;Menu=$menu}
}
try {
    Write-Output "Records in $dir"
    $exe = (Get-Item -LiteralPath $Viewer).FullName
    $process = Start-Process -FilePath $exe -WindowStyle Hidden -ArgumentList '--new-window',('"' + $image + '"') -PassThru
    if (!$process.WaitForInputIdle(10000)) { throw 'No viewer window' }
    Assert-ViewerText 'FolderPositionText Text "1 / 2"'
    $process.Refresh()
    $hwnd = $process.MainWindowHandle
    if (!$hwnd) { throw 'No test window' }
    $start = Read-WheelState 'start'
    if ($start.Name -ne '1.jpg' -or $start.Menu) { throw 'Initial image changed before the wheel test' }
    [ViewerWheelProbe]::Wheel($hwnd, $process.Id, -120, $false, 170, $true)
    $ctrlOut = Read-WheelState 'ctrl-out'
    if ($ctrlOut.Name -ne '1.jpg' -or $ctrlOut.Zoom -ge $start.Zoom -or $ctrlOut.Menu) {
        throw 'Ctrl + wheel down must zoom out without navigating or opening a menu'
    }
    [ViewerWheelProbe]::Wheel($hwnd, $process.Id, 120, $false, 0, $true)
    $ctrlIn = Read-WheelState 'ctrl-in'
    if ($ctrlIn.Name -ne '1.jpg' -or [Math]::Abs($ctrlIn.Zoom - $start.Zoom) -gt 0.2 -or $ctrlIn.Menu) {
        throw 'Ctrl + wheel up must reverse the previous step even on immediate release'
    }
    [ViewerWheelProbe]::Wheel($hwnd, $process.Id, -120, $true, 170)
    $smaller = Read-WheelState 'out'
    if ($smaller.Name -ne '1.jpg' -or $smaller.Zoom -ge $start.Zoom -or $smaller.Menu) {
        throw 'Right + wheel down must zoom out without navigating or opening a menu'
    }
    [ViewerWheelProbe]::Wheel($hwnd, $process.Id, 120, $true, 0)
    $bigger = Read-WheelState 'in'
    if ($bigger.Name -ne '1.jpg' -or [Math]::Abs($bigger.Zoom - $start.Zoom) -gt 0.2 -or $bigger.Menu) {
        throw 'Right + wheel up must reverse the previous step even on immediate release'
    }
    [ViewerWheelProbe]::Wheel($hwnd, $process.Id, -120, $false, 0)
    $next = Read-WheelState 'navigate'
    if ($next.Name -ne '2.png' -or $next.Menu) { throw 'Plain wheel no longer navigates' }
    [ViewerWheelProbe]::Wheel($hwnd, $process.Id, 0, $true, 0)
    $menu = Read-WheelState 'context'
    if (!$menu.Menu -or $menu.Name -ne $next.Name -or $menu.Zoom -ne $next.Zoom) { throw 'Plain right click should only open the image menu' }
} finally {
    try { Close-TestViewer } finally {
        & winapp ui yield | Out-Null
        $env:HDR_VIEWER_SETTINGS_DIR = $oldPrefs
        $env:WINAPP_UI_WORKFLOW_ID = $oldWorkflow
    }
}
