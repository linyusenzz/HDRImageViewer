#Requires -Version 7.3
# Local x64 preview only. Uses the installed Windows App Runtime.
[CmdletBinding()]
param([string]$Toolchain = '1.100.1')

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$id = [guid]::NewGuid().ToString('N')
$stage = Join-Path $PSScriptRoot "target\packages\$id"
$exe = & (Join-Path $PSScriptRoot 'build.ps1') -Toolchain $Toolchain -StageTo $stage
if (!(Test-Path -LiteralPath $exe -PathType Leaf)) { throw 'No staged executable.' }
# Keep Cargo's output separate. Both packages use the release executable
# name, which also affects first-flyout focus on some desktop configurations.
$appName = 'HdrImageViewer.exe'
Rename-Item -LiteralPath $exe -NewName $appName -ErrorAction Stop
$codecDir = Join-Path $stage 'encoders\x64'
foreach ($name in 'HdrImageViewer.Native.dll','libheif.dll','libuhdr.dll','libheif-uhdr.dll','libavif-16.dll','libyuv.dll','libjxl.dll','libjxl_threads.dll') {
    if (!(Test-Path -LiteralPath (Join-Path $codecDir $name) -PathType Leaf)) {
        throw "Missing required native component $name"
    }
}
if (Test-Path -LiteralPath (Join-Path $codecDir 'HdrImageViewer.Native.dll') -PathType Leaf) {
    foreach ($pattern in 'libOpenEXR-*.dll','libOpenEXRCore-*.dll','libIex-*.dll','libIlmThread-*.dll') {
        $found = @(Get-ChildItem -LiteralPath $codecDir -File -Filter $pattern)
        if ($found.Count -eq 0) {
            throw "Missing required OpenEXR runtime DLL matching $pattern alongside HdrImageViewer.Native.dll"
        }
    }
}
$oldEncoding = [Console]::OutputEncoding
try {
    [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
    $raw = & cargo "+$Toolchain" metadata --manifest-path (Join-Path $PSScriptRoot 'Cargo.toml') --locked --offline --format-version 1
    if ($LASTEXITCODE) { throw 'Unable to read the locked Rust dependency list.' }
    $metadata = $raw | ConvertFrom-Json
} finally { [Console]::OutputEncoding = $oldEncoding }

$version = ($metadata.packages | Where-Object id -eq $metadata.resolve.root).version
if (!$version) { throw 'Missing package version.' }
foreach ($doc in 'LICENSE','THIRD_PARTY_NOTICES.md') {
    Copy-Item -LiteralPath (Join-Path $repo $doc) -Destination $stage
}
$observer = Join-Path $repo 'Rendering\Data'
$notice = Get-Content -LiteralPath (Join-Path $observer 'NOTICE.md') -Raw
$notice.Replace('at 5 nm intervals', 'at 1 nm intervals') |
    Set-Content -LiteralPath (Join-Path $stage 'CIE-NOTICE.md') -Encoding utf8
Copy-Item -LiteralPath (Join-Path $repo 'external\encoders\x64\licenses') -Destination $codecDir -Recurse
$notices = foreach ($package in $metadata.packages | Where-Object source | Sort-Object name,version) {
    $name = "$($package.name)-$($package.version)"
    $dest = New-Item -ItemType Directory -Path (Join-Path $stage "rust-licenses\$name")
    $files = Get-ChildItem -LiteralPath (Split-Path -Parent $package.manifest_path) -File |
        Where-Object Name -Match '^(LICENSE|COPYING|NOTICE)'
    if (!$files) { throw "Missing license text for $name" }
    $files | Copy-Item -Destination $dest.FullName
    "$name  $($package.license)  $($package.repository)"
}
$notices | Set-Content -LiteralPath (Join-Path $stage 'rust-licenses\packages.txt') -Encoding utf8
$instructions = Join-Path $PSScriptRoot 'PREVIEW.txt'
if (!(Select-String -LiteralPath $instructions -SimpleMatch $appName -Quiet)) {
    throw "Missing $appName in preview instructions."
}
Copy-Item -LiteralPath $instructions -Destination $stage
$target = New-Item -ItemType Directory -Path (Join-Path $repo 'artifacts') -Force
$zip = Join-Path $target.FullName "HDRImageViewer-Rust-$version-win-x64-preview-$($id.Substring(0,8)).zip"
[IO.Compression.ZipFile]::CreateFromDirectory($stage, $zip, [IO.Compression.CompressionLevel]::Optimal, $false)
$archive = [IO.Compression.ZipFile]::OpenRead($zip)
try {
    $files = Get-ChildItem -LiteralPath $stage -File -Recurse -Force
    if ($archive.Entries.Count -ne $files.Count) { throw 'Unexpected number of files in zip.' }
    foreach ($file in $files) {
        $relative = [IO.Path]::GetRelativePath($stage,$file.FullName).Replace('\','/')
        $entry = $archive.GetEntry($relative)
        if (!$entry) { throw "Missing archive entry $relative" }
        $stream = $entry.Open()
        try { $hash = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($stream)) }
        finally { $stream.Dispose() }
        if ($hash -ne (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash) {
            throw "Checksum mismatch for $relative"
        }
    }
} finally { $archive.Dispose() }
[PSCustomObject]@{ Zip = $zip; Files = $files.Count; SHA256 = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash }
