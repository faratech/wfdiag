# Reactor validation orchestrator: run validation suites and aggregate one
# JSON report.
#
# Suites:
#   startup - repeated native startup/settings lifecycle gate, then the exit
#             gate (closing the window stops the engine)
#   live-system - live native system projection + crash/module checks
#   about   - installed Store oracle vs Reactor About-dialog parity
#   flows   - mandatory hermetic AI plus supplemental live chat/report and remediation
#   roadmap - wide light and compact dark guided troubleshooting on the candidate
#   readouts - measured graphs, a real foreground sample and isolated Storage actions
#   visual  - capture-reactor-variants.ps1 + check-variants.py
#   x64     - build + validate the x64 candidate (host or CI)
#   readiness - repository-wide cutover readiness contract
#   gates   - scripts/check-external-gates.py (crates.io, runtime drift)
#   all     - everything above
#
# -Store runs only live-system, chat, report and remediation against the
# installed package. Development-only suites still require -Executable.
# Aggregated report: validation-reports/<stamp>/summary.json

param(
    [Parameter(ParameterSetName = "Validation")]
    [ValidateSet("startup", "live-system", "about", "flows", "roadmap", "readouts", "visual", "x64", "readiness", "gates", "all")]
    [string[]]$Suite = @("all"),
    # Mandatory: the evidence must name the exact binary under test. A
    # default here pointed at an aarch64 debug exe that x64 hosts cannot
    # launch, silently divorcing the reports from the candidate
    # (2026-09-03 audit #315).
    [Parameter(Mandatory = $true, ParameterSetName = "Validation")]
    [string]$Executable,
    [Parameter(Mandatory = $true, ParameterSetName = "Store")]
    [switch]$Store,
    [Parameter(ParameterSetName = "Validation")]
    [string]$BuildRoot,
    [Parameter(ParameterSetName = "Validation")]
    [ValidateSet("x64","arm64")]
    [string]$ExpectedArchitecture,
    [string]$ReportsRoot = "validation-reports"
)

$ErrorActionPreference = "Continue"

function Invoke-ReactorPython {
    # A missing python leaves $LASTEXITCODE holding the PREVIOUS suite's
    # code (CommandNotFoundException never sets it), so both the aggregated
    # and the standalone verdict would read stale. Resolve the interpreter
    # first and fail loudly with a dedicated code instead.
    [CmdletBinding()]
    param([Parameter(Mandatory = $true)][string]$Script, [string[]]$ScriptArguments = @())
    $python = Get-Command python -ErrorAction SilentlyContinue
    if ($null -eq $python) {
        Write-Host "  python was not found on PATH; cannot run $Script"
        return @{ Output = @("python not found"); ExitCode = 3 }
    }
    $output = & $python.Source $Script @ScriptArguments 2>&1
    return @{ Output = $output; ExitCode = $LASTEXITCODE }
}
Set-StrictMode -Version Latest
if (-not $BuildRoot) { $BuildRoot = Split-Path -Parent $PSScriptRoot }

$repoRoot = Split-Path -Parent $PSScriptRoot
$stamp = Get-Date -Format "yyyyMMdd-HHmmss-fff"
$targetArguments = @("-Executable", $Executable)
$flows = @("scan-review", "ai-flows", "chat", "report", "remediation")
if ($Store) {
    $Suite = @("live-system", "flows")
    $targetArguments = @("-Store")
    $flows = @("chat", "report", "remediation")
}
if ($Suite -contains "all") {
    $Suite = @(
        "startup", "live-system", "about", "flows", "roadmap", "readouts", "visual", "x64",
        "readiness", "gates"
    )
}
$reportDirectory = Join-Path $ReportsRoot $stamp
if (-not (Test-Path -LiteralPath $reportDirectory)) {
    New-Item -ItemType Directory -Path $reportDirectory -Force | Out-Null
}
$reportDirectory = (Resolve-Path -LiteralPath $reportDirectory).Path

$summary = [ordered]@{
    startedAtUtc = (Get-Date).ToUniversalTime().ToString("o")
    executable = $Executable
    channel = if ($Store) { "Store" } else { "validation" }
    suites = [ordered]@{}
    failures = [System.Collections.Generic.List[string]]::new()
}

if ($Suite -contains "startup") {
    Write-Host "`n=== startup ==="
    $output = & powershell.exe -NoProfile -ExecutionPolicy Bypass `
        -File (Join-Path $PSScriptRoot "test-reactor-startup.ps1") `
        -Executable $Executable 2>&1
    $code = $LASTEXITCODE
    $output | Select-Object -Last 10 | ForEach-Object { Write-Host "  $_" }
    $summary.suites["startup"] = @{ exitCode = $code }
    if ($code -ne 0) {
        $summary.failures.Add("startup exited with code $code")
    }

    # The other end of the lifecycle: closing the window stops the engine.
    Write-Host "`n=== exit ==="
    $output = & powershell.exe -NoProfile -ExecutionPolicy Bypass `
        -File (Join-Path $PSScriptRoot "test-reactor-exit.ps1") `
        -Executable $Executable `
        -OutputDirectory (Join-Path $reportDirectory "exit") 2>&1
    $code = $LASTEXITCODE
    $output | Select-Object -Last 10 | ForEach-Object { Write-Host "  $_" }
    $summary.suites["exit"] = @{ exitCode = $code }
    if ($code -ne 0) {
        $summary.failures.Add("exit gate exited with code $code")
    }
}

if ($Suite -contains "live-system") {
    Write-Host "`n=== live-system ==="
    $output = & powershell.exe -NoProfile -ExecutionPolicy Bypass `
        -File (Join-Path $PSScriptRoot "test-reactor-live-system.ps1") `
        @targetArguments `
        -OutputDirectory (Join-Path $reportDirectory "live-system") 2>&1
    $code = $LASTEXITCODE
    $output | Select-Object -Last 10 | ForEach-Object { Write-Host "  $_" }
    $summary.suites["live-system"] = @{ exitCode = $code }
    if ($code -ne 0) {
        $summary.failures.Add("live-system exited with code $code")
    }
}

if ($Suite -contains "about") {
    Write-Host "`n=== about: Store/Reactor parity ==="
    $output = & powershell.exe -NoProfile -ExecutionPolicy Bypass `
        -File (Join-Path $PSScriptRoot "test-reactor-about-parity.ps1") `
        -Executable $Executable `
        -OutputDirectory (Join-Path $reportDirectory "about-parity") 2>&1
    $code = $LASTEXITCODE
    $output | Select-Object -Last 10 | ForEach-Object { Write-Host "  $_" }
    $summary.suites["about"] = @{ exitCode = $code }
    if ($code -ne 0) {
        $summary.failures.Add("about exited with code $code")
    }
}

if ($Suite -contains "flows") {
    foreach ($name in $flows) {
        Write-Host "`n=== flows: $name ==="
        $output = & powershell.exe -NoProfile -ExecutionPolicy Bypass `
            -File (Join-Path $PSScriptRoot "test-reactor-$name.ps1") `
            @targetArguments `
            -OutputDirectory (Join-Path $reportDirectory $name) 2>&1
        $code = $LASTEXITCODE
        $output | Select-Object -Last 8 | ForEach-Object { Write-Host "  $_" }
        $summary.suites["flows/$name"] = @{ exitCode = $code }
        if ($code -ne 0) {
            $summary.failures.Add("flows/$name exited with code $code")
        }
    }
}

if ($Suite -contains "roadmap") {
    Import-Module (Join-Path $PSScriptRoot "lib\ReactorEvidence.psm1") -Force -ErrorAction Stop
    $binary = Get-WfdiagBinaryIdentity -Executable $Executable
    $summary.binary = $binary
    if ($ExpectedArchitecture -and $ExpectedArchitecture -cne $binary.architecture) {
        $summary.failures.Add("Expected $ExpectedArchitecture but the binary is $($binary.architecture).")
    }
    foreach ($layout in Get-WfdiagRoadmapLayouts) {
        $name = "roadmap/$($layout.key)"
        $folder = Join-Path $reportDirectory $layout.key
        $path = Join-Path $folder ("roadmap-{0}-{1}.json" -f $layout.theme, $layout.width)
        $options = @("-Theme", $layout.theme, "-Width", $layout.width, "-Height", $layout.height)
        if ($layout.allProfiles) { $options += "-AllProfiles" }
        $result = [ordered]@{ exitCode = $null; evidence = $path; verified = $false }
        $summary.suites[$name] = $result
        try {
            if (Test-Path -LiteralPath $path) { throw "Refusing to reuse a previous report." }
            Write-Host "=== $name ==="
            $script = Join-Path $PSScriptRoot "test-reactor-roadmap.ps1"
            $output = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script -Executable $Executable -OutputDirectory $folder @options 2>&1
            $result.exitCode = $LASTEXITCODE
            $output | Select-Object -Last 12 | ForEach-Object { Write-Host "  $_" }
            if ($result.exitCode -ne 0) { throw "Exited with code $($result.exitCode)." }
            Assert-WfdiagRoadmapEvidence -Path $path -Layout $layout -Binary $binary
            $result.verified = $true
        } catch {
            $summary.failures.Add("$name failed. $($_.Exception.Message)")
        }
    }
}

if ($Suite -contains "readouts") {
    Import-Module (Join-Path $PSScriptRoot "lib\ReactorEvidence.psm1") -Force -ErrorAction Stop
    $binary = Get-WfdiagBinaryIdentity -Executable $Executable
    $summary.binary = $binary
    if ($ExpectedArchitecture -and $ExpectedArchitecture -cne $binary.architecture) {
        $summary.failures.Add("Expected $ExpectedArchitecture but the binary is $($binary.architecture).")
    }
    foreach ($layout in Get-WfdiagRoadmapLayouts) {
        $name = "readouts/$($layout.key)"
        $folder = Join-Path $reportDirectory "readouts-$($layout.key)"
        $path = Join-Path $folder "readouts.json"
        $options = @("-Theme", $layout.theme, "-Width", $layout.width, "-Height", $layout.height)
        $result = [ordered]@{ exitCode = $null; evidence = $path; verified = $false }
        $summary.suites[$name] = $result
        try {
            if (Test-Path -LiteralPath $path) { throw "Refusing to reuse a previous report." }
            Write-Host "=== $name ==="
            $script = Join-Path $PSScriptRoot "test-reactor-readouts.ps1"
            $output = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script -Executable $Executable -OutputDirectory $folder @options 2>&1
            $result.exitCode = $LASTEXITCODE
            $output | Select-Object -Last 12 | ForEach-Object { Write-Host "  $_" }
            if ($result.exitCode -ne 0) { throw "Exited with code $($result.exitCode)." }
            Assert-WfdiagReadoutEvidence -Path $path -Layout $layout -Binary $binary
            $result.verified = $true
        } catch {
            $summary.failures.Add("$name failed. $($_.Exception.Message)")
        }
    }
}

if ($Suite -contains "visual") {
    # Keep review evidence and the tracked variant set separate.
    $visualManifest = Join-Path $reportDirectory "visual-variants.json"
    $visualCaptureDirectory = Join-Path $reportDirectory "visual-variants"

    Write-Host "`n=== visual: variants ==="
    $output = & powershell.exe -NoProfile -ExecutionPolicy Bypass `
        -File (Join-Path $PSScriptRoot "capture-reactor-variants.ps1") `
        -Executable $Executable `
        -OutputDirectory $visualCaptureDirectory `
        -VariantsJson $visualManifest 2>&1
    $code = $LASTEXITCODE
    $output | Select-Object -Last 8 | ForEach-Object { Write-Host "  $_" }
    $summary.suites["visual/variants"] = @{ exitCode = $code }
    if ($code -ne 0) {
        $summary.failures.Add("visual/variants exited with code $code")
    }

    Write-Host "`n=== visual: process-refresh triptych ==="
    $output = & powershell.exe -NoProfile -ExecutionPolicy Bypass `
        -File (Join-Path $PSScriptRoot "test-reactor-process-refresh-parity.ps1") `
        -Executable $Executable `
        -OutputDirectory (Join-Path $reportDirectory "process-refresh") `
        -VariantsJson $visualManifest 2>&1
    $code = $LASTEXITCODE
    $output | Select-Object -Last 8 | ForEach-Object { Write-Host "  $_" }
    $summary.suites["visual/process-refresh"] = @{ exitCode = $code }
    if ($code -ne 0) {
        $summary.failures.Add("visual/process-refresh exited with code $code")
    }

    Write-Host "`n=== visual: variants check ==="
    $run = Invoke-ReactorPython -Script (Join-Path $PSScriptRoot "check-variants.py") `
        -ScriptArguments @("--manifest", $visualManifest, "--json")
    $output = $run.Output
    $code = $run.ExitCode
    $output | ForEach-Object { Write-Host "  $_" }
    $summary.suites["visual/check"] = @{ exitCode = $code }
    if ($code -ne 0) {
        $summary.failures.Add("visual/check reported the isolated variants document not ready")
    }
}

if ($Suite -contains "x64") {
    Write-Host "`n=== x64 ==="
    $output = & powershell.exe -NoProfile -ExecutionPolicy Bypass `
        -File (Join-Path $PSScriptRoot "test-reactor-x64.ps1") `
        -BuildRoot $BuildRoot -OutputDirectory (Join-Path $reportDirectory "x64") 2>&1
    $code = $LASTEXITCODE
    $output | Select-Object -Last 10 | ForEach-Object { Write-Host "  $_" }
    $summary.suites["x64"] = @{ exitCode = $code }
    if ($code -ne 0) {
        $summary.failures.Add("x64 exited with code $code")
    }
}

if ($Suite -contains "readiness") {
    Write-Host "`n=== readiness ==="
    $run = Invoke-ReactorPython -Script (Join-Path $PSScriptRoot "check-reactor-readiness.py") `
        -ScriptArguments @("--json")
    $output = $run.Output
    $code = $run.ExitCode
    $output | ForEach-Object { Write-Host "  $_" }
    $summary.suites["readiness"] = @{ exitCode = $code }
    if ($code -ne 0) {
        $summary.failures.Add("readiness reported unresolved cutover requirements")
    }
}

if ($Suite -contains "gates") {
    Write-Host "`n=== gates: external ==="
    $run = Invoke-ReactorPython -Script (Join-Path $PSScriptRoot "check-external-gates.py") `
        -ScriptArguments @("--json")
    $output = $run.Output
    $code = $run.ExitCode
    $output | ForEach-Object { Write-Host "  $_" }
    $summary.suites["gates/external"] = @{
        exitCode = $code
        note = "exit 1 = actionable external change (informational for the owner)"
    }
    # 0 and 1 are results; anything else (2 = could not run, 3 = no Python, a
    # crash) is the check itself failing, which must not read as a pass.
    if ($code -ne 0 -and $code -ne 1) {
        $summary.failures.Add("gates/external failed to run (exit $code)")
    }
}

if ($Store) {
    $observations = @()
    foreach ($name in @("live-system") + $flows) {
        $folder = Join-Path $reportDirectory $name
        $files = @(Get-ChildItem -LiteralPath $folder -Filter "$name*.json" -File -ErrorAction SilentlyContinue)
        if ($files.Count -ne 1) {
            $summary.failures.Add("Expected one Store evidence file for $name.")
            continue
        }
        try {
            $observed = (Get-Content -LiteralPath $files[0].FullName -Raw -ErrorAction Stop | ConvertFrom-Json -ErrorAction Stop).target
            if ($observed.signatureKind -cne "Store" -or -not $observed.loadedRuntime -or
                -not $observed.packageFullName -or -not $observed.binary.executableSha256) {
                throw "Incomplete Store identity."
            }
            $observations += $observed
        }
        catch {
            $summary.failures.Add("Invalid Store evidence for $name. $($_.Exception.Message)")
        }
    }
    if ($observations.Count -gt 0) {
        $summary.target = $observations[0]
        foreach ($observed in $observations) {
            if ($observed.packageFullName -cne $summary.target.packageFullName -or
                $observed.binary.executableSha256 -cne $summary.target.binary.executableSha256 -or
                $observed.loadedRuntime -cne $summary.target.loadedRuntime) {
                $summary.failures.Add("The Store package or runtime changed during the run.")
            }
        }
    }
}

$summary.completedAtUtc = (Get-Date).ToUniversalTime().ToString("o")
$summaryPath = Join-Path $reportDirectory "summary.json"
$summary | ConvertTo-Json -Depth 8 |
    Set-Content -LiteralPath $summaryPath -Encoding UTF8
Write-Host "`nSummary: $summaryPath"
if ($summary.failures.Count -gt 0) {
    foreach ($failure in $summary.failures) {
        Write-Host "FAIL: $failure"
    }
    exit 1
}
Write-Host "All requested suites passed."
exit 0
