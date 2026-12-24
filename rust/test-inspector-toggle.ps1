#Requires -Version 7.3
# Run on an unobscured zh-CN desktop. Exercise UIA Toggle directly, including
# after the inspector command has moved between the title bar and More.
param(
    [Parameter(Mandatory)][string]$Official,
    [Parameter(Mandatory)][string]$Integration,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe')
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'bench/ViewerUi.ps1')
. (Join-Path $PSScriptRoot 'bench/ViewerSize.ps1')
Add-Type -AssemblyName UIAutomationClient
$reference = Get-Item -LiteralPath $Official
$preview = Get-Item -LiteralPath $Viewer
if ($reference.VersionInfo.FileVersion -ne '1.0.50.0' -or $reference.FullName -eq $preview.FullName) {
    throw 'Expected a distinct 1.0.50.0 reference viewer.'
}
$root = Join-Path $PSScriptRoot ('target\inspector-toggle-' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $root
$photo = Copy-Item -LiteralPath (Join-Path $Integration 'synthetic-hdr-pq-640x320.png') -Destination $root -PassThru
$log = Join-Path $root 'results.csv'
Write-Output "Raw samples in $log"

function Assert-ActiveViewer {
    if ($process.HasExited -or ![ViewerForeground]::Matches($process.Id) -or $window.Current.ProcessId -ne $process.Id) {
        throw "$build viewer exited or lost foreground"
    }
}

function Get-VisibleControl([string]$Id) {
    $query = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::AutomationIdProperty, $Id)
    $found = $null
    foreach ($element in $window.FindAll([Windows.Automation.TreeScope]::Descendants, $query)) {
        $info = $element.Current
        if ($info.ProcessId -ne $process.Id) { throw "Unexpected PID for $Id" }
        if ($info.IsOffscreen -or $info.BoundingRectangle.Width -le 0 -or $info.BoundingRectangle.Height -le 0) { continue }
        # A WinUI overflow item may appear twice in a descendant search.
        # Only merge references to the same UIA element (same runtime ID).
        if ($found -and ![Windows.Automation.Automation]::Compare($found, $element)) {
            throw "Duplicate visible $Id"
        }
        $found = $element
    }
    return $found
}

function Set-ViewerWidth([int]$Width) {
    Assert-ActiveViewer
    if (![ProbeSize]::Resize($hwnd, $Width, 570)) { throw "Cannot resize $build to $Width DIP" }
    Start-Sleep -Milliseconds 550
    $dpi = [ProbeSize]::GetDpiForWindow($hwnd)
    if (!$dpi -or [math]::Abs($window.Current.BoundingRectangle.Width - $Width*$dpi/96) -gt 1) {
        throw "$build did not reach $Width DIP"
    }
}

function Wait-Inspector([bool]$Visible) {
    $deadline = [datetime]::UtcNow.AddSeconds(5)
    do {
        Start-Sleep -Milliseconds 120
        Assert-ActiveViewer
        try {
            $selector = $null -ne (Get-VisibleControl 'InspectorSectionSelector')
            $close = $null -ne (Get-VisibleControl 'CloseInspectorButton')
            if ($selector -eq $Visible -and $close -eq $Visible -and
                (Get-VisibleControl 'ViewerFileName').Current.Name -ceq $photo.Name) { return }
        } catch [Windows.Automation.ElementNotAvailableException] { continue }
    } while ([datetime]::UtcNow -lt $deadline)
    throw "$build expected inspector visible=$Visible, selector=$selector, close button=$close"
}

function Test-InspectorState([string]$Step, [bool]$Visible, [switch]$Overflow, [switch]$Toggle) {
    Wait-Inspector $Visible
    if ($Overflow) {
        if (Get-VisibleControl 'TopInspectorToggleButton') { throw "$build inspector already visible before More at $Step" }
        $more = Get-VisibleControl 'MoreButton'
        Assert-ActiveViewer
        $more.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
        Start-Sleep -Milliseconds 500
        Assert-ActiveViewer
        $bar = (Get-VisibleControl 'ViewerCommandBar').GetCurrentPattern([Windows.Automation.ExpandCollapsePattern]::Pattern)
        if ($bar.Current.ExpandCollapseState -ne [Windows.Automation.ExpandCollapseState]::Expanded) {
            throw "$build did not expand More at $Step"
        }
    }
    $item = Get-VisibleControl 'TopInspectorToggleButton'
    if (!$item -or !$item.Current.IsEnabled) { throw "$build missing enabled inspector toggle at $Step" }
    $pattern = $null
    $state = if ($item.TryGetCurrentPattern([Windows.Automation.TogglePattern]::Pattern, [ref]$pattern)) {
        $pattern.Current.ToggleState.ToString()
    } else { 'Missing' }
    $name = $item.Current.Name
    $help = $item.Current.HelpText
    [pscustomobject]@{
        Build = $build; Step = $Step; Overflow = $Overflow.IsPresent
        PanelVisible = $Visible; Class = $item.Current.ClassName
        ToggleState = $state; Name = $name; HelpText = $help
    } | Export-Csv -LiteralPath $log -Append
    Write-Output "$build $Step panel=$Visible state=$state help=$help"
    $expected = if ($Visible) { 'On' } else { 'Off' }
    $panelName = if ($build -eq 'Rust') { '侧栏' } else { '详情栏' }
    $tip = if ($Visible) { "隐藏$panelName (I)" } else { "显示$panelName (I)" }
    if ($state -cne $expected -or $name -cne "切换$panelName" -or $item.Current.ControlType -ne [Windows.Automation.ControlType]::Button) {
        throw "$build expected 切换$panelName [$expected] at $Step, got $name [$state]"
    }
    # The release leaves UIA HelpText empty. Preserve the preview's existing
    # state-specific instructions in the overflow menu.
    if (($help -or ($build -eq 'Rust' -and $Overflow)) -and $help -cne $tip) {
        throw "$build expected $tip at $Step, got '$help'"
    }
    if ($Toggle) {
        Assert-ActiveViewer
        $pattern.Toggle()
        Start-Sleep -Milliseconds 500
        Wait-Inspector (!$Visible)
        if ($Overflow -and (Get-VisibleControl 'SettingsNavigationItem')) { throw "$build More remained open at $Step" }
    } elseif ($Overflow) {
        Assert-ActiveViewer
        $bar.Collapse()
    }
}

$process = $null
$old = $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR
try {
    foreach ($build in 'Official','Rust') {
        if (Get-Process -Name HdrImageViewer,hdr-image-viewer,$reference.BaseName,$preview.BaseName -ErrorAction SilentlyContinue) {
            throw 'A viewer is already running. Refusing to redirect input.'
        }
        $dir = (New-Item -ItemType Directory -Path (Join-Path $root $build)).FullName
        $env:HDRIV_SETTINGS_PATH = Join-Path $dir 'official.json'
        $env:HDRIV_METADATA_CACHE_DIR = Join-Path $dir 'metadata'
        $env:HDR_VIEWER_SETTINGS_DIR = Join-Path $dir 'prefs'
        $exe = if ($build -eq 'Official') { $reference.FullName } else { $preview.FullName }
        Start-TestViewer $photo.FullName
        Start-Sleep -Milliseconds 1600
        $process.Refresh()
        $hwnd = $process.MainWindowHandle
        $window = [Windows.Automation.AutomationElement]::FromHandle($hwnd)
        Set-ViewerWidth 420
        Test-InspectorState 'narrow-off' $false -Overflow -Toggle
        Test-InspectorState 'narrow-on' $true -Overflow -Toggle
        Set-ViewerWidth 1320
        Test-InspectorState 'wide-off' $false
        Set-ViewerWidth 570
        Test-InspectorState 'resized-off' $false -Overflow -Toggle
        Set-ViewerWidth 1320
        Test-InspectorState 'wide-on' $true
        Set-ViewerWidth 420
        Test-InspectorState 'resized-on' $true -Overflow -Toggle
        Test-InspectorState 'final-off' $false -Overflow
        Close-TestViewer
    }
} finally {
    $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR = $old
    Close-TestViewer
}
