#Requires -Version 7.3
# Exercise source recovery on a fixed local drive using a Chinese Windows desktop.
param(
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe'),
    [switch]$Photo,
    [switch]$ZoomTiming
)
$ErrorActionPreference = 'Stop'
$exe = (Get-Item -LiteralPath $Viewer).FullName
. (Join-Path $PSScriptRoot 'bench/ViewerUi.ps1')
. (Join-Path $PSScriptRoot 'bench/ViewerSave.ps1')
. (Join-Path $PSScriptRoot 'bench/ViewerSize.ps1')
Add-Type -AssemblyName PresentationCore
Add-Type -TypeDefinition (Get-Content -LiteralPath (Join-Path $PSScriptRoot 'bench/ScreenProbe.cs.txt') -Raw)
[ViewerProbe]::Panorama = !$Photo
$root = (New-Item -ItemType Directory -Path (Join-Path $PSScriptRoot ('target\fit-' + [guid]::NewGuid().ToString('N')))).FullName
$out = (New-Item -ItemType Directory -Path (Join-Path $root 'output')).FullName
$source = Join-Path $root '1.png'
$next = Join-Path $root '2.png'
[ViewerProbe]::Generate($source,$false,$true)
[ViewerProbe]::Generate($next,$true)
$before = (Get-FileHash -LiteralPath $source,$next).Hash
$process = $null
$old = $env:HDR_VIEWER_SETTINGS_DIR

function Wait-IdleViewer {
    Start-Sleep -Milliseconds 3900
    $process.Refresh()
    Write-Output ('Idle private MiB {0:F1}' -f ($process.PrivateMemorySize64/1MB))
    if ($Photo) {
        # A 12 MP image keeps its source while active. Navigate away to put
        # it in the neighbour cache before testing the next recovery action.
        Invoke-ViewerInput invoke NextImageButton
        Assert-ViewerText 'ViewerFileName Text "2.png"'
        Invoke-ViewerInput invoke PreviousImageButton
        Assert-ViewerText 'ViewerFileName Text "1.png"'
    }
}

function Test-FullResolutionExport([string]$Path) {
    $file = [IO.File]::OpenRead($Path)
    try {
        $decode = [Windows.Media.Imaging.BitmapDecoder]::Create($file,
            [Windows.Media.Imaging.BitmapCreateOptions]'PreservePixelFormat,IgnoreColorProfile',
            [Windows.Media.Imaging.BitmapCacheOption]::OnDemand)
        $frame = $decode.Frames[0]
        if ($frame.Format -ne [Windows.Media.PixelFormats]::Rgb48 -or $frame.PixelWidth -ne [ViewerProbe]::Width -or $frame.PixelHeight -ne [ViewerProbe]::Height) {
            throw 'Expected a native-size RGB48 export'
        }
        # Cross the first texture boundary on the panorama, or inspect a
        # native photo row outside the centre of the cached 100% view.
        $x = if ($Photo) { 1968 } else { 6880 }
        $row = [UInt16[]]::new(64*3)
        $frame.CopyPixels([Windows.Int32Rect]::new($x,704,64,1),$row,384,0)
        for ($i=0;$i -lt 64;$i++) {
            $r = [int]$row[$i*3]
            $g = [int]$row[$i*3+1]
            if (($i%8 -lt 4 -and $r-$g -lt 10000) -or ($i%8 -ge 4 -and $g-$r -lt 10000)) {
                throw "Lost source detail at column $($x+$i)"
            }
        }
        Write-Output "Verified original RGB48 detail at $x,704"
    } finally { $file.Dispose() }
}

try {
    $env:HDR_VIEWER_SETTINGS_DIR = Join-Path $root 'prefs'
    if ($ZoomTiming) {
        Start-TestViewer $source
        Assert-ViewerText 'ViewerFileName Text "1.png"'
        Assert-ViewerText '16 bit · PQ'
        Wait-IdleViewer
        Invoke-ViewerInput focus '图片查看区'
        $locked = [IO.File]::Open($source,[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::None)
        try {
            $rounds = 12
            $dwell = 300
            $samples = [ViewerProbe]::ZoomTimings($process,$rounds,$dwell)
            Assert-ViewerText '缩放: 100%' -Absent
            Assert-ViewerText '正在打开图片' -Absent
            Assert-ViewerText '文件已更改，请刷新后重试' -Absent
        } finally { $locked.Dispose() }
        Close-TestViewer
        if (Compare-Object $before (Get-FileHash -LiteralPath $source,$next).Hash) { throw 'Source pixels changed' }
        $results = for ($i=0; $i -lt $rounds; $i++) {
            [PSCustomObject]@{
                Round = $i + 1
                Width = [ViewerProbe]::Width
                Height = [ViewerProbe]::Height
                DwellMs = $dwell
                ActualMs = $samples[2*$i]
                FitMs = $samples[2*$i+1]
            }
        }
        $results | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $root 'timings.json') -Encoding utf8
        Write-Host "Raw samples in $root"
        $results
        return
    }
    # Leave the striped image immediately, before the normal idle trim.
    # Its name and stamp remain visible, but the decoder cannot reopen it.
    # Both the fit and centred 100% frames must still be available.
    Start-TestViewer $source
    Assert-ViewerText 'ViewerFileName Text "1.png"'
    $fit = [ViewerProbe]::FitPixel($process)
    Invoke-ViewerInput invoke NextImageButton
    $null = [ViewerProbe]::Wait($process,$true,[Diagnostics.Stopwatch]::GetTimestamp())
    $locked = [IO.File]::Open($source,[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::None)
    try {
        Invoke-ViewerInput invoke PreviousImageButton
        Assert-ViewerText 'ViewerFileName Text "1.png"'
        if ([ViewerProbe]::FitPixel($process) -ne $fit) { throw 'Cached fit pixel changed' }
        if ([ViewerProbe]::HasDetail($process)) { throw 'Expected downsampled stripes at fit' }
        Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'CTRL+1'
        Assert-ViewerText '缩放: 100%'
        if (![ViewerProbe]::HasDetail($process)) { throw 'No 100% stripe detail without disk access' }
        Assert-ViewerText '文件已更改，请刷新后重试' -Absent
        Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'CTRL+0'
        Assert-ViewerText '缩放: 100%' -Absent
        if ([ViewerProbe]::FitPixel($process) -ne $fit -or [ViewerProbe]::HasDetail($process)) {
            throw 'Fit frame changed on return from 100%'
        }
        Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'CTRL+1'
        Assert-ViewerText '缩放: 100%'
        Assert-ViewerText '文件已更改，请刷新后重试' -Absent
        if (![ViewerProbe]::HasDetail($process)) { throw 'Lost 100% detail after returning to fit' }
        Write-Output 'Verified immediate return and centred 100% detail without reopening the original'
    } finally { $locked.Dispose() }
    Close-TestViewer

    # Enter crop on the second picture, then navigate to a cached picture
    # that cannot be decoded. The Cancel button must not request its pixels.
    Start-TestViewer $source
    Assert-ViewerText 'ViewerFileName Text "1.png"'
    Invoke-ViewerInput invoke NextImageButton
    Assert-ViewerText 'ViewerFileName Text "2.png"'
    Invoke-ViewerInput invoke TopCropButton
    Assert-ViewerText 'CropFrame'
    $locked = [IO.File]::Open($source,[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::None)
    try {
        Invoke-ViewerInput invoke PreviousImageButton
        Assert-ViewerText 'ViewerFileName Text "1.png"'
        Assert-ViewerText 'CropFrame'
        Invoke-ViewerInput invoke CancelCropButton
        Assert-ViewerText 'CropFrame' -Absent
        Assert-ViewerText 'ImageFilmstrip'
        Write-Output 'Verified cancellation after navigating to a locked crop source'
    } finally { $locked.Dispose() }
    Close-TestViewer

    Start-TestViewer $source
    Assert-ViewerText 'FolderPositionText Text "1 / 2"'
    Assert-ViewerText '16 bit · PQ'
    Wait-IdleViewer
    Invoke-ViewerInput invoke NextImageButton
    Assert-ViewerText 'ViewerFileName Text "2.png"'
    Invoke-ViewerInput invoke PreviousImageButton
    Assert-ViewerText 'ViewerFileName Text "1.png"'
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'CTRL+1'
    Assert-ViewerText '缩放: 100%'
    Assert-ViewerText '正在打开图片' -Absent
    Start-Sleep -Milliseconds 600
    if (![ViewerProbe]::HasDetail($process)) { throw 'Full detail did not survive recovery' }
    Write-Output 'Verified 100% detail'
    Invoke-ViewerInput invoke ZoomFitButton
    Wait-IdleViewer
    Invoke-ViewerInput invoke InspectorAnalysisTab
    Assert-ViewerText 'AnalysisSummary Text "已分析'
    Invoke-ViewerInput invoke InspectorDetailsTab
    Wait-IdleViewer
    Invoke-ViewerInput invoke SingleLayerHdrSaveAsButton
    Assert-ViewerText 'PrimaryButton Button "继续"'
    Assert-ViewerText 'ExportTransferSelector ComboBox "单层 HDR 曲线"'
    Assert-ViewerText 'ExportHlgPeakBox' -Absent
    Save-TestImage PrimaryButton 'full.png' '1-single-layer-hdr.png'
    Test-FullResolutionExport (Join-Path $out 'full.png')
    Wait-IdleViewer
    Invoke-ViewerInput invoke TopCropButton
    Assert-ViewerText 'CropFrame'
    Invoke-ViewerInput invoke CropAll
    Assert-ViewerText "CropSize Text `"$([ViewerProbe]::Width) × $([ViewerProbe]::Height) px`""
    Invoke-ViewerInput invoke CancelCropButton
    Assert-ViewerText 'CropFrame' -Absent
    Wait-IdleViewer
    # Only the timestamp of this generated fixture changes. A stale frame
    # must never be used as the source of a crop or a new file.
    [IO.File]::SetLastWriteTimeUtc($source,[IO.File]::GetLastWriteTimeUtc($source).AddMinutes(-1))
    Invoke-ViewerInput invoke TopCropButton
    Assert-ViewerText '文件已更改，请刷新后重试'
    Assert-ViewerText 'CropFrame' -Absent
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'vk=0x74'
    Assert-ViewerText '文件已更改，请刷新后重试' -Absent
    Assert-ViewerText '正在打开图片' -Absent
    Wait-IdleViewer
    $process.Refresh()
    if (![ProbeSize]::Resize($process.MainWindowHandle, 1100, 610)) { throw 'Could not resize viewer' }
    Assert-ViewerText '16 bit · PQ'
    Assert-ViewerText '正在打开图片' -Absent
    Wait-IdleViewer
    # Centred 100% is cached. Zoom to 125% to trigger recovery before switching.
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'CTRL+1 vk=0xbb right'
    Assert-ViewerText 'ViewerFileName Text "2.png"'
    Start-Sleep -Milliseconds 850
    Assert-ViewerText 'ViewerFileName Text "2.png"'
    Assert-ViewerText '缩放: 100%' -Absent
    Assert-ViewerText '缩放: 125%' -Absent
    Assert-ViewerText '正在打开图片' -Absent
    $tree = winapp ui inspect -a $process.Id --depth 12 | Out-String -Width 500
    if ($LASTEXITCODE -or $tree -notmatch 'Group "图片查看区" \((-?\d+),(-?\d+) (\d+)x(\d+)\)') {
        throw 'Cannot locate image canvas after resizing'
    }
    $x = [int]$Matches[1] + [int]$Matches[3]/2
    $y = [int]$Matches[2] + [int]$Matches[4]/2
    [ViewerProbe]::CheckGreen($process,$x,$y)
    Close-TestViewer
    if (Compare-Object $before (Get-FileHash -LiteralPath $source,$next).Hash) { throw 'Source pixels changed' }
    Write-Output "Verified recovery, navigation and original hashes. Output in $out"
} finally {
    $env:HDR_VIEWER_SETTINGS_DIR = $old
    Close-TestViewer
}
