#Requires -Version 7.3
# Use a 4K desktop at 150%. All inputs address the test window's UIA tree.
param(
    [Parameter(Mandatory)][string]$Official,
    [Parameter(Mandatory)][string]$Integration,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe'),
    [string]$Previous,
    [ValidateRange(1,20)][int]$Rounds = 3
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'bench/AnalysisUi.ps1')
. (Join-Path $PSScriptRoot 'bench/ViewerSize.ps1')
$photo = New-AnalysisFixture $Official $Integration 'analysis'
$root = $photo.DirectoryName
$hash = (Get-FileHash -LiteralPath $photo.FullName).Hash
$cases = [ordered]@{ Official = $Official; Rust = $Viewer }
if ($Previous) { $cases.Add('Previous', $Previous) }
$process = $null
function Measure-Analysis([string]$Build, [int]$Round) {
    $exe = (Get-Item -LiteralPath $cases[$Build]).FullName
    Set-AnalysisProfile (Join-Path $root "$Round-$Build")
    try {
        Start-TestViewer $photo.FullName
        Start-Sleep -Milliseconds 1200
        $process.Refresh()
        $hwnd = $process.MainWindowHandle
        if (!$hwnd -or $process.Path -ne $exe) { throw 'Missing viewer' }
        $old = [ProbeSize]::SetThreadDpiAwarenessContext([IntPtr](-4))
        try {
            if (![ProbeSize]::SetWindowPos($hwnd,[IntPtr]::Zero,16,14,3650,2030,0x14)) { throw 'Resize failed' }
        } finally { [void][ProbeSize]::SetThreadDpiAwarenessContext($old) }
        Start-Sleep -Milliseconds 950
        $window = [Windows.Automation.AutomationElement]::FromHandle($hwnd)
        $button = Find-AnalysisControl 'ViewerToolsButton'
        $invoke = $button.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern)
        $process.Refresh()
        $initial = $process.PrivateMemorySize64
        $timer = [Diagnostics.Stopwatch]::StartNew()
        $invoke.Invoke()
        do {
            $summary = Find-AnalysisControl 'AnalysisSummary'
            if ($summary -and $summary.Current.Name -match '已分析\s*([\d,]+)\s*个预览像素') { break }
            if ($timer.ElapsedMilliseconds -ge 8000) { throw "Missing summary in $Build" }
            Start-Sleep -Milliseconds 10
        } while ($true)
        $elapsed = $timer.Elapsed.TotalMilliseconds
        $pixels = [int]($Matches[1] -replace ',','')
        if ($pixels -le 4194304) { throw "Need a larger canvas, obtained $pixels pixels" }
        Start-Sleep -Milliseconds 1250
        $process.Refresh()
        [pscustomobject]@{
            Build = $Build
            Round = $Round
            Pixels = $pixels
            SummaryMs = [math]::Round($elapsed,1)
            InitialPrivateMiB = [math]::Round($initial/1MB,1)
            SettledPrivateMiB = [math]::Round($process.PrivateMemorySize64/1MB,1)
            PeakWorkingSetMiB = [math]::Round($process.PeakWorkingSet64/1MB,1)
        }
    } finally { Close-TestViewer }
}
$previousEnv = $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR
$names = @($cases.Keys)
$log = Join-Path $root 'analysis.csv'
Write-Output "Raw samples in $log"
try {
    for ($i = 0; $i -lt $Rounds; ++$i) {
        for ($j = 0; $j -lt $names.Count; ++$j) {
            $result = Measure-Analysis $names[($i+$j)%$names.Count] ($i+1)
            if (!$i -and !$j) { $expected = $result.Pixels }
            if ($result.Pixels -ne $expected) { throw "Different analysis area in $($result.Build)" }
            $result | Export-Csv -LiteralPath $log -Append
            Write-Output "$($result.Build) $($i+1) / $Rounds, $($result.Pixels) pixels, $($result.SummaryMs) ms, $($result.SettledPrivateMiB) MiB private"
        }
    }
    if ((Get-FileHash -LiteralPath $photo.FullName).Hash -ne $hash) { throw 'Source changed' }
} finally {
    $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR = $previousEnv
}
