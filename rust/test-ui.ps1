#Requires -Version 7.0
# Run on an interactive desktop. winapp sends input to the test window.
param(
    [Parameter(Mandatory)][string]$Integration,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe')
)

$ErrorActionPreference = 'Stop'
$null = Get-Command winapp -ErrorAction Stop
$exe = (Get-Item -LiteralPath $Viewer).FullName
$fixtures = @(
    (Get-Item -LiteralPath (Join-Path $Integration 'codecs\ultrahdr-Monochrome.jpg'))
    (Get-Item -LiteralPath (Join-Path $Integration 'synthetic-hdr-pq-640x320.png'))
)
$oldSettings = $env:HDR_VIEWER_SETTINGS_DIR
$root = Join-Path ([IO.Path]::GetTempPath()) ("hdr-rust-ui-" + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $root
$gain = Join-Path $root 'a.jpg'
$pq = Join-Path $root 'b.png'
$broken = Join-Path $root 'aa.jpg'
$badPath = Join-Path $root 'bad.png'
$process = $null

. (Join-Path $PSScriptRoot 'bench/ViewerSize.ps1')

. (Join-Path $PSScriptRoot 'bench/ViewerUi.ps1')

try {
    $env:HDR_VIEWER_SETTINGS_DIR = $root
    Copy-Item -LiteralPath $fixtures[0].FullName -Destination $gain
    Copy-Item -LiteralPath $fixtures[1].FullName -Destination $pq
    Start-TestViewer
    Assert-ViewerText '未打开图片'
    Assert-ViewerText '就绪'
    Assert-ViewerText '等待中'
    Assert-ViewerText 'FolderPositionText Text "0 / 0"'
    Assert-ViewerText 'ZoomLevelText Text "—"'
    Assert-ViewerText 'ImageFilmstrip' -Absent
    $tree = (winapp ui inspect -a $process.Id --depth 15 | Out-String -Width 500) -replace '\r?\n(?!\s+\w)', ''
    foreach ($id in 'TopCropButton','SingleLayerHdrSaveAsButton','FilmstripToggleButton','PreviousImageButton',
        'NextImageButton','ZoomFitButton','ZoomMenuButton','ZoomOutButton','ZoomSlider','ZoomInButton','FullScreenButton') {
        if ($tree -notmatch "(?m)^\s*$id [^\r\n]*\[disabled\]") { throw "Expected $id disabled before opening a file. $tree" }
        Write-Output "Verified $id disabled before opening a file."
    }
    Invoke-ViewerInput invoke ViewerToolsButton
    Assert-ViewerText 'HistogramEmptyText Text "打开图片后刷新分析"'
    Invoke-ViewerInput invoke RefreshAnalysisButton
    Assert-ViewerText 'HistogramEmptyText'
    Invoke-ViewerInput invoke InspectorGamutTab
    Assert-ViewerText 'GamutSummaryText Text "画面尚未准备好，请重试。"'
    Assert-ViewerText 'ChromaticityCanvas'
    Assert-ViewerText '可实现色度' -Absent
    Invoke-ViewerInput invoke P3BoundaryToggle
    Assert-ViewerText '显示 Display P3 色域边界" [off]'
    Invoke-ViewerInput invoke RefreshGamutButton
    Assert-ViewerText 'GamutSummaryText Text "画面尚未准备好，请重试。"'
    Invoke-ViewerInput invoke CloseInspectorButton
    Assert-ViewerText 'InspectorSectionSelector' -Absent
    Invoke-ViewerInput invoke TopInspectorToggleButton
    Assert-ViewerText 'ChromaticityCanvas'
    Invoke-ViewerInput invoke InspectorDetailsTab
    Assert-ViewerText 'FileExpander'
    Close-TestViewer

    # A failed command-line open must also leave a usable empty window.
    [IO.File]::WriteAllBytes($badPath, [byte[]](1,2,3))
    Start-TestViewer $badPath
    Assert-ViewerText '未打开图片'
    Assert-ViewerText 'ZoomLevelText Text "—"'
    Assert-ViewerText 'FolderPositionText Text "0 / 0"'
    Invoke-ViewerInput invoke InspectorAnalysisTab
    Assert-ViewerText 'HistogramEmptyText'
    Close-TestViewer
    Remove-Item -LiteralPath $badPath

    Start-TestViewer $pq
    Assert-ViewerText '16 bit · PQ'
    Assert-ViewerText 'SidePreviousImageButton'
    Assert-ViewerText 'SideNextImageButton' -Absent
    Assert-ViewerText 'SidePreviousImageButton' -Absent
    Invoke-ViewerInput scroll '图片查看区' --wheel 1
    Assert-ViewerText '·   增益图'
    Assert-ViewerText 'SideNextImageButton'
    Invoke-ViewerInput scroll '图片查看区' --wheel -1
    Assert-ViewerText '16 bit · PQ'
    Assert-ViewerText 'ImageFilmstrip'
    Assert-ViewerText 'FolderPositionText Text "2 / 2"'
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'ALT+ENTER'
    Assert-ViewerText 'InspectorSectionSelector' -Absent
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'ALT+ENTER'
    Assert-ViewerText 'FileExpander'
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'SHIFT+LEFT'
    Assert-ViewerText 'FolderPositionText Text "1 / 2"'
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'SHIFT+RIGHT'
    Assert-ViewerText 'FolderPositionText Text "2 / 2"'
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'CTRL+1'
    Assert-ViewerText '缩放 100%'
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'ALT+0'
    Assert-ViewerText '缩放 100%'
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'SHIFT+0'
    Assert-ViewerText '缩放 100%'
    Invoke-ViewerInput send-keys --target ZoomInButton --via send-input 'CTRL+0'
    Assert-ViewerText '缩放 100%' -Absent
    Invoke-ViewerInput invoke DiagnosticsExpander
    Assert-ViewerText 'RenderStatusTextBox'
    Invoke-ViewerInput send-keys --target RenderStatusTextBox --via send-input 'vk=0x2e'
    Assert-ViewerText '删除“b.png”？' -Absent
    Invoke-ViewerInput send-keys --target RenderStatusTextBox --via send-input 'vk=0x46'
    Assert-ViewerText 'RenderStatusTextBox'
    Invoke-ViewerInput invoke DiagnosticsExpander
    Invoke-ViewerInput invoke FilmstripItem1
    Assert-ViewerText 'FolderPositionText Text "1 / 2"'
    Invoke-ViewerInput invoke InspectorGamutTab
    Assert-ViewerText 'GamutComparisonToggle'
    Invoke-ViewerInput invoke GamutComparisonToggle
    Assert-ViewerText 'SDR: 可实现色度'
    Assert-ViewerText 'HDR: 可实现色度'
    Assert-ViewerText 'GamutOverlayImage'
    Assert-ViewerText 'ChromaticitySampleText' -Absent
    Invoke-ViewerInput invoke GamutAboutButton
    Assert-ViewerText '仅适用于 Gain Map 图片'
    Assert-ViewerText 'CIE 数据与来源'
    Invoke-ViewerInput send-keys --via send-input 'ESC'
    Assert-ViewerText 'GamutAboutDescriptionText' -Absent
    Invoke-ViewerInput invoke GamutSdrLayerToggle
    Assert-ViewerText 'GamutSdrLayerToggle Button "SDR" [off]'
    Invoke-ViewerInput invoke GamutSdrLayerToggle
    Invoke-ViewerInput invoke GamutAlternateLayerToggle
    Assert-ViewerText 'GamutAlternateLayerToggle Button "HDR" [off]'
    Invoke-ViewerInput invoke GamutAlternateLayerToggle
    Invoke-ViewerInput invoke GamutComparisonToggle
    Assert-ViewerText 'ChromaticitySampleText'
    Invoke-ViewerInput invoke InspectorDetailsTab
    Assert-ViewerText 'GamutOverlayImage' -Absent
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'vk=0x42'
    Assert-ViewerText 'ImageFilmstrip' -Absent
    Invoke-ViewerInput invoke FilmstripToggleButton
    Assert-ViewerText 'ImageFilmstrip'
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'vk=0x23'
    Assert-ViewerText 'FolderPositionText Text "2 / 2"'
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'vk=0x24'
    Assert-ViewerText 'FolderPositionText Text "1 / 2"'
    [IO.File]::WriteAllText($broken, 'bad image')
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'vk=0x74'
    Assert-ViewerText 'FolderPositionText Text "1 / 3"'
    Invoke-ViewerInput scroll '图片查看区' --wheel -1
    Assert-ViewerText '已跳过 1 张'
    Assert-ViewerText 'FolderPositionText Text "3 / 3"'
    Assert-ViewerText 'ViewerFileName Text "b.png"'
    Invoke-ViewerInput invoke TopCropButton
    Assert-ViewerText 'CropTopLeftThumb'
    Assert-ViewerText 'CropSize Text "461 × 230 px"'
    Invoke-ViewerInput drag CropTopLeftThumb CropFrame
    Assert-ViewerText 'CropSize Text "461 × 230 px"' -Absent
    Assert-ViewerText 'ExportFormatSelector ComboBox "输出格式 · SDR PNG"'
    Assert-ViewerText 'CropExportModeSelector ComboBox "裁切导出模式"'
    Assert-ViewerText 'ApplyCropButton Button "完成"'
    Assert-ViewerText 'FolderPositionText Text "3 / 3"'
    Invoke-ViewerInput invoke CropExportModeSelector
    Start-Sleep -Milliseconds 300
    Invoke-ViewerInput invoke '单层 HDR 转换' --type ListItem
    Assert-ViewerText 'CropHdrTransferSelector ComboBox "裁切 HDR 曲线"'
    Assert-ViewerText '输出格式 · HDR PNG (PQ)'
    Invoke-ViewerInput invoke ExportFormatSelector
    Start-Sleep -Milliseconds 250
    Invoke-ViewerInput invoke 'OpenEXR (16 位浮点)' --type ListItem
    Assert-ViewerText '输出格式 · OpenEXR (16 位浮点)'
    Invoke-ViewerInput invoke ExportFormatSelector
    Start-Sleep -Milliseconds 250
    Invoke-ViewerInput invoke 'HDR PNG (PQ)' --type ListItem
    Assert-ViewerText '输出格式 · HDR PNG (PQ)'
    Invoke-ViewerInput invoke CropHdrTransferSelector
    Start-Sleep -Milliseconds 250
    Invoke-ViewerInput invoke 'HLG' --type ListItem
    Assert-ViewerText 'ExportFormatSelector ComboBox "输出格式 · HDR PNG (HLG)"'
    Assert-ViewerText 'ExportHlgPeakBox Spinner "HLG 峰值（尼特）"'
    Invoke-ViewerInput set-value ExportHlgPeakBox 600
    Assert-ViewerText '最大1000" value="600"'
    Invoke-ViewerInput invoke CropAll
    Assert-ViewerText 'CropSize Text "640 × 320 px"'
    Invoke-ViewerInput invoke CropReset
    Assert-ViewerText 'CropSize Text "461 × 230 px"'
    Invoke-ViewerInput invoke CancelCropButton
    Assert-ViewerText 'CropFrame' -Absent
    Assert-ViewerText 'ImageStatusText Text "PNG PQ'
    Invoke-ViewerInput invoke TopInspectorToggleButton
    Assert-ViewerText 'InspectorSectionSelector' -Absent
    Invoke-ViewerInput invoke ViewerToolsButton
    Assert-ViewerText 'AnalysisSummary Text "已分析'
    Invoke-ViewerInput invoke LuminanceHeatmapToggle
    Assert-ViewerText '预览亮度（尼特）'
    Assert-ViewerText '1,000–<2,000'
    Invoke-ViewerInput invoke ComparisonToggle
    Assert-ViewerText 'ComparisonDivider'
    Assert-ViewerText '分屏对比时暂停亮度热图。'
    Assert-ViewerText 'LuminanceHeatmapLegendTitle' -Absent
    Invoke-ViewerInput set-value ComparisonSlider 31
    Assert-ViewerText 'SDR 31%'
    Invoke-ViewerInput invoke CenterComparisonButton
    Assert-ViewerText 'SDR 50%'
    Invoke-ViewerInput invoke ComparisonToggle
    Assert-ViewerText 'ComparisonDivider' -Absent
    Assert-ViewerText '预览亮度（尼特）'
    Assert-ViewerText 'LuminanceHeatmapSuspendedText' -Absent
    Invoke-ViewerInput invoke LuminanceHeatmapToggle
    Invoke-ViewerInput invoke InspectorGamutTab
    Assert-ViewerText 'CIE 1931 xy 色度图'
    Assert-ViewerText '可实现色度'
    Invoke-ViewerInput hover '图片查看区'
    Assert-ViewerText 'BT.2020 内'
    Invoke-ViewerInput invoke GamutDarkFilter
    Start-Sleep -Milliseconds 600
    Invoke-ViewerInput invoke '1 nit' --type ListItem
    Assert-ViewerText '忽略低于此亮度的像素 · 1 nit'
    Invoke-ViewerInput invoke GamutNonPhysicalToggle
    Assert-ViewerText '显示非物理色度" [off]'
    Invoke-ViewerInput invoke P3BoundaryToggle
    Assert-ViewerText '显示 Display P3 色域边界" [off]'
    Invoke-ViewerInput invoke P3BoundaryToggle
    Invoke-ViewerInput invoke GamutNonPhysicalToggle
    Invoke-ViewerInput invoke InspectorAnalysisTab
    Assert-ViewerText 'AnalysisSummary'
    Invoke-ViewerInput send-keys --target InspectorAnalysisTab --via send-input 'LEFT'
    Assert-ViewerText 'ViewerFileName Text "b.png"'
    Invoke-ViewerInput invoke InspectorAnalysisTab
    Assert-ViewerText 'AnalysisSummary'
    Invoke-ViewerInput hover '图片查看区'
    Assert-ViewerText 'PixelSampleText Text "预览 ('
    # When the image moves with the pointer the sampled source pixel should
    # stay at the centre, even after the delayed histogram capture completes.
    Invoke-ViewerInput set-value ZoomSlider 500
    Assert-ViewerText '缩放 500%'
    $tree = winapp ui inspect -a $process.Id --depth 16 | Out-String -Width 500
    if ($tree -notmatch '图片查看区"[^\r\n]*?\((-?\d+),(-?\d+)\s+(\d+)x(\d+)\)') { throw 'Canvas bounds missing' }
    $x = [int]$Matches[1] + [int]([int]$Matches[3] * 0.58)
    $y = [int]$Matches[2] + [int]([int]$Matches[4] * 0.50)
    Invoke-ViewerInput drag '图片查看区' "$x,$y"
    Start-Sleep -Milliseconds 600
    Assert-ViewerText 'PixelSampleText Text "预览 ('
    $tree = winapp ui inspect -a $process.Id --depth 16 | Out-String -Width 500
    if ($tree -notmatch 'PixelSampleText Text "预览 \((319|320), (159|160)\)') { throw 'Pan lost the sampled source pixel' }
    Invoke-ViewerInput invoke ZoomFitButton
    Invoke-ViewerInput invoke FullScreenButton
    Assert-ViewerText '退出全屏 (Esc)'
    Assert-ViewerText 'InspectorSectionSelector' -Absent
    Assert-ViewerText 'FullScreenButton' -Absent
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'vk=0x1b'
    Assert-ViewerText '全屏 (F11)'
    Invoke-ViewerInput invoke InspectorDetailsTab
    Assert-ViewerText '峰值亮度来源'
    Invoke-ViewerInput invoke '滚轮缩放'
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'CTRL+1'
    Assert-ViewerText '缩放 100%'
    Invoke-ViewerInput touch '图片查看区' --gesture stretch --distance 180 --duration-ms 450
    Assert-ViewerText '缩放 100%' -Absent
    Invoke-ViewerInput touch '图片查看区' --gesture pinch --distance 180 --duration-ms 450
    Assert-ViewerText '缩放 800%' -Absent
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'CTRL+1'
    Assert-ViewerText '缩放 100%'
    Invoke-ViewerInput scroll '图片查看区' --wheel 1
    Assert-ViewerText '缩放 106%'
    Invoke-ViewerInput scroll '峰值亮度来源' --wheel -1
    Start-Sleep -Milliseconds 350
    Assert-ViewerText '缩放 106%'
    Invoke-ViewerInput set-value ZoomSlider 325
    Assert-ViewerText '缩放 325%'
    Invoke-ViewerInput invoke ViewerMoreButton
    Assert-ViewerText 'MenuItem "设置"'
    Invoke-ViewerInput invoke '设置' --type MenuItem
    Assert-ViewerText 'ThemeSelector ComboBox'
    Assert-ViewerText 'TouchpadGesturesToggle Button "触摸板 / 触控缩放" [on]'
    Invoke-ViewerInput invoke TouchpadGesturesToggle
    Assert-ViewerText 'TouchpadGesturesToggle Button "触摸板 / 触控缩放" [off]'
    Assert-ViewerText 'SkipCloudPlaceholdersToggle Button "避免下载云端文件" [on]'
    Assert-ViewerText 'PreloadAdjacentImagesToggle Button "预加载相邻图片" [on]'
    Invoke-ViewerInput invoke ThemeSelector
    Start-Sleep -Milliseconds 250
    Invoke-ViewerInput invoke '亮色' --type ListItem
    Start-Sleep -Milliseconds 250
    Invoke-ViewerInput set-value AdjacentPreloadRadiusBox 2
    Invoke-ViewerInput invoke PreloadAdjacentImagesToggle
    Assert-ViewerText 'PreloadAdjacentImagesToggle Button "预加载相邻图片" [off]'
    $prefs = Get-Content -LiteralPath (Join-Path $root 'viewer.ini')
    foreach ($setting in @('theme=light','pinch=false','preload=false','radius=2','skip_cloud=true')) {
        if ($setting -notin $prefs) { throw "Missing setting $setting" }
    }
    Invoke-ViewerInput invoke SettingsBackButton
    Assert-ViewerText '缩放 325%'
    Invoke-ViewerInput touch '图片查看区' --gesture stretch --distance 180 --duration-ms 450
    Assert-ViewerText '缩放 325%'
    Invoke-ViewerInput invoke '切换 HDR 模式'
    Assert-ViewerText '峰值亮度来源' -Absent
    Invoke-ViewerInput invoke '切换 HDR 模式'
    Assert-ViewerText '完整 HDR'
    Close-TestViewer
    # Explicit lists retain the chosen order even when a file disappears.
    Copy-Item -LiteralPath $gain -Destination $broken -Force
    Start-TestViewer $pq $broken $gain
    Assert-ViewerText 'FolderPositionText Text "1 / 3"'
    Remove-Item -LiteralPath $broken
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'vk=0x27'
    Assert-ViewerText 'FolderPositionText Text "3 / 3"'
    Assert-ViewerText '已跳过 1 张'
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'vk=0x25'
    Assert-ViewerText 'FolderPositionText Text "1 / 3"'
    Assert-ViewerText '已跳过 1 张'
    Close-TestViewer
    Start-TestViewer $pq $gain
    Assert-ViewerText 'FolderPositionText Text "1 / 2"'
    Assert-ViewerText '16 bit · PQ'
    # Exercise the first flyout before changing files, with keyboard input only.
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'SHIFT+F10'
    Assert-ViewerText '复制路径'
    Assert-ViewerText '在文件资源管理器中显示'
    Invoke-ViewerInput send-keys --via send-input 'ESC'
    Assert-ViewerText '复制路径' -Absent
    Invoke-ViewerInput invoke FilmstripItem2
    Assert-ViewerText 'FolderPositionText Text "2 / 2"'
    Assert-ViewerText '完整 HDR'
    Assert-ViewerText '关闭信息面板'
    Invoke-ViewerInput invoke '切换增益图模式'
    Assert-ViewerText '自适应 HDR'
    # Repeat on a gain map after changing mode, then exercise the mouse route.
    Invoke-ViewerInput click '图片查看区'
    Start-Sleep -Milliseconds 300
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'SHIFT+F10'
    Assert-ViewerText '复制路径'
    Assert-ViewerText '在文件资源管理器中显示'
    Invoke-ViewerInput send-keys --via send-input 'ESC'
    Assert-ViewerText '复制路径' -Absent
    Invoke-ViewerInput click '图片查看区' --right
    Assert-ViewerText '复制路径'
    Invoke-ViewerInput send-keys --via send-input 'ESC'
    Assert-ViewerText '复制路径' -Absent
    Invoke-ViewerInput invoke SingleLayerHdrSaveAsButton
    Assert-ViewerText 'PrimaryButton Button "原文件副本"'
    Assert-ViewerText 'SecondaryButton Button "导出 PNG"'
    Assert-ViewerText 'ExportFormatSelector ComboBox "输出格式 · SDR PNG"'
    Assert-ViewerText 'ExportHlgPeakBox' -Absent
    Invoke-ViewerInput invoke ExportFormatSelector
    Start-Sleep -Milliseconds 250
    Invoke-ViewerInput invoke 'SDR JPEG' --type ListItem
    Assert-ViewerText 'SecondaryButton Button "导出 JPEG"'
    Invoke-ViewerInput invoke ExportFormatSelector
    Start-Sleep -Milliseconds 250
    Invoke-ViewerInput invoke 'SDR TIFF (16 位)' --type ListItem
    Assert-ViewerText 'SecondaryButton Button "导出 TIFF"'
    Assert-ViewerText '16 位 sRGB，保留透明度。'
    Invoke-ViewerInput invoke ExportFormatSelector
    Start-Sleep -Milliseconds 250
    Invoke-ViewerInput invoke 'HDR TIFF (32 位浮点)' --type ListItem
    Assert-ViewerText '32 位浮点，线性 scRGB'
    Assert-ViewerText 'ExportAutoGainWeight CheckBox "自动计算 Gain-map 重建强度" [on]'
    Assert-ViewerText '匹配当前预览'
    Assert-ViewerText 'ExportGainWeightBox' -Absent
    Invoke-ViewerInput invoke ExportAutoGainWeight
    Assert-ViewerText 'ExportGainWeightBox Spinner'
    Invoke-ViewerInput set-value ExportGainWeightBox 37.5
    Assert-ViewerText '最大100" value="37.5"'
    Assert-ViewerText 'SecondaryButton Button "导出 TIFF"'
    Invoke-ViewerInput invoke ExportFormatSelector
    Start-Sleep -Milliseconds 250
    Invoke-ViewerInput invoke 'OpenEXR (16 位浮点)' --type ListItem
    Assert-ViewerText '16 位半精度浮点'
    Assert-ViewerText 'SecondaryButton Button "导出 EXR"'
    foreach ($item in @(@('JPEG XR (16 位浮点)','JXR'),@('JPEG XL (PQ)','JXL'),@('HDR AVIF (PQ)','AVIF'),@('HDR HEIC (HLG)','HEIC'))) {
        Invoke-ViewerInput invoke ExportFormatSelector
        Start-Sleep -Milliseconds 250
        Invoke-ViewerInput invoke $item[0] --type ListItem
        Assert-ViewerText ('SecondaryButton Button "导出 ' + $item[1] + '"')
    }
    Assert-ViewerText '10 位 BT.2020 HLG'
    Assert-ViewerText 'ExportHlgPeakBox Spinner'
    Invoke-ViewerInput invoke ExportFormatSelector
    Start-Sleep -Milliseconds 250
    Invoke-ViewerInput invoke 'JPEG · Ultra HDR 增益图' --type ListItem
    Assert-ViewerText 'ExportGainMapMode ComboBox'
    Assert-ViewerText 'ExportAutoGainWeight' -Absent
    Assert-ViewerText 'ExportGainWeightBox' -Absent
    Assert-ViewerText 'SecondaryButton Button "导出 JPEG"'
    Invoke-ViewerInput invoke ExportGainMapMode
    Start-Sleep -Milliseconds 250
    Invoke-ViewerInput invoke 'RGB Gain-map' --type ListItem
    Assert-ViewerText '增益图模式 · RGB'
    Assert-ViewerText 'Display P3（自动色调映射）'
    Invoke-ViewerInput invoke ExportFormatSelector
    Start-Sleep -Milliseconds 250
    Invoke-ViewerInput invoke 'JPEG · 保留原增益图' --type ListItem
    Assert-ViewerText '完整复制原 JPEG 和增益图'
    Assert-ViewerText 'SecondaryButton Button "保真另存为"'
    Assert-ViewerText 'PrimaryButton Button "原文件副本"' -Absent
    Assert-ViewerText 'ExportGainMapMode' -Absent
    Invoke-ViewerInput invoke ExportFormatSelector
    Start-Sleep -Milliseconds 250
    Invoke-ViewerInput invoke 'HDR PNG (HLG)' --type ListItem
    Assert-ViewerText 'ExportHlgPeakBox Spinner "HLG 峰值（尼特）"'
    Assert-ViewerText 'PrimaryButton Button "原文件副本"'
    Assert-ViewerText '最大100" value="37.5"'
    Invoke-ViewerInput invoke ExportAutoGainWeight
    Assert-ViewerText 'ExportGainWeightBox' -Absent
    Invoke-ViewerInput invoke ExportAutoGainWeight
    Assert-ViewerText '最大100" value="37.5"'
    Invoke-ViewerInput set-value ExportHlgPeakBox 725
    Assert-ViewerText '最大1000" value="725"'
    Invoke-ViewerInput invoke CloseButton
    Assert-ViewerText 'PrimaryButton Button "原文件副本"' -Absent
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'vk=0x2e'
    Assert-ViewerText '删除“a.jpg”？'
    Invoke-ViewerInput invoke CloseButton
    Assert-ViewerText '删除“a.jpg”？' -Absent
    if (!(Test-Path -LiteralPath $gain)) { throw 'Cancelled delete lost the test file.' }
    $process.Refresh()
    if (![ProbeSize]::Resize($process.MainWindowHandle, 460, 570)) { throw 'Could not resize test window.' }
    Assert-ViewerText 'InspectorSectionSelector' -Absent
    Assert-ViewerText 'ZoomSlider' -Absent
    Assert-ViewerText 'ZoomOutButton' -Absent
    Invoke-ViewerInput invoke ViewerMoreButton
    Assert-ViewerText 'MenuItem "批量导出"'
    Assert-ViewerText 'MenuItem "裁剪"'
    Invoke-ViewerInput invoke '裁剪' --type MenuItem
    Assert-ViewerText 'ApplyCropButton'
    Assert-ViewerText 'CropExportModeSelector'
    Invoke-ViewerInput scroll-into-view CropExportModeSelector
    Invoke-ViewerInput invoke CropExportModeSelector
    Start-Sleep -Milliseconds 300
    Invoke-ViewerInput invoke 'Gain-map 保真裁切' --type ListItem
    Assert-ViewerText '保留原映射参数和色彩配置'
    Assert-ViewerText 'ExportGainWeightBox' -Absent
    Invoke-ViewerInput invoke CancelCropButton
    Assert-ViewerText 'CropFrame' -Absent
    Invoke-ViewerInput click ViewerMoreButton
    Assert-ViewerText 'MenuItem "信息"'
    Invoke-ViewerInput click '信息' --type MenuItem
    Assert-ViewerText 'InspectorSectionSelector'
    Invoke-ViewerInput invoke ExifExpander
    Assert-ViewerText 'ExifExpander Button "拍摄参数 (EXIF)" [expanded]'
    Assert-ViewerText '正在读取…' -Absent
    Invoke-ViewerInput invoke ViewerMoreButton
    Assert-ViewerText 'MenuItem "设置"'
    Invoke-ViewerInput invoke '设置' --type MenuItem
    Assert-ViewerText 'PreloadAdjacentImagesToggle Button "预加载相邻图片" [off]'
    Invoke-ViewerInput invoke SettingsBackButton
    Assert-ViewerText 'ViewerMoreButton'
    Invoke-ViewerInput invoke ViewerMoreButton
    Assert-ViewerText 'MenuItem "关于"'
    Invoke-ViewerInput invoke '关于' --type MenuItem
    Assert-ViewerText 'WeiboProfileLink'
    Invoke-ViewerInput send-keys --target 'WeiboProfileLink' --via send-input 'vk=0x1b'
    Assert-ViewerText 'ViewerMoreButton'
    Close-TestViewer

    # Closing the top-level HWND must dismiss the dialog before WinUI
    # destroys its XamlRoot. Neither button action should run on shutdown.
    foreach ($dialog in 'save','delete') {
        Start-TestViewer $pq
        Assert-ViewerText '16 bit · PQ'
        if ($dialog -eq 'save') {
            Invoke-ViewerInput invoke SingleLayerHdrSaveAsButton
            Assert-ViewerText 'PrimaryButton Button "原文件副本"'
        } else {
            Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'vk=0x2e'
            Assert-ViewerText '删除“b.png”？'
        }
        Close-TestViewer
        if (!(Test-Path -LiteralPath $pq)) { throw 'Dialog dismissal removed the image' }
        Write-Output "Verified shutdown with $dialog dialog open"
    }
} finally {
    $env:HDR_VIEWER_SETTINGS_DIR = $oldSettings
    Close-TestViewer
    foreach ($file in @($gain, $pq, $broken, $badPath, (Join-Path $root 'viewer.ini'))) {
        if (Test-Path -LiteralPath $file -PathType Leaf) { Remove-Item -LiteralPath $file }
    }
    if (!(Get-ChildItem -LiteralPath $root -Force)) { [IO.Directory]::Delete($root, $false) }
}
