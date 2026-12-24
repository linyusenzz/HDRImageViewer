#Requires -Version 7.3
# Regression checks for the command bar, inspector and responsive crop preview.
param(
    [Parameter(Mandatory)][string]$Integration,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe'),
    [switch]$Keyboard
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'bench/ViewerUi.ps1')
. (Join-Path $PSScriptRoot 'bench/ViewerSize.ps1')
$exe = (Get-Item -LiteralPath $Viewer).FullName
$root = (New-Item -ItemType Directory -Path (Join-Path $PSScriptRoot ('target\fluent-' + [guid]::NewGuid().ToString('N')))).FullName
$process = $null

function Set-ViewerSize([int]$Width, [int]$Height) {
    if (![ProbeSize]::Resize($process.MainWindowHandle, $Width, $Height)) { throw 'Resize failed' }
    Start-Sleep -Milliseconds 500
}

function Read-ViewerControls([string]$Stage) {
    function Add-Controls($Nodes) {
        foreach ($node in $Nodes) {
            if ($node.automationId) { $controls[$node.automationId] = $node }
            if ($node.children) { Add-Controls $node.children }
        }
    }
    $controls = @{}
    $json = winapp ui inspect -w $process.MainWindowHandle --depth 22 --json
    if ($LASTEXITCODE) { throw "Inspection failed at $Stage" }
    $json | Set-Content -LiteralPath (Join-Path $root "$Stage.json")
    Add-Controls ($json | ConvertFrom-Json).windows.elements
    return $controls
}

$old = $env:HDR_VIEWER_SETTINGS_DIR,$env:HDRIV_METADATA_CACHE_DIR
try {
    $env:HDR_VIEWER_SETTINGS_DIR = $root
    $env:HDRIV_METADATA_CACHE_DIR = Join-Path $root 'cache'
    'language=zh-CN','theme=dark' | Set-Content -LiteralPath (Join-Path $root 'viewer.ini')
    $first = Copy-Item -LiteralPath (Join-Path $Integration 'synthetic-hdr-pq-640x320.png') -Destination (Join-Path $root '1.png') -PassThru
    $second = Copy-Item -LiteralPath (Join-Path $Integration 'thumbnails/transparent-bt709.png') -Destination (Join-Path $root '2.png') -PassThru
    Start-TestViewer $first.FullName $second.FullName
    Assert-ViewerText 'ViewerFileName Text "1.png"'
    $process.Refresh()
    Set-ViewerSize 1190 890
    $nodes = Read-ViewerControls title
    $toggle = $nodes.TopInspectorToggleButton
    if ($toggle.toggleState -ne 'on' -or $toggle.height -ne $nodes.AppTitleBar.height -or
        $toggle.y -ne $nodes.AppTitleBar.y) { throw 'Expected a checked, full-height sidebar command' }
    $columns = @{}
    foreach ($stage in 'before','enabled','restored') {
        if ($stage -ne 'before') { Invoke-ViewerInput invoke SdrWhiteOverrideToggle }
        $state = if ($stage -eq 'enabled') { 'on' } else { 'off' }
        Assert-ViewerText "SdrWhiteOverrideToggle Button `"自定义参考白亮度`" [$state]"
        Invoke-ViewerInput scroll-into-view HdrHeadroomModeSelector
        Start-Sleep -Milliseconds 350
        $nodes = Read-ViewerControls $stage
        foreach ($id in 'HdrPreviewModeSelector','HdrHeadroomModeSelector') {
            $item = $nodes[$id]
            $bounds = "$($item.x)/$($item.width)"
            if ($stage -eq 'before') { $columns[$id] = $bounds }
            if ($item.width -le 0 -or $bounds -ne $columns[$id]) { throw "$id moved at $stage" }
        }
    }
    Set-ViewerSize 1230 820
    Invoke-ViewerInput invoke TopCropButton
    Assert-ViewerText 'CropSize Text'
    $nodes = Read-ViewerControls crop
    $selection = $nodes.CropSize.name
    if ($nodes.SingleLayerHdrSaveAsButton.name -ne '导出整图' -or $nodes.ApplyCropButton.name -ne '保存选区') {
        throw 'Crop and whole-image export must describe their scope'
    }
    foreach ($size in @(@(720,580),@(420,320),@(1230,820))) {
        Set-ViewerSize $size[0] $size[1]
        $nodes = Read-ViewerControls ("crop-" + ($size -join 'x'))
        if (!$selection -or $selection -ne $nodes.CropSize.name -or $nodes.CropSize.isOffscreen -or !$nodes.ApplyCropButton.isEnabled) {
            throw "Lost selection at $size"
        }
        foreach ($id in 'CropTopLeftThumb','CropTopRightThumb','CropBottomLeftThumb','CropBottomRightThumb') {
            if ($nodes[$id].isOffscreen -or $nodes[$id].height -le 0) { throw "$id missing at $size" }
        }
    }
    if ($Keyboard) {
        Add-Type -AssemblyName UIAutomationClient
        Invoke-ViewerInput invoke CancelCropButton
        Assert-ViewerText 'ApplyCropButton' -Absent
        Invoke-ViewerInput send-keys --target OpenImageButton --via send-input RIGHT
        Assert-ViewerText 'ViewerFileName Text "1.png"'
        $focus = [Windows.Automation.AutomationElement]::FocusedElement.Current
        if ($focus.ProcessId -ne $process.Id -or $focus.AutomationId -ne 'TopCropButton') { throw 'Command navigation failed' }
        Invoke-ViewerInput send-keys --target '图片查看区' --via send-input RIGHT
        Assert-ViewerText 'ViewerFileName Text "2.png"'
        Assert-ViewerText 'SingleLayerHdrSaveAsButton Button "导出图片"'
        Invoke-ViewerInput invoke CloseInspectorButton
        Assert-ViewerText 'CloseInspectorButton' -Absent
        $focus = [Windows.Automation.AutomationElement]::FocusedElement.Current
        if ($focus.ProcessId -ne $process.Id -or $focus.AutomationId -ne 'TopInspectorToggleButton') { throw 'Sidebar focus was lost' }
    }
    Close-TestViewer
    $icon = Copy-Item -LiteralPath (Join-Path $Integration 'thumbnails/premultiplied-source.png') -Destination (Join-Path $root 'tiny.png') -PassThru
    Start-TestViewer $icon.FullName
    Assert-ViewerText 'ViewerFileName Text "tiny.png"'
    $process.Refresh()
    Set-ViewerSize 1230 820
    $before = Read-ViewerControls tiny-fit
    Invoke-ViewerInput invoke ZoomOutButton
    Start-Sleep -Milliseconds 400
    $after = Read-ViewerControls tiny-out
    $fit = [double]($before.ZoomLevelText.name.TrimEnd('%').Replace(',','.'))
    $smaller = [double]($after.ZoomLevelText.name.TrimEnd('%').Replace(',','.'))
    if ($fit -le 800 -or $before.ZoomSlider.isEnabled -or [Math]::Abs($fit / 1.25 - $smaller) -gt 0.2) {
        throw "Unexpected automatic zoom step from $fit to $smaller"
    }
    if ($Keyboard) {
        Close-TestViewer
        $gain = Copy-Item -LiteralPath (Join-Path $Integration 'codecs/ultrahdr-Monochrome.jpg') -Destination (Join-Path $root 'gain.jpg') -PassThru
        Start-TestViewer $gain.FullName
        Assert-ViewerText 'ViewerFileName Text "gain.jpg"'
        $process.Refresh()
        Set-ViewerSize 420 320
        Invoke-ViewerInput invoke MoreButton
        Invoke-ViewerInput invoke SingleLayerHdrSaveAsButton --type Button
        Assert-ViewerText 'ExportOptionsScroll'
        Invoke-ViewerInput scroll-into-view ExportTransferSelector
        Invoke-ViewerInput invoke ExportTransferSelector
        Start-Sleep -Milliseconds 300
        Invoke-ViewerInput invoke HLG --type ListItem
        Assert-ViewerText 'ExportHlgPeakBox'
        foreach ($id in 'InputBox','ExportAutoGainWeight','PrimaryButton','CloseButton') {
            Invoke-ViewerInput send-keys --via send-input TAB
            # WinUI may publish a transient unnamed focus node while the
            # ScrollViewer is bringing its child into view. Never resend Tab.
            $deadline = [DateTime]::UtcNow.AddSeconds(3)
            do {
                Start-Sleep -Milliseconds 120
                $focus = [Windows.Automation.AutomationElement]::FocusedElement.Current
                $visible = $focus.ProcessId -eq $process.Id -and $focus.AutomationId -eq $id -and
                    !$focus.IsOffscreen -and $focus.BoundingRectangle.Height -gt 0
            } until ($visible -or [DateTime]::UtcNow -ge $deadline)
            if (!$visible) {
                throw "Expected a visible $id, got $($focus.AutomationId) $($focus.Name) $($focus.ClassName) PID $($focus.ProcessId), offscreen=$($focus.IsOffscreen)"
            }
            Write-Output "Verified focus on $id at $($focus.BoundingRectangle)"
        }
        Invoke-ViewerInput invoke CloseButton
        Assert-ViewerText 'ExportOptionsScroll' -Absent
        Write-Output 'Verified keyboard scrolling through export options at 420 x 320'
    }
    Write-Output "Verified the command bar, reference white, $selection crop and $fit% to $smaller% zoom. Records in $root"
} finally {
    $env:HDR_VIEWER_SETTINGS_DIR,$env:HDRIV_METADATA_CACHE_DIR = $old
    Close-TestViewer
}
