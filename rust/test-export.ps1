#Requires -Version 7.0
# Interactive zh-CN Windows desktop, using the system Save As picker.
param(
    [Parameter(Mandatory)][string]$Integration,
    [switch]$CancellationOnly,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe')
)
$ErrorActionPreference = 'Stop'
$null = Get-Command winapp -ErrorAction Stop
$exe = (Get-Item -LiteralPath $Viewer).FullName
$decoder = (Get-Item -LiteralPath (Join-Path $PSScriptRoot '..\external\encoders\x64\ultrahdr_app.exe')).FullName
. (Join-Path $PSScriptRoot 'bench/ViewerUi.ps1')

Add-Type -AssemblyName PresentationCore
function Read-TestFrame([string]$Path) {
    $file = [IO.File]::OpenRead($Path)
    try {
        $decode = [Windows.Media.Imaging.BitmapDecoder]::Create($file,
            [Windows.Media.Imaging.BitmapCreateOptions]'PreservePixelFormat,IgnoreColorProfile',
            [Windows.Media.Imaging.BitmapCacheOption]::OnLoad)
        return $decode.Frames[0]
    } finally { $file.Dispose() }
}

function Get-MeanNits([string]$Path) {
    $frame = Read-TestFrame $Path
    if ($frame.Format -ne [Windows.Media.PixelFormats]::Rgb48 -or $frame.PixelWidth -ne 640 -or $frame.PixelHeight -ne 320) { throw 'Expected RGB48 PQ PNG, 640 x 320' }
    $pixels = [UInt16[]]::new(640*320*3)
    $frame.CopyPixels($pixels,640*6,0)
    $sum = 0.0
    $weights = @(0.2627,0.6780,0.0593)
    for ($i=0; $i -lt $pixels.Length; $i++) {
        $p = [Math]::Pow($pixels[$i]/65535.0,32.0/2523)
        $v = [Math]::Max(0.0,$p - 3424.0/4096) / (2413.0/128 - $p*2392.0/128)
        $sum += $weights[$i%3] * [Math]::Pow($v,16384.0/2610)
    }
    return 10000*$sum/(640*320)
}

function Assert-ExrFrame([string]$Path) {
    $bytes = [IO.File]::ReadAllBytes($Path)
    $header = [Text.Encoding]::Latin1.GetString($bytes)
    $box = [regex]::Match($header,'dataWindow\x00box2i\x00\x10\x00\x00\x00')
    if ([BitConverter]::ToUInt32($bytes,0) -ne 20000630 -or !$box.Success) { throw 'Missing OpenEXR header' }
    $bounds = foreach ($offset in 0,4,8,12) {
        [BitConverter]::ToInt32($bytes,$box.Index + $box.Length + $offset)
    }
    if (($bounds -join ',') -ne '0,0,639,319') { throw "Unexpected OpenEXR data window $bounds" }
    Write-Output 'Verified full-resolution OpenEXR data window'
}

. (Join-Path $PSScriptRoot 'bench/ViewerSave.ps1')

$singleTypes = @('PNG 16-bit HDR','TIFF float HDR','JPEG XR HDR','OpenEXR','JPEG XL HDR','AVIF HDR','HEIF/HEIC HDR')

function Find-ExportElement($Window,[string]$Value,[switch]$ByName) {
    $property = if ($ByName) { [Windows.Automation.AutomationElement]::NameProperty }
                else { [Windows.Automation.AutomationElement]::AutomationIdProperty }
    $condition = [Windows.Automation.PropertyCondition]::new($property,$Value)
    $node = $Window.FindFirst([Windows.Automation.TreeScope]::Descendants,$condition)
    if ($node -and $node.Current.ProcessId -ne $process.Id) { throw "Wrong process for $Value" }
    $node
}

function Test-ExportCancellation {
    Add-Type -AssemblyName UIAutomationClient
    if (!('ViewerProbe' -as [type])) {
        Add-Type -TypeDefinition (Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'bench/ScreenProbe.cs.txt'))
    }
    $album = (New-Item -ItemType Directory -Path (Join-Path $root '取消测试')).FullName
    $folder = (New-Item -ItemType Directory -Path (Join-Path $album '输出')).FullName
    $large = Join-Path $album '条纹.png'
    $dest = Join-Path $folder '取消.jxl'
    $panorama = [ViewerProbe]::Panorama
    try {
        [ViewerProbe]::Panorama = $false
        [ViewerProbe]::Generate($large,$false,$true) # 4000 x 3000 RGB48 PQ
    } finally { [ViewerProbe]::Panorama = $panorama }
    $before = (Get-FileHash -LiteralPath $large).Hash
    Start-TestViewer $large
    Assert-ViewerText 'ViewerFileName Text "条纹.png"'
    $process.Refresh()
    $window = [Windows.Automation.AutomationElement]::FromHandle($process.MainWindowHandle)
    Invoke-ViewerInput invoke SingleLayerHdrSaveAsButton
    Assert-ViewerText 'ExportTransferSelector'
    $out = $folder
    Save-TestImage PrimaryButton '取消.jxl' '条纹-single-layer-hdr.png' -Types $singleTypes -TypeIndex 4 -NoWait

    # Use UI Automation directly to avoid launching winapp in the interval
    # between opening the temporary file and pressing Cancel.
    $deadline = [datetime]::UtcNow.AddSeconds(10)
    do {
        if ($process.HasExited -or [IO.File]::Exists($dest)) { throw 'Export ended before cancellation' }
        $cancel = Find-ExportElement $window 'CancelExportButton'
        $writing = $cancel -and $cancel.Current.IsEnabled -and !$cancel.Current.IsOffscreen -and
            [IO.Directory]::GetFiles($folder,".hdr-export-$($process.Id)-*.tmp").Length -eq 1
        if ($writing) { break }
        Start-Sleep -Milliseconds 10
    } while ([datetime]::UtcNow -lt $deadline)
    if (!$writing) { throw 'No active export with a visible, enabled cancel button' }
    $title = Find-ExportElement $window 'ExportProgressTitleText'
    if ($cancel.Current.Name -cne '取消导出' -or $title.Current.Name -cne '正在导出' -or
        !(Find-ExportElement $window 'ExportProgressBar')) {
        throw 'Missing export progress title, progress bar or cancel action'
    }
    $cancel.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
    $deadline = [datetime]::UtcNow.AddSeconds(30)
    do {
        if ($process.HasExited -or [IO.File]::Exists($dest)) { throw 'Export committed or viewer exited after cancellation' }
        $notice = Find-ExportElement $window '已取消导出，目标文件未更改。' -ByName
        if ($notice) { break }
        Start-Sleep -Milliseconds 40
    } while ([datetime]::UtcNow -lt $deadline)
    if (!$notice) { throw 'Missing cancellation confirmation' }
    Assert-ViewerText 'CancelExportButton' -Absent
    Assert-ViewerText 'ExportProgressTitleText' -Absent
    if (Get-ChildItem -LiteralPath $folder -Force) { throw 'Cancelled export left files behind' }
    Invoke-ViewerInput invoke SingleLayerHdrSaveAsButton
    Assert-ViewerText 'ExportTransferSelector'
    Invoke-ViewerInput invoke CloseButton
    Assert-ViewerText 'ExportTransferSelector' -Absent
    Close-TestViewer
    if (Get-ChildItem -LiteralPath $folder -Force) { throw 'Cancelled export committed after dialog recovery' }
    if ((Get-FileHash -LiteralPath $large).Hash -ne $before) { throw 'Cancellation changed the source' }
    Write-Output 'Verified JPEG XL progress, cancellation, dialog recovery, cleanup and unchanged source'
}

$old = $env:HDR_VIEWER_SETTINGS_DIR
$process = $null
$root = Join-Path ([IO.Path]::GetTempPath()) ('hdr-export-' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $root
try {
    $env:HDR_VIEWER_SETTINGS_DIR = $root
    if ($CancellationOnly) {
        Test-ExportCancellation
        return
    }
    $out = (New-Item -ItemType Directory -Path (Join-Path $root '输出')).FullName
    $source = Join-Path $root '样片.原图.jpg'
    Copy-Item -LiteralPath (Join-Path $Integration 'codecs\ultrahdr-Rgb.jpg') -Destination $source
    $hash = (Get-FileHash -LiteralPath $source).Hash
    Start-TestViewer $source
    Assert-ViewerText 'Ultra HDR JPEG gain map'
    Invoke-ViewerInput invoke SingleLayerHdrSaveAsButton
    Assert-ViewerText 'ExportModeSelector'
    Invoke-ViewerInput invoke ExportModeSelector
    Start-Sleep -Milliseconds 300
    Invoke-ViewerInput invoke 'Gain-map 保真另存为' --type ListItem
    Assert-ViewerText 'ExportTransferSelector' -Absent
    Save-TestImage PrimaryButton '副本.jpg' '样片.原图-gainmap-preserve.jpg' -Types 'JPEG Ultra HDR / gain-map'
    if ((Get-FileHash -LiteralPath "$out\副本.jpg").Hash -ne $hash) { throw 'Copy changed' }
    Write-Output 'Verified byte-identical JPEG'
    Invoke-ViewerInput invoke TopCropButton
    Assert-ViewerText '460 × 230 px'
    # Whole-image preserve must not overwrite the crop's default SDR mode.
    Save-TestImage ApplyCropButton '裁剪-SDR.tif' '样片.原图-crop-sdr-preview.png' -Types @(
        'PNG SDR 预览','TIFF 16-bit SDR 预览','JPEG SDR 预览'
    ) -TypeIndex 1
    Assert-ViewerText 'CropSize' -Absent
    $frame = Read-TestFrame "$out\裁剪-SDR.tif"
    if ($frame.Decoder -isnot [Windows.Media.Imaging.TiffBitmapDecoder] -or $frame.PixelWidth -ne 460 -or
        $frame.PixelHeight -ne 230 -or $frame.Format -notin [Windows.Media.PixelFormats]::Rgba64,[Windows.Media.PixelFormats]::Rgb48) {
        throw "Expected a 460 x 230 16-bit SDR TIFF, got $($frame.Decoder) $($frame.PixelWidth) x $($frame.PixelHeight) $($frame.Format)"
    }
    Write-Output 'Verified 16-bit SDR TIFF crop'
    Invoke-ViewerInput invoke TopCropButton
    Assert-ViewerText 'CropExportModeSelector'
    Invoke-ViewerInput invoke CropExportModeSelector
    Start-Sleep -Milliseconds 300
    Invoke-ViewerInput invoke 'Gain-map 保真裁切' --type ListItem
    Assert-ViewerText '保留原映射参数和色彩配置'
    Save-TestImage ApplyCropButton '裁剪.jpg' '样片.原图-crop-gainmap-preserve.jpg'
    Assert-ViewerText 'CropSize' -Absent
    & $decoder -m 1 -j "$out\裁剪.jpg" -o 0 -O 4 -z "$out\linear.raw"
    if ($LASTEXITCODE -or (Get-Item -LiteralPath "$out\linear.raw").Length -ne 460*230*8) {
        throw 'Failed to reconstruct the Ultra HDR crop'
    }
    Write-Output 'Verified Ultra HDR crop with libultrahdr'
    # Exercise the mode controls and verify the files written by the native picker.
    Invoke-ViewerInput invoke TopCropButton
    Assert-ViewerText 'CropExportModeSelector'
    Invoke-ViewerInput invoke CropExportModeSelector
    Start-Sleep -Milliseconds 300
    Invoke-ViewerInput invoke '单层 HDR 转换' --type ListItem
    Assert-ViewerText 'CropHdrTransferSelector'
    Assert-ViewerText 'CropHlgPeakBox' -Absent
    Invoke-ViewerInput invoke CropHdrTransferSelector
    Start-Sleep -Milliseconds 300
    Invoke-ViewerInput invoke 'HLG' --type ListItem
    Assert-ViewerText 'CropHlgPeakBox'
    Invoke-ViewerInput set-value CropHlgPeakBox 600
    Assert-ViewerText '最大1000" value="600"'
    Save-TestImage ApplyCropButton '裁剪-HLG.png' '样片.原图-crop-single-layer-hdr.png'
    Assert-ViewerText 'CropSize' -Absent
    $png = [IO.File]::ReadAllBytes("$out\裁剪-HLG.png")
    $w = [Net.IPAddress]::NetworkToHostOrder([BitConverter]::ToInt32($png,16))
    $h = [Net.IPAddress]::NetworkToHostOrder([BitConverter]::ToInt32($png,20))
    if ($w -ne 460 -or $h -ne 230 -or $png[24] -ne 16 -or $png[25] -ne 2 -or
        [Text.Encoding]::ASCII.GetString($png,37,4) -ne 'cICP' -or ($png[41..44] -join ',') -ne '9,18,0,1') {
        throw 'Expected a 460 x 230 RGB48 BT.2020 HLG PNG'
    }
    Write-Output 'Verified RGB48 HLG crop and cICP'
    Invoke-ViewerInput invoke TopCropButton
    Assert-ViewerText 'CropHdrTransferSelector'
    Invoke-ViewerInput invoke CropExportModeSelector
    Start-Sleep -Milliseconds 300
    Invoke-ViewerInput invoke '转为 Ultra HDR' --type ListItem
    Assert-ViewerText 'CropUltraHdrBaseGamutSelector'
    Invoke-ViewerInput invoke CropUltraHdrGainMapModeSelector
    Start-Sleep -Milliseconds 300
    Invoke-ViewerInput invoke 'RGB Gain-map' --type ListItem
    Assert-ViewerText '增益图模式 · RGB'
    Save-TestImage ApplyCropButton '裁剪-RGB.jpg' '样片.原图-crop-ultra-hdr.jpg' -Types @(
        'JPEG Ultra HDR / gain-map','AVIF Gain Map','HEIC Gain Map'
    )
    Assert-ViewerText 'CropSize' -Absent
    & $decoder -m 1 -j "$out\裁剪-RGB.jpg" -o 0 -O 4 -z "$out\rgb.raw"
    if ($LASTEXITCODE -or (Get-Item -LiteralPath "$out\rgb.raw").Length -ne 460*230*8) {
        throw 'Failed to reconstruct the regenerated HDR crop'
    }
    # Inspect the auxiliary JPEG's actual SOF component count.
    $data = [Text.Encoding]::Latin1.GetString([IO.File]::ReadAllBytes("$out\裁剪-RGB.jpg"))
    if ($data -cnotmatch '\xff\xd9\xff\xd8[\s\S]*?\xff[\xc0-\xc2]..\x08....\x03') {
        throw 'Expected an RGB auxiliary JPEG'
    }
    Write-Output 'Verified regenerated three-channel gain map crop with libultrahdr'
    # Ctrl+S with a pending crop saves the full image and leaves the selection intact.
    Invoke-ViewerInput invoke TopCropButton
    Assert-ViewerText 'CropUltraHdrGainMapModeSelector'
    Invoke-ViewerInput send-keys --via send-input --target '图片查看区' 'CTRL+S'
    Assert-ViewerText 'ExportTransferSelector'
    Assert-ViewerText 'ExportHlgPeakBox' -Absent
    Save-TestImage PrimaryButton '浮点.exr' '样片.原图-single-layer-hdr.png' -Types $singleTypes -TypeIndex 3
    Assert-ExrFrame "$out\浮点.exr"
    Assert-ViewerText 'CropSize Text "460 × 230 px"'
    Invoke-ViewerInput invoke CancelCropButton
    Assert-ViewerText 'CropFrame' -Absent
    foreach ($case in @(@('0',79.2),@('37.5',106.4),@('100',175.7))) {
        $weight = $case[0]
        Invoke-ViewerInput invoke SingleLayerHdrSaveAsButton
        Assert-ViewerText 'ExportTransferSelector'
        Assert-ViewerText 'ExportAutoGainWeight CheckBox "自动计算 Gain-map 重建强度" [on]'
        Invoke-ViewerInput invoke ExportAutoGainWeight
        Assert-ViewerText 'ExportGainWeightBox Spinner'
        Invoke-ViewerInput set-value ExportGainWeightBox $weight
        Assert-ViewerText ('最大100" value="' + $weight + '"')
        Save-TestImage PrimaryButton "$weight.png" '样片.原图-single-layer-hdr.png'
        $mean = Get-MeanNits "$out\$weight.png"
        if ([Math]::Abs($mean - $case[1]) -gt 1.0) { throw "Unexpected PQ mean $mean at $weight%" }
        Write-Output "Verified $weight% mean $mean nits"
    }
    if ((Get-FileHash -LiteralPath $source).Hash -ne $hash) { throw 'Source changed' }
    Write-Output 'Verified original file unchanged'
    Close-TestViewer
    $sdr = Join-Path $out '裁剪-SDR.tif'
    Start-TestViewer $sdr
    Assert-ViewerText 'ViewerFileName Text "裁剪-SDR.tif"'
    Save-TestImage 'Ctrl+S' '复制.tif' '裁剪-SDR.tif'
    if ((Get-FileHash -LiteralPath "$out\复制.tif").Hash -ne (Get-FileHash -LiteralPath $sdr).Hash) {
        throw 'SDR Ctrl+S changed file contents'
    }
    Write-Output 'Verified direct byte-identical SDR Save As'
    Close-TestViewer
    Test-ExportCancellation
} finally {
    $env:HDR_VIEWER_SETTINGS_DIR = $old
    Close-TestViewer
    $full = [IO.Path]::GetFullPath($root)
    if ([IO.Path]::GetDirectoryName($full) -eq [IO.Path]::TrimEndingDirectorySeparator([IO.Path]::GetTempPath()) -and
        [IO.Path]::GetFileName($full) -match '^hdr-export-[0-9a-f]{32}$') {
        Remove-Item -LiteralPath $full -Recurse -Force
    }
}
