param(
    [string]$Toolchain = '1.100.1',
    [ValidateSet('Release', 'Debug')]
    [string]$Configuration = 'Release',
    [switch]$CompileShader,
    [switch]$SkipCodecs,
    [string]$StageTo
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$manifest = Join-Path $PSScriptRoot 'Cargo.toml'
$codecs = Join-Path $repo 'external\encoders\x64'

# Transitive, non-system PE imports of the pinned libheif and libavif x64 builds.
# Recheck recursively with objdump -p when updating eng/codecs.lock.json.
# This build links its encoders too, so their DLLs are required even for reads.
$runtime = @(
    'libheif.dll', 'libheif-uhdr.dll', 'libavif-16.dll', 'libyuv.dll', 'libaom.dll', 'libbrotlicommon.dll', 'libbrotlidec.dll',
    'libbrotlienc.dll', 'libcryptopp.dll', 'libdav1d-7.dll', 'libde265-0.dll',
    'libgcc_s_seh-1.dll', 'libjpeg-8.dll', 'libkvazaar-7.dll', 'libopenh264-7.dll',
    'libopenjp2-7.dll', 'libopenjph-0.32.dll', 'librav1e.dll', 'libsharpyuv-0.dll',
    'libstdc++-6.dll', 'libSvtAv1Enc-4.dll', 'libwinpthread-1.dll', 'libx264-165.dll',
    'libx265-217.dll', 'zlib1.dll',
    'libdeflate.dll', 'libImath-3_2.dll', 'libzstd.dll',
    'libhwy.dll', 'liblcms2-2.dll', 'libjxl.dll', 'libjxl_cms.dll', 'libjxl_threads.dll'
)
if (-not $SkipCodecs) {
    $native = Join-Path $repo 'native\HdrImageViewer.Native\build\x64\Release'
    $bridge = Join-Path $native 'HdrImageViewer.Native.dll'
    $hashes = $null
    $bundle = Join-Path $codecs 'codec-manifest.json'
    if (Test-Path -LiteralPath $bundle -PathType Leaf) {
        $hashes = (Get-Content -Raw -LiteralPath $bundle | ConvertFrom-Json).files.encoders
    }
    # Prefer the bundled libuhdr.dll under external/encoders/x64 so clean
    # checkouts do not depend on untracked external/_deps build artifacts.
    $bundledUhdr = Join-Path $codecs 'libuhdr.dll'
    $fallbackUhdr = $null
    $lockPath = Join-Path $repo 'eng\codecs.lock.json'
    if (Test-Path -LiteralPath $lockPath -PathType Leaf) {
        $lock = Get-Content -Raw -LiteralPath $lockPath | ConvertFrom-Json
        $uhdrEntry = $lock.sources | Where-Object { $_.name -eq 'libultrahdr' } | Select-Object -First 1
        if ($uhdrEntry -and $uhdrEntry.revision -and $uhdrEntry.revision.Length -ge 12) {
            $revision = $uhdrEntry.revision.Substring(0, 12)
            $fallbackUhdr = Join-Path $repo "external\_deps\codec-upgrade\build-ultrahdr-$revision\libuhdr.dll"
        }
    }
    if (Test-Path -LiteralPath $bundledUhdr -PathType Leaf) {
        $uhdr = $bundledUhdr
    } elseif ($fallbackUhdr -and (Test-Path -LiteralPath $fallbackUhdr -PathType Leaf)) {
        $uhdr = $fallbackUhdr
    } else {
        $searched = if ($fallbackUhdr) { "$bundledUhdr or $fallbackUhdr" } else { $bundledUhdr }
        throw "Missing libuhdr.dll (checked $searched). Build or restore the pinned shared library with python eng/build-codecs.py --apply or use -SkipCodecs."
    }
    if ($hashes) {
        $uhdrHashProp = $hashes.PSObject.Properties['libuhdr.dll']
        if ($uhdrHashProp -and $uhdrHashProp.Value) {
            if ((Get-FileHash -LiteralPath $uhdr -Algorithm SHA256).Hash -ne $uhdrHashProp.Value) {
                throw "Codec checksum mismatch for libuhdr.dll ($uhdr). Restore the pinned codec bundle."
            }
        }
    }
    foreach ($name in $runtime) {
        $path = Join-Path $codecs $name
        if (-not (Test-Path -LiteralPath $path -PathType Leaf)) {
            throw "Missing $path. Restore the codec bundle with python eng/build-codecs.py --apply or use -SkipCodecs."
        }
        if ($hashes -and (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ne $hashes.$name) {
            throw "Codec checksum mismatch for $name. Restore the pinned codec bundle."
        }
    }
}

if ($CompileShader) {
    $kits = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
    $fxc = $null
    if ($env:WindowsSdkVerBinPath) {
        $fxc = Get-Item -LiteralPath (Join-Path $env:WindowsSdkVerBinPath 'x64\fxc.exe') -ErrorAction SilentlyContinue
    }
    if (-not $fxc) {
        $fxc = Get-ChildItem -Path (Join-Path $kits '*\x64\fxc.exe') -File -ErrorAction SilentlyContinue |
            Where-Object { $_.Directory.Parent.Name -match '^\d+(\.\d+){1,3}$' } |
            Sort-Object { [version]$_.Directory.Parent.Name } -Descending | Select-Object -First 1
    }
    if (-not $fxc) { throw 'Install the Windows SDK to regenerate the HEIF shader with fxc.exe.' }
    $source = Join-Path $PSScriptRoot 'shaders\Heif.hlsl'
    $shader = Join-Path $PSScriptRoot 'shaders\Heif.PS.cso'
    & $fxc.FullName /nologo /WX /O3 /Qstrip_debug /Qstrip_reflect /T ps_5_0 /E HeifPSMain /Fo $shader $source | Out-Host
    if ($LASTEXITCODE -ne 0) { throw 'HEIF shader compilation failed.' }
    $source = Join-Path $PSScriptRoot 'shaders\Fit.hlsl'
    $shader = Join-Path $PSScriptRoot 'shaders\Fit.PS.cso'
    & $fxc.FullName /nologo /WX /O3 /Qstrip_debug /Qstrip_reflect /T ps_5_0 /E FitPSMain /Fo $shader $source | Out-Host
    if ($LASTEXITCODE -ne 0) { throw 'Fit preview shader compilation failed.' }
    $source = Join-Path $PSScriptRoot 'shaders\Export.hlsl'
    $shader = Join-Path $PSScriptRoot 'shaders\Export.PS.cso'
    & $fxc.FullName /nologo /WX /O3 /Qstrip_debug /Qstrip_reflect /T ps_5_0 /E ExportPSMain /Fo $shader $source | Out-Host
    if ($LASTEXITCODE -ne 0) { throw 'HDR output shader compilation failed.' }
    $source = Join-Path $PSScriptRoot 'shaders\Gain.hlsl'
    $shader = Join-Path $PSScriptRoot 'shaders\Gain.PS.cso'
    & $fxc.FullName /nologo /WX /O3 /Qstrip_debug /Qstrip_reflect /T ps_5_0 /E GainPSMain /Fo $shader $source | Out-Host
    if ($LASTEXITCODE -ne 0) { throw 'Gain map shader compilation failed.' }
    $source = Join-Path $repo 'Rendering\Shaders\GainMap.hlsl'
    $shader = Join-Path $PSScriptRoot 'shaders\LinearDisplay.PS.cso'
    & $fxc.FullName /nologo /WX /O3 /Qstrip_debug /Qstrip_reflect /T ps_5_0 /E BaseImagePSMain /Fo $shader /D LINEAR_VIEW=1 $source | Out-Host
    if ($LASTEXITCODE -ne 0) { throw 'Linear display shader compilation failed.' }
    $shader = Join-Path $PSScriptRoot 'shaders\Tile.PS.cso'
    & $fxc.FullName /nologo /WX /O3 /Qstrip_debug /Qstrip_reflect /T ps_5_0 /E BaseImagePSMain /Fo $shader /D LINEAR_VIEW=1 /D LINEAR_VIEW_TILE=1 $source | Out-Host
    if ($LASTEXITCODE -ne 0) { throw 'Tile shader compilation failed.' }
    $source = Join-Path $PSScriptRoot 'shaders\Linear.hlsl'
    foreach ($factor in 1,2) {
        $shader = Join-Path $PSScriptRoot "shaders\Linear$factor.PS.cso"
        & $fxc.FullName /nologo /WX /O3 /Qstrip_debug /Qstrip_reflect /T ps_5_0 /E LinearViewPS /Fo $shader /D "STEP=$factor" $source | Out-Host
        if ($LASTEXITCODE -ne 0) { throw "Linear shader $factor compilation failed." }
    }
    $source = Join-Path $PSScriptRoot 'shaders\Compare.hlsl'
    $shader = Join-Path $PSScriptRoot 'shaders\Compare.PS.cso'
    & $fxc.FullName /nologo /WX /O3 /Qstrip_debug /Qstrip_reflect /T ps_5_0 /E DifferencePS /Fo $shader $source | Out-Host
    if ($LASTEXITCODE -ne 0) { throw 'Comparison shader compilation failed.' }
    $source = Join-Path $PSScriptRoot 'shaders\Histogram.hlsl'
    $shader = Join-Path $PSScriptRoot 'shaders\Histogram.CS.cso'
    & $fxc.FullName /nologo /WX /O3 /Qstrip_debug /Qstrip_reflect /T cs_5_0 /E HistogramCS /Fo $shader $source | Out-Host
    if ($LASTEXITCODE -ne 0) { throw 'Histogram shader compilation failed.' }
    $source = Join-Path $PSScriptRoot 'shaders\Highlight.hlsl'
    $shader = Join-Path $PSScriptRoot 'shaders\Highlight.PS.cso'
    & $fxc.FullName /nologo /WX /O3 /Qstrip_debug /Qstrip_reflect /T ps_5_0 /E HighlightPS /Fo $shader $source | Out-Host
    if ($LASTEXITCODE -ne 0) { throw 'Highlight shader compilation failed.' }
    $source = Join-Path $PSScriptRoot 'shaders\Gamut.hlsl'
    $shader = Join-Path $PSScriptRoot 'shaders\Gamut.CS.cso'
    & $fxc.FullName /nologo /WX /O3 /Qstrip_debug /Qstrip_reflect /T cs_5_0 /E GamutCS /Fo $shader $source | Out-Host
    if ($LASTEXITCODE -ne 0) { throw 'Gamut shader compilation failed.' }
    $source = Join-Path $PSScriptRoot 'shaders\Wide.hlsl'
    $shader = Join-Path $PSScriptRoot 'shaders\Wide.CS.cso'
    & $fxc.FullName /nologo /WX /O3 /Qstrip_debug /Qstrip_reflect /T cs_5_0 /E WideCS /Fo $shader $source | Out-Host
    if ($LASTEXITCODE -ne 0) { throw 'Wide reduction shader compilation failed.' }
    $shader = Join-Path $PSScriptRoot 'shaders\Wide.Direct.CS.cso'
    & $fxc.FullName /nologo /WX /O3 /Qstrip_debug /Qstrip_reflect /T cs_5_0 /E WideDirectCS /Fo $shader $source | Out-Host
    if ($LASTEXITCODE -ne 0) { throw 'Wide direct reduction shader compilation failed.' }
    $shader = Join-Path $PSScriptRoot 'shaders\Wide.Reduce.PS.cso'
    & $fxc.FullName /nologo /WX /O3 /Qstrip_debug /Qstrip_reflect /T ps_5_0 /E WideReducePS /D REDUCE_PIXEL=1 /Fo $shader $source | Out-Host
    if ($LASTEXITCODE -ne 0) { throw 'Wide pixel reduction shader compilation failed.' }
    $shader = Join-Path $PSScriptRoot 'shaders\Wide.PS.cso'
    & $fxc.FullName /nologo /WX /O3 /Qstrip_debug /Qstrip_reflect /T ps_5_0 /E WideDisplay /D DISPLAY=1 /Fo $shader $source | Out-Host
    if ($LASTEXITCODE -ne 0) { throw 'Wide display shader compilation failed.' }
}

# Cargo emits UTF-8 JSON, including non-ASCII checkout and target paths.
$previousEncoding = [Console]::OutputEncoding
try {
    [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
    $metadata = & cargo "+$Toolchain" metadata --manifest-path $manifest --locked --no-deps --format-version 1
    if ($LASTEXITCODE -ne 0) { throw 'Cargo metadata failed.' }
    $target = ($metadata | ConvertFrom-Json).target_directory
} finally {
    [Console]::OutputEncoding = $previousEncoding
}
if ($env:CARGO_BUILD_TARGET) {
    if ($env:CARGO_BUILD_TARGET -ne 'x86_64-pc-windows-msvc') { throw 'The viewer requires x64 Windows MSVC.' }
    $target = Join-Path $target $env:CARGO_BUILD_TARGET
}
$options = @('build', '--manifest-path', $manifest, '--locked')
if ($Configuration -eq 'Release') { $options += '--release' }
& cargo "+$Toolchain" @options
if ($LASTEXITCODE -ne 0) { throw 'Rust build failed.' }

$output = Join-Path $target $Configuration.ToLowerInvariant()
$exe = Join-Path $output 'hdr-image-viewer.exe'
if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) { throw "Missing build output $exe" }
if ($StageTo) {
    # The staging directory is always new. Copy only files from this build,
    # never stale DLLs or Cargo's other output from an existing target.
    $output = (New-Item -ItemType Directory -Path $StageTo -ErrorAction Stop).FullName
    $exe = (Copy-Item -LiteralPath $exe -Destination $output -PassThru).FullName
}
Copy-Item -LiteralPath (Join-Path $repo 'Assets\AppIcon.ico') -Destination $output -Force
if (-not $SkipCodecs) {
    $destination = Join-Path $output 'encoders\x64'
    New-Item -ItemType Directory -Path $destination -Force | Out-Null
    function Copy-RuntimeLibrary([string]$Source) {
        if (!$StageTo) {
            $dll = Get-Item -LiteralPath $Source
            $copy = Get-Item -LiteralPath (Join-Path $destination $dll.Name) -ErrorAction SilentlyContinue
            if ($copy -and !$copy.PSIsContainer -and $copy.Length -eq $dll.Length -and
                $copy.LastWriteTimeUtc.Ticks -eq $dll.LastWriteTimeUtc.Ticks) {
                return
            }
        }
        Copy-Item -LiteralPath $Source -Destination $destination -Force
    }
    foreach ($name in $runtime) {
        Copy-RuntimeLibrary (Join-Path $codecs $name)
    }
    Copy-RuntimeLibrary $uhdr
    if (Test-Path -LiteralPath $bridge -PathType Leaf) {
        Copy-RuntimeLibrary $bridge
        Get-ChildItem -LiteralPath $native -File -Filter '*.dll' |
            Where-Object { $_.Name -match '^lib(Iex|IlmThread|OpenEXR|OpenEXRCore)-[\d_]+\.dll$' } |
            ForEach-Object { Copy-RuntimeLibrary $_.FullName }
    } else {
        Write-Warning 'OpenEXR unavailable. Build native/HdrImageViewer.Native first.'
    }
}
Write-Output $exe
