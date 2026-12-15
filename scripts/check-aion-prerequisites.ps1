# Developer-only, read-only preflight. The sample is the model-load control.
[CmdletBinding()]
param()
$ErrorActionPreference = "Stop"
$arch = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
$cpu = (Get-CimInstance Win32_Processor | Select-Object -First 1 -ExpandProperty Name)
$framework = [version]'1.1.0.0'
if ($arch -eq 'Arm64' -and $cpu -match 'Snapdragon|Qualcomm') {
    $provider = 'QNN 2.2480.49+'
} elseif ($arch -eq 'X64' -and $cpu -match 'Intel') {
    $provider = 'OpenVINO 1.8.95+ (Lunar Lake)'
} elseif ($arch -eq 'X64' -and $cpu -match 'AMD|Ryzen') {
    $provider = 'VitisAI 1.8.80+ (Ryzen AI)'
    $framework = [version]'1.1.0.2'
} else {
    throw "No supported preview hardware profile for $arch / $cpu"
}

$checks = @()
$npu = @(Get-CimInstance Win32_PnPEntity | Where-Object {
    $_.ConfigManagerErrorCode -eq 0 -and
        ($_.PNPClass -eq 'ComputeAccelerator' -or $_.Name -match 'Intel\(R\) AI Boost|AMD.*IPU|Qualcomm.*Hexagon|Neural Processing Unit')
})
$checks += [pscustomobject]@{ Check = 'NPU candidate'; Passed = $npu.Count -gt 0; Detail = $npu.Name -join ', ' }
$manifest = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot '../reactor-baselines/manifest.json') | ConvertFrom-Json
foreach ($requirement in @(
    @{ Name = 'Microsoft.AionInstructPreview.Framework.1.0'; Floor = $framework },
    @{ Name = $manifest.reactor_pin.windows_app_runtime_framework; Floor = [version]$manifest.reactor_pin.windows_app_runtime_min_version }
)) {
    $packages = @(Get-AppxPackage -Name $requirement.Name | Where-Object {
        $_.Architecture -eq $arch -and [version]$_.Version -ge $requirement.Floor
    })
    $checks += [pscustomobject]@{
        Check = "$($requirement.Name) >= $($requirement.Floor)"
        Passed = ($packages.Count -gt 0)
        Detail = ($packages | ForEach-Object { $_.PackageFullName }) -join '; '
    }
}
$checks | Format-Table -AutoSize | Out-Host
Write-Host "Expected execution provider for this architecture: $provider. The framework can acquire it during model creation."
if (@($checks | Where-Object { -not $_.Passed }).Count -gt 0) {
    Write-Host 'See docs/AION_PREVIEW_SETUP.md for developer prerequisites. No changes were made.'
    exit 1
}
Write-Host 'Inventory only. Confirm NPU compatibility and inference in the Microsoft sample, then the registered WFDiag validation build.'
