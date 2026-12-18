#Requires -Version 7.3
# Compare real WinUI dialogs on an interactive zh-CN desktop without writing an export.
param(
    [Parameter(Mandatory)][string]$Integration,
    [Parameter(Mandatory)][string]$Official,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe')
)
$ErrorActionPreference = 'Stop'
if ((Get-Item -LiteralPath $Official).VersionInfo.FileVersion -ne '1.0.50.0') { throw 'Expected 1.0.50.0' }
if (Get-Process -Name HdrImageViewer,hdr-image-viewer -ErrorAction SilentlyContinue) { throw 'A viewer is already running.' }
. (Join-Path $PSScriptRoot 'bench/ViewerUi.ps1')
. (Join-Path $PSScriptRoot 'bench/ViewerSize.ps1')
$root = New-Item -ItemType Directory -Path (Join-Path $PSScriptRoot ('target\save-dialog-' + [guid]::NewGuid().ToString('N')))
Write-Output "Dialog captures in $root"
# Captures must never become album neighbours when the next build starts.
$album = New-Item -ItemType Directory -Path (Join-Path $root 'album')
$source = Copy-Item -LiteralPath (Join-Path $Integration 'codecs\ultrahdr-Rgb.jpg') -Destination $album -PassThru
$hash = (Get-FileHash -LiteralPath $source.FullName).Hash
$old = $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR
$process = $null
$reference = @{}

function Select-DialogOption([string]$Label,[string]$Value) {
    Invoke-ViewerInput invoke $Label --type ComboBox
    Start-Sleep -Milliseconds 300
    Invoke-ViewerInput invoke $Value --type ListItem
}

function Save-DialogState([string]$State, [string[]]$Expected) {
    Start-Sleep -Milliseconds 650
    $tree = winapp ui inspect -a $process.Id --depth 15 | Out-String -Width 900
    if ($LASTEXITCODE) { throw 'Dialog inspection failed' }
    $tree | Set-Content -LiteralPath "$root/$build-$State.txt"
    if ($tree -notmatch 'FolderPositionText Text "1 / 1"') { throw 'Unexpected album contents' }
    $dialog = [regex]::Match(($tree -replace '\s+',' '),'Window "另存为 HDR".+?CloseButton Button "取消"').Value
    foreach ($label in @('ComboBox "导出模式"','PrimaryButton Button "继续"') + $Expected) {
        if (!$dialog.Contains($label)) { throw "Missing $label in $build $State. $dialog" }
    }
    $names = [regex]::Matches($dialog,'(?:ComboBox|CheckBox|Spinner|Button) "[^"]+"|自动参考[^"]+|value="[^"]+"') |
        ForEach-Object { $_.Value }
    $signature = $names -join ' / '
    if ($build -eq 'official') {
        $reference[$State] = $signature
    } elseif ($signature -cne $reference[$State]) {
        throw "Dialog mismatch in $State. Expected $($reference[$State]), got $signature"
    }
    winapp ui screenshot -w $process.MainWindowHandle.ToInt64() -o "$root/$build-$State.png" | Out-Null
    if ($LASTEXITCODE) { throw 'Window capture failed' }
    Write-Output "Verified $build $State $signature"
}

try {
    $env:HDRIV_SETTINGS_PATH = Join-Path $root 'reference.json'
    $env:HDRIV_METADATA_CACHE_DIR = Join-Path $root 'metadata'
    $env:HDR_VIEWER_SETTINGS_DIR = Join-Path $root 'prefs'
    foreach ($build in 'official','rust') {
        $exe = if ($build -eq 'official') { $Official } else { $Viewer }
        Start-TestViewer $source.FullName
        $process.Refresh()
        $hwnd = $process.MainWindowHandle
        $dpi = [ProbeSize]::SetThreadDpiAwarenessContext(-4)
        try {
            if (![ProbeSize]::SetWindowPos($hwnd, 0, 30, 30, 0, 0, 0x15) -or
                ![ProbeSize]::Resize($hwnd,1040,800)) { throw 'Failed to position viewer' }
        } finally { [void][ProbeSize]::SetThreadDpiAwarenessContext($dpi) }
        Start-Sleep -Milliseconds 700
        Invoke-ViewerInput invoke SingleLayerHdrSaveAsButton
        $auto = 'CheckBox "自动计算 Gain-map 重建强度" [on]'
        Save-DialogState 'pq' @('ComboBox "单层 HDR 曲线"',$auto,'自动参考')
        Select-DialogOption '单层 HDR 曲线' 'HLG'
        Save-DialogState 'hlg' @('value="1000"',$auto)
        Invoke-ViewerInput set-value 'HLG 目标峰值' 725 --type Spinner
        Invoke-ViewerInput invoke '自动计算 Gain-map 重建强度' --type CheckBox
        Start-Sleep -Milliseconds 450
        Invoke-ViewerInput set-value 'Gain-map 重建强度 (%)' 37.5 --type Spinner
        Save-DialogState 'manual' @('value="725"','value="37.5"')
        Select-DialogOption '导出模式' '转为 Gain Map HDR'
        Save-DialogState 'gain' @('ComboBox "Ultra HDR Gain-map"','ComboBox "Ultra HDR SDR base 色域"','[disabled]')
        Select-DialogOption '导出模式' 'Gain-map 保真另存为'
        Save-DialogState 'preserve' @()
        Select-DialogOption '导出模式' '单层 HDR'
        Save-DialogState 'return' @('value="725"','value="37.5"')
        Invoke-ViewerInput invoke CloseButton
        Start-Sleep -Milliseconds 500
        Invoke-ViewerInput send-keys --via send-input 'CTRL+S'
        Save-DialogState 'reopen' @('ComboBox "单层 HDR 曲线"',$auto,'自动参考')
        Invoke-ViewerInput invoke CloseButton
        Start-Sleep -Milliseconds 500
        Close-TestViewer
    }
    if ((Get-FileHash -LiteralPath $source.FullName).Hash -ne $hash) { throw 'Source changed' }
} finally {
    $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR = $old
    Close-TestViewer
}
