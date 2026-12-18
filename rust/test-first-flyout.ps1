#Requires -Version 7.3
# Open the first analysis flyout after startup, before interacting with other controls.
param(
    [Parameter(Mandatory)][string]$Official,
    [Parameter(Mandatory)][string]$Integration,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe'),
    [ValidateSet('click','invoke','cached')][string]$Action = 'click',
    [ValidateRange(6000,60000)][int[]]$DelayMs = @(8200,11000),
    [ValidateRange(0,10000)][int]$FirstProbeDelayMs = 0
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'bench/AnalysisUi.ps1')
$photo = New-AnalysisFixture $Official $Integration 'first-flyout'
$root = $photo.DirectoryName
function Wait-At([int]$Target) {
    $remaining = $Target - $timer.ElapsedMilliseconds
    if ($remaining -gt 0) { Start-Sleep -Milliseconds $remaining }
    if ($process.HasExited -or ![ViewerForeground]::Matches($process.Id)) { throw 'Viewer lost foreground' }
}
function Open-Control([string]$Id) {
    $node = Find-AnalysisControl $Id
    if (!$node -or !$node.Current.IsEnabled) { throw "Missing $Id" }
    if ($Action -ne 'click') {
        $node.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
    } else {
        Invoke-ViewerInput click $Id
    }
}
$process = $null
function Test-Opening([string]$Build, [int]$Delay, [int]$Index) {
    $exe = if ($Build -eq 'Official') { $Official } else { $Viewer }
    Set-AnalysisProfile (Join-Path $root "$Index-$Build")
    try {
        $timer = [Diagnostics.Stopwatch]::StartNew()
        Start-TestViewer $photo.FullName
        $wait = 1300 - $timer.ElapsedMilliseconds
        if ($wait -gt 0) { Start-Sleep -Milliseconds $wait }
        $process.Refresh()
        $window = [Windows.Automation.AutomationElement]::FromHandle($process.MainWindowHandle)
        Wait-At 3950
        Open-Control 'ViewerToolsButton'
        # An accessibility client can keep an InvokePattern between locating
        # the button and invoking it. Test that sequence independently.
        if ($Action -eq 'cached') {
            Wait-At 4700
            $button = Find-AnalysisControl 'AnalysisAboutValuesButton'
            $pattern = $button.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern)
        } else { Wait-At $Delay }
        if (Find-AnalysisControl 'AnalysisAboutValuesText') { throw 'Unexpected flyout at startup' }
        Wait-At $Delay
        $at = $timer.ElapsedMilliseconds
        if ($Action -eq 'cached') { $pattern.Invoke() } else { Open-Control 'AnalysisAboutValuesButton' }
        $returned = $timer.ElapsedMilliseconds
        # Leave the automation tree alone after Invoke to check whether
        # querying it immediately contributes to focus loss. Keep the same
        # observation window after the pause. It can miss brief openings.
        $probeAt = $returned + $FirstProbeDelayMs
        if ($FirstProbeDelayMs) { Wait-At $probeAt }
        # Sample times are upper bounds on the first visible frame and the
        # first subsequent dismissal. A slow Invoke can miss either event.
        $firstVisible = $null
        $firstMissing = $null
        do {
            if ($process.HasExited -or ![ViewerForeground]::Matches($process.Id)) { throw 'Viewer lost foreground' }
            $visible = $null -ne (Find-AnalysisControl 'AnalysisAboutValuesText')
            if ($visible -and $null -eq $firstVisible) {
                $firstVisible = $timer.ElapsedMilliseconds - $at
            } elseif (!$visible -and $null -ne $firstVisible -and $null -eq $firstMissing) {
                $firstMissing = $timer.ElapsedMilliseconds - $at
            }
            Start-Sleep -Milliseconds 25
        } while ($timer.ElapsedMilliseconds -lt $probeAt + 1150)
        [pscustomobject]@{
            Build = $Build
            Action = $Action
            TargetMs = $Delay
            FirstProbeDelayMs = $FirstProbeDelayMs
            StartMs = $at
            ReturnedMs = $returned
            FirstVisibleMs = $firstVisible
            FirstMissingAfterOpenMs = $firstMissing
            Observed = $null -ne $firstVisible
            OpenAtEnd = $visible
        }
    } finally { Close-TestViewer }
}
$previousEnv = $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR
$log = Join-Path $root 'results.csv'
Write-Output "Raw samples in $log"
try {
    $index = 0
    $failed = 0
    foreach ($delay in $DelayMs) {
        $order = if ($index++ % 2) { 'Rust','Official' } else { 'Official','Rust' }
        foreach ($build in $order) {
            $result = Test-Opening $build $delay $index
            $result | Export-Csv -LiteralPath $log -Append
            Write-Output "$build $Action at $($result.StartMs) ms, observed $($result.Observed), open at end $($result.OpenAtEnd)"
            if (!$result.OpenAtEnd) { $failed++ }
        }
    }
    if ($failed) { throw "$failed first flyouts did not stay open" }
} finally {
    $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR = $previousEnv
}
