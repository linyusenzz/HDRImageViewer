#Requires -Version 7.3
# Run in an unlocked, unobstructed desktop session with the installed viewer closed.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Official,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe'),
    [switch]$Edges,
    [ValidateRange(1, 20)][int]$Rounds = 4,
    [ValidateRange(2, 100)][int]$Steps = 12
)

$ErrorActionPreference = 'Stop'
if (Get-Process -Name HdrImageViewer -ErrorAction SilentlyContinue) {
    throw 'The official viewer is already running. The test needs a separate instance.'
}
$officialPath = (Get-Item -LiteralPath $Official).FullName
$rustPath = (Get-Item -LiteralPath $Viewer).FullName
$code = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'bench\ScreenProbe.cs.txt') -Raw
Add-Type -TypeDefinition $code
$root = Join-Path $PSScriptRoot ('target\screen-probe\' + [guid]::NewGuid().ToString('N'))
$folder = Join-Path $root 'pictures'
$null = New-Item -ItemType Directory -Path $folder
$red = Join-Path $folder '1.png'
[ViewerProbe]::Generate($red, $false)
$green = Join-Path $folder '2.png'
[ViewerProbe]::Generate($green, $true)
if ($Edges) {
    Copy-Item -LiteralPath $red -Destination (Join-Path $folder '3.png')
    Copy-Item -LiteralPath $green -Destination (Join-Path $folder '4.png')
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
        Start-Sleep -Milliseconds 1100
        $times = for ($i=0; $i -lt ($Steps+2); $i++) {
            $ms = [ViewerProbe]::Step($process, $i % 2 -eq 0, $Edges.IsPresent)
            if ($i -ge 2) { $ms }
            Start-Sleep -Milliseconds 300
        }
        [PSCustomObject]@{ Build = $Build; Edges = $Edges.IsPresent; StartMs = $first; StepsMs = $times }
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
            SwitchCount = $stepsMs.Count
            SwitchMedianMs = [math]::Round(($stepsMs[[math]::Floor($mid)] + $stepsMs[[math]::Ceiling($mid)]) / 2, 2)
            SwitchP95Ms = [math]::Round($stepsMs[[math]::Ceiling($stepsMs.Count * 0.95)-1], 2)
        }
    }
} finally {
    $env:HDRIV_SETTINGS_PATH, $env:HDRIV_METADATA_CACHE_DIR, $env:HDR_VIEWER_SETTINGS_DIR = $oldSettings
}
