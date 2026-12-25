# Size the outer test window in DIPs even on a scaled desktop.
if(!('ProbeSize' -as [type])){ Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class ProbeSize {
 [DllImport("user32")] public static extern bool SetWindowPos(IntPtr hwnd, IntPtr z, int x,int y,int w,int h,uint flags);
 [DllImport("user32")] public static extern uint GetDpiForWindow(IntPtr hwnd);
 [DllImport("user32")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr value);
 [DllImport("user32")] static extern IntPtr MonitorFromWindow(IntPtr hwnd, uint flags);
 [DllImport("user32")] static extern bool GetMonitorInfoW(IntPtr monitor, ref MonitorInfo info);
 [DllImport("user32")] static extern bool GetWindowRect(IntPtr hwnd, out Rect rect);
 [DllImport("user32", CharSet=CharSet.Unicode)] static extern IntPtr GetProp(IntPtr hwnd, string name);
 [StructLayout(LayoutKind.Sequential)] struct Rect { public int Left, Top, Right, Bottom; }
 [StructLayout(LayoutKind.Sequential)] struct MonitorInfo {
   public int Size;
   public Rect Monitor, Work;
   public uint Flags;
 }
 public static void AssertFullscreen(IntPtr hwnd, int x, int y, int width, int height) {
   var old = SetThreadDpiAwarenessContext((IntPtr)(-4));
   try {
      var info = new MonitorInfo { Size = Marshal.SizeOf<MonitorInfo>() };
      if (!GetMonitorInfoW(MonitorFromWindow(hwnd, 2), ref info) || !GetWindowRect(hwnd, out var window))
         throw new Exception("Cannot measure the viewer and its display");
      // A monitor-sized HWND can still opt out of Shell fullscreen detection.
      if (GetProp(hwnd, "NonRudeHWND") != IntPtr.Zero)
         throw new Exception("The viewer still tells the Shell to keep the taskbar above it");
      var screen = info.Monitor;
      if (!window.Equals(screen) || x != screen.Left || y != screen.Top ||
          x + width != screen.Right || y + height != screen.Bottom)
         throw new Exception($"Canvas ({x},{y} {width}x{height}) or window does not fill the display " +
                             $"({screen.Left},{screen.Top})-({screen.Right},{screen.Bottom})");
   } finally { SetThreadDpiAwarenessContext(old); }
 }
 public static bool Resize(IntPtr hwnd, double width, double height) {
   var old = SetThreadDpiAwarenessContext((IntPtr)(-4));
   try {
      var scale = GetDpiForWindow(hwnd) / 96.0;
      return SetWindowPos(hwnd, IntPtr.Zero, 0, 0, (int)(width*scale), (int)(height*scale), 0x16);
   } finally { SetThreadDpiAwarenessContext(old); }
 }
}
'@
};

function Assert-ViewerFullscreen([int]$ViewerId) {
    Add-Type -AssemblyName UIAutomationClient
    # Process.MainWindowHandle can belong to the input indicator overlay.
    $root = [Windows.Automation.AutomationElement]::RootElement
    $owner = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::ProcessIdProperty, $ViewerId)
    $query = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::NameProperty, '图片查看区')
    foreach ($window in $root.FindAll([Windows.Automation.TreeScope]::Children, $owner)) {
        $canvas = $window.FindFirst([Windows.Automation.TreeScope]::Descendants, $query)
        if (!$canvas) { continue }
        $bounds = $canvas.Current.BoundingRectangle
        [ProbeSize]::AssertFullscreen($window.Current.NativeWindowHandle, $bounds.X, $bounds.Y, $bounds.Width, $bounds.Height)
        Write-Output "Verified fullscreen window and canvas ($bounds) with Shell fullscreen detection enabled."
        return
    }
    throw 'Fullscreen canvas missing'
}
