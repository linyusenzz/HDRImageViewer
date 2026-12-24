#Requires -Version 7.3
# Exercise the release and preview on the same two aspect ratios on a zh-CN desktop.
param(
    [Parameter(Mandatory)][string]$Integration,
    [Parameter(Mandatory)][string]$Official,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe'),
    [switch]$Shortcuts
)
$ErrorActionPreference = 'Stop'
$reference = Get-Item -LiteralPath $Official
$preview = Get-Item -LiteralPath $Viewer
if ($reference.VersionInfo.FileVersion -ne '1.0.50.0') { throw 'Expected the 1.0.50.0 reference viewer.' }
if ($reference.FullName -eq $preview.FullName) { throw 'Provide two distinct executables.' }
. (Join-Path $PSScriptRoot 'bench/ViewerUi.ps1')
. (Join-Path $PSScriptRoot 'bench/ViewerSave.ps1')
Add-Type -AssemblyName PresentationCore

function Assert-CropNavigation([string]$Stage, [int]$Index, [switch]$Browsing, [switch]$Hidden) {
    $panels = $Browsing.IsPresent -and !$Hidden
    $expected = @(
        ('ViewerFileName Text "{0}.png"' -f $Index),
        ('FolderPositionText Text "{0} / 2"' -f $Index),
        $(if ($Index -eq 1) { '640 × 320' } else { '384 × 96' })
    )
    if (!$Browsing) {
        $expected += 'CropPanelTitle','CropTopLeftThumb','CropTopRightThumb','CropBottomLeftThumb',
            'CropBottomRightThumb','CropExportModeSelector',$(if ($build -eq 'rust') { 'ApplyCropButton Button "保存选区"' } else { 'ApplyCropButton Button "完成"' }),'CancelCropButton'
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
        if ($text.Contains('ImageFilmstrip') -ne $panels -or
            ($Shortcuts -and $text.Contains('InspectorSectionSelector') -ne $panels) -or
            $text.Contains('删除“1.png”？') -or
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
    Write-Output "Verified $build $Stage $Index.png at $Index / 2, filmstrip visible=$panels"
}

function Test-CropShortcuts([string]$Canvas) {
    # I is ignored while cropping. Check it independently from Alt+Enter.
    Invoke-ViewerInput send-keys --target $Canvas --via send-input 'vk=0x49'
    Invoke-ViewerInput send-keys --target $Canvas --via send-input 'ESC'
    Assert-CropNavigation 'after-i' 1 -Browsing
    Invoke-ViewerInput invoke TopCropButton
    Assert-CropNavigation 'reopened' 1

    Invoke-ViewerInput send-keys --target $Canvas --via send-input 'CTRL+O'
    $deadline = [datetime]::UtcNow.AddSeconds(8)
    $picker = $null
    do {
        Start-Sleep -Milliseconds 250
        $windows = winapp ui list-windows -a $process.Id | Out-String -Width 500
        if (!$LASTEXITCODE -and $windows -match 'HWND (\d+): "打开"') { $picker = [long]$Matches[1]; break }
    } while ([datetime]::UtcNow -lt $deadline)
    if (!$picker) { throw "$build missing owned Open picker" }
    Invoke-ViewerInput invoke '取消' --type Button -w $picker
    Assert-CropNavigation 'cancel-open' 1
    $windows = winapp ui list-windows -a $process.Id | Out-String
    if ($LASTEXITCODE -or $windows -match "HWND ${picker}:") {
        throw "$build could not confirm Open picker dismissal"
    }

    # Only dismiss the confirmation. Never select a file or invoke Delete's primary button.
    Invoke-ViewerInput send-keys --target $Canvas --via send-input 'vk=0x2e'
    $deadline = [datetime]::UtcNow.AddSeconds(6)
    do {
        Start-Sleep -Milliseconds 200
        $dialog = winapp ui inspect -a $process.Id --depth 15 | Out-String -Width 900
        $shown = !$LASTEXITCODE -and $dialog.Contains('删除“1.png”？') -and $dialog.Contains('CloseButton')
    } while (!$shown -and [datetime]::UtcNow -lt $deadline)
    if (!$shown) { throw "$build missing Delete confirmation" }
    $dialog | Set-Content -LiteralPath (Join-Path $dir 'delete-dialog.txt')
    # The automation tree can appear before WinUI has transferred focus.
    Invoke-ViewerInput focus CloseButton
    Invoke-ViewerInput send-keys --target CloseButton --via send-input 'ESC'
    Assert-CropNavigation 'cancel-delete' 1

    # The release scroller cannot take keyboard focus. Use a non-button
    # control so Enter cannot activate the previously focused crop command.
    if ($build -eq 'official') { Invoke-ViewerInput focus ZoomSlider }
    else { Invoke-ViewerInput focus $Canvas }
    Invoke-ViewerInput send-keys --target $Canvas --via send-input 'vk=0x42'
    Assert-CropNavigation 'after-b' 1
    Add-Type -AssemblyName UIAutomationClient
    $focus = [Windows.Automation.AutomationElement]::FocusedElement
    if (!$focus -or $focus.Current.ProcessId -ne $process.Id) { throw 'Lost test focus' }
    Write-Output "Focus before Alt+Enter $($focus.Current.AutomationId) $($focus.Current.ClassName)"
    Invoke-ViewerInput send-keys --target $Canvas --via send-input 'ALT+ENTER'
    Assert-CropNavigation 'changed-preferences' 1
    Invoke-ViewerInput send-keys --target $Canvas --via send-input 'ESC'
    Assert-CropNavigation 'hidden' 1 -Browsing -Hidden
}

function Test-TinyCrop {
    # At 1% the 96 px image height is under 2 DIPs. Neither build should
    # interpret an empty selection as permission to export the entire image.
    Invoke-ViewerInput set-value ZoomSlider 1
    Start-Sleep -Milliseconds 550
    $tree = winapp ui inspect -a $process.Id --depth 15 | Out-String -Width 900
    if ($LASTEXITCODE -or $tree -notmatch 'ZoomLevelText Text "1%"') {
        throw "$build failed to reach 1% before the invalid crop check"
    }
    if ($build -eq 'rust') {
        $tree | Set-Content -LiteralPath (Join-Path $dir 'invalid.txt')
        if ($tree -notmatch 'CropBoundsWarning Text "裁剪框没有覆盖有效图片区域' -or
            $tree -notmatch 'CropReset Button' -or
            $tree -notmatch 'ApplyCropButton Button "保存选区" \([^)]+\)\s*\[disabled\]') {
            throw 'Expected an inline warning, Reset and a disabled Apply button'
        }
        Invoke-ViewerInput invoke CropReset
        Assert-CropNavigation 'after-invalid' 2
        Write-Output 'Verified Rust inline warning and reset from 1% zoom'
        return
    }
    Invoke-ViewerInput invoke ApplyCropButton
    $deadline = [datetime]::UtcNow.AddSeconds(6)
    do {
        Start-Sleep -Milliseconds 240
        $tree = winapp ui inspect -a $process.Id --depth 15 | Out-String -Width 900
        $shown = !$LASTEXITCODE -and $tree.Contains('无法保存裁切图片') -and
            $tree.Contains('裁切框没有覆盖有效图片区域') -and $tree.Contains('CloseButton')
    } while (!$shown -and [datetime]::UtcNow -lt $deadline)
    $tree | Set-Content -LiteralPath (Join-Path $dir 'invalid.txt')
    if (!$shown) { throw "$build did not warn about the tiny selection" }
    Invoke-ViewerInput invoke CloseButton
    Start-Sleep -Milliseconds 420
    Invoke-ViewerInput invoke ZoomFitButton
    Start-Sleep -Milliseconds 380
    Assert-CropNavigation 'after-invalid' 2
    Write-Output "Verified $build invalid crop warning and recovery"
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

$base = if ($Shortcuts) { [IO.Path]::GetTempPath() } else { Join-Path $PSScriptRoot 'target' }
$root = (New-Item -ItemType Directory -Path (Join-Path $base ('crop-navigation-' + [guid]::NewGuid().ToString('N')))).FullName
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
        $canvas = if ($build -eq 'official') { 'ImageScroller' } else { '图片查看区' }
        if ($Shortcuts) {
            Test-CropShortcuts $canvas
        } else {
            Invoke-ViewerInput click NextImageButton
            Assert-CropNavigation 'next' 2
            Invoke-ViewerInput click PreviousImageButton
            Assert-CropNavigation 'previous' 1
            # WinUI command bars consume left/right to move between buttons.
            # Give the canvas focus before testing the viewer shortcuts.
            foreach ($step in 'right,27,2','left,25,1','end,23,2','home,24,1') {
                $stage,$vk,$index = $step.Split(',')
                Invoke-ViewerInput send-keys --target $canvas --via send-input "vk=0x$vk"
                Assert-CropNavigation $stage $index
            }
            Invoke-ViewerInput click NextImageButton
            Assert-CropNavigation 'before-save' 2
            Test-TinyCrop
            if ($build -eq 'rust') {
                Invoke-ViewerInput invoke CropAll
                Assert-ViewerText 'CropSize Text "384 × 96 px"'
                $out = (New-Item -ItemType Directory -Path (Join-Path $dir '输出')).FullName
                Save-TestImage ApplyCropButton '完整裁剪.png' '2-crop.png'
                Assert-SdrCrop (Join-Path $out '完整裁剪.png')
                Assert-CropNavigation 'saved' 2 -Browsing
            }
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
