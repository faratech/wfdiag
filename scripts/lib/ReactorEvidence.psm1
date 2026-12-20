# Input identities shared by the development and installed-package checks.
# This module is deliberately independent of UI Automation and WinUI.
Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
$script:RepoRoot = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)

function Get-WfdiagVersion {
    return (Get-Content -LiteralPath (Join-Path $script:RepoRoot "version.json") -Raw |
        ConvertFrom-Json).version
}

function Get-WfdiagBinaryIdentity {
    param([Parameter(Mandatory = $true)][string]$Executable)

    # The runner may be emulated. Read the candidate's PE machine field.
    $path = (Resolve-Path -LiteralPath $Executable).ProviderPath
    $reader = [IO.BinaryReader]::new([IO.File]::OpenRead($path))
    try {
        if ($reader.ReadUInt16() -ne 0x5a4d) { throw "Missing MZ header in '$path'." }
        $reader.BaseStream.Position = 0x3c
        $offset = $reader.ReadUInt32()
        if ($offset -lt 64 -or $offset -gt ($reader.BaseStream.Length - 6)) {
            throw "Invalid PE header offset in '$path'."
        }
        $reader.BaseStream.Position = $offset
        if ($reader.ReadUInt32() -ne 0x4550) { throw "Missing PE header in '$path'." }
        $machine = $reader.ReadUInt16()
        $arch = switch ([int]$machine) {
            0x8664 { "x64" }
            0xaa64 { "arm64" }
            default { throw "Unsupported candidate machine type in '$path'." }
        }
        $reader.BaseStream.Position = 0
        $hash = (Get-FileHash -InputStream $reader.BaseStream -Algorithm SHA256).Hash
    }
    finally {
        $reader.Dispose()
    }
    return [pscustomobject]@{
        executable = [IO.Path]::GetFileName($path)
        architecture = $arch
        peMachine = $machine
        executableSha256 = $hash
    }
}

function Get-WfdiagStoreApplication {
    param(
        [ValidateSet("x64", "arm64")][string]$Architecture,
        [string]$PackageName,
        [string]$ExpectedVersion
    )

    $version = Get-WfdiagVersion
    $packageVersion = [Version]"$version.0"
    $canonical = [xml](Get-Content -LiteralPath (Join-Path $script:RepoRoot "AppxManifest.xml") -Raw)
    $identity = $canonical.Package.Identity
    $application = $canonical.Package.Applications.Application
    if (($PackageName -and $PackageName -cne $identity.Name) -or
        ($ExpectedVersion -and [Version]$ExpectedVersion -ne $packageVersion) -or
        [Version]$identity.Version -ne $packageVersion) {
        throw "Expected the repository's Store identity and package version $packageVersion."
    }

    $publisherId = "t6j5qexy2jpp2"
    $family = "$($identity.Name)_$publisherId"
    $packages = @(Get-AppxPackage -Name $identity.Name | Where-Object {
        $_.PackageFamilyName -ceq $family -and $_.Version -eq $packageVersion -and
        (-not $Architecture -or $_.Architecture.ToString() -ieq $Architecture)
    })
    if ($packages.Count -ne 1) {
        throw "Expected one registered $family package at $packageVersion for the requested architecture. Found $($packages.Count)."
    }
    $package = $packages[0]
    $arch = $package.Architecture.ToString().ToLowerInvariant()
    $fullName = "$($identity.Name)_$($packageVersion)_$($arch)__$publisherId"
    if ($arch -notin @("arm64", "x64") -or $package.PackageFullName -cne $fullName -or
        $package.Name -cne $identity.Name -or $package.Publisher -cne $identity.Publisher -or
        $package.PublisherId -cne $publisherId -or $package.SignatureKind.ToString() -cne "Store") {
        throw "Store signature or package identity mismatch for '$fullName'."
    }

    $manifestPath = Join-Path $package.InstallLocation "AppxManifest.xml"
    $installed = [xml](Get-Content -LiteralPath $manifestPath -Raw)
    $observed = $installed.Package.Identity
    $app = $installed.Package.Applications.Application
    if ($observed.Name -cne $identity.Name -or $observed.Publisher -cne $identity.Publisher -or
        [Version]$observed.Version -ne $packageVersion -or $observed.ProcessorArchitecture -ine $arch -or
        @($app).Count -ne 1 -or $app.Id -cne $application.Id -or
        $app.Executable -cne $application.Executable -or $app.EntryPoint -cne $application.EntryPoint) {
        throw "Installed manifest does not match the release candidate application."
    }

    $expectedCapabilities = @($canonical.Package.Capabilities.SelectNodes("*") | ForEach-Object {
        "$($_.NamespaceURI)#$($_.GetAttribute('Name'))"
    })
    $capabilities = @($installed.Package.Capabilities.SelectNodes("*") | ForEach-Object {
        "$($_.NamespaceURI)#$($_.GetAttribute('Name'))"
    })
    if (Compare-Object -ReferenceObject $expectedCapabilities -DifferenceObject $capabilities -CaseSensitive) {
        throw "Installed capabilities differ from the canonical Store manifest."
    }
    if ($capabilities -cnotcontains "http://schemas.microsoft.com/appx/manifest/systemai/windows10#systemAIModels") {
        throw "Installed package lacks the Windows AI systemAIModels capability."
    }
    if (@($installed.Package.Dependencies.SelectNodes("*") | Where-Object {
        $_.GetAttribute("Name") -like "*AionInstructPreview*"
    }).Count -gt 0) {
        throw "Developer preview dependencies cannot establish retail Windows AI evidence."
    }
    $runtime = $canonical.Package.Dependencies.PackageDependency
    $declared = @($installed.Package.Dependencies.PackageDependency | Where-Object {
        $_.Name -like "Microsoft.WindowsAppRuntime.*"
    })
    if ($declared.Count -ne 1 -or $declared[0].Name -cne $runtime.Name -or
        $declared[0].Publisher -cne $runtime.Publisher -or
        [Version]$declared[0].MinVersion -ne [Version]$runtime.MinVersion) {
        throw "Installed Windows App Runtime dependency differs from the release manifest."
    }
    $path = Join-Path $package.InstallLocation $application.Executable
    $binary = Get-WfdiagBinaryIdentity -Executable $path
    if ($binary.architecture -cne $arch) {
        throw "Installed executable and registered package architectures disagree."
    }
    $aumid = "$family!$($application.Id)"
    return [pscustomobject]@{
        Package = $package
        ManifestPath = $manifestPath
        ApplicationId = $application.Id
        Executable = $application.Executable
        ExecutablePath = $path
        ProcessName = [IO.Path]::GetFileNameWithoutExtension($path)
        Aumid = $aumid
        Evidence = [ordered]@{
            applicationVersion = $version
            packageFullName = $package.PackageFullName
            packageFamilyName = $family
            packageVersion = $packageVersion.ToString()
            signatureKind = $package.SignatureKind.ToString()
            publisher = $package.Publisher
            capabilities = $capabilities
            aumid = $aumid
            binary = $binary
            runtime = $runtime.Name
            runtimePublisher = $runtime.Publisher
            runtimeMinimum = $runtime.MinVersion
        }
    }
}

# A framework-dependent Store build must load XAML from a matching registered
# runtime. Development validation builds for the parity suite are self-contained.
function Get-WfdiagLoadedRuntime {
    param(
        [Parameter(Mandatory = $true)]$Process,
        [Parameter(Mandatory = $true)]$StoreApplication
    )
    $identity = $StoreApplication.Evidence
    $xaml = @($Process.Modules | Where-Object { $_.ModuleName -ieq "Microsoft.UI.Xaml.dll" })
    if ($xaml.Count -ne 1) { throw "Expected exactly one loaded Microsoft.UI.Xaml.dll." }
    $frameworks = @(Get-AppxPackage -Name $identity.runtime | Where-Object {
        $_.IsFramework -and $_.Publisher -ceq $identity.runtimePublisher -and
        $_.Architecture.ToString() -ieq $identity.binary.architecture -and
        [Version]$_.Version -ge [Version]$identity.runtimeMinimum -and
        $xaml[0].FileName -ieq (Join-Path $_.InstallLocation "Microsoft.UI.Xaml.dll")
    })
    if ($frameworks.Count -ne 1) {
        throw "Loaded XAML is outside the expected registered Windows App Runtime."
    }
    return $frameworks[0].PackageFullName
}

function Get-WfdiagRoadmapLayouts {
    [pscustomobject]@{ key = "wide"; theme = "light"; width = 1360; height = 950; allProfiles = $true }
    [pscustomobject]@{ key = "compact"; theme = "dark"; width = 780; height = 720; allProfiles = $false }
}

function Assert-WfdiagReadoutEvidence {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory=$true)][string]$Path,
        [Parameter(Mandatory=$true)]$Layout,
        [Parameter(Mandatory=$true)]$Binary
    )
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) { throw "Missing readout evidence." }
    $report = Get-Content -LiteralPath $Path -Raw -Encoding UTF8 -ErrorAction Stop | ConvertFrom-Json -ErrorAction Stop
    if ($report.version -cne (Get-WfdiagVersion) -or
        $report.binary.architecture -cne $Binary.architecture -or
        $report.binary.executableSha256 -cne $Binary.executableSha256 -or
        $report.binary.peMachine -ne $Binary.peMachine -or
        $report.binary.executable -cne $Binary.executable) {
        throw "Readout evidence does not match the candidate."
    }
    if ($report.theme -cne $Layout.theme -or $report.width -ne $Layout.width -or $report.height -ne $Layout.height) {
        throw "Readout evidence does not match the requested layout."
    }
    $required = @("clear","low","timeout","risk","denied","unchanged","replaced","otherlow","replay","local","live")
    if (@($report.results).Count -ne $required.Count) { throw "Incomplete readout evidence." }
    foreach ($name in $required) {
        $row = @($report.results | Where-Object { $_.scenario -ceq $name })
        if ($row.Count -ne 1 -or
            $row[0].completed -isnot [bool] -or -not $row[0].completed -or
            $row[0].clean -isnot [bool] -or -not $row[0].clean -or
            @($row[0].PSObject.Properties.Name | Where-Object { $_ -cnotin @("scenario","clean","completed") }).Count) {
            throw "Incomplete readout evidence for '$name'."
        }
    }
}

function Assert-WfdiagScanMeasurements {
    param([Parameter(Mandatory=$true)]$Measurement, [string]$Profile)
    $rows = @($Measurement.tasks)
    if ($Measurement.admin -isnot [bool] -or $Measurement.cancelled -isnot [bool] -or $Measurement.cancelled -or
        ($Measurement.selected -isnot [long] -and $Measurement.selected -isnot [int]) -or $Measurement.selected -lt 1 -or
        ($Measurement.skipped -isnot [long] -and $Measurement.skipped -isnot [int]) -or $Measurement.skipped -lt 0 -or
        $rows.Count -ne ($Measurement.selected + $Measurement.skipped) -or
        @($Measurement.PSObject.Properties.Name | Where-Object { $_ -cnotin @("admin","cancelled","selected","skipped","tasks") }).Count) {
        throw "Incomplete collector evidence for '$Profile'."
    }
    $seen = @{}
    foreach ($row in $rows) {
        if ($row.id -cnotmatch '^[a-z0-9_]{1,64}$' -or $seen.ContainsKey($row.id) -or
            $row.outcome -cnotin @("succeeded","inconclusive","failed","timed_out","skipped") -or
            ($row.queuedMs -isnot [long] -and $row.queuedMs -isnot [int]) -or $row.queuedMs -lt 0 -or
            ($row.durationMs -isnot [long] -and $row.durationMs -isnot [int]) -or $row.durationMs -lt 0 -or
            @($row.PSObject.Properties.Name | Where-Object { $_ -cnotin @("id","outcome","queuedMs","durationMs") }).Count) {
            throw "Invalid collector evidence for '$Profile'."
        }
        if ($row.outcome -ceq "skipped" -and ($row.queuedMs -ne 0 -or $row.durationMs -ne 0)) {
            throw "Unexpected timing on skipped collector evidence for '$Profile'."
        }
        $seen[$row.id] = $row.outcome
    }
    if (@($rows | Where-Object { $_.outcome -ceq "skipped" }).Count -ne $Measurement.skipped) {
        throw "Mismatched skipped collector evidence for '$Profile'."
    }
    if (($seen.ContainsKey("network_path") -and $seen["network_path"] -cne "skipped") -or
        ($Profile -cin @("Check everything","Internet or Wi-Fi") -and -not $seen.ContainsKey("network_path"))) {
        throw "Wrong diagnostic scope for '$Profile'."
    }
    if ($Profile -cne "Check everything") { return }
    foreach ($id in @("dism_scan_health", "dism_health")) {
        if (-not $seen.ContainsKey($id) -or (($seen[$id] -ceq "skipped") -eq $Measurement.admin)) {
            throw "Wrong diagnostic scope for '$Profile'."
        }
    }
    if ($rows.Count -ne 53) {
        throw "Wrong diagnostic scope for '$Profile'."
    }
}

function Assert-WfdiagRoadmapEvidence {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [Parameter(Mandatory = $true)]$Layout,
        [Parameter(Mandatory = $true)]$Binary
    )
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) { throw "Missing guided-flow evidence for $($Layout.key)." }
    $report = Get-Content -LiteralPath $Path -Raw -Encoding UTF8 -ErrorAction Stop | ConvertFrom-Json -ErrorAction Stop
    if ($report.applicationVersion -cne (Get-WfdiagVersion) -or
        $report.binary.architecture -cne $Binary.architecture -or
        $report.binary.executableSha256 -cne $Binary.executableSha256) {
        throw "The report does not match the candidate."
    }
    if ($report.theme -cne $Layout.theme -or $report.viewport.Count -ne 2 -or
        $report.viewport[0] -ne $Layout.width -or $report.viewport[1] -ne $Layout.height) {
        throw "The report does not match the requested layout."
    }
    if ($report.complete -isnot [bool] -or -not $report.complete -or
        $report.gracefulClose -isnot [bool] -or -not $report.gracefulClose -or
        ($report.crashCount -isnot [int] -and $report.crashCount -isnot [long]) -or
        $report.crashCount -ne 0) {
        throw "Guided validation was incomplete or did not close cleanly."
    }
    $profiles = @("Audio or Bluetooth")
    if ($Layout.allProfiles) {
        $profiles += @("Windows Update", "Internet or Wi-Fi", "Battery drains quickly",
            "Printer problems", "Slow startup", "Security concerns", "My PC is slow",
            "Crashes or freezing", "Games or graphics", "Low disk space", "Sleep and unexpected wake-ups", "Check everything")
    } else {
        $profiles += "Internet or Wi-Fi"
    }
    $areas = @("System stability", "Storage", "Performance", "Windows Update", "Security", "Network", "Hardware")
    $required = @("13 choices plus quick and full actions", "Simplified and advanced views",
        "Targeted recheck", "Recheck symptom feedback", "Private note and symptom state", "Reliability timeline",
        "Incident time filters", "Redacted forum reply", "Marked incident lookup",
        "Edited forum draft preview", "Review and cancel public and support sharing",
        "Offline assistant review", "Recording and mark linked to case", "Opt-in and opt-out pressure alerts",
        "Running app assessment", "Checklist review and local-only run", "Private scan and selective deletion",
        "Pinned incident time", "Dropout consent and local mark",
        "App recorder focus and return", "Performance recorder focus",
        "Local symptom search and command palette", "Focused health summary and next step",
        "Offline explanation without provider setup",
        "Timed out check, visible clock, focused Stop and successful retry",
        "Keyboard review of simulated AI destination and cancellation",
        "Keyboard cancellation from sharing preview",
        "Unreadable History, safe default and unchanged recovered scans",
        "Wi-Fi permission disclosure and keyboard decline",
        "Connection recorder focus and return")
    if ($report.profileRuns.Count -ne $profiles.Count) { throw "Missing profile timing evidence." }
    foreach ($choiceName in $profiles) {
        $run = @($report.profileRuns | Where-Object { $_.name -ceq $choiceName })
        if ($run.Count -ne 1 -or $run[0].complete -isnot [bool] -or -not $run[0].complete -or
            $null -eq $run[0].elapsedSeconds -or $run[0].elapsedSeconds -lt 0 -or
            $run[0].budgetSeconds -le 0) {
            throw "Missing or incomplete profile timing evidence for '$choiceName'."
        }
        if ($null -eq $run[0].PSObject.Properties["clockSeen"] -or
            $null -eq $run[0].PSObject.Properties["deepProgressTenths"] -or
            $run[0].clockSeen -isnot [bool] -or
            ($run[0].deepProgressTenths -isnot [int] -and $run[0].deepProgressTenths -isnot [long]) -or
            $run[0].deepProgressTenths -lt 0 -or $run[0].deepProgressTenths -gt 1000 -or
            (-not $run[0].clockSeen -and ($run[0].deepProgressTenths -ne 0 -or $run[0].elapsedSeconds -ge 30))) {
            throw "Missing or invalid visible scan clock evidence for '$choiceName'."
        }
        if ($null -eq $run[0].PSObject.Properties["measurements"]) { throw "Missing collector evidence." }
        Assert-WfdiagScanMeasurements -Measurement $run[0].measurements -Profile $choiceName
    }
    if ($report.profiles.Count -ne $profiles.Count -or $report.health.Count -ne $areas.Count -or
        @($profiles | Where-Object { $_ -cnotin $report.profiles }).Count -ne 0 -or
        @($areas | Where-Object { $_ -cnotin $report.health }).Count -ne 0 -or
        @($required | Where-Object { $_ -cnotin $report.features }).Count -ne 0) {
        throw "Guided-flow coverage is incomplete."
    }
}

# Offline observations contain no prompts, generated text, user names or device IDs.
# Nothing in the template is affirmative until a tester records it.
function New-WfdiagWindowsAiObservations {
    $tasks = [ordered]@{}
    foreach ($name in "chat", "report", "analysis", "prioritization", "fixPlan") {
        $tasks[$name] = [pscustomobject]@{
            provider = $null
            model = $null
            cached = $null
            switched = $null
            finalText = $null
        }
        if ($name -in "chat", "report") {
            Add-Member -InputObject $tasks[$name] -NotePropertyName streamed -NotePropertyValue $null
        }
    }
    return [pscustomobject]@{
        architecture = $null
        executableSha256 = $null
        preference = $null
        offline = $null
        groundingDisabled = $null
        fallbackDisabled = $null
        automaticFixesDisabled = $null
        noActionsExecuted = $null
        coldStart = $null
        warmReuse = $null
        cancelLoad = $null
        cancelGeneration = $null
        reset = $null
        longInput = $null
        workloads = [pscustomobject]$tasks
    }
}

function Assert-WfdiagWindowsAiObservations {
    param(
        [Parameter(Mandatory = $true)]$Observations,
        [Parameter(Mandatory = $true)]$Binary,
        [switch]$RequireAion
    )
    if ($Observations.architecture -cne $Binary.architecture -or
        $Observations.executableSha256 -notmatch '^[a-fA-F0-9]{64}$' -or
        $Observations.executableSha256 -ine $Binary.executableSha256) {
        throw "Windows AI observations do not match the candidate binary."
    }
    if ($Observations.preference -cne "phi_silica") {
        throw "Choose Windows AI explicitly for retail observations."
    }
    foreach ($check in "offline", "groundingDisabled", "fallbackDisabled", "automaticFixesDisabled",
            "noActionsExecuted", "coldStart", "warmReuse", "cancelLoad", "cancelGeneration", "reset", "longInput") {
        if ($Observations.$check -isnot [bool] -or -not $Observations.$check) {
            throw "Missing Windows AI observation or failed check: $check."
        }
    }
    $expected = $Observations.workloads.chat.model
    foreach ($name in "chat", "report", "analysis", "prioritization", "fixPlan") {
        $row = $Observations.workloads.$name
        if ($row.provider -cne "phi_silica" -or
            $row.cached -isnot [bool] -or $row.cached -or
            $row.switched -isnot [bool] -or $row.switched -or
            $row.finalText -isnot [bool] -or -not $row.finalText) {
            throw "Expected a fresh, complete retail Windows AI result for $name."
        }
        if ($name -in "chat", "report" -and ($row.streamed -isnot [bool] -or -not $row.streamed)) {
            throw "Missing streamed text for $name."
        }
        if ($row.model -isnot [string] -or [string]::IsNullOrWhiteSpace($row.model) -or
            $row.model -cne $expected -or $row.model -match "preview") {
            throw "Report a consistent retail model or 'unidentified' across all workloads."
        }
        if ($RequireAion -and $row.model -notmatch '(?i)^aion(?:instruct)?(?:\b|[_-])') {
            throw "An Aion claim requires a runtime-reported Aion model for $name."
        }
    }
}

Export-ModuleMember -Function Get-WfdiagVersion, Get-WfdiagBinaryIdentity, Get-WfdiagStoreApplication, Get-WfdiagLoadedRuntime, Get-WfdiagRoadmapLayouts, Assert-WfdiagRoadmapEvidence, Assert-WfdiagReadoutEvidence, New-WfdiagWindowsAiObservations, Assert-WfdiagWindowsAiObservations
