#Requires -Version 7.3
# Exercise the release and preview on the same two aspect ratios on a zh-CN desktop.
param(
    [Parameter(Mandatory)][string]$Integration,
    [Parameter(Mandatory)][string]$Official,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe')
)
$ErrorActionPreference = 'Stop'
$reference = Get-Item -LiteralPath $Official
$preview = Get-Item -LiteralPath $Viewer
if ($reference.VersionInfo.FileVersion -ne '1.0.50.0') { throw 'Expected the 1.0.50.0 reference viewer.' }
if ($reference.FullName -eq $preview.FullName) { throw 'Provide two distinct executables.' }
. (Join-Path $PSScriptRoot 'bench/ViewerUi.ps1')
. (Join-Path $PSScriptRoot 'bench/ViewerSave.ps1')
Add-Type -AssemblyName PresentationCore

function Assert-CropNavigation([string]$Stage, [int]$Index, [switch]$Browsing) {
    $expected = @(
        ('ViewerFileName Text "{0}.png"' -f $Index),
        ('FolderPositionText Text "{0} / 2"' -f $Index),
        $(if ($Index -eq 1) { '640 × 320' } else { '384 × 96' })
    )
    if (!$Browsing) {
        $expected += 'CropPanelTitle','CropTopLeftThumb','CropTopRightThumb','CropBottomLeftThumb',
            'CropBottomRightThumb','CropExportModeSelector','ApplyCropButton Button "完成"','CancelCropButton'
    }
    # The C# page has no Rust canvas label. Require all controls in the same
    # PID-specific inspection, including the correct end-of-folder button state.
    $deadline = [datetime]::UtcNow.AddSeconds(8)
    do {
        Start-Sleep -Milliseconds 200
        if ($process.HasExited) { throw "$build exited during $Stage." }
        $tree = winapp ui inspect -a $process.Id --depth 15 2>&1 | Out-String -Width 900
        $ok = $LASTEXITCODE -eq 0
        $text = ($tree -replace '\s+', ' ') -replace '\[\s*disabled\s*\]', '[disabled]'
        foreach ($item in $expected) {
            if (!$text.Contains($item)) { $ok = $false }
        }
        if ($text.Contains('ImageFilmstrip') -ne $Browsing.IsPresent -or
            $text.Contains('ApplyCropButton') -eq $Browsing.IsPresent) { $ok = $false }
        foreach ($id in 'PreviousImageButton','NextImageButton') {
            $button = [regex]::Match($text, ('\b' + $id + ' Button "[^"]+" \([^)]+\)( \[disabled\])?'))
            $disabled = ($id -eq 'PreviousImageButton') -eq ($Index -eq 1)
            if (!$button.Success -or $button.Groups[1].Success -ne $disabled) { $ok = $false }
        }
        if ($ok) { break }
    } while ([datetime]::UtcNow -lt $deadline)
    $record = Join-Path $dir "$Stage.txt"
    $tree | Set-Content -LiteralPath $record
    if (!$ok) { throw "$build expected $Index.png at $Stage with browsing=$Browsing. See $record" }
    Write-Output "Verified $build $Stage $Index.png at $Index / 2, filmstrip visible=$Browsing"
}

function Assert-SdrCrop([string]$Path) {
    $stream = [IO.File]::OpenRead($Path)
    try {
        $decoder = [Windows.Media.Imaging.PngBitmapDecoder]::new($stream,
            [Windows.Media.Imaging.BitmapCreateOptions]'PreservePixelFormat,IgnoreColorProfile',
            [Windows.Media.Imaging.BitmapCacheOption]::OnLoad)
        $frame = $decoder.Frames[0]
        if ($frame.PixelWidth -ne 384 -or $frame.PixelHeight -ne 96 -or
            $frame.Format -ne [Windows.Media.PixelFormats]::Bgra32) {
            throw "Unexpected SDR PNG $($frame.PixelWidth) x $($frame.PixelHeight) $($frame.Format)"
        }
        # The transparent reference has three vertical bands. A stale first
        # image or the old crop rectangle cannot reproduce this coverage.
        $pixels = [byte[]]::new(384*96*4)
        $frame.CopyPixels($pixels,384*4,0)
        $alpha = foreach ($x in 64,192,320) { $pixels[(48*384+$x)*4+3] }
        if (($alpha -join ',') -ne '0,128,255') { throw "Wrong 2.png alpha samples $alpha" }
        Write-Output 'Verified 384 x 96 SDR PNG and transparent, half-opacity and opaque bands'
    } finally { $stream.Dispose() }
}

$root = (New-Item -ItemType Directory -Path (Join-Path $PSScriptRoot ('target\crop-navigation-' + [guid]::NewGuid().ToString('N')))).FullName
$old = $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR,$env:WINAPP_UI_WORKFLOW_ID
$process = $null
try {
    if (!$env:WINAPP_UI_WORKFLOW_ID) { $env:WINAPP_UI_WORKFLOW_ID = [guid]::NewGuid().ToString('N') }
    foreach ($build in 'official','rust') {
        if (Get-Process -Name $reference.BaseName,$preview.BaseName -ErrorAction SilentlyContinue) {
            throw 'A viewer is already running. Refusing to redirect to an unowned process.'
        }
        $exe = if ($build -eq 'official') { $reference.FullName } else { $preview.FullName }
        $dir = (New-Item -ItemType Directory -Path (Join-Path $root $build)).FullName
        $album = (New-Item -ItemType Directory -Path (Join-Path $dir 'images')).FullName
        $env:HDRIV_SETTINGS_PATH = Join-Path $dir 'official.json'
        $env:HDRIV_METADATA_CACHE_DIR = Join-Path $dir 'metadata'
        $env:HDR_VIEWER_SETTINGS_DIR = Join-Path $dir 'prefs'
        $first = Join-Path $album '1.png'
        $second = Join-Path $album '2.png'
        Copy-Item -LiteralPath (Join-Path $Integration 'synthetic-hdr-pq-640x320.png') -Destination $first
        Copy-Item -LiteralPath (Join-Path $Integration 'thumbnails/transparent-bt709.png') -Destination $second
        $hashes = (Get-FileHash -LiteralPath $first,$second).Hash
        Start-TestViewer $first
        Assert-CropNavigation 'initial' 1 -Browsing
        Invoke-ViewerInput invoke TopCropButton
        Assert-CropNavigation 'crop' 1
        Invoke-ViewerInput click NextImageButton
        Assert-CropNavigation 'next' 2
        Invoke-ViewerInput click PreviousImageButton
        Assert-CropNavigation 'previous' 1
        # WinUI command bars consume left/right to move between buttons.
        # Give the canvas focus before testing the viewer shortcuts.
        $canvas = if ($build -eq 'official') { 'ImageScroller' } else { '图片查看区' }
        foreach ($step in 'right,27,2','left,25,1','end,23,2','home,24,1') {
            $stage,$vk,$index = $step.Split(',')
            Invoke-ViewerInput send-keys --target $canvas --via send-input "vk=0x$vk"
            Assert-CropNavigation $stage $index
        }
        if ($build -eq 'rust') {
            Invoke-ViewerInput click NextImageButton
            Assert-CropNavigation 'before-save' 2
            Invoke-ViewerInput invoke CropAll
            Assert-ViewerText 'CropSize Text "384 × 96 px"'
            $out = (New-Item -ItemType Directory -Path (Join-Path $dir '输出')).FullName
            Save-TestImage ApplyCropButton '完整裁剪.png' '2-crop.png'
            Assert-SdrCrop (Join-Path $out '完整裁剪.png')
            Assert-CropNavigation 'saved' 2 -Browsing
        }
        Close-TestViewer
        if (Compare-Object $hashes (Get-FileHash -LiteralPath $first,$second).Hash) {
            throw "$build changed a source image."
        }
        Write-Output "Verified $build source hashes. Crop records in $dir"
    }
} finally {
    try { Close-TestViewer } finally {
        $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR,$env:WINAPP_UI_WORKFLOW_ID = $old
    }
}
