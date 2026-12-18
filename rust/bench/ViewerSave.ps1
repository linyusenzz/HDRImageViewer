# Scope the file name and Save action to the test viewer's own picker.
function Save-TestImage([string]$Button,[string]$Name,[string]$SuggestedName) {
    $picker = $null
    $dest = Join-Path $out $Name
    if (Test-Path -LiteralPath $dest) { throw "File already exists $dest" }
    Invoke-ViewerInput invoke $Button
    $deadline = [datetime]::UtcNow.AddSeconds(8)
    do {
        Start-Sleep -Milliseconds 250
        $windows = winapp ui list-windows -a $process.Id | Out-String -Width 500
        if ($windows -match 'HWND (\d+): "另存为"') { $picker = [long]$Matches[1]; break }
    } while ([datetime]::UtcNow -lt $deadline)
    if (!$picker) { throw 'Save As dialog did not appear' }
    try {
        if ($SuggestedName) {
            $initial = (winapp ui get-value '文件名:' -a $process.Id -w $picker --type Edit | Out-String).Trim()
            if ($LASTEXITCODE -or $initial -cne $SuggestedName) {
                throw "Expected suggested name '$SuggestedName', got '$initial'"
            }
            Write-Output "Verified suggested name $initial"
        }
        Invoke-ViewerInput set-value '文件名:' $dest --type Edit -w $picker
        $tree = winapp ui inspect -a $process.Id -w $picker --depth 8 --json | Out-String
        # The default human-readable inspector truncates long file names.
        $values = [regex]::Matches($tree,'"value"\s*:\s*("(?:[^"\\]|\\.)*")') |
            ForEach-Object { ConvertFrom-Json -InputObject $_.Groups[1].Value }
        if ($dest -notin $values) { throw "Could not verify the Save As path $dest" }
        Invoke-ViewerInput invoke '保存(S)' --type Button -w $picker
        $deadline = [datetime]::UtcNow.AddSeconds(8)
        do {
            Start-Sleep -Milliseconds 150
            if (Test-Path -LiteralPath $dest -PathType Leaf) { return }
        } while ([datetime]::UtcNow -lt $deadline)
        throw "Save failed for $dest"
    } catch {
        winapp ui invoke '取消' -a $process.Id -w $picker --type Button | Out-Null
        throw
    }
}
