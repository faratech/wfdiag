# Offline harness tests. Nothing is registered, installed or launched.
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
$module = Import-Module (Join-Path $PSScriptRoot "lib\ReactorEvidence.psm1") -Force -PassThru
$repo = Split-Path -Parent $PSScriptRoot
$root = Join-Path ([IO.Path]::GetTempPath()) ("wfdiag-evidence-" + [Guid]::NewGuid().ToString("N"))
$null = [IO.Directory]::CreateDirectory($root)

function Assert-Rejected {
    param([scriptblock]$Check, [string]$Reason)
    try { & $Check | Out-Null }
    catch {
        if ($_.Exception.Message -notlike "*$Reason*") { throw }
        return
    }
    throw "Expected the check to reject the input with '$Reason'."
}

try {
    $version = Get-WfdiagVersion
    $manifest = [xml](Get-Content -LiteralPath (Join-Path $repo "AppxManifest.xml") -Raw)
    $identity = $manifest.Package.Identity
    $exe = Join-Path $root $manifest.Package.Applications.Application.Executable
    $xmlPath = Join-Path $root "AppxManifest.xml"
    $family = "$($identity.Name)_t6j5qexy2jpp2"
    $package = [pscustomobject]@{
        Name = $identity.Name
        Publisher = $identity.Publisher
        PublisherId = "t6j5qexy2jpp2"
        PackageFullName = ""
        PackageFamilyName = $family
        Architecture = ""
        SignatureKind = "Store"
        InstallLocation = $root
        Version = [Version]"$version.0"
    }
    $runtime = $manifest.Package.Dependencies.PackageDependency
    $framework = [pscustomobject]@{
        Name = $runtime.Name
        Publisher = $runtime.Publisher
        Version = [Version]$runtime.MinVersion
        Architecture = ""
        IsFramework = $true
        PackageFullName = "test-framework"
        InstallLocation = (Join-Path $root "framework")
    }
    & $module {
        param($Package, $Framework)
        $script:Packages = @($Package, $Framework)
        function script:Get-AppxPackage {
            param($Name)
            $script:Packages | Where-Object { $_.Name -eq $Name }
        }
    } $package $framework
    $xaml = [pscustomobject]@{
        ModuleName = "Microsoft.UI.Xaml.dll"
        FileName = (Join-Path $framework.InstallLocation "Microsoft.UI.Xaml.dll")
    }
    $simulatedProcess = [pscustomobject]@{ Modules = @($xaml) }

    foreach ($arch in "x64", "arm64") {
        $package.Architecture = $arch
        $framework.Architecture = $arch
        $package.PackageFullName = "$($package.Name)_$($package.Version)_$($arch)__$($package.PublisherId)"
        $identity.ProcessorArchitecture = $arch
        $manifest.Save($xmlPath)
        # Minimal PE header for reading the machine field. No executable code.
        $header = [byte[]]::new(70)
        $header[0] = 0x4d
        $header[1] = 0x5a
        $header[60] = 64
        $header[64] = 0x50
        $header[65] = 0x45
        $header[68] = 0x64
        $header[69] = if ($arch -eq "x64") { 0x86 } else { 0xaa }
        [IO.File]::WriteAllBytes($exe, $header)
        $binary = Get-WfdiagBinaryIdentity -Executable $exe
        foreach ($layout in Get-WfdiagRoadmapLayouts) {
            $readingsPath = Join-Path $root ("readings-{0}-{1}.json" -f $layout.key, $arch)
            $readings = [ordered]@{
                version=$version; binary=$binary; width=$layout.width; height=$layout.height; theme=$layout.theme
                results=@("clear","low","timeout","risk","denied","unchanged","replaced","otherlow","replay","local","live" |
                    ForEach-Object { [pscustomobject]@{scenario=$_;completed=$true;clean=$true} })
            }
            $checkReadings = {
                $readings | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $readingsPath -Encoding UTF8
                Assert-WfdiagReadoutEvidence -Path $readingsPath -Layout $layout -Binary $binary
            }
            & $checkReadings
            $readings.results[0].completed = "true"
            Assert-Rejected $checkReadings "Incomplete readout evidence"
            $readings.results[0].completed = $true
            $readings.results[-1].scenario = "replay"
            Assert-Rejected $checkReadings "Incomplete readout evidence"
            $readings.results[-1].scenario = "live"
            $readings.results[1].clean = $false
            Assert-Rejected $checkReadings "Incomplete readout evidence"
            $readings.results[1].clean = $true
            $readings.width = 1
            Assert-Rejected $checkReadings "requested layout"
            $readings.width = $layout.width
            $readings.binary = [pscustomobject]@{ architecture = $arch; executableSha256 = "wrong" }
            Assert-Rejected $checkReadings "does not match the candidate"
            $path = Join-Path $root ("guided-{0}-{1}.json" -f $layout.key, $arch)
            $check = { Assert-WfdiagRoadmapEvidence -Path $path -Layout $layout -Binary $binary }
            Assert-Rejected $check "Missing guided-flow evidence"
            $profiles = @("Audio or Bluetooth")
            if ($layout.allProfiles) {
                $profiles += @("Windows Update", "Internet or Wi-Fi", "Battery drains quickly",
                    "Printer problems", "Slow startup", "Security concerns", "My PC is slow",
                    "Crashes or freezing", "Games or graphics", "Low disk space", "Sleep and unexpected wake-ups", "Check everything")
            } else {
                $profiles += "Internet or Wi-Fi"
            }
            $newChecks = @("App recorder focus and return", "Performance recorder focus",
                "Local symptom search and command palette", "Focused health summary and next step",
                "Offline explanation without provider setup",
                "Timed out check, visible clock, focused Stop and successful retry",
                "Keyboard review of simulated AI destination and cancellation",
                "Keyboard cancellation from sharing preview",
                "Unreadable History, safe default and unchanged recovered scans",
                "Wi-Fi permission disclosure and keyboard decline",
                "Connection recorder focus and return")
            $mock = [ordered]@{
                applicationVersion = $version
                binary = $binary
                viewport = @($layout.width, $layout.height)
                theme = $layout.theme
                profiles = $profiles
                profileRuns = @($profiles | ForEach-Object {
                    $rows = @([ordered]@{id="os_info";outcome="succeeded";durationMs=12;queuedMs=0})
                    if ($_ -cin @("Check everything","Internet or Wi-Fi")) {
                        $rows += [ordered]@{id="network_path";outcome="skipped";durationMs=0;queuedMs=0}
                    }
                    if ($_ -ceq "Check everything") {
                        $rows += [ordered]@{id="dism_health";outcome="skipped";durationMs=0;queuedMs=0}
                        $rows += [ordered]@{id="dism_scan_health";outcome="skipped";durationMs=0;queuedMs=0}
                        1..49 | ForEach-Object { $rows += [ordered]@{id="check_$_";outcome="succeeded";durationMs=18;queuedMs=1} }
                    }
                    $omitted = @($rows | Where-Object { $_.outcome -ceq "skipped" }).Count
                    [ordered]@{
                        name=$_; complete=$true; elapsedSeconds=5; budgetSeconds=1260; clockSeen=$false; deepProgressTenths=0
                        measurements=[ordered]@{admin=$false;cancelled=$false;selected=($rows.Count-$omitted);skipped=$omitted;tasks=$rows}
                    }
                })
                health = @("System stability", "Storage", "Performance", "Windows Update", "Security", "Network", "Hardware")
                features = @("13 choices plus quick and full actions", "Simplified and advanced views",
                    "Targeted recheck", "Recheck symptom feedback", "Private note and symptom state", "Reliability timeline",
                    "Incident time filters", "Redacted forum reply", "Marked incident lookup",
                    "Edited forum draft preview", "Review and cancel public and support sharing",
                    "Offline assistant review", "Recording and mark linked to case", "Opt-in and opt-out pressure alerts",
                    "Running app assessment", "Checklist review and local-only run", "Private scan and selective deletion",
                    "Pinned incident time", "Dropout consent and local mark") + $newChecks
                complete = $true
                gracefulClose = $true
                crashCount = 0
            }
            $mock | ConvertTo-Json -Depth 10 | Set-Content -LiteralPath $path -Encoding UTF8
            & $check
            $observation = $mock.profileRuns[0]
            $observation.elapsedSeconds = 301
            $mock | ConvertTo-Json -Depth 10 | Set-Content -LiteralPath $path -Encoding UTF8
            Assert-Rejected $check "visible scan clock evidence"
            $observation.clockSeen = $true
            $observation.deepProgressTenths = 1001
            $mock | ConvertTo-Json -Depth 10 | Set-Content -LiteralPath $path -Encoding UTF8
            Assert-Rejected $check "visible scan clock evidence"
            $observation.elapsedSeconds = 5
            $observation.clockSeen = $false
            $observation.deepProgressTenths = 0
            $timing = $mock.profileRuns[0].measurements
            $one = $timing.tasks[0]
            foreach ($invalid in @(
                [ordered]@{admin=$false;cancelled=$false;selected=1;skipped=1;tasks=@($one,@{id="network_path";outcome="skipped";queuedMs=0;durationMs=1})},
                [ordered]@{admin=$false;cancelled=$false;selected=1;skipped=1;tasks=@($one,@{id="os_build";outcome="succeeded";queuedMs=0;durationMs=1})},
                [ordered]@{admin=$false;cancelled=$false;selected=1;skipped=0;tasks=@()},
                [ordered]@{admin=$false;cancelled=$false;selected=2;skipped=0;tasks=@($one,$one)},
                [ordered]@{admin=$false;cancelled=$false;selected=1;skipped=0;tasks=@($one + @{output="private"})},
                [ordered]@{admin=$false;cancelled=$false;selected=1;skipped=0;tasks=@(@{id="os_info";outcome="invalid";queuedMs=0;durationMs=1})}
            )) {
                $mock.profileRuns[0].measurements=$invalid
                $mock | ConvertTo-Json -Depth 10 | Set-Content -LiteralPath $path -Encoding UTF8
                Assert-Rejected $check "collector evidence"
            }
            $mock.profileRuns[0].measurements=$timing
            $completeFeatures = $mock.features
            foreach ($missing in $newChecks) {
                $mock.features = @($completeFeatures | Where-Object { $_ -cne $missing })
                $mock | ConvertTo-Json -Depth 10 | Set-Content -LiteralPath $path -Encoding UTF8
                Assert-Rejected $check "coverage is incomplete"
            }
            $mock.features = $completeFeatures
            foreach ($bad in @(
                @("complete", "false", "incomplete or did not close"),
                @("crashCount", 1, "incomplete or did not close"),
                @("gracefulClose", $false, "incomplete or did not close"),
                @("applicationVersion", "0.0.0", "match the candidate"),
                @("theme", "wrong", "requested layout"),
                @("profileRuns", @(), "profile timing evidence"),
                @("features", @($mock.features | Where-Object { $_ -ne "Private scan and selective deletion" }), "coverage is incomplete"),
                @("features", @($mock.features | Where-Object { $_ -ne "Dropout consent and local mark" }), "coverage is incomplete"),
                @("features", @("Targeted recheck"), "coverage is incomplete"),
                @("binary", [pscustomobject]@{architecture=$arch; executableSha256="bad"}, "match the candidate")
            )) {
                $old = $mock[$bad[0]]
                $mock[$bad[0]] = $bad[1]
                $mock | ConvertTo-Json -Depth 10 | Set-Content -LiteralPath $path -Encoding UTF8
                Assert-Rejected $check $bad[2]
                $mock[$bad[0]] = $old
            }
        }
        $app = Get-WfdiagStoreApplication -Architecture $arch
        if ($app.Aumid -cne "$family!App" -or $app.Evidence.binary.architecture -cne $arch) {
            throw "Incorrect application identity."
        }
        $loaded = Get-WfdiagLoadedRuntime -StoreApplication $app -Process $simulatedProcess
        if ($loaded -cne $framework.PackageFullName) { throw "Incorrect framework identity." }
        # Synthetic records test only validation logic. No on-device calls.
        $observed = New-WfdiagWindowsAiObservations
        $observed.architecture = $arch
        $observed.executableSha256 = $app.Evidence.binary.executableSha256
        $observed.preference = "phi_silica"
        $verify = { Assert-WfdiagWindowsAiObservations -Observations $observed -Binary $app.Evidence.binary }
        Assert-Rejected $verify "offline"
        foreach ($check in "offline", "groundingDisabled", "fallbackDisabled", "automaticFixesDisabled",
                "noActionsExecuted", "coldStart", "warmReuse", "cancelLoad", "cancelGeneration", "reset", "longInput") {
            $observed.$check = $true
        }
        foreach ($task in "chat", "report", "analysis", "prioritization", "fixPlan") {
            $row = $observed.workloads.$task
            $row.model = "unidentified"
            $row.provider = "phi_silica"
            $row.cached = $false
            $row.switched = $false
            $row.finalText = $true
            if ($task -in "chat", "report") { $row.streamed = $true }
        }
        & $verify
        $claim = { Assert-WfdiagWindowsAiObservations -Observations $observed -Binary $app.Evidence.binary -RequireAion }
        Assert-Rejected $claim "runtime-reported Aion"
        foreach ($task in "chat", "report", "analysis", "prioritization", "fixPlan") {
            $row = $observed.workloads.$task
            foreach ($bad in @(
                @("cached", $true), @("switched", $true), @("finalText", $false),
                @("provider", "aion_instruct"), @("provider", "openai"), @("cached", "false")
            )) {
                $field = $bad[0]
                $old = $row.$field
                $row.$field = $bad[1]
                Assert-Rejected $verify "fresh, complete"
                $row.$field = $old
            }
        }
        $observed.workloads.report.streamed = $false
        Assert-Rejected $verify "streamed text"
        $observed.workloads.report.streamed = $true
        $observed.workloads.analysis.model = "Aion Instruct Preview"
        Assert-Rejected $verify "consistent retail model"
        foreach ($task in "chat", "report", "analysis", "prioritization", "fixPlan") {
            $observed.workloads.$task.model = "Aion Instruct (test revision)"
        }
        & $claim
        $observed.preference = "auto"
        Assert-Rejected $claim "explicitly"
        $observed.preference = "phi_silica"
        $observed.executableSha256 = "0" * 64
        Assert-Rejected $claim "match the candidate binary"
        $framework.Version = [Version]"0.0.0.0"
        Assert-Rejected { Get-WfdiagLoadedRuntime -StoreApplication $app -Process $simulatedProcess } "registered Windows App Runtime"
        $framework.Version = [Version]$runtime.MinVersion
        $other = if ($arch -eq "x64") { "arm64" } else { "x64" }
        Assert-Rejected { Get-WfdiagStoreApplication -Architecture $other } "Expected one registered"
        $package.SignatureKind = "Developer"
        Assert-Rejected { Get-WfdiagStoreApplication } "Store signature"
        $package.SignatureKind = "Store"
        $package.Version = [Version]"0.0.0.0"
        Assert-Rejected { Get-WfdiagStoreApplication } "Expected one registered"
        $package.Version = [Version]"$version.0"
        $header[69] = if ($arch -eq "x64") { 0xaa } else { 0x86 }
        [IO.File]::WriteAllBytes($exe, $header)
        Assert-Rejected { Get-WfdiagStoreApplication } "architectures disagree"
        $manifest.OuterXml.Replace('Name="systemAIModels"', 'Name="other"') |
            Set-Content -LiteralPath $xmlPath -Encoding UTF8
        Assert-Rejected { Get-WfdiagStoreApplication } "capabilities differ"
        $manifest.OuterXml.Replace('Executable="wfdiag.exe"', 'Executable="other.exe"') |
            Set-Content -LiteralPath $xmlPath -Encoding UTF8
        Assert-Rejected { Get-WfdiagStoreApplication } "Installed manifest"
    }
    Write-Output "Store evidence input checks passed on both simulated architectures."
}
finally {
    Remove-Module -ModuleInfo $module
    Remove-Item -LiteralPath $root -Recurse -Force
}
