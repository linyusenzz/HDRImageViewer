# Shared by the desktop smoke tests. Scope all inputs to the launched PID.
function Start-TestViewer([string]$Image, [string]$Also) {
    $start = @{ FilePath = $exe; WindowStyle = 'Hidden'; PassThru = $true }
    if ($Image) { $start.ArgumentList = @('"' + $Image + '"') }
    if ($Also) { $start.ArgumentList += '"' + $Also + '"' }
    $script:process = Start-Process @start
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
        $tree = winapp ui inspect -a $process.Id --depth 15 2>&1 | Out-String -Width 500
        # winapp sometimes inserts extra spaces when wrapping long text.
        $found = $tree.Contains($Expected) -or ($tree -replace '\s+', ' ').Contains(($Expected -replace '\s+', ' '))
        if ($LASTEXITCODE -eq 0 -and $tree.Contains('图片查看区') -and $found -ne $Absent.IsPresent) {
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
