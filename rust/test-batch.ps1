#Requires -Version 7.0
# Interactive zh-CN desktop. Use disposable copies and a separate export folder.
param(
    [Parameter(Mandatory)][string]$Integration,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe')
)

$ErrorActionPreference = 'Stop'
$null = Get-Command winapp,ffmpeg -ErrorAction Stop
$exe = (Get-Item -LiteralPath $Viewer).FullName
. (Join-Path $PSScriptRoot 'bench/BatchUi.ps1')

$oldSettings = $env:HDR_VIEWER_SETTINGS_DIR
$root = Join-Path ([IO.Path]::GetTempPath()) ("hdr-batch 测试-" + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $root
$process = $batch = $null
try {
    $env:HDR_VIEWER_SETTINGS_DIR = $root
    $out = (New-Item -ItemType Directory -Path (Join-Path $root '输出')).FullName
    $pq = Join-Path $root '原图.png'
    $gain = Join-Path $root 'a.jpg'
    $bad = Join-Path $root 'bad.png'
    $occupied = Join-Path $out '原图-export.png'
    Copy-Item -LiteralPath (Join-Path $Integration 'synthetic-hdr-pq-640x320.png') -Destination $pq
    Copy-Item -LiteralPath (Join-Path $Integration 'codecs\ultrahdr-Monochrome.jpg') -Destination $gain
    $before = (Get-FileHash -LiteralPath $pq,$gain).Hash
    [IO.File]::WriteAllText($bad,'corrupt')
    [IO.File]::WriteAllText($occupied,'existing')
    Start-TestViewer $pq
    Assert-ViewerText 'MoreButton Button "更多选项"'
    $main = $process.MainWindowHandle
    Open-Batch
    Invoke-ViewerInput invoke BatchExportHelpButton -w $batch
    Assert-BatchText '关闭窗口会取消剩余任务'
    Invoke-ViewerInput send-keys --via send-input 'vk=0x1b' -w $batch
    Add-BatchFiles @('原图.png','bad.png','a.jpg')
    Assert-BatchText '完成 0 / 3'
    Invoke-BatchMenu
    Start-Sleep -Milliseconds 300
    if ((Get-BatchWindow) -ne $batch) { throw 'Opened a second batch window' }
    Assert-BatchText '完成 0 / 3'
    Select-OutputDirectory $out
    Invoke-ViewerInput invoke StartButton -w $batch
    Assert-BatchText '完成 2 / 3 · 1 项失败'
    Assert-BatchText 'bad.png · 失败'
    Assert-BatchText '原图-export-2.png'
    if ([IO.File]::ReadAllText($occupied) -ne 'existing') { throw 'Destination overwritten' }
    Copy-Item -LiteralPath $pq -Destination $bad
    Invoke-ViewerInput invoke RetryButton -w $batch
    Assert-BatchText '完成 3 / 3'
    if ((Get-ChildItem -LiteralPath $out -File).Count -ne 4) { throw 'Retry duplicated successful outputs' }
    if ((Get-FileHash -LiteralPath "$out\bad-export.png").Hash -ne (Get-FileHash -LiteralPath "$out\原图-export-2.png").Hash) {
        throw 'Retried output differs from equivalent input'
    }
    Write-Output 'Verified no replacement and retry of failed files only'
    Invoke-ViewerInput invoke QueueItem1 -w $batch
    Assert-BatchText '已选择'
    # Ctrl+A outside the queue must leave just the first row selected.
    Invoke-ViewerInput send-keys --target FormatSelector --via send-input 'ctrl+a' -w $batch
    Invoke-ViewerInput invoke RemoveButton -w $batch
    Assert-BatchText '完成 2 / 2'
    Invoke-ViewerInput send-keys --target QueueItem1 --via send-input 'ctrl+a' -w $batch
    Assert-BatchText '已选择'
    Invoke-ViewerInput send-keys --target FolderButton --via send-input 'vk=0x2e' -w $batch
    Assert-BatchText '完成 2 / 2'
    Assert-BatchText '已选择'
    Invoke-ViewerInput send-keys --target QueueItem1 --via send-input 'vk=0x2e' -w $batch
    Assert-BatchText '准备就绪'
    Write-Output 'Verified Ctrl+A and Delete are limited to the batch queue'
    Select-BatchFormat '保留原格式'
    Add-BatchFiles @('a.jpg')
    Assert-BatchText '完成 0 / 1'
    Invoke-ViewerInput invoke StartButton -w $batch
    Assert-BatchText '完成 1 / 1'
    if ((Get-FileHash -LiteralPath "$out\a-export.jpg").Hash -ne $before[1]) { throw 'Changed original format' }
    Write-Output 'Verified byte-identical original copy'
    Invoke-ViewerInput invoke ClearButton -w $batch
    Assert-BatchText '准备就绪'
    Select-BatchFormat 'PNG · HDR HLG'
    Add-BatchFiles @('原图.png')
    Assert-BatchText '完成 0 / 1'
    Invoke-ViewerInput invoke StartButton -w $batch
    Assert-BatchText '完成 1 / 1'
    $data = [IO.File]::ReadAllBytes("$out\原图-export-3.png")
    if (![BitConverter]::ToString($data,0,100).Contains('63-49-43-50-09-12-00-01')) { throw 'Missing HLG cICP' }
    Write-Output 'Verified HLG transfer'
    Add-Type -AssemblyName PresentationCore
    foreach ($type in @(
        @('TIFF · 浮点 HDR','tif'),@('OpenEXR','exr'),@('JPEG XR HDR (.jxr)','jxr'),
        @('JPEG XL HDR PQ (.jxl)','jxl'),@('AVIF HDR PQ (.avif)','avif'),@('HEIC HDR PQ (.heic)','heic')
    )) {
        Invoke-ViewerInput invoke ClearButton -w $batch
        Assert-BatchText '准备就绪'
        Select-BatchFormat $type[0]
        Add-BatchFiles @('原图.png','a.jpg')
        Assert-BatchText '完成 0 / 2'
        Invoke-ViewerInput invoke StartButton -w $batch
        Assert-BatchText '完成 2 / 2'
        foreach ($name in '原图','a') {
            $image = Join-Path $out "$name-export.$($type[1])"
            if ($type[1] -eq 'jxr') {
                $decoder = [Windows.Media.Imaging.BitmapDecoder]::Create([Uri]::new($image), 'PreservePixelFormat', 'OnLoad')
                $frame = $decoder.Frames[0]
                if ($frame.Format.BitsPerPixel -lt 48 -or $frame.PixelWidth -le 0) { throw "Invalid JPEG XR $image" }
                continue
            }
            & ffmpeg -nostdin -v error -xerror -i $image -frames:v 1 -f null -
            if ($LASTEXITCODE) { throw "Could not read $image" }
        }
        Write-Output "Verified decode of both $($type[0]) exports"
    }
    Invoke-ViewerInput invoke ClearButton -w $batch
    Assert-BatchText '准备就绪'
    $ultra = Join-Path $PSScriptRoot '..\external\encoders\x64\ultrahdr_app.exe'
    foreach ($type in @(@('JPEG · Ultra HDR 增益图','jpg'),@('HEIC · Gain Map','heic'),@('AVIF · Gain Map','avif'))) {
        Select-BatchFormat $type[0]
        Add-BatchFiles @('原图.png','a.jpg')
        Assert-BatchText '完成 0 / 2'
        Invoke-ViewerInput invoke StartButton -w $batch
        Assert-BatchText '完成 2 / 2'
        foreach ($name in '原图','a') {
            $ext = $type[1]
            $suffix = if ($ext -eq 'jpg' -and $name -eq '原图') { '' } else { '-2' }
            $image = Join-Path $out "$name-export$suffix.$ext"
            $raw = Join-Path $out "$name-$ext.raw"
            $null = & $ultra -m 1 -j $image -o 0 -O 4 -z $raw 2>&1
            if ($LASTEXITCODE -or (Get-Item -LiteralPath $raw).Length -ne (640*320*8)) {
                throw "Ultra HDR reconstruction failed for $image"
            }
        }
        Write-Output "Verified HDR reconstruction of both $($type[0]) exports"
        Invoke-ViewerInput invoke ClearButton -w $batch
        Assert-BatchText '准备就绪'
    }
    $process.Refresh()
    foreach ($dll in 'libuhdr.dll','libheif-uhdr.dll','libavif-16.dll','libyuv.dll') {
        $module = $process.Modules | Where-Object ModuleName -eq $dll
        $expected = Join-Path (Split-Path -Parent $exe) "encoders\x64\$dll"
        if ($module.FileName -ne $expected) { throw "Incorrect encoder: $($module.FileName)" }
        Write-Output "Verified $dll in the selected viewer bundle"
    }
    Select-BatchFormat 'PNG · SDR 预览'
    $large = Join-Path $root 'large.png'
    & ffmpeg -nostdin -v error -n -f lavfi -i 'smptebars=s=4000x3000' -frames:v 1 $large
    if ($LASTEXITCODE) { throw 'Could not create test image' }
    $names = 1..32 | ForEach-Object {
        $null = New-Item -ItemType HardLink -Path (Join-Path $root "large$_.png") -Target $large
        "large$_.png"
    }
    # The system file-name edit truncated a single list of 32 absolute
    # paths on a long temp path. Confirm each group reaches the queue.
    for ($offset = 0; $offset -lt $names.Count; $offset += 8) {
        $end = [Math]::Min($offset + 8, $names.Count)
        Add-BatchFiles $names[$offset..($end - 1)]
        Assert-BatchText "完成 0 / $end"
    }
    Invoke-ViewerInput scroll QueueList --wheel -16 -w $batch
    Assert-BatchText 'QueueItem16'
    Invoke-ViewerInput invoke StartButton -w $batch
    Invoke-ViewerInput invoke CancelButton -w $batch
    Assert-BatchText '项取消'
    Assert-BatchText '重试未完成'
    Invoke-ViewerInput invoke RetryButton -w $batch
    Start-Sleep -Milliseconds 100
    Close-Batch
    Assert-ViewerText 'ViewerFileName Text "原图.png"'
    Open-Batch
    Assert-BatchText '尚未添加图片'
    if (![BatchProbe]::Close($main,$process.Id) -or !$process.WaitForExit(8000)) {
        throw 'Viewer shutdown left the batch window open'
    }
    Close-TestViewer
    Write-Output 'Verified closing the main window also closed the batch window'
    if (Get-ChildItem -LiteralPath $out -Force -Filter '*.tmp') { throw 'Temporary file left behind' }
    if ((Get-ChildItem -LiteralPath $out -Filter 'large*.png').Count -ge 32) { throw 'Close failed to cancel' }
    if (Compare-Object $before (Get-FileHash -LiteralPath $pq,$gain).Hash) { throw 'Source changed' }
    Write-Output 'Verified cancellation, cleanup and unchanged sources'
} finally {
    $env:HDR_VIEWER_SETTINGS_DIR = $oldSettings
    if ($process -and !$process.HasExited) {
        $batch = Get-BatchWindow
        Close-Batch
        Close-TestViewer
    }
    $full = [IO.Path]::GetFullPath($root)
    if ([IO.Path]::GetDirectoryName($full) -eq [IO.Path]::TrimEndingDirectorySeparator([IO.Path]::GetTempPath()) -and
        [IO.Path]::GetFileName($full) -match '^hdr-batch 测试-[0-9a-f]{32}$') {
        Remove-Item -LiteralPath $full -Recurse -Force
    }
}
