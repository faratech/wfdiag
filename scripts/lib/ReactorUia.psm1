# Shared UIA + process helper module for the Reactor validation suites.
#
# Extracted from scripts/test-reactor-about-parity.ps1 and
# scripts/test-reactor-live-system.ps1 so the per-feature validation scripts
# (chat/report/remediation/x64) drive the candidate identically. The function
# bodies are intentionally unchanged — fix them at the source scripts if the
# underlying behavior drifts, then re-verify all suites.

Set-StrictMode -Version Latest

Import-Module (Join-Path $PSScriptRoot "ReactorEvidence.psm1")
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
Add-Type -AssemblyName System.Drawing

$script:ReactorEnvVars = @(
    "WFDIAG_REACTOR_PAGE",
    "WFDIAG_REACTOR_VISUAL_STATE",
    "WFDIAG_REACTOR_FIXTURE",
    "WFDIAG_REACTOR_SETTINGS",
    "WFDIAG_REACTOR_SETTINGS_TEST_PATH",
    "WFDIAG_REACTOR_SCAN_TIMINGS",
    "WFDIAG_REACTOR_EXIT_RECORD",
    "WFDIAG_REACTOR_CLOSE_HOLD_MS",
    "WFDIAG_REACTOR_LIVE_TEST_FIXTURE",
    "WFDIAG_REACTOR_WIDTH",
    "WFDIAG_REACTOR_HEIGHT",
    "WFDIAG_REACTOR_THEME",
    "WFDIAG_NO_TRAY"
)

function Write-JsonFile {
    param(
        [Parameter(Mandatory = $true)]$Value,
        [Parameter(Mandatory = $true)][string]$Path
    )

    $Value | ConvertTo-Json -Depth 10 |
        Set-Content -LiteralPath $Path -Encoding UTF8
}

function Get-ReactorApplicationVersion {
    param([Parameter(Mandatory = $true)][string]$Executable,
          [Parameter(Mandatory = $true)][string]$ProbeFile)

    $previous = $env:WFDIAG_REACTOR_VERSION_PROBE_FILE
    $env:WFDIAG_REACTOR_VERSION_PROBE_FILE = $ProbeFile
    try {
        # The candidate is a GUI-subsystem executable: PowerShell does not
        # populate $LASTEXITCODE for it, so read the exit code off the
        # process object instead. A bounded wait (not -Wait) is required:
        # the probe flag is compile-time false without the validation
        # feature, so a plain build ignores it and opens its GUI — -Wait
        # would hang forever.
        $probe = Start-Process -FilePath $Executable `
            -ArgumentList "--wfdiag-version-probe" -PassThru
        if (-not $probe.WaitForExit(10000)) {
            Stop-Process -Id $probe.Id -Force -ErrorAction SilentlyContinue
            [void]$probe.WaitForExit(5000)
            throw "Version probe did not exit within 10 seconds; the executable may not support '--wfdiag-version-probe'."
        }
        if ($probe.ExitCode -ne 0) {
            throw "Version probe exit code $($probe.ExitCode)."
        }
        $document = Get-Content -LiteralPath $ProbeFile -Raw | ConvertFrom-Json
        if ($document.schema -ne 1 -or
            -not $document.application_version) {
            throw "Version probe document is malformed."
        }
        return [string]$document.application_version
    }
    finally {
        $env:WFDIAG_REACTOR_VERSION_PROBE_FILE = $previous
    }
}

function Resolve-ReactorTestTarget {
    param([string]$Executable, [switch]$Store)

    if ($Store) {
        if ($Executable) { throw "A Store run resolves the registered application itself." }
        $installed = Get-WfdiagStoreApplication
        return [pscustomobject]@{
            Executable = $installed.ExecutablePath
            Version = $installed.Evidence.applicationVersion
            Installed = $installed
            Evidence = $installed.Evidence
        }
    }
    $path = (Resolve-Path -LiteralPath $Executable).ProviderPath
    $probe = Join-Path ([IO.Path]::GetTempPath()) ("wfdiag-live-{0}.json" -f [Guid]::NewGuid().ToString("N"))
    try {
        $version = Get-ReactorApplicationVersion -Executable $path -ProbeFile $probe
        $expected = Get-WfdiagVersion
        if ($version -cne $expected) { throw "Expected WFDiag $expected, got '$version'." }
        return [pscustomobject]@{
            Executable = $path
            Version = $version
            Installed = $null
            Evidence = [ordered]@{
                applicationVersion = $version
                binary = Get-WfdiagBinaryIdentity -Executable $path
            }
        }
    }
    finally {
        Remove-Item -LiteralPath $probe -Force -ErrorAction SilentlyContinue
    }
}

function Start-ReactorTestTarget {
    param(
        [Parameter(Mandatory = $true)]$Target,
        [ValidateSet("ai", "diagnostics")][string]$Page = "diagnostics",
        [int]$Seconds = 20,
        [string]$ValidationSettings
    )
    if ($null -eq $Target.Installed) {
        $variables = @{
            WFDIAG_REACTOR_PAGE = "diagnostics"
            WFDIAG_REACTOR_WIDTH = if ($Page -eq "ai") { "1200" } else { "1440" }
            WFDIAG_REACTOR_HEIGHT = if ($Page -eq "ai") { "900" } else { "1000" }
            WFDIAG_NO_TRAY = "1"
        }
        if ($ValidationSettings) { $variables.WFDIAG_REACTOR_SETTINGS_TEST_PATH = $ValidationSettings }
        $session = Start-ReactorCandidate -Executable $Target.Executable -Seconds $Seconds -Variables $variables
        if ($Page -eq "ai") {
            try {
                $root = Get-ReactorUiaRoot -Process $session.process
                $null = Invoke-UiaButtonByName -Root $root -Name "Ask the assistant" -Deadline (Get-Date).AddSeconds($Seconds)
            }
            catch {
                $null = Stop-ReactorCandidate -Session $session -ExecutablePaths @($Target.Executable)
                throw
            }
        }
        return $session
    }
    # A production package has neither the probe nor any fixture switches.
    # Reject an existing instance so we never drive or close the user's window.
    if ($ValidationSettings) { throw "Store runs require a real test profile." }
    $app = $Target.Installed
    if (Get-Process -Name $app.ProcessName -ErrorAction SilentlyContinue) {
        throw "Exit all WFDiag windows and tray instances before Store validation."
    }
    $started = Get-Date
    Start-Process explorer.exe -ArgumentList "shell:AppsFolder\$($app.Aumid)"
    $deadline = $started.AddSeconds($Seconds)
    do {
        $owned = @(Get-Process -Name $app.ProcessName -ErrorAction SilentlyContinue | Where-Object {
            $_.Path -ieq $app.ExecutablePath -and $_.StartTime -ge $started -and
            $_.MainWindowHandle -ne [IntPtr]::Zero
        })
        if ($owned.Count -eq 1) { break }
        Start-Sleep -Milliseconds 150
    } while ((Get-Date) -lt $deadline)
    if ($owned.Count -ne 1) { throw "No unique package-owned window for '$($app.Aumid)'." }
    $process = $owned[0]
    try {
        $Target.Evidence.loadedRuntime = Get-WfdiagLoadedRuntime -StoreApplication $app -Process $process
        $navigation = if ($Page -eq "ai") { "Ask the assistant" } else { "PC health" }
        $root = Get-ReactorUiaRoot -Process $process
        $null = Invoke-UiaButtonByName -Root $root -Name $navigation -Deadline $deadline
        return [pscustomobject]@{ process = $process; startedAt = $started; store = $true }
    }
    catch {
        if (-not $process.HasExited) { [void]$process.CloseMainWindow() }
        throw
    }
}

<#
.SYNOPSIS
Launch the candidate with a hermetic Reactor environment.
.EXAMPLE
$session = Start-ReactorCandidate -Executable $exe -Seconds 2 -Variables @{ WFDIAG_REACTOR_PAGE = "ai" }
... UIA work ...
Stop-ReactorCandidate $session
#>
function Start-ReactorCandidate {
    param(
        [Parameter(Mandatory = $true)][string]$Executable,
        [hashtable]$Variables = @{},
        [ValidateRange(0, 60)][int]$Seconds = 4,
        [string]$StderrFile
    )

    $environmentNames = @($script:ReactorEnvVars) + @($Variables.Keys)
    $environmentNames = @($environmentNames | Sort-Object -Unique)
    $saved = @{}
    foreach ($name in $environmentNames) {
        $saved[$name] = [Environment]::GetEnvironmentVariable($name, "Process")
        [Environment]::SetEnvironmentVariable($name, $null, "Process")
    }
    try {
        foreach ($key in $Variables.Keys) {
            [Environment]::SetEnvironmentVariable($key, [string]$Variables[$key], "Process")
        }

        $process = if ($StderrFile) {
            Start-Process -FilePath $Executable -PassThru -RedirectStandardError $StderrFile
        }
        else {
            Start-Process -FilePath $Executable -PassThru
        }
        $null = $process.WaitForExit(0)
    }
    finally {
        foreach ($name in $environmentNames) {
            [Environment]::SetEnvironmentVariable($name, $saved[$name], "Process")
        }
    }

    $deadline = (Get-Date).AddSeconds($Seconds)
    while ((Get-Date) -lt $deadline) {
        $process.Refresh()
        if ($process.HasExited) {
            throw "Candidate PID $($process.Id) exited during startup with code $($process.ExitCode)."
        }
        if ($process.MainWindowHandle -ne 0) {
            break
        }
        Start-Sleep -Milliseconds 150
    }
    $process.Refresh()
    if ($process.MainWindowHandle -eq 0) {
        throw "Candidate did not acquire a main window within $Seconds seconds."
    }

    return [pscustomobject]@{
        process = $process
        startedAt = Get-Date
    }
}

function Stop-ReactorCandidate {
    param(
        [Parameter(Mandatory = $true)][pscustomobject]$Session,
        [Parameter(Mandatory = $true)][string[]]$ExecutablePaths,
        [ValidateRange(1, 60)][int]$GraceSeconds = 5
    )

    $crashes = @(Get-CrashEvents -ExecutablePaths $ExecutablePaths -StartTime $Session.startedAt)
    $process = $Session.process
    $process.Refresh()
    if ($process.HasExited) {
        return [pscustomobject]@{
            gracefulClose = ($process.ExitCode -eq 0)
            exitCode = $process.ExitCode
            crashEvents = $crashes
        }
    }

    $null = $process.CloseMainWindow()
    $graceful = $process.WaitForExit($GraceSeconds * 1000)
    if (-not $graceful -and -not $Session.PSObject.Properties["store"]) {
        Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue
    }
    return [pscustomobject]@{
        gracefulClose = [bool]$graceful
        exitCode = $null
        crashEvents = $crashes
    }
}

function Get-UiaElementRecord {
    param($Element)

    if ($null -eq $Element) {
        return $null
    }
    try {
        $current = $Element.Current
        $bounds = $current.BoundingRectangle
        $runtimeId = @()
        try {
            $runtimeId = @($Element.GetRuntimeId())
        }
        catch {
            $runtimeId = @()
        }
        return [pscustomobject]@{
            unavailable = $false
            error = $null
            name = [string]$current.Name
            controlType = [string]$current.ControlType.ProgrammaticName
            localizedControlType = [string]$current.LocalizedControlType
            automationId = [string]$current.AutomationId
            className = [string]$current.ClassName
            frameworkId = [string]$current.FrameworkId
            processId = [int]$current.ProcessId
            isEnabled = [bool]$current.IsEnabled
            isOffscreen = [bool]$current.IsOffscreen
            runtimeId = $runtimeId
            bounds = [pscustomobject]@{
                x = [Math]::Round($bounds.X, 2)
                y = [Math]::Round($bounds.Y, 2)
                width = [Math]::Round($bounds.Width, 2)
                height = [Math]::Round($bounds.Height, 2)
            }
        }
    }
    catch {
        return [pscustomobject]@{
            unavailable = $true
            error = $_.Exception.Message
            name = $null
            controlType = $null
            localizedControlType = $null
            automationId = $null
            className = $null
            frameworkId = $null
            processId = $null
            isEnabled = $null
            isOffscreen = $null
            runtimeId = @()
            bounds = $null
        }
    }
}

function Get-ReactorUiaRoot {
    param([Parameter(Mandatory = $true)][Diagnostics.Process]$Process)

    $process.Refresh()
    if ($process.MainWindowHandle -eq 0) {
        throw "Candidate has no main window handle."
    }
    return [Windows.Automation.AutomationElement]::FromHandle($process.MainWindowHandle)
}

# WinUI may invalidate the descendants collection as it replaces a control
# (for example Stop becomes Send on cancellation). Only retry the read, never
# repeat a user action. A persistent UI Automation failure is still fatal.
function Get-ReactorUiaDescendants {
    param([Parameter(Mandatory = $true)]$Root)

    for ($attempt = 1; $attempt -le 5; $attempt++) {
        try {
            return ,($Root.FindAll(
                [Windows.Automation.TreeScope]::Descendants,
                [Windows.Automation.Condition]::TrueCondition))
        }
        catch [System.Management.Automation.MethodInvocationException] {
            if ($attempt -eq 5) { throw }
            Start-Sleep -Milliseconds 100
        }
    }
}

function Get-UiaButtonCandidates {
    param(
        [Parameter(Mandatory = $true)]$Root,
        [string]$Name,
        [string]$AutomationId,
        [switch]$AllowOffscreen
    )

    $matchName = $PSBoundParameters.ContainsKey("Name")
    $matchAutomationId = $PSBoundParameters.ContainsKey("AutomationId")
    if ($matchName -eq $matchAutomationId) {
        throw "Specify exactly one of Name or AutomationId for a UIA button lookup."
    }

    $elements = Get-ReactorUiaDescendants -Root $Root
    $candidates = @()
    for ($index = 0; $index -lt $elements.Count; $index++) {
        $element = $elements.Item($index)
        try {
            $current = $element.Current
            if ($current.ControlType -ne [Windows.Automation.ControlType]::Button -or
                -not $current.IsEnabled -or
                ($matchName -and $current.Name -cne $Name) -or
                ($matchAutomationId -and $current.AutomationId -cne $AutomationId)) {
                continue
            }
            if ($current.IsOffscreen) {
                if (-not $AllowOffscreen) {
                    continue
                }
                # Scroll virtualized/off-viewport rows into view so Invoke
                # reaches a realized element.
                try {
                    $scrollItem = $element.GetCurrentPattern(
                        [Windows.Automation.ScrollItemPattern]::Pattern)
                    $scrollItem.ScrollIntoView()
                    Start-Sleep -Milliseconds 200
                    $current = $element.Current
                }
                catch {
                    continue
                }
            }
            [void]$element.GetCurrentPattern(
                [Windows.Automation.InvokePattern]::Pattern)
            $candidates += [pscustomobject]@{
                element = $element
                record = Get-UiaElementRecord -Element $element
            }
        }
        catch {
            continue
        }
    }
    return $candidates
}

function Get-UiaButtonCandidatesByPrefix {
    param(
        [Parameter(Mandatory = $true)]$Root,
        [Parameter(Mandatory = $true)][string]$Prefix,
        [switch]$AllowOffscreen
    )

    $elements = Get-ReactorUiaDescendants -Root $Root
    $candidates = @()
    for ($index = 0; $index -lt $elements.Count; $index++) {
        $element = $elements.Item($index)
        try {
            $current = $element.Current
            if ($current.ControlType -ne [Windows.Automation.ControlType]::Button -or
                -not $current.IsEnabled -or
                -not $current.Name.StartsWith($Prefix, [StringComparison]::Ordinal)) {
                continue
            }
            if ($current.IsOffscreen -and -not $AllowOffscreen) {
                continue
            }
            [void]$element.GetCurrentPattern(
                [Windows.Automation.InvokePattern]::Pattern)
            $candidates += [pscustomobject]@{
                element = $element
                record = Get-UiaElementRecord -Element $element
            }
        }
        catch {
            continue
        }
    }
    return $candidates
}

function Wait-UniqueUiaButton {
    param(
        [Parameter(Mandatory = $true)]$Root,
        [Parameter(Mandatory = $true)][datetime]$Deadline,
        [string]$Name,
        [string]$AutomationId,
        [switch]$AllowOffscreen
    )

    $lookup = @{}
    if ($PSBoundParameters.ContainsKey("Name")) {
        $lookup.Name = $Name
        $description = "Name='$Name'"
    }
    elseif ($PSBoundParameters.ContainsKey("AutomationId")) {
        $lookup.AutomationId = $AutomationId
        $description = "AutomationId='$AutomationId'"
    }
    else {
        throw "Wait-UniqueUiaButton requires Name or AutomationId."
    }
    if ($AllowOffscreen) {
        $lookup.AllowOffscreen = $true
    }

    $lastCandidates = @()
    do {
        $lastCandidates = @(Get-UiaButtonCandidates -Root $Root @lookup)
        if ($lastCandidates.Count -eq 1) {
            return $lastCandidates[0]
        }
        Start-Sleep -Milliseconds 100
    } while ((Get-Date) -lt $Deadline)

    $records = @($lastCandidates | ForEach-Object { $_.record })
    $details = $records | ConvertTo-Json -Compress -Depth 5
    throw "Expected one visible invokable UIA button with $description; found $($records.Count): $details"
}

function Invoke-UiaButtonElement {
    param([Parameter(Mandatory = $true)]$Element)

    $pattern = [Windows.Automation.InvokePattern]$Element.GetCurrentPattern(
        [Windows.Automation.InvokePattern]::Pattern)
    $pattern.Invoke()
}

function Invoke-UiaButtonByName {
    param(
        [Parameter(Mandatory = $true)]$Root,
        [Parameter(Mandatory = $true)][string]$Name,
        [Parameter(Mandatory = $true)][datetime]$Deadline
    )

    $button = Wait-UniqueUiaButton -Root $Root -Deadline $Deadline -Name $Name
    Invoke-UiaButtonElement -Element $button.element
    return $button.record
}

<#
.SYNOPSIS
Poll the UIA tree until some element's text equals the expected status
string. The status bar renders the text directly, so TextBlock Name IS the
status text.
#>
function Wait-StatusText {
    param(
        [Parameter(Mandatory = $true)]$Root,
        [Parameter(Mandatory = $true)][datetime]$Deadline,
        [string[]]$Accepted = @(),
        [string]$AcceptedPrefix,
        [string]$FailurePattern
    )

    do {
        $elements = Get-ReactorUiaDescendants -Root $Root
        for ($index = 0; $index -lt $elements.Count; $index++) {
            $element = $elements.Item($index)
            $name = $null
            try { $name = [string]$element.Current.Name } catch { continue }
            foreach ($expected in $Accepted) {
                if ($name -ceq $expected) {
                    return [pscustomobject]@{
                        matched = $name
                        statusElement = $element
                    }
                }
            }
            if ($AcceptedPrefix -and $name.StartsWith($AcceptedPrefix, [StringComparison]::Ordinal)) {
                return [pscustomobject]@{
                    matched = $name
                    statusElement = $element
                }
            }
            if ($FailurePattern -and $name -match $FailurePattern) {
                throw "Status reported a failure: '$name'"
            }
        }
        Start-Sleep -Milliseconds 150
    } while ((Get-Date) -lt $Deadline)

    throw ("Status text was not observed within the deadline. Expected one of: " +
           ($Accepted -join " | ") +
           ($(if ($FailurePattern) { " (failure pattern: $FailurePattern)" } else { "" })))
}

function Set-UiaTextValue {
    param(
        [Parameter(Mandatory = $true)]$Root,
        [Parameter(Mandatory = $true)][string]$AutomationName,
        [Parameter(Mandatory = $true)][string]$Value,
        [Parameter(Mandatory = $true)][datetime]$Deadline
    )

    do {
        $elements = Get-ReactorUiaDescendants -Root $Root
        for ($index = 0; $index -lt $elements.Count; $index++) {
            $element = $elements.Item($index)
            try {
                $current = $element.Current
                if ($current.Name -cne $AutomationName -or $current.IsOffscreen) {
                    continue
                }
                $valuePattern = [Windows.Automation.ValuePattern](
                    $element.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern))
                $valuePattern.SetValue($Value)
                return $true
            }
            catch {
                continue
            }
        }
        Start-Sleep -Milliseconds 150
    } while ((Get-Date) -lt $Deadline)

    throw "Text control with automation name '$AutomationName' was not found."
}

<#
.SYNOPSIS
Scroll the window under the cursor with the mouse wheel (the UIA tree only
realizes virtualized rows that enter the viewport).
#>
function Send-WheelScroll {
    param([ValidateRange(1, 30)][int]$Notches = 3)

    if (-not ("WfWheelNative" -as [type])) {
        Add-Type -AssemblyName System.Windows.Forms
        Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class WfWheelNative {
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint flags, uint dx, uint dy, int data, UIntPtr extra);
}
'@
    }
    $screen = [System.Windows.Forms.Screen]::PrimaryScreen
    $x = [int]($screen.WorkingArea.Width / 2)
    $y = [int]($screen.WorkingArea.Height / 2)
    $null = [WfWheelNative]::SetCursorPos($x, $y)
    for ($i = 0; $i -lt $Notches; $i++) {
        [WfWheelNative]::mouse_event(0x080A, 0, 0, -120, [UIntPtr]::Zero)
        Start-Sleep -Milliseconds 80
    }
}

<#
.SYNOPSIS
Click the physical center of a UIA element with a real mouse event — for
elements (Border rows) that respond to pointer input but expose no
InvokePattern.
#>
function Invoke-UiaElementByMouseClick {
    param([Parameter(Mandatory = $true)]$Record)

    if (-not ("WfClickNative" -as [type])) {
        Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class WfClickNative {
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint flags, uint dx, uint dy, int data, UIntPtr extra);
}
'@
    }
    $x = [int]($Record.bounds.x + ($Record.bounds.width / 2))
    $y = [int]($Record.bounds.y + ($Record.bounds.height / 2))
    $null = [WfClickNative]::SetCursorPos($x, $y)
    Start-Sleep -Milliseconds 80
    [WfClickNative]::mouse_event(0x0002, 0, 0, 0, [UIntPtr]::Zero)  # LEFTDOWN
    [WfClickNative]::mouse_event(0x0004, 0, 0, 0, [UIntPtr]::Zero)  # LEFTUP
}

<#
.SYNOPSIS
Bring the validation window to the foreground and wait until Windows
reports it there. Live process data only refreshes while the window is in
front, and a hosted runner does not always hand focus to a new window.
First the About parity suite's method: attach to the current foreground
thread and raise only the owned window, with no input. The GitHub ARM64
runner keeps another window in front against that, so on GitHub runners
only (GITHUB_ACTIONS=true) one Alt key press follows, which lets Windows
honour the raise. Nothing is ever sent on a developer's PC (owner
decision, 2026-12-20). On a runner a failure stops the suite; on a
developer's PC it is a warning, since Windows may rightly keep the window
in use in front.
#>
function Set-ReactorForeground {
    param(
        [Parameter(Mandatory = $true)][Diagnostics.Process]$Process,
        [int]$Seconds = 10
    )

    if (-not ("WfReactorForeground2" -as [type])) {
        Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class WfReactorForeground2 {
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] [return: MarshalAs(UnmanagedType.Bool)] static extern bool SetForegroundWindow(IntPtr hwnd);
    [DllImport("user32.dll")] [return: MarshalAs(UnmanagedType.Bool)] static extern bool BringWindowToTop(IntPtr hwnd);
    [DllImport("user32.dll")] [return: MarshalAs(UnmanagedType.Bool)] static extern bool ShowWindow(IntPtr hwnd, int command);
    [DllImport("user32.dll")] [return: MarshalAs(UnmanagedType.Bool)] static extern bool IsIconic(IntPtr hwnd);
    [DllImport("kernel32.dll")] static extern uint GetCurrentThreadId();
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint processId);
    [DllImport("user32.dll")] [return: MarshalAs(UnmanagedType.Bool)] static extern bool AttachThreadInput(uint source, uint target, [MarshalAs(UnmanagedType.Bool)] bool attach);
    [DllImport("user32.dll")] static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
    // One Alt press and release: Windows lets the process that sent the
    // last input choose the foreground window.
    public static void TapAlt() {
        keybd_event(0x12, 0, 0, UIntPtr.Zero);
        keybd_event(0x12, 0, 2, UIntPtr.Zero);
    }
    // Any window of the owned process counts: MainWindowHandle is only
    // .NET's guess, and an owned popup can hold the foreground.
    public static bool InFront(uint processId) {
        IntPtr foreground = GetForegroundWindow();
        if (foreground == IntPtr.Zero) { return false; }
        uint owner;
        GetWindowThreadProcessId(foreground, out owner);
        return owner == processId;
    }
    public static bool Raise(IntPtr hwnd) {
        if (hwnd == IntPtr.Zero) { return false; }
        uint ignored;
        uint self = GetCurrentThreadId();
        uint target = GetWindowThreadProcessId(hwnd, out ignored);
        IntPtr foreground = GetForegroundWindow();
        uint current = foreground == IntPtr.Zero ? 0 : GetWindowThreadProcessId(foreground, out ignored);
        bool attachedTarget = false, attachedCurrent = false;
        try {
            if (target != 0 && target != self) { attachedTarget = AttachThreadInput(self, target, true); }
            if (current != 0 && current != self && current != target) { attachedCurrent = AttachThreadInput(self, current, true); }
            // Restore only a minimized window; keep the size the suite chose.
            if (IsIconic(hwnd)) { ShowWindow(hwnd, 9); }
            BringWindowToTop(hwnd);
            SetForegroundWindow(hwnd);
            return true;
        } finally {
            if (attachedCurrent) { AttachThreadInput(self, current, false); }
            if (attachedTarget) { AttachThreadInput(self, target, false); }
        }
    }
}
'@
    }
    $shell = New-Object -ComObject WScript.Shell
    $hosted = $env:GITHUB_ACTIONS -eq 'true'
    $owner = [uint32]$Process.Id
    $deadline = (Get-Date).AddSeconds($Seconds)
    do {
        $Process.Refresh()
        if ($Process.HasExited) {
            throw "PID $($Process.Id) exited before it could be brought to the front."
        }
        if ([WfReactorForeground2]::InFront($owner)) {
            return
        }
        $hwnd = $Process.MainWindowHandle
        [void]$shell.AppActivate([int]$Process.Id)
        [void][WfReactorForeground2]::Raise($hwnd)
        # Activation can land a moment after the call returns.
        Start-Sleep -Milliseconds 200
        if ([WfReactorForeground2]::InFront($owner)) {
            return
        }
        # Only while another window is still confirmed in front, so the
        # press can never reach WFDiag itself.
        if ($hosted -and [WfReactorForeground2]::GetForegroundWindow() -ne [IntPtr]::Zero -and
            -not [WfReactorForeground2]::InFront($owner)) {
            [WfReactorForeground2]::TapAlt()
            [void][WfReactorForeground2]::Raise($hwnd)
            Start-Sleep -Milliseconds 200
            if ([WfReactorForeground2]::InFront($owner)) {
                return
            }
        }
    } while ((Get-Date) -lt $deadline)
    # Say only whether another window holds the foreground: no other
    # process names go into the evidence.
    $other = if ([WfReactorForeground2]::GetForegroundWindow() -eq [IntPtr]::Zero) { 'no window is' } else { 'another window is' }
    $message = "The validation window (PID $($Process.Id)) could not be brought to the front; $other in front."
    if ($hosted) {
        throw $message
    }
    # On a developer's PC Windows may rightly keep the window you are using
    # in front. Carry on as before; steps that need focus report it.
    Write-Warning $message
}

function Find-UiaElementsByNamePrefix {
    param(
        [Parameter(Mandatory = $true)]$Root,
        [Parameter(Mandatory = $true)][string]$Prefix,
        [switch]$AllowOffscreen
    )

    $elements = Get-ReactorUiaDescendants -Root $Root
    $records = @()
    for ($index = 0; $index -lt $elements.Count; $index++) {
        $element = $elements.Item($index)
        try {
            $current = $element.Current
            if (-not $current.Name.StartsWith($Prefix, [StringComparison]::Ordinal)) {
                continue
            }
            if ($current.IsOffscreen -and -not $AllowOffscreen) {
                continue
            }
            $records += [pscustomobject]@{
                element = $element
                record = (Get-UiaElementRecord -Element $element)
            }
        }
        catch {
            continue
        }
    }
    return $records
}

function Get-CrashEvents {
    param(
        [Parameter(Mandatory = $true)][string[]]$ExecutablePaths,
        [Parameter(Mandatory = $true)][datetime]$StartTime
    )

    $candidateEvents = @()
    try {
        $candidateEvents = @(Get-WinEvent -FilterHashtable @{
            LogName = "Application"
            ProviderName = @("Application Error", "Windows Error Reporting")
            StartTime = $StartTime.AddSeconds(-2)
        } -ErrorAction Stop)
    }
    catch {
        if ($_.FullyQualifiedErrorId -like "NoMatchingEventsFound,*") {
            return @()
        }
        throw "Unable to query Application Error/WER: $($_.Exception.Message)"
    }

    return @($candidateEvents | Where-Object {
        $message = [string]$_.Message
        $matched = $false
        foreach ($path in $ExecutablePaths) {
            if ($message -match [Regex]::Escape($path) -or
                $message -match [Regex]::Escape([IO.Path]::GetFileName($path))) {
                $matched = $true
                break
            }
        }
        $matched
    } | ForEach-Object {
        [pscustomobject]@{
            timeCreatedUtc = $_.TimeCreated.ToUniversalTime().ToString("o")
            provider = $_.ProviderName
            id = $_.Id
            message = $_.Message
        }
    })
}

function Assert-NoWebViewModules {
    param([Parameter(Mandatory = $true)][Diagnostics.Process]$Process)

    $process = Get-Process -Id $Process.Id -ErrorAction Stop
    $webview = @($process.Modules | Where-Object {
        $_.ModuleName -match "WebView2|msedge"
    })
    if ($webview.Count -gt 0) {
        throw "Candidate loaded a browser module: $($webview[0].ModuleName)"
    }
    $xaml = @($process.Modules | Where-Object { $_.ModuleName -ieq "Microsoft.UI.Xaml.dll" })
    if ($xaml.Count -eq 0) {
        throw "Candidate did not load a local Microsoft.UI.Xaml.dll."
    }
}

function New-CombinedImage {
    param(
        [Parameter(Mandatory = $true)][string]$LeftPath,
        [Parameter(Mandatory = $true)][string]$RightPath,
        [Parameter(Mandatory = $true)][string]$OutputPath,
        [string]$LeftLabel = "Store 2.5.8",
        [string]$RightLabel = "Reactor"
    )

    $left = [Drawing.Bitmap]::FromFile($LeftPath)
    $right = [Drawing.Bitmap]::FromFile($RightPath)
    try {
        $height = [Math]::Max($left.Height, $right.Height) + 40
        $width = $left.Width + $right.Width + 24
        $combined = New-Object Drawing.Bitmap($width, $height)
        $graphics = [Drawing.Graphics]::FromImage($combined)
        try {
            $graphics.Clear([Drawing.Color]::Black)
            $font = New-Object Drawing.Font("Segoe UI", 14)
            $brush = [Drawing.Brushes]::White
            $graphics.DrawImage($left, 0, 40)
            $graphics.DrawImage($right, $left.Width + 24, 40)
            $graphics.DrawString($LeftLabel, $font, $brush, 8, 8)
            $graphics.DrawString($RightLabel, $font, $brush, $left.Width + 32, 8)
        }
        finally {
            $graphics.Dispose()
        }
        $combined.Save($OutputPath, [Drawing.Imaging.ImageFormat]::Png)
    }
    finally {
        $left.Dispose()
        $right.Dispose()
    }
}

# Follow a named disclosure in the candidate window. Require one live
# ExpandCollapse peer, never click a coordinate or a different application.
function Expand-ReactorSection {
    param([Parameter(Mandatory=$true)]$Root, [Parameter(Mandatory=$true)][string]$Name, [int]$Seconds = 15)
    $deadline = (Get-Date).AddSeconds($Seconds)
    $condition = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::NameProperty, $Name)
    do {
        $controls = @($Root.FindAll([Windows.Automation.TreeScope]::Descendants, $condition) | Where-Object {
            $_.Current.IsEnabled -and $_.Current.ProcessId -eq $Root.Current.ProcessId -and
            $_.GetCurrentPropertyValue([Windows.Automation.AutomationElement]::IsExpandCollapsePatternAvailableProperty)
        })
        if ($controls.Count -eq 1) {
            $peer = $controls[0]
            if ($peer.GetCurrentPropertyValue([Windows.Automation.AutomationElement]::IsScrollItemPatternAvailableProperty)) {
                $peer.GetCurrentPattern([Windows.Automation.ScrollItemPattern]::Pattern).ScrollIntoView()
            }
            $expander = $peer.GetCurrentPattern([Windows.Automation.ExpandCollapsePattern]::Pattern)
            if ($expander.Current.ExpandCollapseState -eq [Windows.Automation.ExpandCollapseState]::Collapsed) {
                $expander.Expand()
            }
            if ($expander.Current.ExpandCollapseState -eq [Windows.Automation.ExpandCollapseState]::Expanded) {return}
        }
        Start-Sleep -Milliseconds 120
    } while ((Get-Date) -lt $deadline)
    throw "No unique expanded section named '$Name' in the candidate."
}

function Invoke-ReactorMenuChoice {
    param([Parameter(Mandatory=$true)]$Root, [Parameter(Mandatory=$true)][ValidateSet('Save report','Share to WindowsForum','The PC is slow','The internet keeps dropping')][string]$Destination)
    $recording = $Destination -in @('The PC is slow', 'The internet keeps dropping')
    $label = if ($recording) { 'Record a problem' } else { 'Share report' }
    $menu = Wait-UniqueUiaButton -Root $Root -Name $label -AllowOffscreen -Deadline (Get-Date).AddSeconds(20)
    Invoke-UiaButtonElement -Element $menu.element
    $name = if ($recording) { $Destination } else { $Destination + [char]0x2026 }
    $limit = (Get-Date).AddSeconds(12)
    $condition = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::NameProperty, $name)
    do {
        $items = @($Root.FindAll([Windows.Automation.TreeScope]::Descendants, $condition) | Where-Object {
            $_.Current.ProcessId -eq $Root.Current.ProcessId -and $_.Current.IsEnabled -and -not $_.Current.IsOffscreen -and
            $_.Current.ControlType -eq [Windows.Automation.ControlType]::MenuItem -and
            $_.GetCurrentPropertyValue([Windows.Automation.AutomationElement]::IsInvokePatternAvailableProperty)
        })
        if ($items.Count -eq 1) {
            Invoke-UiaButtonElement -Element $items[0]
            return
        }
        Start-Sleep -Milliseconds 120
    } while ((Get-Date) -lt $limit)
    throw "No unique output menu item '$name' in the candidate."
}

Export-ModuleMember -Function @(
    "Expand-ReactorSection",
    "Invoke-ReactorMenuChoice",
    "Write-JsonFile",
    "Resolve-ReactorTestTarget",
    "Start-ReactorTestTarget",
    "Get-ReactorApplicationVersion",
    "Start-ReactorCandidate",
    "Stop-ReactorCandidate",
    "Get-UiaElementRecord",
    "Get-ReactorUiaRoot",
    "Get-ReactorUiaDescendants",
    "Get-UiaButtonCandidates",
    "Wait-UniqueUiaButton",
    "Invoke-UiaButtonElement",
    "Invoke-UiaButtonByName",
    "Get-UiaButtonCandidatesByPrefix",
    "Wait-StatusText",
    "Set-UiaTextValue",
    "Get-CrashEvents",
    "Assert-NoWebViewModules",
    "New-CombinedImage",
    "Send-WheelScroll",
    "Invoke-UiaElementByMouseClick",
    "Set-ReactorForeground",
    "Find-UiaElementsByNamePrefix"
)
