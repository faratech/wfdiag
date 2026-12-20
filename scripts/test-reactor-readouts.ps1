# Windows UI Automation checks for the visual measurement surfaces. Every run
# uses a validation binary and a new settings directory. The Storage scenarios
# are backed by MockPorts only. The final button exists only in that isolated
# fixture, and the live path never requests or approves an action.
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Executable,
    [string]$OutputDirectory = 'validation-reports\readouts',
    [ValidateSet('all','clear','low','timeout','risk','denied','unchanged','replaced','otherlow','replay','local','live')][string]$Scenario = 'all',
    [ValidateRange(720,3000)][int]$Width = 1360,
    [ValidateRange(680,2000)][int]$Height = 950,
    [ValidateSet('light','dark')][string]$Theme = 'dark',
    [switch]$CaptureFixtures,
    [switch]$CheckMeterColors,
    [switch]$MeasureCursor
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $PSScriptRoot 'lib\ReactorUia.psm1') -Force
$target = Resolve-ReactorTestTarget -Executable $Executable
$dir = [IO.Directory]::CreateDirectory($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)).FullName
$results = [Collections.Generic.List[object]]::new()
$cases = if ($Scenario -eq 'all') { 'clear','low','timeout','risk','denied','unchanged','replaced','otherlow','replay','local','live' } else { $Scenario }
if ($CheckMeterColors -and 'clear' -notin $cases) { throw 'Meter colors require the clear scenario.' }
if ($MeasureCursor -and 'replay' -notin $cases) { throw 'Cursor timing requires the replay scenario.' }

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

function Invoke-ReadoutButton([string]$Name, [int]$Seconds = 15) {
    try {
        $control = Wait-UniqueUiaButton -Root $root -Name $Name -AllowOffscreen -Deadline (Get-Date).AddSeconds($Seconds)
    } catch {
        Save-MissingControlEvidence $dir $Name
        throw
    }
    Invoke-UiaButtonElement -Element $control.element
    Start-Sleep -Milliseconds 350
}

function Get-ReadoutSlider {
    $targets = @(Find-UiaElementsByNamePrefix -Root $root -Prefix 'Inspect sample time in seconds' -AllowOffscreen |
        Where-Object { $_.element.Current.ControlType -eq [Windows.Automation.ControlType]::Slider })
    if ($targets.Count -ne 1) { throw 'Expected a single accessible sample time slider.' }
    return $targets[0].element.GetCurrentPattern([Windows.Automation.RangeValuePattern]::Pattern)
}

function Select-ReadoutTime([double]$Offset) {
    $slider = Get-ReadoutSlider
    if ($slider.Current.IsReadOnly -or $slider.Current.Minimum -gt $Offset -or $slider.Current.Maximum -lt $Offset) {
        throw 'The requested time is unavailable to assistive technology.'
    }
    $slider.SetValue($Offset)
    Start-Sleep -Milliseconds 400
}

function Measure-ReadoutCursor {
    # Time dispatch to a matching accessible heading. The OS compositor
    # and actual presentation must be measured separately on a device.
    $slider = Get-ReadoutSlider
    $prefix = 'CPU '+[char]0x00b7+' Pinned example '+[char]0x00b7+' '
    $heading = @(Find-UiaElementsByNamePrefix -Root $root -Prefix $prefix -AllowOffscreen)
    if ($heading.Count -ne 1) { throw 'No unique pinned sample heading.' }
    $text = $heading[0].element
    $observed = [Collections.Generic.List[double]]::new()
    $setter = [Collections.Generic.List[double]]::new()
    $readback = [Collections.Generic.List[double]]::new()
    $run = [Diagnostics.Stopwatch]::StartNew()
    foreach ($second in @(31..57) + @(56..30)) {
        $expected = $prefix + ('00:00:{0:00} UTC' -f $second)
        $time = [Diagnostics.Stopwatch]::StartNew()
        $slider.SetValue($second)
        $setMs = $time.Elapsed.TotalMilliseconds
        while ($text.Current.Name -cne $expected) {
            if ($time.Elapsed.TotalSeconds -gt 4) { throw 'The chart did not follow the requested sample.' }
            Start-Sleep -Milliseconds 4
        }
        $total = $time.Elapsed.TotalMilliseconds
        $observed.Add([math]::Round($total, 3))
        $setter.Add([math]::Round($setMs, 3))
        $readback.Add([math]::Round($total - $setMs, 3))
    }
    $sorted = @($observed.ToArray() | Sort-Object)
    Write-JsonFile -Path (Join-Path $dir 'cursor-timing.json') -Value ([ordered]@{
        measurement='RangeValuePattern.SetValue to matching UIA time label'
        version=$target.Version
        binary=$target.Evidence.binary
        width=$Width
        height=$Height
        theme=$Theme
        elapsedMs=$run.ElapsedMilliseconds
        samples=$sorted.Count
        medianMs=$sorted[[int][math]::Floor($sorted.Count/2)]
        p95Ms=$sorted[[int][math]::Ceiling(0.95*$sorted.Count)-1]
        setValueMs=$setter.ToArray()
        readbackMs=$readback.ToArray()
        timingsMs=$observed.ToArray()
    })
}

function Wait-ReadoutText([string]$Prefix) {
    $end = (Get-Date).AddSeconds(20)
    do {
        $items = @(Find-UiaElementsByNamePrefix -Root $root -Prefix $Prefix -AllowOffscreen)
        if ($items.Count -gt 0) { return }
        Start-Sleep -Milliseconds 250
    } while ((Get-Date) -lt $end)
    throw "Expected measurement label '$Prefix'."
}

function Assert-ReadoutMeter([string]$File, [bool]$Low) {
    # The values can update even if a reused PathIcon kept the old brush.
    # Find the center from the actual free-space label, independent of where
    # the rail and tabs placed the meter. Test only the normal Graphite themes.
    $label = if ($Low) { '24.0 GiB' } else { '682.0 GiB' }
    $matches = @(Find-UiaElementsByNamePrefix -Root $root -Prefix $label |
        Where-Object { $_.element.Current.Name -ceq $label })
    if ($matches.Count -ne 1) { throw "No unique meter label for $label." }
    $value = $matches[0].element.Current.BoundingRectangle
    $frame = $root.Current.BoundingRectangle
    $image = [Drawing.Bitmap]::new($File)
    try {
        $cx = [int](($value.Left + $value.Width / 2 - $frame.Left) * $image.Width / $frame.Width)
        $cy = [int](($value.Top + $value.Height / 2 - $frame.Top) * $image.Height / $frame.Height)
        $red = 0
        $blue = 0
        # Every nonempty arc in this fixture covers the left/lower quadrant.
        for ($x = $cx - 85; $x -le $cx - 35; $x++) {
            for ($y = $cy; $y -le $cy + 75; $y++) {
                $pixel = $image.GetPixel($x, $y)
                if ([int]$pixel.R - [int]$pixel.B -gt 40) { $red++ }
                if ([int]$pixel.B - [int]$pixel.R -gt 40) { $blue++ }
            }
        }
        if (($Low -and ($red -lt 80 -or $red -le $blue)) -or
            (!$Low -and ($blue -lt 80 -or $blue -le $red))) {
            throw "Meter disagrees with $label. Red pixels $red, blue pixels $blue."
        }
        Write-Host "Meter $label matched. Red pixels $red, blue pixels $blue."
    } finally { $image.Dispose() }
}

function Save-ReadoutFixture([string]$Name) {
    if ($case -in ('live','local')) { return }
    $check = $CheckMeterColors -and $case -eq 'clear' -and $Name -in ('volume','archive','returned')
    if (!$CaptureFixtures -and !$check) { return }
    $folder = if ($CaptureFixtures) { $dir } else { $base }
    $file = Join-Path $folder "$case-$Name.png"
    $null = & (Join-Path $PSScriptRoot 'capture-window.ps1') -ProcessId $session.process.Id -LogicalWidth $Width -LogicalHeight $Height -WindowOnly -OutputPath $file -WaitSeconds 1
    if ($check) { Assert-ReadoutMeter $file ($Name -ne 'archive') }
}

foreach ($case in $cases) {
    if (Get-Process -Name wfdiag -ErrorAction SilentlyContinue) { throw 'Another WFDiag instance is running.' }
    $session = $null
    $base = [IO.Directory]::CreateDirectory((Join-Path ([IO.Path]::GetTempPath()) ('wfdiag-readouts-'+[guid]::NewGuid().ToString('N')))).FullName
    $settings = Join-Path $base 'storage-review.json'
    $history = [IO.Path]::ChangeExtension($settings,'history')
    $result = [ordered]@{ scenario=$case; completed=$false; clean=$false }
    $results.Add($result)
    try {
        Write-Host "Checking $case"
        [IO.File]::WriteAllText($settings,(@{
            theme=$Theme
            autoSave=$false
            retainHistory=$false
            autoFixSafeIssues=$false
            assistantMayRunSafeFixes=$false
            networkTestsEnabled=$false
            networkGroundingEnabled=$false
            showNotifications=$false
            aiEnabled=$false
            scanOnStartup=$false
        } | ConvertTo-Json),[Text.UTF8Encoding]::new($false))
        $vars=@{
            WFDIAG_REACTOR_THEME=$Theme
            WFDIAG_REACTOR_SETTINGS_TEST_PATH=$settings
            WFDIAG_REACTOR_PAGE='diagnostics'
            WFDIAG_REACTOR_WIDTH="$Width"
            WFDIAG_REACTOR_HEIGHT="$Height"
            WFDIAG_NO_TRAY='1'
        }
        if ($case -eq 'replay') {
            $vars.WFDIAG_REACTOR_FIXTURE='populated'
            $vars.WFDIAG_REACTOR_PAGE='monitor'
        } elseif ($case -notin ('live','local')) {
            $vars.WFDIAG_REACTOR_LIVE_TEST_FIXTURE="storage-$case"
        }
        $session=Start-ReactorCandidate -Executable $target.Executable -Seconds 25 -Variables $vars
        if ($session.process.Path -ine $target.Executable) { throw 'Unexpected desktop process' }
        Assert-NoWebViewModules -Process $session.process
        $root=Get-ReactorUiaRoot -Process $session.process
        Start-Sleep -Seconds 1
        if ($case -eq 'live') {
            # The native demand policy suspends graphs in an inactive window.
            # Focus the owned instance. Never send input to the desktop.
            Set-ReactorForeground -Process $session.process
            # Any control of the owned window will do; the first-run home
            # always offers this one.
            $anchor = Wait-UniqueUiaButton -Root $root -Name 'Check my PC' -AllowOffscreen -Deadline (Get-Date).AddSeconds(10)
            $anchor.element.SetFocus()
            Start-Sleep -Milliseconds 300
            if ([Windows.Automation.AutomationElement]::FocusedElement.Current.ProcessId -ne $session.process.Id) {
                throw 'Live chart testing requires the foreground validation window.'
            }
        }
        if ($case -notin ('replay','local')) {
            Invoke-ReadoutButton 'Explore PC details'
            Invoke-ReadoutButton 'Inspect Storage area'
        }
        if ($case -eq 'replay') {
            $dot=[char]0x00b7
            Wait-ReadoutText "CPU $dot Example $dot 00:01:00 UTC"
            Save-ReadoutFixture 'graphs'
            Expand-ReactorSection $root 'More graph options'
            # The resource overview is shown by default.
            $null = Wait-UniqueUiaButton -Root $root -Name 'Hide resource overview' -AllowOffscreen -Deadline (Get-Date).AddSeconds(15)
            Invoke-ReadoutButton 'Pin peak'
            Wait-ReadoutText "CPU $dot Pinned example $dot 00:00:35 UTC"
            Wait-ReadoutText '91.0%'
            Select-ReadoutTime 30
            Wait-ReadoutText "CPU $dot Pinned example $dot 00:00:30 UTC"
            Wait-ReadoutText '48.0%'
            if ($MeasureCursor) { Measure-ReadoutCursor }
            Invoke-ReadoutButton 'Inspect Disk latency'
            Wait-ReadoutText "Disk latency $dot Pinned example $dot 00:00:30 UTC"
            Wait-ReadoutText '6.000 ms per transfer'
            Save-ReadoutFixture 'pinned'
            Invoke-ReadoutButton '2m'
            Wait-ReadoutText "Disk latency $dot Pinned example $dot 00:00:30 UTC"
            Select-ReadoutTime 77
            Wait-ReadoutText 'No observation at the pinned second'
            Invoke-ReadoutButton 'Return to live'
            Invoke-ReadoutButton 'Inspect Disk reads'
            Wait-ReadoutText '163840.00 B/s'
            Invoke-ReadoutButton 'Show values'
            Wait-ReadoutText 'Sample 61 '
            Invoke-ReadoutButton 'Inspect CPU'
            Wait-ReadoutText 'Logical processors '
            Save-ReadoutFixture 'processors'
            Invoke-ReadoutButton 'Inspect Network'
            Wait-ReadoutText 'Shared scale '
            Wait-ReadoutText 'Sent '
            Wait-ReadoutText 'Received '
        } elseif ($case -eq 'local') {
            # Select the owned validation process. Never open its path,
            # send keyboard input, or record other process names in evidence.
            # The process list only reads while the window is in front.
            Set-ReactorForeground -Process $session.process
            Invoke-ReadoutButton 'Performance'
            Invoke-ReadoutButton 'All apps and processes'
            $fileName = [IO.Path]::GetFileName($target.Executable)
            $null = Set-UiaTextValue -Root $root -AutomationName 'Filter processes' -Value $fileName -Deadline (Get-Date).AddSeconds(20)
            Invoke-ReadoutButton ($fileName+' PID '+$session.process.Id) 35
            $null = Wait-UniqueUiaButton -Root $root -Name 'Pin process reading' -Deadline (Get-Date).AddSeconds(20) -AllowOffscreen
            Invoke-ReadoutButton 'Options'
            Invoke-ReadoutButton 'Refresh processes'
            Invoke-ReadoutButton 'Pin process reading'
            Wait-ReadoutText ('Pinned '+[char]0x00b7+' CPU')
            Invoke-ReadoutButton 'Follow current process'
            Invoke-ReadoutButton 'Close process details'
            Invoke-ReadoutButton 'Open Settings'
            Invoke-ReadoutButton 'Display'
            Wait-ReadoutText 'Preview '
            foreach ($label in 'Show exact values','Compact readouts','Reduce graph motion') {
                $found=@(Find-UiaElementsByNamePrefix -Root $root -Prefix $label -AllowOffscreen | Where-Object {
                    $_.element.Current.Name -eq $label -and
                    $_.element.GetCurrentPropertyValue([Windows.Automation.AutomationElement]::IsTogglePatternAvailableProperty)
                })
                if ($found.Count -ne 1) { throw "Missing display switch '$label'." }
                $toggle=$found[0].element.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern)
                $toggle.Toggle()
                Start-Sleep -Milliseconds 300
            }
            # Settings apply as they change: no Save, the file follows.
            $end=(Get-Date).AddSeconds(12)
            do {
                $saved=Get-Content -LiteralPath $settings -Raw -Encoding UTF8 | ConvertFrom-Json
                if ($saved.PSObject.Properties['display'] -and $saved.display.exactValues -and $saved.display.compact -and $saved.display.reduceMotion) { break }
                Start-Sleep -Milliseconds 200
            } while ((Get-Date) -lt $end)
            if (!$saved.display.compact -or !$saved.display.exactValues -or !$saved.display.reduceMotion -or
                $saved.aiEnabled -or $saved.autoSave -or $saved.retainHistory -or $saved.networkTestsEnabled -or
                $saved.autoFixSafeIssues -or $saved.assistantMayRunSafeFixes -or $saved.proactiveMonitoring) {
                throw 'Saving the display changed a permission or failed to persist the selected values.'
            }
            Invoke-ReadoutButton 'Done'
        } elseif ($case -eq 'live') {
            # System motion preferences must never silently freeze time.
            Wait-ReadoutText ('Disk active time '+[char]0x00b7+' Live')
            Invoke-ReadoutButton 'Pin sample' 35
            Expand-ReactorSection $root 'More graph options'
            # The resource overview is shown by default.
            $null = Wait-UniqueUiaButton -Root $root -Name 'Hide resource overview' -AllowOffscreen -Deadline (Get-Date).AddSeconds(15)
            Invoke-ReadoutButton 'Inspect Disk latency'
            Invoke-ReadoutButton '2m'
            Wait-ReadoutText 'Disk latency'
            Invoke-ReadoutButton 'Show values'
            Invoke-ReadoutButton 'Return to live'
            Invoke-ReadoutButton 'Pause sampling'
            Invoke-ReadoutButton 'Resume sampling'
            Invoke-ReadoutButton 'PC health'
            Invoke-ReadoutButton 'Scan options'
            Invoke-ReadoutButton 'Full scan'
            Expand-ReactorSection $root 'View included and skipped checks'
            Invoke-ReadoutButton 'Show Storage checks'
            Wait-ReadoutText 'Disk Space Breakdown'
            Invoke-ReadoutButton 'Performance'
            Invoke-ReadoutButton 'Inspect CPU'
            Invoke-ReadoutButton '30s'
            Invoke-ReadoutButton 'Pause'
            Invoke-ReadoutButton 'Resume'
        } else {
            if (!(Test-Path -LiteralPath $history -PathType Container) -or @(Get-ChildItem $history -Filter 'scan_*.enc').Count -ne 0) {
                throw 'Storage scenario must start with an isolated clean history.'
            }
            Invoke-ReadoutButton 'Run storage checks'
            Expand-ReactorSection $root "Scan details" 20
            Invoke-ReadoutButton 'Assessment details' 20
            $null = Wait-UniqueUiaButton -Root $root -Name 'Recheck' -Deadline (Get-Date).AddSeconds(20) -AllowOffscreen
            Invoke-ReadoutButton 'PC health'
            Expand-ReactorSection $root "Scan details"
            Invoke-ReadoutButton 'Explore PC details'
            Invoke-ReadoutButton 'Inspect Storage area'
            Wait-ReadoutText 'C:  Validation'
            Save-ReadoutFixture 'volume'
            if ($case -eq 'denied') {
                Wait-ReadoutText 'Health unverified'
                Wait-ReadoutText 'Low space'
                if ($CheckMeterColors -and
                    @(Find-UiaElementsByNamePrefix -Root $root -Prefix 'Health unverified').Count -eq 0) {
                    throw 'The normal-size Storage view hid the missing device-health result.'
                }
            } elseif ($case -eq 'risk') {
                Wait-ReadoutText 'Protect important files first'
                if (@(Get-UiaButtonCandidates -Root $root -Name ('Review '+[char]0x00b7+' Clean temp files') -AllowOffscreen).Count -ne 0) {
                    throw 'The capacity control offered cleanup ahead of a device risk.'
                }
            } else {
                $review='Review '+[char]0x00b7+' Clean temp files'
                Invoke-ReadoutButton 'Exact values'
                Wait-ReadoutText 'Free  25769803776 B'
                Invoke-ReadoutButton 'Hide exact values'
                if ($case -eq 'clear') {
                    Select-ReadoutTime 30
                    $instant='Disk active time '+[char]0x00b7+' Pinned example '+[char]0x00b7+' 00:00:30 UTC'
                    Wait-ReadoutText $instant
                }
                Invoke-ReadoutButton 'Select volume D:'
                Wait-ReadoutText 'D:  Archive'
                if ($case -eq 'clear') { Save-ReadoutFixture 'archive' }
                $null = Wait-UniqueUiaButton -Root $root -Name 'Show measured locations on C:' -Deadline (Get-Date).AddSeconds(12) -AllowOffscreen
                if (@(Find-UiaElementsByNamePrefix -Root $root -Prefix 'Measured locations' -AllowOffscreen).Count -or
                    @(Get-UiaButtonCandidates -Root $root -Name 'Open Disk Space Breakdown reading' -AllowOffscreen).Count) {
                    throw 'The system volume breakdown remained visible for an unrelated drive.'
                }
                if ($case -eq 'clear') {
                    Wait-ReadoutText $instant
                    Invoke-ReadoutButton 'Open Logical Disks reading'
                    Wait-ReadoutText 'Measurements'
                    Invoke-ReadoutButton 'Back'
                    Wait-ReadoutText 'D:  Archive'
                    Wait-ReadoutText $instant
                }
                Invoke-ReadoutButton 'Select volume C:'
                if ($case -eq 'clear') {
                    Wait-ReadoutText 'C:  Validation'
                    Wait-ReadoutText $instant
                    Save-ReadoutFixture 'returned'
                }
                Invoke-ReadoutButton $review
                Save-ReadoutFixture 'review'
                Invoke-ReadoutButton 'Cancel'
                Invoke-ReadoutButton $review
                # No production button has this automation name. Only use
                # the owned validation process, and never fall back to a label
                # from a live action review.
                Invoke-ReadoutButton 'Record simulated action'
                # The owned action should lead directly to step progress
                # and the outcome without requiring manual navigation.
                Wait-ReadoutText 'Command completed'
                if ($case -eq 'clear') {
                    Wait-ReadoutText '40.0 GiB more free'
                    Wait-ReadoutText ('Command completed '+[char]0x00b7+' Verified clear')
                    # PC health no longer lists the cleared problem; its
                    # last-fix card carries the same receipt.
                    Invoke-ReadoutButton 'PC health'
                    $end=(Get-Date).AddSeconds(15)
                    do {
                        $left=@(Find-UiaElementsByNamePrefix -Root $root -Prefix 'A drive is almost full' -AllowOffscreen)
                        if (!$left.Count) { break }
                        Start-Sleep -Milliseconds 250
                    } while ((Get-Date) -lt $end)
                    if ($left.Count) { throw 'PC health still lists the cleared low-space problem.' }
                    Wait-ReadoutText 'Does the PC feel better?'
                    Invoke-ReadoutButton 'Not yet'
                    Wait-ReadoutText 'You reported Same'
                    Wait-ReadoutText ('Command completed '+[char]0x00b7+' Verified clear')
                } elseif ($case -eq 'unchanged') {
                    Wait-ReadoutText 'Free space unchanged'
                    Wait-ReadoutText ('Command completed '+[char]0x00b7+' Still detected')
                } elseif ($case -eq 'replaced') {
                    Wait-ReadoutText 'The volume, capacity or device identity could not be matched'
                    Wait-ReadoutText ('Command completed '+[char]0x00b7+' Could not verify')
                } elseif ($case -eq 'otherlow') {
                    Wait-ReadoutText '40.0 GiB more free'
                    Wait-ReadoutText ('Command completed '+[char]0x00b7+' Still detected')
                } elseif ($case -eq 'low') {
                    Wait-ReadoutText '12.0 GiB more free'
                    Wait-ReadoutText ('Command completed '+[char]0x00b7+' Still detected')
                } else {
                    Wait-ReadoutText 'No comparable reading after this action'
                    Wait-ReadoutText ('Command completed '+[char]0x00b7+' Could not verify')
                }
                Save-ReadoutFixture 'outcome'
                if ($case -eq 'timeout') {
                    Invoke-ReadoutButton 'Check again'
                    Wait-ReadoutText 'Recheck 2 '
                    Wait-ReadoutText ('Command completed '+[char]0x00b7+' Could not verify')
                    if (@(Get-UiaButtonCandidates -Root $root -Name 'Record simulated action' -AllowOffscreen).Count) {
                        throw 'A check must not request a second action.'
                    }
                }
            }
        }
        $result.completed=$true
    } finally {
        if ($null -ne $session) {
            $stop=Stop-ReactorCandidate -Session $session -ExecutablePaths @($target.Executable) -GraceSeconds 15
            $result.clean=($stop.gracefulClose -and @($stop.crashEvents).Count -eq 0)
        }
        Remove-Item -LiteralPath $base -Recurse -Force
        Write-JsonFile -Path (Join-Path $dir 'readouts.json') -Value ([ordered]@{
            version=$target.Version
            binary=$target.Evidence.binary
            width=$Width
            height=$Height
            theme=$Theme
            results=$results.ToArray()
        })
    }
    if (!$result.clean -or !$result.completed) { throw "Readout case $case did not close cleanly." }
}
Write-Host 'Readout validation passed.'
