#Requires -Version 7.3
# Compare the image centre with the visible canvas centre on a zh-CN desktop.
param(
    [Parameter(Mandatory)][string]$Official,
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
Add-Type -TypeDefinition (Get-Content -LiteralPath (Join-Path $PSScriptRoot 'bench/AnchorProbe.cs.txt') -Raw)

function Set-AnchorSize([int]$Width, [int]$Height) {
    $process.Refresh()
    if (![ProbeSize]::Resize($process.MainWindowHandle,$Width,$Height)) { throw 'Could not resize test viewer' }
    Start-Sleep -Milliseconds 600
}

function Get-AnchorLayout([string]$Stage, [bool]$Panel) {
    $canvas = if ($build -eq 'official') { 'ImageScroller Pane "图片画布"' } else { 'Group "图片查看区"' }
    $deadline = [datetime]::UtcNow.AddSeconds(9)
    do {
        if ($process.HasExited) { throw "$build exited at $Stage" }
        Start-Sleep -Milliseconds 200
        $tree = winapp ui inspect -a $process.Id --depth 15 2>&1 | Out-String -Width 900
        $text = $tree -replace '\s+', ' '
        $zoom = [regex]::Match($text,'ZoomLevelText Text "([\d.]+)%"')
        if (!$LASTEXITCODE -and $text.Contains('ViewerFileName Text "anchor.png"') -and
            $text.Contains('InspectorSectionSelector') -eq $Panel -and $zoom.Success -and
            $text -match ($canvas + ' (?:\[[^\]]+\] )*\((-?\d+),(-?\d+) (\d+)x(\d+)\)')) {
            $tree | Set-Content -LiteralPath (Join-Path $dir "$Stage.txt")
            return [pscustomobject]@{
                X = [int]$Matches[1]
                Y = [int]$Matches[2]
                Width = [int]$Matches[3]
                Height = [int]$Matches[4]
                ZoomPercent = [double]$zoom.Groups[1].Value
            }
        }
    } while ([datetime]::UtcNow -lt $deadline)
    $tree | Set-Content -LiteralPath (Join-Path $dir "$Stage.txt")
    throw "Missing $build canvas, zoom or inspector state at $Stage. See $dir"
}

function Measure-Anchor([string]$Stage, [bool]$Panel = $true) {
    $c = Get-AnchorLayout $Stage $Panel
    $xy = [AnchorProbe]::Measure($process,$c.X,$c.Y,$c.Width,$c.Height)
    Start-Sleep -Milliseconds 100
    $repeat = [AnchorProbe]::Measure($process,$c.X,$c.Y,$c.Width,$c.Height)
    if ([math]::Abs($repeat[0]-$xy[0]) -gt 1 -or [math]::Abs($repeat[1]-$xy[1]) -gt 1) {
        throw "$build at $Stage is not stationary"
    }
    $sample = [pscustomobject]@{
        Build = $build
        Stage = $Stage
        Inspector = $Panel
        Canvas = $c
        OffsetX = $xy[0]
        OffsetY = $xy[1]
        DriftX = if ($pan) { $xy[0]-$pan.OffsetX } else { 0 }
        DriftY = if ($pan) { $xy[1]-$pan.OffsetY } else { 0 }
    }
    $results.Add($sample)
    ConvertTo-Json -InputObject $results.ToArray() -Depth 4 | Set-Content -LiteralPath (Join-Path $root 'anchors.json') -Encoding utf8
    Write-Host "$build $Stage $($c.Width)x$($c.Height) $($c.ZoomPercent)% offset ($($sample.OffsetX),$($sample.OffsetY)) drift ($($sample.DriftX),$($sample.DriftY)) px"
    return $sample
}

$root = (New-Item -ItemType Directory -Path (Join-Path $PSScriptRoot ('target\pan-anchor-' + [guid]::NewGuid().ToString('N')))).FullName
$source = Join-Path $root 'anchor.png'
$bitmap = [Drawing.Bitmap]::new(4000,3000)
try {
    $graphics = [Drawing.Graphics]::FromImage($bitmap)
    try {
        $graphics.Clear([Drawing.Color]::Black)
        $graphics.FillRectangle([Drawing.Brushes]::Yellow,0,0,2000,1500)
        $graphics.FillRectangle([Drawing.Brushes]::Lime,2000,0,2000,1500)
        $graphics.FillRectangle([Drawing.Brushes]::Red,0,1500,2000,1500)
    } finally { $graphics.Dispose() }
    $bitmap.Save($source,[Drawing.Imaging.ImageFormat]::Png)
} finally { $bitmap.Dispose() }
$hash = (Get-FileHash -LiteralPath $source).Hash
$old = $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR,$env:WINAPP_UI_WORKFLOW_ID
$process = $null
$results = [Collections.Generic.List[object]]::new()
Write-Output "Raw samples in $root"
try {
    if (!$env:WINAPP_UI_WORKFLOW_ID) { $env:WINAPP_UI_WORKFLOW_ID = [guid]::NewGuid().ToString('N') }
    foreach ($build in 'official','rust') {
        if (Get-Process -Name $reference.BaseName,$preview.BaseName -ErrorAction SilentlyContinue) {
            throw 'A viewer is already running. Refusing to redirect to an unowned process.'
        }
        $dir = (New-Item -ItemType Directory -Path (Join-Path $root $build)).FullName
        $env:HDRIV_SETTINGS_PATH = Join-Path $dir 'official.json'
        $env:HDRIV_METADATA_CACHE_DIR = Join-Path $dir 'metadata'
        $env:HDR_VIEWER_SETTINGS_DIR = Join-Path $dir 'prefs'
        $exe = if ($build -eq 'official') { $reference.FullName } else { $preview.FullName }
        $pan = $null
        Start-TestViewer $source
        Set-AnchorSize 1320 680
        $null = Get-AnchorLayout 'fit' $true
        $target = if ($build -eq 'official') { 'ImageScroller' } else { '图片查看区' }
        Invoke-ViewerInput send-keys --target $target --via send-input 'CTRL+1'
        Start-Sleep -Milliseconds 850
        $center = Measure-Anchor 'initial'
        $c = $center.Canvas
        if ($c.ZoomPercent -ne 100 -or [math]::Abs($center.OffsetX) -gt 3 -or [math]::Abs($center.OffsetY) -gt 3) {
            throw "$build did not start at centred 100%"
        }
        $x = $c.X + [int][math]::Floor($c.Width/2)
        $y = $c.Y + [int][math]::Floor($c.Height/2)
        [AnchorProbe]::CheckDrag($process,$x,$y,100,60)
        Invoke-ViewerInput drag $target "$($x+100),$($y+60)" --hold-ms 150 --dwell-ms 150
        Start-Sleep -Milliseconds 650
        $pan = Measure-Anchor 'panned'
        if ([math]::Abs($pan.OffsetX-100) -gt 25 -or [math]::Abs($pan.OffsetY-60) -gt 20) {
            throw "$build did not follow the test drag"
        }
        Invoke-ViewerInput invoke TopInspectorToggleButton
        Start-Sleep -Milliseconds 550
        $closed = Measure-Anchor 'closed' $false
        Invoke-ViewerInput invoke TopInspectorToggleButton
        Start-Sleep -Milliseconds 550
        $opened = Measure-Anchor 'reopened'
        Set-AnchorSize 1180 680
        $narrower = Measure-Anchor 'width'
        Set-AnchorSize 1180 550
        $shorter = Measure-Anchor 'height'
        Set-AnchorSize 1320 680
        $restored = Measure-Anchor 'restored'
        if ($closed.Canvas.Width -le $c.Width -or $opened.Canvas.Width -ne $c.Width -or
            $narrower.Canvas.Width -ge $c.Width -or $shorter.Canvas.Height -ge $c.Height -or
            $restored.Canvas.Width -ne $c.Width -or $restored.Canvas.Height -ne $c.Height) {
            throw "$build did not exercise the requested layout changes"
        }
        Close-TestViewer
        if ((Get-FileHash -LiteralPath $source).Hash -ne $hash) { throw "$build changed the test image" }
    }
    if (!$ObserveOnly) {
        # 1.0.50.0 anchors the left edge on the first column resize and may
        # change the percentage on height changes. Keep those observations
        # for comparison. The fixed-scale centre guarantee belongs to Rust.
        foreach ($sample in ($results | Where-Object Build -eq 'rust')) {
            if ([math]::Abs($sample.DriftX) -gt 2 -or [math]::Abs($sample.DriftY) -gt 2 -or
                $sample.Canvas.ZoomPercent -ne 100) {
                throw "$($sample.Build) at $($sample.Stage) lost the 100% anchor. See $root\anchors.json"
            }
        }
        Write-Output "Verified stable Rust viewport centre and 100% through all five layout changes"
    }
} finally {
    try { Close-TestViewer } finally {
        $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR,$env:WINAPP_UI_WORKFLOW_ID = $old
    }
}
