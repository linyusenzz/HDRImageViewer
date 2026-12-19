#Requires -Version 7.3
# Run on an interactive Windows desktop with HEVC, FFmpeg and winapp.
param(
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe'),
    [switch]$SdrDisplay,
    [switch]$SkipGpuTests
)
$ErrorActionPreference = 'Stop'
$null = Get-Command winapp,ffmpeg -ErrorAction Stop
$exe = (Get-Item -LiteralPath $Viewer).FullName
. (Join-Path $PSScriptRoot 'bench/ViewerUi.ps1')
$root = & (Join-Path $PSScriptRoot 'bench/New-HdrMotionSamples.ps1')
$pqVideo = Join-Path $root 'pq.mp4'
$still = Join-Path $root 'sdr709.jpg'
foreach ($rotated in @(
    @{ Tag = 'rotated180'; Degrees = 180 },
    @{ Tag = 'rotated270'; Degrees = 270 }
)) {
    & ffmpeg -nostdin -v error -n '-display_rotation:v:0' $rotated.Degrees -i $pqVideo -an -c copy (Join-Path $root "$($rotated.Tag).mov")
    if ($LASTEXITCODE) { throw "Cannot generate $($rotated.Degrees)-degree rotated test media in $root" }
    Copy-Item -LiteralPath $still -Destination (Join-Path $root "$($rotated.Tag).jpg")
}
$before = (Get-ChildItem -LiteralPath $root -File | Get-FileHash).Hash
$old = $env:HDR_VIEWER_VIDEO, $env:HDR_VIEWER_SETTINGS_DIR
$process = $null
try {
    $env:HDR_VIEWER_VIDEO = $root
    if (!$SkipGpuTests) {
        & cargo +1.100.1 test --release --locked --manifest-path (Join-Path $PSScriptRoot 'Cargo.toml') renderer::video -- --include-ignored --nocapture --test-threads=1
        if ($LASTEXITCODE) { throw 'Video readback or fallback test failed' }
    }
    $env:HDR_VIEWER_SETTINGS_DIR = (New-Item -ItemType Directory -Path (Join-Path $root 'prefs')).FullName
    $ini = Join-Path $env:HDR_VIEWER_SETTINGS_DIR 'viewer.ini'
    foreach ($tag in 'pq','hlg','color','embedded','upright','rotated180','rotated270','sdr709') {
        [IO.File]::WriteAllText($ini, 'language=zh-CN')
        Start-TestViewer (Join-Path $root "$tag.jpg")
        Assert-ViewerText 'CompanionVideoExpander'
        if (!$SdrDisplay) {
            Invoke-ViewerInput invoke DiagnosticsExpander
            Assert-ViewerText 'RenderStatusTextBox'
            $status = winapp ui get-value RenderStatusTextBox --type Edit -a $process.Id | Out-String
            if ($LASTEXITCODE -or $status -notmatch 'Display\s+HDR\s+·') { throw "Expected HDR output for $tag" }
            Invoke-ViewerInput invoke DiagnosticsExpander
        }
        if ($tag -eq 'embedded') { Assert-ViewerText 'Motion Photo · JPEG' }
        if ($tag -in 'upright','rotated180','rotated270') { Assert-ViewerText 'Apple Live Photo' }
        if ($tag -ne 'sdr709') {
            Assert-ViewerText '10 bit'
            Assert-ViewerText $(if ($tag -in 'hlg','embedded') { 'CICP 9/18/9' } else { 'CICP 9/16/9' })
        }
        Assert-ViewerText 'CompanionVideoOutput' -Absent
        Invoke-ViewerInput invoke LivePhotoButton
        $surface = if ($SdrDisplay -or $tag -eq 'sdr709') { 'BGRA8 SDR' } else { 'FP16 scRGB' }
        Assert-ViewerText "D3D11 · $surface"
        if ($tag -ne 'pq') { Invoke-ViewerInput invoke LivePhotoButton }
        Assert-ViewerText '播放动态照片'
        Assert-ViewerText 'CompanionVideoOutput' -Absent
        Close-TestViewer
    }
    $after = (Get-ChildItem -LiteralPath $root -File | Get-FileHash).Hash
    if (Compare-Object $before $after) { throw 'Source files changed' }
    Write-Output "Verified input hashes. Samples in $root"
} finally {
    $env:HDR_VIEWER_VIDEO, $env:HDR_VIEWER_SETTINGS_DIR = $old
    Close-TestViewer
}
