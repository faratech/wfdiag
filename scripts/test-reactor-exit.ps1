# Exit gate: closing the window must stop the engine before the process ends.
#
# The engine joins its History worker during teardown, so a save, session
# update or deletion requested just before the close is on disk when the
# process exits. That teardown used to run only for the tray's Exit command.
#
# Part 1 closes the window the way the title-bar button does and requires the
# engine's own validation-only exit record:
#
#   trigger = "shutdown"  the shell stopped the engine before closing
#   a History worker row with stoppedWithinBudget = true
#
# `clean` (every worker inside its budget) is recorded and printed, not
# required: this gate is about the close path and the History join, and a
# worker that is mid-task when the window closes may use up its budget.
#
# Part 2 launches the app again while a copy is closing. That copy is hidden
# and still holds the single-instance lock while it stops its engine. The new
# launch must wait for it and end with a window, not ask a window that is
# never coming back to show itself and exit. A validation-only hold keeps the
# first copy in that state long enough to start the second, so the test does
# not depend on how long a teardown happens to take. The part passes only if
# the two copies ran at once for at least a second and the first had ended by
# the time the second showed its window: the lock is let go only when the
# process ends, so a second copy with a window beside a first that is still
# running did not wait for it.

param(
    [Parameter(Mandatory = $true)]
    [string]$Executable,

    [string]$OutputDirectory = (Join-Path $env:TEMP "wfdiag-reactor-exit"),

    [ValidateRange(1, 10)]
    [int]$Iterations = 2,

    # The engine's worst-case teardown is 18 seconds (`worst_case_shutdown`).
    [ValidateRange(1, 60)]
    [int]$ExitSeconds = 20,

    [ValidateRange(1, 30)]
    [int]$HoldSeconds = 3,

    # How long the closing copy of Part 2 stays hidden before it stops. The
    # new launch waits 20 seconds at most, so the hold is kept well below it.
    [ValidateRange(2000, 6000)]
    [int]$CloseHoldMilliseconds = 4000
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
Import-Module (Join-Path $PSScriptRoot "lib\ReactorUia.psm1") -Force

# The exit record and the hold are compile-time validation fixtures. A build
# without the feature ignores the switches below and would fail every
# assertion for the wrong reason, so reject it up front.
$candidateVersion = Get-ReactorApplicationVersion -Executable $Executable `
    -ProbeFile (Join-Path $env:TEMP "wfdiag-reactor-exit-version.json")
Write-Host "Candidate version: $candidateVersion"

$started = Get-Date
$resolvedExecutable = (Resolve-Path -LiteralPath $Executable).ProviderPath
$launched = [System.Collections.Generic.List[object]]::new()
$null = New-Item -ItemType Directory -Force -Path $OutputDirectory
$profileDirectory = Join-Path ([IO.Path]::GetTempPath()) ("wfdiag-exit-" + [guid]::NewGuid().ToString("N"))
$null = [IO.Directory]::CreateDirectory($profileDirectory)
$settingsPath = Join-Path $profileDirectory "settings.json"
$recordPath = [IO.Path]::ChangeExtension($settingsPath, "exit.json")
[IO.File]::WriteAllText($settingsPath, "{}")

$runs = @()
$handoff = [ordered]@{
    hiddenMilliseconds = $null
    closingCopyAliveAtLaunch = $false
    secondLaunchGotWindow = $false
    closingCopyEndedFirst = $false
    overlapMilliseconds = $null
    closingCopyExitCode = $null
    closingCopyRecord = $null
    relaunchedCopyRecord = $null
    exercised = $false
}
$crashes = @()
$failures = [System.Collections.Generic.List[string]]::new()

function Start-ExitCandidate([int]$Seconds = 20, [int]$CloseHold = 0) {
    $variables = @{
        WFDIAG_REACTOR_SETTINGS_TEST_PATH = $settingsPath
        WFDIAG_REACTOR_EXIT_RECORD = "1"
        WFDIAG_REACTOR_PAGE = "diagnostics"
        WFDIAG_NO_TRAY = "1"
    }
    if ($CloseHold -gt 0) {
        $variables.WFDIAG_REACTOR_CLOSE_HOLD_MS = [string]$CloseHold
    }
    $session = Start-ReactorCandidate -Executable $Executable -Seconds $Seconds -Variables $variables
    $launched.Add($session.process)
    return $session
}

# Stop every copy this script started and that is still running: a copy
# left behind would keep the lock and the profile. The launch helper throws
# without stopping a copy that never showed a window and without returning
# it, so those are found by their executable as well.
function Stop-Strays {
    foreach ($process in @($launched)) {
        try {
            if (-not $process.HasExited) {
                Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue
                $null = $process.WaitForExit(5000)
            }
        }
        catch {
            # It ended meanwhile.
        }
    }
    $launched.Clear()
    $name = [IO.Path]::GetFileNameWithoutExtension($resolvedExecutable)
    foreach ($candidate in @(Get-Process -Name $name -ErrorAction SilentlyContinue)) {
        try {
            if ($candidate.Path -eq $resolvedExecutable -and $candidate.StartTime -ge $started) {
                Stop-Process -Id $candidate.Id -Force -ErrorAction SilentlyContinue
                $null = $candidate.WaitForExit(5000)
            }
        }
        catch {
            # A process of another session, or one that ended meanwhile.
        }
    }
}

# Read the exit record a copy just wrote and add what is wrong with it to the
# failures. The record is removed, so the next copy's cannot be mistaken for it.
function Test-ExitRecord([string]$Label) {
    if (-not (Test-Path -LiteralPath $recordPath -PathType Leaf)) {
        $failures.Add("$Label closed without stopping its engine (no exit record)")
        return $null
    }
    $record = Get-Content -LiteralPath $recordPath -Raw | ConvertFrom-Json
    Remove-Item -LiteralPath $recordPath -Force
    if ($record.trigger -cne "shutdown") {
        $failures.Add("$Label stopped its engine through '$($record.trigger)', not an orderly shutdown")
    }
    $history = @($record.workers | Where-Object { $_.worker -ceq "History" })
    if ($history.Count -ne 1 -or $history[0].stoppedWithinBudget -ne $true) {
        $failures.Add("$Label did not wait for the History worker")
    }
    return $record
}

try {
    # --- Part 1: a plain close stops the engine ------------------------------
    for ($iteration = 1; $iteration -le $Iterations; $iteration++) {
        $run = [ordered]@{
            iteration = $iteration
            exited = $false
            exitMilliseconds = $null
            exitCode = $null
            record = $null
            error = $null
        }
        try {
            Remove-Item -LiteralPath $recordPath -Force -ErrorAction SilentlyContinue
            $process = (Start-ExitCandidate).process
            # Let the engine finish starting its workers before it is stopped.
            Start-Sleep -Seconds $HoldSeconds
            $timer = [Diagnostics.Stopwatch]::StartNew()
            $null = $process.CloseMainWindow()
            $run.exited = [bool]$process.WaitForExit($ExitSeconds * 1000)
            $timer.Stop()
            $run.exitMilliseconds = [int]$timer.ElapsedMilliseconds
            if (-not $run.exited) {
                $failures.Add("run $iteration did not exit within $ExitSeconds seconds of the close")
            }
            else {
                $run.exitCode = $process.ExitCode
                if ($process.ExitCode -ne 0) {
                    $failures.Add("run $iteration exited with code $($process.ExitCode)")
                }
                $run.record = Test-ExitRecord "run $iteration"
            }
        }
        catch {
            $run.error = $_.Exception.Message
            $failures.Add("run ${iteration}: $($_.Exception.Message)")
        }
        finally {
            Stop-Strays
        }
        $runs += $run
    }

    # --- Part 2: a launch while the previous copy is still closing -----------
    try {
        Remove-Item -LiteralPath $recordPath -Force -ErrorAction SilentlyContinue
        $first = (Start-ExitCandidate -CloseHold $CloseHoldMilliseconds).process
        Start-Sleep -Seconds $HoldSeconds
        $timer = [Diagnostics.Stopwatch]::StartNew()
        $null = $first.CloseMainWindow()
        # The copy announces that it is closing before it hides its window,
        # so once the window is gone a later launch can see the announcement.
        $hidden = $false
        while ($timer.ElapsedMilliseconds -lt 5000) {
            $first.Refresh()
            if ($first.HasExited) { break }
            if ($first.MainWindowHandle -eq [IntPtr]::Zero) {
                $hidden = $true
                break
            }
            Start-Sleep -Milliseconds 20
        }
        $handoff.hiddenMilliseconds = [int]$timer.ElapsedMilliseconds
        $handoff.closingCopyAliveAtLaunch = $hidden -and -not $first.HasExited
        if (-not $handoff.closingCopyAliveAtLaunch) {
            $failures.Add("the closing copy was not hidden and still running within 5 seconds of its close, so the hand-off could not be tested")
        }
        else {
            # No hold for this one: it is the copy that must take over.
            $second = (Start-ExitCandidate -Seconds 40).process
            $handoff.secondLaunchGotWindow = $true
            # The lock is let go only when the closing copy's process ends.
            # A window before that means the new launch did not wait for it.
            $handoff.closingCopyEndedFirst = [bool]$first.HasExited
            if (-not $handoff.closingCopyEndedFirst) {
                $failures.Add("the new launch had its window while the closing copy was still running, so it did not wait for it")
                $null = $first.WaitForExit($ExitSeconds * 1000)
            }
            else {
                $handoff.overlapMilliseconds = [int]($first.ExitTime - $second.StartTime).TotalMilliseconds
                $handoff.closingCopyExitCode = $first.ExitCode
                if ($first.ExitCode -ne 0) {
                    $failures.Add("the closing copy exited with code $($first.ExitCode)")
                }
                $handoff.closingCopyRecord = Test-ExitRecord "the closing copy"
                # The new launch reaches its single-instance check in well
                # under a second. Longer than that side by side means it was
                # running while the closing copy still held the lock.
                if ($handoff.overlapMilliseconds -lt 1000) {
                    $failures.Add("the two copies ran at once for only $($handoff.overlapMilliseconds) ms, so the hand-off was not tested")
                }
                else {
                    $handoff.exercised = $true
                }
            }
            # As in Part 1: let the engine finish starting before it is stopped.
            Start-Sleep -Seconds $HoldSeconds
            $null = $second.CloseMainWindow()
            if (-not $second.WaitForExit($ExitSeconds * 1000)) {
                $failures.Add("the relaunched copy did not exit within $ExitSeconds seconds of its close")
            }
            else {
                if ($second.ExitCode -ne 0) {
                    $failures.Add("the relaunched copy exited with code $($second.ExitCode)")
                }
                $handoff.relaunchedCopyRecord = Test-ExitRecord "the relaunched copy"
            }
        }
    }
    catch {
        # A launch that exits during startup here is the defect itself: it
        # asked the closing copy to come forward instead of waiting for it.
        $failures.Add("a launch while the previous copy was closing failed: $($_.Exception.Message)")
    }
    finally {
        Stop-Strays
    }

    try {
        $crashes = @(Get-CrashEvents -ExecutablePaths @($resolvedExecutable) -StartTime $started)
        if ($crashes.Count -ne 0) {
            $failures.Add("$($crashes.Count) crash event(s) were recorded for the candidate")
        }
    }
    catch {
        $failures.Add("crash events could not be read: $($_.Exception.Message)")
    }
}
finally {
    Stop-Strays
    Remove-Item -LiteralPath $profileDirectory -Recurse -Force -ErrorAction SilentlyContinue
    $report = [ordered]@{
        suite = "exit"
        candidateVersion = $candidateVersion
        iterations = $Iterations
        runs = @($runs)
        handoff = $handoff
        crashEvents = @($crashes)
        failures = @($failures)
        passed = ($failures.Count -eq 0)
    }
    Write-JsonFile -Value $report -Path (Join-Path $OutputDirectory "exit.json")
}

foreach ($run in $runs) {
    $trigger = if ($null -ne $run.record) { $run.record.trigger } else { "none" }
    $clean = if ($null -ne $run.record) { $run.record.clean } else { "n/a" }
    Write-Host ("run {0}: exited={1} in {2} ms, engine stopped by: {3}, clean={4}" -f `
        $run.iteration, $run.exited, $run.exitMilliseconds, $trigger, $clean)
}
Write-Host ("launch during close: hidden after {0} ms, closing copy still running at launch={1}, got a window={2} after the closing copy ended={3}, both ran at once for {4} ms" -f `
    $handoff.hiddenMilliseconds, $handoff.closingCopyAliveAtLaunch, $handoff.secondLaunchGotWindow, $handoff.closingCopyEndedFirst, $handoff.overlapMilliseconds)
if ($failures.Count -ne 0) {
    $failures | ForEach-Object { Write-Host "FAIL: $_" }
    exit 1
}
Write-Host "Exit gate passed."
exit 0
