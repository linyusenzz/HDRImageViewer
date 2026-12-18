#Requires -Version 7.3
# Compare the actual commands exposed by both title bars on a Chinese desktop.
param(
    [Parameter(Mandatory)][string]$Integration,
    [Parameter(Mandatory)][string]$Official,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe')
)
$ErrorActionPreference = 'Stop'
$reference = Get-Item -LiteralPath $Official
if ($reference.VersionInfo.FileVersion -ne '1.0.50.0') { throw 'Expected the 1.0.50.0 reference viewer.' }
if (Get-Process -Name HdrImageViewer -ErrorAction SilentlyContinue) { throw 'An official viewer is already running.' }
. (Join-Path $PSScriptRoot 'bench/ViewerUi.ps1')
. (Join-Path $PSScriptRoot 'bench/ViewerSize.ps1')

$root = New-Item -ItemType Directory -Path (Join-Path $PSScriptRoot ('target\layout-' + [guid]::NewGuid().ToString('N')))
$picture = Copy-Item -LiteralPath (Join-Path $Integration 'synthetic-hdr-pq-640x320.png') -Destination (Join-Path $root.FullName '日出 照片 20261218.png') -PassThru
$hash = (Get-FileHash -LiteralPath $picture.FullName).Hash
$process = $null
$old = $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR
$widths = 360,420,470,490,510,530,550,570,590,610,630,650,660,710,750,780,830,870,920,980,1040,1100,1200,1320
$baseline = @{}
$commands = [ordered]@{
    OpenImageButton = '打开图片'
    TopCropButton = '裁切'
    SingleLayerHdrSaveAsButton = '单层 HDR 另存为'
    TopInspectorToggleButton = '切换详情栏'
    ViewerToolsButton = '亮度分析'
}

function Set-LayoutSize([int]$Width, [int]$Height) {
    if (![ProbeSize]::Resize($process.MainWindowHandle, $Width, $Height)) { throw 'Failed to resize viewer' }
    Start-Sleep -Milliseconds 450
}

try {
    $env:HDRIV_SETTINGS_PATH = Join-Path $root.FullName 'official.json'
    $env:HDRIV_METADATA_CACHE_DIR = Join-Path $root.FullName 'metadata'
    $env:HDR_VIEWER_SETTINGS_DIR = Join-Path $root.FullName 'prefs'
    foreach ($build in 'official','rust') {
        $exe = if ($build -eq 'official') { $reference.FullName } else { (Get-Item -LiteralPath $Viewer).FullName }
        Start-TestViewer $picture.FullName
        Start-Sleep -Milliseconds 1650
        $process.Refresh()
        try {
            Invoke-ViewerInput hover ImageStatusText --dwell-time 880
            $info = winapp ui inspect -a $process.Id --depth 15 | Out-String -Width 900
            $info | Set-Content -LiteralPath (Join-Path $root.FullName "$build-status.txt")
            $info = $info -replace '\s+', ' '
            if ($LASTEXITCODE -or $info -notmatch 'FilmstripToggleButton Button "显示或隐藏缩略图 \(B\)" \[on\] \([^)]+\) \[disabled\]') {
                throw "Wrong single-image filmstrip toggle state in $build"
            }
            if (!$info.Contains('ToolTip "日出 照片 20261218.png↵SingleLayerHdr↵')) {
                throw "Missing image name or classification in $build status tooltip"
            }
            Write-Output "Verified $build filmstrip toggle and image status tooltip"
        } finally {
            Invoke-ViewerInput hover OpenImageButton --dwell-time 50
        }
        $dpi = [ProbeSize]::GetDpiForWindow($process.MainWindowHandle)
        foreach ($width in $widths) {
            $height = if ($width -eq 360) { 255 } else { 570 }
            Set-LayoutSize $width $height
            $tree = winapp ui inspect -a $process.Id --depth 8 | Out-String -Width 500
            $tree | Set-Content -LiteralPath (Join-Path $root.FullName "$build-$width.txt")
            $tree = $tree -replace '\s+', ' '
            if ($LASTEXITCODE -or $tree -notmatch 'Window ".+?" \(-?\d+,-?\d+ (\d+)x(\d+)\)') { throw 'Missing window bounds' }
            $size = "$($Matches[1])x$($Matches[2])"
            if ($width -eq 360 -and $size -ne "$([math]::Ceiling(420*$dpi/96))x$([math]::Ceiling(320*$dpi/96))") {
                throw "Wrong minimum size for $build at DPI $dpi - $size"
            }
            if ($tree -notmatch '\bMoreButton Button "更多选项" \(-?\d+,-?\d+ (\d+)x(\d+)\)' -or
                [int]$Matches[1] -lt 32*$dpi/96 -or $tree -notmatch 'ViewerFileName Text ".+?" \(-?\d+,-?\d+ \d+x\d+\)') {
                throw "Missing menu or filename at $build $width"
            }
            $visible = foreach ($id in $commands.Keys) {
                if ($tree -match "\b$id Button ") {
                    $bounds = '\b' + $id + ' Button "' + [regex]::Escape($commands[$id]) + '" (?:\[[^\]]+\] )*\(-?\d+,-?\d+ (\d+)x(\d+)\)'
                    if ($tree -notmatch $bounds -or [int]$Matches[1] -lt 32*$dpi/96 -or [int]$Matches[2] -lt 32*$dpi/96) {
                        throw "$id clipped, offscreen or mislabelled at $build $width"
                    }
                    $id
                }
            }
            $row = "$size $($visible -join ',')"
            if ($build -eq 'official') {
                $baseline[$width] = $row
            } elseif ($row -ne $baseline[$width]) {
                throw "Title bar at $width - expected '$($baseline[$width])' got '$row'"
            } else {
                Write-Output "Verified $width DIP - $row"
            }
        }
        if ($build -eq 'official') { Close-TestViewer }
    }
    foreach ($width in 360,480,565) {
        Set-LayoutSize $width 255
        Invoke-ViewerInput click MoreButton
        Assert-ViewerText 'MoreButton Button "减少应用栏"'
        Assert-ViewerText 'Button "裁切"'
        Invoke-ViewerInput click TopCropButton --type Button
        Assert-ViewerText 'CropTopLeftThumb'
        Assert-ViewerText 'CropBottomRightThumb'
        Assert-ViewerText 'ApplyCropButton Button "完成"'
        Invoke-ViewerInput click CancelCropButton
        Assert-ViewerText 'CropFrame' -Absent
        Start-Sleep -Milliseconds 650
    }
    Close-TestViewer
    if ((Get-FileHash -LiteralPath $picture.FullName).Hash -ne $hash) { throw 'Source changed' }
    Write-Output "Verified source hash and repeated pointer input. Layout records in $root"
} finally {
    $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR = $old
    Close-TestViewer
}
