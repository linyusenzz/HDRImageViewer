#Requires -Version 7.3
# Run on an unobscured zh-CN x64 desktop with Windows animations enabled.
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
Add-Type -AssemblyName UIAutomationClient
Add-Type -TypeDefinition (Get-Content -LiteralPath (Join-Path $PSScriptRoot 'bench/InspectorProbe.cs.txt') -Raw)

function Get-InspectorLayout([string]$Stage,[bool]$Visible) {
    $name = if ($build -eq 'official') { 'ImageScroller Pane "图片画布"' } else { 'Group "图片查看区"' }
    $deadline = [datetime]::UtcNow.AddSeconds(8)
    do {
        if ($process.HasExited) { throw "$build exited before $Stage" }
        Start-Sleep -Milliseconds 200
        $tree = winapp ui inspect -a $process.Id --depth 15 2>&1 | Out-String -Width 900
        $text = $tree -replace '\s+', ' '
        if (!$LASTEXITCODE -and $text.Contains('ViewerFileName Text "red.png"') -and
            $text.Contains('InspectorSectionSelector') -eq $Visible -and
            $text.Contains('CloseInspectorButton') -eq $Visible -and
            $text -match ($name + ' \((-?\d+),(-?\d+) (\d+)x(\d+)\)')) {
            $tree | Set-Content -LiteralPath (Join-Path $dir "$Stage.txt")
            if ($Stage.StartsWith('wide')) {
                $state = if ($Visible) { 'on' } else { 'off' }
                $toggle = if ($build -eq 'rust') { '切换侧栏' } else { '切换详情栏' }
                if (!$text.Contains('TopInspectorToggleButton Button "'+$toggle+'" ['+$state+']')) {
                    throw "$build did not expose the $state state of the inspector at $Stage"
                }
            }
            return [pscustomobject]@{
                X = [int]$Matches[1]
                Y = [int]$Matches[2]
                Width = [int]$Matches[3]
                Height = [int]$Matches[4]
            }
        }
    } while ([datetime]::UtcNow -lt $deadline)
    $tree | Set-Content -LiteralPath (Join-Path $dir "$Stage.txt")
    throw "Wrong $build layout at $Stage. See $dir"
}

function Set-InspectorTestWidth([int]$Width) {
    $process.Refresh()
    if (![ProbeSize]::Resize($process.MainWindowHandle, $Width, 680)) { throw 'Could not resize test viewer' }
    Start-Sleep -Milliseconds 500
}

function Assert-InspectorMotion($Run) {
    $opening = $Run.Direction -eq 'open'
    $label = "$($Run.Build) $($Run.Direction)"
    $first = $Run.Samples[0]
    $last = $Run.Samples[-1]
    $shown = if ($opening) { $last } else { $first }
    $hidden = if ($opening) { $first } else { $last }
    if ($null -ne $hidden.OffsetPx -or $null -eq $shown.OffsetPx -or
        [math]::Abs($shown.OffsetPx) -gt 3*$Run.Scale -or $shown.RedLoss -lt 60) {
        throw "$label has incorrect visual endpoints"
    }
    if ($ObserveOnly) { return }
    if ($Run.IntermediateCount -lt 2) { throw "$label showed fewer than two intermediate positions" }
    $previous = $null
    foreach ($sample in $Run.Samples) {
        if ($null -eq $sample.OffsetPx) { continue }
        $offset = $sample.OffsetPx / $Run.Scale
        if ($offset -lt -3 -or $offset -gt 27) { throw "$label exceeded 24 DIP travel tolerance" }
        if ($null -ne $previous) {
            $delta = if ($opening) { $offset - $previous } else { $previous - $offset }
            if ($delta -gt 2) { throw "$label reversed by $delta DIP" }
        }
        $previous = $offset
    }
}

$root = (New-Item -ItemType Directory -Path (Join-Path $PSScriptRoot ('target\inspector-motion-' + [guid]::NewGuid().ToString('N')))).FullName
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
        Set-InspectorTestWidth 1320
        $wide = Get-InspectorLayout 'wide' $true
        Set-InspectorTestWidth 860
        $narrow = Get-InspectorLayout 'narrow' $false
        $scale = [ProbeSize]::GetDpiForWindow($process.MainWindowHandle) / 96.0
        if ($scale -le 0) { throw 'Could not read test viewer DPI' }
        # 324 DIP wide overlay, 12 DIP right margin. Sample well within the
        # height of the fitted test image, even in a letterboxed window.
        $edge = $narrow.X + $narrow.Width - [int][math]::Round(336*$scale)
        $y = $narrow.Y + [int][math]::Floor($narrow.Height/2)
        $target = if ($build -eq 'official') { 'ImageScroller' } else { '图片查看区' }
        Invoke-ViewerInput send-keys --target $target --via send-input 'CTRL+0'
        Start-Sleep -Milliseconds 550
        foreach ($direction in 'open','close') {
            $samples = [InspectorProbe]::Toggle($process,$edge,$y,$scale)
            $middle = @($samples | Where-Object { $null -ne $_.OffsetPx -and $_.OffsetPx -gt 2*$scale -and $_.OffsetPx -lt 23*$scale } |
                Select-Object -ExpandProperty OffsetPx -Unique)
            $results += [pscustomobject]@{
                Build = $build
                Direction = $direction
                Scale = $scale
                EdgeX = $edge
                Y = $y
                IntermediateCount = $middle.Count
                Samples = $samples
            }
            ConvertTo-Json -InputObject $results -Depth 5 | Set-Content -LiteralPath (Join-Path $root 'timings.json') -Encoding utf8
            Write-Output "$build $direction measured $($middle.Count) intermediate positions in px ($($middle -join ', '))"
            $current = Get-InspectorLayout $direction ($direction -eq 'open')
            if ($current.Width -ne $narrow.Width -or $current.Height -ne $narrow.Height) {
                throw "$build resized the image canvas under the overlay"
            }
        }
        Set-InspectorTestWidth 1320
        $closed = Get-InspectorLayout 'wide-closed' $false
        if ([math]::Abs($closed.Width - $wide.Width - 352*$scale) -gt 2) { throw "$build incorrect docked panel width" }
        Invoke-ViewerInput invoke TopInspectorToggleButton
        $reopened = Get-InspectorLayout 'wide-reopened' $true
        if ($reopened.Width -ne $wide.Width) { throw "$build did not restore the docked inspector" }
        Set-InspectorTestWidth 860
        $overlay = Get-InspectorLayout 'explicit-overlay' $true
        if ($overlay.Width -ne $narrow.Width) { throw "$build explicit overlay changed width" }
        Invoke-ViewerInput invoke CloseInspectorButton
        $null = Get-InspectorLayout 'dismissed' $false
        Set-InspectorTestWidth 1320
        Invoke-ViewerInput invoke TopInspectorToggleButton
        $null = Get-InspectorLayout 'wide-again' $true
        Invoke-ViewerInput invoke CloseInspectorButton
        $null = Get-InspectorLayout 'wide-dismissed' $false
        $focus = [Windows.Automation.AutomationElement]::FocusedElement.Current
        Write-Output "$build focus after closing the docked inspector $($focus.AutomationId)"
        if ($focus.ProcessId -ne $process.Id -or $focus.AutomationId -ne 'TopInspectorToggleButton') {
            throw "$build did not restore focus to its title bar toggle"
        }
        Close-TestViewer
        if ((Get-FileHash -LiteralPath $source).Hash -ne $hash) { throw "$build changed the test image" }
        Write-Output "Verified $build narrow overlay, 352 DIP docked column and explicit visibility through resizing"
    }
    foreach ($run in $results) { Assert-InspectorMotion $run }
    if (!$ObserveOnly) {
        # At rest the panel attenuates the same red image. Compare the two
        # builds under the same theme without assuming a particular monitor.
        $shown = @($results | Where-Object Direction -eq 'close' | ForEach-Object { $_.Samples[0].RedLoss })
        if ($shown.Count -ne 2 -or [math]::Abs($shown[0] - $shown[1]) -gt 25) {
            throw "Different inspector background contrast at rest ($($shown -join ', '))"
        }
        Write-Output "Verified narrow panel contrast, official / Rust ($($shown -join ' / '))"
    }
} finally {
    try { Close-TestViewer } finally {
        $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR,$env:WINAPP_UI_WORKFLOW_ID = $old
    }
}
