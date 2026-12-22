param(
    [Parameter(Mandatory = $true, ParameterSetName = "Validation")]
    [string]$Executable,
    [Parameter(Mandatory = $true, ParameterSetName = "Store")]
    [switch]$Store,

    [string]$OutputDirectory,

    [ValidateRange(0, 60)]
    [int]$HoldSeconds = 2,

    [ValidateRange(5, 120)]
    [int]$WaitSeconds = 20
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$logicalWidth = 1440
$logicalHeight = 1000
$repoRoot = Split-Path $PSScriptRoot -Parent
$versionPath = Join-Path $repoRoot "version.json"
$captureScript = Join-Path $PSScriptRoot "capture-window.ps1"
Import-Module (Join-Path $PSScriptRoot "lib\ReactorUia.psm1") -Force
$target = Resolve-ReactorTestTarget -Executable $Executable -Store:$Store
$resolvedExecutable = $target.Executable
$releaseDirectory = Split-Path -Parent $resolvedExecutable
if (-not (Test-Path -LiteralPath $versionPath -PathType Leaf)) {
    throw "Canonical version file does not exist: $versionPath"
}
if (-not (Test-Path -LiteralPath $captureScript -PathType Leaf)) {
    throw "Capture helper does not exist: $captureScript"
}

$canonicalVersion = [string](
    (Get-Content -LiteralPath $versionPath -Raw | ConvertFrom-Json).version)
if ([string]::IsNullOrWhiteSpace($canonicalVersion)) {
    throw "Canonical version.json has no string version."
}

if ([string]::IsNullOrWhiteSpace($OutputDirectory)) {
    $OutputDirectory = Join-Path $repoRoot (
        "validation-reports\live-system-{0}" -f $canonicalVersion)
}
$OutputDirectory = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)
[IO.Directory]::CreateDirectory($OutputDirectory) | Out-Null

Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
Add-Type -AssemblyName System.Drawing

if ($null -eq ("WfDiagLiveSystemNative" -as [type])) {
    Add-Type @"
using System;
using System.Runtime.InteropServices;

public static class WfDiagLiveSystemNative
{
    [StructLayout(LayoutKind.Sequential)]
    public struct TokenElevation
    {
        public int TokenIsElevated;
    }

    [DllImport("advapi32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    public static extern bool OpenProcessToken(
        IntPtr processHandle,
        uint desiredAccess,
        out IntPtr tokenHandle);

    [DllImport("advapi32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    public static extern bool GetTokenInformation(
        IntPtr tokenHandle,
        int tokenInformationClass,
        out TokenElevation tokenInformation,
        uint tokenInformationLength,
        out uint returnLength);

    [DllImport("kernel32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    public static extern bool CloseHandle(IntPtr handle);

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    public static extern bool IsWow64Process2(
        IntPtr processHandle,
        out ushort processMachine,
        out ushort nativeMachine);

    [DllImport("kernel32.dll", EntryPoint = "GetComputerNameExW", CharSet = CharSet.Unicode,
        ExactSpelling = true, SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    public static extern bool GetPhysicalName(int format, System.Text.StringBuilder name, ref uint size);

    [DllImport("user32.dll")]
    public static extern uint GetDpiForWindow(IntPtr hwnd);
}
"@
}

function Get-WindowsVersionLabel {
    $currentVersion = Get-ItemProperty `
        -LiteralPath "HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion"
    $productName = [string]$currentVersion.ProductName
    $currentBuild = 0
    if (-not [int]::TryParse(
        [string]$currentVersion.CurrentBuild,
        [ref]$currentBuild)) {
        throw "Windows CurrentBuild is not numeric."
    }

    $baseName = if ($currentBuild -ge 22000 -and $productName -notlike "*Server*") {
        "Windows 11"
    }
    elseif ($productName.Contains("Windows 10")) {
        "Windows 10"
    }
    else {
        $productName
    }

    $parts = @($baseName)
    # Any other name is the full product name, which holds the edition.
    if ($null -ne $currentVersion.EditionID -and $baseName -in "Windows 11", "Windows 10") {
        $parts += switch ([string]$currentVersion.EditionID) {
            "Core" { "Home" }
            "CoreN" { "Home N" }
            "CoreSingleLanguage" { "Home Single Language" }
            "CoreCountrySpecific" { "Home China" }
            default { $_ }
        }
    }
    if ($null -ne $currentVersion.DisplayVersion) {
        $parts += "($([string]$currentVersion.DisplayVersion))"
    }
    return $parts -join " "
}

function Convert-MachineName {
    param([Parameter(Mandatory = $true)][UInt16]$Machine)

    switch ($Machine) {
        0x014C { return "x86" }
        0x01C4 { return "ARM" }
        0x8664 { return "x64" }
        0xAA64 { return "ARM64" }
        default { throw ("Unsupported Windows machine type 0x{0:X4}." -f $Machine) }
    }
}

function Get-ProcessArchitectureEvidence {
    param([Parameter(Mandatory = $true)][Diagnostics.Process]$Process)

    [UInt16]$processMachine = 0
    [UInt16]$nativeMachine = 0
    if (-not [WfDiagLiveSystemNative]::IsWow64Process2(
        $Process.Handle,
        [ref]$processMachine,
        [ref]$nativeMachine)) {
        $errorCode = [Runtime.InteropServices.Marshal]::GetLastWin32Error()
        throw "IsWow64Process2 failed for PID $($Process.Id) (Win32 $errorCode)."
    }

    $nativeName = Convert-MachineName -Machine $nativeMachine
    if ($processMachine -in @(0x0000, 0x0001)) {
        # ARM64 Windows runs x64 apps without WOW64 and does not name their
        # machine here, so read it from the executable's own header.
        $stream = [IO.File]::OpenRead($Process.MainModule.FileName)
        try {
            $reader = New-Object IO.BinaryReader($stream)
            $null = $stream.Seek(0x3C, [IO.SeekOrigin]::Begin)
            $null = $stream.Seek($reader.ReadInt32() + 4, [IO.SeekOrigin]::Begin)
            $processMachine = $reader.ReadUInt16()
        }
        finally {
            $stream.Dispose()
        }
    }
    $isEmulated = $processMachine -ne $nativeMachine
    $processName = if ($isEmulated) {
        Convert-MachineName -Machine $processMachine
    }
    else {
        $nativeName
    }
    $status = if ($isEmulated) {
        "$processName app running on $nativeName hardware"
    }
    else {
        "Native $nativeName execution"
    }

    return [pscustomobject]@{
        processMachine = ("0x{0:X4}" -f $processMachine)
        processArchitecture = $processName
        nativeMachine = ("0x{0:X4}" -f $nativeMachine)
        nativeArchitecture = $nativeName
        isEmulated = $isEmulated
        status = $status
    }
}

function Get-ProcessPrivilegeLabel {
    param([Parameter(Mandatory = $true)][Diagnostics.Process]$Process)

    $token = [IntPtr]::Zero
    try {
        if (-not [WfDiagLiveSystemNative]::OpenProcessToken(
            $Process.Handle,
            0x0008,
            [ref]$token)) {
            $errorCode = [Runtime.InteropServices.Marshal]::GetLastWin32Error()
            throw "OpenProcessToken failed for PID $($Process.Id) (Win32 $errorCode)."
        }

        $elevation = New-Object WfDiagLiveSystemNative+TokenElevation
        [UInt32]$returnedLength = 0
        $size = [UInt32][Runtime.InteropServices.Marshal]::SizeOf($elevation)
        if (-not [WfDiagLiveSystemNative]::GetTokenInformation(
            $token,
            20,
            [ref]$elevation,
            $size,
            [ref]$returnedLength)) {
            $errorCode = [Runtime.InteropServices.Marshal]::GetLastWin32Error()
            throw "GetTokenInformation failed for PID $($Process.Id) (Win32 $errorCode)."
        }
        if ($elevation.TokenIsElevated -ne 0) {
            return "Administrator"
        }
        return "Standard user"
    }
    finally {
        if ($token -ne [IntPtr]::Zero) {
            [void][WfDiagLiveSystemNative]::CloseHandle($token)
        }
    }
}

$executableVersion = $target.Version
if ($executableVersion -cne $canonicalVersion) {
    throw "Reactor executable reports '$executableVersion', but version.json requires '$canonicalVersion'."
}

$stagedWebView = Get-ChildItem -LiteralPath $releaseDirectory -File |
    Where-Object { $_.Name -ieq "Microsoft.Web.WebView2.Core.dll" } |
    Select-Object -First 1
if ($null -ne $stagedWebView) {
    throw "Unused WebView2 projection is staged beside the native candidate."
}

$startedAt = Get-Date
$process = $null
$architecture = $null
$machineAutomationName = $null
$footerNames = @()
$validationSettings = $null
# WFDiag uses ComputerNamePhysicalDnsHostname, which can differ from the
# shortened NetBIOS name returned by Environment.MachineName.
$buffer = [Text.StringBuilder]::new(256)
[uint32]$capacity = $buffer.Capacity
if (-not [WfDiagLiveSystemNative]::GetPhysicalName(5, $buffer, [ref]$capacity)) {
    throw "Cannot verify the physical DNS host name."
}
$expectedComputerName = $buffer.ToString()
$expectedOs = Get-WindowsVersionLabel
$expectedPrivilege = $null
$dpi = 0
$expectedPhysicalWidth = 0
$expectedPhysicalHeight = 0
$capturePath = $null
$physicalCapturePath = $null
$uiaEvidencePath = $null
$failures = New-Object Collections.Generic.List[string]
$gracefulClose = $false

try {
    if (-not $Store) {
        # Check the real system projection without reading a developer's scan
        # preferences or starting a background scan from their saved profile.
        $validationSettings = Join-Path $OutputDirectory ("live-{0}.json" -f [Guid]::NewGuid().ToString("N"))
        [IO.File]::WriteAllText($validationSettings,
            '{"aiEnabled":false,"autoSave":false,"retainHistory":false,"scanOnStartup":false,"showNotifications":false,"networkTestsEnabled":false}')
    }
    $session = Start-ReactorTestTarget -Target $target -Page "diagnostics" -Seconds $WaitSeconds `
        -ValidationSettings $validationSettings
    $process = $session.process
    $expectedPrivilege = Get-ProcessPrivilegeLabel -Process $process
    $architecture = Get-ProcessArchitectureEvidence -Process $process
    $expectedMachineAutomationName = (
        "Computer {0}, {1}, {2}, {3}" -f
            $expectedComputerName,
            $expectedOs,
            $expectedPrivilege,
            $architecture.status)

    # A constrained desktop can clamp the initial window below the navigation
    # breakpoint. Establish the required viewport before querying the rail.
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $captureScript `
        -ResizeOnly -ProcessId $process.Id -WaitSeconds $WaitSeconds `
        -LogicalWidth $logicalWidth -LogicalHeight $logicalHeight
    if ($LASTEXITCODE -ne 0) { throw "Could not establish the live-system viewport." }
    $root = [Windows.Automation.AutomationElement]::FromHandle(
        $process.MainWindowHandle)
    $deadline = (Get-Date).AddSeconds($WaitSeconds)
    $machineElement = $null
    $cardState = "no machine card"
    do {
        $elements = Get-ReactorUiaDescendants -Root $root
        for ($index = 0; $index -lt $elements.Count; $index++) {
            try {
                $current = $elements.Item($index).Current
                $name = [string]$current.Name
                $offscreen = $current.IsOffscreen
            }
            catch {
                continue
            }
            if ($name.StartsWith("Computer ", [StringComparison]::Ordinal)) {
                $cardState = ("offscreen={0}, host={1}, OS={2}, privilege={3}, execution={4}" -f
                    $offscreen, $name.StartsWith("Computer $expectedComputerName,"),
                    $name.Contains($expectedOs), $name.Contains($expectedPrivilege),
                    $name.Contains($architecture.status))
            }
            if ($name -ceq $expectedMachineAutomationName -and -not $offscreen) {
                $machineElement = $elements.Item($index)
                $machineAutomationName = $name
                break
            }
        }
        if ($null -eq $machineElement) {
            Start-Sleep -Milliseconds 150
        }
    } while ($null -eq $machineElement -and (Get-Date) -lt $deadline)
    if ($null -eq $machineElement) {
        throw "Machine card does not match the live system at the requested viewport ($cardState)."
    }

    # The accessible card above carries the full edition, build and execution
    # mode. Its two visible labels use the compact OS and native architecture.
    $shortOs = ($expectedOs -split ' \(', 2)[0] -creplace '^Microsoft ', ''
    $shortOs = $shortOs.Replace("Professional", "Pro").Replace(" Edition", "").Trim()
    $detail = "$shortOs $([char]0x00B7) $($architecture.nativeArchitecture)"
    $stampLabel = "wfdiag $canonicalVersion"
    $required = @($expectedComputerName, $detail, $expectedPrivilege, $stampLabel)
    $visible = @{}
    $elements = Get-ReactorUiaDescendants -Root $root
    foreach ($element in $elements) {
        try {
            $current = $element.Current
            if ($current.ControlType -eq [Windows.Automation.ControlType]::Text -and
                -not $current.IsOffscreen -and $required -ccontains $current.Name) {
                $visible[$current.Name] = $current.BoundingRectangle
            }
        }
        catch { continue }
    }
    foreach ($text in $required) {
        if (-not $visible.ContainsKey($text)) {
            throw "A required machine or footer control is missing (field $([array]::IndexOf($required, $text)))."
        }
    }

    # Privilege and version are independent TextBlocks in the footer.
    $privilegeBounds = $visible[$expectedPrivilege]
    $versionBounds = $visible[$stampLabel]
    if ($privilegeBounds.Right -gt $versionBounds.Left -or
        $privilegeBounds.Bottom -le $versionBounds.Top -or
        $versionBounds.Bottom -le $privilegeBounds.Top -or
        $versionBounds.Top -lt $visible[$detail].Top) {
        throw "Privilege and version must be visible together in the bottom status row."
    }
    $footerNames = @($expectedPrivilege, $stampLabel)

    $process.Refresh()
    $loadedXaml = $process.Modules |
        Where-Object { $_.ModuleName -ieq "Microsoft.UI.Xaml.dll" } |
        Select-Object -First 1
    if ($null -eq $loadedXaml) {
        throw "Microsoft.UI.Xaml.dll is not loaded by PID $($process.Id)."
    }
    $loadedXamlDirectory = [IO.Path]::GetFullPath(
        (Split-Path -Parent $loadedXaml.FileName))
    # Start-ReactorTestTarget verified the actual framework path for a Store
    # activation. Loose self-contained candidates must still use local XAML.
    if (-not $Store -and -not [string]::Equals(
        $loadedXamlDirectory,
        [IO.Path]::GetFullPath($releaseDirectory),
        [StringComparison]::OrdinalIgnoreCase)) {
        throw "Microsoft.UI.Xaml.dll loaded outside the candidate directory: $($loadedXaml.FileName)"
    }
    $loadedWebView = $process.Modules |
        Where-Object { $_.ModuleName -match "WebView2|msedge" } |
        Select-Object -First 1
    if ($null -ne $loadedWebView) {
        throw "A WebView2/Edge module is loaded: $($loadedWebView.ModuleName)"
    }

    $stamp = Get-Date -Format "yyyyMMdd-HHmmss"
    $capturePath = Join-Path $OutputDirectory (
        "diagnostics-live-system-{0}.png" -f $stamp)
    $physicalCapturePath = Join-Path $OutputDirectory (
        "diagnostics-live-system-{0}.physical.png" -f $stamp)
    $uiaEvidencePath = Join-Path $OutputDirectory (
        "diagnostics-live-system-{0}.uia.json" -f $stamp)

    $captureCommandOutput = & powershell.exe `
        -NoProfile `
        -ExecutionPolicy Bypass `
        -File $captureScript `
        -ProcessId $process.Id `
        -OutputPath $capturePath `
        -WaitSeconds $WaitSeconds `
        -LogicalWidth $logicalWidth `
        -LogicalHeight $logicalHeight `
        -WindowOnly `
        -KeepPhysicalCapture
    if ($LASTEXITCODE -ne 0) {
        throw "Native window capture failed with exit code $LASTEXITCODE."
    }
    $captureOutputLines = @($captureCommandOutput)
    if ($captureOutputLines.Count -ne 1 -or
        -not [string]::Equals(
            [IO.Path]::GetFullPath([string]$captureOutputLines[0]),
            $capturePath,
            [StringComparison]::OrdinalIgnoreCase)) {
        throw "Native window capture did not report the expected output path."
    }

    if (-not (Test-Path -LiteralPath $physicalCapturePath -PathType Leaf)) {
        throw "Physical capture was not created: $physicalCapturePath"
    }
    # capture-window may move the window to the primary monitor. Resolve DPI
    # afterward so physical-size validation uses the monitor actually captured.
    $dpi = [int][WfDiagLiveSystemNative]::GetDpiForWindow($process.MainWindowHandle)
    if ($dpi -eq 0) {
        $dpi = 96
    }
    $expectedPhysicalWidth = [int][Math]::Round($logicalWidth * $dpi / 96.0)
    $expectedPhysicalHeight = [int][Math]::Round($logicalHeight * $dpi / 96.0)

    $logicalImage = $null
    $physicalImage = $null
    try {
        $logicalImage = [Drawing.Image]::FromFile($capturePath)
        $physicalImage = [Drawing.Image]::FromFile($physicalCapturePath)
        if ($logicalImage.Width -ne $logicalWidth -or
            $logicalImage.Height -ne $logicalHeight) {
            throw "Logical capture is $($logicalImage.Width)x$($logicalImage.Height), expected ${logicalWidth}x${logicalHeight}."
        }
        if ($physicalImage.Width -ne $expectedPhysicalWidth -or
            $physicalImage.Height -ne $expectedPhysicalHeight) {
            throw "Physical capture is $($physicalImage.Width)x$($physicalImage.Height), expected ${expectedPhysicalWidth}x${expectedPhysicalHeight} at $dpi DPI."
        }
    }
    finally {
        if ($null -ne $logicalImage) {
            $logicalImage.Dispose()
        }
        if ($null -ne $physicalImage) {
            $physicalImage.Dispose()
        }
    }

    $uiaEvidence = [pscustomobject]@{
        executable = $resolvedExecutable
        executableSha256 = (Get-FileHash $resolvedExecutable -Algorithm SHA256).Hash
        applicationVersion = $canonicalVersion
        pid = $process.Id
        computerName = $expectedComputerName
        osVersion = $expectedOs
        privilege = $expectedPrivilege
        architecture = $architecture
        machineCardAutomationName = $machineAutomationName
        footerAutomationNames = $footerNames
        logicalViewport = [pscustomobject]@{
            width = $logicalWidth
            height = $logicalHeight
        }
        dpi = $dpi
        physicalViewport = [pscustomobject]@{
            width = $expectedPhysicalWidth
            height = $expectedPhysicalHeight
        }
        target = $target.Evidence
        fixtureEnvironmentCleared = -not $Store
        loadedXamlPath = $loadedXaml.FileName
        webViewModuleLoaded = $false
    }
    $uiaEvidence | ConvertTo-Json -Depth 6 |
        Set-Content -LiteralPath $uiaEvidencePath -Encoding UTF8

    if ($HoldSeconds -gt 0) {
        Start-Sleep -Seconds $HoldSeconds
    }
    $process.Refresh()
    if ($process.HasExited) {
        throw "PID $($process.Id) exited before the live validation hold completed."
    }
}
catch {
    $failures.Add($_.Exception.Message)
}
finally {
    if ($null -ne $process) {
        try {
            $process.Refresh()
            if ($process.HasExited) {
                if ($failures.Count -eq 0) {
                    $failures.Add("PID $($process.Id) exited before graceful shutdown.")
                }
            }
            else {
                $gracefulClose = $process.CloseMainWindow()
                if (-not $gracefulClose -or -not $process.WaitForExit(5000)) {
                    $failures.Add("PID $($process.Id) did not close gracefully within 5 seconds.")
                    $gracefulClose = $false
                    if (-not $Store) {
                        Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue
                        [void]$process.WaitForExit(5000)
                    }
                }
            }
        }
        catch {
            $failures.Add("Unable to close PID $($process.Id): $($_.Exception.Message)")
            if (-not $Store) { Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue }
        }
    }
    if ($validationSettings) {
        Remove-Item -LiteralPath $validationSettings -Force -ErrorAction SilentlyContinue
    }
}

# Event Log writes can trail the process. Match the complete candidate path so
# another Reactor build cannot be attributed to this validation run.
Start-Sleep -Seconds 2
$crashEvents = @()
try {
    $candidateEvents = @(Get-WinEvent -FilterHashtable @{
        LogName = "Application"
        ProviderName = @("Application Error", "Windows Error Reporting")
        StartTime = $startedAt.AddSeconds(-2)
    } -ErrorAction Stop)
    $crashEvents = @($candidateEvents | Where-Object {
        $_.Message -match [Regex]::Escape($resolvedExecutable)
    })
}
catch {
    if ($_.FullyQualifiedErrorId -notlike "NoMatchingEventsFound,*") {
        $failures.Add(
            "Unable to inspect the Windows Application event log: $($_.Exception.Message)")
    }
}
if ($crashEvents.Count -gt 0) {
    $failures.Add(
        "Windows recorded $($crashEvents.Count) crash event(s) for this candidate path.")
}

$result = [pscustomobject]@{
    executable = $resolvedExecutable
    target = $target.Evidence
    executableVersion = $executableVersion
    canonicalVersion = $canonicalVersion
    pid = if ($null -ne $process) { $process.Id } else { $null }
    architecture = $architecture
    machineCardAutomationName = $machineAutomationName
    footerAutomationNames = $footerNames
    logicalCapture = $capturePath
    physicalCapture = $physicalCapturePath
    uiaEvidence = $uiaEvidencePath
    gracefulClose = $gracefulClose
    crashEventCount = $crashEvents.Count
    failures = $failures
}
Write-JsonFile -Value $result -Path (Join-Path $OutputDirectory "live-system.json")
$result | ConvertTo-Json -Depth 6

if ($failures.Count -gt 0) {
    exit 1
}
