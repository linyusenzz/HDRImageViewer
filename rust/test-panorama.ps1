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
        Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'CTRL+1'
        Assert-ViewerText '缩放 100%'
        if ($i -le 1) {
            Invoke-ViewerInput invoke TopCropButton
            Assert-ViewerText 'CropFrame'
            Invoke-ViewerInput invoke CropAll
            Assert-ViewerText 'CropSize Text "20003 × 128 px"'
            Invoke-ViewerInput invoke CancelCropButton
            Assert-ViewerText '缩放 100%'
        }
        Invoke-ViewerInput invoke ZoomFitButton
        Assert-ViewerText '缩放 100%' -Absent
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
