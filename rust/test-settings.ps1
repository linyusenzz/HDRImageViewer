#Requires -Version 7.3
# Compare the settings cards on a Chinese desktop, including both width transitions.
param(
    [Parameter(Mandatory)][string]$Integration,
    [Parameter(Mandatory)][string]$Official,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe')
)
$ErrorActionPreference = 'Stop'
$reference = Get-Item -LiteralPath $Official
if ($reference.VersionInfo.FileVersion -ne '1.0.50.0') { throw 'Expected the 1.0.50.0 reference viewer.' }
if (Get-Process -Name HdrImageViewer,hdr-image-viewer -ErrorAction SilentlyContinue) { throw 'A viewer is already running.' }
. (Join-Path $PSScriptRoot 'bench/ViewerUi.ps1')
. (Join-Path $PSScriptRoot 'bench/ViewerSize.ps1')

$root = New-Item -ItemType Directory -Path (Join-Path $PSScriptRoot ('target\settings-' + [guid]::NewGuid().ToString('N')))
$picture = Copy-Item -LiteralPath (Join-Path $Integration 'synthetic-hdr-pq-640x320.png') -Destination $root.FullName -PassThru
$hash = (Get-FileHash -LiteralPath $picture.FullName).Hash
$process = $null
$old = $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR
$baseline = @{}
$differences = 0
$selectors = 'ThemeSelector','LanguageSelector','MouseWheelBehaviorSelector','ColorGamutMappingModeSelector'
$toggles = 'TouchpadGesturesToggle','ShowInspectorPanelToggle','ShowFilmstripToggle'

function Get-SettingsBounds([string]$Tree, [int]$Width) {
    $tree = $Tree -replace '\s+', ' '
    $bounds = '\((-?\d+),(-?\d+) (\d+)x(\d+)\)'
    if ($tree -notmatch ('\bWindow "[^"]+" ' + $bounds)) { throw "Missing window bounds at $Width DIP" }
    $left,$top,$w,$h = [int[]]$Matches[1,2,3,4]
    $result = @{ Size = "$($w)x$h" }
    foreach ($id in $selectors + $toggles) {
        $type = if ($id -in $selectors) { 'ComboBox' } else { 'Button' }
        if ($tree -notmatch ("\b$id $type " + '"[^"]+" (?:\[(?:collapsed|on)\] )*' + $bounds)) {
            throw "Missing or offscreen $id at $Width DIP"
        }
        $x,$y,$cw,$ch = [int[]]$Matches[1,2,3,4]
        if ($x -lt $left -or $y -lt $top -or $x+$cw -gt $left+$w -or $y+$ch -gt $top+$h -or !$cw -or !$ch) {
            throw "Clipped $id at $Width DIP"
        }
        if ($id -in $toggles -and $build -eq 'rust') {
            # SettingsCard exposes one bounding box for the state and track.
            # Check the Rust text before measuring the same pair of edges.
            if ($tree -notmatch ("\b${id}State " + 'Text "开启" ' + $bounds)) {
                throw "Missing state text for $id at $Width DIP"
            }
            $sx,$sy,$sw,$sh = [int[]]$Matches[1,2,3,4]
            $gap = $x - $sx - $sw
            if ($sx -lt $left -or $sw -le 0 -or $gap -le 0 -or
                [math]::Abs($gap - $cw * 12 / 40) -gt 2 -or
                [math]::Abs($sy + $sh / 2 - $y - $ch / 2) -gt 3) {
                throw "Misplaced state text for $id at $Width DIP"
            }
            $cw += $x - $sx
            $x = $sx
        }
        $result[$id] = @{
            Edge = if ($Width -lt 523) { $x - $left } else { $left + $w - $x - $cw }
            CenterY = $y - $top + $ch / 2
            Width = $cw
        }
    }
    return $result
}

try {
    $env:HDRIV_SETTINGS_PATH = Join-Path $root.FullName 'official.json'
    $env:HDRIV_METADATA_CACHE_DIR = Join-Path $root.FullName 'metadata'
    $env:HDR_VIEWER_SETTINGS_DIR = Join-Path $root.FullName 'prefs'
    foreach ($build in 'official','rust') {
        $exe = if ($build -eq 'official') { $reference.FullName } else { (Get-Item -LiteralPath $Viewer).FullName }
        Start-TestViewer $picture.FullName
        Start-Sleep -Milliseconds 1500
        $process.Refresh()
        $hwnd = $process.MainWindowHandle
        $context = [ProbeSize]::SetThreadDpiAwarenessContext(-4)
        try {
            if (![ProbeSize]::SetWindowPos($hwnd, 0, 26, 22, 0, 0, 0x15)) { throw 'Failed to position viewer' }
        } finally {
            [void][ProbeSize]::SetThreadDpiAwarenessContext($context)
        }
        $more = if ($build -eq 'official') { 'MoreButton' } else { 'ViewerMoreButton' }
        Invoke-ViewerInput click $more
        Start-Sleep -Milliseconds 500
        Invoke-ViewerInput invoke 设置
        foreach ($width in 1320,800,735,734,710,560,530,524,523,522,420) {
            if (![ProbeSize]::Resize($hwnd, $width, 1120)) { throw 'Failed to resize viewer' }
            Start-Sleep -Milliseconds 600
            $tree = winapp ui inspect -a $process.Id --depth 16 | Out-String -Width 900
            if ($LASTEXITCODE) { throw "Failed to inspect $build at $width DIP" }
            $tree | Set-Content -LiteralPath (Join-Path $root.FullName "$build-$width.txt")
            $actual = Get-SettingsBounds $tree $width
            if ($build -eq 'official') {
                $baseline[$width] = $actual
                continue
            }
            $expected = $baseline[$width]
            if ($actual.Size -ne $expected.Size) { throw "Window size mismatch at $width DIP" }
            $max = 0
            foreach ($id in $selectors + $toggles) {
                foreach ($metric in $expected[$id].Keys) {
                    $delta = [math]::Abs($actual[$id][$metric] - $expected[$id][$metric])
                    if ($delta -gt 3) {
                        Write-Warning "$width DIP $id $metric expected $($expected[$id][$metric]), got $($actual[$id][$metric]) px"
                        $differences++
                    }
                    if ($delta -gt $max) { $max = $delta }
                }
            }
            if ($max -le 3) { Write-Output "Verified $width DIP - 7 controls, maximum difference $max px" }
        }
        if ($build -eq 'rust') {
            Invoke-ViewerInput click TouchpadGesturesToggleState
            Assert-ViewerText 'TouchpadGesturesToggle Button "触摸板 / 触控缩放" [off]'
            Assert-ViewerText 'TouchpadGesturesToggleState Text "关闭"'
            # A click on the state text should leave focus on the native switch.
            Invoke-ViewerInput send-keys --via send-input SPACE
            Assert-ViewerText 'TouchpadGesturesToggle Button "触摸板 / 触控缩放" [on]'
            Assert-ViewerText 'TouchpadGesturesToggleState Text "开启"'
            Invoke-ViewerInput click TouchpadGesturesToggle
            Assert-ViewerText 'TouchpadGesturesToggleState Text "关闭"'
            Invoke-ViewerInput invoke TouchpadGesturesToggle
            Assert-ViewerText 'TouchpadGesturesToggleState Text "开启"'
        }
        # Return before closing. A settings tooltip can otherwise be mistaken
        # for the main window when Close-TestViewer refreshes the process.
        $back = if ($build -eq 'official') { 'PART_BackButton' } else { 'SettingsBackButton' }
        Invoke-ViewerInput invoke $back
        Start-Sleep -Milliseconds 600
        $tree = winapp ui inspect -a $process.Id --depth 12 | Out-String -Width 900
        if ($LASTEXITCODE -or $tree -notmatch "\b$more Button ") { throw "Failed to return to the $build viewer" }
        Close-TestViewer
    }
    if ((Get-FileHash -LiteralPath $picture.FullName).Hash -ne $hash) { throw 'Source changed' }
    if ($differences) { throw "$differences differences over 3 px. Settings records in $root" }
    Write-Output "Verified source hash. Settings records in $root"
} finally {
    $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR = $old
    Close-TestViewer
}
