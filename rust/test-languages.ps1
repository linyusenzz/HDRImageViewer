#Requires -Version 7.0
# Run on an interactive desktop with winapp. All settings and input are disposable.
param(
    [Parameter(Mandatory)][string]$Integration,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe')
)
$ErrorActionPreference = 'Stop'
$null = Get-Command winapp -ErrorAction Stop
$exe = (Get-Item -LiteralPath $Viewer).FullName
. (Join-Path $PSScriptRoot 'bench/ViewerUi.ps1')
. (Join-Path $PSScriptRoot 'bench/ViewerSize.ps1')
$languages = [ordered]@{}
foreach ($line in Get-Content -LiteralPath (Join-Path $PSScriptRoot 'strings/languages.txt')) {
    $tag,$name = $line.Split('|')
    $languages[$tag] = $name
}
function Read-Translation([string]$Tag) {
    [xml]$file = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot "../Strings/$Tag/Resources.resw")
    $labels = @{}
    foreach ($node in $file.root.data) { $labels[$node.name] = $node.value }
    return $labels
}
function Confirm-Labels([string[]]$Labels) {
    $end = [datetime]::UtcNow.AddSeconds(7)
    do {
        Start-Sleep -Milliseconds 350
        if ($process.HasExited) { throw "Viewer exited with $($process.ExitCode)" }
        $tree = winapp ui inspect -a $process.Id --depth 15 | Out-String -Width 500
        $text = $tree -replace '\s+', ''
        $missing = @($Labels | Where-Object { !$text.Contains(($_ -replace '\s+', '')) })
        if (!$LASTEXITCODE -and !$missing) { return }
    } while ([datetime]::UtcNow -lt $end)
    throw "Missing UI labels in $tag - $missing. Last UI tree: $tree"
}
function Restart-TestViewer {
    $previous = $process.Id
    Invoke-ViewerInput invoke RestartNowButton
    if (!$process.WaitForExit(8000) -or $process.ExitCode -ne 0) { throw 'Failed to close previous language' }
    $child = @(Get-CimInstance -ClassName Win32_Process -Filter "ParentProcessId=$previous and name='hdr-image-viewer.exe'" |
        Where-Object { $_.ExecutablePath -eq $exe -and $_.CommandLine.Contains($image) })
    if ($child.Count -ne 1) { throw 'Could not identify restarted viewer with original file' }
    $script:process = Get-Process -Id $child[0].ProcessId
    # Hold a process handle so ExitCode stays available after the child exits.
    $null = $process.Handle
    if (!$process.WaitForInputIdle(10000)) { throw 'Restart did not create a window' }
}
$old = $env:HDR_VIEWER_SETTINGS_DIR
$root = Join-Path ([IO.Path]::GetTempPath()) ('hdr-languages-' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $root
$process = $null
try {
    $env:HDR_VIEWER_SETTINGS_DIR = $root
    $ini = Join-Path $root 'viewer.ini'
    $image = Join-Path $root 'sample {1}.jpg'
    Copy-Item -LiteralPath (Join-Path $Integration 'codecs\ultrahdr-Rgb.jpg') -Destination $image
    $hash = (Get-FileHash -LiteralPath $image).Hash
    $tags = @($languages.Keys)
    [IO.File]::WriteAllText($ini,"language=$($tags[0])")
    Start-TestViewer $image
    for ($i = 0; $i -lt $tags.Count; $i++) {
        $tag = $tags[$i]
        $t = Read-Translation $tag
        Confirm-Labels @('sample {1}.jpg', 'ViewerMoreButton', 'ImageStatusText', $t['InspectorTabDetails.Text'], $t['InspectorTabAnalysis.Text'], $t['ViewerCommandExport'])
        $process.Refresh()
        if (!$process.MainWindowTitle.Contains($t['AppTitle'])) { throw "Wrong title for $tag" }
        Invoke-ViewerInput invoke SingleLayerHdrSaveAsButton
        Confirm-Labels @('ExportModeSelector', 'ExportTransferSelector', 'PrimaryButton',
            $t['SaveAsDialogTitle'], $t['SaveAsDialogExportMode'], $t['SaveAsDialogSingleLayerCurve'],
            $t['SaveAsDialogContinue'], $t['SaveAsDialogAutoGainMapWeight'], $t['CropCancel'])
        Invoke-ViewerInput invoke CloseButton
        Start-Sleep -Milliseconds 400
        if (![ProbeSize]::Resize($process.MainWindowHandle, 420, 570)) { throw "Could not shrink window for $tag" }
        Start-Sleep -Milliseconds 550
        Invoke-ViewerInput click ViewerMoreButton
        $items = foreach ($key in 'ViewerCommandOpen','ViewerCommandCrop','ViewerCommandExport','ViewerCommandInfo','ViewerCommandAnalysis','NavSettings','NavAbout') {
            'MenuItem "' + $t[$key] + '"'
        }
        Confirm-Labels $items
        Write-Output "Verified $tag menu at 420 DIP"

        if ($tag -eq 'zh-CN') {
            Invoke-ViewerInput click $t['ViewerCommandInfo'] --type MenuItem
            Confirm-Labels @('InspectorSectionSelector','CloseInspectorButton')
            Invoke-ViewerInput click ViewerMoreButton
            Confirm-Labels $items
        }
        if ($tag -in 'zh-CN','fr-FR') {
            Invoke-ViewerInput invoke $t['NavAbout'] --type MenuItem
            Confirm-Labels @('WeiboProfileLink',$t['AboutPageTitle.Text'],$t['AboutAppName.Text'],($t['AboutVersionFormat'] -f 'Rust Preview'))
            Invoke-ViewerInput invoke SettingsBackButton
            Confirm-Labels @('ViewerMoreButton')
            if ($tag -eq 'zh-CN') {
                # A narrow inspector survives page navigation. Closing it also
                # changes the preference used by the next wide layout.
                Confirm-Labels @('InspectorSectionSelector','CloseInspectorButton')
                Invoke-ViewerInput invoke CloseInspectorButton
                Assert-ViewerText 'InspectorSectionSelector' -Absent
                if ('inspector=false' -notin (Get-Content -LiteralPath $ini)) { throw 'Narrow inspector close was lost' }
                if (![ProbeSize]::Resize($process.MainWindowHandle, 1320, 840)) { throw 'Could not widen inspector test' }
                Confirm-Labels @('TopInspectorToggleButton')
                Assert-ViewerText 'InspectorSectionSelector' -Absent
                Invoke-ViewerInput invoke TopInspectorToggleButton
                Confirm-Labels @('InspectorSectionSelector')
                if ('inspector=true' -notin (Get-Content -LiteralPath $ini)) { throw 'Wide inspector open was lost' }
            }
            Invoke-ViewerInput invoke ViewerMoreButton
            Confirm-Labels @('MenuItem "' + $t['NavSettings'] + '"')
        }
        Invoke-ViewerInput invoke $t['NavSettings'] --type MenuItem
        if (![ProbeSize]::Resize($process.MainWindowHandle, 1320, 840)) { throw "Could not expand window for $tag" }
        Confirm-Labels @('LanguageSelector',$t['SettingsPageTitle.Text'],$t['SettingsLanguageSelector.Header'],$t['SettingsThemeSelector.Header'],$t['SettingsTouchpadGesturesToggle.Header'])
        if ($i + 1 -lt $tags.Count) {
            $next = $tags[$i+1]
            $choice = $languages[$next]
        } else {
            $next = 'system'
            $choice = $t['SettingsThemeSystem']
        }
        Invoke-ViewerInput invoke LanguageSelector
        Start-Sleep -Milliseconds 350
        Invoke-ViewerInput invoke $choice --type ListItem
        Confirm-Labels @('RestartNowButton',$t['SettingsRestartNow.Content'],$t['SettingsLanguageRestartTip.Text'])
        if ("language=$next" -notin (Get-Content -LiteralPath $ini)) { throw 'Language selection was lost' }
        Write-Output "Verified $tag viewer, export and settings. Selected $next"
        Restart-TestViewer
    }
    Confirm-Labels @('sample {1}.jpg','ViewerMoreButton','ImageStatusText')
    if ((Get-FileHash -LiteralPath $image).Hash -ne $hash) { throw 'Input changed' }
    Write-Output 'Verified restart to system language, original file and hash'
} finally {
    $env:HDR_VIEWER_SETTINGS_DIR = $old
    Close-TestViewer
    foreach ($file in @($image,$ini)) {
        if ($file -and (Test-Path -LiteralPath $file -PathType Leaf)) { Remove-Item -LiteralPath $file }
    }
    if (!(Get-ChildItem -LiteralPath $root -Force)) { [IO.Directory]::Delete($root,$false) }
}
