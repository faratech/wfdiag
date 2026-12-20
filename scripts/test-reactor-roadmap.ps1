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
$timingsPath = $null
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

# When a step cannot find its control, keep the window's own fixed status
# texts with the evidence, so a runner-only failure can be read afterwards
# (for example "0 of 0 processes, Waiting for process data"). Only those
# fixed texts and counts are kept: never a row, a filter, an owner or
# another app's name, and no screenshot.
function Save-MissingControlEvidence([string]$Folder, [string]$Label) {
    try {
        $safe = ($Label -replace '[^A-Za-z0-9]+', '-').Trim('-')
        $dot = "  $([char]0x00B7)  "
        $ellipsis = [regex]::Escape([string][char]0x2026)
        $fixed = "^(Reading running processes$ellipsis|Waiting for (process data|a fresh process capture\.|another sample|the first native telemetry sample$ellipsis|the first system sample\.)|Monitoring paused while the window is inactive\.|Live monitoring (paused|resumed)( while the window is inactive| and refreshed)?|Live monitoring is paused or unavailable\.|Process inventory unavailable\.)"
        $names = @(foreach ($prefix in @("Monitoring", "Waiting", "Reading", "Process inventory", "Live monitoring", "0 of")) {
            Find-UiaElementsByNamePrefix -Root $root -Prefix $prefix -AllowOffscreen | ForEach-Object { $_.record.name }
        })
        $lines = @($names | ForEach-Object {
            if ($_ -match '^\d+ of \d+ processes') {
                # Count and sampling state only; later parts can name an owner.
                ($_ -split [regex]::Escape($dot))[0..1] -join $dot
            } elseif ($_ -match $fixed) {
                $Matches[0]
            }
        } | Select-Object -Unique)
        [IO.File]::WriteAllLines((Join-Path $Folder "missing-$safe.txt"), [string[]]$lines)
    } catch { }
}

function Find-RoadmapButton([string]$Label, [int]$Seconds = 15) {
    try {
        $found = Wait-UniqueUiaButton -Root $root -Deadline (Get-Date).AddSeconds($Seconds) -Name $Label -AllowOffscreen
    } catch {
        Save-MissingControlEvidence $directory $Label
        throw
    }
    return $found.element
}
function Invoke-RoadmapButton([string]$Label, [int]$Seconds = 15) {
    $button = Find-RoadmapButton $Label $Seconds
    Invoke-UiaButtonElement -Element $button
    Start-Sleep -Milliseconds 240
}
function Assert-RoadmapButtonFocus([string]$Label) {
    # Find-RoadmapButton can call ScrollIntoView. Require a button the app
    # has already made visible, without scrolling it or assigning focus.
    $until = (Get-Date).AddSeconds(12)
    $last = "no stable UIA reading"
    do {
        $match = Wait-UniqueUiaButton -Root $root -Deadline $until -Name $Label
        try {
            $state = $match.element.Current
            $last = "enabled=$($state.IsEnabled), offscreen=$($state.IsOffscreen), focused=$($state.HasKeyboardFocus)"
            if ($state.IsEnabled -and -not $state.IsOffscreen -and $state.HasKeyboardFocus) { return }
        } catch [System.Management.Automation.MethodInvocationException] {
            # A foreground sample can redraw the control.
        }
        Start-Sleep -Milliseconds 180
    } while ((Get-Date) -lt $until)
    throw "Shortcut did not focus the visible '$Label' control ($last)."
}
function Wait-RoadmapAssessment([string]$ChoiceName) {
    # A full scan can queue behind other collectors. DISM alone has a
    # 930-second deadline with a live meter. Leave room for queueing and UI projection.
    $seconds = if ($ChoiceName -eq "Check everything") { 1260 } else { 360 }
    $run = [ordered]@{ name = $ChoiceName; budgetSeconds = $seconds; elapsedSeconds = 0; complete = $false }
    $nextSample = 4
    $run["clockSeen"] = $false
    $run["deepProgressTenths"] = 0
    $report.profileRuns += $run
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $condition = [Windows.Automation.PropertyCondition]::new(
        [Windows.Automation.AutomationElement]::NameProperty, "Scan details")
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
            if ($null -eq $present -and $timer.Elapsed.TotalSeconds -ge $nextSample) {
                # Sample occasionally on long runs. Keep numbers only, no
                # UIA records, window titles, names, paths or task output.
                $nextSample += 15
                $clocks = @(Find-UiaElementsByNamePrefix -Root $root -Prefix "Elapsed ")
                foreach ($clock in $clocks) {
                    $run.clockSeen = $true
                    if ($clock.record.name -match 'DISM Deep Health Scan . (\d{1,3})\.(\d)%') {
                        $amount = [int]$Matches[1] * 10 + [int]$Matches[2]
                        if ($amount -ge 1 -and $amount -le 1000) {
                            $run.deepProgressTenths = [Math]::Max([int]$run.deepProgressTenths,$amount)
                        }
                    }
                }
            }
            if ($null -ne $present) {
                Expand-ReactorSection $root "Scan details"
                Invoke-RoadmapButton "Assessment details" 10
                $null = Find-RoadmapButton "Recheck" 10
                $expected = if ($ChoiceName -eq "Check everything") { "Full Scan" } else { $ChoiceName }
                $null = Wait-RoadmapText $expected
                $measurements = Get-Content -LiteralPath $timingsPath -Raw -Encoding UTF8 | ConvertFrom-Json
                if ($measurements.tasks.Count -lt 1 -or $measurements.cancelled) {
                    throw "Missing or cancelled collector evidence for '$ChoiceName'."
                }
                # Check the same outcome counts the user reads. Never put
                # the text of a task output or an error in the UIA report.
                $counts = @{}
                foreach ($category in @("succeeded","failed","timed_out","skipped","inconclusive")) {
                    $counts[$category] = @($measurements.tasks | Where-Object { $_.outcome -ceq $category }).Count
                }
                $dot = [char]0x00b7
                $line = "Tasks collected $dot $($counts.succeeded)   Failed $dot $($counts.failed)   Timed out $dot $($counts.timed_out)   Skipped $dot $($counts.skipped)   Inconclusive $dot $($counts.inconclusive)"
                $null = Wait-RoadmapText $line
                foreach ($timeout in @($measurements.tasks | Where-Object { $_.outcome -ceq "timed_out" })) {
                    Write-Warning ("Timed out during '{0}' after {1} ms" -f $timeout.id,$timeout.durationMs)
                }
                $run["measurements"] = $measurements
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

function Set-RoadmapButtonFocus([string]$Label) {
    $button = Find-RoadmapButton $Label
    if (-not $button.Current.IsKeyboardFocusable) { throw "'$Label' is not keyboard focusable." }
    $button.SetFocus()
    Assert-RoadmapButtonFocus $Label
}

function Test-ConnectionPermission {
    $disclosure = Wait-RoadmapText "This optional test pings the router"
    if ($disclosure.Current.Name -notmatch '1\.1\.1\.1:443.*8\.8\.8\.8:443.*www\.msftconnecttest\.com.*setting will stay off') {
        throw "The one-time permission does not name every destination and its scope."
    }
    $null = Find-RoadmapButton "Test connection once"
    Set-RoadmapButtonFocus "Stay offline"
    Invoke-RoadmapButton "Stay offline"
    $null = Wait-RoadmapText "Internet or Wi-Fi"
    if (@(Find-UiaElementsByNamePrefix -Root $root -Prefix "Test connection once" -AllowOffscreen).Count -ne 0) {
        throw "Declining the one-time connection test did not dismiss that offer."
    }
}

function Test-AccessibleReview {
    # All collectors and providers are in-memory doubles. The real History
    # worker must create a new directory beside the private test marker.
    $folder = Join-Path ([IO.Path]::GetTempPath()) ("wfdiag-access-" + [guid]::NewGuid().ToString("N"))
    $null = [IO.Directory]::CreateDirectory($folder)
    $marker = Join-Path $folder "access-review.json"
    $store = [IO.Path]::ChangeExtension($marker, "history")
    $session = $null
    try {
        [IO.File]::WriteAllText($marker, "{}")
        $session = Start-ReactorCandidate -Executable $target.Executable -Seconds 20 -Variables @{
            WFDIAG_REACTOR_SETTINGS_TEST_PATH = $marker
            WFDIAG_REACTOR_LIVE_TEST_FIXTURE = "access-review"
            WFDIAG_REACTOR_WIDTH = $Width
            WFDIAG_REACTOR_HEIGHT = $Height
            WFDIAG_REACTOR_THEME = $Theme
            WFDIAG_NO_TRAY = "1"
        }
        & (Join-Path $PSScriptRoot "capture-window.ps1") -ProcessId $session.process.Id -ResizeOnly -LogicalWidth $Width -LogicalHeight $Height
        $root = Get-ReactorUiaRoot -Process $session.process
        Assert-NoWebViewModules -Process $session.process
        Invoke-RoadmapButton "Scan options"
        $null = Find-RoadmapButton "Run full scan"
        if (-not (Test-Path -LiteralPath $store -PathType Container) -or
            @(Get-ChildItem -LiteralPath $store -Filter "scan_*.enc").Count -ne 0) {
            throw "The isolated accessibility store was not created."
        }
        $dot = [char]0x00b7
        Invoke-RoadmapButton "Run full scan"
        Expand-ReactorSection $root "Scan details" 30
        Invoke-RoadmapButton "Assessment details" 30
        $incomplete = "Tasks collected $dot 1   Failed $dot 0   Timed out $dot 1   Skipped $dot 1   Inconclusive $dot 0"
        $null = Wait-RoadmapText $incomplete
        $null = Wait-RoadmapText "Timed out $dot DISM Deep Health Scan"
        Invoke-RoadmapButton "Show technical details"
        Set-RoadmapButtonFocus "Inspect $dot DISM Deep Health Scan"
        Invoke-RoadmapButton "Inspect $dot DISM Deep Health Scan"
        $null = Find-RoadmapButton "Retry diagnostic DISM Deep Health Scan"
        $null = Wait-RoadmapText "Image scan timed out after 300 seconds"
        Invoke-RoadmapButton "Assessment details"
        Invoke-RoadmapButton "Hide technical details"
        Set-RoadmapButtonFocus "Retry incomplete check"
        Invoke-RoadmapButton "Retry incomplete check"
        $null = Wait-RoadmapText "Stop prevents queued checks"
        $first = (Wait-RoadmapText "Elapsed ").Current.Name
        Set-RoadmapButtonFocus "Stop scan"
        Start-Sleep -Milliseconds 2200
        Assert-RoadmapButtonFocus "Stop scan"
        $next = (Wait-RoadmapText "Elapsed ").Current.Name
        if ($next -ceq $first -or $next -notmatch 'Longest running check . DISM Deep Health Scan . 42\.5%') {
            throw "The elapsed clock did not advance with the scripted deep scan."
        }
        Invoke-RoadmapButton "Stop scan"
        $null = Wait-RoadmapText $incomplete
        Invoke-RoadmapButton "Retry incomplete check"
        # The retry ends on the page it started from; PC health holds the
        # scan's details.
        Invoke-RoadmapButton "PC health" 30
        Expand-ReactorSection $root "Scan details" 30
        Invoke-RoadmapButton "Assessment details" 30
        $null = Wait-RoadmapText "Tasks collected $dot 2   Failed $dot 0   Timed out $dot 0   Skipped $dot 1   Inconclusive $dot 0"
        $report.features += "Timed out check, visible clock, focused Stop and successful retry"

        Invoke-RoadmapButton "Explain simply"
        $null = Wait-RoadmapText "Built-in explanation"
        Set-RoadmapButtonFocus "Review AI question"
        Invoke-RoadmapButton "Review AI question"
        $null = Wait-RoadmapText "Local model server on this PC"
        $null = Wait-RoadmapText "Explain in everyday language"
        $null = Wait-RoadmapText "Ollama $dot"
        Set-RoadmapButtonFocus "Cancel AI request"
        Invoke-RoadmapButton "Cancel AI request"
        Invoke-RoadmapButton "Back to PC health"
        $report.features += "Keyboard review of simulated AI destination and cancellation"

        Expand-ReactorSection $root "Checks and session tools"
        Invoke-ReactorMenuChoice $root "Share to WindowsForum"
        $null = Wait-RoadmapText "Excludes computer"
        $null = Wait-RoadmapText "[B]"
        $null = Find-RoadmapButton "Copy and open forum"
        Set-RoadmapButtonFocus "Cancel report"
        Invoke-RoadmapButton "Cancel report"
        $report.features += "Keyboard cancellation from sharing preview"
        Expand-ReactorSection $root "Checks and session tools"
        Invoke-RoadmapButton "Session notes"
        $null = Wait-RoadmapText "Saved with encrypted scan history" 30
        Invoke-RoadmapButton "Choose in History"
        $null = Wait-RoadmapText "Compare scan "
        $files = @(Get-ChildItem -LiteralPath $store -Filter "scan_*.enc")
        if ($files.Count -ne 1) { throw "Expected only the original validation scan." }
        $good = $files[0].FullName
        $saved = (Get-FileHash -LiteralPath $good -Algorithm SHA256).Hash
        $bad = Join-Path $store "scan_unreadable.enc"
        [IO.File]::WriteAllBytes($bad, [byte[]]@(0,1,2,3))
        $damaged = (Get-FileHash -LiteralPath $bad -Algorithm SHA256).Hash
        Expand-ReactorSection $root "History tools"
        Set-RoadmapButtonFocus "Verify saved scans"
        Invoke-RoadmapButton "Verify saved scans"
        $mixed = "1 scan available. 1 saved scan could not be opened."
        $null = Wait-RoadmapText $mixed
        $null = Wait-RoadmapText "Verification complete."
        $null = Wait-RoadmapText "Compare scan "
        Expand-ReactorSection $root "History tools"
        Set-RoadmapButtonFocus "Clear history"
        Invoke-RoadmapButton "Clear history"
        $warning = Wait-RoadmapText "Clear all saved scans, including records"
        if (-not $warning.Current.Name.Contains("Available $dot 1   Unreadable $dot 1")) {
            throw "Clear history did not disclose every saved record."
        }
        $null = Find-RoadmapButton "Clear everything"
        Assert-RoadmapButtonFocus "Cancel"
        Invoke-RoadmapButton "Cancel"
        $null = Wait-RoadmapText $mixed
        # Move only the test record out of this new directory and back.
        $held = Join-Path $folder "held.enc"
        [IO.File]::Move($good, $held)
        Invoke-RoadmapButton "Verify saved scans"
        $null = Wait-RoadmapText "No scans available. 1 saved scan could not be opened."
        $null = Wait-RoadmapText "Saved scans unavailable"
        $null = Find-RoadmapButton "Clear history"
        [IO.File]::Move($held, $good)
        Invoke-RoadmapButton "Verify saved scans"
        $null = Wait-RoadmapText $mixed
        $null = Wait-RoadmapText "Compare scan "
        if ((Get-FileHash -LiteralPath $good -Algorithm SHA256).Hash -cne $saved -or
            (Get-FileHash -LiteralPath $bad -Algorithm SHA256).Hash -cne $damaged) {
            throw "Verification or cancelling Clear history changed a test file."
        }
        $report.features += "Unreadable History, safe default and unchanged recovered scans"
        Invoke-RoadmapButton "Troubleshoot"
        Invoke-RoadmapButton "Internet or Wi-Fi"
        Expand-ReactorSection $root "Scan details" 30
        Invoke-RoadmapButton "Assessment details" 30
        Test-ConnectionPermission
        $null = Wait-RoadmapText "Tasks collected $dot 1   Failed $dot 0   Timed out $dot 0   Skipped $dot 1   Inconclusive $dot 0"
    } finally {
        if ($null -ne $session) {
            $stopped = Stop-ReactorCandidate -Session $session -ExecutablePaths @($target.Executable) -GraceSeconds 12
        }
        Remove-Item -LiteralPath $folder -Recurse -Force -ErrorAction Stop
        if ($null -ne $session -and (-not $stopped.gracefulClose -or @($stopped.crashEvents).Count -ne 0)) {
            throw "The isolated accessibility review did not close cleanly."
        }
    }
}

function Test-IsolatedChecklists {
    # The validation-only settings location also redirects the whole history
    # worker. Refuse to run a scan unless its new, empty store exists.
    $folder = Join-Path ([IO.Path]::GetTempPath()) ("wfdiag-reviewed-" + [guid]::NewGuid().ToString("N"))
    $null = [IO.Directory]::CreateDirectory($folder)
    $settings = Join-Path $folder "review.json"
    $store = [IO.Path]::ChangeExtension($settings, "history")
    $session = $null
    try {
        [IO.File]::WriteAllText($settings, (@{
            autoSave = $true
            retainHistory = $true
            scanOnStartup = $false
            autoFixSafeIssues = $false
            assistantMayRunSafeFixes = $false
            networkTestsEnabled = $false
            networkGroundingEnabled = $false
            cloudFallbackPolicy = "never"
            aiEnabled = $false
            theme = $Theme
            showNotifications = $false
        } | ConvertTo-Json), (New-Object System.Text.UTF8Encoding($false)))
        $session = Start-ReactorCandidate -Executable $target.Executable -Seconds 20 -Variables @{
            WFDIAG_REACTOR_SETTINGS_TEST_PATH = $settings
            WFDIAG_REACTOR_WIDTH = $Width
            WFDIAG_REACTOR_HEIGHT = $Height
            WFDIAG_NO_TRAY = "1"
        }
        $root = Get-ReactorUiaRoot -Process $session.process
        Assert-NoWebViewModules -Process $session.process
        Invoke-RoadmapButton "Troubleshoot"
        $null = Find-RoadmapButton "Use a checklist"
        Invoke-RoadmapButton "All problems"
        if (-not (Test-Path -LiteralPath $store -PathType Container) -or
            @(Get-ChildItem -LiteralPath $store -Filter "scan_*.enc").Count -ne 0) {
            throw "The private validation history directory is unavailable or already contains scans."
        }

        # Only the current validation executable is inspected. Never expose or
        # save a process listing or another application's identity.
        Invoke-RoadmapButton "Troubleshoot this app"
        $null = Find-RoadmapButton "Collect Windows application events"
        # The process list only reads while the window is in front.
        Set-ReactorForeground -Process $session.process
        Invoke-RoadmapButton "Choose a running app in Processes"
        $image = [IO.Path]::GetFileName($target.Executable)
        $null = Set-UiaTextValue -Root $root -AutomationName "Filter processes" -Value $image -Deadline (Get-Date).AddSeconds(20)
        Invoke-RoadmapButton "$image PID $($session.process.Id)" 60
        Invoke-RoadmapButton "Troubleshoot this app"
        $null = Wait-RoadmapText "Process snapshot"
        $null = Wait-RoadmapText "No matching evidence yet"
        Invoke-RoadmapButton "Record a slowdown"
        Assert-RoadmapButtonFocus "Record a slowdown"
        # Moving away must survive a normal one-second telemetry update.
        # Only do this after witnessing the shortcut's own focus move.
        $back = Find-RoadmapButton "Back to app assessment"
        $back.SetFocus()
        Start-Sleep -Milliseconds 1300
        Assert-RoadmapButtonFocus "Back to app assessment"
        Invoke-RoadmapButton "Back to app assessment"
        $null = Wait-RoadmapText "Process snapshot"
        $report.features += "App recorder focus and return"
        $report.features += "Running app assessment"

        Invoke-RoadmapButton "Troubleshoot"
        $choice = Wait-RoadmapText "Save this scan to History"
        $pattern = [Windows.Automation.TogglePattern]$choice.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern)
        if ($pattern.Current.ToggleState -ne [Windows.Automation.ToggleState]::On) { throw "Private scan unexpectedly selected." }
        $pattern.Toggle()
        $null = Wait-RoadmapText "The next scan and its rechecks stay out of History"
        if ($pattern.Current.ToggleState -ne [Windows.Automation.ToggleState]::Off) { throw "Saving is still enabled for this private scan." }
        Invoke-RoadmapButton "Use a checklist"
        $null = Set-UiaTextValue -Root $root -AutomationName "Checklist text" -Value "WFDIAG/1 environment" -Deadline (Get-Date).AddSeconds(15)
        Invoke-RoadmapButton "Review checklist"
        $null = Wait-RoadmapText "Unknown or empty check"
        Invoke-RoadmapButton "Clear checklist"
        $null = Set-UiaTextValue -Root $root -AutomationName "Checklist text" -Value "WFDIAG/1 os_info,network_path" -Deadline (Get-Date).AddSeconds(15)
        Invoke-RoadmapButton "Review checklist"
        $null = Wait-RoadmapText "This new scan will stay out of History"
        $null = Find-RoadmapButton "Copy checklist"
        $null = Find-RoadmapButton "Run with one connection test"
        $disclosure = Wait-RoadmapText "Optional connection test"
        if ($disclosure.Current.Name -notmatch '1\.1\.1\.1:443.*8\.8\.8\.8:443.*www\.msftconnecttest\.com') {
            throw "Incomplete checklist connection disclosure."
        }
        Invoke-RoadmapButton "Run local checks only"
        $null = Wait-RoadmapText "Only the approved checks ran" 90
        Expand-ReactorSection $root "Scan details" 30
        Invoke-RoadmapButton "Assessment details"
        $null = Wait-RoadmapText "This scan and its rechecks stay out of History"
        Invoke-RoadmapButton "Recheck"
        Invoke-RoadmapButton "PC health" 90
        Expand-ReactorSection $root "Scan details" 90
        Invoke-RoadmapButton "Assessment details" 90
        $null = Wait-RoadmapText "LAST RECHECK" 90
        if (@(Get-ChildItem -LiteralPath $store -Filter "scan_*.enc").Count -ne 0) {
            throw "The private scan or its recheck was saved."
        }
        $report.features += "Checklist review and local-only run"
        Invoke-RoadmapButton "Review this checklist again"
        $null = Wait-RoadmapText "This new scan will be saved in local History"
        $code = Wait-RoadmapText "WFDIAG/1 os_info"
        if ($code.Current.Name -cne "WFDIAG/1 os_info") { throw "The local checklist retained a skipped check." }
        Invoke-RoadmapButton "Run local checks only"
        $null = Wait-RoadmapText "Only the approved checks ran" 90
        Expand-ReactorSection $root "Scan details" 30
        Invoke-RoadmapButton "Assessment details"
        Expand-ReactorSection $root "Checks and session tools"
        Invoke-RoadmapButton "Session notes"
        $null = Wait-RoadmapText "Saved with encrypted scan history" 30
        Invoke-RoadmapButton "Choose in History"
        $row = Wait-RoadmapText "Compare scan " 20
        $files = @(Get-ChildItem -LiteralPath $store -Filter "scan_*.enc")
        if ($files.Count -ne 1) { throw "Expected exactly one new validation scan." }
        Invoke-UiaButtonElement -Element $row
        Expand-ReactorSection $root "Session options"
        Invoke-RoadmapButton "Delete this session"
        $null = Wait-RoadmapText "Delete the saved session from"
        Invoke-RoadmapButton "Cancel deletion"
        if (-not (Test-Path -LiteralPath $files[0].FullName)) { throw "Cancellation removed a session." }
        Expand-ReactorSection $root "Session options"
        Invoke-RoadmapButton "Delete this session"
        Invoke-RoadmapButton "Confirm deleting this session"
        $null = Wait-RoadmapText "No saved scans yet" 20
        if (Test-Path -LiteralPath $files[0].FullName) { throw "Deleted session is still retained." }
        $report.features += "Private scan and selective deletion"
    } finally {
        if ($null -ne $session) {
            $stopped = Stop-ReactorCandidate -Session $session -ExecutablePaths @($target.Executable) -GraceSeconds 12
        }
        Remove-Item -LiteralPath $folder -Recurse -Force -ErrorAction Stop
        if ($null -ne $session -and (-not $stopped.gracefulClose -or @($stopped.crashEvents).Count -ne 0)) {
            throw "The isolated checklist validation did not close cleanly."
        }
    }
}

try {
    Test-AccessibleReview
    Test-IsolatedChecklists
    $timingsPath = [IO.Path]::ChangeExtension($settingsPath, "timings.json")
    $session = Start-ReactorCandidate -Executable $target.Executable -Seconds 20 -Variables @{
        WFDIAG_REACTOR_SETTINGS_TEST_PATH = $settingsPath
        WFDIAG_REACTOR_SCAN_TIMINGS = "1"
        WFDIAG_REACTOR_WIDTH = $Width
        WFDIAG_REACTOR_HEIGHT = $Height
        WFDIAG_NO_TRAY = "1"
    }
    & (Join-Path $PSScriptRoot "capture-window.ps1") -ProcessId $session.process.Id -ResizeOnly -LogicalWidth $Width -LogicalHeight $Height
    $root = Get-ReactorUiaRoot -Process $session.process
    Assert-NoWebViewModules -Process $session.process
    $null = Find-RoadmapButton "Check my PC"
    $null = Find-RoadmapButton "Explore PC details"
    Invoke-RoadmapButton "Troubleshoot"
    # Both entry points filter the local catalog. No selection is run here.
    foreach ($example in @(
        @{ query = "blue screen"; guide = "Crashes or freezing" },
        @{ query = "Wi-Fi keeps dropping"; guide = "Internet or Wi-Fi" },
        @{ query = "battery dies"; guide = "Battery drains quickly" },
        @{ query = "wakes at night"; guide = "Sleep and unexpected wake-ups" }
    )) {
        $null = Set-UiaTextValue -Root $root -AutomationName "Find a symptom" -Value $example.query -Deadline (Get-Date).AddSeconds(15)
        $null = Wait-RoadmapText "1 matching guide"
        $null = Find-RoadmapButton $example.guide
    }
    $null = Set-UiaTextValue -Root $root -AutomationName "Find a symptom" -Value "xyzzy" -Deadline (Get-Date).AddSeconds(15)
    $null = Wait-RoadmapText "No matching guides"
    Invoke-RoadmapButton "Clear symptom search"
    $null = Find-RoadmapButton "All problems"
    Invoke-RoadmapButton "Search all tools"
    $null = Set-UiaTextValue -Root $root -AutomationName "Search tools" -Value "blue screen" -Deadline (Get-Date).AddSeconds(15)
    Invoke-RoadmapButton ("Open guide " + [char]0x00b7 + " Crashes or freezing")
    $null = Wait-RoadmapText "1 matching guide"
    Assert-RoadmapButtonFocus "Crashes or freezing"
    Invoke-RoadmapButton "Clear symptom search"
    Invoke-RoadmapButton "All problems"
    $report.features += "Local symptom search and command palette"
    $choices = @(
        "Audio or Bluetooth", "Windows Update", "Internet or Wi-Fi", "Battery drains quickly",
        "Printer problems", "Slow startup", "Security concerns", "My PC is slow", "Crashes or freezing",
        "Games or graphics", "Low disk space", "Sleep and unexpected wake-ups", "Check everything"
    )
    foreach ($label in $choices) {
        if ($label -eq "Check everything") {
            Invoke-RoadmapButton "PC health"
            $null = Find-RoadmapButton "Check my PC"
            Invoke-RoadmapButton "Scan options"
            $null = Find-RoadmapButton "Run full scan"
            $null = Find-RoadmapButton "Choose checks"
        } else {
            $null = Find-RoadmapButton $label
        }
    }
    $report.features += "13 choices plus quick and full actions"
    # End compact validation on Audio so all existing follow-up checks still
    # exercise their original assessment. The Wi-Fi case runs first.
    $selectedProfiles = if ($AllProfiles) { $choices } else { @("Internet or Wi-Fi","Audio or Bluetooth") }
    $hasAssessment = $false
    foreach ($label in $selectedProfiles) {
        Invoke-RoadmapButton "PC health"
        if ($hasAssessment) { Expand-ReactorSection $root "Scan details" }
        if ($label -eq "Check everything") {
            Invoke-RoadmapButton "Scan options"
            $targetLabel = "Run full scan"
        } else {
            Invoke-RoadmapButton "Troubleshoot"
            Invoke-RoadmapButton "All problems"
            $targetLabel = $label
        }
        if (Test-Path -LiteralPath $timingsPath) { Remove-Item -LiteralPath $timingsPath -Force }
        Write-Host "Checking '$label'"
        Invoke-RoadmapButton $targetLabel
        Wait-RoadmapAssessment $label
        $hasAssessment = $true
        if ($label -eq "Internet or Wi-Fi") {
            Test-ConnectionPermission
            $report.features += "Wi-Fi permission disclosure and keyboard decline"
            Invoke-RoadmapButton "Record an internet dropout"
            Assert-RoadmapButtonFocus "Record locally"
            $null = Find-RoadmapButton "Review repeated tests"
            Invoke-RoadmapButton "Back to PC health"
            $null = Wait-RoadmapText "Internet or Wi-Fi"
            $null = Find-RoadmapButton "Record an internet dropout"
            $report.features += "Connection recorder focus and return"
        }
        $report.profiles += $label
    }

    $assessment = (Get-Item -LiteralPath $timingsPath).LastWriteTimeUtc.Ticks
    foreach ($label in @("System stability","Storage","Performance","Windows Update","Security","Network","Hardware")) {
        Invoke-RoadmapButton "Inspect $label area"
        $null = Find-RoadmapButton "Recheck $label"
        $null = Wait-RoadmapText "Checks for this section"
        if (@(Get-UiaButtonCandidates -Root $root -Name "View recheck results" -AllowOffscreen).Count -ne 0) {
            throw "Opening $label implicitly rechecked the session."
        }
        Invoke-RoadmapButton "Explore PC details"
        $null = Find-RoadmapButton "Inspect $label area"
        if ((Get-Item -LiteralPath $timingsPath).LastWriteTimeUtc.Ticks -ne $assessment) {
            throw "Inspecting $label unexpectedly ran a new scan."
        }
        $report.health += $label
    }
    Invoke-RoadmapButton "Assessment details"
    Invoke-RoadmapButton "Show technical details"
    $null = Find-RoadmapButton "Hide technical details"
    Invoke-RoadmapButton "Hide technical details"
    $null = Find-RoadmapButton "Show technical details"
    $null = Wait-RoadmapText "YOUR ASSESSMENT"
    $null = Wait-RoadmapText "NEXT STEP"
    $null = Wait-RoadmapText "Tasks collected"
    $report.features += "Focused health summary and next step"
    $report.features += "Simplified and advanced views"
    Invoke-RoadmapButton "Inspect Performance area"
    Invoke-RoadmapButton "Recheck Performance"
    $null = Find-RoadmapButton "View recheck results" 90
    # Targeted collection is an overlay on the original scan. Its evidence
    # is the new dated recheck, while the base scan keeps its own timings.
    $null = Wait-RoadmapText "LAST RECHECK"
    Invoke-RoadmapButton "View recheck results"
    $null = Wait-RoadmapText "LAST RECHECK" 90
    $report.features += "Targeted recheck"
    Invoke-RoadmapButton "Same"
    $null = Wait-RoadmapText "You reported Same"
    $report.features += "Recheck symptom feedback"
    Expand-ReactorSection $root "Checks and session tools"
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
    Invoke-RoadmapButton "All checks"
    Invoke-RoadmapButton "Assessment details"
    Expand-ReactorSection $root "Checks and session tools"
    Invoke-ReactorMenuChoice $root "Share to WindowsForum"
    $null = Find-RoadmapButton "Copy and open forum"
    $null = Wait-RoadmapText "Excludes computer"
    Invoke-RoadmapButton "Support"
    $null = Wait-RoadmapText "Adds numeric"
    Expand-ReactorSection $root "Included sections"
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
    Set-RoadmapButtonFocus "Cancel report"
    Invoke-RoadmapButton "Cancel report"
    $report.features += "Review and cancel public and support sharing"
    Invoke-RoadmapButton "Explain simply"
    $null = Wait-RoadmapText "Built-in explanation"
    $null = Find-RoadmapButton "Review AI question"
    Set-RoadmapButtonFocus "Review AI question"
    Invoke-RoadmapButton "Back to PC health"
    $null = Wait-RoadmapText "YOUR ASSESSMENT"
    $report.features += "Offline explanation without provider setup"
    Expand-ReactorSection $root "Checks and session tools"
    Invoke-RoadmapButton "Ask the assistant about this"
    $null = Wait-RoadmapText "Local preview only"
    $null = Find-RoadmapButton "Open AI setup"
    Set-RoadmapButtonFocus "Cancel AI request"
    Invoke-RoadmapButton "Cancel AI request"
    $report.features += "Offline assistant review"
    Expand-ReactorSection $root "Checks and session tools"
    Invoke-RoadmapButton "Record a slowdown"
    Assert-RoadmapButtonFocus "Record a slowdown"
    $null = Find-RoadmapButton "Back to PC health"
    $report.features += "Performance recorder focus"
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
    $null = Wait-RoadmapText "Selected time"
    $report.features += "Pinned incident time"
    $report.features += "Marked incident lookup"
    Invoke-RoadmapButton "Assessment details"
    Expand-ReactorSection $root "Checks and session tools"
    Invoke-RoadmapButton "Record a slowdown"
    Invoke-RoadmapButton "Discard recording"
    Invoke-RoadmapButton "Enable pressure alerts"
    Invoke-RoadmapButton "Turn off pressure alerts"
    $null = Find-RoadmapButton "Enable pressure alerts"
    $report.features += "Opt-in and opt-out pressure alerts"
    Invoke-RoadmapButton "Back to PC health"
    Invoke-RoadmapButton "Performance"
    Invoke-ReactorMenuChoice $root "The internet keeps dropping"
    Invoke-RoadmapButton "Review repeated tests"
    $disclosure = Wait-RoadmapText "For this recording only"
    if ($disclosure.Current.Name -notmatch '12 rounds.*1\.1\.1\.1:443.*8\.8\.8\.8:443.*www\.msftconnecttest\.com') {
        throw "Incomplete repeated connection disclosure."
    }
    $null = Find-RoadmapButton "Allow for this recording"
    Invoke-RoadmapButton "Cancel review"
    Invoke-RoadmapButton "Record locally"
    $null = Wait-RoadmapText "Local adapters only"
    Invoke-RoadmapButton "Mark interruption"
    Invoke-RoadmapButton "Finish dropout recording"
    $null = Wait-RoadmapText "Interruption at"
    $null = Wait-RoadmapText "Recording stopped"
    Invoke-RoadmapButton "Discard dropout recording"
    $null = Find-RoadmapButton "Record locally"
    $report.features += "Dropout consent and local mark"
    $report.complete = $true
} finally {
    if ($null -ne $session) {
        $stopped = Stop-ReactorCandidate -Session $session -ExecutablePaths @($target.Executable) -GraceSeconds 12
        $report.gracefulClose = $stopped.gracefulClose
        $report.crashCount = @($stopped.crashEvents).Count
    }
    if ($timingsPath) { Remove-Item -LiteralPath $timingsPath -Force -ErrorAction SilentlyContinue }
    Remove-Item -LiteralPath $settingsPath -Force -ErrorAction SilentlyContinue
    $scratchHistory = [IO.Path]::ChangeExtension($settingsPath, "history")
    if (Test-Path -LiteralPath $scratchHistory -PathType Container) {
        Remove-Item -LiteralPath $scratchHistory -Recurse -Force -ErrorAction Stop
    }
    $report.completedAtUtc = [datetime]::UtcNow.ToString("o")
    Write-JsonFile -Value $report -Path (Join-Path $directory "roadmap-$Theme-$Width.json")
}
if (-not $report.complete -or -not $report.gracefulClose -or $report.crashCount -gt 0) {
    throw "Roadmap validation did not complete cleanly."
}
Write-Host "Roadmap UI validation passed at $Width x $Height ($Theme)."
