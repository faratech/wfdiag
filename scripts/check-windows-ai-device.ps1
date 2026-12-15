# Read-only, current-user validation. Never launches the app, accepts a
# download, sends a prompt, changes networking or updates a release gate.
[CmdletBinding(DefaultParameterSetName = "Inventory")]
param(
    [Parameter(Mandatory, ParameterSetName = "Template")][switch]$Template,
    [Parameter(Mandatory, ParameterSetName = "Verify")][string]$ObservationPath,
    [Parameter(ParameterSetName = "Verify")][switch]$RequireAion
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
Import-Module (Join-Path $PSScriptRoot "lib\ReactorEvidence.psm1") -Force
if ($Template) {
    New-WfdiagWindowsAiObservations | ConvertTo-Json -Depth 5
    return
}

$arch = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString().ToLowerInvariant()
$app = Get-WfdiagStoreApplication -Architecture $arch
$instances = @(Get-Process -Name $app.ProcessName -ErrorAction SilentlyContinue |
    Where-Object { $_.Path -ieq $app.ExecutablePath })
if ($instances.Count -ne 1) {
    throw "Open the signed Store candidate as the current user and leave it running."
}
$runtime = Get-WfdiagLoadedRuntime -StoreApplication $app -Process $instances[0]
$windows = Get-ItemProperty -LiteralPath 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion'
$accelerators = @(Get-CimInstance Win32_PnPEntity | Where-Object {
    $_.ConfigManagerErrorCode -eq 0 -and ($_.PNPClass -eq 'ComputeAccelerator' -or
        $_.Name -match 'Intel\(R\) AI Boost|AMD.*(IPU|NPU)|Qualcomm.*Hexagon|Neural Processing Unit')
} | ForEach-Object { $_.DeviceID })
$drivers = @(Get-CimInstance Win32_PnPSignedDriver | Where-Object {
    $_.DeviceID -in $accelerators -and $_.DriverVersion
} | ForEach-Object {
    [pscustomobject]@{ model = $_.DeviceName; driver = $_.DriverVersion }
})
if (!$drivers.Count) {
    throw "No active NPU candidate with a driver version was found. Verify the device manually."
}

$report = [ordered]@{
    collectedUtc = [DateTime]::UtcNow.ToString("o")
    windowsBuild = "$($windows.CurrentBuildNumber).$($windows.UBR)"
    store = $app.Evidence
    loadedRuntime = $runtime
    acceleratorCandidates = $drivers
    result = "Inventory only. Confirm the NPU and record offline generation separately."
}
if ($ObservationPath) {
    $observed = Get-Content -LiteralPath $ObservationPath -Raw -Encoding UTF8 | ConvertFrom-Json
    Assert-WfdiagWindowsAiObservations -Observations $observed -Binary $app.Evidence.binary -RequireAion:$RequireAion
    $report.result = if ($RequireAion) {
        "Consistent Aion observations. Human review of the original device evidence is required."
    } else {
        "Consistent Windows AI observations. Human review of the original device evidence is required."
    }
}
[pscustomobject]$report | ConvertTo-Json -Depth 7
