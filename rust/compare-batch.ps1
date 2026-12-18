#Requires -Version 7.3
# Interactive zh-CN desktop. Includes the winapp invocation of StartButton.
param(
    [Parameter(Mandatory)][string]$Official,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe'),
    [ValidateRange(1,8)][int]$Rounds = 2,
    [ValidateRange(2,32)][int]$Count = 16,
    [ValidateSet('HLG','PQ','SDR','JXL','AVIF','HEIC','JXR')][string]$Format = 'HLG'
)
$ErrorActionPreference = 'Stop'
$null = Get-Command winapp -ErrorAction Stop
if (Get-Process -Name HdrImageViewer -ErrorAction SilentlyContinue) {
    throw 'The official viewer is already running. The test needs a separate instance.'
}
. (Join-Path $PSScriptRoot 'bench/BatchUi.ps1')
if (!('ViewerProbe' -as [type])) {
    Add-Type -TypeDefinition (Get-Content -Raw (Join-Path $PSScriptRoot 'bench/ScreenProbe.cs.txt'))
}
if (!('BatchMemory' -as [type])) {
    Add-Type -TypeDefinition (Get-Content -Raw (Join-Path $PSScriptRoot 'bench/BatchMemory.cs.txt'))
}
$codec = switch ($Format) {
    'JXL' { 'cjxl' }
    'AVIF' { 'avifenc' }
    'HEIC' { 'heif-enc' }
    default { '' }
}
$officialPath = (Get-Item -LiteralPath $Official).FullName
$rustPath = (Get-Item -LiteralPath $Viewer).FullName
$work = Join-Path $PSScriptRoot ('target\batch-probe\' + [guid]::NewGuid().ToString('N'))
$root = (New-Item -ItemType Directory -Path (Join-Path $work 'pictures')).FullName
$preview = Join-Path $work 'initial.png'
[ViewerProbe]::Generate($preview, $false)
[ViewerProbe]::Generate((Join-Path $root '1.png'), $true)
$names = 1..$Count | ForEach-Object {
    if ($_ -gt 1) {
        $source = if ($_ % 2) { Join-Path $root '1.png' } else { $preview }
        Copy-Item -LiteralPath $source -Destination (Join-Path $root "$_.png")
    }
    "$_.png"
}

$label, $ext = switch ($Format) {
    'JXL'  { 'JPEG XL HDR PQ (.jxl)', 'jxl' }
    'AVIF' { 'AVIF HDR PQ (.avif)', 'avif' }
    'HEIC' { 'HEIC HDR PQ (.heic)', 'heic' }
    'JXR'  { 'JPEG XR HDR (.jxr)', 'jxr' }
    default { "PNG · HDR $Format", 'png' }
}

function Measure-Batch([string]$Build, [string]$Exe, [int]$Round) {
    $state = Join-Path $work "$Build-$Round"
    $out = (New-Item -ItemType Directory -Path (Join-Path $state '输出')).FullName
    $env:HDRIV_SETTINGS_PATH = Join-Path $state 'viewer.json'
    $env:HDRIV_METADATA_CACHE_DIR = Join-Path $state 'metadata'
    $env:HDR_VIEWER_SETTINGS_DIR = $state
    try {
        Start-TestViewer $preview
        Start-Sleep -Milliseconds 1300
        $process.Refresh()
        $main = $process.MainWindowHandle
        $null = Open-Batch
        $null = Add-BatchFiles $names
        $null = Assert-BatchText "完成 0 / $Count"
        $null = Select-OutputDirectory $out
        if ($Format -ne 'SDR') { $null = Select-BatchFormat $label -ReleaseViewer:($Build -eq 'official') }
        Start-Sleep -Milliseconds 500
        $memory = [BatchMemory]::new($process.Id, $Exe, $codec)
        try {
            $clock = [Diagnostics.Stopwatch]::StartNew()
            Invoke-ViewerInput invoke StartButton -w $batch
            do {
                if ($process.HasExited -or $clock.Elapsed.TotalSeconds -gt 90) { throw "$Build failed to publish all files" }
                if ([IO.Directory]::GetFiles($out, "*-export.$ext").Length -eq $Count) { break }
                Start-Sleep -Milliseconds 10
            } while ($true)
            $clock.Stop()
        } finally {
            $memory.Dispose()
        }
        if ($codec -and $Build -eq 'official' -and !$memory.MaxEncoders) {
            throw "No bundled $codec encoder observed during export."
        }
        $process.Refresh()
        $peak = $process.PeakWorkingSet64
        $null = Assert-BatchText "完成 $Count / $Count"
        [pscustomobject]@{
            Build = $Build
            Round = $Round
            Format = $Format
            Count = $Count
            ElapsedMs = [math]::Round($clock.Elapsed.TotalMilliseconds, 2)
            PeakWorkingSetMiB = [math]::Round($peak / 1MB, 2)
            SampledWorkingSetMiB = [math]::Round($memory.MaxWorkingSet / 1MB, 2)
            SampledPrivateMiB = [math]::Round($memory.MaxPrivateBytes / 1MB, 2)
            MaxEncoders = $memory.MaxEncoders
            Samples = $memory.Samples
            OutputBytes = (Get-ChildItem -LiteralPath $out -File | Measure-Object Length -Sum).Sum
        }
    } finally {
        if ($process -and !$process.HasExited) {
            $script:batch = Get-BatchWindow
            $null = Close-Batch
            Close-TestViewer
        }
    }
}

$process = $batch = $null
$oldSettings = $env:HDRIV_SETTINGS_PATH, $env:HDRIV_METADATA_CACHE_DIR, $env:HDR_VIEWER_SETTINGS_DIR
try {
    Write-Host "Samples and output in $work"
    $results = for ($i = 1; $i -le $Rounds; $i++) {
        if ($i % 2) {
            Measure-Batch official $officialPath $i
            Measure-Batch rust $rustPath $i
        } else {
            Measure-Batch rust $rustPath $i
            Measure-Batch official $officialPath $i
        }
    }
    $results | Export-Csv -LiteralPath (Join-Path $work 'batch.csv')
    $results
} finally {
    $env:HDRIV_SETTINGS_PATH, $env:HDRIV_METADATA_CACHE_DIR, $env:HDR_VIEWER_SETTINGS_DIR = $oldSettings
}
