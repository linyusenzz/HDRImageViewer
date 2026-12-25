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
    Assert-ViewerText 'HistogramEmptyText Text "打开图片后可查看亮度和色域"'
    Assert-ViewerText 'AnalysisOpenButton'
    Assert-ViewerText 'ComparisonToggle' -Absent
    Assert-ViewerText 'RefreshAnalysisButton' -Absent
    Invoke-ViewerInput invoke InspectorGamutTab
    Assert-ViewerText 'GamutSummaryText Text "打开图片后可查看亮度和色域"'
    Assert-ViewerText 'AnalysisOpenButton'
    Assert-ViewerText 'RefreshGamutButton' -Absent
    Invoke-ViewerInput invoke CloseInspectorButton
    Assert-ViewerText 'InspectorSectionSelector' -Absent
    Invoke-ViewerInput invoke TopInspectorToggleButton
    Assert-ViewerText 'GamutSummaryText'
    Invoke-ViewerInput invoke InspectorDetailsTab
    Assert-ViewerText 'FileExpander'
    Close-TestViewer

    # A failed command-line open must also leave a usable empty window.
    [IO.File]::WriteAllBytes($badPath, [byte[]](1,2,3))
    Start-TestViewer $badPath
    Assert-ViewerText 'OpenFailureTitle Text "无法打开“bad.png”"'
    Assert-ViewerText 'ReopenImageButton'
    Assert-ViewerText 'OpenFailureDetails Button "错误详情" [collapsed]'
    Assert-ViewerText '就绪' -Absent
    Assert-ViewerText 'ZoomLevelText Text "—"'
    Assert-ViewerText 'FolderPositionText Text "0 / 0"'
    Invoke-ViewerInput invoke InspectorAnalysisTab
    Assert-ViewerText 'HistogramEmptyText'
    Close-TestViewer
    Start-TestViewer $badPath $pq $gain
    Assert-ViewerText 'FolderPositionText Text "2 / 3"'
    Assert-ViewerText 'ViewerFileName Text "b.png"'
    Invoke-ViewerInput invoke NextImageButton
    Assert-ViewerText 'FolderPositionText Text "3 / 3"'
    Close-TestViewer
    Remove-Item -LiteralPath $badPath

    Start-TestViewer $pq
    Assert-ViewerText '16 bit · PQ'
    Assert-ViewerText 'SidePreviousImageButton'
    Assert-ViewerText 'SideNextImageButton' -Absent
    Assert-ViewerText 'SidePreviousImageButton' -Absent
    Invoke-ViewerInput scroll '图片查看区' --wheel 1
    Assert-ViewerText '·   Gain Map'
    Assert-ViewerText 'SideNextImageButton'
    Invoke-ViewerInput scroll '图片查看区' --wheel -1
    Assert-ViewerText '16 bit · PQ'
    Assert-ViewerText 'ImageFilmstrip'
    Assert-ViewerText 'FolderPositionText Text "2 / 2"'
    Invoke-ViewerInput invoke InspectorAnalysisTab
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'ALT+ENTER'
    Assert-ViewerText 'FileExpander'
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'ALT+ENTER'
    Assert-ViewerText 'FileExpander'
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'SHIFT+LEFT'
    Assert-ViewerText 'FolderPositionText Text "1 / 2"'
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'SHIFT+RIGHT'
    Assert-ViewerText 'FolderPositionText Text "2 / 2"'
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'CTRL+1'
    Assert-ViewerText '缩放: 100%'
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'ALT+0'
    Assert-ViewerText '缩放: 100%'
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'SHIFT+0'
    Assert-ViewerText '缩放: 100%'
    Invoke-ViewerInput send-keys --target ZoomInButton --via send-input 'CTRL+0'
    Assert-ViewerText '缩放: 100%' -Absent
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
    Assert-ViewerText 'GamutSdrLayerToggle Button "SDR Base" [off]'
    Invoke-ViewerInput invoke GamutSdrLayerToggle
    Invoke-ViewerInput invoke GamutAlternateLayerToggle
    Assert-ViewerText 'GamutAlternateLayerToggle Button "HDR Alternate Image" [off]'
    Invoke-ViewerInput invoke GamutAlternateLayerToggle
    Invoke-ViewerInput invoke GamutComparisonToggle
    Assert-ViewerText 'ChromaticitySampleText'
    Invoke-ViewerInput invoke InspectorDetailsTab
    Assert-ViewerText 'GamutOverlayImage' -Absent
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'vk=0x42'
    Assert-ViewerText 'ImageFilmstrip' -Absent
    Assert-ViewerText 'FilmstripToggleButton Button "显示或隐藏缩略图 (B)" [off]'
    Invoke-ViewerInput invoke FilmstripToggleButton
    Assert-ViewerText 'ImageFilmstrip'
    Assert-ViewerText 'FilmstripToggleButton Button "显示或隐藏缩略图 (B)" [on]'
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
    Assert-ViewerText 'CropSize Text "460 × 230 px"'
    Invoke-ViewerInput drag CropTopLeftThumb CropFrame
    Assert-ViewerText 'CropSize Text "460 × 230 px"' -Absent
    Assert-ViewerText 'CropHdrTransferSelector' -Absent
    Assert-ViewerText 'CropExportModeSelector ComboBox "裁剪导出模式"'
    Assert-ViewerText 'ApplyCropButton Button "保存选区"'
    Assert-ViewerText 'FolderPositionText Text "3 / 3"'
    Invoke-ViewerInput invoke CropExportModeSelector
    Start-Sleep -Milliseconds 300
    Invoke-ViewerInput invoke '单层 HDR 转换' --type ListItem
    Assert-ViewerText 'CropHdrTransferSelector ComboBox "裁剪 HDR 曲线"'
    Assert-ViewerText 'CropHlgPeakBox' -Absent
    Invoke-ViewerInput invoke CropHdrTransferSelector
    Start-Sleep -Milliseconds 250
    Invoke-ViewerInput invoke 'HLG' --type ListItem
    Assert-ViewerText 'CropHlgPeakBox Spinner "HLG 目标峰值"'
    Invoke-ViewerInput set-value CropHlgPeakBox 600
    Assert-ViewerText '最大1000" value="600"'
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'CTRL+S'
    Assert-ViewerText 'ExportTransferSelector'
    Assert-ViewerText 'ExportHlgPeakBox' -Absent
    Invoke-ViewerInput invoke CloseButton
    Assert-ViewerText 'ExportTransferSelector' -Absent
    Assert-ViewerText '最大1000" value="600"'
    Invoke-ViewerInput invoke CropAll
    Assert-ViewerText 'CropSize Text "640 × 320 px"'
    Invoke-ViewerInput invoke CropReset
    Assert-ViewerText 'CropSize Text "460 × 230 px"'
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
    Assert-ViewerText '缩放: 500%'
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
    Assert-ViewerFullscreen $process.Id
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'vk=0x1b'
    Assert-ViewerText '全屏 (F11)'
    Assert-ViewerText 'TopCropButton'
    Invoke-ViewerInput invoke InspectorDetailsTab
    Assert-ViewerText 'HDR Headroom 来源'
    Assert-ViewerText 'DisplaySettingsExpander' -Absent
    Assert-ViewerText 'DisplayGamutClipToggle' -Absent
    Assert-ViewerText 'DisplayMouseWheelToggle' -Absent
    Invoke-ViewerInput invoke MoreButton
    Invoke-ViewerInput invoke SettingsNavigationItem --type Button
    Assert-ViewerText '按住鼠标右键或 Ctrl'
    Invoke-ViewerInput invoke MouseWheelBehaviorSelector
    Invoke-ViewerInput invoke '放大缩小' --type ListItem
    Invoke-ViewerInput invoke PART_BackButton
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'CTRL+1'
    Assert-ViewerText '缩放: 100%'
    Invoke-ViewerInput touch '图片查看区' --gesture stretch --distance 180 --duration-ms 450
    Assert-ViewerText '缩放: 100%' -Absent
    Invoke-ViewerInput touch '图片查看区' --gesture pinch --distance 180 --duration-ms 450
    Assert-ViewerText '缩放: 800%' -Absent
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'CTRL+1'
    Assert-ViewerText '缩放: 100%'
    Invoke-ViewerInput scroll '图片查看区' --wheel 1
    Assert-ViewerText '缩放: 106%'
    Invoke-ViewerInput scroll 'HDR Headroom 来源' --wheel -1
    Start-Sleep -Milliseconds 350
    Assert-ViewerText '缩放: 106%'
    Invoke-ViewerInput set-value ZoomSlider 325
    Assert-ViewerText '缩放: 325%'
    Invoke-ViewerInput invoke MoreButton
    Assert-ViewerText 'Button "设置"'
    Invoke-ViewerInput invoke SettingsNavigationItem --type Button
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
    Invoke-ViewerInput invoke PART_BackButton
    Assert-ViewerText '缩放: 325%'
    Invoke-ViewerInput touch '图片查看区' --gesture stretch --distance 180 --duration-ms 450
    Assert-ViewerText '缩放: 325%'
    # Use the physical G key. Sending the uppercase character adds Shift.
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'vk=0x47'
    Assert-ViewerText 'HDR 显示模式 · SDR'
    Assert-ViewerText 'HDR Headroom 来源' -Absent
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'vk=0x47'
    Assert-ViewerText 'Alternate Image'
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
    Assert-ViewerText 'CopyPathMenuItem MenuItem "复制为路径"'
    Assert-ViewerText 'ShowInExplorerMenuItem MenuItem "在文件资源管理器中显示"'
    Assert-ViewerText 'FileInfoMenuItem MenuItem "文件信息"'
    Invoke-ViewerInput send-keys --via send-input 'ESC'
    Assert-ViewerText '复制为路径' -Absent
    Invoke-ViewerInput invoke FilmstripItem2
    Assert-ViewerText 'FolderPositionText Text "2 / 2"'
    Assert-ViewerText 'Alternate Image'
    Assert-ViewerText '关闭侧栏'
    Invoke-ViewerInput invoke HdrPreviewModeSelector
    Invoke-ViewerInput invoke 'Adaptive' --type ListItem
    Assert-ViewerText 'Adaptive'
    # Repeat on a gain map after changing mode, then exercise the mouse route.
    Invoke-ViewerInput click '图片查看区'
    Start-Sleep -Milliseconds 300
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'SHIFT+F10'
    Assert-ViewerText '复制为路径'
    Assert-ViewerText '在文件资源管理器中显示'
    Invoke-ViewerInput send-keys --via send-input 'ESC'
    Assert-ViewerText '复制为路径' -Absent
    Invoke-ViewerInput click '图片查看区' --right
    Assert-ViewerText 'CopyPathMenuItem MenuItem "复制为路径"'
    Assert-ViewerText 'FileInfoMenuItem MenuItem "文件信息"'
    Invoke-ViewerInput send-keys --via send-input 'ESC'
    Assert-ViewerText '复制为路径' -Absent
    Invoke-ViewerInput invoke SingleLayerHdrSaveAsButton
    Assert-ViewerText 'Window "另存为 HDR"'
    Assert-ViewerText 'PrimaryButton Button "继续"'
    Assert-ViewerText 'ExportModeSelector ComboBox "导出模式"'
    Assert-ViewerText 'ExportTransferSelector ComboBox "单层 HDR 曲线"'
    Assert-ViewerText 'ExportHlgPeakBox' -Absent
    Assert-ViewerText 'ExportAutoGainWeight CheckBox "自动计算 Gain-map 重建强度" [on]'
    Assert-ViewerText '匹配当前预览'
    Assert-ViewerText 'ExportGainWeightBox' -Absent
    Invoke-ViewerInput invoke ExportAutoGainWeight
    Assert-ViewerText 'ExportGainWeightBox Spinner'
    Invoke-ViewerInput set-value ExportGainWeightBox 37.5
    Assert-ViewerText '最大100" value="37.5"'
    Invoke-ViewerInput invoke ExportTransferSelector
    Start-Sleep -Milliseconds 250
    Invoke-ViewerInput invoke 'HLG' --type ListItem
    Assert-ViewerText 'ExportHlgPeakBox Spinner "HLG 目标峰值"'
    Invoke-ViewerInput set-value ExportHlgPeakBox 725
    Assert-ViewerText '最大1000" value="725"'
    Invoke-ViewerInput invoke ExportModeSelector
    Start-Sleep -Milliseconds 250
    Invoke-ViewerInput invoke '转为 Gain Map HDR' --type ListItem
    Assert-ViewerText 'ExportGainMapMode ComboBox "Ultra HDR Gain-map"'
    Assert-ViewerText 'ExportAutoGainWeight' -Absent
    Assert-ViewerText 'ExportGainWeightBox' -Absent
    Assert-ViewerText 'ExportHlgPeakBox' -Absent
    Assert-ViewerText 'ExportBaseGamutSelector ComboBox "Ultra HDR SDR base 色域"'
    Invoke-ViewerInput invoke ExportGainMapMode
    Start-Sleep -Milliseconds 250
    Invoke-ViewerInput invoke 'RGB Gain-map' --type ListItem
    foreach ($mode in 'Gain-map 保真另存为','原文件副本','SDR 预览','单层 HDR') {
        Invoke-ViewerInput invoke ExportModeSelector
        Start-Sleep -Milliseconds 250
        Invoke-ViewerInput invoke $mode --type ListItem
        Assert-ViewerText 'ExportGainMapMode' -Absent
        if ($mode -ne '单层 HDR') { Assert-ViewerText 'ExportTransferSelector' -Absent }
    }
    Assert-ViewerText 'ExportHlgPeakBox Spinner "HLG 目标峰值"'
    Assert-ViewerText '最大1000" value="725"'
    Assert-ViewerText '最大100" value="37.5"'
    Invoke-ViewerInput invoke ExportAutoGainWeight
    Assert-ViewerText 'ExportGainWeightBox' -Absent
    Invoke-ViewerInput invoke ExportAutoGainWeight
    Assert-ViewerText '最大100" value="37.5"'
    Invoke-ViewerInput invoke CloseButton
    Assert-ViewerText 'Window "另存为 HDR"' -Absent
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'CTRL+S'
    Assert-ViewerText 'ExportTransferSelector'
    Assert-ViewerText 'ExportHlgPeakBox' -Absent
    Assert-ViewerText 'ExportAutoGainWeight CheckBox "自动计算 Gain-map 重建强度" [on]'
    Invoke-ViewerInput invoke CloseButton
    Assert-ViewerText 'Window "另存为 HDR"' -Absent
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
    Invoke-ViewerInput invoke MoreButton
    Assert-ViewerText 'Button "批量导出"'
    Assert-ViewerText 'Button "裁剪"'
    Invoke-ViewerInput invoke TopCropButton --type Button
    Assert-ViewerText 'ApplyCropButton'
    Assert-ViewerText 'CropExportModeSelector'
    Invoke-ViewerInput scroll-into-view CropExportModeSelector
    Invoke-ViewerInput invoke CropExportModeSelector
    Start-Sleep -Milliseconds 300
    Invoke-ViewerInput invoke 'Gain-map 保真裁剪' --type ListItem
    Assert-ViewerText '保留原映射参数和色彩配置'
    Assert-ViewerText 'ExportGainWeightBox' -Absent
    Invoke-ViewerInput invoke CancelCropButton
    Assert-ViewerText 'CropFrame' -Absent
    Invoke-ViewerInput click MoreButton
    Assert-ViewerText 'Button "切换侧栏"'
    Invoke-ViewerInput click TopInspectorToggleButton --type Button
    Assert-ViewerText 'InspectorSectionSelector'
    Invoke-ViewerInput invoke ExifExpander
    Assert-ViewerText 'ExifExpander Button "拍摄参数 (EXIF)" [expanded]'
    Assert-ViewerText '正在读取…' -Absent
    Invoke-ViewerInput invoke MoreButton
    Assert-ViewerText 'Button "设置"'
    Invoke-ViewerInput invoke SettingsNavigationItem --type Button
    Assert-ViewerText 'PreloadAdjacentImagesToggle Button "预加载相邻图片" [off]'
    Invoke-ViewerInput invoke PART_BackButton
    Assert-ViewerText 'MoreButton Button "更多选项"'
    Invoke-ViewerInput invoke MoreButton
    Assert-ViewerText 'Button "关于"'
    Invoke-ViewerInput invoke AboutNavigationItem --type Button
    Assert-ViewerText 'WeiboProfileLink'
    Invoke-ViewerInput send-keys --target 'WeiboProfileLink' --via send-input 'vk=0x1b'
    Assert-ViewerText 'MoreButton Button "更多选项"'
    Close-TestViewer

    # Closing the top-level HWND must dismiss the dialog before WinUI
    # destroys its XamlRoot. Neither button action should run on shutdown.
    foreach ($dialog in 'save','delete') {
        Start-TestViewer $pq
        Assert-ViewerText '16 bit · PQ'
        if ($dialog -eq 'save') {
            Invoke-ViewerInput invoke SingleLayerHdrSaveAsButton
            Assert-ViewerText 'PrimaryButton Button "继续"'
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
