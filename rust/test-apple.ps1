#Requires -Version 7.3
# Interactive zh-CN check of the public HEIC sample documented in PARITY.md.
param(
    [Parameter(Mandatory)][string]$Sample,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe')
)
$ErrorActionPreference = 'Stop'
$exe = (Get-Item -LiteralPath $Viewer).FullName
$source = Get-Item -LiteralPath $Sample
$hash = 'c690fa4ecc6ae71ee9a926de869a95835a5d41e764ccbc200647e2fb9d0800cc'
if ((Get-FileHash -LiteralPath $source.FullName).Hash -ne $hash) {
    throw 'Expected the specific hdr-sample.heic fixture documented in PARITY.md.'
}
. (Join-Path $PSScriptRoot 'bench/ViewerUi.ps1')
$old = $env:HDR_VIEWER_SETTINGS_DIR
$process = $null
try {
    $root = New-Item -ItemType Directory -Path (Join-Path $PSScriptRoot ('target\apple-' + [guid]::NewGuid().ToString('N')))
    $env:HDR_VIEWER_SETTINGS_DIR = Join-Path $root 'settings'
    $path = Join-Path $root 'photo.heic'
    Copy-Item -LiteralPath $source.FullName -Destination $path
    Start-TestViewer $path
    Assert-ViewerText 'HEIC HDR gain map'
    Assert-ViewerText '1512 × 850'
    Assert-ViewerText 'Display P3'
    Assert-ViewerText 'HDR 显示模式 · Adaptive'
    Assert-ViewerText '自动 203 nits'
    Invoke-ViewerInput invoke DiagnosticsExpander
    Assert-ViewerText '756 × 425'
    Assert-ViewerText 'Apple HDRGainMap 1× → 7.371721×'
    Assert-ViewerText 'Headroom 0 → 2.8820 EV'
    Assert-ViewerText 'log₂ max' -Absent
    foreach ($mode in 'SDR','Gain Map','Alternate Image','Adaptive') {
        Invoke-ViewerInput invoke HdrPreviewModeSelector
        Invoke-ViewerInput invoke $mode --type ListItem
        Assert-ViewerText "HDR 显示模式 · $mode"
        if ($mode -in 'Alternate Image','Adaptive') { Assert-ViewerText '自动 203 nits' }
    }
    Assert-ViewerText 'Apple HDRGainMap 1× → 7.371721×'
    Close-TestViewer
    if ((Get-FileHash -LiteralPath $path).Hash -ne $hash) { throw 'The sample changed.' }
} finally {
    $env:HDR_VIEWER_SETTINGS_DIR = $old
    Close-TestViewer
}
