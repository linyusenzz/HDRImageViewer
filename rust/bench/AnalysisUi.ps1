# Shared by the analysis performance and first flyout comparisons.
. (Join-Path $PSScriptRoot 'ViewerUi.ps1')
Add-Type -AssemblyName UIAutomationClient
function New-AnalysisFixture([string]$Official, [string]$Integration, [string]$Prefix) {
    if ((Get-Item -LiteralPath $Official).VersionInfo.FileVersion -ne '1.0.50.0' -or
        (Get-Process -Name HdrImageViewer,hdr-image-viewer -ErrorAction SilentlyContinue)) {
        throw 'Expected 1.0.50.0 with no other viewer running.'
    }
    $root = New-Item -ItemType Directory -Path (Join-Path $PSScriptRoot "../target/$Prefix-$([guid]::NewGuid().ToString('N'))")
    Copy-Item -LiteralPath (Join-Path $Integration 'synthetic-hdr-pq-640x320.png') -Destination $root -PassThru
}
function Set-AnalysisProfile([string]$Path) {
    $dir = New-Item -ItemType Directory -Path $Path
    $env:HDRIV_SETTINGS_PATH = Join-Path $dir 'official.json'
    $env:HDRIV_METADATA_CACHE_DIR = Join-Path $dir 'metadata'
    $env:HDR_VIEWER_SETTINGS_DIR = $dir.FullName
}
$analysisControls = @{}
foreach ($id in 'ViewerToolsButton','AnalysisSummary','AnalysisAboutValuesButton','AnalysisAboutValuesText') {
    $analysisControls[$id] = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::AutomationIdProperty,$id)
}
function Find-AnalysisControl([string]$Id) {
    $node = $window.FindFirst([Windows.Automation.TreeScope]::Descendants, $analysisControls[$Id])
    if ($node -and $node.Current.ProcessId -ne $process.Id) { throw "Wrong process for $Id" }
    $node
}
