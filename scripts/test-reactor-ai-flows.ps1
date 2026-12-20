# Reactor validation: full AI flow against a hermetic mock provider.
#
# Starts a local OpenAI-compatible mock (scripts/lib/mock-provider.py),
# points the candidate at it through the validation settings file,
# and validates the REAL client paths end to end:
#   1. streaming chat round-trip (send -> SSE deltas -> complete status)
#   2. mid-stream cancel (Stop generating -> cancelled status)
#   3. exact-ten tool round-trip (mock verifies the closed schema, requests
#      list_remediations, and answers with a known native catalog ID)
#   4. report generation + forced regeneration
#   5. declined disclosure and a fresh summary-only case conversation
#
# Requires a candidate built with --features validation
# (validation builds only; never production artifacts).
#
# Output: JSON evidence under -OutputDirectory. Exit 1 on failure.

param(
    [Parameter(Mandatory = $true)][string]$Executable,
    [string]$OutputDirectory = "validation-reports\ai-flows",
    [ValidateRange(10, 120)][int]$StepWaitSeconds = 45,
    [ValidateRange(0, 65535)][int]$MockProviderPort = 0
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

Import-Module (Join-Path $PSScriptRoot "lib\ReactorUia.psm1") -Force

$resolvedExecutable = (Resolve-Path -LiteralPath $Executable).Path
if (-not (Test-Path -LiteralPath $OutputDirectory)) {
    New-Item -ItemType Directory -Path $OutputDirectory -Force | Out-Null
}
$outputDirectory = (Resolve-Path -LiteralPath $OutputDirectory).Path

$target = Resolve-ReactorTestTarget -Executable $resolvedExecutable

$failures = [System.Collections.Generic.List[string]]::new()
$evidence = [ordered]@{
    executable = $resolvedExecutable
    applicationVersion = $target.Version
    binary = $target.Evidence.binary
    startedAtUtc = [DateTime]::UtcNow.ToString("o")
    suite = "ai-flows"
    mockEndpoint = "http://127.0.0.1:$MockProviderPort"
    startupStage = "prepare"
    startupSeconds = $null
    providerReady = $false
    streamingChat = $null
    cancelCheck = $null
    toolCheck = $null
    reportCheck = $null
    regenerateCheck = $null
    declinedReview = $null
    summaryOnly = $null
    gracefulClose = $null
    crashEvents = @()
    failures = $failures
}

$session = $null
$mock = $null
$mockServerProcessId = $null
$root = $null
$settingsDirectory = Join-Path $env:TEMP ("wfdiag-aiflows-{0}-{1}" -f $PID, [Guid]::NewGuid().ToString("N"))
$settingsPath = Join-Path $settingsDirectory "settings.json"
$mockScript = Join-Path $settingsDirectory "mock-provider.py"
$mockStdout = Join-Path $outputDirectory "mock-provider.stdout.log"
$mockStderr = Join-Path $outputDirectory "mock-provider.stderr.log"
$mockEndpoint = "http://127.0.0.1:$MockProviderPort"

try {
# --- Settings for the test-path candidate --------------------------------
New-Item -ItemType Directory -Path $settingsDirectory -Force | Out-Null
# Bind first, then write isolated settings for the confirmed loopback port.
# A requested fixed port is still supported and must have no other owner.
Copy-Item (Join-Path $PSScriptRoot "lib\mock-provider.py") $mockScript -Force
if ($MockProviderPort -ne 0) {
    $occupiedListeners = @(Get-NetTCPConnection -State Listen -LocalPort $MockProviderPort -ErrorAction SilentlyContinue)
    if ($occupiedListeners.Count -gt 0) {
        throw "Mock provider port $MockProviderPort is already occupied. Select another port."
    }
}
$readyFile = Join-Path $settingsDirectory "mock-provider.ready.json"
$evidence.startupStage = "launch"
$arguments = @("-u", ('"{0}"' -f $mockScript), "--port", $MockProviderPort, "--signal-ready")
$mock = Start-Process -FilePath "python" -ArgumentList $arguments -RedirectStandardOutput $mockStdout -RedirectStandardError $mockStderr -WindowStyle Hidden -PassThru

function Test-MockResponse([string]$Endpoint, [string]$Instance) {
    # Never follow a redirect or take a system proxy to a loopback test.
    $request = [Net.WebRequest]::Create("$Endpoint/v1/models")
    $request.Proxy = $null
    $request.AllowAutoRedirect = $false
    $request.Timeout = 2000
    try {
        $response = $request.GetResponse()
        try {
            return [int]$response.StatusCode -eq 200 -and $response.Headers["X-WFDiag-Instance"] -ceq $Instance
        } finally {
            $response.Dispose()
        }
    } catch [System.Net.WebException] {
        return $false
    }
}

$mockReady = $false
$evidence.startupStage = "bind"
$mockTimer = [Diagnostics.Stopwatch]::StartNew()
do {
    $mock.Refresh()
    if ($mock.HasExited) {
        $stderr = if (Test-Path -LiteralPath $mockStderr) {
            Get-Content -LiteralPath $mockStderr -Raw
        } else { "" }
        throw "Mock provider exited during $($evidence.startupStage) with code $($mock.ExitCode): $stderr"
    }
    Start-Sleep -Milliseconds 150
    if (-not (Test-Path -LiteralPath $readyFile -PathType Leaf)) { continue }
    $mockDescriptor = Get-Content -LiteralPath $readyFile -Raw -Encoding UTF8 | ConvertFrom-Json
    if ($mockDescriptor.port -lt 1 -or $mockDescriptor.port -gt 65535 -or $mockDescriptor.pid -le 0 -or
        $mockDescriptor.instance -cnotmatch '^[0-9a-f]{32}$' -or
        ($MockProviderPort -ne 0 -and $mockDescriptor.port -ne $MockProviderPort)) {
        throw "Invalid loopback fixture identity."
    }
    $MockProviderPort = [int]$mockDescriptor.port
    $mockEndpoint = "http://127.0.0.1:$MockProviderPort"
    $evidence.mockEndpoint = $mockEndpoint
    $evidence.startupStage = "listener"
    $listeners = @(Get-NetTCPConnection -State Listen -LocalAddress 127.0.0.1 -LocalPort $MockProviderPort -ErrorAction SilentlyContinue)
    if ($listeners.Count -ne 1 -or $listeners[0].OwningProcess -ne $mockDescriptor.pid) { continue }
    $evidence.startupStage = "owner"
    $owner = Get-CimInstance Win32_Process -Filter "ProcessId = $($listeners[0].OwningProcess)" -ErrorAction SilentlyContinue
    if ($null -eq $owner -or ([string]$owner.CommandLine).IndexOf($mockScript, [StringComparison]::OrdinalIgnoreCase) -lt 0) {
        continue
    }
    $mockServerProcessId = [int]$listeners[0].OwningProcess
    $evidence.startupStage = "handshake"
    $mockReady = Test-MockResponse $mockEndpoint $mockDescriptor.instance
} while (-not $mockReady -and $mockTimer.Elapsed.TotalSeconds -lt 60)
$evidence.startupSeconds = [math]::Round($mockTimer.Elapsed.TotalSeconds, 1)
if (-not $mockReady) {
    throw "Loopback provider failed at $($evidence.startupStage) after $($evidence.startupSeconds) seconds."
}
$evidence.startupStage = "ready"

# UTF-8 WITHOUT BOM: the settings reader's serde_json rejects a BOM.
[System.IO.File]::WriteAllText($settingsPath,
    (@{
        # The test settings file is isolated, but History is a separate
        # service. Keep this test scan and its provider use local and transient.
        autoSave = $false
        retainHistory = $false
        autoFixSafeIssues = $false
        assistantMayRunSafeFixes = $false
        networkTestsEnabled = $false
        networkGroundingEnabled = $false
        cloudFallbackPolicy = "never"
        aiEnabled = $true
        preferredAIProvider = "custom_openai"
        customEndpoint = $mockEndpoint
        customModel = "mock-model"
        theme = "dark"
        showNotifications = $false
        scanOnStartup = $false
    } | ConvertTo-Json -Depth 3),
    (New-Object System.Text.UTF8Encoding($false)))

$session = Start-ReactorCandidate -Executable $resolvedExecutable -Seconds 10 -Variables @{
    WFDIAG_REACTOR_PAGE = "diagnostics"
    WFDIAG_REACTOR_WIDTH = "1200"
    WFDIAG_REACTOR_HEIGHT = "900"
    WFDIAG_REACTOR_SETTINGS_TEST_PATH = $settingsPath
    WFDIAG_NO_TRAY = "1"
}

function Wait-StatusPrefix {
    param(
        [Parameter(Mandatory = $true)]$Root,
        [Parameter(Mandatory = $true)][datetime]$Deadline,
        [Parameter(Mandatory = $true)][string]$Prefix,
        [string]$RequiredSubstring
    )

    do {
        $elements = Get-ReactorUiaDescendants -Root $Root
        for ($index = 0; $index -lt $elements.Count; $index++) {
            $name = $null
            try { $name = [string]$elements.Item($index).Current.Name } catch { continue }
            if ($name.StartsWith($Prefix, [StringComparison]::Ordinal) -and
                (-not $RequiredSubstring -or
                 $name.IndexOf($RequiredSubstring, [StringComparison]::Ordinal) -ge 0)) {
                return $name
            }
        }
        Start-Sleep -Milliseconds 200
    } while ((Get-Date) -lt $Deadline)

    $requirement = if ($RequiredSubstring) {
        " containing '$RequiredSubstring'"
    } else { "" }
    throw "UI text beginning with '$Prefix'$requirement was not observed in time."
}

# Only the isolated, explicitly selected loopback mock is eligible here.
# A missing provider/model label or review must fail this suite.
function Confirm-MockProviderReview {
    param([Parameter(Mandatory = $true)]$Root)
    if ($mockEndpoint -cne "http://127.0.0.1:$MockProviderPort") {
        throw "Expected the isolated test server."
    }
    if (-not (Test-MockResponse $mockEndpoint $mockDescriptor.instance)) {
        throw "The reviewed loopback provider is no longer the verified fixture."
    }
    $review = Wait-UniqueUiaButton -Root $Root -Deadline (Get-Date).AddSeconds(20) `
        -Name "Send reviewed request"
    $null = Wait-StatusPrefix -Root $Root -Deadline (Get-Date).AddSeconds(10) `
        -Prefix "Custom endpoint" -RequiredSubstring "mock-model"
    Invoke-UiaButtonElement -Element $review.element
}

function Send-ComposerText {
    param(
        [Parameter(Mandatory = $true)]$Root,
        [Parameter(Mandatory = $true)][string]$Value
    )

    Set-UiaTextValue -Root $Root -AutomationName "Chat message" `
        -Value $Value -Deadline (Get-Date).AddSeconds(10)
    $send = Wait-UniqueUiaButton -Root $Root -Deadline (Get-Date).AddSeconds(10) `
        -Name "Send chat message"
    Invoke-UiaButtonElement -Element $send.element
    Confirm-MockProviderReview -Root $root
}

    $process = $session.process
    $process.Refresh()
    Assert-NoWebViewModules -Process $process
    $root = Get-ReactorUiaRoot -Process $process

    # Navigating to AI starts discovery. A page override alone does not.
    $null = Invoke-UiaButtonByName -Root $root -Name "Ask the assistant" -Deadline (Get-Date).AddSeconds(15)
    $null = Wait-StatusPrefix -Root $root -Deadline (Get-Date).AddSeconds(30) `
        -Prefix "AI provider: Custom endpoint" -RequiredSubstring "mock-model"
    $evidence.providerReady = $true

    # --- 1. Streaming chat round-trip ---------------------------------------
    # `hello` is an exact scan-free greeting in the app. Using `hello there`
    # would intentionally launch the prerequisite Quick Scan before chat.
    Send-ComposerText -Root $root -Value "hello"
    $complete = Wait-StatusPrefix -Root $root `
        -Deadline (Get-Date).AddSeconds($StepWaitSeconds) `
        -Prefix "AI response complete"
    $chatPassed = $true
    if ($complete -notlike "*custom*") {
        $failures.Add("Chat completed with unexpected provider attribution: '$complete'.")
        $chatPassed = $false
    }
    try {
        $null = Wait-StatusPrefix -Root $root `
            -Deadline (Get-Date).AddSeconds(10) -Prefix "MOCK_REPLY"
    }
    catch {
        $failures.Add("Streaming answer text was not rendered in the chat area.")
        $chatPassed = $false
    }
    $evidence.streamingChat = if ($chatPassed) { "passed" } else { "failed" }

    # --- 2. Mid-stream cancel ------------------------------------------------
    # Keep this prompt in the app's scan-free `write a ...` class so the
    # cancellation check does not consume the report phase's explicit scan.
    Send-ComposerText -Root $root -Value "Write a slow greeting."
    Start-Sleep -Seconds 3
    $stop = Wait-UniqueUiaButton -Root $root -Deadline (Get-Date).AddSeconds(5) `
        -Name "Stop generating"
    Invoke-UiaButtonElement -Element $stop.element
    $null = Wait-StatusPrefix -Root $root -Deadline (Get-Date).AddSeconds(15) `
        -Prefix "AI response cancelled"
    $evidence.cancelCheck = "passed"

    # --- 3. Tool round-trip ---------------------------------------------------
    # Likewise keep the read-only tool-contract check scan-free. The mock only
    # needs the word `tool`; the report phase validates the real Quick Scan.
    Send-ComposerText -Root $root -Value "Write a tool-contract reply that lists vetted remediations."
    try {
        $null = Wait-StatusPrefix -Root $root `
            -Deadline (Get-Date).AddSeconds($StepWaitSeconds + 15) `
            -Prefix "MOCK_TOOL_REPLY" -RequiredSubstring "open_disk_cleanup"
        $evidence.toolCheck = "passed"
    }
    catch {
        $failures.Add("The exact-ten tool round-trip did not return the native 'open_disk_cleanup' catalog ID.")
        $evidence.toolCheck = "failed"
    }

    # --- 4. Report generation + forced regeneration ----------------------------
    $diagnosticsPage = Wait-UniqueUiaButton -Root $root `
        -Deadline (Get-Date).AddSeconds(10) -Name "PC health"
    Invoke-UiaButtonElement -Element $diagnosticsPage.element
    $scan = Wait-UniqueUiaButton -Root $root -Deadline (Get-Date).AddSeconds(10) `
        -Name "Check my PC"
    Invoke-UiaButtonElement -Element $scan.element
    $null = Wait-StatusPrefix -Root $root -Deadline (Get-Date).AddSeconds(180) `
        -Prefix "Quick Scan complete"

    $aiPage = Wait-UniqueUiaButton -Root $root -Deadline (Get-Date).AddSeconds(10) `
        -Name "Ask the assistant"
    Invoke-UiaButtonElement -Element $aiPage.element
    $reportTab = Wait-UniqueUiaButton -Root $root -Deadline (Get-Date).AddSeconds(10) `
        -Name "Scan Report"
    Invoke-UiaButtonElement -Element $reportTab.element
    Start-Sleep -Milliseconds 500
    $generate = Wait-UniqueUiaButton -Root $root -Deadline (Get-Date).AddSeconds(10) `
        -Name "Generate report"
    Invoke-UiaButtonElement -Element $generate.element
    Confirm-MockProviderReview -Root $root
    $ready = Wait-StatusPrefix -Root $root -Deadline (Get-Date).AddSeconds($StepWaitSeconds + 30) `
        -Prefix "AI report ready"
    if ($ready -like "*cached*") {
        $failures.Add("First report generation unexpectedly hit the cache.")
    }
    $reportBody = $null
    try {
        $reportBody = Wait-StatusPrefix -Root $root -Deadline (Get-Date).AddSeconds(10) `
            -Prefix "MOCK_REPORT: Scan data: " -RequiredSubstring " end"
        if ($reportBody -cnotmatch '^MOCK_REPORT: Scan data: [0-9a-f]{64} end\s*$') {
            throw "Incomplete mock report fingerprint."
        }
        $evidence.reportCheck = "passed"
    }
    catch {
        $failures.Add("The streamed report reached a ready status without rendering its mock-provider body.")
        $evidence.reportCheck = "failed"
    }

    $postsBeforeRegenerate = @(Select-String -LiteralPath $mockStdout `
        -Pattern '^POST /v1/chat/completions ' -ErrorAction SilentlyContinue).Count
    $regenerate = Wait-UniqueUiaButton -Root $root -Deadline (Get-Date).AddSeconds(10) `
        -Name "Regenerate report"
    Invoke-UiaButtonElement -Element $regenerate.element
    Confirm-MockProviderReview -Root $root
    # Do not let the previous ready status and report body satisfy this step.
    # Observing the new preparing state proves the click was consumed; the POST
    # count below proves force-refresh crossed the provider boundary.
    $null = Wait-StatusPrefix -Root $root -Deadline (Get-Date).AddSeconds(10) `
        -Prefix "Generating AI report"
    $regenerated = Wait-StatusPrefix -Root $root `
        -Deadline (Get-Date).AddSeconds($StepWaitSeconds) `
        -Prefix "AI report ready"
    if ($regenerated -like "*cached*") {
        $failures.Add("Regenerate unexpectedly reused the cache instead of forcing a fresh report.")
    }
    $postsAfterRegenerate = @(Select-String -LiteralPath $mockStdout `
        -Pattern '^POST /v1/chat/completions ' -ErrorAction SilentlyContinue).Count
    if ($postsAfterRegenerate -le $postsBeforeRegenerate) {
        $failures.Add("Regenerate reached a ready status without making a fresh provider request.")
    }
    try {
        $regeneratedBody = Wait-StatusPrefix -Root $root -Deadline (Get-Date).AddSeconds(10) `
            -Prefix "MOCK_REPORT: Scan data: " -RequiredSubstring " end"
        if ($null -eq $reportBody -or $regeneratedBody -cne $reportBody) {
            throw "regenerated report body differed from the first deterministic report body"
        }
        $evidence.regenerateCheck = "passed"
    }
    catch {
        $failures.Add("Forced regeneration did not preserve the complete deterministic report body: $($_.Exception.Message)")
        $evidence.regenerateCheck = "failed"
    }

    # A cancelled case review must leave the mock request count unchanged.
    $null = Invoke-UiaButtonByName -Root $root -Name "PC health" -Deadline (Get-Date).AddSeconds(15)
    Expand-ReactorSection $root "Scan details"
    $assessment = Wait-UniqueUiaButton -Root $root -Name "Assessment details" -AllowOffscreen -Deadline (Get-Date).AddSeconds(15)
    Invoke-UiaButtonElement -Element $assessment.element
    $explain = Wait-UniqueUiaButton -Root $root -Name "Explain simply" -AllowOffscreen -Deadline (Get-Date).AddSeconds(10)
    Invoke-UiaButtonElement -Element $explain.element
    $null = Wait-StatusPrefix -Root $root -Deadline (Get-Date).AddSeconds(15) -Prefix "Built-in explanation"
    $reviewQuestion = Wait-UniqueUiaButton -Root $root -Name "Review AI question" -AllowOffscreen -Deadline (Get-Date).AddSeconds(10)
    $posts = @(Select-String -LiteralPath $mockStdout -Pattern '^POST /v1/chat/completions ').Count
    if ($posts -ne $postsAfterRegenerate) { throw "The built-in explanation sent a provider request." }
    Invoke-UiaButtonElement -Element $reviewQuestion.element
    $null = Wait-StatusPrefix -Root $root -Deadline (Get-Date).AddSeconds(15) -Prefix "Custom server on this PC"
    $null = Wait-StatusPrefix -Root $root -Deadline (Get-Date).AddSeconds(15) -Prefix "Explain in everyday language"
    $null = Invoke-UiaButtonByName -Root $root -Name "Cancel AI request" -Deadline (Get-Date).AddSeconds(10)
    $back = Wait-UniqueUiaButton -Root $root -Name "Back to PC health" -AllowOffscreen -Deadline (Get-Date).AddSeconds(10)
    Invoke-UiaButtonElement -Element $back.element
    Expand-ReactorSection $root "Checks and session tools"
    $investigate = Wait-UniqueUiaButton -Root $root -Name "Ask the assistant about this" -AllowOffscreen -Deadline (Get-Date).AddSeconds(10)
    Invoke-UiaButtonElement -Element $investigate.element
    $null = Wait-StatusPrefix -Root $root -Deadline (Get-Date).AddSeconds(15) -Prefix "Investigate this Windows problem"
    $posts = @(Select-String -LiteralPath $mockStdout -Pattern '^POST /v1/chat/completions ').Count
    if ($posts -ne $postsAfterRegenerate) { throw "Reviewed data reached the provider before user approval." }
    $evidence.declinedReview = "passed"
    Confirm-MockProviderReview -Root $root
    $null = Wait-StatusPrefix -Root $root -Deadline (Get-Date).AddSeconds($StepWaitSeconds) -Prefix "MOCK_SUMMARY_ONLY"
    $evidence.summaryOnly = "passed"
}
catch {
    # The UI tree can contain actual machine and scan data. Keep only the
    # failed assertion and its location in the workflow artifact.
    $evidence.failedAtLine = $_.InvocationInfo.ScriptLineNumber
    $failures.Add($_.Exception.Message)
}
finally {
    try {
        if ($null -eq $session) {
            throw "Candidate did not start; graceful-close validation was unavailable."
        }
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
        $failures.Add("Candidate cleanup failed: $($_.Exception.Message)")
    }
    try {
        if ($null -ne $mockServerProcessId) {
            $owner = Get-CimInstance Win32_Process -Filter "ProcessId = $mockServerProcessId" -ErrorAction SilentlyContinue
            if ($null -ne $owner -and ([string]$owner.CommandLine).IndexOf($mockScript, [StringComparison]::OrdinalIgnoreCase) -ge 0) {
                Stop-Process -Id $mockServerProcessId -Force -ErrorAction SilentlyContinue
            }
        }
        if ($null -ne $mock -and -not $mock.HasExited) {
            Stop-Process -Id $mock.Id -Force -ErrorAction SilentlyContinue
        }
    }
    catch {
    }
    Remove-Item -LiteralPath $settingsDirectory -Recurse -Force -ErrorAction SilentlyContinue
}

$evidence.completedAtUtc = [DateTime]::UtcNow.ToString("o")
$stamp = Get-Date -Format "yyyyMMdd-HHmmss"
$evidencePath = Join-Path $outputDirectory "ai-flows-$stamp.json"
Write-JsonFile -Value $evidence -Path $evidencePath
Write-Host "Evidence: $evidencePath"

if ($failures.Count -gt 0) {
    foreach ($failure in $failures) {
        Write-Host "FAIL: $failure"
    }
    exit 1
}
Write-Host "AI flows validation passed."
exit 0
