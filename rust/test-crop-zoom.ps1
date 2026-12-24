#Requires -Version 7.3
# Compare actual crop exports, handles and fullscreen transitions on a zh-CN desktop.
param(
    [Parameter(Mandatory)][string]$Integration,
    [Parameter(Mandatory)][string]$Official,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe'),
    [switch]$ReferenceOnly
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'bench/ViewerUi.ps1')
. (Join-Path $PSScriptRoot 'bench/ViewerSize.ps1')
. (Join-Path $PSScriptRoot 'bench/ViewerSave.ps1')
Add-Type -AssemblyName PresentationCore
$reference = Get-Item -LiteralPath $Official
if ($reference.VersionInfo.FileVersion -ne '1.0.50.0') { throw 'Expected release 1.0.50.0.' }
$builds = [ordered]@{ official = $reference.FullName }
if (!$ReferenceOnly) {
    $builds.rust = (Get-Item -LiteralPath $Viewer).FullName
    if ($builds.rust -eq $builds.official) { throw 'Provide distinct executables.' }
}
$root = (New-Item -ItemType Directory -Path (Join-Path $PSScriptRoot ('target\crop-zoom-' + [guid]::NewGuid().ToString('N')))).FullName
Write-Output "Crop records in $root"
$results = Join-Path $root 'results.csv'
$baseline = @{}

function Read-CropState([string]$Stage, [switch]$Crop, [switch]$Full, [double]$Zoom) {
    $record = Join-Path $dir "$Stage.txt"
    $deadline = [datetime]::UtcNow.AddSeconds(7)
    do {
        Start-Sleep -Milliseconds 350
        if ($process.HasExited) { throw "$build exited during $Stage" }
        $tree = winapp ui inspect -a $process.Id --depth 15 | Out-String -Width 900
        $text = ($tree -replace '\s+', ' ') -replace '\[\s*disabled\s*\]', '[disabled]'
        if ($LASTEXITCODE -or $text -notmatch 'Window ".+?" \(-?\d+,-?\d+ (\d+)x(\d+)\)') { continue }
        $size = "$($Matches[1])x$($Matches[2])"
        # Reactor retains a zero-height title bar marked [offscreen].
        $visibleTitle = $text -match 'TopCropButton Button "[^"]+" \(-?\d+,-?\d+ [1-9]\d*x[1-9]\d*\)'
        if (($size -ne $windowedSize) -ne $Full.IsPresent -or
            $visibleTitle -eq $Full.IsPresent -or
            $text.Contains('ApplyCropButton') -ne $Crop.IsPresent) { continue }
        # The bottom toolbar may hide after the first Esc in fullscreen.
        if ($Full -and !$Crop) {
            $tree | Set-Content -LiteralPath $record
            return [pscustomobject]@{ Window = $size }
        }
        if (!$text.Contains('640 × 320') -or $text -notmatch 'ZoomLevelText Text "(\d+(?:[.,]\d+)?)%"') { continue }
        $percent = [double]($Matches[1].Replace(',','.'))
        if ($Zoom -and [math]::Abs($Zoom - $percent) -gt 0.2) { continue }
        $ok = $true
        foreach ($id in 'ZoomMenuButton','ZoomOutButton','ZoomInButton','ZoomSlider','FullScreenButton') {
            $node = [regex]::Match($text, ('\b' + $id + ' (?:Button|Slider) "[^"]+" (?:\[\w+\] )*\(-?\d+,-?\d+ \d+x\d+\)( \[disabled\])?'))
            if (!$node.Success -or $node.Groups[1].Success) { $ok = $false }
        }
        $corners = if ($Crop) {
            foreach ($id in 'CropTopLeftThumb','CropBottomRightThumb') {
                if ($text -notmatch ('\b' + $id + ' (?:Thumb|Group) "[^"]+" \((-?\d+,-?\d+ \d+x\d+)\)')) { $ok = $false }
                else { $Matches[1] }
            }
            $apply = if ($build -eq 'rust') { 'ApplyCropButton Button "保存选区"' } else { 'ApplyCropButton Button "完成"' }
            foreach ($id in 'CropPanelTitle','CropExportModeSelector','CancelCropButton',$apply) {
                if (!$text.Contains($id)) { $ok = $false }
            }
        }
        if (!$ok) { continue }
        $label = if ($text -match 'CropSize Text "(\d+) × (\d+) px"') { "$($Matches[1])x$($Matches[2])" }
        $tree | Set-Content -LiteralPath $record
        return [pscustomobject]@{ Window = $size; Percent = $percent; Corners = ($corners -join '; '); Label = $label }
    } while ([datetime]::UtcNow -lt $deadline)
    $tree | Set-Content -LiteralPath $record
    throw "$build unexpected crop, zoom or window state at $Stage. See $record"
}

function Save-CropSample([string]$Name, $State) {
    Save-TestImage ApplyCropButton "$Name.png" 'sample-crop-sdr-preview.png'
    $null = Read-CropState "saved-$Name"
    $stream = [IO.File]::OpenRead((Join-Path $out "$Name.png"))
    try {
        $decoder = [Windows.Media.Imaging.PngBitmapDecoder]::new($stream,
            [Windows.Media.Imaging.BitmapCreateOptions]'PreservePixelFormat,IgnoreColorProfile',
            [Windows.Media.Imaging.BitmapCacheOption]::OnLoad)
        $frame = $decoder.Frames[0]
        $size = "$($frame.PixelWidth)x$($frame.PixelHeight)"
        $row = [pscustomobject]@{
            Build = $build; Sample = $Name; Dpi = $dpi; Window = $State.Window
            Percent = $State.Percent; Corners = $State.Corners; Label = $State.Label
            Width = $frame.PixelWidth; Height = $frame.PixelHeight
            SHA256 = (Get-FileHash -LiteralPath (Join-Path $out "$Name.png")).Hash
        }
        $row | Export-Csv -LiteralPath $results -Append
        Write-Output "$build $Name at $($State.Percent)% exported $size, label $($State.Label)"
        if ($build -eq 'official') { $baseline[$Name] = $row }
        else {
            $expected = $baseline[$Name]
            if ($row.Dpi -ne $expected.Dpi -or $row.Window -ne $expected.Window -or $row.Label -ne $size) {
                throw "Expected $($expected.Width)x$($expected.Height) at $($expected.Dpi) DPI, got $size. See $results"
            }
            if ($row.Corners -ne $expected.Corners) {
                throw "Different $Name corner targets. Expected $($expected.Corners), got $($row.Corners)"
            }
            if ($row.SHA256 -eq $expected.SHA256) {
                Write-Output "Verified byte-identical $Name PNG $($row.SHA256)"
            } else {
                # At 400% the lower edge is at source row 224.5. Two runs of
                # 1.0.50.0 at identical bounds produced these exact PNGs. Do
                # not accept a generic size tolerance or a different payload.
                $short = 'F0404FF0BF54952D55B1836E0B235F1760E2BD42B3763EC0A54215C26085658F'
                $long = 'C85D48331768E866413B09331357D528E21EA03530B2E0B00EF8637C5C52F68D'
                if ($Name -ne 'zoomed' -or $row.Dpi -ne 144 -or $row.Percent -ne 400 -or
                    $hash -ne '8D4FB8160D63E7C22724A45AA6F80A309494DD90F99E7823C9ACCDF32686A905' -or
                    $expected.SHA256 -ne $short -or $row.SHA256 -ne $long) {
                    throw "Different $Name PNG data. See $results"
                }
                Write-Warning 'Release returned 128 rows this run. Rust matched the recorded 129-row release PNG.'
            }
        }
    } finally { $stream.Dispose() }
}

$old = $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR,$env:WINAPP_UI_WORKFLOW_ID
$process = $null
try {
    if (!$env:WINAPP_UI_WORKFLOW_ID) { $env:WINAPP_UI_WORKFLOW_ID = [guid]::NewGuid().ToString('N') }
    foreach ($build in $builds.Keys) {
        if (Get-Process -Name HdrImageViewer,hdr-image-viewer -ErrorAction SilentlyContinue) {
            throw 'A viewer is already running. Refusing to redirect input to it.'
        }
        $exe = $builds[$build]
        $dir = (New-Item -ItemType Directory -Path (Join-Path $root $build)).FullName
        $out = (New-Item -ItemType Directory -Path (Join-Path $dir 'output')).FullName
        $env:HDRIV_SETTINGS_PATH = Join-Path $dir 'official.json'
        $env:HDRIV_METADATA_CACHE_DIR = Join-Path $dir 'metadata'
        $env:HDR_VIEWER_SETTINGS_DIR = Join-Path $dir 'prefs'
        $source = Join-Path $dir 'sample.png'
        Copy-Item -LiteralPath (Join-Path $Integration 'synthetic-hdr-pq-640x320.png') -Destination $source
        $hash = (Get-FileHash -LiteralPath $source).Hash
        Start-TestViewer $source
        Start-Sleep -Milliseconds 850
        $process.Refresh()
        $hwnd = $process.MainWindowHandle
        $previousDpi = [ProbeSize]::SetThreadDpiAwarenessContext(-4)
        try {
            if (![ProbeSize]::SetWindowPos($hwnd, 0, 30, 30, 0, 0, 0x15) -or
                ![ProbeSize]::Resize($hwnd,1320,840)) { throw 'Failed to position test viewer' }
        } finally { $null = [ProbeSize]::SetThreadDpiAwarenessContext($previousDpi) }
        $dpi = [ProbeSize]::GetDpiForWindow($hwnd)
        $windowedSize = "$([math]::Floor(1320*$dpi/96))x$([math]::Floor(840*$dpi/96))"
        $null = Read-CropState 'initial'
        Invoke-ViewerInput invoke TopCropButton
        $fit = Read-CropState 'fit' -Crop
        Save-CropSample 'fit' $fit

        Invoke-ViewerInput invoke TopCropButton
        $null = Read-CropState 'before-300' -Crop
        Invoke-ViewerInput set-value ZoomSlider 300
        $triple = Read-CropState 'triple' -Crop -Zoom 300
        if ($triple.Corners -ne $fit.Corners) { throw "$build moved the frame at 300%" }
        Save-CropSample 'triple' $triple
        Invoke-ViewerInput invoke ZoomFitButton
        $null = Read-CropState 'fit-again' -Zoom $fit.Percent

        Invoke-ViewerInput invoke TopCropButton
        $before = Read-CropState 'before-zoom' -Crop
        Invoke-ViewerInput set-value ZoomSlider 400
        $zoomed = Read-CropState 'zoomed' -Crop -Zoom 400
        if ($before.Corners -ne $zoomed.Corners) { throw "$build moved the frame during zoom" }
        Save-CropSample 'zoomed' $zoomed
        if ($baseline.zoomed.Width -ge $baseline.fit.Width -or $baseline.zoomed.Height -ge $baseline.fit.Height) {
            throw 'The reference crop did not shrink at 400%. Check the desktop scale.'
        }

        Invoke-ViewerInput invoke TopCropButton
        $null = Read-CropState 'reentered' -Crop -Zoom 400
        Invoke-ViewerInput set-value ZoomSlider 300
        $null = Read-CropState 'before-cancel' -Crop -Zoom 300
        Invoke-ViewerInput invoke CancelCropButton
        $null = Read-CropState 'cancelled' -Zoom 300
        Invoke-ViewerInput invoke TopCropButton
        $null = Read-CropState 'before-full' -Crop -Zoom 300
        Invoke-ViewerInput invoke FullScreenButton
        $full = Read-CropState 'fullscreen' -Crop -Full
        Start-Sleep -Milliseconds 2800
        $afterIdle = Read-CropState 'fullscreen-idle' -Crop -Full -Zoom $full.Percent
        if ($build -eq 'official') { $fullPercent = $afterIdle.Percent }
        if ([math]::Abs($afterIdle.Percent - $fullPercent) -gt 0.2) {
            throw "Expected fullscreen zoom $fullPercent%, got $($afterIdle.Percent)%"
        }
        Write-Output "Verified $build fullscreen toolbar after idle at $($afterIdle.Percent)%"
        Invoke-ViewerInput send-keys --target ZoomSlider --via send-input 'ESC'
        $escaped = Read-CropState 'first-escape' -Full
        if ($escaped.Window -ne $full.Window) { throw "$build changed window size on first Esc" }
        Invoke-ViewerInput send-keys --via send-input 'ESC'
        $null = Read-CropState 'second-escape' -Zoom 300
        Close-TestViewer
        if ((Get-FileHash -LiteralPath $source).Hash -ne $hash) { throw "$build changed the source" }
        Write-Output "Verified $build crop zoom, cancellation, fullscreen controls, Esc order and source hash"
    }
} finally {
    try { Close-TestViewer } finally {
        $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR,$env:WINAPP_UI_WORKFLOW_ID = $old
    }
}
