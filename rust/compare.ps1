# -Images compares full-resolution decode and texture submission time.
# -Integration compares FP16 output, with no timing or desktop presentation.
# -GainImage compares all four modes of one gain-map photo at its native size.
# -HeifProfiles compares generated ICC-only AVIF and HEIC stills.
# -ClipboardImages compares unpublished SDR bitmap streams. The clipboard stays untouched.
[CmdletBinding(DefaultParameterSetName='Timing')]
param(
    [Parameter(Mandatory, ParameterSetName='Timing')][string[]]$Images,
    [Parameter(Mandatory, ParameterSetName='Frames')][string]$Integration,
    [Parameter(Mandatory, ParameterSetName='Photo')][string]$GainImage,
    [Parameter(Mandatory, ParameterSetName='Profiles')][switch]$HeifProfiles,
    [Parameter(Mandatory, ParameterSetName='Clipboard')][string[]]$ClipboardImages,
    [string]$Portable = (Join-Path $PSScriptRoot '..\artifacts\HdrImageViewer-1.0.50-win-x64-portable.zip'),
    [string]$Toolchain = '1.100.1',
    [Parameter(ParameterSetName='Timing')][switch]$RustFirst,
    [Parameter(ParameterSetName='Timing')][switch]$WithGainMap
)
$ErrorActionPreference = 'Stop'
if ($PSCmdlet.ParameterSetName -eq 'Timing') {
    $paths = @($Images | ForEach-Object { (Resolve-Path -LiteralPath $_).Path })
    if ($paths.Count -eq 0) { throw 'Provide full-resolution HDR images.' }
}
$archive = (Resolve-Path -LiteralPath $Portable).Path
$key = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash
$stage = Join-Path $PSScriptRoot "target\compare\$key"
$assembly = Join-Path $stage 'HdrImageViewer.dll'
$runtime = Join-Path $stage 'HdrImageViewer.runtimeconfig.json'
if (-not (Test-Path -LiteralPath (Join-Path $stage '.extracted'))) {
    Expand-Archive -LiteralPath $archive -DestinationPath $stage -Force
    if (-not (Test-Path -LiteralPath $assembly)) { throw 'Expected the portable ZIP with HdrImageViewer.dll at its root.' }
    New-Item -Path (Join-Path $stage '.extracted') -ItemType File -Force | Out-Null
}

$root = Split-Path -Parent (Get-Command dotnet -CommandType Application | Select-Object -First 1).Source
$sdk = Get-ChildItem -Directory -Path (Join-Path $root 'sdk\*') |
    Where-Object Name -Match '^\d+\.\d+\.\d+$' | Sort-Object { [version]$_.Name } -Descending | Select-Object -First 1
$pack = Get-ChildItem -Directory -Path (Join-Path $root 'packs\Microsoft.NETCore.App.Ref\10.*') |
    Where-Object Name -Match '^10\.\d+\.\d+$' | Sort-Object { [version]$_.Name } -Descending | Select-Object -First 1
if (-not $pack -or -not $sdk) { throw 'Install .NET SDK 10 and the x64 .NET 10 runtime.' }
$compiler = Join-Path $sdk.FullName 'Roslyn\bincore\csc.dll'
$refs = Get-ChildItem -Path (Join-Path $pack.FullName 'ref\net10.0\*.dll'), (Join-Path $stage 'Vortice.*.dll'), (Join-Path $stage 'SharpGen.Runtime*.dll') |
    ForEach-Object { "/r:$($_.FullName)" }
if ($PSCmdlet.ParameterSetName -eq 'Clipboard') {
    $bench = Join-Path $stage 'ClipboardReference.dll'
    $source = Join-Path $PSScriptRoot 'bench\ClipboardReference.cs.txt'
    $refs += @("/r:$stage\WinRT.Runtime.dll","/r:$stage\Microsoft.Windows.SDK.NET.dll")
} elseif ($PSCmdlet.ParameterSetName -in 'Frames','Photo','Profiles') {
    $bench = Join-Path $stage 'HdrImageViewer.IntegrationTests.dll'
    $source = Join-Path $PSScriptRoot 'bench\PreviewReference.cs.txt'
} else {
    # Access the same internal gain-map decoder used in the release renderer.
    $bench = Join-Path $stage 'HdrImageViewer.IntegrationTests.dll'
    $source = Join-Path $PSScriptRoot 'bench\Compare.cs.txt'
}
& dotnet $compiler /nologo /noconfig /nostdlib+ /optimize+ "/out:$bench" /target:exe @refs "/r:$assembly" $source
if ($LASTEXITCODE) { throw 'C# benchmark build failed.' }

Write-Output "C# portable SHA256 $key"
if ($PSCmdlet.ParameterSetName -eq 'Clipboard') {
    $dir = New-Item -ItemType Directory -Path (Join-Path $PSScriptRoot ('target\clipboard-' + [guid]::NewGuid().ToString('N')))
    $samples = New-Item -ItemType Directory -Path (Join-Path $dir 'input')
    $expected = New-Item -ItemType Directory -Path (Join-Path $dir 'expected')
    $i = 0
    foreach ($path in $ClipboardImages) {
        $file = Get-Item -LiteralPath $path
        if ($file.PSIsContainer -or $file.Extension -notin '.png','.jpg','.jpeg','.gif','.bmp') {
            throw "Expected a common SDR image, got $path"
        }
        Copy-Item -LiteralPath $file.FullName -Destination (Join-Path $samples "$i-$($file.Name)")
        $i++
    }
    Write-Output "Reference PNGs in $expected"
    $old = $env:HDR_VIEWER_CLIPBOARD_CASES
    try {
        $env:HDR_VIEWER_CLIPBOARD_CASES = $dir.FullName
        & dotnet exec --runtimeconfig $runtime $bench $samples.FullName $expected.FullName
        if ($LASTEXITCODE) { throw 'Reference clipboard conversion failed.' }
        & cargo "+$Toolchain" test --manifest-path (Join-Path $PSScriptRoot 'Cargo.toml') --locked --release --features reference-tests files::actions::clipboard_tests::compare_clipboard_png -- --exact --ignored --nocapture
        if ($LASTEXITCODE) { throw 'Clipboard comparison failed.' }
        return
    } finally {
        $env:HDR_VIEWER_CLIPBOARD_CASES = $old
    }
}
if ($PSCmdlet.ParameterSetName -in 'Frames','Photo','Profiles') {
    $dir = New-Item -ItemType Directory -Path (Join-Path $PSScriptRoot ('target\frames-' + [guid]::NewGuid().ToString('N')))
    $generated = New-Item -ItemType Directory -Path (Join-Path $dir 'generated')
    Write-Output "Reference captures in $dir"
    $options = @()
    if ($HeifProfiles) {
        & python -X utf8 (Join-Path $PSScriptRoot 'bench\heif-profiles.py') $generated.FullName
        if ($LASTEXITCODE) { throw 'Creating HEIF profiles failed.' }
        $options = @('--heif-profiles')
        $Integration = $dir.FullName
    } elseif ($PSCmdlet.ParameterSetName -eq 'Photo') {
        $file = Get-Item -LiteralPath $GainImage
        if ($file.PSIsContainer -or $file.Extension -notin '.heic','.heif','.avif','.jpg','.jpeg','.jxl') {
            throw 'Expected a gain-map image file.'
        }
        $name = "photo$($file.Extension)"
        Copy-Item -LiteralPath $file.FullName -Destination (Join-Path $generated $name)
        $options = @('--gain-photo', "generated/$name")
        $Integration = $dir.FullName
    } else {
        # Alternating opaque red / transparent green. Hidden RGB must not bleed through.
        $bitmap = [Drawing.Bitmap]::new(4,4)
        try {
            foreach ($y in 0..3) {
                foreach ($x in 0..3) {
                    $color = if ($x % 2) { [Drawing.Color]::FromArgb(0,0,255,0) } else { [Drawing.Color]::Red }
                    $bitmap.SetPixel($x,$y,$color)
                }
            }
            $bitmap.Save((Join-Path $generated 'alpha.png'),[Drawing.Imaging.ImageFormat]::Png)
        } finally { $bitmap.Dispose() }
    }
    $old = $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_REFERENCE_DIR,$env:HDR_VIEWER_INTEGRATION
    try {
        $env:HDRIV_SETTINGS_PATH = Join-Path $dir 'official.json'
        $env:HDRIV_METADATA_CACHE_DIR = Join-Path $dir 'metadata'
        $env:HDR_VIEWER_REFERENCE_DIR = $dir.FullName
        $env:HDR_VIEWER_INTEGRATION = (Resolve-Path -LiteralPath $Integration).Path
        & dotnet exec --runtimeconfig $runtime $bench $env:HDR_VIEWER_INTEGRATION $dir.FullName @options
        if ($LASTEXITCODE) { throw 'C# capture failed.' }
        & cargo "+$Toolchain" test --manifest-path (Join-Path $PSScriptRoot 'Cargo.toml') --locked --release --features reference-tests renderer::analysis::tests::capture_reference_cases -- --exact --ignored
        if ($LASTEXITCODE) { throw 'Rust capture failed.' }
        if ($PSCmdlet.ParameterSetName -eq 'Photo') {
            Get-Content -LiteralPath (Join-Path $dir 'rust-gain.txt')
        }
        & python -X utf8 (Join-Path $PSScriptRoot 'bench\compare-frames.py') $dir.FullName
        if ($LASTEXITCODE) { throw 'Comparison failed.' }
        if ($HeifProfiles) {
            & python -X utf8 (Join-Path $PSScriptRoot 'bench\heif-profiles.py') $dir.FullName --check
            if ($LASTEXITCODE) { throw 'ICC block centre comparison failed.' }
        }
    } finally {
        $env:HDRIV_SETTINGS_PATH,$env:HDRIV_METADATA_CACHE_DIR,$env:HDR_VIEWER_REFERENCE_DIR,$env:HDR_VIEWER_INTEGRATION = $old
    }
    return
}

function Measure-ManagedViewer {
    $flags = @()
    if ($WithGainMap) { $flags += '--gain' }
    & dotnet exec --runtimeconfig $runtime $bench @flags @paths
    if ($LASTEXITCODE) { throw 'C# benchmark failed.' }
}

function Measure-RustViewer {
    $previous = $env:HDR_VIEWER_BENCH_INPUT
    $previousGain = $env:HDR_VIEWER_BENCH_GAIN
    try {
        $env:HDR_VIEWER_BENCH_INPUT = $paths -join ';'
        $env:HDR_VIEWER_BENCH_GAIN = if ($WithGainMap) { '1' } else { '0' }
        & cargo "+$Toolchain" test --manifest-path (Join-Path $PSScriptRoot 'Cargo.toml') --locked --release bench::decode_and_upload -- --ignored --nocapture
        if ($LASTEXITCODE) { throw 'Rust benchmark failed.' }
    } finally {
        $env:HDR_VIEWER_BENCH_INPUT = $previous
        $env:HDR_VIEWER_BENCH_GAIN = $previousGain
    }
}

if ($RustFirst) {
    Measure-RustViewer
    Measure-ManagedViewer
} else {
    Measure-ManagedViewer
    Measure-RustViewer
}
