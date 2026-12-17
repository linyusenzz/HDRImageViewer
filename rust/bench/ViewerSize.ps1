# Size the outer test window in DIPs even on a scaled desktop.
if(!('ProbeSize' -as [type])){ Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class ProbeSize {
 [DllImport("user32")] public static extern bool SetWindowPos(IntPtr hwnd, IntPtr z, int x,int y,int w,int h,uint flags);
 [DllImport("user32")] public static extern uint GetDpiForWindow(IntPtr hwnd);
 [DllImport("user32")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr value);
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
