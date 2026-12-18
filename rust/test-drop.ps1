#Requires -Version 7.3
# Run on an unobscured zh-CN desktop. Drag only from the temporary test
# surface to the verified viewer. The clipboard is never used.
param(
    [Parameter(Mandatory)][string]$Official,
    [Parameter(Mandatory)][string]$Integration,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe'),
    [switch]$ImagesOnly,
    [switch]$RustFirst,
    [ValidateSet('Official','Rust')][string]$Child,
    [guid]$RunId = [guid]::NewGuid()
)
$ErrorActionPreference = 'Stop'
$root = Join-Path $PSScriptRoot ('target\drop-' + $RunId.ToString('N'))
$log = Join-Path $root 'results.csv'
if (!$Child) {
    # Each viewer gets a fresh shell data source. Reusing a source process
    # across WinUI windows can report no accepted operation on the second run.
    $null = New-Item -ItemType Directory -Path $root
    Write-Output "Raw samples in $log"
    $builds = if ($RustFirst) {'Rust','Official'} else {'Official','Rust'}
    foreach ($build in $builds) {
        $arguments = @('-NoLogo','-NoProfile','-NonInteractive','-File',$PSCommandPath,
            '-Official',$Official,'-Viewer',$Viewer,'-Integration',$Integration,
            '-Child',$build,'-RunId',$RunId.ToString('N'))
        if ($ImagesOnly) { $arguments += '-ImagesOnly' }
        & pwsh @arguments
        if ($LASTEXITCODE) { throw "$build shell drop failed" }
    }
    return
}
. (Join-Path $PSScriptRoot 'bench/ViewerUi.ps1')
. (Join-Path $PSScriptRoot 'bench/ViewerSize.ps1')
Add-Type -AssemblyName UIAutomationClient
$reference = Get-Item -LiteralPath $Official
$preview = Get-Item -LiteralPath $Viewer
if ($reference.VersionInfo.FileVersion -ne '1.0.50.0' -or $reference.FullName -eq $preview.FullName) {
    throw 'Expected a distinct 1.0.50.0 reference viewer.'
}
if (!('ViewerTestDrag' -as [type])) {
Add-Type @'
using System;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Runtime.InteropServices.ComTypes;
using System.Threading;

[ComVisible(true), Guid("00000121-0000-0000-C000-000000000046"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IViewerTestDropSource {
    [PreserveSig] int QueryContinueDrag([MarshalAs(UnmanagedType.Bool)] bool escape, uint keys);
    [PreserveSig] int GiveFeedback(uint effect);
}
[ComImport, Guid("B63EA76D-1F85-456F-A19C-48159EFA858B"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IViewerShellItems {
    void BindToHandler(IntPtr context, ref Guid handler, ref Guid iid, out IDataObject data);
}

[ComVisible(true), ClassInterface(ClassInterfaceType.None)]
public sealed class ViewerTestDrag : IViewerTestDropSource {
    [StructLayout(LayoutKind.Sequential)] struct Point { public int X, Y; }
    [DllImport("user32")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32", CharSet=CharSet.Unicode)] static extern IntPtr CreateWindowEx(uint ex, string name, string title, uint style, int x, int y, int w, int h, IntPtr parent, IntPtr menu, IntPtr instance, IntPtr param);
    [DllImport("user32")] static extern bool DestroyWindow(IntPtr hwnd);
    [DllImport("user32")] static extern void mouse_event(uint flags, uint dx, uint dy, uint data, UIntPtr info);
    [DllImport("user32")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint id);
    [DllImport("user32")] static extern IntPtr WindowFromPoint(Point p);
    [DllImport("user32")] static extern IntPtr GetAncestor(IntPtr h, uint flags);
    [DllImport("user32")] static extern bool GetCursorPos(out Point p);
    [DllImport("user32")] static extern bool SetCursorPos(int x, int y);
    [DllImport("user32")] static extern short GetAsyncKeyState(int key);
    [DllImport("user32")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr mode);
    [DllImport("kernel32")] static extern uint GetCurrentThreadId();
    [DllImport("user32")] static extern bool PostThreadMessage(uint tid, uint msg, IntPtr w, IntPtr l);
    [DllImport("user32")] static extern bool PeekMessage(IntPtr msg, IntPtr hwnd, uint min, uint max, uint remove);
    [DllImport("user32")] static extern IntPtr DispatchMessage(IntPtr msg);
    [DllImport("ole32")] static extern int OleInitialize(IntPtr reserved);
    [DllImport("ole32")] static extern void OleUninitialize();
    [DllImport("ole32")] static extern void ReleaseStgMedium(ref STGMEDIUM medium);
    [DllImport("ole32")] static extern int DoDragDrop(IDataObject data, IViewerTestDropSource source, uint allowed, out uint effect);
    [DllImport("shell32", CharSet=CharSet.Unicode, ExactSpelling=true)]
    static extern int SHParseDisplayName(string name, IntPtr bc, out IntPtr pidl, uint flags, IntPtr attributes);
    [DllImport("shell32")] static extern int SHCreateShellItemArrayFromIDLists(uint count, IntPtr[] pidls, out IViewerShellItems items);
    [DllImport("shell32", CharSet=CharSet.Unicode)] static extern uint DragQueryFile(IntPtr h, uint index, System.Text.StringBuilder path, uint length);

    IntPtr window;
    uint pid, feedback, updates;
    int origin;
    bool entered;
    volatile bool held;
    volatile uint thread;
    Point target;
    readonly Stopwatch watch = new Stopwatch();
    const int Drop = 0x40100, Cancel = 0x40101, DefaultCursors = 0x40102;
    bool Safe(bool moved) {
        if (GetForegroundWindow() != window || GetWindowThreadProcessId(window, out var id) == 0 || id != pid)
            return false;
        var hit = WindowFromPoint(target);
        if (GetAncestor(hit, 2) != window || GetWindowThreadProcessId(hit, out id) == 0 || id != pid)
            return false;
        foreach (var key in new[] {1, 2, 4, 5, 6, 16, 17, 18, 27})
            if ((GetAsyncKeyState(key) < 0) != (held && key == 1)) return false;
        return !moved || (GetCursorPos(out var p) && p.X == target.X && p.Y == target.Y);
    }
    public int QueryContinueDrag(bool escape, uint keys) {
        if (escape || !Safe(entered) || watch.ElapsedMilliseconds > 4500) return Cancel;
        if (!entered) {
            if (!GetCursorPos(out var p) || p.X != origin-110 || p.Y != target.Y) return Cancel;
            if (watch.ElapsedMilliseconds >= 120) {
                if (!SetCursorPos(target.X, target.Y) || !Safe(true)) return Cancel;
                entered = true;
            }
            return 0;
        }
        // Commit on the accepted DragOver. An extra pointer message between
        // acceptance and Drop can clear WinUI's asynchronous decision.
        if (!held) return (keys & 1) == 0 ? Drop : 0;
        if ((feedback & 1) != 0 && watch.ElapsedMilliseconds >= 1050) {
            mouse_event(4,0,0,0,UIntPtr.Zero);
            held=false;
            return 0;
        }
        // Generate real DragOver positions for the WinUI island. Keep each
        // point inside the same process, and cancel on external movement.
        int x = origin + (int)Math.Min(12, watch.ElapsedMilliseconds / 48);
        if (x != target.X) {
            target.X = x;
            if (!Safe(false) || !SetCursorPos(x, target.Y) || !Safe(true)) return Cancel;
        }
        return 0;
    }
    public int GiveFeedback(uint effect) {
        ++updates;
        feedback = effect;
        return DefaultCursors;
    }

    // Use the actual Shell data object, and inspect its CF_HDROP before
    // handing it to OLE. A source-side sort would invalidate this test.
    static void CheckFiles(IDataObject data, string[] files) {
        var format = new FORMATETC {cfFormat=15, dwAspect=DVASPECT.DVASPECT_CONTENT, lindex=-1, tymed=TYMED.TYMED_HGLOBAL};
        data.GetData(ref format, out var medium);
        try {
            if (DragQueryFile(medium.unionmember, uint.MaxValue, null, 0) != files.Length)
                throw new Exception("CF_HDROP item count changed");
            for (uint i=0; i<files.Length; ++i) {
                var path = new System.Text.StringBuilder(32768);
                DragQueryFile(medium.unionmember, i, path, (uint)path.Capacity);
                if (!String.Equals(path.ToString(), files[i], StringComparison.OrdinalIgnoreCase))
                    throw new Exception("Unexpected CF_HDROP item " + i + ": " + path);
            }
        } finally { ReleaseStgMedium(ref medium); }
    }

    void Run(string[] files) {
        Marshal.ThrowExceptionForHR(OleInitialize(IntPtr.Zero));
        var old = SetThreadDpiAwarenessContext((IntPtr)(-4));
        var pidls = new IntPtr[files.Length];
        IntPtr pad = IntPtr.Zero;
        IViewerShellItems items = null;
        IDataObject data = null;
        try {
            for (int i=0; i<files.Length; ++i)
                Marshal.ThrowExceptionForHR(SHParseDisplayName(files[i], IntPtr.Zero, out pidls[i], 0, IntPtr.Zero));
            Marshal.ThrowExceptionForHR(SHCreateShellItemArrayFromIDLists((uint)files.Length, pidls, out items));
            var handler = new Guid("B8C0BD9F-ED24-455C-83E6-D5390C4FE8C4");
            var iid = typeof(IDataObject).GUID;
            items.BindToHandler(IntPtr.Zero, ref handler, ref iid, out data);
            CheckFiles(data, files);
            if (!Safe(false) || !SetCursorPos(target.X, target.Y) || !Safe(true))
                throw new Exception("Viewer is obscured, inactive or has input in progress");
            origin = target.X;
            pad=CreateWindowEx(0x08000088,"BUTTON","Drag test",0x90000000,origin-160,target.Y-25,100,50,IntPtr.Zero,IntPtr.Zero,IntPtr.Zero,IntPtr.Zero);
            Thread.Sleep(120);
            var start = new Point{ X=origin-110,Y=target.Y };
            if (pad==IntPtr.Zero) throw new Exception("No drag button");
            if (!Safe(true)) throw new Exception("Target inactive");
            if (!SetCursorPos(start.X,start.Y) || !Safe(false) || WindowFromPoint(start)!=pad)
                throw new Exception("Source not under pointer");
            if (!GetCursorPos(out var position) || position.X!=start.X || position.Y!=start.Y)
                throw new Exception("Source left");
            mouse_event(2,0,0,0,UIntPtr.Zero);
            held=true;
            Thread.Sleep(75);
            if (!Safe(false) || !GetCursorPos(out position) || position.X!=start.X || position.Y!=start.Y)
                throw new Exception("Drag left test area");
            watch.Start();
            thread = GetCurrentThreadId();
            int hr = DoDragDrop(data, this, 1, out var effect);
            thread = 0;
            Console.WriteLine($"Drop result hr=0x{hr:X8} effect={effect} feedback={feedback} updates={updates}");
            if (hr != Drop || effect != 1)
                throw new Exception($"Expected a copy operation, got hr=0x{hr:X8} effect={effect} after {watch.ElapsedMilliseconds} ms");
            // WinUI resolves storage items asynchronously. Keep the Shell
            // object and its STA available after the drag loop has returned.
            var message = Marshal.AllocHGlobal(64);
            try {
                var pump = Stopwatch.StartNew();
                while (pump.ElapsedMilliseconds < 1600) {
                    if (PeekMessage(message,IntPtr.Zero,0,0,1)) DispatchMessage(message);
                    else Thread.Sleep(5);
                }
            } finally { Marshal.FreeHGlobal(message); }
        } finally {
            thread = 0;
            if (held) mouse_event(4,0,0,0,UIntPtr.Zero);
            if (pad!=IntPtr.Zero) DestroyWindow(pad);
            if (data != null) Marshal.ReleaseComObject(data);
            if (items != null) Marshal.ReleaseComObject(items);
            foreach (var p in pidls) Marshal.FreeCoTaskMem(p);
            SetThreadDpiAwarenessContext(old);
            OleUninitialize();
        }
    }
    public static void Send(IntPtr hwnd, uint owner, int x, int y, string[] files) {
        var source = new ViewerTestDrag { window=hwnd, pid=owner, target=new Point { X=x, Y=y } };
        Exception error = null;
        var sta = new Thread(() => {
            try { source.Run(files); } catch (Exception ex) { error = ex; }
        }) { IsBackground=true };
        sta.SetApartmentState(ApartmentState.STA);
        sta.Start();
        var timeout = Stopwatch.StartNew();
        while (!sta.Join(80)) {
            if (timeout.ElapsedMilliseconds > 10000) {
                if (source.held) mouse_event(4,0,0,0,UIntPtr.Zero);
                throw new TimeoutException("OLE source timed out");
            }
            // A pending OLE drag has its own timer. Only wake our own
            // thread on timeout so it has a chance to cancel the operation.
            var tid = source.thread;
            if (tid != 0 && timeout.ElapsedMilliseconds > 5000)
                PostThreadMessage(tid, 0x0200, IntPtr.Zero, IntPtr.Zero);
        }
        if (error != null) throw error;
    }
}
'@
}

function Assert-ActiveViewer {
    if ($process.HasExited -or ![ViewerForeground]::Matches($process.Id) -or $window.Current.ProcessId -ne $process.Id) {
        throw "$build viewer exited or lost foreground"
    }
}

function Get-DropControl([string]$Id) {
    $property = if ($Id -eq '图片查看区') {
        [Windows.Automation.AutomationElement]::NameProperty
    } else { [Windows.Automation.AutomationElement]::AutomationIdProperty }
    $query = [Windows.Automation.PropertyCondition]::new($property,$Id)
    $node = $window.FindFirst([Windows.Automation.TreeScope]::Descendants,$query)
    if ($node -and $node.Current.ProcessId -ne $process.Id) { throw "Wrong PID for $Id" }
    if ($node -and !$node.Current.IsOffscreen -and $node.Current.BoundingRectangle.Width -gt 0) { return $node }
}

function Test-DropState([string]$Step, [string]$Name, [string]$Position, [string]$Size) {
    $until = [datetime]::UtcNow.AddSeconds(6)
    $ok = $false
    do {
        Start-Sleep -Milliseconds 180
        Assert-ActiveViewer
        try {
            $actual = (Get-DropControl ViewerFileName).Current.Name
            $index = (Get-DropControl FolderPositionText).Current.Name
            $status = (Get-DropControl ImageStatusText).Current.Name
            $ok = $actual -ceq $Name -and $index -eq $Position -and $status -like "*$Size*"
        } catch [Windows.Automation.ElementNotAvailableException] { continue }
    } while (!$ok -and [datetime]::UtcNow -lt $until)
    [pscustomobject]@{
        Build = $build; Step = $Step; Input = $order -join ' | '
        CurrentFile = $actual; Position = $index; Status = $status; Matched = $ok
    } | Export-Csv -LiteralPath $log -Append
    Write-Output "$build $Step $actual [$index] $status"
    if (!$ok) { throw "Expected $Name [$Position] $Size during $Step" }
}

$old = $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR,$env:WINAPP_UI_WORKFLOW_ID
$process = $null
try {
    if (!$env:WINAPP_UI_WORKFLOW_ID) { $env:WINAPP_UI_WORKFLOW_ID = [guid]::NewGuid().ToString('N') }
    $build = $Child
    if (Get-Process -Name HdrImageViewer,hdr-image-viewer,$reference.BaseName,$preview.BaseName -ErrorAction SilentlyContinue) {
        throw 'A viewer is already running. Refusing to redirect input.'
    }
    $dir = (New-Item -ItemType Directory -Path (Join-Path $root $build)).FullName
    $env:HDRIV_SETTINGS_PATH = Join-Path $dir 'official.json'
    $env:HDRIV_METADATA_CACHE_DIR = Join-Path $dir 'metadata'
    $env:HDR_VIEWER_SETTINGS_DIR = Join-Path $dir 'prefs'
    $exe = if ($build -eq 'Official') { $reference.FullName } else { $preview.FullName }
    $canvas = if ($build -eq 'Official') { 'ImageScroller' } else { '图片查看区' }
    $album = (New-Item -ItemType Directory -Path (Join-Path $dir 'images')).FullName
    $null = New-Item -ItemType Directory -Path (Join-Path $album 'album.jpg')
    Copy-Item -LiteralPath (Join-Path $Integration 'synthetic-hdr-pq-640x320.png') -Destination (Join-Path $album 'z.png')
    Copy-Item -LiteralPath (Join-Path $Integration 'thumbnails/transparent-bt709.png') -Destination (Join-Path $album 'a.png')
    $initial = Join-Path $album 'm.png'
    $bitmap = [Drawing.Bitmap]::new(20,10)
    try { $bitmap.Save($initial,[Drawing.Imaging.ImageFormat]::Png) } finally { $bitmap.Dispose() }
    $order = if ($ImagesOnly) { 'z.png','a.png' } else { 'z.png','album.jpg','a.png' }
    $paths = [string[]]($order | ForEach-Object { Join-Path $album $_ })
    Start-TestViewer $initial
    Start-Sleep -Milliseconds 1600
    $process.Refresh()
    $hwnd = $process.MainWindowHandle
    $window = [Windows.Automation.AutomationElement]::FromHandle($hwnd)
    Assert-ActiveViewer
    if (![ProbeSize]::Resize($hwnd,1320,740)) { throw "Cannot resize $build" }
    Start-Sleep -Milliseconds 600
    $dpi = [ProbeSize]::GetDpiForWindow($hwnd)
    if (!$dpi -or [math]::Abs($window.Current.BoundingRectangle.Width - 1320*$dpi/96) -gt 1) {
        throw "$build did not reach 1320 DIP"
    }
    Test-DropState initial 'm.png' '2 / 3' '20 × 10'
    $bounds = (Get-DropControl $canvas).Current.BoundingRectangle
    if ($bounds.Width -lt 150 -or $bounds.Height -lt 100) { throw "Missing $canvas" }
    $x = [int]($bounds.X + $bounds.Width/2)
    $y = [int]($bounds.Y + $bounds.Height/2)
    Assert-ActiveViewer
    [ViewerTestDrag]::Send($hwnd,$process.Id,$x,$y,$paths)
    Test-DropState dropped 'z.png' '1 / 2' '640 × 320'
    foreach ($button in 'NextImageButton','PreviousImageButton') {
        Assert-ActiveViewer
        $control = Get-DropControl $button
        if (!$control.Current.IsEnabled) { throw "$build expected enabled $button" }
        $control.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
        if ($button -eq 'NextImageButton') { Test-DropState next 'a.png' '2 / 2' '384 × 96' }
        else { Test-DropState previous 'z.png' '1 / 2' '640 × 320' }
    }
} finally {
    $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR,$env:WINAPP_UI_WORKFLOW_ID = $old
    Close-TestViewer
}
