#Requires -Version 7.3
# Compare the actual commands exposed by both title bars on a Chinese desktop.
param(
    [Parameter(Mandatory)][string]$Integration,
    [Parameter(Mandatory)][string]$Official,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe')
)
$ErrorActionPreference = 'Stop'
$reference = Get-Item -LiteralPath $Official
if ($reference.VersionInfo.FileVersion -ne '1.0.50.0') { throw 'Expected the 1.0.50.0 reference viewer.' }
if (Get-Process -Name HdrImageViewer -ErrorAction SilentlyContinue) { throw 'An official viewer is already running.' }
. (Join-Path $PSScriptRoot 'bench/ViewerUi.ps1')
. (Join-Path $PSScriptRoot 'bench/ViewerSize.ps1')

$root = New-Item -ItemType Directory -Path (Join-Path $PSScriptRoot ('target\layout-' + [guid]::NewGuid().ToString('N')))
$picture = Copy-Item -LiteralPath (Join-Path $Integration 'synthetic-hdr-pq-640x320.png') -Destination (Join-Path $root.FullName '日出 照片 20261218.png') -PassThru
$hash = (Get-FileHash -LiteralPath $picture.FullName).Hash
$process = $null
$old = $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR
$widths = 360,420,421,425,430,435,440,445,450,460,470,490,510,530,550,570,590,610,630,650,660,710,750,780,830,870,920,980,1040,1100,1200,1320
$baseline = @{}
$positions = @{}
$geometry = Join-Path $root.FullName 'title-layout.csv'
$commands = [ordered]@{
    OpenImageButton = '打开图片'
    TopCropButton = '裁切'
    SingleLayerHdrSaveAsButton = '单层 HDR 另存为'
    TopInspectorToggleButton = '切换详情栏'
    ViewerToolsButton = '亮度分析'
}

function Read-LayoutTree([string]$Record, [int]$Depth) {
    $json = winapp ui inspect -a $process.Id --depth $Depth --json
    if ($LASTEXITCODE) { throw "Could not inspect $Record" }
    $json | Set-Content -LiteralPath (Join-Path $root.FullName "$Record.json")
    return ($json | ConvertFrom-Json).windows
}

function Get-LayoutControls($Nodes) {
    foreach ($node in $Nodes) {
        if (!$node.isOffscreen -and ($node.type -eq 'ToolTip' -or $node.automationId -in $commands.Keys -or
            $node.automationId -in 'MoreButton','ViewerFileName','FilmstripToggleButton')) { $node }
        if ($node.children) { Get-LayoutControls $node.children }
    }
}

function Set-LayoutSize([int]$Width, [int]$Height) {
    if (![ProbeSize]::Resize($process.MainWindowHandle, $Width, $Height)) { throw 'Failed to resize viewer' }
    Start-Sleep -Milliseconds 450
}

try {
    $env:HDRIV_SETTINGS_PATH = Join-Path $root.FullName 'official.json'
    $env:HDRIV_METADATA_CACHE_DIR = Join-Path $root.FullName 'metadata'
    $env:HDR_VIEWER_SETTINGS_DIR = Join-Path $root.FullName 'prefs'
    foreach ($build in 'official','rust') {
        if ($build -eq 'rust') {
            $commands.TopCropButton = '裁剪'
            $commands.TopInspectorToggleButton = '切换侧栏'
        }
        $exe = if ($build -eq 'official') { $reference.FullName } else { (Get-Item -LiteralPath $Viewer).FullName }
        Start-TestViewer $picture.FullName
        Start-Sleep -Milliseconds 1650
        $process.Refresh()
        try {
            Invoke-ViewerInput hover ImageStatusText --dwell-time 880
            $windows = Read-LayoutTree "$build-status" 15
            $nodes = @(Get-LayoutControls $windows.elements)
            $strip = @($nodes | Where-Object automationId -eq 'FilmstripToggleButton')
            if ($strip.Count -ne 1 -or $strip[0].name -cne '显示或隐藏缩略图 (B)' -or
                $strip[0].toggleState -ne 'on' -or $strip[0].isEnabled) {
                throw "Wrong single-image filmstrip toggle state in $build"
            }
            $tips = $nodes | Where-Object type -eq ToolTip | ForEach-Object { $_.name -replace '[↵\r\n]+', '↵' }
            if (!($tips -like '*日出 照片 20261218.png↵SingleLayerHdr↵*')) {
                throw "Missing image name or classification in $build status tooltip"
            }
            Write-Output "Verified $build filmstrip toggle and image status tooltip"
        } finally {
            Invoke-ViewerInput hover OpenImageButton --dwell-time 50
        }
        $dpi = [ProbeSize]::GetDpiForWindow($process.MainWindowHandle)
        foreach ($width in $widths) {
            $height = if ($width -eq 360) { 255 } else { 570 }
            Set-LayoutSize $width $height
            $windows = Read-LayoutTree "$build-$width" 8
            $window = @($windows | Where-Object { [long]$_.hwnd -eq $process.MainWindowHandle.ToInt64() })
            if ($window.Count -ne 1) { throw "Missing main window bounds for $build $width" }
            $outer = $window[0].elements[0]
            $size = "$($outer.width)x$($outer.height)"
            if ($width -eq 360 -and $size -ne "$([math]::Ceiling(420*$dpi/96))x$([math]::Ceiling(320*$dpi/96))") {
                throw "Wrong minimum size for $build at DPI $dpi - $size"
            }
            $controls = @{}
            foreach ($element in Get-LayoutControls $outer.children) {
                if ($element.automationId) { $controls[$element.automationId] = $element }
            }
            $visible = @($commands.Keys | Where-Object { $controls.ContainsKey($_) })
            $row = "$size $($visible -join ',')"
            foreach ($id in $visible + @('MoreButton','ViewerFileName')) {
                $element = $controls[$id]
                if ($id -eq 'ViewerFileName') {
                    if ($element.type -ne 'Text' -or $element.name -cne $picture.Name -or
                        $element.width -le 0 -or $element.height -le 0) { throw "Missing filename at $build $width" }
                } else {
                    $label = if ($id -eq 'MoreButton') { '更多选项' } else { $commands[$id] }
                    if ($element.type -ne 'Button' -or $element.name -cne $label -or
                        $element.width -lt 32*$dpi/96 -or $element.height -lt 32*$dpi/96) {
                        throw "$id clipped, offscreen or mislabelled at $build $width"
                    }
                }
                $entry = [pscustomobject]@{
                    Build = $build; Window = $width; ID = $id; Name = $element.name
                    X = $element.x - $outer.x; Y = $element.y - $outer.y
                    Width = $element.width; Height = $element.height
                }
                $entry | Export-Csv -LiteralPath $geometry -Append
                $key = "$width-$id"
                if ($build -eq 'official') { $positions[$key] = $entry; continue }
                $expected = $positions[$key]
                if (!$expected -or ($id -notin 'TopCropButton','TopInspectorToggleButton' -and $expected.Name -cne $entry.Name)) { throw "Unexpected control $key" }
                # The filename can reclaim the spare drag space but must not
                # overlap More or enter the native 144 DIP caption button area.
                if ($id -eq 'ViewerFileName') {
                    $more = $controls.MoreButton
                    if ($element.x -lt $more.x + $more.width -or
                        $entry.X + $entry.Width -gt $outer.width - (144 * $dpi / 96)) {
                        throw "Filename overlaps title controls at $width"
                    }
                    continue
                }
                foreach ($property in 'X','Y','Width','Height') {
                    $delta = [Math]::Abs($expected.$property - $entry.$property)
                    $limit = 1
                    if ($delta) { Write-Output "$key $property - official $($expected.$property) px, Rust $($entry.$property) px" }
                    if ($delta -gt $limit) {
                        throw "$key $property differs by $delta pixels. See $geometry"
                    }
                }
            }
            if ($build -eq 'official') {
                $baseline[$width] = $row
            } elseif ($row -ne $baseline[$width]) {
                throw "Title bar at $width - expected '$($baseline[$width])' got '$row'"
            } else {
                Write-Output "Verified $width DIP - $row"
            }
        }
        if ($build -eq 'official') { Close-TestViewer }
    }
    foreach ($width in 360,480,565) {
        Set-LayoutSize $width 255
        Invoke-ViewerInput click MoreButton
        Assert-ViewerText 'MoreButton Button "减少应用栏"'
        Assert-ViewerText 'Button "裁剪"'
        Invoke-ViewerInput click TopCropButton --type Button
        Assert-ViewerText 'CropTopLeftThumb'
        Assert-ViewerText 'CropBottomRightThumb'
        Assert-ViewerText 'ApplyCropButton Button "保存选区"'
        Invoke-ViewerInput click CancelCropButton
        Assert-ViewerText 'CropFrame' -Absent
        Start-Sleep -Milliseconds 650
    }
    Close-TestViewer
    if ((Get-FileHash -LiteralPath $picture.FullName).Hash -ne $hash) { throw 'Source changed' }
    Write-Output "Verified source hash and repeated pointer input. Layout records in $root"
} finally {
    $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR = $old
    Close-TestViewer
}
