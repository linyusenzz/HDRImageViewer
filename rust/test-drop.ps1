#Requires -Version 7.3
# Run on an unobscured zh-CN desktop. Drag only from the temporary test
# surface to the verified viewer. The clipboard is never used.
param(
    [Parameter(Mandatory)][string]$Official,
    [Parameter(Mandatory)][string]$Integration,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe'),
    [switch]$ImagesOnly,
    [switch]$RustFirst,
    [ValidateSet('Official','Rust')][string]$Child,
    [guid]$RunId = [guid]::NewGuid()
)
$ErrorActionPreference = 'Stop'
$root = Join-Path $PSScriptRoot ('target\drop-' + $RunId.ToString('N'))
$log = Join-Path $root 'results.csv'
if (!$Child) {
    # Each viewer gets a fresh shell data source. Reusing a source process
    # across WinUI windows can report no accepted operation on the second run.
    $null = New-Item -ItemType Directory -Path $root
    Write-Output "Raw samples in $log"
    $builds = if ($RustFirst) {'Rust','Official'} else {'Official','Rust'}
    foreach ($build in $builds) {
        $arguments = @('-NoLogo','-NoProfile','-NonInteractive','-File',$PSCommandPath,
            '-Official',$Official,'-Viewer',$Viewer,'-Integration',$Integration,
            '-Child',$build,'-RunId',$RunId.ToString('N'))
        if ($ImagesOnly) { $arguments += '-ImagesOnly' }
        & pwsh @arguments
        if ($LASTEXITCODE) { throw "$build shell drop failed" }
    }
    return
}
. (Join-Path $PSScriptRoot 'bench/ViewerUi.ps1')
. (Join-Path $PSScriptRoot 'bench/ViewerSize.ps1')
Add-Type -AssemblyName UIAutomationClient
$reference = Get-Item -LiteralPath $Official
$preview = Get-Item -LiteralPath $Viewer
if ($reference.VersionInfo.FileVersion -ne '1.0.50.0' -or $reference.FullName -eq $preview.FullName) {
    throw 'Expected a distinct 1.0.50.0 reference viewer.'
}
. (Join-Path $PSScriptRoot 'bench/ShellDrop.ps1')

function Assert-ActiveViewer {
    if ($process.HasExited -or ![ViewerForeground]::Matches($process.Id) -or $window.Current.ProcessId -ne $process.Id) {
        throw "$build viewer exited or lost foreground"
    }
}

function Get-DropControl([string]$Id) {
    $property = if ($Id -eq '图片查看区') {
        [Windows.Automation.AutomationElement]::NameProperty
    } else { [Windows.Automation.AutomationElement]::AutomationIdProperty }
    $query = [Windows.Automation.PropertyCondition]::new($property,$Id)
    $node = $window.FindFirst([Windows.Automation.TreeScope]::Descendants,$query)
    if ($node -and $node.Current.ProcessId -ne $process.Id) { throw "Wrong PID for $Id" }
    if ($node -and !$node.Current.IsOffscreen -and $node.Current.BoundingRectangle.Width -gt 0) { return $node }
}

function Test-DropState([string]$Step, [string]$Name, [string]$Position, [string]$Size) {
    $until = [datetime]::UtcNow.AddSeconds(6)
    $ok = $false
    do {
        Start-Sleep -Milliseconds 180
        Assert-ActiveViewer
        try {
            $actual = (Get-DropControl ViewerFileName).Current.Name
            $index = (Get-DropControl FolderPositionText).Current.Name
            $status = (Get-DropControl ImageStatusText).Current.Name
            $ok = $actual -ceq $Name -and $index -eq $Position -and $status -like "*$Size*"
        } catch [Windows.Automation.ElementNotAvailableException] { continue }
    } while (!$ok -and [datetime]::UtcNow -lt $until)
    [pscustomobject]@{
        Build = $build; Step = $Step; Input = $order -join ' | '
        CurrentFile = $actual; Position = $index; Status = $status; Matched = $ok
    } | Export-Csv -LiteralPath $log -Append
    Write-Output "$build $Step $actual [$index] $status"
    if (!$ok) { throw "Expected $Name [$Position] $Size during $Step" }
}

$old = $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR,$env:WINAPP_UI_WORKFLOW_ID
$process = $null
try {
    if (!$env:WINAPP_UI_WORKFLOW_ID) { $env:WINAPP_UI_WORKFLOW_ID = [guid]::NewGuid().ToString('N') }
    $build = $Child
    if (Get-Process -Name HdrImageViewer,hdr-image-viewer,$reference.BaseName,$preview.BaseName -ErrorAction SilentlyContinue) {
        throw 'A viewer is already running. Refusing to redirect input.'
    }
    $dir = (New-Item -ItemType Directory -Path (Join-Path $root $build)).FullName
    $env:HDRIV_SETTINGS_PATH = Join-Path $dir 'official.json'
    $env:HDRIV_METADATA_CACHE_DIR = Join-Path $dir 'metadata'
    $env:HDR_VIEWER_SETTINGS_DIR = Join-Path $dir 'prefs'
    $exe = if ($build -eq 'Official') { $reference.FullName } else { $preview.FullName }
    $canvas = if ($build -eq 'Official') { 'ImageScroller' } else { '图片查看区' }
    $album = (New-Item -ItemType Directory -Path (Join-Path $dir 'images')).FullName
    $null = New-Item -ItemType Directory -Path (Join-Path $album 'album.jpg')
    Copy-Item -LiteralPath (Join-Path $Integration 'synthetic-hdr-pq-640x320.png') -Destination (Join-Path $album 'z.png')
    Copy-Item -LiteralPath (Join-Path $Integration 'thumbnails/transparent-bt709.png') -Destination (Join-Path $album 'a.png')
    $initial = Join-Path $album 'm.png'
    $bitmap = [Drawing.Bitmap]::new(20,10)
    try { $bitmap.Save($initial,[Drawing.Imaging.ImageFormat]::Png) } finally { $bitmap.Dispose() }
    $order = if ($ImagesOnly) { 'z.png','a.png' } else { 'z.png','album.jpg','a.png' }
    $paths = [string[]]($order | ForEach-Object { Join-Path $album $_ })
    Start-TestViewer $initial
    Start-Sleep -Milliseconds 1600
    $process.Refresh()
    $hwnd = $process.MainWindowHandle
    $window = [Windows.Automation.AutomationElement]::FromHandle($hwnd)
    Assert-ActiveViewer
    if (![ProbeSize]::Resize($hwnd,1320,740)) { throw "Cannot resize $build" }
    Start-Sleep -Milliseconds 600
    $dpi = [ProbeSize]::GetDpiForWindow($hwnd)
    if (!$dpi -or [math]::Abs($window.Current.BoundingRectangle.Width - 1320*$dpi/96) -gt 1) {
        throw "$build did not reach 1320 DIP"
    }
    Test-DropState initial 'm.png' '2 / 3' '20 × 10'
    $bounds = (Get-DropControl $canvas).Current.BoundingRectangle
    if ($bounds.Width -lt 150 -or $bounds.Height -lt 100) { throw "Missing $canvas" }
    $x = [int]($bounds.X + $bounds.Width/2)
    $y = [int]($bounds.Y + $bounds.Height/2)
    Assert-ActiveViewer
    [ViewerTestDrag]::Send($hwnd,$process.Id,$x,$y,$paths)
    Test-DropState dropped 'z.png' '1 / 2' '640 × 320'
    foreach ($button in 'NextImageButton','PreviousImageButton') {
        Assert-ActiveViewer
        $control = Get-DropControl $button
        if (!$control.Current.IsEnabled) { throw "$build expected enabled $button" }
        $control.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
        if ($button -eq 'NextImageButton') { Test-DropState next 'a.png' '2 / 2' '384 × 96' }
        else { Test-DropState previous 'z.png' '1 / 2' '640 × 320' }
    }
} finally {
    $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR,$env:WINAPP_UI_WORKFLOW_ID = $old
    Close-TestViewer
}
