#Requires -Version 7.3
# Run on an unobscured zh-CN desktop. Retain both sets of exports and their
# SHA-256 mapping to the shared input tree for inspection.
param(
    [Parameter(Mandatory)][string]$Official,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe'),
    [switch]$RustFirst,
    [ValidateSet('Official','Rust')][string]$Child,
    [guid]$RunId = [guid]::NewGuid()
)
$ErrorActionPreference = 'Stop'
$null = Get-Command winapp -ErrorAction Stop
$reference = Get-Item -LiteralPath $Official
$preview = Get-Item -LiteralPath $Viewer
if ($reference.VersionInfo.FileVersion -ne '1.0.50.0' -or $reference.FullName -eq $preview.FullName) {
    throw 'Expected a distinct 1.0.50.0 reference viewer.'
}
$root = Join-Path $PSScriptRoot ('target\batch-drop-' + $RunId.ToString('N'))
$images = Join-Path $root '图片'
$loose = Join-Path $images '同名.png'
$first = Join-Path $images 'z'
$last = Join-Path $images 'a'
$overlap = Join-Path $first '子目录'
$unsupported = Join-Path $images 'notes.txt'
$count = 6

if (!$Child) {
    $null = New-Item -ItemType Directory -Path $root
    $log = Join-Path $root 'results.csv'
    Write-Output "Samples and results in $root"
    Add-Type -AssemblyName System.Drawing
    $index = 0
    $sources = @{}
    foreach ($folder in $images, $last, $overlap, "$overlap\sub", "$first\另一目录", "$first\另一目录\sub") {
        $null = [IO.Directory]::CreateDirectory($folder)
        $path = Join-Path $folder '同名.png'
        $index++
        $bitmap = [Drawing.Bitmap]::new((120 + $index * 10), (64 + $index))
        try {
            $bitmap.SetPixel(0,0,[Drawing.Color]::Blue)
            $bitmap.Save($path,[Drawing.Imaging.ImageFormat]::Png)
            $sources[$path] = [pscustomobject]@{
                Size = "$($bitmap.Width) × $($bitmap.Height)"
                Hash = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash
            }
        } finally { $bitmap.Dispose() }
    }
    Set-Content -LiteralPath $unsupported -Value 'Ignored text'
    # The official app takes loose files first, then calls EnumerateFiles
    # separately for each root. Preserve the filesystem's sibling order.
    $options = [IO.EnumerationOptions]@{ RecurseSubdirectories = $true; IgnoreInaccessible = $true }
    $expected = @($loose) + @([IO.Directory]::EnumerateFiles($first, '*', $options)) +
        @([IO.Directory]::EnumerateFiles($last, '*', $options))
    if ($expected.Count -ne $count -or ($sources.Values.Hash | Sort-Object -Unique).Count -ne $count) {
        throw 'Expected six distinct source images.'
    }

    # Use a fresh OLE source process per build, as in test-drop.ps1.
    $builds = if ($RustFirst) { 'Rust','Official' } else { 'Official','Rust' }
    foreach ($build in $builds) {
        & pwsh -NoLogo -NoProfile -NonInteractive -File $PSCommandPath -Official $reference.FullName `
            -Viewer $preview.FullName -Child $build -RunId $RunId.ToString('N')
        if ($LASTEXITCODE) { throw "$build batch shell drop failed" }
    }

    foreach ($build in $builds) {
        $out = Join-Path $root "$build\输出"
        if (@(Get-ChildItem -LiteralPath $out -File -Force).Count -ne $count) {
            throw "Unexpected export count for $build in $out"
        }
    }
    $results = for ($i = 0; $i -lt $count; $i++) {
        $source = $expected[$i]
        $hash = $sources[$source].Hash
        $suffix = if ($i) { '-' + ($i + 1) } else { '' }
        $name = "同名-export$suffix.png"
        $officialHash = (Get-FileHash -LiteralPath "$root\Official\输出\$name" -Algorithm SHA256).Hash
        $rustHash = (Get-FileHash -LiteralPath "$root\Rust\输出\$name" -Algorithm SHA256).Hash
        $unchanged = (Get-FileHash -LiteralPath $source -Algorithm SHA256).Hash -eq $hash
        [pscustomobject]@{
            Output = $name; Source = [IO.Path]::GetRelativePath($images,$source)
            Size = $sources[$source].Size; SourceSha256 = $hash
            OfficialSha256 = $officialHash; RustSha256 = $rustHash
            Matched = $unchanged -and $officialHash -eq $hash -and $rustHash -eq $hash
        }
    }
    $results | Export-Csv -LiteralPath $log
    $results | Format-Table Output,Source,Size,Matched
    if ($results.Matched -contains $false) { throw "Original export mapping mismatch. See $log" }
    return
}

. (Join-Path $PSScriptRoot 'bench/BatchUi.ps1')
. (Join-Path $PSScriptRoot 'bench/ShellDrop.ps1')
Add-Type -AssemblyName UIAutomationClient
function Send-BatchDrop([string[]]$Paths) {
    if ($process.HasExited -or ![ViewerForeground]::Matches($process.Id)) {
        throw "$Child lost foreground before batch drop"
    }
    $window = [Windows.Automation.AutomationElement]::FromHandle($batch)
    $bounds = $window.Current.BoundingRectangle
    if ($window.Current.ProcessId -ne $process.Id -or $window.Current.Name -notin '批量导出','批量导出与分析' -or
        $window.Current.IsOffscreen -or $bounds.Width -lt 600 -or $bounds.Height -lt 350) {
        throw "Invalid $Child batch drop target"
    }
    # Empty and populated queue controls differ between builds. Aim at the
    # left pane and let ViewerTestDrag check the exact HWND under each point.
    $x = [int]($bounds.X + $bounds.Width / 3)
    $y = [int]($bounds.Y + $bounds.Height / 2)
    [ViewerTestDrag]::Send($batch,$process.Id,$x,$y,$Paths)
}

$old = $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR,$env:WINAPP_UI_WORKFLOW_ID
$process = $batch = $null
try {
    if (!$env:WINAPP_UI_WORKFLOW_ID) { $env:WINAPP_UI_WORKFLOW_ID = [guid]::NewGuid().ToString('N') }
    if (Get-Process -Name HdrImageViewer,hdr-image-viewer,$reference.BaseName,$preview.BaseName -ErrorAction SilentlyContinue) {
        throw 'A viewer is already running. Refusing to redirect input.'
    }
    $dir = (New-Item -ItemType Directory -Path (Join-Path $root $Child)).FullName
    $out = (New-Item -ItemType Directory -Path (Join-Path $dir '输出')).FullName
    $env:HDRIV_SETTINGS_PATH = Join-Path $dir 'official.json'
    $env:HDRIV_METADATA_CACHE_DIR = Join-Path $dir 'metadata'
    $env:HDR_VIEWER_SETTINGS_DIR = Join-Path $dir 'prefs'
    $exe = if ($Child -eq 'Official') { $reference.FullName } else { $preview.FullName }
    Start-TestViewer $loose
    Start-Sleep -Milliseconds 1500
    $process.Refresh()
    $main = $process.MainWindowHandle
    Open-Batch
    Send-BatchDrop @($first,$loose,$last)
    Assert-BatchText "完成 0 / $count"
    # A status change proves the overlapping subtree was processed even
    # though all its images are duplicates and the count must stay fixed.
    Send-BatchDrop @($unsupported)
    Assert-BatchText '拖放未打开: 没有识别到支持的图片文件。'
    Send-BatchDrop @($overlap)
    Assert-BatchText "完成 0 / $count"
    Select-OutputDirectory $out
    Invoke-ViewerInput invoke FormatSelector -w $batch
    Start-Sleep -Milliseconds 250
    Invoke-ViewerInput invoke '保留原格式' --type ListItem
    Assert-BatchText '复制完整原文件，不重新编码。'
    Invoke-ViewerInput invoke StartButton -w $batch
    Assert-BatchText "完成 $count / $count"
} finally {
    $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR,$env:WINAPP_UI_WORKFLOW_ID = $old
    try { Close-Batch } finally { Close-TestViewer }
}
