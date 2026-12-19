#Requires -Version 7.3
# Exercise both viewers on the same real directory. Only PID-scoped UI
# Automation lookups and InvokePattern calls are used (no physical keys).
param(
    [Parameter(Mandatory)][string]$Official,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe'),
    [switch]$RustFirst
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'bench/ViewerUi.ps1')
Add-Type -AssemblyName UIAutomationClient,System.Drawing
$reference = Get-Item -LiteralPath $Official
$preview = Get-Item -LiteralPath $Viewer
if ($reference.VersionInfo.FileVersion -ne '1.0.50.0' -or $reference.FullName -eq $preview.FullName) {
    throw 'Expected a different 1.0.50.0 reference executable.'
}

function Get-AlbumControl([string]$Id) {
    $process.Refresh()
    if ($process.HasExited) { throw "Viewer PID $($process.Id) exited" }
    $property = [Windows.Automation.AutomationElement]::AutomationIdProperty
    $query = [Windows.Automation.PropertyCondition]::new($property, $Id)
    $element = $window.FindFirst([Windows.Automation.TreeScope]::Descendants, $query)
    if ($element -and $element.Current.ProcessId -ne $process.Id) { throw "Wrong PID for $Id" }
    return $element
}

function Read-Album([string]$Scenario, [string]$Start, [int]$Count) {
    if (Get-Process -Name HdrImageViewer,hdr-image-viewer,$preview.BaseName -ErrorAction SilentlyContinue) {
        throw 'Close existing viewers before the comparison.'
    }
    $settings = Join-Path $root "$build-$Scenario"
    $null = New-Item -ItemType Directory -Path $settings
    $env:HDRIV_SETTINGS_PATH = Join-Path $settings 'official.json'
    $env:HDRIV_METADATA_CACHE_DIR = Join-Path $settings 'metadata'
    $env:HDR_VIEWER_SETTINGS_DIR = Join-Path $settings 'prefs'
    try {
        Start-TestViewer (Join-Path $root "$Scenario\$Start")
        $handleDeadline = [datetime]::UtcNow.AddSeconds(5)
        do {
            Start-Sleep -Milliseconds 150
            $process.Refresh()
            if ($process.HasExited) { throw "$build $Scenario viewer exited before creating a window." }
        } while ($process.MainWindowHandle -eq [IntPtr]::Zero -and [datetime]::UtcNow -lt $handleDeadline)
        if ($process.MainWindowHandle -eq [IntPtr]::Zero) { throw "$build $Scenario missing main window handle." }
        $window = [Windows.Automation.AutomationElement]::FromHandle($process.MainWindowHandle)
        $last = ''
        for ($i=1; $i -le $Count; $i++) {
            $deadline = [datetime]::UtcNow.AddSeconds(5)
            $ready = $false
            do {
                Start-Sleep -Milliseconds 140
                try {
                    $position = (Get-AlbumControl FolderPositionText).Current.Name
                    $name = (Get-AlbumControl ViewerFileName).Current.Name
                    $ready = $name -and $name -cne $last -and $position -match '^\d+ / \d+$' -and $position -ne '0 / 0'
                    if ($i -gt 1) { $ready = $ready -and $position -eq "$i / $Count" }
                } catch [Windows.Automation.ElementNotAvailableException] { continue }
            } while (!$ready -and [datetime]::UtcNow -lt $deadline)
            if (!$ready) { throw "$build $Scenario timeout at index $i ($name, $position)" }
            if ($i -eq 1 -and $Count -gt 1 -and $position -ne "1 / $Count") {
                throw "$build $Scenario opened $Start at $position instead of 1 / $Count"
            }
            $last = $name
            $record = [pscustomobject]@{Build=$build; Album=$Scenario; Step=$i; Position=$position; File=$name}
            $record | Export-Csv -LiteralPath $log -Append
            Write-Output "$build $Scenario $position $name"
            if ($i -lt $Count) {
                $button = Get-AlbumControl NextImageButton
                if (!$button -or !$button.Current.IsEnabled) { throw 'Next button unavailable' }
                $button.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
            }
        }
    } finally { Close-TestViewer }
}

$root = (New-Item -ItemType Directory -Path (Join-Path $PSScriptRoot ('target\folder-' + [guid]::NewGuid().ToString('N')))).FullName
$log = Join-Path $root 'results.csv'
Write-Output "Samples and results in $root"
$albums = [ordered]@{
    Mixed = @('中.png','IMG-1.png','IMG1.png','国.png','Z.png','2.png','1.png','A.png','IMG_1.png','02.png','10.png')
    WidthKana = @('アa.png','あb.png','あ_2.png','ア_1.png','（1）.png','(2).png','Ａb.png','ac.png','Ａ1.png','a2.png')
    Numeric = @('X0001.png','X01.png','X1.png')
    Accent = @('École.png','Z.png')
}
foreach ($scenario in $albums.Keys) {
    $album = New-Item -ItemType Directory -Path (Join-Path $root $scenario)
    $width = 32
    foreach ($file in $albums[$scenario]) {
        $bitmap = [Drawing.Bitmap]::new($width++,24)
        try { $bitmap.Save((Join-Path $album $file), [Drawing.Imaging.ImageFormat]::Png) }
        finally { $bitmap.Dispose() }
    }
}
foreach ($alt in 'Numeric\x0001.png','Accent\école.png') {
    if (!(Test-Path -LiteralPath (Join-Path $root $alt))) { throw 'Use a case-insensitive test directory.' }
}
$old = $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR
$process = $null
try {
    $order = if ($RustFirst) { 'Rust','Official' } else { 'Official','Rust' }
    foreach ($build in $order) {
        $exe = if ($build -eq 'Rust') { $preview.FullName } else { $reference.FullName }
        Read-Album 'Mixed' '1.png' $albums.Mixed.Count
        Read-Album 'WidthKana' '(2).png' $albums.WidthKana.Count
        Read-Album 'Numeric' 'x0001.png' 1
        Read-Album 'Accent' 'école.png' 1
    }
} finally {
    $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR = $old
}
$rows = Import-Csv -LiteralPath $log
$expected = @($rows | Where-Object Build -eq 'Official')
$actual = @($rows | Where-Object Build -eq 'Rust')
if ($expected.Count -ne $actual.Count -or $expected.Count -eq 0) {
    throw "Different number of recorded album steps. See $log"
}
for ($i=0; $i -lt $expected.Count; $i++) {
    $a = $expected[$i]
    $b = $actual[$i]
    $count = $albums[$a.Album].Count
    if ($a.Position -notlike "* / $count" -or $a.Position -ne $b.Position -or $a.File -ine $b.File) {
        throw "Different album order or count at $($a.Album) $($a.Step). See $log"
    }
}
Write-Output 'Verified release order, fullwidth/kana collation, numeric ties and case-insensitive open'
