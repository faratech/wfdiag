# Validate the user-facing 2.6.3 flows on a real desktop with isolated settings.
# Uses the validation candidate only. Never accepts a repair, installation,
# clipboard write, file export, outgoing AI request or network probe.
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Executable,
    [string]$OutputDirectory = "validation-reports\roadmap",
    [ValidateRange(600, 4000)][int]$Width = 1240,
    [ValidateRange(600, 3000)][int]$Height = 880,
    [ValidateSet("dark", "light")][string]$Theme = "dark",
    [switch]$AllProfiles
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
Import-Module (Join-Path $PSScriptRoot "lib\ReactorUia.psm1") -Force
if (Get-Process -Name "wfdiag" -ErrorAction SilentlyContinue) {
    throw "Close the existing WFDiag instance before running isolated validation."
}
$target = Resolve-ReactorTestTarget -Executable $Executable
$outputPath = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)
$directory = [IO.Directory]::CreateDirectory($outputPath).FullName
$settingsPath = Join-Path $directory ("isolated-" + [guid]::NewGuid().ToString("N") + ".json")
[IO.File]::WriteAllText($settingsPath, (@{
    autoSave = $false
    retainHistory = $false
    autoFixSafeIssues = $false
    assistantMayRunSafeFixes = $false
    networkTestsEnabled = $false
    networkGroundingEnabled = $false
    cloudFallbackPolicy = "never"
    aiEnabled = $false
    theme = $Theme
    showNotifications = $false
    scanOnStartup = $false
} | ConvertTo-Json), (New-Object System.Text.UTF8Encoding($false)))

$report = [ordered]@{
    applicationVersion = $target.Version
    binary = $target.Evidence.binary
    startedAtUtc = [datetime]::UtcNow.ToString("o")
    viewport = @($Width, $Height)
    theme = $Theme
    profiles = @()
    profileRuns = @()
    health = @()
    features = @()
    gracefulClose = $false
    crashCount = 0
    complete = $false
}
$session = $null

function Find-RoadmapButton([string]$Label, [int]$Seconds = 15) {
    $found = Wait-UniqueUiaButton -Root $root -Deadline (Get-Date).AddSeconds($Seconds) -Name $Label -AllowOffscreen
    return $found.element
}
function Invoke-RoadmapButton([string]$Label, [int]$Seconds = 15) {
    $button = Find-RoadmapButton $Label $Seconds
    Invoke-UiaButtonElement -Element $button
    Start-Sleep -Milliseconds 240
}
function Wait-RoadmapAssessment([string]$ChoiceName) {
    # A full scan can queue behind other collectors. DISM alone has a
    # 330-second deadline. Allow for both collection and the UI projection.
    $seconds = if ($ChoiceName -eq "Check everything") { 660 } else { 360 }
    $run = [ordered]@{ name = $ChoiceName; budgetSeconds = $seconds; elapsedSeconds = 0; complete = $false }
    $report.profileRuns += $run
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $condition = [Windows.Automation.PropertyCondition]::new(
        [Windows.Automation.AutomationElement]::NameProperty, "Recheck")
    try {
        # Search by name on the UIA server while the busy page is changing.
        # Reading properties on every running task in a tight loop can stall
        # the UI on a small hosted worker. Still require a unique button.
        while ($timer.Elapsed.TotalSeconds -lt $seconds) {
            $session.process.Refresh()
            if ($session.process.HasExited) { throw "Candidate exited during '$ChoiceName'." }
            $present = $null
            try {
                $present = $root.FindFirst([Windows.Automation.TreeScope]::Descendants, $condition)
            } catch [System.Management.Automation.MethodInvocationException] {
                # A WinUI redraw can replace the element during the search.
                $present = $null
            }
            if ($null -ne $present) {
                $null = Find-RoadmapButton "Recheck" 10
                $expected = if ($ChoiceName -eq "Check everything") { "Full Scan" } else { $ChoiceName }
                $null = Wait-RoadmapText $expected
                $run.complete = $true
                return
            }
            Start-Sleep -Milliseconds 500
        }
        throw "No completed assessment for '$ChoiceName' within $seconds seconds."
    } finally {
        $timer.Stop()
        $run.elapsedSeconds = [math]::Round($timer.Elapsed.TotalSeconds, 1)
    }
}

function Wait-RoadmapText([string]$Prefix, [int]$Seconds = 15) {
    $deadline = (Get-Date).AddSeconds($Seconds)
    do {
        $matchesFound = @(Find-UiaElementsByNamePrefix -Root $root -Prefix $Prefix -AllowOffscreen)
        if ($matchesFound.Count -gt 0) { return $matchesFound[0].element }
        Start-Sleep -Milliseconds 150
    } while ((Get-Date) -lt $deadline)
    throw "Missing expected text '$Prefix'."
}

try {
    $session = Start-ReactorCandidate -Executable $target.Executable -Seconds 20 -Variables @{
        WFDIAG_REACTOR_SETTINGS_TEST_PATH = $settingsPath
        WFDIAG_REACTOR_WIDTH = $Width
        WFDIAG_REACTOR_HEIGHT = $Height
        WFDIAG_NO_TRAY = "1"
    }
    & (Join-Path $PSScriptRoot "capture-window.ps1") -ProcessId $session.process.Id -ResizeOnly -LogicalWidth $Width -LogicalHeight $Height
    $root = Get-ReactorUiaRoot -Process $session.process
    Assert-NoWebViewModules -Process $session.process
    $choices = @(
        "Audio or Bluetooth", "Windows Update", "Internet or Wi-Fi", "Battery drains quickly",
        "Printer problems", "Slow startup", "Security concerns", "My PC is slow", "Crashes or freezing",
        "Games or graphics", "Low disk space", "Sleep and unexpected wake-ups", "Check everything"
    )
    foreach ($label in $choices + @("Quick Scan", "Full Scan")) {
        $null = Find-RoadmapButton $label
    }
    $report.features += "13 choices plus quick and full actions"
    foreach ($label in $choices) {
        if ($report.profiles.Count -gt 0) {
            if (-not $AllProfiles) { break }
            Invoke-RoadmapButton "Troubleshoot"
        }
        Write-Host "Checking '$label'"
        Invoke-RoadmapButton $label
        Wait-RoadmapAssessment $label
        $report.profiles += $label
    }

    foreach ($label in @("System stability","Storage","Performance","Windows Update","Security","Network","Hardware")) {
        $null = Find-RoadmapButton "Check $label"
        $report.health += $label
    }
    Invoke-RoadmapButton "Advanced"
    $null = Wait-RoadmapText "Advanced view"
    Invoke-RoadmapButton "Simplified"
    $null = Wait-RoadmapText "Simplified view"
    $report.features += "Simplified and advanced views"
    Invoke-RoadmapButton "Check Performance"
    $null = Wait-RoadmapText "LAST RECHECK" 90
    $report.features += "Targeted recheck"
    Invoke-RoadmapButton "Same"
    $null = Wait-RoadmapText "You reported Same"
    $report.features += "Recheck symptom feedback"
    Invoke-RoadmapButton "Session notes"
    Set-UiaTextValue -Root $root -AutomationName "Local session note" -Value "Private validation note" -Deadline (Get-Date).AddSeconds(10)
    Invoke-RoadmapButton "Save note"
    Invoke-RoadmapButton "Mark symptom resolved"
    Invoke-RoadmapButton "Reopen symptom"
    $null = Wait-RoadmapText "This session is in memory only"
    $report.features += "Private note and symptom state"
    Invoke-RoadmapButton "Timeline"
    $null = Wait-RoadmapText "Reliability timeline"
    $null = Wait-RoadmapText "Rechecked"
    Invoke-RoadmapButton "Last 15 minutes"
    $null = Wait-RoadmapText "Rechecked"
    Invoke-RoadmapButton "All events"
    $null = Find-RoadmapButton "Find events"
    $report.features += "Incident time filters"
    $report.features += "Reliability timeline"
    Invoke-RoadmapButton "Results"
    Invoke-RoadmapButton "PC health"
    Invoke-RoadmapButton "Review sharing"
    $null = Find-RoadmapButton "Copy and open forum"
    $null = Wait-RoadmapText "Excludes computer"
    Invoke-RoadmapButton "Support"
    $null = Wait-RoadmapText "Adds numeric"
    $toggle = Wait-RoadmapText "Include Findings"
    $pattern = [Windows.Automation.TogglePattern]$toggle.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern)
    $pattern.Toggle()
    Start-Sleep -Milliseconds 400
    $null = Wait-RoadmapText "[B]"
    Invoke-RoadmapButton "Edit forum post"
    Set-UiaTextValue -Root $root -AutomationName "Forum title" -Value "Sample forum question" -Deadline (Get-Date).AddSeconds(10)
    Invoke-RoadmapButton "Update preview"
    $preview = Wait-RoadmapText "[B]Sample forum question[/B]"
    $report.features += "Edited forum draft preview"
    if ($preview.Current.Name -match 'Private validation note|\nFindings\s*\n') {
        throw "The report leaked an excluded section or local note."
    }
    Invoke-RoadmapButton "Preview forum update"
    $null = Find-RoadmapButton "Copy forum update"
    $reply = Wait-RoadmapText "[B]Troubleshooting update[/B]"
    if ($reply.Current.Name -notmatch 'Symptom . Same' -or
        $reply.Current.Name -match 'Private validation note|Sample forum question|System basics|Diagnostic codes') {
        throw "The forum reply must contain only the selected update."
    }
    $report.features += "Redacted forum reply"
    Invoke-RoadmapButton "Cancel report"
    $report.features += "Review and cancel public and support sharing"
    foreach ($label in @("Explain simply", "Investigate")) {
        Invoke-RoadmapButton $label
        $null = Wait-RoadmapText "Local preview only"
        $null = Find-RoadmapButton "Open AI setup"
        Invoke-RoadmapButton "Cancel AI request"
    }
    $report.features += "Offline assistant review"
    Invoke-RoadmapButton "Record a slowdown"
    $null = Find-RoadmapButton "Enable pressure alerts"
    Invoke-RoadmapButton "Record a slowdown"
    Start-Sleep -Seconds 6
    Invoke-RoadmapButton "Mark slowdown"
    Invoke-RoadmapButton "Finish recording"
    $null = Find-RoadmapButton "Record again" 35
    $null = Wait-RoadmapText "Summary linked"
    $report.features += "Recording and mark linked to case"
    Invoke-RoadmapButton "Show this mark on the timeline"
    $null = Wait-RoadmapText "Slowdown marked"
    $report.features += "Marked incident lookup"
    Invoke-RoadmapButton "PC health"
    Invoke-RoadmapButton "Record a slowdown"
    Invoke-RoadmapButton "Discard recording"
    Invoke-RoadmapButton "Enable pressure alerts"
    Invoke-RoadmapButton "Turn off pressure alerts"
    $null = Find-RoadmapButton "Enable pressure alerts"
    $report.features += "Opt-in and opt-out pressure alerts"
    $report.complete = $true
} finally {
    if ($null -ne $session) {
        $stopped = Stop-ReactorCandidate -Session $session -ExecutablePaths @($target.Executable) -GraceSeconds 12
        $report.gracefulClose = $stopped.gracefulClose
        $report.crashCount = @($stopped.crashEvents).Count
    }
    Remove-Item -LiteralPath $settingsPath -Force -ErrorAction SilentlyContinue
    $report.completedAtUtc = [datetime]::UtcNow.ToString("o")
    Write-JsonFile -Value $report -Path (Join-Path $directory "roadmap-$Theme-$Width.json")
}
if (-not $report.complete -or -not $report.gracefulClose -or $report.crashCount -gt 0) {
    throw "Roadmap validation did not complete cleanly."
}
Write-Host "Roadmap UI validation passed at $Width x $Height ($Theme)."
