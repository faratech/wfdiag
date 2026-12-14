# Reactor x64 evidence lane: build the candidate for x64 and run the
# validation suites against it.
#
# On the ARM64 dev host the x64 binary executes under Windows-on-Windows
# emulation — accepted INTERIM evidence (recorded as emulated = true). The
# clean x64 signal comes from .github/workflows/reactor-validation.yml on a
# windows-latest runner.
#
# Requires the host's native cargo with the x86_64-pc-windows-msvc target and
# a staged build tree (see docs/validation/clean-machine-protocol.md).
# $BuildRoot is the repository (Cargo workspace) root; the executable lands
# in the shared workspace target directory.

param(
    [string]$BuildRoot,
    [string]$OutputDirectory = "validation-reports\x64",
    [string[]]$Suites = @("live-system", "chat", "report", "remediation"),
    [ValidateRange(30, 600)][int]$ScanWaitSeconds = 240
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
if (-not $BuildRoot) { $BuildRoot = Split-Path -Parent $PSScriptRoot }

$cargo = Join-Path $env:USERPROFILE ".cargo\bin\cargo.exe"
if (-not (Test-Path -LiteralPath $cargo)) {
    throw "Native cargo not found at $cargo."
}

# The suites this script drives set WFDIAG_REACTOR_* knobs (fixtures, page,
# visual state, settings isolation) and read the --wfdiag-version-probe
# document, all of which are compiled out without `validation` (#186, #212).
$outputRoot = [IO.Directory]::CreateDirectory(
    $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)).FullName
$targetRoot = Join-Path $BuildRoot "target\validation"
$buildArgs = @(
    "build", "--locked", "-p", "wfdiag", "--target-dir", $targetRoot,
    "--target", "x86_64-pc-windows-msvc", "--features", "self-contained,validation"
)
Write-Host "Building x64 self-contained candidate..."
& $cargo @buildArgs --manifest-path (Join-Path $BuildRoot "apps\wfdiag\Cargo.toml")
if ($LASTEXITCODE -ne 0) {
    throw "x64 build failed with exit code $LASTEXITCODE."
}

$executable = Join-Path $targetRoot "x86_64-pc-windows-msvc\debug\wfdiag.exe"
if (-not (Test-Path -LiteralPath $executable)) {
    throw "Built x64 executable not found: $executable"
}

$isEmulated = $true
$arch = (Get-CimInstance Win32_Processor).Architecture
if ($arch -eq 9) {
    # x64 host: this is native x64 execution, not emulation.
    $isEmulated = $false
}

$repoRoot = Split-Path -Parent $PSScriptRoot
$failures = [System.Collections.Generic.List[string]]::new()
$results = @()

foreach ($suite in $Suites) {
    $scriptPath = if ($suite -eq "live-system") {
        Join-Path $repoRoot "scripts\test-reactor-live-system.ps1"
    }
    else {
        Join-Path $repoRoot "scripts\test-reactor-$suite.ps1"
    }
    if (-not (Test-Path -LiteralPath $scriptPath)) {
        $failures.Add("Suite script missing: $scriptPath")
        continue
    }

    Write-Host "=== Suite: $suite (emulated=$isEmulated) ==="
    $suiteDirectory = Join-Path $outputRoot $suite
    # powershell.exe is a native command. Hashtable splatting does not turn
    # keys into PowerShell named parameters at a subprocess boundary.
    $arguments = @("-Executable", $executable, "-OutputDirectory", $suiteDirectory)
    # Only scan-driven suites declare this parameter. In particular, the
    # chat suite accepts ProviderWaitSeconds/HoldSeconds and Windows
    # PowerShell rejects an unknown -ScanWaitSeconds argument before it can
    # launch the test.
    if (@("report", "remediation") -contains $suite) {
        $arguments += @("-ScanWaitSeconds", $ScanWaitSeconds)
    }

    # Surface stderr from every failing child without losing the remaining
    # suites or the JSON report on Windows PowerShell 5.1.
    try {
        $ErrorActionPreference = "Continue"
        $output = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $scriptPath @arguments 2>&1
        $code = $LASTEXITCODE
    }
    finally {
        $ErrorActionPreference = "Stop"
    }
    $output | Select-Object -Last 6 | ForEach-Object { Write-Host "  $_" }
    $results += [pscustomobject]@{
        suite = $suite
        exitCode = $code
        emulated = $isEmulated
        output = @($output | Select-Object -Last 12)
    }
    if ($code -ne 0) {
        $failures.Add("Suite '$suite' exited with code $code.")
    }
}

$report = [ordered]@{
    executable = $executable
    emulated = $isEmulated
    suites = $results
    failures = $failures
}
$stamp = Get-Date -Format "yyyyMMdd-HHmmss"
$reportPath = Join-Path $outputRoot "x64-validation-$stamp.json"
$report | ConvertTo-Json -Depth 8 |
    Set-Content -LiteralPath $reportPath -Encoding UTF8
Write-Host "Report: $reportPath"

if ($failures.Count -gt 0) {
    exit 1
}
Write-Host "x64 validation passed."
exit 0
