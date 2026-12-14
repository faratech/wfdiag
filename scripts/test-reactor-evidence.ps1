# Offline harness tests. Nothing is registered, installed or launched.
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
$module = Import-Module (Join-Path $PSScriptRoot "lib\ReactorEvidence.psm1") -Force -PassThru
$repo = Split-Path -Parent $PSScriptRoot
$root = Join-Path ([IO.Path]::GetTempPath()) ("wfdiag-evidence-" + [Guid]::NewGuid().ToString("N"))
$null = [IO.Directory]::CreateDirectory($root)

function Assert-Rejected {
    param([scriptblock]$Check, [string]$Reason)
    try { & $Check | Out-Null }
    catch {
        if ($_.Exception.Message -notlike "*$Reason*") { throw }
        return
    }
    throw "Expected the check to reject the input with '$Reason'."
}

try {
    $version = Get-WfdiagVersion
    $manifest = [xml](Get-Content -LiteralPath (Join-Path $repo "AppxManifest.xml") -Raw)
    $identity = $manifest.Package.Identity
    $exe = Join-Path $root $manifest.Package.Applications.Application.Executable
    $xmlPath = Join-Path $root "AppxManifest.xml"
    $family = "$($identity.Name)_t6j5qexy2jpp2"
    $package = [pscustomobject]@{
        Name = $identity.Name
        Publisher = $identity.Publisher
        PublisherId = "t6j5qexy2jpp2"
        PackageFullName = ""
        PackageFamilyName = $family
        Architecture = ""
        SignatureKind = "Store"
        InstallLocation = $root
        Version = [Version]"$version.0"
    }
    $runtime = $manifest.Package.Dependencies.PackageDependency
    $framework = [pscustomobject]@{
        Name = $runtime.Name
        Publisher = $runtime.Publisher
        Version = [Version]$runtime.MinVersion
        Architecture = ""
        IsFramework = $true
        PackageFullName = "test-framework"
        InstallLocation = (Join-Path $root "framework")
    }
    & $module {
        param($Package, $Framework)
        $script:Packages = @($Package, $Framework)
        function script:Get-AppxPackage {
            param($Name)
            $script:Packages | Where-Object { $_.Name -eq $Name }
        }
    } $package $framework
    $xaml = [pscustomobject]@{
        ModuleName = "Microsoft.UI.Xaml.dll"
        FileName = (Join-Path $framework.InstallLocation "Microsoft.UI.Xaml.dll")
    }
    $simulatedProcess = [pscustomobject]@{ Modules = @($xaml) }

    foreach ($arch in "x64", "arm64") {
        $package.Architecture = $arch
        $framework.Architecture = $arch
        $package.PackageFullName = "$($package.Name)_$($package.Version)_$($arch)__$($package.PublisherId)"
        $identity.ProcessorArchitecture = $arch
        $manifest.Save($xmlPath)
        # Minimal PE header for reading the machine field. No executable code.
        $header = [byte[]]::new(70)
        $header[0] = 0x4d
        $header[1] = 0x5a
        $header[60] = 64
        $header[64] = 0x50
        $header[65] = 0x45
        $header[68] = 0x64
        $header[69] = if ($arch -eq "x64") { 0x86 } else { 0xaa }
        [IO.File]::WriteAllBytes($exe, $header)
        $app = Get-WfdiagStoreApplication -Architecture $arch
        if ($app.Aumid -cne "$family!App" -or $app.Evidence.binary.architecture -cne $arch) {
            throw "Incorrect application identity."
        }
        $loaded = Get-WfdiagLoadedRuntime -StoreApplication $app -Process $simulatedProcess
        if ($loaded -cne $framework.PackageFullName) { throw "Incorrect framework identity." }
        $framework.Version = [Version]"0.0.0.0"
        Assert-Rejected { Get-WfdiagLoadedRuntime -StoreApplication $app -Process $simulatedProcess } "registered Windows App Runtime"
        $framework.Version = [Version]$runtime.MinVersion
        $other = if ($arch -eq "x64") { "arm64" } else { "x64" }
        Assert-Rejected { Get-WfdiagStoreApplication -Architecture $other } "Expected one registered"
        $package.SignatureKind = "Developer"
        Assert-Rejected { Get-WfdiagStoreApplication } "Store signature"
        $package.SignatureKind = "Store"
        $package.Version = [Version]"0.0.0.0"
        Assert-Rejected { Get-WfdiagStoreApplication } "Expected one registered"
        $package.Version = [Version]"$version.0"
        $header[69] = if ($arch -eq "x64") { 0xaa } else { 0x86 }
        [IO.File]::WriteAllBytes($exe, $header)
        Assert-Rejected { Get-WfdiagStoreApplication } "architectures disagree"
        $manifest.OuterXml.Replace('Name="systemAIModels"', 'Name="other"') |
            Set-Content -LiteralPath $xmlPath -Encoding UTF8
        Assert-Rejected { Get-WfdiagStoreApplication } "capabilities differ"
        $manifest.OuterXml.Replace('Executable="wfdiag.exe"', 'Executable="other.exe"') |
            Set-Content -LiteralPath $xmlPath -Encoding UTF8
        Assert-Rejected { Get-WfdiagStoreApplication } "Installed manifest"
    }
    Write-Output "Store evidence input checks passed on both simulated architectures."
}
finally {
    Remove-Module -ModuleInfo $module
    Remove-Item -LiteralPath $root -Recurse -Force
}
