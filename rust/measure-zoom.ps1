#Requires -Version 7.3
# Run on an unlocked Windows desktop with the viewer unobstructed.
param(
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe'),
    [ValidateRange(1,20)][int]$Rounds=4
)
$ErrorActionPreference='Stop'
$exe=(Get-Item -LiteralPath $Viewer).FullName
if (Get-Process -Name HdrImageViewer -ErrorAction SilentlyContinue) { throw 'An official viewer is already running.' }
. (Join-Path $PSScriptRoot 'bench/ViewerUi.ps1')
Add-Type -AssemblyName UIAutomationClient
Add-Type -TypeDefinition (Get-Content -LiteralPath (Join-Path $PSScriptRoot 'bench/ScreenProbe.cs.txt') -Raw)
[ViewerProbe]::Panorama=$true
$root=(New-Item -ItemType Directory -Path (Join-Path $PSScriptRoot ('target\zoom-' + [guid]::NewGuid().ToString('N')))).FullName
$source=Join-Path $root 'detail.png'
[ViewerProbe]::Generate($source,$false,$true)
$hash=(Get-FileHash -LiteralPath $source).Hash
$old=$env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR
$process=$null
try {
    $env:HDRIV_SETTINGS_PATH=Join-Path $root 'official.json'
    $env:HDRIV_METADATA_CACHE_DIR=Join-Path $root 'metadata'
    $env:HDR_VIEWER_SETTINGS_DIR=Join-Path $root 'prefs'
    $results=for($i=0;$i -lt $Rounds;$i++) {
        Start-TestViewer $source
        Start-Sleep -Milliseconds 4800
        $process.Refresh()
        $window=[Windows.Automation.AutomationElement]::FromHandle($process.MainWindowHandle)
        $condition=[Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::AutomationIdProperty,'ZoomSlider')
        $slider=$window.FindFirst([Windows.Automation.TreeScope]::Descendants,$condition)
        $range=$slider.GetCurrentPattern([Windows.Automation.RangeValuePattern]::Pattern)
        if ($range.Current.Value -ge 25 -or $slider.Current.ProcessId -ne $process.Id) { throw 'Expected a small fit view before zooming' }
        $process.Refresh()
        $private=$process.PrivateMemorySize64/1MB
        if ([ViewerProbe]::HasDetail($process)) {throw 'Fine pattern already resolved before zooming'}
        $start=[Diagnostics.Stopwatch]::GetTimestamp()
        $range.SetValue(100)
        $detail=[ViewerProbe]::WaitDetail($process,$start)
        Start-Sleep -Milliseconds 950
        if ([math]::Abs($range.Current.Value-100) -gt 0.1) {throw 'Zoom level did not remain at 100%'}
        if (![ViewerProbe]::HasDetail($process)) {throw 'Fine pattern lost during source restoration'}
        $process.Refresh()
        [PSCustomObject]@{ Round=$i+1; IdlePrivateMiB=$private; DetailVisibleMs=$detail; ZoomPrivateMiB=$process.PrivateMemorySize64/1MB }
        Close-TestViewer
    }
    if ((Get-FileHash -LiteralPath $source).Hash -ne $hash) {throw 'Input changed'}
    $results|ConvertTo-Json -AsArray|Set-Content -LiteralPath (Join-Path $root 'timings.json')
    Write-Host "Raw samples in $root"
    $results
} finally {
    $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR=$old
    Close-TestViewer
}
