#Requires -Version 7.3
# Run on an interactive Chinese Windows desktop after build.ps1.
# File generation also verifies full-resolution readback and native crops.
param(
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe'),
    [string]$Toolchain = '1.100.1'
)
$ErrorActionPreference = 'Stop'
$null = Get-Command winapp -ErrorAction Stop
$exe = (Get-Item -LiteralPath $Viewer).FullName
. (Join-Path $PSScriptRoot 'bench/ViewerUi.ps1')
function Get-PanoramaAnalysisCount {
    $tree = winapp ui inspect -a $process.Id --depth 15 2>&1 | Out-String -Width 500
    if ($LASTEXITCODE -or $tree -notmatch 'AnalysisSummary Text "已分析 ([0-9,]+) 个预览像素') {
        throw "Missing panorama analysis result. $tree"
    }
    [int]($Matches[1] -replace ',', '')
}
$root = Join-Path $PSScriptRoot ('target\panorama-' + [guid]::NewGuid().ToString('N'))
$old = $env:HDR_VIEWER_SETTINGS_DIR, $env:HDR_VIEWER_PANORAMA_DIR
$process = $null
try {
    $env:HDR_VIEWER_PANORAMA_DIR = $root
    $env:HDR_VIEWER_SETTINGS_DIR = Join-Path $root 'prefs'
    & cargo "+$Toolchain" test --release --locked --manifest-path (Join-Path $PSScriptRoot 'Cargo.toml') renderer::strips::tests::panorama_files_and_native_preview -- --exact --ignored --nocapture
    if ($LASTEXITCODE -or !(Test-Path -LiteralPath $root -PathType Container)) { throw 'Panorama generation failed' }
    $files = Get-ChildItem -LiteralPath $root -File | Sort-Object Name
    if ($files.Count -ne 6) { throw 'Missing panorama fixtures' }
    $before = ($files | Get-FileHash).Hash
    Start-TestViewer $files[0].FullName
    for ($i=0; $i -lt $files.Count; $i++) {
        if ($i) { Invoke-ViewerInput invoke NextImageButton }
        Assert-ViewerText ('FolderPositionText Text "' + ($i+1) + ' / 6"')
        Assert-ViewerText ('ViewerFileName Text "' + $files[$i].Name + '"')
        Assert-ViewerText '20003 × 128'
        if ($i -eq 0) {
            Invoke-ViewerInput invoke InspectorAnalysisTab
            Assert-ViewerText 'AnalysisSummary Text "已分析'
            $fitPixels = Get-PanoramaAnalysisCount
            Invoke-ViewerInput hover '图片查看区'
            Assert-ViewerText 'PixelSampleText Text "预览 ('
            $sample = (winapp ui inspect -a $process.Id --depth 16 | Out-String -Width 500) -replace '\s+',''
            if ($sample -notmatch 'PixelSampleTextText"预览\((\d+),(\d+)\)' -or
                [math]::Abs([int]$Matches[1] - 10001) -gt [math]::Ceiling(20003 / [math]::Sqrt($fitPixels * 20003 / 128)) * 2 -or
                [int]$Matches[2] -ge 128) {
                throw "Expected source coordinates near the centre of the 20K panorama"
            }
            Write-Output "Verified panorama centre $($Matches[1]),$($Matches[2]) in source pixels"
        }
        Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'CTRL+1'
        Assert-ViewerText '缩放: 100%'
        if ($i -eq 0) {
            $fitLabel = $fitPixels.ToString('N0', [Globalization.CultureInfo]::InvariantCulture)
            Assert-ViewerText "已分析 $fitLabel 个预览像素" -Absent
            Assert-ViewerText 'AnalysisSummary Text "已分析'
            $actualPixels = Get-PanoramaAnalysisCount
            if ($fitPixels -le 0 -or $actualPixels -le $fitPixels -or $actualPixels % 128 -ne 0) {
                throw "Unexpected fit and actual analysis counts $fitPixels and $actualPixels"
            }
            Write-Output "Verified fit and actual analysis coverage $fitPixels and $actualPixels"
            Invoke-ViewerInput invoke InspectorGamutTab
            Assert-ViewerText '可实现色度'
            Invoke-ViewerInput invoke InspectorDetailsTab
            Assert-ViewerText 'OpenEXR'
        }
        if ($i -le 1) {
            Invoke-ViewerInput invoke TopCropButton
            Assert-ViewerText 'CropFrame'
            Invoke-ViewerInput invoke CropAll
            Assert-ViewerText 'CropSize Text "20003 × 128 px"'
            Invoke-ViewerInput invoke CancelCropButton
            Assert-ViewerText '缩放: 100%'
        }
        Invoke-ViewerInput invoke ZoomFitButton
        Assert-ViewerText '缩放: 100%' -Absent
    }
    Invoke-ViewerInput invoke PreviousImageButton
    Assert-ViewerText 'FolderPositionText Text "5 / 6"'
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'vk=0x24'
    Assert-ViewerText 'FolderPositionText Text "1 / 6"'
    Assert-ViewerText 'OpenEXR'
    Close-TestViewer
    if (Compare-Object $before ($files | Get-FileHash).Hash) { throw 'Input files changed' }
    Write-Output "Verified panorama input hashes. Samples in $root"
} finally {
    $env:HDR_VIEWER_SETTINGS_DIR, $env:HDR_VIEWER_PANORAMA_DIR = $old
    Close-TestViewer
}
