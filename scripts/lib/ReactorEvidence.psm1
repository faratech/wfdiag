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
        $reader.BaseStream.Position = $reader.ReadUInt32()
        if ($reader.ReadUInt32() -ne 0x4550) { throw "Missing PE header in '$path'." }
        $arch = switch ([int]$reader.ReadUInt16()) {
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
        executableSha256 = $hash
    }
}

Export-ModuleMember -Function Get-WfdiagVersion, Get-WfdiagBinaryIdentity
