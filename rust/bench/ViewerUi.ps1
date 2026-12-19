# Shared by the desktop smoke tests. Scope all inputs to the launched PID.
function Start-TestViewer([string]$Image, [string]$Also, [string]$Third) {
    $script:canvasActivationUsed = $false
    $start = @{ FilePath = $exe; WindowStyle = 'Hidden'; PassThru = $true }
    if ($Image) { $start.ArgumentList = @('"' + $Image + '"') }
    if ($Also) { $start.ArgumentList += '"' + $Also + '"' }
    if ($Third) { $start.ArgumentList += '"' + $Third + '"' }
    $script:process = Start-Process @start
    if (!$process.WaitForInputIdle(10000)) { throw 'Viewer failed to create its first window.' }
    if ($env:HDRIV_TEST_ACTIVATE_CANVAS -eq '1') {
        Start-Sleep -Milliseconds 1300
        $process.Refresh()
        if (!$process.HasExited -and ![ViewerForeground]::Matches($process.Id)) {
            [ViewerForeground]::ClickCanvas($process.MainWindowHandle, $process.Id)
            $script:canvasActivationUsed = $true
        }
    }
}

if (!('ViewerForeground' -as [type])) {
    Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class ViewerForeground {
    [DllImport("user32")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);
    [DllImport("user32")] static extern bool SetWindowPos(IntPtr h, IntPtr after,
        int x, int y, int width, int height, uint flags);
    [DllImport("user32")] static extern bool GetWindowRect(IntPtr h, out Rect rect);
    [DllImport("user32")] static extern bool SetCursorPos(int x, int y);
    [DllImport("user32")] static extern bool GetCursorPos(out Point point);
    [DllImport("user32")] static extern IntPtr WindowFromPoint(Point point);
    [DllImport("user32")] static extern short GetAsyncKeyState(int key);
    [DllImport("user32")] static extern void mouse_event(uint flags, int dx, int dy, uint data, UIntPtr extra);
    [DllImport("user32")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [StructLayout(LayoutKind.Sequential)] struct Rect { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] struct Point { public int X, Y; }

    static bool Owned(IntPtr window, uint pid) =>
        GetWindowThreadProcessId(window, out var owner) != 0 && owner == pid;

    // Opt-in only. Windows can refuse to activate a test window when the
    // invoking shell is in the background. Check ownership before moving or clicking.
    public static void ClickCanvas(IntPtr window, uint pid) {
        if (!Owned(window, pid)) throw new Exception("Test window changed");
        var old = SetThreadDpiAwarenessContext((IntPtr)(-4));
        const uint flags = 0x13; // NOSIZE | NOMOVE | NOACTIVATE
        try {
            if (!SetWindowPos(window, (IntPtr)(-1), 0, 0, 0, 0, flags))
                throw new Exception("Cannot position test viewer");
            System.Threading.Thread.Sleep(200);
            if (!GetWindowRect(window, out var r)) throw new Exception("Missing viewer bounds");
            var target = new Point { X = r.Left + (r.Right - r.Left) / 4, Y = (r.Top + r.Bottom) / 2 };
            if (!Owned(WindowFromPoint(target), pid) || GetAsyncKeyState(1) < 0 || GetAsyncKeyState(2) < 0)
                throw new Exception("Canvas obscured or pointer busy");
            if (!SetCursorPos(target.X, target.Y) || !GetCursorPos(out var actual) ||
                actual.X != target.X || actual.Y != target.Y || !Owned(WindowFromPoint(actual), pid) ||
                GetAsyncKeyState(1) < 0 || GetAsyncKeyState(2) < 0)
                throw new Exception("Test interrupted");
            mouse_event(6, 0, 0, 0, UIntPtr.Zero);
            System.Threading.Thread.Sleep(200);
        } finally {
            if (Owned(window, pid)) SetWindowPos(window, (IntPtr)(-2), 0, 0, 0, 0, flags);
            SetThreadDpiAwarenessContext(old);
        }
    }
    public static bool Matches(uint expected) {
        return GetWindowThreadProcessId(GetForegroundWindow(), out var actual) != 0 && actual == expected;
    }
}
'@
}

function Close-TestViewer {
    if (!$process) { return }
    $process.Refresh()
    if (!$process.HasExited) {
        if (!$process.CloseMainWindow() -or !$process.WaitForExit(6000)) {
            throw "Test viewer PID $($process.Id) did not close."
        }
    }
    if ($process.ExitCode -ne 0) { throw "Viewer exited with $($process.ExitCode)." }
    $script:process = $null
}

function Assert-ViewerText([string]$Expected, [switch]$Absent) {
    $deadline = [datetime]::UtcNow.AddSeconds(6)
    do {
        Start-Sleep -Milliseconds 200
        if ($process.HasExited) { throw "Viewer exited with $($process.ExitCode)." }
        $tree = winapp ui inspect -a $process.Id --depth 15 2>&1 | Out-String -Width 500
        # winapp sometimes inserts extra spaces when wrapping long text.
        $found = $tree.Contains($Expected) -or ($tree -replace '\s+', ' ').Contains(($Expected -replace '\s+', ' '))
        if ($LASTEXITCODE -eq 0 -and $tree.Contains('图片查看区') -and $found -ne $Absent.IsPresent) {
            Write-Output "Verified $Expected (absent = $($Absent.IsPresent))"
            return
        }
    } while ([datetime]::UtcNow -lt $deadline)
    throw "Expected '$Expected' (absent = $($Absent.IsPresent)). Last tree: $tree"
}

function Test-ViewerInputNeedsForeground([object[]]$InputArgs) {
    if (!$InputArgs -or $InputArgs.Count -eq 0) { return $false }
    $verb = ([string]$InputArgs[0]).ToLowerInvariant()
    if ($verb -in @('click', 'key', 'keys', 'send-keys', 'drag', 'hover', 'touch')) {
        return $true
    }
    if ($verb -eq 'scroll') {
        foreach ($arg in $InputArgs) {
            if ($arg -in @('--wheel', '--wheel-horizontal')) { return $true }
        }
    }
    return $false
}

function Assert-ViewerForeground([string]$Action) {
    $process.Refresh()
    if ($process.HasExited) { throw "Test viewer exited before $Action." }
    if ([ViewerForeground]::Matches($process.Id)) { return }
    # Focus only this test process. Never send global keys to activate a window.
    $shell = New-Object -ComObject WScript.Shell
    for ($attempt = 0; $attempt -lt 5; $attempt++) {
        $process.Refresh()
        if ($process.HasExited) { throw "Test viewer exited before $Action." }
        [void]$shell.AppActivate([int]$process.Id)
        Start-Sleep -Milliseconds 150
        if ([ViewerForeground]::Matches($process.Id)) { return }
    }
    throw "Cannot activate test viewer PID $($process.Id) before $Action."
}

function Invoke-ViewerInput {
    $process.Refresh()
    if ($process.HasExited) { throw "Test viewer exited before $($args[0])." }
    # Pure UIA pattern and read-only actions (invoke, toggle, select, value,
    # set-value, scroll-into-view, inspect, etc.) work without foreground ownership;
    # only gate physical pointer/keyboard actions on foreground activation.
    if (Test-ViewerInputNeedsForeground $args) {
        Assert-ViewerForeground ([string]$args[0])
    }
    $output = winapp ui @args -a $process.Id 2>&1
    if ($LASTEXITCODE) { throw "Input failed for $args on PID $($process.Id) - $output" }
}
