# Shared by the batch smoke test and the side-by-side export benchmark.
. (Join-Path $PSScriptRoot 'ViewerUi.ps1')

if (!('BatchProbe' -as [type])) {
    Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class BatchProbe {
    [DllImport("user32")] static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32", EntryPoint="PostMessageW")] static extern bool PostMessage(IntPtr hwnd, uint msg, UIntPtr wparam, IntPtr lparam);
    public static bool Close(IntPtr hwnd, uint expected) {
        return GetWindowThreadProcessId(hwnd, out var actual) != 0 && actual == expected && PostMessage(hwnd, 16, UIntPtr.Zero, IntPtr.Zero);
    }
}
'@
}
function Get-BatchWindow {
    $windows = winapp ui list-windows -a $process.Id | Out-String -Width 500
    $matchesFound = [regex]::Matches($windows, 'HWND (\d+): "批量导出(?:与分析)?"')
    if ($matchesFound.Count -gt 1) { throw 'Duplicate batch windows' }
    if ($matchesFound.Count -eq 1) { return [long]$matchesFound[0].Groups[1].Value }
}

function Assert-BatchText([string]$Expected) {
    $deadline = [datetime]::UtcNow.AddSeconds(8)
    do {
        Start-Sleep -Milliseconds 160
        if ($process.HasExited) { throw "Viewer exited with $($process.ExitCode)." }
        $tree = winapp ui inspect -a $process.Id -w $batch --depth 12 2>&1 | Out-String -Width 500
        if (!$LASTEXITCODE -and $tree.Contains($Expected)) {
            Write-Output "Verified $Expected"
            return
        }
    } while ([datetime]::UtcNow -lt $deadline)
    throw "Expected '$Expected'. Last batch tree: $tree"
}

function Invoke-BatchMenu {
    # Opening a new batch window uses only UIA. When testing a second
    # invocation, move focus back from the existing batch window first.
    if ($batch) { Invoke-ViewerInput focus -w $main }
    Invoke-ViewerInput invoke MoreButton -w $main --type Button
    Start-Sleep -Milliseconds 350
    # The native overflow can have its own window. Keep the PID filter.
    Invoke-ViewerInput invoke BatchExportButton --type Button
}

function Open-Batch {
    Invoke-BatchMenu
    Start-Sleep -Milliseconds 500
    $script:batch = Get-BatchWindow
    if (!$batch) { throw 'Missing batch window' }
    Assert-BatchText '准备就绪'
}

function Close-Batch {
    if (!$batch -or $process.HasExited) { return }
    if (![BatchProbe]::Close($batch,$process.Id)) { throw 'Unable to close batch window' }
    Start-Sleep -Milliseconds 400
    if (Get-BatchWindow) { throw 'Batch window did not close' }
    $script:batch = $null
    Write-Output 'Verified separate window closed'
}

function Add-BatchFiles([string[]]$Names) {
    $paths = ($Names | ForEach-Object { '"' + (Join-Path $root $_) + '"' }) -join ' '
    Invoke-ViewerInput invoke AddFilesButton -w $batch
    Start-Sleep -Milliseconds 500
    Invoke-ViewerInput set-value '文件名(N):' $paths --type Edit
    Invoke-ViewerInput invoke '打开(O)'
}

function Select-BatchFormat([string]$Name, [switch]$ReleaseViewer) {
    Invoke-ViewerInput invoke FormatSelector -w $batch
    Start-Sleep -Milliseconds 250
    Invoke-ViewerInput invoke $Name --type ListItem
    # The release ComboBox exposes only its "格式" header when collapsed.
    if ($ReleaseViewer -and $Name -match 'HDR PQ \(') {
        Assert-BatchText 'PQ，BT.2020'
    } elseif ($ReleaseViewer -and $Name -match 'JPEG XR') {
        Assert-BatchText '保留线性浮点数据'
    } elseif ($Name -match 'HDR (HLG|PQ)$') {
        Assert-BatchText "16 位 $($Matches[1])"
    } else {
        Assert-BatchText $Name
    }
}

function Select-OutputDirectory([string]$out) {
    Invoke-ViewerInput invoke FolderButton -w $batch
    Start-Sleep -Milliseconds 500
    Invoke-ViewerInput set-value '文件夹:' $out --type Edit
    Invoke-ViewerInput invoke '选择文件夹' --type Button
    Assert-BatchText 'FolderText Text "输出"'
}
