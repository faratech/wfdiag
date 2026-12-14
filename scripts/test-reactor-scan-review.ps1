# Exercise the current scan and issue views without starting live collectors,
# opening an external app, touching the clipboard or performing a repair.
param(
    [Parameter(Mandatory = $true)][string]$Executable,
    [string]$OutputDirectory = "validation-reports\scan-review"
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
Import-Module (Join-Path $PSScriptRoot "lib\ReactorUia.psm1") -Force
$candidate = (Resolve-Path -LiteralPath $Executable).ProviderPath
if (Get-Process -Name "wfdiag" -ErrorAction SilentlyContinue) {
    throw "Close the existing WFDiag instance before running the isolated scan review."
}
$outputPath = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)
$directory = [IO.Directory]::CreateDirectory($outputPath).FullName
$version = Get-ReactorApplicationVersion -Executable $candidate -ProbeFile (Join-Path $directory "probe.json")
$expected = (Get-Content -LiteralPath (Join-Path $PSScriptRoot "..\version.json") -Raw | ConvertFrom-Json).version
if ($version -ne $expected) {
    throw "Expected WFDiag $expected, got $version."
}

function Assert-ReviewText {
    param($Root, [string]$Prefix)
    $matchesFound = @(Find-UiaElementsByNamePrefix -Root $Root -Prefix $Prefix -AllowOffscreen)
    if ($matchesFound.Count -eq 0) {
        throw "Missing scan review text '$Prefix'."
    }
    return $matchesFound[0].record.name
}

foreach ($size in @(
    @{ theme = "light"; width = 1280; height = 850 },
    @{ theme = "dark"; width = 780; height = 780 }
)) {
    $session = Start-ReactorCandidate -Executable $candidate -Seconds 20 -Variables @{
        WFDIAG_REACTOR_VISUAL_STATE = "scan-review"
        WFDIAG_REACTOR_WIDTH = $size.width
        WFDIAG_REACTOR_HEIGHT = $size.height
        WFDIAG_REACTOR_THEME = $size.theme
        WFDIAG_NO_TRAY = "1"
    }
    $report = [ordered]@{ version = $version; layout = $size }
    try {
        & (Join-Path $PSScriptRoot "capture-window.ps1") `
            -ResizeOnly -ProcessId $session.process.Id `
            -LogicalWidth $size.width -LogicalHeight $size.height
        $report.dpi = [WfDiagCaptureNative]::GetDpiForWindow($session.process.MainWindowHandle)
        if (-not $report.dpi) { throw "Could not verify the scan review DPI." }
        $root = Get-ReactorUiaRoot -Process $session.process
        $deadline = (Get-Date).AddSeconds(20)
        $review = Wait-UniqueUiaButton -Root $root -Name "Review issues" -Deadline $deadline
        Assert-NoWebViewModules -Process $session.process
        $report.summary = Assert-ReviewText $root "1 critical issue"
        $report.collection = Assert-ReviewText $root "2 of 3 collected"
        $report.first = Assert-ReviewText $root "Start here"
        if ($report.first -notlike "*C:*5.00% free*" -or $report.summary -notlike "*unverified checks*") {
            throw "The critical low-space finding was not ranked first."
        }
        $report.buttons = @($review.record)
        foreach ($name in @("Run additional checks", "Export this scan", "Retry diagnostic Performance Data")) {
            $report.buttons += (Wait-UniqueUiaButton -Root $root -Name $name -Deadline $deadline).record
        }
        Invoke-UiaButtonElement -Element $review.element
        $deadline = (Get-Date).AddSeconds(15)
        $report.storage = (Wait-UniqueUiaButton -Root $root -Name "Run Open Storage settings" -Deadline $deadline).record
        $report.groups = @(
            foreach ($label in @("Failed or incomplete", "Outside this scan", "Requires administrator", "Connectivity tests off")) {
                Assert-ReviewText $root $label
            }
        )
    }
    finally {
        $stop = Stop-ReactorCandidate -Session $session -ExecutablePaths @($candidate) -GraceSeconds 10
        $report.gracefulClose = $stop.gracefulClose
        $report.crashCount = @($stop.crashEvents).Count
        Write-JsonFile -Value $report -Path (Join-Path $directory "scan-review-$($size.theme).json")
    }
    if (-not $report.gracefulClose -or $report.crashCount -gt 0) {
        throw "The scan review fixture did not shut down cleanly."
    }
    Write-Host "Scan review passed at $($size.width) x $($size.height) in $($size.theme) mode."
}
