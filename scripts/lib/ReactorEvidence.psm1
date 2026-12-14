# Input identities shared by the development and installed-package checks.
# This module is deliberately independent of UI Automation and WinUI.
Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
$script:RepoRoot = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)

function Get-WfdiagVersion {
    return (Get-Content -LiteralPath (Join-Path $script:RepoRoot "version.json") -Raw |
        ConvertFrom-Json).version
}

function Get-WfdiagBinaryIdentity {
    param([Parameter(Mandatory = $true)][string]$Executable)

    # The runner may be emulated. Read the candidate's PE machine field.
    $path = (Resolve-Path -LiteralPath $Executable).ProviderPath
    $reader = [IO.BinaryReader]::new([IO.File]::OpenRead($path))
    try {
        if ($reader.ReadUInt16() -ne 0x5a4d) { throw "Missing MZ header in '$path'." }
        $reader.BaseStream.Position = 0x3c
        $offset = $reader.ReadUInt32()
        if ($offset -lt 64 -or $offset -gt ($reader.BaseStream.Length - 6)) {
            throw "Invalid PE header offset in '$path'."
        }
        $reader.BaseStream.Position = $offset
        if ($reader.ReadUInt32() -ne 0x4550) { throw "Missing PE header in '$path'." }
        $machine = $reader.ReadUInt16()
        $arch = switch ([int]$machine) {
            0x8664 { "x64" }
            0xaa64 { "arm64" }
            default { throw "Unsupported candidate machine type in '$path'." }
        }
        $reader.BaseStream.Position = 0
        $hash = (Get-FileHash -InputStream $reader.BaseStream -Algorithm SHA256).Hash
    }
    finally {
        $reader.Dispose()
    }
    return [pscustomobject]@{
        executable = [IO.Path]::GetFileName($path)
        architecture = $arch
        peMachine = $machine
        executableSha256 = $hash
    }
}

function Get-WfdiagStoreApplication {
    param(
        [ValidateSet("x64", "arm64")][string]$Architecture,
        [string]$PackageName,
        [string]$ExpectedVersion
    )

    $version = Get-WfdiagVersion
    $packageVersion = [Version]"$version.0"
    $canonical = [xml](Get-Content -LiteralPath (Join-Path $script:RepoRoot "AppxManifest.xml") -Raw)
    $identity = $canonical.Package.Identity
    $application = $canonical.Package.Applications.Application
    if (($PackageName -and $PackageName -cne $identity.Name) -or
        ($ExpectedVersion -and [Version]$ExpectedVersion -ne $packageVersion) -or
        [Version]$identity.Version -ne $packageVersion) {
        throw "Expected the repository's Store identity and package version $packageVersion."
    }

    $publisherId = "t6j5qexy2jpp2"
    $family = "$($identity.Name)_$publisherId"
    $packages = @(Get-AppxPackage -Name $identity.Name | Where-Object {
        $_.PackageFamilyName -ceq $family -and $_.Version -eq $packageVersion -and
        (-not $Architecture -or $_.Architecture.ToString() -ieq $Architecture)
    })
    if ($packages.Count -ne 1) {
        throw "Expected one registered $family package at $packageVersion for the requested architecture. Found $($packages.Count)."
    }
    $package = $packages[0]
    $arch = $package.Architecture.ToString().ToLowerInvariant()
    $fullName = "$($identity.Name)_$($packageVersion)_$($arch)__$publisherId"
    if ($arch -notin @("arm64", "x64") -or $package.PackageFullName -cne $fullName -or
        $package.Name -cne $identity.Name -or $package.Publisher -cne $identity.Publisher -or
        $package.PublisherId -cne $publisherId -or $package.SignatureKind.ToString() -cne "Store") {
        throw "Store signature or package identity mismatch for '$fullName'."
    }

    $manifestPath = Join-Path $package.InstallLocation "AppxManifest.xml"
    $installed = [xml](Get-Content -LiteralPath $manifestPath -Raw)
    $observed = $installed.Package.Identity
    $app = $installed.Package.Applications.Application
    if ($observed.Name -cne $identity.Name -or $observed.Publisher -cne $identity.Publisher -or
        [Version]$observed.Version -ne $packageVersion -or $observed.ProcessorArchitecture -ine $arch -or
        @($app).Count -ne 1 -or $app.Id -cne $application.Id -or
        $app.Executable -cne $application.Executable -or $app.EntryPoint -cne $application.EntryPoint) {
        throw "Installed manifest does not match the release candidate application."
    }

    $expectedCapabilities = @($canonical.Package.Capabilities.SelectNodes("*") | ForEach-Object {
        "$($_.NamespaceURI)#$($_.GetAttribute('Name'))"
    })
    $capabilities = @($installed.Package.Capabilities.SelectNodes("*") | ForEach-Object {
        "$($_.NamespaceURI)#$($_.GetAttribute('Name'))"
    })
    if (Compare-Object -ReferenceObject $expectedCapabilities -DifferenceObject $capabilities -CaseSensitive) {
        throw "Installed capabilities differ from the canonical Store manifest."
    }
    $runtime = $canonical.Package.Dependencies.PackageDependency
    $declared = @($installed.Package.Dependencies.PackageDependency | Where-Object {
        $_.Name -like "Microsoft.WindowsAppRuntime.*"
    })
    if ($declared.Count -ne 1 -or $declared[0].Name -cne $runtime.Name -or
        $declared[0].Publisher -cne $runtime.Publisher -or
        [Version]$declared[0].MinVersion -ne [Version]$runtime.MinVersion) {
        throw "Installed Windows App Runtime dependency differs from the release manifest."
    }
    $path = Join-Path $package.InstallLocation $application.Executable
    $binary = Get-WfdiagBinaryIdentity -Executable $path
    if ($binary.architecture -cne $arch) {
        throw "Installed executable and registered package architectures disagree."
    }
    $aumid = "$family!$($application.Id)"
    return [pscustomobject]@{
        Package = $package
        ManifestPath = $manifestPath
        ApplicationId = $application.Id
        Executable = $application.Executable
        ExecutablePath = $path
        ProcessName = [IO.Path]::GetFileNameWithoutExtension($path)
        Aumid = $aumid
        Evidence = [ordered]@{
            applicationVersion = $version
            packageFullName = $package.PackageFullName
            packageFamilyName = $family
            packageVersion = $packageVersion.ToString()
            signatureKind = $package.SignatureKind.ToString()
            publisher = $package.Publisher
            capabilities = $capabilities
            aumid = $aumid
            binary = $binary
            runtime = $runtime.Name
            runtimePublisher = $runtime.Publisher
            runtimeMinimum = $runtime.MinVersion
        }
    }
}

# A framework-dependent Store build must load XAML from a matching registered
# runtime. Development validation builds for the parity suite are self-contained.
function Get-WfdiagLoadedRuntime {
    param(
        [Parameter(Mandatory = $true)]$Process,
        [Parameter(Mandatory = $true)]$StoreApplication
    )
    $identity = $StoreApplication.Evidence
    $xaml = @($Process.Modules | Where-Object { $_.ModuleName -ieq "Microsoft.UI.Xaml.dll" })
    if ($xaml.Count -ne 1) { throw "Expected exactly one loaded Microsoft.UI.Xaml.dll." }
    $frameworks = @(Get-AppxPackage -Name $identity.runtime | Where-Object {
        $_.IsFramework -and $_.Publisher -ceq $identity.runtimePublisher -and
        $_.Architecture.ToString() -ieq $identity.binary.architecture -and
        [Version]$_.Version -ge [Version]$identity.runtimeMinimum -and
        $xaml[0].FileName -ieq (Join-Path $_.InstallLocation "Microsoft.UI.Xaml.dll")
    })
    if ($frameworks.Count -ne 1) {
        throw "Loaded XAML is outside the expected registered Windows App Runtime."
    }
    return $frameworks[0].PackageFullName
}

Export-ModuleMember -Function Get-WfdiagVersion, Get-WfdiagBinaryIdentity, Get-WfdiagStoreApplication, Get-WfdiagLoadedRuntime
