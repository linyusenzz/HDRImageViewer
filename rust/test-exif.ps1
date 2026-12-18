#Requires -Version 7.3
# Compare the actual expanded inspector. Both windows read the same local copies.
param(
    [Parameter(Mandatory)][string]$Official,
    [Parameter(Mandatory)][string]$Integration,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe')
)
$ErrorActionPreference='Stop'
$reference=Get-Item -LiteralPath $Official
if ($reference.VersionInfo.FileVersion -ne '1.0.50.0') { throw 'Expected the 1.0.50.0 reference viewer.' }
. (Join-Path $PSScriptRoot 'bench/ViewerUi.ps1')
$root=(New-Item -ItemType Directory -Path (Join-Path $PSScriptRoot ('target/exif-'+[guid]::NewGuid().ToString('N')))).FullName
Write-Output "Samples in $root"
$old=$env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR
$process=$null

function Get-ExifNodes($Nodes) {
    foreach ($node in $Nodes) {
        if ($node.automationId -in 'ExifExpander','InspectorSectionSelector','ViewerFileName' -or
            $node.name -like '*修改时间*') { $node }
        if ($node.children) { Get-ExifNodes $node.children }
    }
}
function Wait-ExifNode([string]$Id, [string]$Case) {
    $until=[datetime]::UtcNow.AddSeconds(12)
    do {
        if ($process.HasExited) { throw "Viewer exited during $Case" }
        Start-Sleep -Milliseconds 300
        $json=winapp ui inspect -a $process.Id --depth 19 --json
        if ($LASTEXITCODE) { continue }
        $json | Set-Content -LiteralPath "$root/$Case.json"
        $nodes=@(Get-ExifNodes ($json | ConvertFrom-Json).windows.elements)
        if ($Id) {
            if ($nodes.automationId -contains $Id) { return }
        } else {
            $value=@($nodes | Where-Object { $_.name -like '*修改时间*' -and $_.name -like '*文件大小*' })
            if ($value.Count -eq 1) { return ($value[0].name -replace '[↵\r\n]+', [Environment]::NewLine).Trim() }
        }
    } while ([datetime]::UtcNow -lt $until)
    throw "Missing EXIF field '$Id' in $Case. See $root"
}

# Build a small little-endian TIFF with IFD0 and Exif IFD. Include orientation
# 6, a fractional focal length, and its 35 mm equivalent.
function New-CameraSample([string]$Path) {
    $image=[Drawing.Bitmap]::new(320,160)
    $stream=[IO.MemoryStream]::new()
    try {
        $image.Save($stream,[Drawing.Imaging.ImageFormat]::Jpeg)
        $jpeg=$stream.ToArray()
    } finally { $stream.Dispose();$image.Dispose() }
    $exif=[IO.MemoryStream]::new()
    $writer=[IO.BinaryWriter]::new($exif)
    function Write-Entry([int]$Tag,[int]$Type,[int]$Count,[int]$Value) {
        $writer.Write([uint16]$Tag)
        $writer.Write([uint16]$Type)
        $writer.Write($Count)
        $writer.Write($Value)
    }
    try {
        $writer.Write([Text.Encoding]::ASCII.GetBytes("Exif`0`0II"))
        $writer.Write([uint16]42)
        $writer.Write(8)
        $writer.Write([uint16]4)
        Write-Entry 0x010f 2 4 0x434241
        Write-Entry 0x0110 2 6 200
        Write-Entry 0x0112 3 1 6
        Write-Entry 0x8769 4 1 62
        $writer.Write(0)
        $writer.Write([uint16]10)
        Write-Entry 0x829a 5 1 232
        Write-Entry 0x829d 5 1 240
        Write-Entry 0x8827 3 1 250
        Write-Entry 0x9003 2 20 212
        Write-Entry 0x920a 5 1 248
        Write-Entry 0xa002 4 1 320
        Write-Entry 0xa003 4 1 160
        Write-Entry 0xa405 3 1 24
        Write-Entry 0xa433 2 4 0x434241
        Write-Entry 0xa434 2 6 206
        $writer.Write(0)
        $exif.Position=206
        $writer.Write([Text.Encoding]::ASCII.GetBytes("Cam-X`0Prime`02024:02:29 01:23:45`0"))
        foreach ($word in 1,125,28,10,55,10) { $writer.Write($word) }
        $payload=$exif.ToArray()
    } finally { $writer.Dispose();$exif.Dispose() }
    $size=$payload.Length+2
    $bytes=[byte[]](0xff,0xd8,0xff,0xe1,($size -shr 8),($size -band 255)) + $payload + $jpeg[2..($jpeg.Length-1)]
    [IO.File]::WriteAllBytes($Path,$bytes)
}
try {
    foreach ($sample in 'plain.png','camera.jpg','direction.jpg') {
        $dir=(New-Item -ItemType Directory -Path "$root/$sample-src").FullName
        $path=Join-Path $dir $sample
        switch ($sample) {
            'plain.png' {Copy-Item -LiteralPath "$Integration/synthetic-hdr-pq-640x320.png" -Destination $path}
            'camera.jpg' {New-CameraSample $path}
            'direction.jpg' {Copy-Item -LiteralPath "$Integration/codecs/orientation-6.jpg" -Destination $path}
        }
        $hash=(Get-FileHash -LiteralPath $path).Hash
        $baseline=$null
        foreach ($build in 'official','rust') {
            if (Get-Process -Name HdrImageViewer,hdr-image-viewer -ErrorAction SilentlyContinue) {throw 'Close both viewers before running.'}
            $case="$sample-$build"
            $env:HDRIV_SETTINGS_PATH="$root/$case-settings.json"
            $env:HDRIV_METADATA_CACHE_DIR="$root/$case-metadata"
            $env:HDR_VIEWER_SETTINGS_DIR="$root/$case-prefs"
            $exe=if ($build -eq 'official') {$reference.FullName} else {(Get-Item -LiteralPath $Viewer).FullName}
            try {
                Start-TestViewer $path
                Wait-ExifNode ExifExpander "$case-closed"
                Invoke-ViewerInput invoke ExifExpander
                $summary=Wait-ExifNode '' "$case-open"
                $summary | Set-Content -LiteralPath "$root/$case.txt"
                if ((Get-FileHash -LiteralPath $path).Hash -ne $hash) {throw "Source modified $sample"}
                if ($build -eq 'official') {
                    $baseline=$summary
                    if ($sample -eq 'camera.jpg' -and (($summary -split '\r?\n').Count -ne 8 -or
                        $summary -notlike '*24 mm eq*' -or $summary -notlike '*Cam-X*')) {throw "Missing reference fields in $summary"}
                } elseif ($summary -cne $baseline) {
                    throw "Mismatch for $sample. Expected $baseline. Got $summary"
                } else {
                    Write-Output "Verified $sample in both viewers"
                    Write-Output $summary
                }
            } finally {Close-TestViewer}
        }
    }
} finally {
    $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR=$old
}
