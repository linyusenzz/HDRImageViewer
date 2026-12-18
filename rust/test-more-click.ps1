#Requires -Version 7.3
# On a zh-CN desktop, dismiss the image menu, then click More exactly once.
param(
    [Parameter(Mandatory)][string]$Integration,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe'),
    [string]$Official,
    [switch]$Keyboard,
    [switch]$PreviewOnly,
    [switch]$LegacyPreview,
    [switch]$EndOnly,
    [switch]$CheckShortcut,
    [switch]$SkipExport,
    [switch]$SkipImageMenu,
    [ValidateRange(10,1500)][int]$HoldMs = 95,
    [ValidateRange(1,20)][int]$Rounds = 2
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'bench/ViewerUi.ps1')
. (Join-Path $PSScriptRoot 'bench/ViewerSize.ps1')
$null = Get-Command winapp -ErrorAction Stop
Add-Type -AssemblyName UIAutomationClient
$preview = Get-Item -LiteralPath $Viewer
if (!$PreviewOnly) {
    if (!$Official) { throw 'Supply -Official or select -PreviewOnly.' }
    $reference = Get-Item -LiteralPath $Official
    if ($reference.VersionInfo.FileVersion -ne '1.0.50.0' -or $reference.FullName -eq $preview.FullName) {
        throw 'Expected a distinct 1.0.50.0 reference viewer.'
    }
}
$fixture = Get-Item -LiteralPath (Join-Path $Integration 'codecs\ultrahdr-Rgb.jpg')
$root = (New-Item -ItemType Directory -Path (Join-Path $PSScriptRoot ('target\more-click-' + [guid]::NewGuid().ToString('N')))).FullName
$log = Join-Path $root 'results.csv'
Write-Output "Raw samples in $log"

if (!('ViewerMenuPointer' -as [type])) {
    Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class ViewerMenuPointer {
    [StructLayout(LayoutKind.Sequential)] struct Point { public int X, Y; }
    [DllImport("user32")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr value);
    [DllImport("user32")] static extern bool GetCursorPos(out Point point);
    [DllImport("user32")] static extern bool SetCursorPos(int x, int y);
    [DllImport("user32")] static extern IntPtr WindowFromPoint(Point point);
    [DllImport("user32")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);
    [DllImport("user32")] static extern IntPtr SendMessageTimeoutW(IntPtr window, uint msg, IntPtr wp,
        IntPtr lp, uint flags, uint timeout, out IntPtr result);
    [DllImport("user32")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32")] static extern short GetAsyncKeyState(int key);
    [DllImport("user32")] static extern void mouse_event(uint flags, int dx, int dy, uint data, UIntPtr extra);
    static void Check(Point p, uint pid, bool atTarget) {
        GetWindowThreadProcessId(GetForegroundWindow(), out uint foreground);
        GetWindowThreadProcessId(WindowFromPoint(p), out uint owner);
        if (pid == 0 || foreground != pid || owner != pid)
            throw new Exception("Viewer obscured or no longer active");
        if (!GetCursorPos(out var actual) || (atTarget && (actual.X != p.X || actual.Y != p.Y)))
            throw new Exception("Pointer interrupted");
        foreach (int key in new int[] {1, 2, 4, 5, 6, 16, 17, 18, 91, 92})
            if (GetAsyncKeyState(key) < 0) throw new Exception("Pointer or modifier busy");
    }
    public static void Move(int x, int y, uint pid) {
        var old = SetThreadDpiAwarenessContext((IntPtr)(-4));
        try {
            var p = new Point { X = x, Y = y };
            Check(p, pid, false);
            if (!SetCursorPos(x, y)) throw new Exception("Could not move pointer");
            Check(p, pid, true);
        } finally { SetThreadDpiAwarenessContext(old); }
    }
    // WM_NCHITTEST on the title bar can distinguish client (1) from caption (2).
    public static int HitTest(IntPtr window, int x, int y, uint pid) {
        GetWindowThreadProcessId(window, out uint owner);
        if (pid == 0 || owner != pid) throw new Exception("Unexpected hit test window");
        var old = SetThreadDpiAwarenessContext((IntPtr)(-4));
        try {
            IntPtr point = (IntPtr)((x & 0xffff) | (y << 16));
            return SendMessageTimeoutW(window, 0x84, IntPtr.Zero, point, 2, 200, out var hit)
                != IntPtr.Zero ? (int)hit : int.MinValue;
        } finally { SetThreadDpiAwarenessContext(old); }
    }
    public static void Click(int x, int y, uint pid, bool right, int holdMs) {
        var old = SetThreadDpiAwarenessContext((IntPtr)(-4));
        try {
            Check(new Point { X = x, Y = y }, pid, true);
            mouse_event(right ? 8u : 2u, 0, 0, 0, UIntPtr.Zero);
            try { System.Threading.Thread.Sleep(right ? 40 : holdMs); }
            finally { mouse_event(right ? 16u : 4u, 0, 0, 0, UIntPtr.Zero); }
            if (!GetCursorPos(out var actual) || actual.X != x || actual.Y != y)
                throw new Exception("Pointer interrupted during click");
        } finally { SetThreadDpiAwarenessContext(old); }
    }
}
'@
}

function Assert-ActiveViewer {
    if ($process.HasExited) { throw "Viewer PID $($process.Id) exited" }
    if (![ViewerForeground]::Matches($process.Id)) { throw "Viewer PID $($process.Id) lost foreground" }
}
function Wait-ViewerText([string]$Text, [switch]$Absent) {
    $deadline = [datetime]::UtcNow.AddSeconds(7)
    do {
        Start-Sleep -Milliseconds 230
        if ($process.HasExited) { throw "Viewer exited before $Text" }
        $tree = winapp ui inspect -a $process.Id --depth 15 | Out-String -Width 900
        $flat = $tree -replace '\s+', ' '
        if (!$LASTEXITCODE -and ($flat.Contains('ViewerFileName') -or $flat.Contains('另存为 HDR') -or $flat.Contains('复制为路径')) -and $flat.Contains($Text) -ne $Absent.IsPresent) { return }
    } while ([datetime]::UtcNow -lt $deadline)
    $tree | Set-Content -LiteralPath (Join-Path $dir 'unexpected.txt')
    throw "Expected '$Text', absent=$($Absent.IsPresent). See $dir"
}
function Invoke-MenuPointer([string]$Selector, [switch]$Right) {
    Assert-ActiveViewer
    $property = if ($Selector -eq '图片查看区') {
        [Windows.Automation.AutomationElement]::NameProperty
    } else { [Windows.Automation.AutomationElement]::AutomationIdProperty }
    $query = [Windows.Automation.PropertyCondition]::new($property, $Selector)
    $element = $window.FindFirst([Windows.Automation.TreeScope]::Descendants, $query)
    if (!$element -or $element.Current.ProcessId -ne $process.Id -or
        !$element.Current.IsEnabled -or $element.Current.IsOffscreen) { throw "Missing active $Selector" }
    if (!$Right -and ($element.Current.ControlType -ne [Windows.Automation.ControlType]::Button -or
        $element.Current.Name -cne '更多选项')) { throw "Expected 更多选项 button for $Selector" }
    $bounds = $element.Current.BoundingRectangle
    if ($bounds.Width -lt 2 -or $bounds.Height -lt 2) { throw "Invalid bounds for $Selector" }
    $x = [int]($bounds.X + $bounds.Width/2)
    $y = [int]($bounds.Y + $bounds.Height/2)
    [ViewerMenuPointer]::Move($x, $y, $process.Id)
    Start-Sleep -Milliseconds 180
    Assert-ActiveViewer
    if ($element.Current.BoundingRectangle -ne $bounds) { throw "$Selector moved during hover" }
    if (!$Right) { $hit = [ViewerMenuPointer]::HitTest($hwnd, $x, $y, $process.Id) }
    [ViewerMenuPointer]::Click($x, $y, $process.Id, $Right.IsPresent, $HoldMs)
    if (!$Right) { return [pscustomobject]@{ Width=$bounds.Width; Height=$bounds.Height; HitTest=$hit } }
}
$settingsButton = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::AutomationIdProperty,'SettingsNavigationItem')
$settingsMenu = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::NameProperty,'设置')
function Get-SettingsBounds {
    try {
        $item = $window.FindFirst([Windows.Automation.TreeScope]::Descendants, $settings)
        if (!$item) { return }
        $info = $item.Current
        if ($info.ProcessId -ne $process.Id) { throw 'Unexpected settings process' }
        if ($info.IsOffscreen -or $info.Name -cne '设置' -or $info.ControlType -ne $settingsType) { return }
        $bounds = $info.BoundingRectangle
        if ($bounds.Width -gt 0 -and $bounds.Height -gt 0) { return $bounds }
    } catch [Windows.Automation.ElementNotAvailableException] { return }
}

function Test-MoreClick([string]$Build, [int]$Round) {
    $isOfficial = $Build -eq 'Official'
    $legacy = !$isOfficial -and $LegacyPreview
    $exe = if ($isOfficial) { $reference.FullName } else { $preview.FullName }
    $canvas = if ($isOfficial) { 'ImageScroller' } else { '图片查看区' }
    $more = if ($legacy) { 'ViewerMoreButton' } else { 'MoreButton' }
    $settings = if ($legacy) { $settingsMenu } else { $settingsButton }
    $settingsType = if ($legacy) { [Windows.Automation.ControlType]::MenuItem } else { [Windows.Automation.ControlType]::Button }
    $dir = (New-Item -ItemType Directory -Path (Join-Path $root "$Round-$Build")).FullName
    $env:HDRIV_SETTINGS_PATH = Join-Path $dir 'official.json'
    $env:HDRIV_METADATA_CACHE_DIR = Join-Path $dir 'metadata'
    $env:HDR_VIEWER_SETTINGS_DIR = $dir
    [IO.File]::WriteAllText((Join-Path $dir 'viewer.ini'), 'language=zh-CN')
    $image = Join-Path $dir 'sample {1}.jpg'
    Copy-Item -LiteralPath $fixture.FullName -Destination $image
    $hash = (Get-FileHash -LiteralPath $image).Hash
    if (Get-Process -Name HdrImageViewer,hdr-image-viewer -ErrorAction SilentlyContinue) {
        throw 'A viewer is already running. Refusing to redirect input to it.'
    }
    try {
        $stage = 'viewer startup'
        Start-TestViewer $image
        Wait-ViewerText 'SingleLayerHdrSaveAsButton'
        $process.Refresh()
        $hwnd = $process.MainWindowHandle
        $window = [Windows.Automation.AutomationElement]::FromHandle($hwnd)
        if (!$window -or $window.Current.ProcessId -ne $process.Id) { throw 'Unexpected viewer window' }
        if (!$SkipExport) {
            $stage = 'open export options'
            Invoke-ViewerInput invoke SingleLayerHdrSaveAsButton
            Wait-ViewerText 'CloseButton Button "取消"'
            $stage = 'dismiss export options'
            Invoke-ViewerInput invoke CloseButton
            Start-Sleep -Milliseconds 400
        }
        $stage = 'resize'
        if (![ProbeSize]::Resize($hwnd,420,570)) { throw "Could not shrink $Build" }
        Start-Sleep -Milliseconds 550
        $dpi = [ProbeSize]::GetDpiForWindow($hwnd)
        $size = $window.Current.BoundingRectangle
        if ([math]::Abs($size.Width-420*$dpi/96) -gt 1 -or [math]::Abs($size.Height-570*$dpi/96) -gt 1) {
            throw "Unexpected window size $size at $dpi DPI"
        }
        if (!$SkipImageMenu) {
            $stage = 'open image menu'
            Assert-ActiveViewer
            if ($Keyboard) { Invoke-ViewerInput send-keys --target $canvas --via send-input 'SHIFT+F10' }
            else { Invoke-MenuPointer $canvas -Right }
            Wait-ViewerText '复制为路径'
            $stage = 'dismiss image menu'
            Assert-ActiveViewer
            Invoke-ViewerInput send-keys --via send-input 'ESC'
            Wait-ViewerText '复制为路径' -Absent
            Start-Sleep -Milliseconds 450
        }
        $stage = 'first click on More'
        if (Get-SettingsBounds) { throw 'Settings visible before opening More' }
        $bar = if (!$legacy) {
            $query = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::AutomationIdProperty, 'ViewerCommandBar')
            $element = $window.FindFirst([Windows.Automation.TreeScope]::Descendants, $query)
            $element.GetCurrentPattern([Windows.Automation.ExpandCollapsePattern]::Pattern)
        }
        $moreBounds = Invoke-MenuPointer $more
        $timer = [Diagnostics.Stopwatch]::StartNew()
        $stage = 'observe Settings after first click'
        $visibleAt = $null
        $missingAt = $null
        $lastVisible = $null
        $samples = [Collections.Generic.List[object]]::new()
        # A separate control run avoids any UIA queries while the popup animates.
        if ($EndOnly) { Start-Sleep -Milliseconds 1000 }
        do {
            Assert-ActiveViewer
            $expanded = if ($bar) { $bar.Current.ExpandCollapseState -eq [Windows.Automation.ExpandCollapseState]::Expanded }
            $bounds = Get-SettingsBounds
            $ms = $timer.ElapsedMilliseconds
            $visible = $null -ne $bounds
            if ($visible) { $lastVisible = $bounds }
            $samples.Add([pscustomobject]@{
                ElapsedMs = $ms; SettingsVisible = $visible; CommandBarExpanded = $expanded
                SettingsWidthPx = $bounds.Width; SettingsHeightPx = $bounds.Height
            })
            if ($visible -and $null -eq $visibleAt) { $visibleAt = $ms }
            elseif (!$visible -and $null -ne $visibleAt -and $null -eq $missingAt) { $missingAt = $ms }
            if ($ms -ge 1000) { break }
            Start-Sleep -Milliseconds 40
        } while ($true)
        $samples | Export-Csv -LiteralPath (Join-Path $dir 'samples.csv')
        $shortcut = $null
        if (!$visible -or ($bar -and !$expanded)) {
            winapp ui inspect -a $process.Id --depth 16 | Out-String -Width 900 | Set-Content -LiteralPath (Join-Path $dir 'after-click.txt')
        } elseif ($CheckShortcut -and !$isOfficial) {
            # Do not move focus back to the canvas. Test the actual focus left by dismissal.
            $stage = 'dismiss More and open the inspector with I'
            Assert-ActiveViewer
            Invoke-ViewerInput send-keys --via send-input 'ESC'
            Start-Sleep -Milliseconds 450
            if (Get-SettingsBounds) { throw 'Settings still visible after Esc' }
            Wait-ViewerText 'InspectorSectionSelector' -Absent
            Assert-ActiveViewer
            Invoke-ViewerInput send-keys --via send-input 'vk=0x49'
            Wait-ViewerText 'InspectorSectionSelector'
            $shortcut = $true
        }
        if ((Get-FileHash -LiteralPath $image).Hash -ne $hash) { throw 'Changed input file' }
        [pscustomobject]@{
            Build = $Build; Round = $Round; Dpi = $dpi
            CanvasActivation = $script:canvasActivationUsed
            HoldMs = $HoldMs
            InspectorShortcut = $shortcut
            MoreId = $more
            HitTest = $moreBounds.HitTest
            MoreWidthDip = [math]::Round($moreBounds.Width*96/$dpi, 2)
            MoreHeightDip = [math]::Round($moreBounds.Height*96/$dpi, 2)
            SettingsWidthDip = if ($lastVisible) { [math]::Round($lastVisible.Width*96/$dpi, 2) }
            SettingsHeightDip = if ($lastVisible) { [math]::Round($lastVisible.Height*96/$dpi, 2) }
            ExportDialog = !$SkipExport
            ImageMenu = if ($SkipImageMenu) { 'None' } elseif ($Keyboard) { 'Shift+F10' } else { 'RightClick' }
            EndOnly = $EndOnly.IsPresent
            FirstVisibleMs = $visibleAt; FirstMissingAfterOpenMs = $missingAt
            Samples = $samples.Count; ObservedMs = $ms; CommandBarExpanded = $expanded
            OpenAtEnd = $visible -and (!$bar -or $expanded)
        }
    } catch {
        throw "$Build round $Round failed during $stage. $($_.Exception.Message)"
    } finally { Close-TestViewer }
}

$process = $null
$previous = $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR,$env:WINAPP_UI_WORKFLOW_ID
try {
    if (!$env:WINAPP_UI_WORKFLOW_ID) { $env:WINAPP_UI_WORKFLOW_ID = [guid]::NewGuid().ToString('N') }
    $failed = 0
    for ($round = 1; $round -le $Rounds; $round++) {
        $order = if ($PreviewOnly) { 'Rust' } elseif ($round % 2) { 'Official','Rust' } else { 'Rust','Official' }
        foreach ($build in $order) {
            $result = Test-MoreClick $build $round
            $result | Export-Csv -LiteralPath $log -Append
            Write-Output "$build round $round first visible $($result.FirstVisibleMs) ms, first missing $($result.FirstMissingAfterOpenMs) ms, open at end $($result.OpenAtEnd)"
            if (!$result.OpenAtEnd) { $failed++ }
        }
    }
    if ($failed) { throw "$failed first clicks failed to keep More open. See $log" }
} finally {
    $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR,$env:WINAPP_UI_WORKFLOW_ID = $previous
}
