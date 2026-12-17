#Requires -Version 7.0
# Interactive zh-CN Windows desktop, using the system Save As picker.
param(
    [Parameter(Mandatory)][string]$Integration,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe')
)
$ErrorActionPreference = 'Stop'
$null = Get-Command winapp -ErrorAction Stop
$exe = (Get-Item -LiteralPath $Viewer).FullName
$decoder = (Get-Item -LiteralPath (Join-Path $PSScriptRoot '..\external\encoders\x64\ultrahdr_app.exe')).FullName
. (Join-Path $PSScriptRoot 'bench/ViewerUi.ps1')

Add-Type -AssemblyName PresentationCore
function Get-MeanNits([string]$Path) {
    $file = [IO.File]::OpenRead($Path)
    try {
        $decode = [Windows.Media.Imaging.BitmapDecoder]::Create($file,
            [Windows.Media.Imaging.BitmapCreateOptions]'PreservePixelFormat,IgnoreColorProfile',
            [Windows.Media.Imaging.BitmapCacheOption]::OnLoad)
        $frame = $decode.Frames[0]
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
    } finally { $file.Dispose() }
}

function Save-TestImage([string]$Button,[string]$Name) {
    $dest = Join-Path $out $Name
    if (Test-Path -LiteralPath $dest) { throw "File already exists $dest" }
    Invoke-ViewerInput invoke $Button
    $deadline = [datetime]::UtcNow.AddSeconds(8)
    do {
        Start-Sleep -Milliseconds 250
        $windows = winapp ui list-windows -a $process.Id | Out-String -Width 500
        if ($windows -match 'HWND (\d+): "另存为"') { $picker = [long]$Matches[1]; break }
    } while ([datetime]::UtcNow -lt $deadline)
    if (!$picker) { throw 'Save As dialog did not appear' }
    try {
        Invoke-ViewerInput set-value '文件名:' $dest --type Edit -w $picker
        $tree = winapp ui inspect -a $process.Id -w $picker --depth 8 --json | Out-String
        # The default human-readable inspector truncates long file names.
        $values = [regex]::Matches($tree,'"value"\s*:\s*("(?:[^"\\]|\\.)*")') |
            ForEach-Object { ConvertFrom-Json -InputObject $_.Groups[1].Value }
        if ($dest -notin $values) { throw "Could not verify the Save As path $dest" }
        Invoke-ViewerInput invoke '保存(S)' --type Button -w $picker
        $deadline = [datetime]::UtcNow.AddSeconds(8)
        do {
            Start-Sleep -Milliseconds 150
            if (Test-Path -LiteralPath $dest -PathType Leaf) { return }
        } while ([datetime]::UtcNow -lt $deadline)
        throw "Save failed for $dest"
    } catch {
        winapp ui invoke '取消' -a $process.Id -w $picker --type Button | Out-Null
        throw
    }
}

function Select-TestFormat([string]$Name) {
    Invoke-ViewerInput invoke ExportFormatSelector
    Start-Sleep -Milliseconds 300
    Invoke-ViewerInput invoke $Name --type ListItem
    Assert-ViewerText "输出格式 · $Name"
}

$old = $env:HDR_VIEWER_SETTINGS_DIR
$process = $null
$root = Join-Path ([IO.Path]::GetTempPath()) ('hdr-export-' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $root
try {
    $env:HDR_VIEWER_SETTINGS_DIR = $root
    $out = (New-Item -ItemType Directory -Path (Join-Path $root '输出')).FullName
    $source = Join-Path $root '原图.jpg'
    Copy-Item -LiteralPath (Join-Path $Integration 'codecs\ultrahdr-Rgb.jpg') -Destination $source
    $hash = (Get-FileHash -LiteralPath $source).Hash
    Start-TestViewer $source
    Assert-ViewerText 'JPG 增益图'
    Invoke-ViewerInput invoke SingleLayerHdrSaveAsButton
    Assert-ViewerText 'ExportFormatSelector'
    Select-TestFormat 'JPEG · 保留原增益图'
    Save-TestImage SecondaryButton '副本.jpg'
    if ((Get-FileHash -LiteralPath "$out\副本.jpg").Hash -ne $hash) { throw 'Copy changed' }
    Write-Output 'Verified byte-identical JPEG'
    Invoke-ViewerInput invoke TopCropButton
    Assert-ViewerText '461 × 230 px'
    Assert-ViewerText '保留原映射参数和色彩配置'
    Save-TestImage ApplyCropButton '裁剪.jpg'
    Assert-ViewerText 'CropSize' -Absent
    & $decoder -m 1 -j "$out\裁剪.jpg" -o 0 -O 4 -z "$out\linear.raw"
    if ($LASTEXITCODE -or (Get-Item -LiteralPath "$out\linear.raw").Length -ne 461*230*8) {
        throw 'Failed to reconstruct the Ultra HDR crop'
    }
    Write-Output 'Verified Ultra HDR crop with libultrahdr'
    # Exercise the mode controls and verify the files written by the native picker.
    Invoke-ViewerInput invoke TopCropButton
    Assert-ViewerText 'CropExportModeSelector'
    Invoke-ViewerInput invoke CropExportModeSelector
    Start-Sleep -Milliseconds 300
    Invoke-ViewerInput invoke '单层 HDR 转换' --type ListItem
    Assert-ViewerText '输出格式 · HDR PNG (PQ)'
    Invoke-ViewerInput invoke CropHdrTransferSelector
    Start-Sleep -Milliseconds 300
    Invoke-ViewerInput invoke 'HLG' --type ListItem
    Assert-ViewerText '输出格式 · HDR PNG (HLG)'
    Invoke-ViewerInput set-value ExportHlgPeakBox 600
    Assert-ViewerText '最大1000" value="600"'
    Save-TestImage ApplyCropButton '裁剪-HLG.png'
    Assert-ViewerText 'CropSize' -Absent
    $png = [IO.File]::ReadAllBytes("$out\裁剪-HLG.png")
    $w = [Net.IPAddress]::NetworkToHostOrder([BitConverter]::ToInt32($png,16))
    $h = [Net.IPAddress]::NetworkToHostOrder([BitConverter]::ToInt32($png,20))
    if ($w -ne 461 -or $h -ne 230 -or $png[24] -ne 16 -or $png[25] -ne 2 -or
        [Text.Encoding]::ASCII.GetString($png,37,4) -ne 'cICP' -or ($png[41..44] -join ',') -ne '9,18,0,1') {
        throw 'Expected a 461 x 230 RGB48 BT.2020 HLG PNG'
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
    Save-TestImage ApplyCropButton '裁剪-RGB.jpg'
    Assert-ViewerText 'CropSize' -Absent
    & $decoder -m 1 -j "$out\裁剪-RGB.jpg" -o 0 -O 4 -z "$out\rgb.raw"
    if ($LASTEXITCODE -or (Get-Item -LiteralPath "$out\rgb.raw").Length -ne 461*230*8) {
        throw 'Failed to reconstruct the regenerated HDR crop'
    }
    # Inspect the auxiliary JPEG's actual SOF component count.
    $data = [Text.Encoding]::Latin1.GetString([IO.File]::ReadAllBytes("$out\裁剪-RGB.jpg"))
    if ($data -cnotmatch '\xff\xd9\xff\xd8[\s\S]*?\xff[\xc0-\xc2]..\x08....\x03') {
        throw 'Expected an RGB auxiliary JPEG'
    }
    Write-Output 'Verified regenerated three-channel gain map crop with libultrahdr'
    foreach ($case in @(@('0',79.2),@('37.5',106.4),@('100',175.7))) {
        $weight = $case[0]
        Invoke-ViewerInput invoke SingleLayerHdrSaveAsButton
        Assert-ViewerText 'ExportFormatSelector'
        if ($weight -eq '0') { Select-TestFormat 'HDR PNG (PQ)' }
        Assert-ViewerText 'ExportAutoGainWeight CheckBox "自动计算 Gain-map 重建强度" [on]'
        Invoke-ViewerInput invoke ExportAutoGainWeight
        Assert-ViewerText 'ExportGainWeightBox Spinner'
        Invoke-ViewerInput set-value ExportGainWeightBox $weight
        Assert-ViewerText ('最大100" value="' + $weight + '"')
        Save-TestImage SecondaryButton "$weight.png"
        $mean = Get-MeanNits "$out\$weight.png"
        if ([Math]::Abs($mean - $case[1]) -gt 1.0) { throw "Unexpected PQ mean $mean at $weight%" }
        Write-Output "Verified $weight% mean $mean nits"
    }
    if ((Get-FileHash -LiteralPath $source).Hash -ne $hash) { throw 'Source changed' }
    Write-Output 'Verified original file unchanged'
} finally {
    $env:HDR_VIEWER_SETTINGS_DIR = $old
    Close-TestViewer
    $full = [IO.Path]::GetFullPath($root)
    if ([IO.Path]::GetDirectoryName($full) -eq [IO.Path]::TrimEndingDirectorySeparator([IO.Path]::GetTempPath()) -and
        [IO.Path]::GetFileName($full) -match '^hdr-export-[0-9a-f]{32}$') {
        Remove-Item -LiteralPath $full -Recurse -Force
    }
}
