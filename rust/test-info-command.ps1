#Requires -Version 7.3
# The reference toggles its preference. In Rust, File Info shows details
# while Escape dismisses a narrow overlay without unpinning the wide sidebar.
param(
    [Parameter(Mandatory)][string]$Official,
    [Parameter(Mandatory)][string]$Integration,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe'),
    [switch]$Fullscreen
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'bench/ViewerUi.ps1')
. (Join-Path $PSScriptRoot 'bench/ViewerSize.ps1')
Add-Type -AssemblyName UIAutomationClient
$reference = Get-Item -LiteralPath $Official
$preview = Get-Item -LiteralPath $Viewer
if ($reference.VersionInfo.FileVersion -ne '1.0.50.0' -or $reference.FullName -eq $preview.FullName) {
    throw 'Expected a distinct 1.0.50.0 reference viewer.'
}
$root = Join-Path $PSScriptRoot ('target\info-command-' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $root
$photo = Join-Path $root 'info.png'
Copy-Item -LiteralPath (Join-Path $Integration 'synthetic-hdr-pq-640x320.png') -Destination $photo
$log = Join-Path $root 'results.csv'
Write-Output "Raw samples in $log"

function Assert-ActiveViewer {
    if ($process.HasExited -or ![ViewerForeground]::Matches($process.Id) -or $window.Current.ProcessId -ne $process.Id) {
        throw "$build viewer exited or lost foreground"
    }
}

function Get-VisibleControl([string]$Id) {
    $query = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::AutomationIdProperty, $Id)
    foreach ($element in $window.FindAll([Windows.Automation.TreeScope]::Descendants, $query)) {
        $info = $element.Current
        if ($info.ProcessId -ne $process.Id) { throw "Wrong PID for $Id" }
        if (!$info.IsOffscreen -and $info.BoundingRectangle.Width -gt 0 -and $info.BoundingRectangle.Height -gt 0) {
            return $element
        }
    }
}

function Get-SavedInspector {
    if ($build -eq 'Official') {
        if (!(Test-Path -LiteralPath $env:HDRIV_SETTINGS_PATH)) { return $true }
        $pref = (Get-Content -LiteralPath $env:HDRIV_SETTINGS_PATH -Raw | ConvertFrom-Json).ShowInspectorPanel
        if ($pref -is [bool]) { return $pref }
    } else {
        $ini = Join-Path $env:HDR_VIEWER_SETTINGS_DIR 'viewer.ini'
        if (!(Test-Path -LiteralPath $ini)) { return $true }
        if ((Get-Content -LiteralPath $ini -Raw) -match '(?m)^inspector=(true|false)\r?$') {
            return $Matches[1] -eq 'true'
        }
    }
    throw "$build missing inspector setting"
}

function Send-ViewerKey([string]$Key) {
    Assert-ActiveViewer
    Invoke-ViewerInput send-keys --target $canvas --via send-input $Key
}

function Measure-InfoState([string]$Step, [int]$Dip, [bool]$Visible, [bool]$Saved, [switch]$Resize) {
    Assert-ActiveViewer
    if ($Resize -and ![ProbeSize]::Resize($hwnd, $Dip, 740)) { throw "Cannot resize $build" }
    # Allow both the panel animation and the reference's debounced settings write to finish.
    Start-Sleep -Milliseconds 650
    Assert-ActiveViewer
    $dpi = [ProbeSize]::GetDpiForWindow($hwnd)
    $width = [math]::Round($window.Current.BoundingRectangle.Width * 96 / $dpi, 1)
    $title = Get-VisibleControl ViewerFileName
    if ($Dip) {
        if ([math]::Abs($width - $Dip) -gt 1 -or $title.Current.Name -cne 'info.png') {
            throw "$build expected info.png at $Dip DIP during $Step, got $width DIP"
        }
    } elseif ($title -or (Get-VisibleControl MoreButton)) { throw "$build still windowed during $Step" }
    $panel = $null -ne (Get-VisibleControl InspectorSectionSelector)
    $close = $null -ne (Get-VisibleControl CloseInspectorButton)
    $pref = Get-SavedInspector
    [pscustomobject]@{
        Build = $build; Step = $Step; WidthDip = $width; Fullscreen = !$Dip
        PanelVisible = $panel; CloseVisible = $close; Saved = $pref
    } | Export-Csv -LiteralPath $log -Append
    Write-Output "$build $Step panel=$panel close=$close saved=$pref"
    if ($panel -ne $Visible -or $close -ne $Visible -or $pref -ne $Saved) {
        $failures.Add("$build $Step expected visible=$Visible and saved=$Saved")
    }
}

$failures = [Collections.Generic.List[string]]::new()
$old = $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR,$env:WINAPP_UI_WORKFLOW_ID
$process = $null
try {
    if (!$env:WINAPP_UI_WORKFLOW_ID) { $env:WINAPP_UI_WORKFLOW_ID = [guid]::NewGuid().ToString('N') }
    foreach ($build in 'Official','Rust') {
        if (Get-Process -Name HdrImageViewer,hdr-image-viewer,$reference.BaseName,$preview.BaseName -ErrorAction SilentlyContinue) {
            throw 'A viewer is already running. Refusing to redirect input.'
        }
        $dir = (New-Item -ItemType Directory -Path (Join-Path $root $build)).FullName
        $env:HDRIV_SETTINGS_PATH = Join-Path $dir 'official.json'
        $env:HDRIV_METADATA_CACHE_DIR = Join-Path $dir 'metadata'
        $env:HDR_VIEWER_SETTINGS_DIR = Join-Path $dir 'prefs'
        $exe = if ($build -eq 'Official') { $reference.FullName } else { $preview.FullName }
        $canvas = if ($build -eq 'Official') { 'ImageScroller' } else { '图片查看区' }
        Start-TestViewer $photo
        Start-Sleep -Milliseconds 1600
        $process.Refresh()
        $hwnd = $process.MainWindowHandle
        $window = [Windows.Automation.AutomationElement]::FromHandle($hwnd)
        Measure-InfoState initial 1320 $true $true -Resize
        if ($Fullscreen) {
            Send-ViewerKey 'vk=0x7a'
            Measure-InfoState fullscreen 0 $false $true
            Send-ViewerKey 'ALT+ENTER'
            Measure-InfoState fullscreen-info 0 $false $false
            Send-ViewerKey 'ESC'
            Measure-InfoState restored 1320 $false $false
            Send-ViewerKey 'vk=0x7a'
            Measure-InfoState fullscreen-again 0 $false $false
            Send-ViewerKey 'vk=0x49'
            Measure-InfoState fullscreen-i 0 $false $true
            Send-ViewerKey 'ESC'
            Measure-InfoState restored-again 1320 $true $true
        } elseif ($build -eq 'Rust') {
            Measure-InfoState narrow 420 $false $true -Resize
            Send-ViewerKey 'ALT+ENTER'
            Measure-InfoState narrow-info 420 $true $true
            Send-ViewerKey 'ALT+ENTER'
            Measure-InfoState narrow-repeat 420 $true $true
            if (!(Get-VisibleControl FileExpander)) { throw 'File Info did not show Details' }
            Send-ViewerKey 'ESC'
            Measure-InfoState narrow-dismissed 420 $false $true
            Measure-InfoState wide-on 1320 $true $true -Resize
            Send-ViewerKey 'vk=0x49'
            Measure-InfoState wide-off 1320 $false $false
            Send-ViewerKey 'ALT+ENTER'
            Measure-InfoState wide-info 1320 $true $true
        } else {
            Measure-InfoState narrow 420 $false $true -Resize
            Send-ViewerKey 'ALT+ENTER'
            Measure-InfoState narrow-info-off 420 $false $false
            Measure-InfoState wide-off 1320 $false $false -Resize
            Measure-InfoState narrow-off 420 $false $false -Resize
            Send-ViewerKey 'ALT+ENTER'
            Measure-InfoState narrow-info-on 420 $false $true
            Measure-InfoState wide-on 1320 $true $true -Resize
            Measure-InfoState narrow-again 420 $false $true -Resize
            Send-ViewerKey 'vk=0x49'
            Measure-InfoState requested 420 $true $true
            Send-ViewerKey 'ALT+ENTER'
            Measure-InfoState requested-off 420 $false $false
            Send-ViewerKey 'ALT+ENTER'
            Measure-InfoState requested-on 420 $true $true
        }
        Close-TestViewer
    }
    if ($failures.Count) { throw ($failures -join [Environment]::NewLine) }
} finally {
    $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR,$env:WINAPP_UI_WORKFLOW_ID = $old
    Close-TestViewer
}
