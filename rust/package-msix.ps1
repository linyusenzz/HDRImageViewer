#Requires -Version 7.3
# Build both artifacts from the same x64 Rust binary. No registration, signing
# or certificate-store changes. Defaults to a separate preview identity from
# the Store app; pass -Release to align AppxManifest.xml with Package.appxmanifest.
[CmdletBinding()]
param(
    [string]$Toolchain = '1.100.1',
    [switch]$Release,
    [switch]$KeepWork
)

$ErrorActionPreference = 'Stop'
$kit = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
$sdk = Get-ChildItem -LiteralPath $kit -Directory |
    Where-Object { $_.Name -match '^10\.0\.\d+\.\d+$' } |
    Sort-Object { [version]$_.Name } -Descending |
    ForEach-Object { Join-Path $_.FullName 'x64' } |
    Where-Object { (Test-Path "$_\MakePri.exe") -and (Test-Path "$_\MakeAppx.exe") } |
    Select-Object -First 1
if (!$sdk) { throw 'Install the Windows SDK x64 MakePri and MakeAppx tools.' }
$repo = Split-Path -Parent $PSScriptRoot
[xml]$official = Get-Content -Raw -LiteralPath (Join-Path $repo 'Package.appxmanifest')
$root = Join-Path $PSScriptRoot 'target\msix'
$id = [guid]::NewGuid().ToString('N')
$work = Join-Path $root $id
$stage = Join-Path $work 'layout'
$index = Join-Path $work 'index'
$null = New-Item -ItemType Directory -Path $work
try {
    $preview = & (Join-Path $PSScriptRoot 'package-preview.ps1') -Toolchain $Toolchain -Release:$Release -StageTo $stage
    $exe = 'HdrImageViewer.exe'
    if ($Release) {
        $identity = $official.Package.Identity.Name
        $identityPublisher = $official.Package.Identity.Publisher
        $publisherDisplayName = $official.Package.Properties.PublisherDisplayName
        $version = $official.Package.Identity.Version
        $associationName = $official.Package.Applications.Application.Extensions.Extension.FileTypeAssociation.Name
        $displayName = $official.Package.Properties.DisplayName
        if ($displayName -cne 'HdrImageViewer') { throw 'Expected the reserved Store name.' }
        $out = New-Item -ItemType Directory -Path (Join-Path $repo "AppPackages\HdrImageViewer_${version}_x64_Test") -Force
        $msix = Join-Path $out.FullName "HdrImageViewer_${version}_x64.msix"
    } else {
        $identity = 'LinYuSen.HDRImageViewer.RustPreview'
        $identityPublisher = 'CN=HDRImageViewer Rust Preview'
        $publisherDisplayName = 'LinYuSen'
        $version = "$($preview.Version).0"
        $displayName = 'ms-resource:AppTitle'
        $associationName = 'hdrimageviewer.rust.images'
        $msix = [IO.Path]::ChangeExtension($preview.Zip, '.msix')
    }

    # Import release file extensions and language resources. In default preview mode,
    # keep Store identity, publisher, title suffix and package version independent;
    # in -Release mode, align identity, publisher, title and target families with Package.appxmanifest.
    $types = $official.Package.Applications.Application.Extensions.Extension.FileTypeAssociation.SupportedFileTypes
    $languages = $official.Package.Resources
    $translations = @{}
    $assets = New-Item -ItemType Directory -Path (Join-Path $index 'Assets')
    foreach ($asset in 'StoreLogo.png','Square150x150Logo.scale-200.png','Square44x44Logo.scale-200.png',
        'Square44x44Logo.targetsize-24_altform-unplated.png','Square44x44Logo.targetsize-48_altform-lightunplated.png',
        'Wide310x150Logo.scale-200.png','SplashScreen.scale-200.png') {
        Copy-Item -LiteralPath (Join-Path $repo "Assets\$asset") -Destination $assets.FullName
    }
    foreach ($resource in $languages.Resource) {
        $tag = $resource.Language
        $folder = New-Item -ItemType Directory -Path (Join-Path $index "Strings\$tag")
        [xml]$resw = Get-Content -Raw -LiteralPath (Join-Path $repo "Strings\$tag\Resources.resw")
        foreach ($data in @($resw.root.data)) {
            if ($data.name -eq 'AppTitle') {
                if (!$Release) { $data.value += ' · Rust' }
            } elseif ($data.name -notin @('AppxManifestDescription','AppxManifestFileTypeHdrImage')) {
                $null = $resw.root.RemoveChild($data)
            }
        }
        if ($resw.root.data.Count -ne 3) { throw "Missing package translations for $tag" }
        foreach ($entry in $resw.root.data) {
            $translations["$tag/$($entry.name)"] = $entry.value
        }
        $resw.Save((Join-Path $folder.FullName 'Resources.resw'))
    }

    $publisher = 'CN=Microsoft Corporation, O=Microsoft Corporation, L=Redmond, S=Washington, C=US'
    $mpNamespace = ''
    $phoneIdentityXml = ''
    if ($Release) {
        $officialTdfs = @($official.Package.Dependencies.TargetDeviceFamily)
        if ($officialTdfs.Count -eq 0) { throw 'Package.appxmanifest has no TargetDeviceFamily entries.' }
        $targetDeviceFamilies = ($officialTdfs | ForEach-Object {
            "    <TargetDeviceFamily Name=`"$($_.Name)`" MinVersion=`"$($_.MinVersion)`" MaxVersionTested=`"$($_.MaxVersionTested)`" />"
        }) -join "`n"
        if ($official.Package.PhoneIdentity) {
            $mpNamespace = "`n  xmlns:mp=`"http://schemas.microsoft.com/appx/2014/phone/manifest`""
            $phoneIdentityXml = "`n  <mp:PhoneIdentity PhoneProductId=`"$($official.Package.PhoneIdentity.PhoneProductId)`" PhonePublisherId=`"$($official.Package.PhoneIdentity.PhonePublisherId)`" />"
        }
    } else {
        $targetDeviceFamilies = '    <TargetDeviceFamily Name="Windows.Desktop" MinVersion="10.0.26100.0" MaxVersionTested="10.0.26100.0" />'
    }
    $manifest = Join-Path $index 'AppxManifest.xml'
    @"
<?xml version="1.0" encoding="utf-8"?>
<Package xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10"$mpNamespace
  xmlns:uap="http://schemas.microsoft.com/appx/manifest/uap/windows10"
  xmlns:uap3="http://schemas.microsoft.com/appx/manifest/uap/windows10/3"
  xmlns:rescap="http://schemas.microsoft.com/appx/manifest/foundation/windows10/restrictedcapabilities"
  IgnorableNamespaces="uap uap3 rescap">
  <Identity Name="$identity" Publisher="$identityPublisher" Version="$version" ProcessorArchitecture="x64" />$phoneIdentityXml
  <Properties>
    <DisplayName>$displayName</DisplayName>
    <PublisherDisplayName>$publisherDisplayName</PublisherDisplayName>
    <Logo>Assets\StoreLogo.png</Logo>
  </Properties>
  <Dependencies>
$targetDeviceFamilies
    <PackageDependency Name="Microsoft.WindowsAppRuntime.2" MinVersion="2.6.4.0" Publisher="$publisher" />
    <PackageDependency Name="Microsoft.VCLibs.140.00.UWPDesktop" MinVersion="14.0.33728.0" Publisher="$publisher" />
  </Dependencies>
  $($languages.OuterXml)
  <Applications>
    <Application Id="App" Executable="$exe" EntryPoint="Windows.FullTrustApplication">
      <uap:VisualElements DisplayName="$displayName" Description="ms-resource:AppxManifestDescription"
        BackgroundColor="transparent" Square150x150Logo="Assets\Square150x150Logo.png"
        Square44x44Logo="Assets\Square44x44Logo.png">
        <uap:DefaultTile Wide310x150Logo="Assets\Wide310x150Logo.png" />
        <uap:SplashScreen Image="Assets\SplashScreen.png" />
      </uap:VisualElements>
      <Extensions>
        <uap3:Extension Category="windows.fileTypeAssociation">
          <uap3:FileTypeAssociation Name="$associationName" MultiSelectModel="Player">
            <uap:DisplayName>ms-resource:AppxManifestFileTypeHdrImage</uap:DisplayName>
            $($types.OuterXml)
          </uap3:FileTypeAssociation>
        </uap3:Extension>
      </Extensions>
    </Application>
  </Applications>
  <Capabilities><rescap:Capability Name="runFullTrust" /></Capabilities>
</Package>
"@ | Set-Content -LiteralPath $manifest -Encoding utf8

    # Make one PRI containing all 12 translations and all icon variants. The
    # default autoResourcePackage options would split languages into other PRIs.
    $config = Join-Path $work 'priconfig.xml'
    $pri = Join-Path $stage 'resources.pri'
    $log = Join-Path $work 'makepri.log'
    & "$sdk\makepri.exe" createconfig /cf $config /dq en-US /pv 10.0.0 > $log
    if ($LASTEXITCODE) { throw "MakePri createconfig failed. See $log" }
    [xml]$xml = Get-Content -Raw -LiteralPath $config
    $null = $xml.resources.RemoveChild($xml.resources.packaging)
    $xml.Save($config)
    & "$sdk\makepri.exe" new /pr $index /cf $config /mn $manifest /of $pri > $log
    if ($LASTEXITCODE) { throw "MakePri new failed. See $log" }
    Copy-Item -LiteralPath $manifest,$assets.FullName -Destination $stage -Recurse
    $pack = Join-Path $work 'makeappx.log'
    & "$sdk\makeappx.exe" pack /d $stage /p $msix /no > $pack
    if ($LASTEXITCODE) { throw "MakeAppx pack failed. See $pack" }
    $unpacked = Join-Path $work 'unpacked'
    & "$sdk\makeappx.exe" unpack /p $msix /d $unpacked /no > (Join-Path $work 'unpack.log')
    if ($LASTEXITCODE) { throw 'MakeAppx could not unpack the new package.' }
    foreach ($item in Get-ChildItem -LiteralPath $stage -Recurse -File) {
        $relative = [IO.Path]::GetRelativePath($stage, $item.FullName)
        $copy = Join-Path $unpacked $relative
        if ((Get-FileHash -LiteralPath $copy).Hash -ne (Get-FileHash -LiteralPath $item.FullName).Hash) {
            throw "MSIX payload mismatch for $relative"
        }
    }
    [xml]$result = Get-Content -LiteralPath (Join-Path $unpacked 'AppxManifest.xml') -Raw
    $package = $result.Package
    $app = $package.Applications.Application
    $association = $app.Extensions.Extension.FileTypeAssociation
    if ($package.Identity.Name -ne $identity -or $package.Identity.Publisher -ne $identityPublisher -or
        $package.Identity.Version -ne $version -or $package.Identity.ProcessorArchitecture -ne 'x64' -or
        $app.Executable -ne $exe -or $app.EntryPoint -ne 'Windows.FullTrustApplication') {
        throw 'Unexpected package identity or activation entry point.'
    }
    if ($Release) {
        if ($package.Properties.DisplayName -cne 'HdrImageViewer' -or
            $app.VisualElements.DisplayName -cne 'HdrImageViewer') {
            throw 'Release display names must be the literal Store-reserved name.'
        }
        $resultTdfs = @($package.Dependencies.TargetDeviceFamily)
        foreach ($expectedTdf in @($official.Package.Dependencies.TargetDeviceFamily)) {
            $matchTdf = @($resultTdfs | Where-Object {
                $_.Name -eq $expectedTdf.Name -and
                $_.MinVersion -eq $expectedTdf.MinVersion -and
                $_.MaxVersionTested -eq $expectedTdf.MaxVersionTested
            })
            if ($matchTdf.Count -ne 1) {
                throw "Release manifest missing expected TargetDeviceFamily $($expectedTdf.Name) ($($expectedTdf.MinVersion)..$($expectedTdf.MaxVersionTested))."
            }
        }
        $exeVersion = (Get-Item -LiteralPath (Join-Path $unpacked $exe)).VersionInfo.FileVersion
        if ($exeVersion -ne $version) {
            throw "Release executable FileVersion '$exeVersion' does not match manifest version '$version'."
        }
    } elseif ($package.Identity.Name -eq $official.Package.Identity.Name) {
        throw 'Preview package must not reuse the Store package identity.'
    }
    if ($association.Name -ne $associationName -or $association.MultiSelectModel -ne 'Player' -or
        (Compare-Object $types.FileType $association.SupportedFileTypes.FileType)) {
        throw 'File associations do not match the release image extensions.'
    }
    if (Compare-Object $languages.Resource.Language $package.Resources.Resource.Language) {
        throw 'Unexpected package languages.'
    }
    [xml]$expected = Get-Content -LiteralPath $manifest -Raw
    if ($package.Dependencies.OuterXml -ne $expected.Package.Dependencies.OuterXml) {
        throw 'Runtime versions changed during packaging.'
    }
    $dump = Join-Path $work 'resources.xml'
    & "$sdk\makepri.exe" dump /if (Join-Path $unpacked 'resources.pri') /of $dump /dt detailed > $log
    if ($LASTEXITCODE) { throw "MakePri dump failed. See $log" }
    [xml]$resources = Get-Content -Raw -LiteralPath $dump
    foreach ($key in 'AppTitle','AppxManifestDescription','AppxManifestFileTypeHdrImage') {
        $candidates = $resources.SelectNodes("//NamedResource[@name='$key']/Candidate")
        foreach ($tag in $languages.Resource.Language) {
            $match = @($candidates | Where-Object { $_.QualifierSet.Qualifier.value -eq $tag })
            if ($match.Count -ne 1 -or !$match[0].Value -or $match[0].Value -cne $translations["$tag/$key"]) {
                throw "Missing, duplicate or incorrect $key for $tag"
            }
            if ($Release -and $key -eq 'AppTitle' -and $match[0].Value.Contains(' · Rust')) {
                throw "Release AppTitle for $tag must not contain preview suffix."
            }
        }
    }
    foreach ($key in 'Square150x150Logo.png','Square44x44Logo.png','Wide310x150Logo.png','SplashScreen.png') {
        if (!$resources.SelectSingleNode("//NamedResource[@name='$key']/Candidate")) { throw "Missing logo $key" }
    }

    [PSCustomObject]@{ Mode = if ($Release) { 'Release' } else { 'Preview' }; Unpacked=if ($KeepWork) { $unpacked }; Zip=$preview.Zip; ZipSHA256=$preview.SHA256; Msix=$msix; MsixSHA256=(Get-FileHash -LiteralPath $msix).Hash }
} finally {
    if (!$KeepWork -and (Test-Path -LiteralPath $work)) {
        $actual = (Resolve-Path -LiteralPath $work).ProviderPath
        if ($actual -ne [IO.Path]::GetFullPath((Join-Path $root $id))) { throw "Unexpected MSIX path $actual" }
        Remove-Item -LiteralPath $actual -Recurse -Force
    }
}
