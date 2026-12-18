#Requires -Version 7.3
# Compare the release's 200 ms entrances on an unobscured desktop with animations enabled.
# Supply -Integration for the HDR split controls, crop tools and filmstrip.
param(
    [Parameter(Mandatory)][string]$Official,
    [string]$Integration,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe'),
    [switch]$ObserveOnly
)
$ErrorActionPreference = 'Stop'
$reference = Get-Item -LiteralPath $Official
$preview = Get-Item -LiteralPath $Viewer
if ($reference.VersionInfo.FileVersion -ne '1.0.50.0') { throw 'Expected the 1.0.50.0 reference viewer.' }
if ($reference.FullName -eq $preview.FullName) { throw 'Provide two distinct executables.' }
. (Join-Path $PSScriptRoot 'bench/ViewerUi.ps1')
. (Join-Path $PSScriptRoot 'bench/ViewerSize.ps1')
Add-Type -AssemblyName System.Drawing.Common
Add-Type -AssemblyName UIAutomationClient
Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Threading;

public static class SectionProbe
{
    [DllImport("user32")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("user32")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32")] static extern IntPtr WindowFromPoint(long point);
    [DllImport("user32")] static extern uint GetWindowThreadProcessId(IntPtr hwnd, out int pid);
    [DllImport("user32")] static extern IntPtr GetDC(IntPtr hwnd);
    [DllImport("user32")] static extern int ReleaseDC(IntPtr hwnd, IntPtr dc);
    [DllImport("gdi32")] static extern IntPtr CreateCompatibleDC(IntPtr dc);
    [DllImport("gdi32")] static extern IntPtr CreateDIBSection(IntPtr dc, int[] header, int use, out IntPtr bits, IntPtr section, int offset);
    [DllImport("gdi32")] static extern IntPtr SelectObject(IntPtr dc, IntPtr obj);
    [DllImport("gdi32")] static extern bool DeleteObject(IntPtr obj);
    [DllImport("gdi32")] static extern bool DeleteDC(IntPtr dc);
    [DllImport("gdi32")] static extern bool GdiFlush();
    [DllImport("gdi32")] static extern bool BitBlt(IntPtr dst, int dx, int dy, int w, int h, IntPtr src, int x, int y, uint op);
    [DllImport("winmm")] static extern uint timeBeginPeriod(uint period);
    [DllImport("winmm")] static extern uint timeEndPeriod(uint period);

    public struct Sample
    {
        public double TimeMs;
        public int OffsetPx;
        public double Correlation, Contrast;
    }

    // Composition translations can leave UIA bounds fixed. Match the incoming
    // heading against its settled pixels, allowing brightness to vary as it fades in.
    public static Sample[] Switch(Process process, int x, int y, double scale, int distance, bool strip, Action select)
    {
        int w = (int)(215*scale), rows = (int)((strip?64:50)*scale), pad = (int)Math.Ceiling((distance+3)*scale);
        int h = rows+2*pad, step = (int)Math.Ceiling(2*scale), cols = w/step;
        var pixels = new int[w*h];
        var frames = new List<(double ms, short[] edges)>();
        void Check(IntPtr hwnd)
        {
            if (GetWindowThreadProcessId(hwnd, out int pid) == 0 || pid != process.Id || process.HasExited)
                throw new Exception("Viewer lost foreground or inspector obscured");
        }
        var old = SetThreadDpiAwarenessContext((IntPtr)(-4));
        var screen = GetDC(IntPtr.Zero);
        var dc = CreateCompatibleDC(screen);
        // Top-down 32-bit BI_RGB.
        var bitmap = CreateDIBSection(screen, new[] {40,w,-h,0x00200001,0,0,0,0,0,0}, 0, out var bits, IntPtr.Zero, 0);
        var saved = SelectObject(dc, bitmap);
        timeBeginPeriod(1);
        try
        {
            if (screen == IntPtr.Zero || saved == IntPtr.Zero || saved == (IntPtr)(-1) || bits == IntPtr.Zero)
                throw new Exception("Could not create screen sampler");
            void Capture(long start)
            {
                Check(GetForegroundWindow());
                for (int i = 0; i <= 4; i++)
                    for (int j = 0; j <= 2; j++)
                        Check(WindowFromPoint(((long)(y-pad+j*(h-1)/2) << 32) | (uint)(x+i*(w-1)/4)));
                if (!BitBlt(dc,0,0,w,h,screen,x,y-pad,0x00CC0020) || !GdiFlush())
                    throw new Exception("Could not capture section heading");
                double ms = start == 0 ? 0 : Stopwatch.GetElapsedTime(start).TotalMilliseconds;
                Marshal.Copy(bits,pixels,0,pixels.Length);
                // Use horizontal differences for text. The PQ fixture's green
                // varies vertically, so follow the top and bottom of each tile.
                var edges = new short[cols*h];
                int delta = strip ? w : 1;
                for (int r = 0; r < (strip ? h-1 : h); r++)
                    for (int c = 0; c < cols; c++)
                    {
                        int k = r*w+c*step;
                        edges[r*cols+c] = (short)(((pixels[k]>>8)&255)-((pixels[k+delta]>>8)&255));
                    }
                frames.Add((ms,edges));
            }
            Capture(0);
            long start = Stopwatch.GetTimestamp();
            select();
            do
            {
                Capture(start);
                Thread.Sleep(2);
            } while (frames[^1].ms < 600);
        }
        finally
        {
            if (saved != IntPtr.Zero && saved != (IntPtr)(-1)) SelectObject(dc,saved);
            DeleteObject(bitmap);
            DeleteDC(dc);
            ReleaseDC(IntPtr.Zero,screen);
            SetThreadDpiAwarenessContext(old);
            timeEndPeriod(1);
        }
        return Match(frames,cols,pad,rows);
    }

    static Sample[] Match(List<(double ms, short[] edges)> frames, int cols, int pad, int rows)
    {
        var target = frames[^1].edges;
        var ink = new List<int>();
        double energy = 0;
        for (int i = pad*cols; i < (pad+rows)*cols; i++)
        {
            if (Math.Abs(target[i]) < 12) continue;
            ink.Add(i);
            energy += target[i]*target[i];
        }
        if (ink.Count < 24) throw new Exception("No settled heading visible");
        var samples = new List<Sample>();
        foreach (var frame in frames)
        {
            var best = new Sample { TimeMs = Math.Round(frame.ms,2) };
            for (int dy = -pad; dy <= pad; dy++)
            {
                double dot = 0, norm = 0;
                foreach (int i in ink)
                {
                    int edge = frame.edges[i+dy*cols];
                    dot += edge*target[i];
                    norm += edge*edge;
                }
                double correlation = norm == 0 ? 0 : dot/Math.Sqrt(norm*energy);
                if (correlation <= best.Correlation) continue;
                best.Correlation = correlation;
                best.Contrast = dot/energy;
                best.OffsetPx = dy;
            }
            samples.Add(best);
        }
        return samples.ToArray();
    }
}
'@

function Get-SectionControl([string]$Id,[switch]$Hidden) {
    $condition = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::AutomationIdProperty,$Id)
    $node = $window.FindFirst([Windows.Automation.TreeScope]::Descendants,$condition)
    if ($node -and $node.Current.ProcessId -ne $process.Id) { throw "Wrong PID for $Id" }
    if ($Hidden) {
        if ($node -and !$node.Current.IsOffscreen) { throw "$build still showing $Id before entrance" }
        return
    }
    if (!$node -or $node.Current.IsOffscreen) { throw "$build missing visible control $Id" }
    return $node
}

function Get-SectionAction([string]$Button) {
    $node = Get-SectionControl $Button
    $pattern = $null
    if ($node.TryGetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern,[ref]$pattern)) {
        return [Action]{ $pattern.Select() }.GetNewClosure()
    }
    if ($node.TryGetCurrentPattern([Windows.Automation.InvokePattern]::Pattern,[ref]$pattern)) {
        return [Action]{ $pattern.Invoke() }.GetNewClosure()
    }
    $pattern = $node.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern)
    return [Action]{ $pattern.Toggle() }.GetNewClosure()
}

function Open-Section([string]$Button) {
    (Get-SectionAction $Button).Invoke()
    Start-Sleep -Milliseconds 450
}

function Test-Section([string]$Button,[string]$Panel,[int]$Distance = 12) {
    Get-SectionControl $Panel -Hidden
    $select = Get-SectionAction $Button
    $x = $origin.X
    $y = $origin.Y
    $strip = $Panel -eq 'ImageFilmstrip'
    if ($strip) {
        $x += ($origin.Width-215*$scale)/2
        $y += ($origin.Height-64*$scale)/2
    }
    $samples = [SectionProbe]::Switch($process,$x,$y,$scale,$Distance,$strip,$select)
    $end = (Get-SectionControl $Panel).Current.BoundingRectangle
    $visible = @($samples | Where-Object { $_.Correlation -ge 0.65 -and $_.Contrast -ge 0.10 })
    $middle = @($visible | Where-Object { $_.OffsetPx -gt 0.5*$scale -and $_.OffsetPx -lt $Distance*$scale } |
        Select-Object -ExpandProperty OffsetPx -Unique)
    $record = [pscustomobject]@{
        Build = $build
        Panel = $Panel
        Distance = $Distance
        Scale = $scale
        OriginX = $origin.X
        OriginY = $origin.Y
        EndX = $end.X
        EndY = $end.Y
        IntermediateCount = $middle.Count
        Samples = $samples
    }
    $results.Add($record)
    ConvertTo-Json -InputObject $results.ToArray() -Depth 5 | Set-Content -LiteralPath (Join-Path $root 'sections.json') -Encoding utf8
    Write-Output "$build $Panel showed $($middle.Count) distinct intermediate positions in px ($($middle -join ', '))"
    if ([math]::Abs($end.X-$origin.X) -gt 1 -or [math]::Abs($end.Y-$origin.Y) -gt 1) {
        throw "$build $Panel did not settle at its expected position"
    }
}

$root = (New-Item -ItemType Directory -Path (Join-Path $PSScriptRoot ('target\inspector-sections-' + [guid]::NewGuid().ToString('N')))).FullName
$source = Join-Path $root 'red.png'
if ($Integration) {
    $photo = Join-Path $Integration 'synthetic-hdr-pq-640x320.png'
    foreach ($name in '0.png','1.png','2.png','3.png') {
        Copy-Item -LiteralPath $photo -Destination (Join-Path $root $name)
    }
    $source = Join-Path $root '1.png'
} else {
    $bitmap = [Drawing.Bitmap]::new(640,320)
    try {
        $graphics = [Drawing.Graphics]::FromImage($bitmap)
        try { $graphics.Clear([Drawing.Color]::Red) } finally { $graphics.Dispose() }
        $bitmap.Save($source,[Drawing.Imaging.ImageFormat]::Png)
    } finally { $bitmap.Dispose() }
}
$hash = (Get-FileHash -LiteralPath $source).Hash
$old = $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR
$process = $null
$results = [Collections.Generic.List[object]]::new()
Write-Output "Raw samples in $root"
try {
    foreach ($build in 'official','rust') {
        if (Get-Process -Name $reference.BaseName,$preview.BaseName -ErrorAction SilentlyContinue) {
            throw 'A viewer is already running. Refusing to redirect to an unowned process.'
        }
        $dir = (New-Item -ItemType Directory -Path (Join-Path $root $build)).FullName
        $env:HDRIV_SETTINGS_PATH = Join-Path $dir 'official.json'
        $env:HDRIV_METADATA_CACHE_DIR = Join-Path $dir 'metadata'
        $env:HDR_VIEWER_SETTINGS_DIR = Join-Path $dir 'prefs'
        $exe = if ($build -eq 'official') { $reference.FullName } else { $preview.FullName }
        Start-TestViewer $source
        $process.Refresh()
        $hwnd = $process.MainWindowHandle
        if (![ProbeSize]::Resize($hwnd,1320,680)) { throw 'Could not resize test viewer' }
        Start-Sleep -Milliseconds 1000
        $window = [Windows.Automation.AutomationElement]::FromHandle($hwnd)
        if ($window.Current.ProcessId -ne $process.Id -or (Get-SectionControl 'ViewerFileName').Current.Name -ne [IO.Path]::GetFileName($source)) {
            throw "$build opened the wrong window or image"
        }
        $scale = [ProbeSize]::GetDpiForWindow($hwnd) / 96.0
        $origin = (Get-SectionControl 'InspectorScroll').Current.BoundingRectangle
        if ($scale -lt 1 -or $origin.Width -lt 215*$scale -or $origin.Height -lt 65*$scale) {
            throw 'Invalid inspector size or DPI'
        }
        Test-Section InspectorAnalysisTab ViewerToolsPanel
        Test-Section InspectorGamutTab GamutToolsPanel
        Test-Section InspectorDetailsTab InspectorScroll
        if ($Integration) {
            # Learn each settled location once, then measure a fresh entrance.
            if (![ProbeSize]::Resize($hwnd,1320,1050)) { throw 'Could not resize for tool controls' }
            Start-Sleep -Milliseconds 600
            $toggle = (Get-SectionControl FilmstripToggleButton).GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern)
            if ($toggle.Current.ToggleState -eq 'Off') { Open-Section FilmstripToggleButton }
            $origin = (Get-SectionControl ImageFilmstrip).Current.BoundingRectangle
            Open-Section FilmstripToggleButton
            Test-Section FilmstripToggleButton ImageFilmstrip
            Open-Section TopCropButton
            $origin = (Get-SectionControl CropPanelTitle).Current.BoundingRectangle
            Open-Section CancelCropButton
            Test-Section TopCropButton CropPanelTitle 16
            Open-Section CancelCropButton
            Open-Section InspectorAnalysisTab
            Open-Section ComparisonToggle
            $origin = (Get-SectionControl ComparisonPositionText).Current.BoundingRectangle
            Open-Section ComparisonToggle
            Test-Section ComparisonToggle ComparisonPositionText 8
        }
        Close-TestViewer
        if ((Get-FileHash -LiteralPath $source).Hash -ne $hash) { throw "$build changed the test image" }
    }
    if (!$ObserveOnly) {
        foreach ($run in $results) {
            $label = "$($run.Build) $($run.Panel)"
            if ($run.IntermediateCount -lt 2) { throw "$label showed fewer than two intermediate positions" }
            $previous = $run.Distance
            foreach ($s in $run.Samples) {
                $offset = $s.OffsetPx / $run.Scale
                if ($s.TimeMs -gt 400 -and ($s.Correlation -lt 0.9 -or [math]::Abs($offset) -gt 1)) {
                    throw "$label did not settle at the final position"
                }
                if ($s.Correlation -lt 0.65 -or $s.Contrast -lt 0.10) { continue }
                if ($offset -lt -1 -or $offset -gt $run.Distance+1 -or $offset -gt $previous+1) {
                    throw "$label moved in the wrong direction or overshot"
                }
                $previous = $offset
            }
        }
    }
} finally {
    try { Close-TestViewer } finally {
        $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR = $old
    }
}
