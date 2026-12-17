#Requires -Version 7.3
# Run the locally built ZIP on a Windows desktop. No package registration.
param(
    [Parameter(Mandatory)][string]$Zip,
    [Parameter(Mandatory)][string]$Integration,
    [string]$Unpacked
)
$ErrorActionPreference = 'Stop'
$null = Get-Command winapp -ErrorAction Stop
. (Join-Path $PSScriptRoot 'bench/ViewerUi.ps1')
$originalSettings = $env:HDR_VIEWER_SETTINGS_DIR
$root = Join-Path $PSScriptRoot ('target\package-tests\' + [guid]::NewGuid().ToString('N'))
$layout = Join-Path $root 'ZIP 解压'
[IO.Compression.ZipFile]::ExtractToDirectory((Get-Item -LiteralPath $Zip).FullName, $layout)
$exe = Join-Path $layout 'hdr-image-viewer.exe'
$process = $null
try {
    $env:HDR_VIEWER_SETTINGS_DIR = Join-Path $root 'settings'
    foreach ($sample in @(
        @('codecs\codec-Pq.avif','libheif.dll','AVIF PQ'),
        @('codecs\codec-Hlg.heic','libheif.dll','HEIC HLG'),
        @('codecs\codec-Pq.jxl','libjxl.dll','JXL PQ'),
        @('synthetic-seed.exr','HdrImageViewer.Native.dll','OpenEXR')
    )) {
        $dir = New-Item -ItemType Directory -Path (Join-Path $root $sample[2])
        $image = Copy-Item -LiteralPath (Join-Path $Integration $sample[0]) -Destination $dir.FullName -PassThru
        Start-TestViewer $image.FullName
        Assert-ViewerText $sample[2]
        $process.Refresh()
        $module = $process.Modules | Where-Object ModuleName -eq $sample[1]
        $expected = Join-Path $layout "encoders\x64\$($sample[1])"
        if ($module.FileName -ne $expected) { throw "Expected $expected, got $($module.FileName)" }
        Write-Output "Verified ZIP library $($module.ModuleName) for $($image.Name)"
        Close-TestViewer
    }

    # Exercise the same executable and quoted paths the shell will pass.
    # This does not test activation through an installed association.
    if ($Unpacked) {
        $other = Join-Path (Get-Item -LiteralPath $Unpacked).FullName 'hdr-image-viewer.exe'
        if ((Get-FileHash -LiteralPath $exe).Hash -ne (Get-FileHash -LiteralPath $other).Hash) {
            throw 'Different executables in ZIP and unpacked MSIX'
        }
        $exe = $other
    }
    $first = Join-Path $root '打开 图像 01.avif'
    $second = Join-Path $root '打开 图像 02.heic'
    Copy-Item -LiteralPath (Join-Path $Integration 'codecs\codec-Pq.avif') -Destination $first
    Copy-Item -LiteralPath (Join-Path $Integration 'codecs\codec-Hlg.heic') -Destination $second
    Start-TestViewer $first $second
    Assert-ViewerText 'FolderPositionText Text "1 / 2"'
    Assert-ViewerText 'AVIF PQ'
    Invoke-ViewerInput invoke NextImageButton
    Assert-ViewerText 'FolderPositionText Text "2 / 2"'
    Assert-ViewerText 'HEIC HLG'
    Close-TestViewer
    Write-Output "Verified multiple files from the command line. Test files in $root"
} finally {
    $env:HDR_VIEWER_SETTINGS_DIR = $originalSettings
    Close-TestViewer
}
