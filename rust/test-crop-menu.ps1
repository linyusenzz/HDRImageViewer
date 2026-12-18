#Requires -Version 7.3
# Compare the release's More menu and crop state on a zh-CN desktop.
param(
    [Parameter(Mandatory)][string]$Official,
    [Parameter(Mandatory)][string]$Integration,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe')
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'bench/BatchUi.ps1')
. (Join-Path $PSScriptRoot 'bench/ViewerSize.ps1')
Add-Type -AssemblyName UIAutomationClient
$reference = Get-Item -LiteralPath $Official
$preview = Get-Item -LiteralPath $Viewer
if ($reference.VersionInfo.FileVersion -ne '1.0.50.0' -or $reference.FullName -eq $preview.FullName) {
    throw 'Expected a distinct 1.0.50.0 reference viewer.'
}
$images = (Join-Path $Integration 'synthetic-hdr-pq-640x320.png'),(Join-Path $Integration 'thumbnails/transparent-bt709.png')
$sizes = '640 × 320','384 × 96'
$root = Join-Path $PSScriptRoot ('target\crop-menu-' + [guid]::NewGuid().ToString('N'))
$log = Join-Path $root 'results.csv'
Write-Output "Raw samples in $log"

function Assert-ActiveViewer {
    if ($process.HasExited -or ![ViewerForeground]::Matches($process.Id) -or $window.Current.ProcessId -ne $process.Id) {
        throw "$build viewer exited or lost foreground"
    }
}

function Wait-Control([string]$Id, [string]$Text = '') {
    $query = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::AutomationIdProperty,$Id)
    $timeout = [datetime]::UtcNow.AddSeconds(5)
    do {
        Assert-ActiveViewer
        try {
            $node = $window.FindFirst([Windows.Automation.TreeScope]::Descendants,$query)
            if ($node) {
                $info = $node.Current
                if ($info.ProcessId -ne $process.Id) { throw "Wrong PID for $Id" }
                if (!$info.IsOffscreen -and $info.IsEnabled -and $info.BoundingRectangle.Width -gt 0 -and
                    $info.BoundingRectangle.Height -gt 0 -and $info.Name.Contains($Text)) { return $node }
            }
        } catch [Windows.Automation.ElementNotAvailableException] {}
        Start-Sleep -Milliseconds 120
    } while ([datetime]::UtcNow -lt $timeout)
    throw "$build at $width DIP after $command expected visible enabled $Id '$Text'"
}

function Invoke-Control([string]$Id) {
    $button = Wait-Control $Id
    Assert-ActiveViewer
    $button.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
    Start-Sleep -Milliseconds 430
}

function Set-CropWindow([int]$Dip) {
    Assert-ActiveViewer
    if (![ProbeSize]::Resize($main,$Dip,740)) { throw "Cannot resize $build" }
    Start-Sleep -Milliseconds 550
    $dpi = [ProbeSize]::GetDpiForWindow($main)
    if (!$dpi -or [math]::Abs($window.Current.BoundingRectangle.Width - $Dip*$dpi/96) -gt 1) {
        throw "$build did not reach $Dip DIP"
    }
}

function Assert-Crop {
    $null = Wait-Control 'ViewerFileName' 'crop.png'
    $null = Wait-Control 'CropTopLeftThumb'
    $null = Wait-Control 'CropBottomRightThumb'
}

function Get-CropCorners {
    $a = (Wait-Control CropTopLeftThumb).Current.BoundingRectangle
    $b = (Wait-Control CropBottomRightThumb).Current.BoundingRectangle
    foreach ($rect in $a,$b) {
        [int]($rect.X + $rect.Width/2)
        [int]($rect.Y + $rect.Height/2)
    }
}

$commands = 'SettingsNavigationItem','AboutNavigationItem','BatchExportButton','ReloadImageButton'
$referenceSpans = @{}
$old = $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR,$env:WINAPP_UI_WORKFLOW_ID
$process = $batch = $null
try {
    if (!$env:WINAPP_UI_WORKFLOW_ID) { $env:WINAPP_UI_WORKFLOW_ID = [guid]::NewGuid().ToString('N') }
    foreach ($build in 'Official','Rust') {
        if (Get-Process -Name HdrImageViewer,hdr-image-viewer,$reference.BaseName,$preview.BaseName -ErrorAction SilentlyContinue) {
            throw 'A viewer is already running. Refusing to redirect input.'
        }
        $dir = (New-Item -ItemType Directory -Path (Join-Path $root $build)).FullName
        $env:HDRIV_SETTINGS_PATH = Join-Path $dir 'official.json'
        $env:HDRIV_METADATA_CACHE_DIR = Join-Path $dir 'metadata'
        $env:HDR_VIEWER_SETTINGS_DIR = Join-Path $dir 'prefs'
        $exe = if ($build -eq 'Official') { $reference.FullName } else { $preview.FullName }
        $back = if ($build -eq 'Official') { 'PART_BackButton' } else { 'SettingsBackButton' }
        $photo = Join-Path $dir 'crop.png'
        $index = 0
        Copy-Item -LiteralPath $images[$index] -Destination $photo
        Start-TestViewer $photo
        Start-Sleep -Milliseconds 1600
        $process.Refresh()
        $main = $process.MainWindowHandle
        $window = [Windows.Automation.AutomationElement]::FromHandle($main)
        Set-CropWindow 1320
        $null = Wait-Control ImageStatusText $sizes[$index]
        foreach ($width in 1320,420) {
            # Enter crop at the target size. The reference can retain a
            # handle outside the viewport if resized with an active crop.
            if ($width -eq 420) {
                Invoke-Control CancelCropButton
                Set-CropWindow $width
                Invoke-Control MoreButton
            }
            Invoke-Control TopCropButton
            Assert-Crop
            # Compare spans, not desktop positions. The windows start at
            # different origins and each endpoint rounds to a physical pixel.
            $initial = Get-CropCorners
            $span = @($($initial[2]-$initial[0]), $($initial[3]-$initial[1]))
            if ($build -eq 'Official') {
                $referenceSpans[$width] = $span
            } else {
                $expected = $referenceSpans[$width]
                if ([math]::Abs($span[0]-$expected[0]) -gt 2 -or [math]::Abs($span[1]-$expected[1]) -gt 2) {
                    throw "$width DIP expected handle spacing $expected, got $span"
                }
            }
            if ($width -eq 1320) {
                $x = [int]($initial[0] * .75 + $initial[2] * .25)
                $y = [int]($initial[1] * .75 + $initial[3] * .25)
                Invoke-ViewerInput drag CropTopLeftThumb "$x,$y"
                Start-Sleep -Milliseconds 300
                $changed = Get-CropCorners
                if ([Math]::Abs($initial[0]-$changed[0]) -lt 10) { throw 'Selection did not change' }
            }
            foreach ($command in $commands) {
                Assert-Crop
                $before = Get-CropCorners
                Invoke-Control MoreButton
                foreach ($id in $commands) { $null = Wait-Control $id }
                if ($command -eq 'ReloadImageButton') {
                    # Change only our private copy. A dismissed menu or retained
                    # cached texture alone cannot prove a reload.
                    $index = 1 - $index
                    Copy-Item -LiteralPath $images[$index] -Destination $photo -Force
                }
                Invoke-Control $command
                switch ($command) {
                    SettingsNavigationItem { $null = Wait-Control ThemeSelector; Invoke-Control $back }
                    AboutNavigationItem { $null = Wait-Control WeiboProfileLink; Invoke-Control $back }
                    BatchExportButton {
                        $batch = Get-BatchWindow
                        if (!$batch) { throw "$build missing batch window" }
                        Assert-BatchText '准备就绪'
                        Close-Batch
                    }
                    ReloadImageButton {
                        Assert-Crop
                        # Both viewers hide the status at narrow widths.
                        if ($width -eq 420) { Set-CropWindow 1320 }
                        $null = Wait-Control ImageStatusText $sizes[$index]
                    }
                }
                Assert-Crop
                $after = Get-CropCorners
                if ($command -ne 'ReloadImageButton') {
                    foreach ($k in 0..3) {
                        if ([Math]::Abs($before[$k]-$after[$k]) -gt 1) {
                            throw "$build $width DIP $command changed crop from $before to $after"
                        }
                    }
                }
                [pscustomobject]@{
                    Build = $build; Width = $width; Command = $command
                    InitialSpan = $span -join ' '
                    Before = $before -join ' '; After = $after -join ' '
                    Image = $sizes[$index]; CropVisible = $true
                } | Export-Csv -LiteralPath $log -Append
                Write-Output "Verified $build $width DIP $command with crop active on $($sizes[$index])"
            }
        }
        Close-TestViewer
    }
} finally {
    $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR,$env:WINAPP_UI_WORKFLOW_ID = $old
    try { Close-Batch } finally { Close-TestViewer }
}
