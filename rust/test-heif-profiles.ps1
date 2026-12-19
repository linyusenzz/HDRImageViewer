#Requires -Version 7.3
# Check the actual diagnostics after navigating through ICC-only files.
param([string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe'))
$ErrorActionPreference = 'Stop'
$exe = (Get-Item -LiteralPath $Viewer).FullName
if (Get-Process -Name HdrImageViewer,hdr-image-viewer -ErrorAction SilentlyContinue) {
    throw 'Close existing viewers before the test.'
}
. (Join-Path $PSScriptRoot 'bench/ViewerUi.ps1')
$root = (New-Item -ItemType Directory -Path (Join-Path $PSScriptRoot ('target\profiles-' + [guid]::NewGuid().ToString('N')))).FullName
$files = New-Item -ItemType Directory -Path (Join-Path $root 'gallery')
& python -X utf8 (Join-Path $PSScriptRoot 'bench/heif-profiles.py') $root
if ($LASTEXITCODE) { throw 'Generating HEIF profiles failed.' }
$names = 'bt2020.avif','bt2020.heic','p3.avif','p3.heic'
foreach ($name in $names) { Copy-Item -LiteralPath (Join-Path $root $name) -Destination $files.FullName }
$old = $env:HDR_VIEWER_SETTINGS_DIR
$process = $null
try {
    $env:HDR_VIEWER_SETTINGS_DIR = Join-Path $root 'settings'
    Start-TestViewer (Join-Path $files $names[0])
    Assert-ViewerText '384 × 96'
    Invoke-ViewerInput invoke DiagnosticsExpander
    $previousIndex = $null
    foreach ($i in 0,1,2,3,2,1,0) {
        if ($null -ne $previousIndex) {
            $button = if ($i -gt $previousIndex) { 'NextImageButton' } else { 'PreviousImageButton' }
            Invoke-ViewerInput invoke $button
        }
        $previousIndex = $i
        $gamut = if ($i -lt 2) { 'BT.2020' } else { 'Display P3' }
        Assert-ViewerText "ViewerFileName Text ""$($names[$i])"""
        Assert-ViewerText "FolderPositionText Text ""$($i + 1) / 4"""
        Assert-ViewerText "$gamut / SDR (ICC)"
    }
} finally {
    $env:HDR_VIEWER_SETTINGS_DIR = $old
    Close-TestViewer
}
