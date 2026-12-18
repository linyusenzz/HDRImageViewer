#Requires -Version 7.3
# Compare physical-pixel zoom transitions on an unobscured Chinese desktop.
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
Add-Type -AssemblyName System.Drawing.Common
Add-Type -TypeDefinition (Get-Content -LiteralPath (Join-Path $PSScriptRoot 'bench/ScreenProbe.cs.txt') -Raw)

function Get-ZoomCanvas {
    $pattern = if ($build -eq 'official') { 'ImageScroller Pane "图片画布"' } else { 'Group "图片查看区"' }
    $deadline = [datetime]::UtcNow.AddSeconds(8)
    do {
        if ($process.HasExited) { throw "$build exited during zoom setup." }
        Start-Sleep -Milliseconds 200
        $tree = (winapp ui inspect -a $process.Id --depth 15 2>&1 | Out-String -Width 900) -replace '\s+', ' '
        if (!$LASTEXITCODE -and $tree.Contains('ViewerFileName Text "red.png"') -and
            $tree -match ($pattern + ' \((-?\d+),(-?\d+) (\d+)x(\d+)\)')) {
            if ([int]$Matches[3] -lt 840 -or [int]$Matches[4] -lt 410) { throw 'Canvas too small for 125%.' }
            return [pscustomobject]@{
                X = [int]$Matches[1] + [int][math]::Floor([int]$Matches[3]/2)
                Y = [int]$Matches[2] + [int][math]::Floor([int]$Matches[4]/2)
            }
        }
    } while ([datetime]::UtcNow -lt $deadline)
    $tree | Set-Content -LiteralPath (Join-Path $dir 'canvas.txt')
    throw "Missing $build canvas or image. See $dir"
}

$root = (New-Item -ItemType Directory -Path (Join-Path $PSScriptRoot ('target\zoom-motion-' + [guid]::NewGuid().ToString('N')))).FullName
$source = Join-Path $root 'red.png'
$bitmap = [Drawing.Bitmap]::new(640,320)
try {
    $graphics = [Drawing.Graphics]::FromImage($bitmap)
    try { $graphics.Clear([Drawing.Color]::Red) } finally { $graphics.Dispose() }
    $bitmap.Save($source,[Drawing.Imaging.ImageFormat]::Png)
} finally { $bitmap.Dispose() }
$hash = (Get-FileHash -LiteralPath $source).Hash
$old = $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR,$env:WINAPP_UI_WORKFLOW_ID
$process = $null
$results = @()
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
        Start-TestViewer $source
        $null = Get-ZoomCanvas
        $target = if ($build -eq 'official') { 'ImageScroller' } else { '图片查看区' }
        Invoke-ViewerInput send-keys --target $target --via send-input 'CTRL+1'
        Start-Sleep -Milliseconds 650
        $center = Get-ZoomCanvas
        foreach ($zoomIn in $true,$false) {
            $key = if ($zoomIn) { '+' } else { '-' }
            $samples = [ViewerProbe]::ZoomMotion($process,$center.X,$center.Y,$zoomIn)
            $middle = @($samples | Where-Object { $_.OffsetPx -gt 321 -and $_.OffsetPx -lt 399 })
            $results += [pscustomobject]@{
                Build = $build
                Key = $key
                CenterX = $center.X
                CenterY = $center.Y
                IntermediateCount = $middle.Count
                Samples = $samples
            }
            ConvertTo-Json -InputObject $results -Depth 5 | Set-Content -LiteralPath (Join-Path $root 'timings.json') -Encoding utf8
            Write-Output "$build $key edge offsets (px) $($samples.OffsetPx -join ', ')"
            $step = if ($zoomIn) { 1 } else { -1 }
            $goal = if ($zoomIn) { 400 } else { 320 }
            $last = $samples[0].OffsetPx
            foreach ($sample in $samples) {
                $x = $sample.OffsetPx
                if ($x -lt 319 -or $x -gt 401 -or ($x - $last)*$step -lt 0) {
                    throw "$build $key zoom reversed or overshot at $x"
                }
                $last = $x
            }
            if ([math]::Abs($last - $goal) -gt 1) { throw "$build $key ended at $last instead of $goal" }
        }
        Close-TestViewer
        if ((Get-FileHash -LiteralPath $source).Hash -ne $hash) { throw "$build changed the source." }
    }
    if (!$ObserveOnly) {
        foreach ($run in $results) {
            if ($run.IntermediateCount -lt 2) { throw "$($run.Build) $($run.Key) has fewer than two intermediate positions." }
        }
    }
} finally {
    try { Close-TestViewer } finally {
        $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR,$env:WINAPP_UI_WORKFLOW_ID = $old
    }
}
