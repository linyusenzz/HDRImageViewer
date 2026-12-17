#Requires -Version 7.3
# Generate local, silent fixtures for the Windows MediaPlayer and GPU tests.
$ErrorActionPreference = 'Stop'
$root = (New-Item -ItemType Directory -Path (Join-Path $PSScriptRoot ('..\target\hdr-motion-' + [guid]::NewGuid().ToString('N')))).FullName
function Invoke-Encode {
    & ffmpeg -nostdin -v error -n @args
    if ($LASTEXITCODE) { throw "Cannot generate test media in $root" }
}
$still = Join-Path $root 'sdr709.jpg'
Invoke-Encode -f lavfi -i 'color=c=red:s=384x192' '-frames:v' 1 '-q:v' 2 $still
$filter = "nullsrc=s=384x192:r=24:d=5,format=yuv420p,geq=lum='if(lt(X,96),16,if(lt(X,192),64,if(lt(X,288),128,235)))':cb=128:cr=128,setparams=range=limited:color_primaries=bt709:color_trc=bt709:colorspace=bt709"
Invoke-Encode -f lavfi -i $filter -an '-c:v' libx264 -preset veryfast -crf 10 (Join-Path $root 'sdr709.mp4')

# The PQ patches are nominally black, 100, 1000 and 10000 nits. HLG uses
# normalized code values 0, .5, .75 and 1. Preserve every code losslessly.
foreach ($tag in 'pq','hlg','color') {
    $transfer = if ($tag -eq 'hlg') { 'arib-std-b67' } else { 'smpte2084' }
    $planes = switch ($tag) {
        'pq' { "lum='if(lt(X,96),64,if(lt(X,192),509,if(lt(X,288),723,940)))':cb=512:cr=512" }
        'hlg' { "lum='if(lt(X,96),64,if(lt(X,192),502,if(lt(X,288),721,940)))':cb=512:cr=512" }
        'color' { "lum='if(lt(X,96),181,if(lt(X,192),366,if(lt(X,288),90,509)))':cb='if(lt(X,48),448,if(lt(X,96),348,if(lt(X,144),740,512)))':cr='if(lt(X,48),740,if(lt(X,96),303,if(lt(X,144),494,512)))'" }
    }
    $filter = "nullsrc=s=384x192:r=24:d=5,format=yuv420p10le,geq=$planes,setparams=range=limited:color_primaries=bt2020:color_trc=${transfer}:colorspace=bt2020nc"
    $settings = "log-level=error:lossless=1:pools=2:frame-threads=1:colorprim=bt2020:transfer=${transfer}:colormatrix=bt2020nc"
    Invoke-Encode -f lavfi -i $filter -an '-c:v' libx265 -preset ultrafast -x265-params $settings '-tag:v' hvc1 (Join-Path $root "$tag.mp4")
    Copy-Item -LiteralPath $still -Destination (Join-Path $root "$tag.jpg")
}
Invoke-Encode '-display_rotation:v:0' 90 -i (Join-Path $root 'pq.mp4') -an -c copy (Join-Path $root 'upright.mov')
Copy-Item -LiteralPath $still -Destination (Join-Path $root 'upright.jpg')

$movie = [IO.File]::ReadAllBytes((Join-Path $root 'hlg.mp4'))
$photo = [IO.File]::ReadAllBytes($still)
$xmp = [Text.Encoding]::UTF8.GetBytes("http://ns.adobe.com/xap/1.0/`0<x:xmpmeta xmlns:x='adobe:ns:meta/'><rdf:RDF xmlns:rdf='http://www.w3.org/1999/02/22-rdf-syntax-ns#' xmlns:Camera='http://ns.google.com/photos/1.0/camera/'><rdf:Description Camera:MotionPhoto='1' Camera:MicroVideoOffset='$($movie.Length)'/></rdf:RDF></x:xmpmeta>")
$size = $xmp.Length + 2
[IO.File]::WriteAllBytes((Join-Path $root 'embedded.jpg'), [byte[]](255,216,255,225,($size -shr 8),($size -band 255)) + $xmp + $photo[2..($photo.Length-1)] + $movie)
Write-Output $root
