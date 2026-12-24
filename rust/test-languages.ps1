#Requires -Version 7.0
# Run on an interactive desktop with winapp. All settings and input are disposable.
param(
    [Parameter(Mandatory)][string]$Integration,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe'),
    [switch]$ClickAfterEscape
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
# CommandBar exposes the accessible names set in HomePage.xaml.cs in both
# layouts. The shorter labels on the buttons can differ from these names.
$commands = [ordered]@{
    OpenImageButton = 'ToolbarOpenImage'
    TopCropButton = 'TopToolbarCrop'
    SingleLayerHdrSaveAsButton = 'ToolbarSingleLayerSaveAs'
    TopInspectorToggleButton = 'TopToolbarToggleInspector'
    ViewerToolsButton = 'ToolbarViewerTools'
    BatchExportButton = 'TopToolbarBatchExport'
    ReloadImageButton = 'ToolbarReloadImage'
    SettingsNavigationItem = 'NavSettings'
    AboutNavigationItem = 'NavAbout'
}
function Read-Translation([string]$Tag) {
    [xml]$file = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot "../Strings/$Tag/Resources.resw")
    $labels = @{}
    foreach ($node in $file.root.data) { $labels[$node.name] = $node.value }
    if ($Tag -eq 'zh-CN') {
        $labels.TopToolbarCrop = '裁剪'
        $labels.TopToolbarToggleInspector = '切换侧栏'
    }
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
function Confirm-TitleCommands {
    # In a popup the text inspector can replace an ID with a shortened slug.
    # Read the original AutomationId and untruncated name from the JSON tree.
    function Read-Buttons($Nodes) {
        foreach ($node in $Nodes) {
            if ($node.type -eq 'Button' -and !$node.isOffscreen -and
                $node.width -gt 0 -and $node.height -gt 0 -and $node.automationId -in $commands.Keys) {
                $node
            }
            if ($node.children) { Read-Buttons $node.children }
        }
    }
    $end = [datetime]::UtcNow.AddSeconds(7)
    do {
        Start-Sleep -Milliseconds 350
        if ($process.HasExited) { throw "Viewer exited during $tag command bar test" }
        $tree = winapp ui inspect -a $process.Id --depth 15 --json | ConvertFrom-Json
        $buttons = @(Read-Buttons $tree.windows.elements)
        $missing = @($commands.Keys | Where-Object { $_ -cnotin $buttons.automationId })
        if (!$LASTEXITCODE -and !$missing) { break }
    } while ([datetime]::UtcNow -lt $end)
    if ($LASTEXITCODE -or $missing) { throw "Missing $tag command buttons at 420 DIP - $missing" }
    foreach ($button in $buttons) {
        $id = $button.automationId
        $expected = $t[$commands[$id]]
        if (!$expected -or $button.name -cne $expected) {
            throw "Expected $tag $id '$expected', got '$($button.name)'"
        }
    }
}
function Test-ImageMenu {
    function Read-MenuRows($Nodes) {
        foreach ($node in $Nodes) {
            # WinUI also exposes the system menu at the top left of the
            # window. Its localized MenuItem is unrelated to the image.
            if ($node.type -eq 'MenuBar' -and $node.automationId -eq 'SystemMenuBar') { continue }
            if ($node.type -eq 'MenuItem' -and !$node.isOffscreen) { $node }
            if ($node.children) { Read-MenuRows $node.children }
        }
    }
    $canvas = if ($tag -eq 'zh-CN') { '图片查看区' } else { $t['SurfaceImageCanvas'] }
    Invoke-ViewerInput send-keys --target $canvas --via send-input 'SHIFT+F10'
    # Only the JSON inspector preserves long labels, including the French shortcut.
    $end = [datetime]::UtcNow.AddSeconds(7)
    do {
        Start-Sleep -Milliseconds 350
        if ($process.HasExited) { throw "Viewer exited during $tag menu test" }
        $tree = winapp ui inspect -a $process.Id --depth 15 --json | ConvertFrom-Json
        $rows = @(Read-MenuRows $tree.windows.elements)
        if (!$LASTEXITCODE -and $rows.Count -eq $imageMenu.Count) { break }
    } while ([datetime]::UtcNow -lt $end)
    if ($LASTEXITCODE -or $rows.Count -ne $imageMenu.Count) {
        throw "Unexpected $tag context menu items ($($rows.Count)): $($rows.name -join ', ')"
    }
    $scale = [ProbeSize]::GetDpiForWindow($process.MainWindowHandle) / 96.0
    $widths = for ($i = 0; $i -lt $imageMenu.Count; $i++) {
        $row = $rows[$i]
        $item = $imageMenu[$i]
        $expected = $t[$item.GetAttribute('x:Uid')]
        if (($row.name -replace '\s+', ' ') -cne $expected -or $row.width -le 0 -or $row.height -le 0) {
            throw "Expected visible $tag command '$expected', got '$($row.name)'"
        }
        [math]::Round($row.width / $scale)
    }
    Write-Output "Verified $tag image menu shortcuts at 420 DIP, row widths in DIP $($widths -join ', ')"
    Invoke-ViewerInput send-keys --via send-input 'ESC'
    # Wait for the dismiss layer to release pointer input before opening More.
    Start-Sleep -Milliseconds 400
    $tree = winapp ui inspect -a $process.Id --depth 15 --json | ConvertFrom-Json
    if ($LASTEXITCODE -or !$tree.windows -or @(Read-MenuRows $tree.windows.elements).Count) {
        throw "Image menu did not dismiss for $tag"
    }
}
function Restart-TestViewer {
    $previous = $process.Id
    Invoke-ViewerInput invoke RestartNowButton
    if (!$process.WaitForExit(8000) -or $process.ExitCode -ne 0) { throw 'Failed to close previous language' }
    $exeName = [IO.Path]::GetFileName($exe).Replace("'", "''")
    $child = @(Get-CimInstance -ClassName Win32_Process -Filter "ParentProcessId=$previous and name='$exeName'" |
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
    [xml]$homePage = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot '../Pages/HomePage.xaml')
    $imageMenu = $homePage.SelectNodes("//*[local-name()='MenuFlyoutItem' and starts-with(@*[local-name()='Uid'],'ContextMenu')]")
    if ($imageMenu.Count -ne 6) { throw 'Expected six image context commands' }
    [IO.File]::WriteAllText($ini,"language=$($tags[0])")
    Start-TestViewer $image
    for ($i = 0; $i -lt $tags.Count; $i++) {
        $tag = $tags[$i]
        $t = Read-Translation $tag
        Confirm-Labels @('sample {1}.jpg', 'MoreButton Button', 'ImageStatusText', $t['InspectorTabDetails.Text'], $t['InspectorTabAnalysis.Text'], $t['ToolbarSingleLayerSaveAs'])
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
        Test-ImageMenu
        # Keep the mouse sequence reproducible independently of label tests.
        if ($ClickAfterEscape) { Invoke-ViewerInput click MoreButton }
        else { Invoke-ViewerInput invoke MoreButton }
        Confirm-TitleCommands
        Write-Output "Verified $tag menu at 420 DIP with all nine command names and IDs"

        if ($tag -eq 'zh-CN') {
            Invoke-ViewerInput click TopInspectorToggleButton --type Button
            Confirm-Labels @('InspectorSectionSelector','CloseInspectorButton')
            Invoke-ViewerInput click MoreButton
            Confirm-TitleCommands
        }
        if ($tag -in 'zh-CN','fr-FR') {
            Invoke-ViewerInput invoke AboutNavigationItem --type Button
            Confirm-Labels @('WeiboProfileLink',$t['AboutPageTitle.Text'],$t['AboutAppName.Text'],($t['AboutVersionFormat'] -f 'Rust Preview'))
            Invoke-ViewerInput invoke PART_BackButton
            Confirm-Labels @('MoreButton Button')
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
            Invoke-ViewerInput invoke MoreButton
            Confirm-Labels @('Button "' + $t['NavSettings'] + '"')
        }
        Invoke-ViewerInput invoke SettingsNavigationItem --type Button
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
    Confirm-Labels @('sample {1}.jpg','MoreButton Button','ImageStatusText')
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
