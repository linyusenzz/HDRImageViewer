#Requires -Version 7.3
# Verify that refreshing a gain-map comparison leaves its controls and flyout intact.
param(
    [Parameter(Mandatory)][string]$Official,
    [Parameter(Mandatory)][string]$Integration,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe')
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'bench/AnalysisUi.ps1')
$reference = Get-Item -LiteralPath $Official
$preview = Get-Item -LiteralPath $Viewer
if ($reference.VersionInfo.FileVersion -ne '1.0.50.0' -or $reference.FullName -eq $preview.FullName) {
    throw 'Provide the 1.0.50.0 reference and a separate Rust viewer.'
}
$root = New-Item -ItemType Directory -Path (Join-Path $PSScriptRoot ('target/gamut-refresh-' + [guid]::NewGuid().ToString('N')))
$photo = Copy-Item -LiteralPath (Join-Path $Integration 'codecs/ultrahdr-Monochrome.jpg') -Destination $root -PassThru
$hash = (Get-FileHash -LiteralPath $photo.FullName).Hash
$controls = 'RefreshGamutButton','GamutComparisonToggle','GamutDarkFilter'
$retained = 'GamutSdrLayerToggle','GamutAlternateLayerToggle','GamutAboutButton'
foreach ($id in ($controls + $retained + 'InspectorGamutTab' + 'GamutSummaryText' + 'GamutAboutDescriptionText')) {
    $analysisControls[$id] = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::AutomationIdProperty,$id)
}

function Wait-GamutReady([string]$Content) {
    $deadline = [datetime]::UtcNow.AddSeconds(8)
    do {
        Start-Sleep -Milliseconds 100
        if ($process.HasExited) { throw "$build exited during analysis" }
        $summary = Find-AnalysisControl 'GamutSummaryText'
        if ($summary -and $summary.Current.Name.Contains($Content)) {
            $ready = $true
            foreach ($id in $controls) {
                if (!(Find-AnalysisControl $id).Current.IsEnabled) { $ready = $false }
            }
            if ($ready) { return }
        }
    } while ([datetime]::UtcNow -lt $deadline)
    throw "$build did not finish analysis with $Content and enabled controls"
}

$old = $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR
$process = $null
try {
    foreach ($build in 'official','rust') {
        if (Get-Process -Name HdrImageViewer,hdr-image-viewer -ErrorAction SilentlyContinue) {
            throw 'A viewer is already running.'
        }
        $exe = if ($build -eq 'official') { $reference.FullName } else { $preview.FullName }
        Set-AnalysisProfile (Join-Path $root $build)
        Start-TestViewer $photo.FullName
        $deadline = [datetime]::UtcNow.AddSeconds(8)
        $window = $null
        do {
            Start-Sleep -Milliseconds 100
            $process.Refresh()
            if ($process.HasExited) { throw "$build exited at startup" }
            if ($process.MainWindowHandle) {
                $window = [Windows.Automation.AutomationElement]::FromHandle($process.MainWindowHandle)
                if (Find-AnalysisControl 'InspectorGamutTab') { break }
            }
        } while ([datetime]::UtcNow -lt $deadline)
        if (!$window -or !(Find-AnalysisControl 'InspectorGamutTab')) { throw "$build inspector unavailable" }
        Invoke-ViewerInput invoke InspectorGamutTab
        Wait-GamutReady '可实现色度'
        Invoke-ViewerInput invoke GamutComparisonToggle
        Wait-GamutReady 'HDR:'
        $nodes = @{}
        $identity = @{}
        foreach ($id in ($controls + $retained)) {
            $node = Find-AnalysisControl $id
            if (!$node) { throw "$build missing $id before refresh" }
            $nodes[$id] = $node
            $identity[$id] = $node.GetRuntimeId() -join ','
        }
        if ($nodes.GamutSdrLayerToggle.Current.Name -ne 'SDR Base' -or
            $nodes.GamutAlternateLayerToggle.Current.Name -ne 'HDR Alternate Image') {
            throw "$build unexpected layer names"
        }
        # Cache the patterns before refresh. A replacement with the same
        # AutomationId must not be able to hide a lost accessibility handle.
        $invoke = [Windows.Automation.InvokePattern]::Pattern
        $refresh = $nodes.RefreshGamutButton.GetCurrentPattern($invoke)
        $about = $nodes.GamutAboutButton.GetCurrentPattern($invoke)
        if (![ViewerForeground]::Matches($process.Id)) { throw "$build lost foreground" }
        $refresh.Invoke()
        $deadline = [datetime]::UtcNow.AddSeconds(2)
        do {
            $busy = !$nodes.RefreshGamutButton.Current.IsEnabled
        } while (!$busy -and [datetime]::UtcNow -lt $deadline)
        if (!$busy) { throw "$build missed the active refresh interval" }
        foreach ($id in 'GamutComparisonToggle','GamutDarkFilter') {
            if ($nodes[$id].Current.IsEnabled) { throw "$build $id enabled during refresh" }
        }
        foreach ($id in $retained) {
            if (!$nodes[$id].Current.IsEnabled) { throw "$build lost $id during refresh" }
        }
        $about.Invoke()
        Start-Sleep -Milliseconds 900
        $help = Find-AnalysisControl 'GamutAboutDescriptionText'
        if (!$help -or !$help.Current.Name.Contains('仅适用于 Gain Map 图片')) {
            throw "$build comparison help did not stay open"
        }
        Invoke-ViewerInput send-keys --via send-input 'ESC'
        Wait-GamutReady 'HDR:'
        if (Find-AnalysisControl 'GamutAboutDescriptionText') { throw "$build failed to dismiss help" }
        foreach ($id in $retained) {
            if (((Find-AnalysisControl $id).GetRuntimeId() -join ',') -ne $identity[$id]) {
                throw "$build replaced $id while analyzing"
            }
        }
        Close-TestViewer
        if ((Get-FileHash -LiteralPath $photo.FullName).Hash -ne $hash) { throw "$build changed the source" }
        Write-Output "Verified $build refresh, layer names, control identity, comparison flyout and source hash"
    }
} finally {
    try { Close-TestViewer } finally {
        $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR = $old
    }
}
