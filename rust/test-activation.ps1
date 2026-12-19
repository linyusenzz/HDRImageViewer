#Requires -Version 7.3
# On a Chinese desktop, launch the same portable viewer twice with file arguments.
param(
    [Parameter(Mandatory)][string]$Integration,
    [Parameter(Mandatory)][string]$Official,
    [string]$Viewer = (Join-Path $PSScriptRoot 'target\release\hdr-image-viewer.exe'),
    [string]$Zip
)
$ErrorActionPreference = 'Stop'
$reference = Get-Item -LiteralPath $Official
if ($reference.VersionInfo.FileVersion -ne '1.0.50.0') { throw 'Expected the 1.0.50.0 reference viewer.' }
. (Join-Path $PSScriptRoot 'bench/ViewerUi.ps1')

if (!('ActivationWindow' -as [type])) {
    Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class ActivationWindow {
    [DllImport("user32")] static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32")] static extern bool ShowWindowAsync(IntPtr hwnd, int command);
    [DllImport("user32")] static extern bool IsIconic(IntPtr hwnd);
    [DllImport("user32")] static extern bool IsWindowEnabled(IntPtr hwnd);
    [DllImport("user32")] static extern IntPtr GetLastActivePopup(IntPtr hwnd);
    [DllImport("user32")] static extern IntPtr GetWindow(IntPtr hwnd, uint command);
    [DllImport("user32")] static extern bool PostMessageW(IntPtr hwnd, uint message, IntPtr w, IntPtr l);
    public static IntPtr Picker(IntPtr hwnd, uint expected) {
        if (Minimized(hwnd, expected) || IsWindowEnabled(hwnd)) return IntPtr.Zero;
        var dialog = GetLastActivePopup(hwnd);
        return dialog != hwnd && GetWindow(dialog, 4) == hwnd &&
            GetWindowThreadProcessId(dialog, out var pid) != 0 && pid == expected ? dialog : IntPtr.Zero;
    }
    public static void CancelPicker(IntPtr hwnd, uint expected, IntPtr dialog) {
        if (dialog == IntPtr.Zero || Picker(hwnd, expected) != dialog ||
            !PostMessageW(dialog, 0x10, IntPtr.Zero, IntPtr.Zero))
            throw new Exception("Cannot close owned test picker");
    }
    public static bool Minimized(IntPtr hwnd, uint expected) {
        if (hwnd == IntPtr.Zero || GetWindowThreadProcessId(hwnd, out var pid) == 0 || pid != expected)
            throw new Exception("Test window changed");
        return IsIconic(hwnd);
    }
    public static void Minimize(IntPtr hwnd, uint expected) {
        if (Minimized(hwnd, expected) || !ShowWindowAsync(hwnd, 6))
            throw new Exception("Could not minimize the test window");
    }
}
'@
}

function Wait-ActivationWindow([bool]$Minimized) {
    $deadline = [datetime]::UtcNow.AddSeconds(6)
    do {
        if ($process.HasExited) { throw "Original PID $($process.Id) exited." }
        if ([ActivationWindow]::Minimized($hwnd, $process.Id) -eq $Minimized) { return }
        Start-Sleep -Milliseconds 100
    } while ([datetime]::UtcNow -lt $deadline)
    throw "$build original HWND $hwnd did not reach minimized=$Minimized."
}

# The release's settings page has no viewer canvas. Match all required controls
# in one inspection of this process, not separate snapshots across page changes.
function Assert-ActivationPage($Instance, [string]$Stage, [string[]]$Required) {
    $deadline = [datetime]::UtcNow.AddSeconds(10)
    do {
        Start-Sleep -Milliseconds 200
        if ($Instance.HasExited) { throw "$build PID $($Instance.Id) exited during $Stage." }
        $tree = winapp ui inspect -a $Instance.Id --depth 15 2>&1 | Out-String -Width 900
        $ok = $LASTEXITCODE -eq 0
        $normalized = $tree -replace '\s+', ' '
        foreach ($item in $Required) {
            if (!$normalized.Contains($item)) { $ok = $false }
        }
        if ($ok) { break }
    } while ([datetime]::UtcNow -lt $deadline)
    $record = Join-Path $dir "$Stage.txt"
    $tree | Set-Content -LiteralPath $record
    if (!$ok) { throw "$build missing $Required during $Stage. See $record" }
    Write-Output "Verified $build PID $($Instance.Id) $Stage - $Required"
}

function Close-ActivationChild($Child) {
    if (!$Child -or $Child.HasExited) { return }
    $Child.Refresh()
    if (!$Child.CloseMainWindow() -or !$Child.WaitForExit(6000)) {
        throw "Test child PID $($Child.Id) did not close."
    }
    if ($Child.ExitCode) { throw "Test child PID $($Child.Id) exited with $($Child.ExitCode)." }
}

$root = (New-Item -ItemType Directory -Path (Join-Path $PSScriptRoot ('target\activation-' + [guid]::NewGuid().ToString('N')))).FullName
if ($Zip) {
    $packaged = Join-Path $root 'packaged'
    [IO.Compression.ZipFile]::ExtractToDirectory((Get-Item -LiteralPath $Zip).FullName, $packaged)
    $preview = Get-Item -LiteralPath (Join-Path $packaged 'HdrImageViewer.exe')
} else {
    $preview = Get-Item -LiteralPath $Viewer
}
if ($reference.FullName -eq $preview.FullName) { throw 'Provide two distinct executables.' }
$runningNames = @($reference.BaseName, $preview.BaseName, 'HdrImageViewer', 'hdr-image-viewer' | Sort-Object -Unique)
$old = $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR,$env:WINAPP_UI_WORKFLOW_ID
try {
    if (!$env:WINAPP_UI_WORKFLOW_ID) { $env:WINAPP_UI_WORKFLOW_ID = [guid]::NewGuid().ToString('N') }
    foreach ($build in 'official','rust') {
        if (Get-Process -Name $runningNames -ErrorAction SilentlyContinue) {
            throw 'A viewer is already running. Refusing to redirect to an unowned process.'
        }
        $exe = if ($build -eq 'official') { $reference.FullName } else { $preview.FullName }
        $dir = (New-Item -ItemType Directory -Path (Join-Path $root $build)).FullName
        $env:HDRIV_SETTINGS_PATH = Join-Path $dir 'official.json'
        $env:HDRIV_METADATA_CACHE_DIR = Join-Path $dir 'metadata'
        $env:HDR_VIEWER_SETTINGS_DIR = Join-Path $dir 'prefs'
        $png = Join-Path $Integration 'synthetic-hdr-pq-640x320.png'
        $first = Copy-Item -LiteralPath $png -Destination (Join-Path $dir '初始 图片.png') -PassThru
        # Keep the two redirected files in separate folders. Opening the first
        # argument alone must not accidentally discover the second as a sibling.
        $album = (New-Item -ItemType Directory -Path (Join-Path $dir '二次 打开')).FullName
        $other = (New-Item -ItemType Directory -Path (Join-Path $dir '另一 文件夹')).FullName
        $second = Copy-Item -LiteralPath $png -Destination (Join-Path $album '春日 风景.png') -PassThru
        $third = Copy-Item -LiteralPath (Join-Path $Integration 'codecs\ultrahdr-Rgb.jpg') -Destination (Join-Path $other '冬夜 灯光.jpg') -PassThru
        $files = $first.FullName,$second.FullName,$third.FullName
        $hashes = (Get-FileHash -LiteralPath $files).Hash
        $process = $child = $null
        try {
            Start-TestViewer $first.FullName
            Assert-ActivationPage $process 'initial' @('ViewerFileName Text "初始 图片.png"', 'FolderPositionText Text "1 / 1"')
            Invoke-ViewerInput invoke MoreButton
            Assert-ActivationPage $process 'more-open' @('Button "设置"')
            Invoke-ViewerInput invoke SettingsNavigationItem --type Button
            Assert-ActivationPage $process 'settings' @('ThemeSelector ComboBox')
            $process.Refresh()
            $hwnd = $process.MainWindowHandle
            [ActivationWindow]::Minimize($hwnd, $process.Id)
            Wait-ActivationWindow $true
            $paths = @(('"' + $second.FullName + '"'), ('"' + $third.FullName + '"'))
            $child = Start-Process -FilePath $exe -WindowStyle Hidden -PassThru -ArgumentList $paths
            if (!$child.WaitForExit(10000) -or $child.ExitCode -ne 0) {
                throw "$build file activation PID $($child.Id) did not exit successfully."
            }
            Write-Output "Verified $build redirected PID $($child.Id) exited with 0."
            $child = $null
            Wait-ActivationWindow $false
            Assert-ActivationPage $process 'restored' @('ViewerFileName Text "春日 风景.png"', 'FolderPositionText Text "1 / 2"')
            $process.Refresh()
            if ($process.MainWindowHandle -ne $hwnd) { throw "$build replaced the primary window." }
            Write-Output "Verified $build HWND $hwnd restored. Foreground before test input = $([ViewerForeground]::Matches($process.Id))"
            Invoke-ViewerInput invoke NextImageButton
            $last = @('ViewerFileName Text "冬夜 灯光.jpg"', 'FolderPositionText Text "2 / 2"')
            Assert-ActivationPage $process 'next' $last
            # No arguments should start a separate empty window and leave the first alone.
            $child = Start-Process -FilePath $exe -WindowStyle Hidden -PassThru
            Assert-ActivationPage $child 'independent' @('OpenImageButton Button', 'FolderPositionText Text "0 / 0"')
            $child.Refresh()
            if (!$child.MainWindowHandle -or $child.MainWindowHandle -eq $hwnd -or $child.Id -eq $process.Id) {
                throw "$build did not create an independent window."
            }
            Close-ActivationChild $child
            $child = $null
            Assert-ActivationPage $process 'unchanged' $last
            if ($build -eq 'rust') {
                Invoke-ViewerInput send-keys --target '图片查看区' --via send-input 'CTRL+1'
                Assert-ViewerText '缩放: 100%'
                $single = '"' + $third.FullName + '"'
                $child = Start-Process -FilePath $exe -WindowStyle Hidden -PassThru -ArgumentList $single
                if (!$child.WaitForExit(10000) -or $child.ExitCode) { throw 'Repeat activation failed.' }
                $child = $null
                $same = @('ViewerFileName Text "冬夜 灯光.jpg"', 'FolderPositionText Text "1 / 1"')
                Assert-ActivationPage $process 'reopened' $same
                Assert-ViewerText '缩放: 100%' -Absent
                $path = '"' + $first.FullName + '"'
                $initial = @('ViewerFileName Text "初始 图片.png"', 'FolderPositionText Text "1 / 1"')
                $child = Start-Process -FilePath $exe -WindowStyle Hidden -PassThru -ArgumentList '--new-window',$path
                Assert-ActivationPage $child 'forced' $initial
                Close-ActivationChild $child
                $child = $null
                Invoke-ViewerInput click OpenImageButton
                $deadline = [datetime]::UtcNow.AddSeconds(6)
                do {
                    Start-Sleep -Milliseconds 200
                    $picker = [ActivationWindow]::Picker($hwnd,$process.Id)
                } while (!$picker -and [datetime]::UtcNow -lt $deadline)
                if (!$picker) { throw 'No owned picker found.' }
                try {
                    $child = Start-Process -FilePath $exe -WindowStyle Hidden -PassThru -ArgumentList $path
                    Assert-ActivationPage $child 'during-picker' $initial
                    Close-ActivationChild $child
                    $child = $null
                } finally {
                    [ActivationWindow]::CancelPicker($hwnd,$process.Id,$picker)
                }
                Assert-ActivationPage $process 'after-picker' $same
            }
        } finally {
            try { Close-ActivationChild $child } finally { Close-TestViewer }
        }
        if (Compare-Object $hashes (Get-FileHash -LiteralPath $files).Hash) { throw "$build changed source files." }
        Write-Output "Verified $build source hashes. Activation records in $dir"
    }
} finally {
    $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_SETTINGS_DIR,$env:WINAPP_UI_WORKFLOW_ID = $old
}
