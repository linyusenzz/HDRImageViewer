#Requires -Version 7.3
# Interactive zh-CN check. Keep the same viewer and batch window alive across
# the idle interval. Samples and outputs stay under target for inspection.
param(
    [Parameter(Mandatory)][string]$Integration,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe')
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'bench\BatchUi.ps1')
$null = Get-Command winapp,ffmpeg -ErrorAction Stop
$exe = (Get-Item -LiteralPath $Viewer).FullName
if (Get-Process -Name HdrImageViewer,hdr-image-viewer -ErrorAction SilentlyContinue) {
    throw 'Close existing viewers before the batch test.'
}
$dir = Join-Path $PSScriptRoot ('target\batch-idle-' + [guid]::NewGuid().ToString('N'))
$root = (New-Item -ItemType Directory -Path $dir).FullName
$out = (New-Item -ItemType Directory -Path (Join-Path $root '输出')).FullName
$source = Join-Path $Integration 'synthetic-hdr-pq-640x320.png'
Copy-Item -LiteralPath $source -Destination "$root\01.png"
Copy-Item -LiteralPath "$Integration\codecs\codec-Hlg.heic" -Destination "$root\02.heic"
Copy-Item -LiteralPath "$Integration\codecs\ultrahdr-Monochrome.jpg" -Destination "$root\03.jpg"
[IO.File]::WriteAllText("$root\bad.png",'corrupt')

$previous = $env:HDR_VIEWER_SETTINGS_DIR
$process = $batch = $null
try {
    $env:HDR_VIEWER_SETTINGS_DIR = Join-Path $root 'prefs'
    Write-Output "Batch test files in $root"
    Start-TestViewer "$root\01.png"
    Assert-ViewerText 'PNG PQ'
    $process.Refresh()
    Invoke-ViewerInput invoke MoreButton -w $process.MainWindowHandle --type Button
    Start-Sleep -Milliseconds 400
    Invoke-ViewerInput invoke BatchExportButton --type Button
    Start-Sleep -Milliseconds 600
    $batch = Get-BatchWindow
    if (!$batch) { throw 'Missing batch window' }
    Assert-BatchText '准备就绪'
    Select-BatchFormat 'JPEG · SDR 预览'
    Select-OutputDirectory $out
    foreach ($round in 1,2) {
        if ($round -eq 2) {
            Write-Output "Waiting 70 seconds with viewer PID $($process.Id) idle"
            Start-Sleep -Seconds 70
        }
        Add-BatchFiles @('01.png','02.heic','03.jpg')
        Assert-BatchText '完成 0 / 3'
        Invoke-ViewerInput invoke StartButton -w $batch
        Assert-BatchText '完成 3 / 3'
        $files = @(Get-ChildItem -LiteralPath $out -File -Filter '*.jpg')
        if ($files.Count -ne 3 * $round) { throw "Unexpected JPEG count $($files.Count)" }
        foreach ($name in '01','02','03') {
            $path = Join-Path $out "$name-export.jpg"
            if ($round -eq 2) {
                $path = Join-Path $out "$name-export-2.jpg"
                if ((Get-FileHash -LiteralPath $path).Hash -ne $hashes[$name]) {
                    throw "Different output after idle for $name"
                }
            }
            & ffmpeg -nostdin -loglevel error -xerror -i $path -frames:v 1 -f null -
            if ($LASTEXITCODE) { throw "Cannot decode $path" }
        }
        if ($round -eq 1) {
            $hashes = @{}
            foreach ($name in '01','02','03') {
                $hashes[$name] = (Get-FileHash -LiteralPath "$out\$name-export.jpg").Hash
            }
        }
        Invoke-ViewerInput invoke ClearButton -w $batch
        Assert-BatchText '准备就绪'
        Write-Output "Verified JPEG batch $round"
    }
    Add-BatchFiles @('01.png','bad.png')
    Assert-BatchText '完成 0 / 2'
    Invoke-ViewerInput invoke StartButton -w $batch
    Assert-BatchText '完成 1 / 2 · 1 项失败'
    Copy-Item -LiteralPath $source -Destination "$root\bad.png" -Force
    Invoke-ViewerInput invoke RetryButton -w $batch
    Assert-BatchText '完成 2 / 2'
    if (@(Get-ChildItem -LiteralPath $out -File -Filter '*.jpg').Count -ne 8) {
        throw 'Retry duplicated successful exports'
    }
    if ((Get-FileHash -LiteralPath "$out\bad-export.jpg").Hash -ne $hashes['01']) {
        throw 'Retry output differs from equivalent input'
    }
    Write-Output 'Verified retry after idle'
} finally {
    $env:HDR_VIEWER_SETTINGS_DIR = $previous
    try {
        if ($process -and !$process.HasExited -and $batch) { Close-Batch }
    } finally { Close-TestViewer }
}
