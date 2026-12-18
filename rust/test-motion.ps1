#Requires -Version 7.0
# Interactive test desktop only. The generated H.264 track has no audio.
param([string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe'))

$ErrorActionPreference = 'Stop'
$null = Get-Command winapp,ffmpeg -ErrorAction Stop
$exe = (Get-Item -LiteralPath $Viewer).FullName
. (Join-Path $PSScriptRoot 'bench/ViewerUi.ps1')
if (!('ViewerProbe' -as [type])) {
    Add-Type -TypeDefinition (Get-Content -Raw (Join-Path $PSScriptRoot 'bench/ScreenProbe.cs.txt'))
}

function Write-MotionSamples([string]$dir) {
    & ffmpeg -nostdin -v error -n -f lavfi -i 'color=c=red:s=640x320' -frames:v 1 -q:v 2 (Join-Path $dir '01.jpg')
    if ($LASTEXITCODE) { throw 'Cannot synthesize red still' }
    & ffmpeg -nostdin -v error -n -f lavfi -i 'color=c=lime:s=640x320:r=24:d=5' -an -c:v libx264 -pix_fmt yuv420p (Join-Path $dir '01.mp4')
    if ($LASTEXITCODE) { throw 'Cannot synthesize green motion clip' }
    $movie=[IO.File]::ReadAllBytes((Join-Path $dir '01.mp4'))
    $photo=[IO.File]::ReadAllBytes((Join-Path $dir '01.jpg'))
    # In 05.jpg the stale item points one byte before the MP4 ftyp box.
    # Both JPEGs carry a valid camera offset in that same APP1 packet.
    $staleDirectory = @"
<Container:Directory xmlns:Container="http://ns.google.com/photos/1.0/container/"
                     xmlns:Item="http://ns.google.com/photos/1.0/container/item/">
  <rdf:Seq>
    <rdf:li rdf:parseType="Resource"><Container:Item Item:Semantic="Primary" Item:Mime="image/jpeg"/></rdf:li>
    <rdf:li rdf:parseType="Resource"><Container:Item Item:Semantic="MotionPhoto" Item:Mime="video/mp4" Item:Length="$($movie.Length + 1)"/></rdf:li>
  </rdf:Seq>
</Container:Directory>
"@
    foreach ($name in '02.jpg','05.jpg') {
        $directory = if ($name -eq '05.jpg') { $staleDirectory } else { '' }
        $offset = if ($name -eq '05.jpg') { " $($movie.Length) " } else { $movie.Length }
        $xmp=[Text.Encoding]::UTF8.GetBytes("http://ns.adobe.com/xap/1.0/`0<x:xmpmeta xmlns:x='adobe:ns:meta/'><rdf:RDF xmlns:rdf='http://www.w3.org/1999/02/22-rdf-syntax-ns#' xmlns:Camera='http://ns.google.com/photos/1.0/camera/'><rdf:Description Camera:MotionPhoto='1' Camera:MicroVideoOffset='$offset'>$directory</rdf:Description></rdf:RDF></x:xmpmeta>")
        $size=$xmp.Length+2
        $jpeg=[byte[]](255,216,255,225,($size -shr 8),($size -band 255))+$xmp+$photo[2..($photo.Length-1)]+$movie
        [IO.File]::WriteAllBytes((Join-Path $dir $name),$jpeg)
    }
    [IO.File]::WriteAllBytes((Join-Path $dir '03.jpg'),$photo)
    [IO.File]::WriteAllBytes((Join-Path $dir '04.jpg'),$photo)
    [IO.File]::WriteAllText((Join-Path $dir '04.mov'),'invalid movie')
    $heif=Join-Path $dir '06.avif'
    & ffmpeg -nostdin -v error -n -f lavfi -i 'color=c=red:s=640x320,format=yuv420p10le,setparams=color_primaries=bt2020:color_trc=smpte2084:colorspace=bt2020nc' -frames:v 1 -c:v libaom-av1 -still-picture 1 -cpu-used 8 -pix_fmt yuv420p10le -color_primaries bt2020 -color_trc smpte2084 -colorspace bt2020nc $heif
    if ($LASTEXITCODE) { throw 'Cannot synthesize HDR AVIF' }
    $size=[BitConverter]::GetBytes([int]($movie.Length+8))
    [array]::Reverse($size)
    $avif=[IO.File]::ReadAllBytes($heif)
    $tag=[Text.Encoding]::ASCII.GetBytes('mpvd')
    [IO.File]::WriteAllBytes($heif,$avif+$size+$tag+$movie)

    # Keep the same PQ still and H.264 payload for both mpvd header sizes.
    $encoder = Join-Path (Split-Path -Parent $PSScriptRoot) 'external/encoders/x64/heif-enc.exe'
    $png = Join-Path $dir 'red.png'
    $normal = Join-Path $dir '07.heic'
    & ffmpeg -nostdin -v error -n -f lavfi -i 'color=c=red:s=640x320' -frames:v 1 -pix_fmt rgb48be $png
    if ($LASTEXITCODE) { throw 'Cannot synthesize HEIC input' }
    & $encoder --bit-depth 10 --quality 90 --matrix_coefficients 9 --colour_primaries 9 --transfer_characteristic 16 --full_range_flag 1 --output $normal $png
    if ($LASTEXITCODE) { throw 'Cannot synthesize HDR HEIC' }
    Remove-Item -LiteralPath $png
    $heic = [IO.File]::ReadAllBytes($normal)
    [IO.File]::WriteAllBytes($normal,$heic+$size+$tag+$movie)
    $extended = [BitConverter]::GetBytes([uint64]($movie.Length + 16))
    [array]::Reverse($extended)
    [IO.File]::WriteAllBytes((Join-Path $dir '08.heic'),$heic+[byte[]](0,0,0,1)+$tag+$extended+$movie)
}

function Assert-VisibleFrame([bool]$Green) {
    $null = [ViewerProbe]::Wait($process, $Green, [Diagnostics.Stopwatch]::GetTimestamp())
    Write-Output "Verified visible $(if ($Green) { 'video' } else { 'still' })"
}

function Send-CanvasKey([string]$Key) {
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input "vk=0x$Key"
}

$oldSettings = $env:HDR_VIEWER_SETTINGS_DIR
$root = Join-Path ([IO.Path]::GetTempPath()) ("hdr-motion-ui-" + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $root
$process = $null
try {
    $env:HDR_VIEWER_SETTINGS_DIR = $root
    Write-MotionSamples $root
    $before = (Get-ChildItem -LiteralPath $root -File | Get-FileHash).Hash
    Start-TestViewer (Join-Path $root '01.jpg')
    Assert-ViewerText '同名视频 · 01.mp4'
    Assert-ViewerText 'H.264'
    Assert-VisibleFrame $false
    Invoke-ViewerInput invoke LivePhotoButton
    Assert-VisibleFrame $true
    Assert-ViewerText '停止动态照片'
    Send-CanvasKey '25'
    Assert-VisibleFrame $true
    Assert-ViewerText '停止动态照片'
    Invoke-ViewerInput invoke LivePhotoMuteToggle
    Assert-ViewerText 'LivePhotoMuteToggle Button "动态照片静音" [off]'
    # Wait for natural completion.
    Assert-VisibleFrame $false
    Assert-ViewerText '播放动态照片'

    Send-CanvasKey '27'
    Assert-ViewerText 'Motion Photo · JPEG'
    Assert-ViewerText 'LivePhotoMuteToggle Button "取消动态照片静音" [on]'
    Send-CanvasKey '20'
    Assert-VisibleFrame $true
    Send-CanvasKey '20'
    Assert-VisibleFrame $false
    Invoke-ViewerInput invoke LivePhotoButton
    Assert-VisibleFrame $true
    Send-CanvasKey '27'
    Assert-ViewerText 'ViewerFileName Text "03.jpg"'
    Assert-ViewerText 'LivePhotoButton' -Absent
    Assert-VisibleFrame $false
    Send-CanvasKey '27'
    Assert-ViewerText 'Apple Live Photo · 04.mov'
    Invoke-ViewerInput invoke LivePhotoButton
    Assert-ViewerText '无法播放动态照片'
    Assert-VisibleFrame $false

    Send-CanvasKey '27'
    Assert-ViewerText 'ViewerFileName Text "05.jpg"'
    Assert-ViewerText 'Motion Photo · JPEG'
    $length = (Get-Item -LiteralPath (Join-Path $root '01.mp4')).Length
    Assert-ViewerText "内嵌视频，$length 字节"
    Assert-VisibleFrame $false
    Send-CanvasKey '20'
    Assert-VisibleFrame $true
    Write-Output 'Verified same-packet camera offset fallback after invalid container range'

    Send-CanvasKey '27'
    Assert-ViewerText 'Motion Photo · mpvd'
    Assert-ViewerText 'PQ'
    Assert-VisibleFrame $false
    Invoke-ViewerInput invoke LivePhotoButton
    Assert-VisibleFrame $true
    Invoke-ViewerInput invoke TopCropButton
    Assert-VisibleFrame $false
    Send-CanvasKey '1b'
    Assert-ViewerText '播放动态照片'
    Invoke-ViewerInput invoke LivePhotoButton
    Assert-VisibleFrame $true
    foreach ($name in '07.heic','08.heic') {
        Send-CanvasKey '27'
        Assert-ViewerText "ViewerFileName Text `"$name`""
        Assert-ViewerText 'Motion Photo · mpvd'
        Assert-ViewerText "内嵌视频，$length 字节"
        Assert-ViewerText 'HEIC PQ'
        Assert-VisibleFrame $false
        Invoke-ViewerInput invoke LivePhotoButton
        Assert-VisibleFrame $true
        Write-Output "Verified $name embedded movie"
    }
    Close-TestViewer
    $after = (Get-ChildItem -LiteralPath $root -File -Exclude viewer.ini | Get-FileHash).Hash
    if (Compare-Object $before $after) { throw 'Source files changed or extracted video left behind' }
    Write-Output 'Verified source files unchanged'
} finally {
    $env:HDR_VIEWER_SETTINGS_DIR = $oldSettings
    Close-TestViewer
    foreach ($name in '01.jpg','01.mp4','02.jpg','03.jpg','04.jpg','04.mov','05.jpg','06.avif','07.heic','08.heic','red.png','viewer.ini') {
        $file = Join-Path $root $name
        if (Test-Path -LiteralPath $file -PathType Leaf) { Remove-Item -LiteralPath $file }
    }
    if (!(Get-ChildItem -LiteralPath $root -Force)) { [IO.Directory]::Delete($root, $false) }
}
