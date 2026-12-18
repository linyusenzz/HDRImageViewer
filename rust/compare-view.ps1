#Requires -Version 7.3
# Run in an unlocked, unobstructed desktop session with the installed viewer closed.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Official,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe'),
    [switch]$Edges,
    [switch]$Panorama,
    [ValidateRange(4, 100)][int]$EdgeCount = 4,
    [ValidateRange(25, 10000)][int]$DwellMs = 300,
    [ValidateRange(1, 20)][int]$Rounds = 4,
    [ValidateRange(2, 100)][int]$Steps = 12,
    [ValidateSet('png', 'avif', 'heic', 'jxl')][string]$Codec = 'png',
    [ValidateRange(25, 60000)][int]$InitialDwellMs = 1100,
    [ValidateRange(2, 100)][int]$SequenceCount = 2,
    [switch]$GpuMemory,
    [switch]$KeepVisible
)

$ErrorActionPreference = 'Stop'
if ($Edges -and $SequenceCount -gt 2) {
    throw 'Choose either sequential navigation or Home/End.'
}
if (Get-Process -Name HdrImageViewer -ErrorAction SilentlyContinue) {
    throw 'The official viewer is already running. The test needs a separate instance.'
}
$officialPath = (Get-Item -LiteralPath $Official).FullName
$rustPath = (Get-Item -LiteralPath $Viewer).FullName
if ($GpuMemory) {
    $gpuCategory = [Diagnostics.PerformanceCounterCategory]::new('GPU Process Memory')
    $null = $gpuCategory.ReadCategory()
}
function Get-ViewerGpuMemory([int]$ProcessId) {
    # One read-only snapshot covers both byte gauges on every adapter.
    $snapshot = $gpuCategory.ReadCategory()
    $dedicated = $snapshot['Dedicated Usage']
    $shared = $snapshot['Shared Usage']
    if (!$dedicated -or !$shared) { throw 'Missing dedicated or shared GPU memory counter' }
    $instances = @($dedicated.Keys | Where-Object { $_ -like "pid_${ProcessId}_*" })
    if (!$instances.Count) { throw "No GPU memory counters for viewer PID $ProcessId" }
    $dedicatedBytes = 0L
    $sharedBytes = 0L
    foreach ($instance in $instances) {
        if (!$shared.Contains($instance)) { throw "Missing shared GPU memory for $instance" }
        $dedicatedBytes += $dedicated[$instance].RawValue
        $sharedBytes += $shared[$instance].RawValue
    }
    [PSCustomObject]@{
        DedicatedMiB = $dedicatedBytes / 1MB
        SharedMiB = $sharedBytes / 1MB
    }
}
$code = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'bench\ScreenProbe.cs.txt') -Raw
Add-Type -TypeDefinition $code
[ViewerProbe]::Panorama = $Panorama.IsPresent
[ViewerProbe]::KeepVisible = $KeepVisible.IsPresent
$root = Join-Path $PSScriptRoot ('target\screen-probe\' + [guid]::NewGuid().ToString('N'))
$folder = Join-Path $root 'pictures'
$null = New-Item -ItemType Directory -Path $folder
# Encode once, before either viewer starts. Keep intermediate PNG files out
# of the album so the two navigation targets always have the requested codec.
$extension = $Codec.ToLowerInvariant()
function New-ProbePicture([int]$Index, [bool]$Green) {
    $output = Join-Path $folder "$Index.$extension"
    if ($extension -eq 'png') {
        [ViewerProbe]::Generate($output, $Green)
        return $output
    }
    $png = Join-Path $root "$Index.png"
    [ViewerProbe]::Generate($png, $Green)
    $tools = Join-Path (Split-Path -Parent $PSScriptRoot) 'external\encoders\x64'
    $log = Join-Path $root "$Index-encode.log"
    switch ($extension) {
        'avif' {
            & "$tools\avifenc.exe" --ignore-profile --depth 10 --yuv 444 --qcolor 90 --speed 6 --cicp 9/16/9 --range full $png $output *> $log
        }
        'heic' {
            & "$tools\heif-enc.exe" --bit-depth 10 --quality 90 --matrix_coefficients 9 --colour_primaries 9 --transfer_characteristic 16 --full_range_flag 1 --output $output $png *> $log
        }
        'jxl' {
            & "$tools\cjxl.exe" $png $output --distance=1.0 --effort=7 -x color_space=RGB_D65_202_Rel_PeQ *> $log
        }
    }
    if ($LASTEXITCODE -ne 0 -or !(Test-Path -LiteralPath $output -PathType Leaf)) {
        throw "Cannot create $output. See $log"
    }
    return $output
}
$red = New-ProbePicture 1 $false
$green = New-ProbePicture 2 $true
$count = if ($Edges) { $EdgeCount } else { $SequenceCount }
for ($i = 3; $i -le $count; $i++) {
    $source = if (($Edges -and $i -eq $count) -or $i % 2 -eq 0) { $green } else { $red }
    Copy-Item -LiteralPath $source -Destination (Join-Path $folder "$i.$extension")
}
function Measure-VisibleViewer([string]$Build, [string]$Exe) {
    $state = Join-Path $root $Build
    $null = New-Item -ItemType Directory -Path $state -Force
    $env:HDRIV_SETTINGS_PATH = Join-Path $state 'viewer.json'
    $env:HDRIV_METADATA_CACHE_DIR = Join-Path $state 'metadata'
    $env:HDR_VIEWER_SETTINGS_DIR = $state
    $begin = [Diagnostics.Stopwatch]::GetTimestamp()
    $process = Start-Process -FilePath $Exe -ArgumentList ('"' + $red + '"') -WindowStyle Hidden -PassThru
    try {
        $first = [ViewerProbe]::Wait($process, $false, $begin)
        Start-Sleep -Milliseconds $InitialDwellMs
        # A longer dwell can exercise the compacted fit views on the first
        # visit. Sample the process outside the timed navigation loop.
        $process.Refresh()
        $initialPrivate = $process.PrivateMemorySize64 / 1MB
        $index = 1
        $times = for ($i=0; $i -lt ($Steps+2); $i++) {
            # Always start with a visit and return. Then traverse the album
            # in both directions. Target colour alternates at every step.
            if ($i -eq 1 -or $index -eq $SequenceCount) { $next = $false }
            elseif ($index -eq 1) { $next = $true }
            if ($next) { $index++ } else { $index-- }
            try {
                $ms = [ViewerProbe]::Step($process, $next, $Edges.IsPresent, $index % 2 -eq 0)
            } catch {
                $process.Refresh()
                throw "$Build switch $($i+1) failed in '$($process.MainWindowTitle)'. $($_.Exception.Message)"
            }
            # Longer sequences include first visits to the remaining files.
            if ($i -eq 0) { $firstVisit = $ms }
            elseif ($i -eq 1) { $firstReturn = $ms }
            else { $ms }
            Start-Sleep -Milliseconds $DwellMs
            if ($SequenceCount -gt 2) {
                $process.Refresh()
                if ($process.MainWindowTitle -notmatch "^$index\.$extension\b") {
                    throw "Expected $index.$extension, got '$($process.MainWindowTitle)'"
                }
            }
        }
        # Sample outside the timed steps. Working set and private bytes
        # differ from the optional per-process GPU memory counters.
        $process.Refresh()
        $activePrivate = $process.PrivateMemorySize64 / 1MB
        $activePeak = $process.PeakWorkingSet64 / 1MB
        $settle = [Diagnostics.Stopwatch]::StartNew()
        if ($GpuMemory) { $activeGpu = Get-ViewerGpuMemory $process.Id }
        # Include deferred prefetches and allow the decoding scratch timer to run.
        Start-Sleep -Milliseconds ([Math]::Max(0L,3500L - $settle.ElapsedMilliseconds))
        $process.Refresh()
        $sample = [PSCustomObject]@{
            Build = $Build
            Codec = $extension
            ImageWidth = [ViewerProbe]::Width
            ImageHeight = [ViewerProbe]::Height
            Edges = $Edges.IsPresent
            PictureCount = $count
            InitialDwellMs = $InitialDwellMs
            InitialPrivateMiB = $initialPrivate
            DwellMs = $DwellMs
            StartMs = $first
            FirstVisitMs = $firstVisit
            FirstReturnMs = $firstReturn
            StepsMs = $times
            PeakWorkingSetMiB = $activePeak
            FinalPrivateMiB = $activePrivate
            SettledPeakMiB = $process.PeakWorkingSet64 / 1MB
            SettledPrivateMiB = $process.PrivateMemorySize64 / 1MB
        }
        if ($GpuMemory) {
            $settledGpu = Get-ViewerGpuMemory $process.Id
            $sample | Add-Member -NotePropertyName FinalDedicatedMiB -NotePropertyValue $activeGpu.DedicatedMiB
            $sample | Add-Member -NotePropertyName SettledDedicatedMiB -NotePropertyValue $settledGpu.DedicatedMiB
            $sample | Add-Member -NotePropertyName FinalSharedMiB -NotePropertyValue $activeGpu.SharedMiB
            $sample | Add-Member -NotePropertyName SettledSharedMiB -NotePropertyValue $settledGpu.SharedMiB
        }
        $sample
    } finally {
        $process.Refresh()
        if (!$process.HasExited -and (!$process.CloseMainWindow() -or !$process.WaitForExit(8000))) {
            throw "Could not close test process $($process.Id)"
        }
        if ($process.ExitCode) { throw "$Build exited with $($process.ExitCode)" }
    }
}

$oldSettings = $env:HDRIV_SETTINGS_PATH, $env:HDRIV_METADATA_CACHE_DIR, $env:HDR_VIEWER_SETTINGS_DIR
try {
    $all = for ($i=0; $i -lt $Rounds; $i++) {
        if ($i % 2 -eq 0) {
            Measure-VisibleViewer 'official' $officialPath
            Measure-VisibleViewer 'rust' $rustPath
        } else {
            Measure-VisibleViewer 'rust' $rustPath
            Measure-VisibleViewer 'official' $officialPath
        }
    }
    $all | ConvertTo-Json -Depth 3 | Set-Content -LiteralPath (Join-Path $root 'timings.json') -Encoding utf8
    Write-Host "Raw samples in $root"
    foreach ($group in $all | Group-Object Build) {
        $stepsMs = @($group.Group.StepsMs | Sort-Object)
        $mid = ($stepsMs.Count - 1) / 2
        [PSCustomObject]@{
            Build = $group.Name
            FirstFrameMs = ($group.Group.StartMs | ForEach-Object { [math]::Round($_,1) }) -join ', '
            PeakWorkingSetMiB = ($group.Group.PeakWorkingSetMiB | ForEach-Object { [math]::Round($_,1) }) -join ', '
            FinalPrivateMiB = ($group.Group.FinalPrivateMiB | ForEach-Object { [math]::Round($_,1) }) -join ', '
            SettledPrivateMiB = ($group.Group.SettledPrivateMiB | ForEach-Object { [math]::Round($_,1) }) -join ', '
            FirstVisitMs = ($group.Group.FirstVisitMs | ForEach-Object { [math]::Round($_,2) }) -join ', '
            FirstReturnMs = ($group.Group.FirstReturnMs | ForEach-Object { [math]::Round($_,2) }) -join ', '
            SwitchCount = $stepsMs.Count
            SwitchMedianMs = [math]::Round(($stepsMs[[math]::Floor($mid)] + $stepsMs[[math]::Ceiling($mid)]) / 2, 2)
            SwitchP95Ms = [math]::Round($stepsMs[[math]::Ceiling($stepsMs.Count * 0.95)-1], 2)
        }
    }
} finally {
    $env:HDRIV_SETTINGS_PATH, $env:HDRIV_METADATA_CACHE_DIR, $env:HDR_VIEWER_SETTINGS_DIR = $oldSettings
}
