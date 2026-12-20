# Reactor visual-variant capture: theme x motion over deterministic fixture
# states. Review the report in isolation before updating the tracked set.
#
# Variants are captured with the deterministic fixture environment so the
# only difference between two captures of one state is the requested system
# rendering variable (theme via WFDIAG_REACTOR_THEME, animation via
# SPI_SETCLIENTAREAANIMATION). An explicit motion override first snapshots the
# setting before Windows applies the temporary personalization change, then
# restores and verifies that exact value in a finally block.
#
# Output: PNG captures under -OutputDirectory plus one variants.json record
# per capture (validated by scripts/check-variants.py).

[CmdletBinding(DefaultParameterSetName = "Normal")]
param(
    [Parameter(Mandatory = $true)][string]$Executable,
    [string]$OutputDirectory = "validation-reports\variants\captures",
    [string]$VariantsJson = "validation-reports\variants\reports\variants.json",
    [ValidateSet("dark", "light", "system")]
    [string[]]$Themes = @("dark", "light"),
    [ValidateSet("diagnostics-populated", "monitor-empty", "processes-empty", "settings-bottom", "scan-review", "scan-review-compact")]
    [string[]]$States = @("diagnostics-populated", "monitor-empty", "processes-empty", "settings-bottom"),
    [Parameter(ParameterSetName = "Reduced")][switch]$IncludeReducedMotion,
    [Parameter(ParameterSetName = "Normal")][switch]$NormalMotion,
    [ValidateSet(0, 96, 144, 192)][int]$ExpectedDpi = 0
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

Import-Module (Join-Path $PSScriptRoot "lib\ReactorUia.psm1") -Force

Import-Module (Join-Path $PSScriptRoot "lib\ReactorEvidence.psm1") -Force
Add-Type -AssemblyName System.Windows.Forms

Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class WfVariantNative {
    [DllImport("user32.dll", EntryPoint = "SystemParametersInfoW", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    public static extern bool GetSystemParametersInfo(uint action, uint uiParam, out int pvParam, uint fWinIni);

    [DllImport("user32.dll", EntryPoint = "SystemParametersInfoW", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    public static extern bool SetSystemParametersInfo(uint action, uint uiParam, IntPtr pvParam, uint fWinIni);
}
'@

$SPI_GETCLIENTAREAANIMATION = 0x1042
$SPI_SETCLIENTAREAANIMATION = 0x1043
$SPIF_UPDATEINIFILE = 0x01
$SPIF_SENDCHANGE = 0x02

function Get-ClientAreaAnimation {
    $value = 0
    if (-not [WfVariantNative]::GetSystemParametersInfo(
            $SPI_GETCLIENTAREAANIMATION, 0, [ref]$value, 0)) {
        $code = [Runtime.InteropServices.Marshal]::GetLastWin32Error()
        throw "Could not read the client-area animation setting (Win32 error $code)."
    }
    return $value -ne 0
}

function Set-ClientAreaAnimation {
    param([Parameter(Mandatory = $true)][bool]$Enabled)

    # For this SET action pvParam carries the BOOL value in the pointer-sized
    # argument; passing ref bool (as the old harness did) reports success but
    # leaves the setting unchanged.
    $value = if ($Enabled) { [IntPtr]1 } else { [IntPtr]0 }
    # Windows does not apply SPI_SETCLIENTAREAANIMATION when fWinIni is zero.
    # Snapshot-before-mutation plus the verified outer finally makes this
    # temporary profile-backed change non-destructive.
    if (-not [WfVariantNative]::SetSystemParametersInfo(
            $SPI_SETCLIENTAREAANIMATION, 0, $value,
            $SPIF_UPDATEINIFILE -bor $SPIF_SENDCHANGE)) {
        $code = [Runtime.InteropServices.Marshal]::GetLastWin32Error()
        throw "Could not set client-area animation to '$Enabled' (Win32 error $code)."
    }

    $observed = Get-ClientAreaAnimation
    if ($observed -ne $Enabled) {
        throw "Client-area animation verification failed: requested '$Enabled', observed '$observed'."
    }
}

function Get-AbsolutePath {
    param([Parameter(Mandatory = $true)][string]$Path)

    if ([IO.Path]::IsPathRooted($Path)) {
        return [IO.Path]::GetFullPath($Path)
    }
    return [IO.Path]::GetFullPath((Join-Path (Get-Location).ProviderPath $Path))
}

$resolvedExecutable = (Resolve-Path -LiteralPath $Executable).ProviderPath
$binary = Get-WfdiagBinaryIdentity -Executable $resolvedExecutable
$variantsPath = Get-AbsolutePath -Path $VariantsJson
$manifestDirectory = [IO.Directory]::CreateDirectory((Split-Path -Parent $variantsPath)).FullName
# check-variants.py resolves PNGs relative to the manifest directory's parent.
$recordRoot = (Split-Path -Parent $manifestDirectory).TrimEnd('\') + '\'
if (Get-Process -Name "wfdiag" -ErrorAction SilentlyContinue) {
    throw "Close the existing WFDiag instance before capturing fixtures."
}
if (-not (Test-Path -LiteralPath $OutputDirectory)) {
    New-Item -ItemType Directory -Path $OutputDirectory -Force | Out-Null
}
$outputDirectory = (Resolve-Path -LiteralPath $OutputDirectory).Path

$version = Get-ReactorApplicationVersion -Executable $resolvedExecutable `
    -ProbeFile (Join-Path $manifestDirectory "variants-probe.json")
$expectedVersion = Get-WfdiagVersion
if ($version -ne $expectedVersion) {
    throw "Candidate version '$version' is not the current source version '$expectedVersion'."
}

# State -> (env page, visual state, width, height). Fixture states only:
# deterministic, and visual variants must be pure rendering diffs.
$stateCatalog = @{
    "scan-review" = @{ Page = "diagnostics"; Visual = "scan-review"; Width = 1280; Height = 850 }
    "scan-review-compact" = @{ Page = "diagnostics"; Visual = "scan-review"; Width = 780; Height = 780 }
    "diagnostics-populated" = @{ Page = "diagnostics"; Fixture = "populated"; Width = 1440; Height = 900 }
    "monitor-empty" = @{ Page = "monitor"; Visual = "monitor-empty"; Width = 1440; Height = 1000 }
    "processes-empty" = @{ Page = "processes"; Visual = "processes-empty"; Width = 1440; Height = 1000 }
    "settings-bottom" = @{ Page = "monitor"; Visual = "settings-bottom"; Width = 1440; Height = 900 }
}

# A window handle can appear before the page. Prove that the requested
# state is visible before using its name as the identifier of a capture.
function Wait-VariantState {
    param($Process, [string]$State)
    $prefix = switch ($State) {
        "monitor-empty"         { "Waiting for the first system sample" }
        "processes-empty"       { "Reading running processes" }
        "settings-bottom"       { "Close to tray" }
        "diagnostics-populated" { "17 of 17 collected" }
        # The PC health home leads with the fixture's one problem.
        "scan-review"           { "1 thing needs your attention" }
        "scan-review-compact"   { "1 thing needs your attention" }
        default { throw "No state check for '$State'." }
    }
    $root = Get-ReactorUiaRoot -Process $Process
    $deadline = (Get-Date).AddSeconds(15)
    do {
        $matchesFound = @(Find-UiaElementsByNamePrefix -Root $root -Prefix $prefix)
        if ($matchesFound.Count -gt 0) {
            return $matchesFound[0].record.name
        }
        Start-Sleep -Milliseconds 150
    } while ((Get-Date) -lt $deadline)
    throw "The '$State' capture did not show '$prefix'."
}

$motionSnapshotTaken = $false
$motionMutationAttempted = $false
$originalMotionValue = $false
try {
    if ($IncludeReducedMotion -or $NormalMotion) {
        # Never attempt the mutation unless the exact original value is known.
        $originalMotionValue = Get-ClientAreaAnimation
        $motionSnapshotTaken = $true
        # Mark the attempt before calling SET so even a partial Win32 failure
        # takes the restoration path.
        if ($originalMotionValue -ne [bool]$NormalMotion) {
            $motionMutationAttempted = $true
            Set-ClientAreaAnimation -Enabled ([bool]$NormalMotion)
            Start-Sleep -Milliseconds 300
        }
    }

    $records = @()

    foreach ($theme in $Themes) {
        foreach ($state in $States) {
            $configuration = $stateCatalog[$state]
            # An existing accessibility preference must not be mislabeled
            # as the normal-motion or default-contrast reference.
            $motionReduced = -not (Get-ClientAreaAnimation)
            if (($IncludeReducedMotion -and -not $motionReduced) -or ($NormalMotion -and $motionReduced)) {
                throw "Windows did not retain the selected motion setting."
            }
            $motionLabel = if ($motionReduced) { "reduced" } else { "normal" }
            $highContrast = [Windows.Forms.SystemInformation]::HighContrast

            $variables = @{
                WFDIAG_REACTOR_THEME = $theme
                WFDIAG_REACTOR_WIDTH = [string]$configuration.Width
                WFDIAG_REACTOR_HEIGHT = [string]$configuration.Height
                # Hermetic capture: never touch the developer's real settings.
                WFDIAG_REACTOR_SETTINGS_TEST_PATH =
                    (Join-Path $outputDirectory "$state-$theme-settings.json")
                WFDIAG_NO_TRAY = "1"
            }
            if ($configuration.Contains("Fixture")) {
                $variables.WFDIAG_REACTOR_FIXTURE = $configuration["Fixture"]
                $variables.WFDIAG_REACTOR_PAGE = $configuration["Page"]
            }
            else {
                $variables.WFDIAG_REACTOR_VISUAL_STATE = $configuration["Visual"]
            }

            $session = Start-ReactorCandidate -Executable $resolvedExecutable `
                -Seconds 10 -Variables $variables
            try {
                $captureName = "$state-$theme-$motionLabel"
                if ($highContrast) { $captureName += "-high-contrast" }
                $capturePath = Join-Path $outputDirectory "$captureName.png"
                # A hosted desktop can clamp the startup size to its work area.
                # Restore the intended frame before checking the visible state.
                & (Join-Path $PSScriptRoot "capture-window.ps1") `
                    -ResizeOnly -ProcessId $session.process.Id `
                    -LogicalWidth $configuration.Width -LogicalHeight $configuration.Height
                $observed = Wait-VariantState -Process $session.process -State $state
                $captureRecordPath = if ($capturePath.StartsWith($recordRoot, [StringComparison]::OrdinalIgnoreCase)) {
                    $capturePath.Substring($recordRoot.Length)
                } else {
                    $capturePath
                }
                $null = & (Join-Path $PSScriptRoot "capture-window.ps1") `
                    -ProcessId $session.process.Id `
                    -OutputPath $capturePath `
                    -WindowOnly `
                    -WaitSeconds 15

                $dpi = [WfDiagCaptureNative]::GetDpiForWindow($session.process.MainWindowHandle)
                if ($dpi -eq 0) { throw "Could not determine window DPI for $captureName." }
                if ($ExpectedDpi -and $dpi -ne $ExpectedDpi) {
                    throw "Expected $ExpectedDpi DPI for $captureName, observed $dpi."
                }
                if ($highContrast -ne [Windows.Forms.SystemInformation]::HighContrast -or
                    $motionReduced -ne (-not (Get-ClientAreaAnimation))) {
                    throw "Accessibility settings changed while capturing $captureName."
                }
                $image = [Drawing.Image]::FromFile($capturePath)
                try {
                    if ($image.Width -ne [Math]::Round($configuration.Width * $dpi / 96.0) -or
                        $image.Height -ne [Math]::Round($configuration.Height * $dpi / 96.0)) {
                        throw "Window dimensions changed during capture of $captureName."
                    }
                }
                finally {
                    $image.Dispose()
                }
                $sha256 = (Get-FileHash -LiteralPath $capturePath -Algorithm SHA256).Hash
                $records += [pscustomobject]@{
                    id = $captureName
                    theme = $theme
                    highContrast = $highContrast
                    reducedMotion = $motionReduced
                    dpi = $dpi
                    logicalWidth = $configuration.Width
                    logicalHeight = $configuration.Height
                    scale = $dpi / 96.0
                    experimental = $false
                    state = $state
                    applicationVersion = $version
                    executable = $binary.executable
                    executableSha256 = $binary.executableSha256
                    architecture = $binary.architecture
                    observedText = $observed
                    capturedAtUtc = (Get-Date).ToUniversalTime().ToString("o")
                    png = $captureRecordPath -replace '\\', '/'
                    sha256 = $sha256
                }
                Write-Host "Captured $captureName"
            }
            finally {
                $closed = Stop-ReactorCandidate -Session $session `
                    -ExecutablePaths @($resolvedExecutable) -GraceSeconds 8
                if (-not $closed.gracefulClose -or $closed.crashEvents.Count -ne 0) {
                    throw "Capture '$state' did not exit cleanly."
                }
            }
        }
    }

    # Merge into variants.json
    $document = if (Test-Path -LiteralPath $variantsPath) {
        Get-Content -LiteralPath $variantsPath -Raw | ConvertFrom-Json
    }
    else {
        [pscustomobject]@{
            schema = 1
            applicationVersion = $version
            defects = @(
                [pscustomobject]@{
                    id = "processes-refresh-rendering"
                    status = "open"
                    reported = "2026-08-30"
                    note = "Owner-reported: the process list refresh rendering diverges badly from the Store build. Triptych captures feed the fix."
                }
            )
            variants = @()
        }
    }
    $existing = @($document.variants | Where-Object { $_.id })
    $kept = @($existing | Where-Object {
        $record = $_
        -not ($records | Where-Object { $_.id -eq $record.id })
    })
    $document.variants = @($kept) + @($records)
    $document.applicationVersion = $version
    Write-JsonFile -Value $document -Path $variantsPath
    Write-Host "Variants document updated: $variantsPath ($($records.Count) new records)."
}
finally {
    if ($motionSnapshotTaken -and $motionMutationAttempted) {
        Set-ClientAreaAnimation -Enabled $originalMotionValue
    }
}
