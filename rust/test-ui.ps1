#Requires -Version 7.0
# Run on an interactive desktop. winapp sends input to the test window.
param(
    [Parameter(Mandatory)][string]$Integration,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe')
)

$ErrorActionPreference = 'Stop'
$null = Get-Command winapp -ErrorAction Stop
$exe = (Get-Item -LiteralPath $Viewer).FullName
$fixtures = @(
    (Get-Item -LiteralPath (Join-Path $Integration 'codecs\ultrahdr-Monochrome.jpg'))
    (Get-Item -LiteralPath (Join-Path $Integration 'synthetic-hdr-pq-640x320.png'))
)
$oldSettings = $env:HDR_VIEWER_SETTINGS_DIR
$root = Join-Path ([IO.Path]::GetTempPath()) ("hdr-rust-ui-" + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $root
$gain = Join-Path $root 'a.jpg'
$pq = Join-Path $root 'b.png'
$broken = Join-Path $root 'aa.jpg'
$process = $null

function Start-TestViewer([string]$Image, [string]$Also) {
    $arguments = @('"' + $Image + '"')
    if ($Also) { $arguments += '"' + $Also + '"' }
    $script:process = Start-Process -FilePath $exe -ArgumentList $arguments -WindowStyle Hidden -PassThru
    if (!$process.WaitForInputIdle(10000)) { throw 'Viewer failed to create its first window.' }
}

function Close-TestViewer {
    if (!$process) { return }
    $process.Refresh()
    if (!$process.HasExited) {
        if (!$process.CloseMainWindow() -or !$process.WaitForExit(6000)) {
            throw "Test viewer PID $($process.Id) did not close."
        }
    }
    if ($process.ExitCode -ne 0) { throw "Viewer exited with $($process.ExitCode)." }
    $script:process = $null
}

function Assert-ViewerText([string]$Expected, [switch]$Absent) {
    $deadline = [datetime]::UtcNow.AddSeconds(6)
    do {
        Start-Sleep -Milliseconds 200
        if ($process.HasExited) { throw "Viewer exited with $($process.ExitCode)." }
        $tree = winapp ui inspect -a $process.Id --depth 9 2>&1 | Out-String -Width 500
        if ($LASTEXITCODE -eq 0 -and $tree.Contains('图片查看区') -and $tree.Contains($Expected) -ne $Absent.IsPresent) {
            Write-Output "Verified $Expected (absent = $($Absent.IsPresent))"
            return
        }
    } while ([datetime]::UtcNow -lt $deadline)
    throw "Expected '$Expected' (absent = $($Absent.IsPresent)). Last tree: $tree"
}

function Invoke-ViewerInput {
    $output = winapp ui @args -a $process.Id
    if ($LASTEXITCODE) { throw "Input failed: $output" }
}

try {
    $env:HDR_VIEWER_SETTINGS_DIR = $root
    Copy-Item -LiteralPath $fixtures[0].FullName -Destination $gain
    Copy-Item -LiteralPath $fixtures[1].FullName -Destination $pq
    Start-TestViewer $pq
    Assert-ViewerText '16 bit · PQ'
    Assert-ViewerText 'SidePreviousImageButton'
    Assert-ViewerText 'SideNextImageButton' -Absent
    Assert-ViewerText 'SidePreviousImageButton' -Absent
    Invoke-ViewerInput scroll '图片查看区' --wheel 1
    Assert-ViewerText '·   增益图'
    Assert-ViewerText 'SideNextImageButton'
    Invoke-ViewerInput scroll '图片查看区' --wheel -1
    Assert-ViewerText '16 bit · PQ'
    Assert-ViewerText 'ImageFilmstrip'
    Assert-ViewerText 'FolderPositionText Text "2 / 2"'
    Invoke-ViewerInput invoke FilmstripItem1
    Assert-ViewerText 'FolderPositionText Text "1 / 2"'
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'vk=0x42'
    Assert-ViewerText 'ImageFilmstrip' -Absent
    Invoke-ViewerInput invoke FilmstripToggleButton
    Assert-ViewerText 'ImageFilmstrip'
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'vk=0x23'
    Assert-ViewerText 'FolderPositionText Text "2 / 2"'
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'vk=0x24'
    Assert-ViewerText 'FolderPositionText Text "1 / 2"'
    [IO.File]::WriteAllText($broken, 'bad image')
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'vk=0x74'
    Assert-ViewerText 'FolderPositionText Text "1 / 3"'
    Invoke-ViewerInput scroll '图片查看区' --wheel -1
    Assert-ViewerText '已跳过 1 张'
    Assert-ViewerText 'FolderPositionText Text "3 / 3"'
    Invoke-ViewerInput invoke '显示与 HDR (I)'
    Assert-ViewerText '峰值亮度来源'
    Invoke-ViewerInput invoke '滚轮缩放'
    Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'CTRL+1'
    Assert-ViewerText '缩放 100%'
    Invoke-ViewerInput scroll '图片查看区' --wheel 1
    Assert-ViewerText '缩放 106%'
    Invoke-ViewerInput scroll '峰值亮度来源' --wheel -1
    Start-Sleep -Milliseconds 350
    Assert-ViewerText '缩放 106%'
    Invoke-ViewerInput set-value ZoomSlider 325
    Assert-ViewerText '缩放 325%'
    Invoke-ViewerInput invoke '切换 HDR 模式'
    Assert-ViewerText '峰值亮度来源' -Absent
    Invoke-ViewerInput invoke '切换 HDR 模式'
    Assert-ViewerText '完整 HDR'
    Close-TestViewer
    Start-TestViewer $pq $gain
    Assert-ViewerText 'FolderPositionText Text "1 / 2"'
    Assert-ViewerText '16 bit · PQ'
    Invoke-ViewerInput invoke FilmstripItem2
    Assert-ViewerText 'FolderPositionText Text "2 / 2"'
    Assert-ViewerText '完整 HDR'
    Assert-ViewerText '关闭面板'
    Invoke-ViewerInput invoke '切换增益图模式'
    Assert-ViewerText '自适应 HDR'
    Close-TestViewer
} finally {
    $env:HDR_VIEWER_SETTINGS_DIR = $oldSettings
    Close-TestViewer
    foreach ($file in @($gain, $pq, $broken, (Join-Path $root 'viewer.ini'))) {
        if (Test-Path -LiteralPath $file -PathType Leaf) { Remove-Item -LiteralPath $file }
    }
    if (!(Get-ChildItem -LiteralPath $root -Force)) { [IO.Directory]::Delete($root, $false) }
}
