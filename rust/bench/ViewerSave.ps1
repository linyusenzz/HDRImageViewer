# Only inspect the list inside this picker's file type control. The folder
# listing can also expose ListItems with arbitrary file names.
function Select-TestFileType([long]$Picker,[string[]]$Types,[int]$TypeIndex) {
    function Find-TypeList($Nodes) {
        foreach ($node in $Nodes) {
            if ($node.automationId -ceq 'FileTypeControlHost' -and $node.type -eq 'ComboBox') {
                return $node.children.Where({ $_.type -eq 'List' }).children
            }
            if ($node.children) { Find-TypeList $node.children }
        }
    }
    Invoke-ViewerInput invoke FileTypeControlHost -w $Picker --type ComboBox
    Start-Sleep -Milliseconds 250
    $tree = winapp ui inspect -a $process.Id -w $Picker --depth 12 --json | ConvertFrom-Json
    $items = @(Find-TypeList $tree.windows.elements | Where-Object { $_.type -eq 'ListItem' })
    $names = @($items.name)
    if ($items.Count -ne $Types.Count) { throw "Unexpected Save As file types: $names" }
    for ($i = 0; $i -lt $items.Count; $i++) {
        if (!$names[$i].StartsWith($Types[$i])) { throw "Expected $Types in Save As, got $names" }
    }
    Write-Output "Verified Save As file types: $($Types -join ', ')"
    Invoke-ViewerInput invoke $items[$TypeIndex].selector --type ListItem -w $Picker
    $selected = (winapp ui get-value FileTypeControlHost --type ComboBox -a $process.Id -w $Picker | Out-String).Trim()
    if ($selected -cne $names[$TypeIndex]) { throw "Expected '$($names[$TypeIndex])', got '$selected'" }
}

# Scope the file name and Save action to the test viewer's own picker.
function Save-TestImage([string]$Button,[string]$Name,[string]$SuggestedName,[string[]]$Types,[int]$TypeIndex = 0,[switch]$NoWait) {
    $picker = $null
    $dest = Join-Path $out $Name
    if (Test-Path -LiteralPath $dest) { throw "File already exists $dest" }
    if ($Button -eq 'Ctrl+S') {
        Invoke-ViewerInput send-keys --via send-input --target '图片查看区' 'CTRL+S'
    } else {
        Invoke-ViewerInput invoke $Button
    }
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
        if ($Types) {
            Select-TestFileType $picker $Types $TypeIndex
            if ($SuggestedName -and $TypeIndex) {
                $expected = [IO.Path]::ChangeExtension($SuggestedName,[IO.Path]::GetExtension($Name))
                $updated = (winapp ui get-value '文件名:' -a $process.Id -w $picker --type Edit | Out-String).Trim()
                if ($updated -cne $expected) { throw "Expected updated name '$expected', got '$updated'" }
                Write-Output "Verified updated extension $updated"
            }
        }
        # The system picker commits its cached file name if the type list
        # still owns focus. Focus the Edit control before replacing its text.
        Invoke-ViewerInput focus '文件名:' --type Edit -w $picker
        Invoke-ViewerInput set-value '文件名:' $dest --type Edit -w $picker
        # A UIA value change alone can leave the old suggested path cached after
        # a type switch. Generate an edit notification, then verify the full path.
        if ($TypeIndex) {
            Invoke-ViewerInput send-keys --via send-input -w $picker END
            Invoke-ViewerInput send-keys --via send-input -w $picker SPACE
            Invoke-ViewerInput send-keys --via send-input -w $picker BACKSPACE
        }
        $tree = winapp ui inspect -a $process.Id -w $picker --depth 8 --json | Out-String
        # The default human-readable inspector truncates long file names.
        $values = [regex]::Matches($tree,'"value"\s*:\s*("(?:[^"\\]|\\.)*")') |
            ForEach-Object { ConvertFrom-Json -InputObject $_.Groups[1].Value }
        if ($dest -notin $values) { throw "Could not verify the Save As path $dest" }
        Invoke-ViewerInput invoke '保存(S)' --type Button -w $picker
        if ($NoWait) { return }
        $deadline = [datetime]::UtcNow.AddSeconds(8)
        do {
            Start-Sleep -Milliseconds 150
            if (Test-Path -LiteralPath $dest -PathType Leaf) { return }
        } while ([datetime]::UtcNow -lt $deadline)
        throw "Save failed for $dest"
    } catch {
        if ((winapp ui list-windows -a $process.Id | Out-String) -match "HWND ${picker}:") {
            winapp ui invoke '取消' -a $process.Id -w $picker --type Button | Out-Null
        }
        throw
    }
}
