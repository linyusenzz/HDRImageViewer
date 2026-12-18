# Real OLE shell drag from a test surface to a verified foreground viewer window.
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
