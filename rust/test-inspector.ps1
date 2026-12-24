#Requires -Version 7.3
# Exercise actual decoder metadata, the manual HDR controls and neighbour cache.
param(
    [Parameter(Mandatory)][string]$Integration,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe'),
    [string]$Official,
    [switch]$LargeCanvas
)
$ErrorActionPreference = 'Stop'
if ($LargeCanvas -and !$Official) { throw '-LargeCanvas needs -Official for the 4K comparison' }
. (Join-Path $PSScriptRoot 'bench/ViewerUi.ps1')
. (Join-Path $PSScriptRoot 'bench/ViewerSize.ps1')
$root = New-Item -ItemType Directory -Path (Join-Path $PSScriptRoot ('target\inspector-' + [guid]::NewGuid().ToString('N')))
$folder = New-Item -ItemType Directory -Path (Join-Path $root 'images')
$files = @('synthetic-hdr-pq-640x320.png','codecs/ultrahdr-Monochrome.jpg','codecs/gainmap-Rgb.heic',
    'codecs/codec-Hlg.avif','codecs/codec-Pq.jxl','codecs/codec-Pq.exr','codecs/alternate-base.jpg')
$paths = foreach ($file in $files) {
    $dest = Join-Path $folder ("$($files.IndexOf($file))-" + [IO.Path]::GetFileName($file))
    Copy-Item -LiteralPath (Join-Path $Integration $file) -Destination $dest
    $dest
}
# Little-endian IFD0, orientation 6. The marker shifts the location of the second JPEG.
$jpeg = [IO.File]::ReadAllBytes($paths[1])
$exif = [byte[]](255,225,0,34,69,120,105,102,0,0,73,73,42,0,8,0,0,0,1,0,18,1,3,0,1,0,0,0,6,0,0,0,0,0,0,0)
$jpeg = [byte[]]($jpeg[0..1] + $exif + $jpeg[2..($jpeg.Length-1)])
[IO.File]::WriteAllBytes($paths[1],$jpeg)
$hashes = (Get-FileHash -LiteralPath $paths).Hash
$old = $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR
$process = $null
$baseline = @{}
$probes = @{}
function Compare-Pixel([int]$X,[int]$Y,[string]$Image) {
    $readout = (winapp ui inspect -a $process.Id --depth 17 | Out-String -Width 500) -replace '\s+',''
    if ($readout -notmatch 'PixelSampleTextText"预览\((\d+),(\d+)\)·([\d.]+)nits') { throw "No sample at $x,$y" }
    $xy = "$($Matches[1]),$($Matches[2])"
    $nits = [double]$Matches[3]
    $key = "$image@$x,$y"
    if ($build -eq 'official') {
        $probes[$key] = @{ XY = $xy; Nits = $nits }
    } else {
        if ($probes[$key].XY -ne $xy) { throw "Source pixel $key expected $($probes[$key].XY), got $xy" }
        $delta = [math]::Round($nits - $probes[$key].Nits,2)
        Write-Output "Verified $key source pixel $xy, $nits nits (delta $delta)"
    }
}

function Compare-Stats([string]$Width,[int]$Minimum = 1) {
    $deadline = [datetime]::UtcNow.AddSeconds(5)
    do {
        $text = (winapp ui inspect -a $process.Id --depth 16 | Out-String -Width 500) -replace '\s+',''
        if ($text -match 'AverageLuminanceTextText"([\d.]+)nits".*PeakLuminanceTextText"([\d.]+)nits".*AnalysisSummaryText"已分析([0-9,]+)个预览像素') {
            $stats = [pscustomobject]@{ Mean = [double]$Matches[1]; Peak = [double]$Matches[2]; Pixels = [int]($Matches[3] -replace ',','') }
            if ($stats.Pixels -ge $Minimum) { break }
        }
        if ([datetime]::UtcNow -ge $deadline) { throw "Missing $build analysis at $width" }
        Start-Sleep -Milliseconds 250
    } while ($true)
    if ($build -eq 'official') {
        $baseline[$width] = $stats
    } else {
        $reference = $baseline[$width]
        if ($stats.Pixels -ne $reference.Pixels) {
            throw "Visible pixels at $width - expected $($reference.Pixels), got $($stats.Pixels)"
        }
        $mean = [math]::Round($stats.Mean-$reference.Mean,1)
        $peak = [math]::Round($stats.Peak-$reference.Peak,1)
        Write-Output "Verified $width - $($stats.Pixels) pixels, mean $($stats.Mean) nits (delta $mean), peak $($stats.Peak) nits (delta $peak)"
    }
}

# Optional 4K desktop case. At 150% scale this exercises a second readback
# band and requires live 1x1 sampling after the full analysis has completed.
function Compare-LargeAnalysis {
    $oldDpi = [ProbeSize]::SetThreadDpiAwarenessContext([IntPtr](-4))
    try {
        if (![ProbeSize]::SetWindowPos($process.MainWindowHandle,[IntPtr]::Zero,16,14,3650,2030,0x14)) {
            throw 'Failed to size the large viewer window'
        }
    } finally {
        [void][ProbeSize]::SetThreadDpiAwarenessContext($oldDpi)
    }
    Start-Sleep -Milliseconds 500
    Invoke-ViewerInput invoke InspectorAnalysisTab
    Compare-Stats '3650x2030 px' 4194305
    foreach ($point in @(@(860,700),@(1550,1100),@(1988,1500),@(2400,1620))) {
        $x,$y = $point
        Invoke-ViewerInput hover --at "$x,$y" --dwell-time 180
        Compare-Pixel $x $y 'large'
    }
    Invoke-ViewerInput invoke InspectorDetailsTab
}

function Compare-PixelSamples {
    # Use identical physical positions. Moving the window between samples
    # changes subpixel rounding at fractional display scales.
    $hwnd = $process.MainWindowHandle
    $oldDpi = [ProbeSize]::SetThreadDpiAwarenessContext([IntPtr](-4))
    try {
        if (![ProbeSize]::SetWindowPos($hwnd,[IntPtr]::Zero,116,110,0,0,0x15)) { throw 'Failed to position viewer' }
    } finally {
        [void][ProbeSize]::SetThreadDpiAwarenessContext($oldDpi)
    }
    Invoke-ViewerInput invoke InspectorAnalysisTab
    foreach ($image in 0,1) {
        if ($image) { Invoke-ViewerInput invoke NextImageButton }
        Confirm-Details @([IO.Path]::GetFileName($paths[$image]),'AnalysisSummary Text "已分析')
        $tree = winapp ui inspect -a $process.Id --depth 4 | Out-String -Width 500
        if ($tree -notmatch '(?s)Window .*?\((\d+),(\d+)\s+(\d+)x(\d+)\)') { throw 'Missing window bounds' }
        $left,$top,$width,$height = [int]$Matches[1],[int]$Matches[2],[int]$Matches[3],[int]$Matches[4]
        foreach ($point in @(@(0.30,0.42),@(0.39,0.58),@(0.312,0.498),@(0.05,0.11))) {
            $x = $left + [int]($point[0]*$width)
            $y = $top + [int]($point[1]*$height)
            Invoke-ViewerInput hover --at "$x,$y" --dwell-time 160
            if ($point[0] -eq 0.05) {
                Confirm-Details @('PixelSampleText Text "鼠标不在有效图片区域内"') @('线性 scRGB')
                continue
            }
            Compare-Pixel $x $y $image
        }
    }
    Invoke-ViewerInput invoke PreviousImageButton
    Invoke-ViewerInput invoke InspectorDetailsTab
    Confirm-Details @('0-synthetic-hdr-pq-640x320.png','DiagnosticsExpander')
}

function Compare-EmptyAnalysis {
    Start-TestViewer
    Confirm-Details @('未打开图片','InspectorSectionSelector')
    Invoke-ViewerInput invoke InspectorAnalysisTab
    if ($build -eq 'rust') {
        Confirm-Details @('HistogramEmptyText','打开图片后可查看亮度和色域','AnalysisOpenButton') @('ComparisonToggle','RefreshAnalysisButton')
        Invoke-ViewerInput invoke InspectorGamutTab
        Confirm-Details @('GamutSummaryText','AnalysisOpenButton') @('RefreshGamutButton','ChromaticityCanvas')
        Close-TestViewer
        return
    }
    Confirm-Details @('ViewerToolsPanel','LuminanceHistogram','HistogramEmptyText','+2','+4',
        'AnalysisSummary Text "画面尚未准备好，请重试。"','PixelSampleText Text "刷新后，将指针移到图片上"') @('已分析')
    Invoke-ViewerInput invoke ComparisonToggle
    Confirm-Details @('当前图片使用普通预览，HDR 工具不可用。','ComparisonToggle Button "HDR SDR 分屏" [off]') @('ComparisonSlider')
    Invoke-ViewerInput invoke InspectorGamutTab
    Confirm-Details @('GamutToolsPanel','GamutSubtitleText','GamutDarkFilter','GamutNonPhysicalToggle',
        'ChromaticityCanvas','Text "D65"','Text "0.8"','SrgbBoundaryToggle','P3BoundaryToggle','Bt2020BoundaryToggle',
        'GamutSummaryText Text "画面尚未准备好，请重试。"','ChromaticitySampleText','ChromaticityGamutText','GamutAboutButton') @('可实现色度')
    Invoke-ViewerInput invoke InspectorDetailsTab
    Close-TestViewer
}

function Compare-DetailGroups {
    # Switch tabs with different combinations so a single shared flag cannot pass.
    $file = 'FileExpander Button "文件"'
    $hdr = 'HdrInfoExpander Button "HDR 信息"'
    $display = 'DisplayModeExpander Button "显示模式"'
    $initial = @("$file [expanded]", "$hdr [expanded]", "$display [expanded]", 'SdrWhiteOverrideToggle')
    Confirm-Details $initial
    Invoke-ViewerInput send-keys --target FileExpander --via send-input 'SPACE'
    Invoke-ViewerInput send-keys --target DisplayModeExpander --via send-input 'SPACE'
    $collapsed = @("$file [collapsed]", "$hdr [expanded]", "$display [collapsed]")
    Confirm-Details $collapsed
    Invoke-ViewerInput invoke InspectorAnalysisTab
    Confirm-Details @('AnalysisSummary')
    Invoke-ViewerInput invoke InspectorDetailsTab
    Confirm-Details $collapsed

    Invoke-ViewerInput send-keys --target HdrInfoExpander --via send-input 'SPACE'
    Invoke-ViewerInput send-keys --target FileExpander --via send-input 'SPACE'
    Invoke-ViewerInput send-keys --target DisplayModeExpander --via send-input 'SPACE'
    $hdrOnly = @("$file [expanded]", "$hdr [collapsed]", "$display [expanded]", 'SdrWhiteOverrideToggle')
    Confirm-Details $hdrOnly
    Invoke-ViewerInput invoke InspectorGamutTab
    Confirm-Details @('GamutSummaryText')
    Invoke-ViewerInput invoke InspectorDetailsTab
    Confirm-Details $hdrOnly
    Invoke-ViewerInput send-keys --target HdrInfoExpander --via send-input 'SPACE'
    Confirm-Details $initial
}

function Compare-SliderSteps {
    # WinApp's text dump omits slider values. Read the live RangeValue after
    # each key rather than relying on toolkit-reported SmallChange metadata.
    Add-Type -AssemblyName UIAutomationClient
    $window = [Windows.Automation.AutomationElement]::FromHandle($process.MainWindowHandle)
    foreach ($id in 'ZoomSlider','SdrWhiteSlider','HdrGainSlider') {
        $start = @{ ZoomSlider = 100; SdrWhiteSlider = 203; HdrGainSlider = 1000 }[$id]
        $step = if ($id -eq 'SdrWhiteSlider') { 1 } else { 10 }
        Invoke-ViewerInput set-value $id $start
        $condition = [Windows.Automation.PropertyCondition]::new(
            [Windows.Automation.AutomationElement]::AutomationIdProperty, $id)
        foreach ($key in 'initial','RIGHT','LEFT','UP','DOWN') {
            if ($key -ne 'initial') {
                Invoke-ViewerInput send-keys --target $id --via send-input $key
            }
            $expected = if ($key -in 'RIGHT','UP') { $start + $step } else { $start }
            $deadline = [datetime]::UtcNow.AddSeconds(3)
            do {
                Start-Sleep -Milliseconds 80
                $slider = $window.FindFirst([Windows.Automation.TreeScope]::Descendants, $condition)
                $value = $slider.GetCurrentPattern([Windows.Automation.RangeValuePattern]::Pattern).Current.Value
                if ([math]::Abs($value - $expected) -lt 0.001) { break }
                if ([datetime]::UtcNow -ge $deadline) { throw "$build $id $key expected $expected, got $value" }
            } while ($true)
        }
        Write-Output "Verified $build $id horizontal and vertical arrow step $step"
    }
}

function Compare-FitAnalysis {
    Invoke-ViewerInput invoke InspectorAnalysisTab
    foreach ($width in 1024,1026,1028,1030,1032,1034,1036,1038,1040,1042,1044,1046) {
        if (![ProbeSize]::Resize($process.MainWindowHandle,$width,912)) { throw 'Failed to resize viewer' }
        Start-Sleep -Milliseconds 900
        Compare-Stats "$width DIP"
    }
    Invoke-ViewerInput invoke InspectorDetailsTab
}

function Confirm-Details([string[]]$Expected, [string[]]$Absent) {
    $deadline = [datetime]::UtcNow.AddSeconds(8)
    do {
        Start-Sleep -Milliseconds 250
        if ($process.HasExited) { throw "Viewer exited with $($process.ExitCode)" }
        $tree = winapp ui inspect -a $process.Id --depth 17 | Out-String -Width 500
        $text = $tree -replace '\s+', ''
        $missing = @($Expected | Where-Object { !$text.Contains(($_ -replace '\s+','')) })
        $stale = @($Absent | Where-Object { $_ -and $text.Contains(($_ -replace '\s+','')) })
        if (!$LASTEXITCODE -and !$missing -and !$stale) {
            $script:lastDetails = $text
            Write-Output "Verified $build - $($Expected -join ', ')"
            return
        }
    } while ([datetime]::UtcNow -lt $deadline)
    throw "Missing '$missing' or stale '$stale'. $tree"
}
try {
    $env:HDRIV_SETTINGS_PATH = Join-Path $root 'official.json'
    $env:HDRIV_METADATA_CACHE_DIR = Join-Path $root 'metadata'
    $env:HDR_VIEWER_SETTINGS_DIR = Join-Path $root 'prefs'
    if ($Official) {
        $release = Get-Item -LiteralPath $Official
        if ($release.VersionInfo.FileVersion -ne '1.0.50.0' -or (Get-Process -Name HdrImageViewer -ErrorAction SilentlyContinue)) {
            throw 'Expected 1.0.50.0 with no other official viewer running.'
        }
    }
    foreach ($build in 'official','rust') {
        if ($build -eq 'official' -and !$Official) { continue }
        $exe = if ($build -eq 'official') { $release.FullName } else { (Get-Item -LiteralPath $Viewer).FullName }
        Compare-EmptyAnalysis
        Start-TestViewer $paths[0]
        Confirm-Details @('0-synthetic-hdr-pq-640x320.png','PQ (PNG cICP)','BT.2020','SdrWhiteOverrideToggle','绝对 203 nits','DiagnosticsExpander')
        $process.Refresh()
        if (![ProbeSize]::Resize($process.MainWindowHandle,1030,912)) { throw 'Failed to resize viewer' }
        Start-Sleep -Milliseconds 500
        Compare-DetailGroups
        if ($Official) {
            Compare-PixelSamples
            Compare-FitAnalysis
            if ($LargeCanvas) { Compare-LargeAnalysis }
            if (![ProbeSize]::Resize($process.MainWindowHandle,1030,912)) { throw 'Failed to restore viewer size' }
            Start-Sleep -Milliseconds 500
        }
        Invoke-ViewerInput invoke DiagnosticsExpander
        Confirm-Details @('路径','支持','信号','位置','元数据','容器','动态','视频HDR','RenderStatusTextBox','渲染状态')
        if ($lastDetails -notmatch 'HdrPreviewModeSelector.*SdrWhiteOverrideToggle.*HdrHeadroomModeSelector.*DiagnosticsExpander') {
            throw 'Wrong control order in inspector'
        }
        Invoke-ViewerInput invoke SdrWhiteOverrideToggle
        Confirm-Details @('SdrWhiteSlider','203 nits')
        Invoke-ViewerInput invoke HdrHeadroomModeSelector
        Start-Sleep -Milliseconds 300
        Invoke-ViewerInput invoke '手动覆盖' --type ListItem
        Confirm-Details @('HdrGainSlider','HdrGainValueText','档)','ResetHdrGainToDisplayPeakButton')
        Compare-SliderSteps
        Invoke-ViewerInput invoke ResetHdrGainToDisplayPeakButton
        Invoke-ViewerInput invoke SdrWhiteOverrideToggle
        Confirm-Details @('绝对 203 nits','HdrGainSlider') @('SdrWhiteSlider')
        Invoke-ViewerInput invoke InspectorAnalysisTab
        Confirm-Details @('LuminanceHistogram','RGB 直方图，左侧 SDR，右侧 HDR 高光','AverageLuminanceText','PeakLuminanceText',
            'SDR 白点','+2','+4','AnalysisSummary Text "已分析','ResetViewerToolsButton','AnalysisAboutValuesButton')
        Invoke-ViewerInput click AnalysisAboutValuesButton
        Confirm-Details @('AnalysisAboutValuesText','RGB 曲线来自显示映射后的 scRGB') @('亮度与 RGB 直方图','亮度 (0–10,000 尼特)')
        Invoke-ViewerInput send-keys --via send-input 'ESC'
        Confirm-Details @('LuminanceHistogram','AverageLuminanceText','PeakLuminanceText','AnalysisSummary') @('AnalysisAboutValuesText')
        Invoke-ViewerInput invoke LuminanceHeatmapToggle
        Confirm-Details @('LuminanceHeatmapToggle Button "亮度热图" [on]','预览亮度（尼特）','1,000–<2,000')
        Invoke-ViewerInput invoke ComparisonToggle
        Confirm-Details @('ComparisonSlider','分屏对比时暂停亮度热图。') @('预览亮度（尼特）')
        Invoke-ViewerInput set-value ComparisonSlider 31
        Confirm-Details @('SDR 31% · HDR 69%')
        Invoke-ViewerInput invoke ComparisonToggle
        Confirm-Details @('预览亮度（尼特）') @('ComparisonSlider','分屏对比时暂停亮度热图。')
        Invoke-ViewerInput invoke ComparisonToggle
        Confirm-Details @('ComparisonSlider','SDR 31% · HDR 69%')
        if ($build -eq 'rust') {
            Invoke-ViewerInput send-keys --target ComparisonSlider --via send-input 'RIGHT'
            Confirm-Details @('0-synthetic-hdr-pq-640x320.png','SDR 32% · HDR 68%','ComparisonDivider')
            Invoke-ViewerInput click ComparisonDivider --double
            Confirm-Details @('SDR 50% · HDR 50%')
            Invoke-ViewerInput set-value ComparisonSlider 31
            Confirm-Details @('SDR 31% · HDR 69%')
            Invoke-ViewerInput drag ComparisonDivider '图片查看区' --hold-ms 150 --dwell-ms 120
            Confirm-Details @('SDR 50% · HDR 50%')
            Invoke-ViewerInput set-value ComparisonSlider 31
            Confirm-Details @('SDR 31% · HDR 69%')
        }
        Invoke-ViewerInput invoke ComparisonToggle
        Confirm-Details @('预览亮度（尼特）') @('ComparisonSlider')
        Invoke-ViewerInput invoke ResetViewerToolsButton
        Confirm-Details @('LuminanceHeatmapToggle Button "亮度热图" [off]') @('ComparisonDivider')
        Invoke-ViewerInput invoke ComparisonToggle
        Confirm-Details @('ComparisonSlider','SDR 50% · HDR 50%')
        Invoke-ViewerInput invoke ComparisonToggle
        Confirm-Details @('AnalysisSummary') @('ComparisonSlider')
        Invoke-ViewerInput invoke InspectorGamutTab
        Confirm-Details @('CIE 1931 xy','Text "D65"','Text "0.8"','SrgbBoundaryToggle','P3BoundaryToggle','Bt2020BoundaryToggle','GamutSummaryText','GamutAboutButton')
        Invoke-ViewerInput invoke GamutAboutButton
        $about = @('GamutAboutDescriptionText','点云表示当前可见区域','GamutAboutDataSourceText','CC BY-SA 4.0','CIE 数据与来源')
        if ($build -eq 'rust') { $about += '每 1 nm 换算' }
        Confirm-Details $about
        Invoke-ViewerInput send-keys --via send-input 'ESC'
        Confirm-Details @('GamutSummaryText') @('CC BY-SA 4.0')
        Invoke-ViewerInput invoke InspectorDetailsTab
        Confirm-Details @('DiagnosticsExpander','RenderStatusTextBox')
        if ($build -eq 'official') { Close-TestViewer }
    }
    Confirm-Details @('PNG cICP 9/16/0/1','D3D11 · FP16 scRGB')
    Invoke-ViewerInput invoke NextImageButton
    Confirm-Details @('EXIF orientation 6','ISO 21496-1','Adobe XMP','JPEG @','log₂ max','320 × 640','自动 203 nits') @('PNG cICP')
    if ($lastDetails -notmatch 'JPEG@(\d+)·(\d+)B') { throw 'Missing JPEG byte range' }
    $start = [int]$Matches[1]
    $end = $start + [int]$Matches[2] - 1
    if ($jpeg[$start] -ne 255 -or $jpeg[$start+1] -ne 216 -or $jpeg[$end-1] -ne 255 -or $jpeg[$end] -ne 217) {
        throw 'Reported offset and length do not delimit the secondary image'
    }
    Write-Output "Verified embedded JPEG from byte $start to $end"
    # Preserve the overlay across two gain-map images, even while Details is open.
    Invoke-ViewerInput invoke InspectorGamutTab
    Confirm-Details @('GamutComparisonToggle','可实现色度')
    Invoke-ViewerInput invoke GamutComparisonToggle
    Confirm-Details @('GamutOverlayImage','SDR: 可实现色度','HDR: 可实现色度')
    Invoke-ViewerInput invoke InspectorDetailsTab
    Confirm-Details @('JPEG @')
    Invoke-ViewerInput invoke NextImageButton
    Confirm-Details @('pitm 1','tmap 2','Gain Map 3','nclx 12/13/6/1','ISO 21496-1') @('JPEG @','EXIF orientation')
    Invoke-ViewerInput invoke InspectorGamutTab
    Confirm-Details @('GamutOverlayImage','SDR: 可实现色度','HDR: 可实现色度')
    Invoke-ViewerInput invoke InspectorDetailsTab
    Confirm-Details @('tmap 2')
    # Visiting an image without a gain map clears the overlay in the hidden tab.
    Invoke-ViewerInput invoke NextImageButton
    Confirm-Details @('HLG (nclx)','10 bit','nclx 9/18/9/1') @('tmap 2','ISO 21496-1','log₂ max')
    Invoke-ViewerInput invoke PreviousImageButton
    Confirm-Details @('tmap 2','Gain Map 3')
    Invoke-ViewerInput invoke InspectorGamutTab
    Confirm-Details @('ChromaticitySampleText','可实现色度') @('GamutOverlayImage','SDR: 可实现色度')
    Invoke-ViewerInput invoke InspectorDetailsTab
    Confirm-Details @('tmap 2')
    Invoke-ViewerInput invoke NextImageButton
    Confirm-Details @('HLG (nclx)') @('tmap 2')
    Invoke-ViewerInput invoke NextImageButton
    Confirm-Details @('libjxl','IntensityTarget 10000','BT.2020') @('nclx','HLG (nclx)')
    Invoke-ViewerInput invoke NextImageButton
    Confirm-Details @('OpenEXR','参考白 80 nits') @('IntensityTarget')
    Invoke-ViewerInput invoke NextImageButton
    Confirm-Details @('WIC JPG → SDR','BT.709 / sRGB') @('tmap 2','HdrGainSlider','JPEG @','SdrWhiteOverrideToggle')
    Invoke-ViewerInput invoke PreviousImageButton
    Confirm-Details @('OpenEXR','参考白 80 nits','DiagnosticsExpander') @('WIC JPG')
    Invoke-ViewerInput send-keys --target DiagnosticsExpander --via send-input 'SPACE'
    Confirm-Details @('DiagnosticsExpander Button "诊断" [collapsed]') @('RenderStatusTextBox')
    Close-TestViewer
    if (Compare-Object $hashes (Get-FileHash -LiteralPath $paths).Hash) { throw 'Source image changed' }
    Write-Output 'Verified all inspector source hashes'
} finally {
    $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR = $old
    Close-TestViewer
}
