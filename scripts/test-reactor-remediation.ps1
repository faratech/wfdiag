# Reactor validation: review and cancel the System File Checker proposal.
#
# Flow: run a live Quick Scan (issue detection needs committed evidence),
# open the Issues page, wait for maintenance rows, invoke the "System File
# Checker" Repair entry, and assert:
#  1. The initial review has the correct administrative or Repair action.
#  2. Cancel dismisses it. Never approve a repair from this script.
# The separate elevated second confirmation requires manual device evidence.
#
# -IncludeOpenTool additionally runs one benign OpenTool entry and asserts
# the dispatch + result status round-trip.
#
# Output: JSON evidence under -OutputDirectory. Exit 1 on failure.

param(
    [Parameter(Mandatory = $true, ParameterSetName = "Validation")]
    [string]$Executable,
    [Parameter(Mandatory = $true, ParameterSetName = "Store")]
    [switch]$Store,
    [string]$OutputDirectory = "validation-reports\remediation",
    [ValidateRange(30, 600)][int]$ScanWaitSeconds = 180,
    [switch]$IncludeOpenTool
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

Import-Module (Join-Path $PSScriptRoot "lib\ReactorUia.psm1") -Force

$target = Resolve-ReactorTestTarget -Executable $Executable -Store:$Store
$resolvedExecutable = $target.Executable
if (-not (Test-Path -LiteralPath $OutputDirectory)) {
    New-Item -ItemType Directory -Path $OutputDirectory -Force | Out-Null
}
$outputDirectory = (Resolve-Path -LiteralPath $OutputDirectory).Path

$version = $target.Version

$failures = [System.Collections.Generic.List[string]]::new()
$evidence = [ordered]@{
    executable = $resolvedExecutable
    applicationVersion = $version
    target = $target.Evidence
    suite = "remediation"
    quickScan = $null
    reviewAction = $null
    reviewDismissed = $false
    repairConfirmation = "Not exercised. Requires separate elevated validation."
    openToolCheck = $null
    gracefulClose = $null
    crashEvents = @()
    failures = $failures
}

function Find-StatusText {
    param(
        [Parameter(Mandatory = $true)]$Root,
        [Parameter(Mandatory = $true)][datetime]$Deadline,
        [Parameter(Mandatory = $true)][string]$AcceptedPrefix
    )

    do {
        $elements = Get-ReactorUiaDescendants -Root $Root
        for ($index = 0; $index -lt $elements.Count; $index++) {
            $name = $null
            try { $name = [string]$elements.Item($index).Current.Name } catch { continue }
            if ($name.StartsWith($AcceptedPrefix, [StringComparison]::Ordinal)) {
                return $name
            }
        }
        Start-Sleep -Milliseconds 200
    } while ((Get-Date) -lt $Deadline)

    throw "Status beginning with '$AcceptedPrefix' was not observed in time."
}

$session = $null
$validationSettings = $null
try {
    if ($null -eq $target.Installed) {
        # A validation run must never inherit the user's automatic-fix policy
        # or write its scan into the user's normal troubleshooting history.
        $validationSettings = Join-Path $outputDirectory ("review-" + [guid]::NewGuid().ToString("N") + ".json")
        [IO.File]::WriteAllText($validationSettings, (@{
            autoSave = $false
            retainHistory = $false
            autoFixSafeIssues = $false
            networkTestsEnabled = $false
            scanOnStartup = $false
            showNotifications = $false
            aiEnabled = $false
        } | ConvertTo-Json), (New-Object System.Text.UTF8Encoding($false)))
    }
    $session = Start-ReactorTestTarget -Target $target -Page "diagnostics" -ValidationSettings $validationSettings
    $process = $session.process
    $process.Refresh()
    Assert-NoWebViewModules -Process $process
    $root = Get-ReactorUiaRoot -Process $process

    # --- Live Quick Scan (issue detection needs committed evidence) --------
    $scanButton = Wait-UniqueUiaButton -Root $root -Deadline (Get-Date).AddSeconds(10) `
        -Name "Run quick scan"
    Invoke-UiaButtonElement -Element $scanButton.element
    $scanStatus = Find-StatusText -Root $root -Deadline (Get-Date).AddSeconds($ScanWaitSeconds) `
        -AcceptedPrefix "Quick Scan complete"
    $evidence.quickScan = $scanStatus
    Write-Host $scanStatus

    # --- Issues page --------------------------------------------------------
    Expand-ReactorSection $root "Scan details"
    $issuesNav = Wait-UniqueUiaButton -Root $root -Deadline (Get-Date).AddSeconds(10) `
        -Name "Explore PC details" -AllowOffscreen
    Invoke-UiaButtonElement -Element $issuesNav.element
    $tools = Wait-UniqueUiaButton -Root $root -Deadline (Get-Date).AddSeconds(10) -Name "Maintenance" -AllowOffscreen
    Invoke-UiaButtonElement -Element $tools.element
    Start-Sleep -Seconds 2

    # --- Repair confirmation gate ------------------------------------------
    # The maintenance list virtualizes: only viewport rows exist in the UIA
    # tree. Walk the list by scrolling (wheel + ScrollItem on the last
    # realized Run button) until the SFC Repair row is realized. Invoking it
    # opens the Repair confirm dialog without executing anything.
    $repairButton = $null
    $deadline = (Get-Date).AddSeconds(90)
    do {
        $runButtons = @(Get-UiaButtonCandidatesByPrefix -Root $root `
            -Prefix "Run " -AllowOffscreen)
        $sfc = @($runButtons | Where-Object {
            $_.record.name -ceq "Run System File Checker" })
        if ($sfc.Count -eq 1) {
            $repairButton = $sfc[0]
            break
        }
        if ($runButtons.Count -gt 0) {
            try {
                $last = $runButtons[$runButtons.Count - 1].element
                ([Windows.Automation.ScrollItemPattern]$last.GetCurrentPattern(
                    [Windows.Automation.ScrollItemPattern]::Pattern)).ScrollIntoView()
            }
            catch {
                Send-WheelScroll -Notches 3
            }
        }
        else {
            Send-WheelScroll -Notches 3
        }
        Start-Sleep -Milliseconds 300
    } while ((Get-Date) -lt $deadline)
    if (-not $repairButton) {
        throw "The 'Run System File Checker' maintenance row never appeared under scroll."
    }
    Invoke-UiaButtonElement -Element $repairButton.element

    $deadline = (Get-Date).AddSeconds(10)
    $action = Wait-StatusText -Root $root -Deadline $deadline `
        -Accepted @("Administrator rights required", "Continue to confirmation")
    $evidence.reviewAction = $action.matched
    $cancelButton = Wait-UniqueUiaButton -Root $root -Deadline $deadline -Name "Cancel"
    Invoke-UiaButtonElement -Element $cancelButton.element
    $deadline = (Get-Date).AddSeconds(10)
    do {
        $remaining = @(Get-UiaButtonCandidates -Root $root -Name "Cancel")
        if ($remaining.Count -eq 0) { break }
        Start-Sleep -Milliseconds 150
    } while ((Get-Date) -lt $deadline)
    if ($remaining.Count -ne 0) { throw "Cancel did not dismiss the repair review." }
    $null = Wait-UniqueUiaButton -Root $root -Deadline $deadline `
        -Name "Run System File Checker" -AllowOffscreen
    $evidence.reviewDismissed = $true
    Write-Host "Cancelled the initial review without approving an action."

    # --- Optional benign OpenTool round-trip --------------------------------
    if ($IncludeOpenTool) {
        throw "OpenTool validation requires a safe catalog entry; not enabled by default."
    }
}
catch {
    $failures.Add($_.Exception.Message)
}
finally {
    try {
        if ($null -eq $session) { throw "Candidate did not start." }
        $close = Stop-ReactorCandidate -Session $session `
            -ExecutablePaths @($resolvedExecutable) -GraceSeconds 8
        $evidence.gracefulClose = $close.gracefulClose
        $evidence.crashEvents = $close.crashEvents
        if (-not $close.gracefulClose) {
            $failures.Add("Candidate did not close gracefully.")
        }
        if ($close.crashEvents.Count -gt 0) {
            $failures.Add("Crash events recorded for the candidate.")
        }
    }
    catch {
        $failures.Add("Cleanup failed: $($_.Exception.Message)")
    }
    if ($validationSettings) {
        Remove-Item -LiteralPath $validationSettings -Force -ErrorAction SilentlyContinue
    }
}

$stamp = Get-Date -Format "yyyyMMdd-HHmmss"
$evidencePath = Join-Path $outputDirectory "remediation-$stamp.json"
Write-JsonFile -Value $evidence -Path $evidencePath
Write-Host "Evidence: $evidencePath"

if ($failures.Count -gt 0) {
    foreach ($failure in $failures) {
        Write-Host "FAIL: $failure"
    }
    exit 1
}
Write-Host "Remediation validation passed."
exit 0
