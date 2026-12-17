# Compare full-resolution single-layer HDR decoding and immutable D3D11
# texture submission. Don't include CLI startup or the first three warmups.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string[]]$Images,
    [string]$Portable = (Join-Path $PSScriptRoot '..\artifacts\HdrImageViewer-1.0.50-win-x64-portable.zip'),
    [string]$Toolchain = '1.100.1',
    [switch]$RustFirst
)
$ErrorActionPreference = 'Stop'
$paths = @($Images | ForEach-Object { (Resolve-Path -LiteralPath $_).Path })
if ($paths.Count -eq 0) { throw 'Provide full-resolution HDR images.' }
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
$bench = Join-Path $stage 'Compare.dll'
& dotnet $compiler /nologo /noconfig /nostdlib+ /optimize+ "/out:$bench" /target:exe @refs "/r:$assembly" (Join-Path $PSScriptRoot 'bench\Compare.cs.txt')
if ($LASTEXITCODE) { throw 'C# benchmark build failed.' }

function Measure-ManagedViewer {
    & dotnet exec --runtimeconfig $runtime $bench @paths
    if ($LASTEXITCODE) { throw 'C# benchmark failed.' }
}

function Measure-RustViewer {
    $previous = $env:HDR_VIEWER_BENCH_INPUT
    try {
        $env:HDR_VIEWER_BENCH_INPUT = $paths -join ';'
        & cargo "+$Toolchain" test --manifest-path (Join-Path $PSScriptRoot 'Cargo.toml') --locked --release bench::decode_and_upload -- --ignored --nocapture
        if ($LASTEXITCODE) { throw 'Rust benchmark failed.' }
    } finally {
        $env:HDR_VIEWER_BENCH_INPUT = $previous
    }
}

Write-Output "C# portable SHA256 $key"
if ($RustFirst) {
    Measure-RustViewer
    Measure-ManagedViewer
} else {
    Measure-ManagedViewer
    Measure-RustViewer
}
