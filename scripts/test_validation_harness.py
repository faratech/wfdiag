"""Regression tests for the Reactor PowerShell validation orchestrators.

These are intentionally host-independent contract checks.  The UIA scripts
still receive a real Windows parser/run in the live validation lane, while
these tests catch argument-routing and destructive-default regressions on any
development host.
"""

from __future__ import annotations

import hashlib
import importlib.util
import re
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).parent


def _source(name: str) -> str:
    return (SCRIPTS / name).read_text(encoding="utf-8")


class ValidationHarnessContractTest(unittest.TestCase):
    def test_reference_comparisons_follow_the_release_inputs(self):
        for script in ("capture-store-baselines.ps1", "capture-reactor-baselines.ps1",
                       "test-reactor-about-parity.ps1", "test-reactor-process-refresh-parity.ps1",
                       "validate-reactor.ps1"):
            with self.subTest(script=script):
                self.assertNotIn("2.5.8", _source(script))
        for script in ("capture-store-baselines.ps1", "test-reactor-about-parity.ps1"):
            self.assertIn("Get-WfdiagStoreApplication", _source(script))
        self.assertIn("Get-WfdiagVersion", _source("capture-reactor-baselines.ps1"))
        refresh = _source("test-reactor-process-refresh-parity.ps1")
        self.assertIn("$reference.sha256", refresh)
        self.assertIn("currentReference = $currentReference", refresh)
        self.assertNotIn('NotePropertyName status', refresh)

    def test_store_flows_resolve_the_package_without_the_validation_probe(self):
        for suite in ("live-system", "chat", "report", "remediation"):
            with self.subTest(suite=suite):
                script = _source(f"test-reactor-{suite}.ps1")
                self.assertIn('ParameterSetName = "Store"', script)
                self.assertIn("Resolve-ReactorTestTarget -Executable $Executable -Store:$Store", script)
                self.assertIn("Start-ReactorTestTarget -Target $target", script)
                self.assertNotIn("--wfdiag-version-probe", script)
        helpers = _source("lib/ReactorUia.psm1")
        self.assertIn("shell:AppsFolder", helpers)
        self.assertIn("Get-WfdiagLoadedRuntime", helpers)
        self.assertIn("Get-WfdiagStoreApplication", helpers)
        self.assertIn("$_.Path -ieq $app.ExecutablePath", helpers)
        self.assertIn("$_.StartTime -ge $started", helpers)
        runner = _source("validate-reactor.ps1")
        self.assertIn('$targetArguments = @("-Store")', runner)
        self.assertIn('$flows = @("chat", "report", "remediation")', runner)
        self.assertIn("$observed.binary.executableSha256", runner)
        self.assertIn("$observed.loadedRuntime", runner)

    def test_system_view_checks_the_current_machine_card_and_separate_footer_controls(self):
        live = _source("test-reactor-live-system.ps1")
        self.assertIn("GetPhysicalName(5,", live)
        self.assertLess(live.index("-ResizeOnly"), live.index("$machineElement ="))
        self.assertIn("$name -ceq $expectedMachineAutomationName", live)
        self.assertIn("$expectedComputerName, $detail, $expectedPrivilege, $stampLabel", live)
        self.assertIn("$privilegeBounds.Right -gt $versionBounds.Left", live)
        self.assertNotIn("$footerPattern", live)
        self.assertIn('-Name "Open Settings"', _source("capture-store-baselines.ps1"))

    def test_roadmap_suites_use_local_evidence_and_never_confirm_external_effects(self):
        for name in ("roadmap", "ai-flows", "remediation"):
            script = _source(f"test-reactor-{name}.ps1")
            for key in ("autoSave", "retainHistory", "networkTestsEnabled", "autoFixSafeIssues"):
                self.assertIn(f"{key} = $false", script)
        guided = _source("test-reactor-roadmap.ps1")
        for command in ("Cancel AI request", "Cancel report", "Discard recording", "Check everything"):
            self.assertIn(command, guided)
        for command in ("Confirm Ollama setup", "Send reviewed request", "Run repair once"):
            self.assertNotIn(command, guided)
        ai = _source("test-reactor-ai-flows.ps1")
        self.assertIn('$mockEndpoint -cne "http://127.0.0.1:$MockProviderPort"', ai)
        self.assertIn("MOCK_SUMMARY_ONLY", ai)
        self.assertIn('declinedReview = "passed"', ai)

    def test_accessibility_review_is_isolated_and_declines_outbound_choices(self):
        source = _source("test-reactor-roadmap.ps1")
        for required in [
            'WFDIAG_REACTOR_LIVE_TEST_FIXTURE = "access-review"',
            'Invoke-RoadmapButton "Inspect $dot DISM Deep Health Scan"',
            'Find-RoadmapButton "Retry diagnostic DISM Deep Health Scan"',
            'Assert-RoadmapButtonFocus "Cancel"', 'Set-RoadmapButtonFocus "Cancel report"',
            'Set-RoadmapButtonFocus "Stay offline"', 'Set-RoadmapButtonFocus "Stop scan"',
            'Set-RoadmapButtonFocus "Cancel AI request"', 'Invoke-RoadmapButton "Verify saved scans"',
            'Wait-RoadmapText "Local model server on this PC"', 'Wait-RoadmapText "Ollama $dot"',
            'Get-FileHash -LiteralPath $bad', 'Get-FileHash -LiteralPath $good',
            '@("Internet or Wi-Fi","Audio or Bluetooth")',
        ]:
            self.assertIn(required, source)
        for action in ["Clear everything", "Test connection once", "Run with one connection test", "Copy and open forum"]:
            self.assertNotIn(f'Invoke-RoadmapButton "{action}"', source)

    def test_local_finder_and_explanation_have_real_desktop_checks(self):
        guide = _source("test-reactor-roadmap.ps1")
        for label in ("Find a symptom", "Search tools", "Clear symptom search",
                      "Built-in explanation", "Back to PC health", "YOUR ASSESSMENT"):
            self.assertIn(label, guide)
        mock = _source("test-reactor-ai-flows.ps1")
        self.assertLess(mock.index("The built-in explanation sent a provider request."),
                        mock.index("Invoke-UiaButtonElement -Element $reviewQuestion.element"))
        self.assertIn("Custom server on this PC", mock)

    def test_recorder_links_are_checked_for_visible_focus_without_starting_probes(self):
        guided = _source("test-reactor-roadmap.ps1")
        for label in (
            'Assert-RoadmapButtonFocus "Record locally"',
            'Assert-RoadmapButtonFocus "Record a slowdown"',
            'Assert-RoadmapButtonFocus "Crashes or freezing"',
            'Assert-RoadmapButtonFocus "Back to app assessment"',
            'Invoke-RoadmapButton "Back to app assessment"',
            'Invoke-RoadmapButton "Back to PC health"',
        ):
            self.assertIn(label, guided)
        check = guided.split("function Assert-RoadmapButtonFocus", 1)[1].split("function ", 1)[0]
        self.assertIn("$state.IsEnabled -and -not $state.IsOffscreen -and $state.HasKeyboardFocus", check)
        self.assertIn("Wait-UniqueUiaButton -Root $root -Deadline $until -Name $Label", check)
        self.assertNotIn("-AllowOffscreen", check)
        self.assertNotIn("Find-RoadmapButton $Label", check)
        self.assertNotIn("ScrollIntoView(", check)
        self.assertNotIn(".SetFocus(", check)
        self.assertLess(guided.index('Assert-RoadmapButtonFocus "Record a slowdown"'),
                        guided.index("$back.SetFocus()"))
        self.assertNotIn('Invoke-RoadmapButton "Allow for this recording"', guided)

    def test_export_validation_checks_each_visible_value_and_native_extension(self):
        actions = _source("test-reactor-action-regressions.ps1")
        self.assertIn('value = "pdf"; expected = "HTML (print or save as PDF)"; suffix = "html"', actions)
        self.assertIn('name = "unsupported"; value = "unsupported"; expected = "Text"; suffix = "txt"', actions)
        self.assertIn("-RequiredProcessId $session.process.Id -OwnerRoot $root", actions)
        self.assertIn("verifiedExtension = $case.suffix", actions)
        self.assertNotIn("$caseEvidence.textEvidence", actions)

    def test_remediation_smoke_test_cancels_only_the_initial_review(self):
        script = _source("test-reactor-remediation.ps1")
        self.assertIn("reviewDismissed = $true", script)
        self.assertIn('repairConfirmation = "Not exercised.', script)
        self.assertNotIn("repairDialogAppeared = $true", script)
        self.assertIn("Invoke-UiaButtonElement -Element $cancelButton.element", script)

    def test_x64_scan_timeout_is_only_routed_to_scan_suites(self):
        source = _source("test-reactor-x64.ps1")
        self.assertIn('@("report", "remediation") -contains $suite', source)
        self.assertNotIn('if ($suite -ne "live-system")', source)

    def test_all_expands_to_every_cutover_suite(self):
        source = _source("validate-reactor.ps1")
        expansion = re.search(
            r'if \(\$Suite -contains "all"\) \{\s*\$Suite = @\((.*?)\)\s*\}',
            source,
            flags=re.DOTALL,
        )
        self.assertIsNotNone(expansion)
        values = set(re.findall(r'"([a-z0-9-]+)"', expansion.group(1)))
        self.assertEqual(
            values,
            {
                "startup",
                "live-system",
                "about",
                "flows",
                "roadmap",
                "readouts",
                "visual",
                "x64",
                "readiness",
                "gates",
            },
        )

    def test_readout_validation_requires_both_live_and_recording_only_evidence(self):
        runner = _source("validate-reactor.ps1")
        checks = _source("test-reactor-readouts.ps1")
        validator = _source("lib/ReactorEvidence.psm1")
        workflow = (SCRIPTS.parent / ".github/workflows/reactor-validation.yml").read_text()
        self.assertIn('if ($Suite -contains "readouts")', runner)
        self.assertIn("Assert-WfdiagReadoutEvidence -Path $path", runner)
        self.assertIn("steps.readouts.outcome", workflow)
        self.assertIn("readouts = $env:READOUTS", workflow)
        self.assertIn("-Suite readouts -Executable", workflow)
        for scenario in ("clear", "low", "timeout", "risk", "denied", "replaced",
                         "otherlow", "unchanged", "replay", "local", "live"):
            self.assertIn(f'"{scenario}"', validator)
            self.assertIn(f"'{scenario}'", checks)
        self.assertIn("RangeValuePattern", checks)
        self.assertIn("Invoke-ReadoutButton 'Record simulated action'", checks)
        self.assertNotIn("Invoke-ReadoutButton 'Run repair once'", checks)
        self.assertNotIn("Invoke-ReadoutButton 'Run once'", checks)
        self.assertNotIn("SendKeys", checks)
        self.assertIn("FocusedElement.Current.ProcessId -ne $session.process.Id", checks)

    def test_performance_samples_require_both_activation_and_window_state(self):
        script = _source("test-reactor-performance.ps1")
        loop = script[script.index("for ($index = 0;"):script.index("$samples.Add(")]
        self.assertIn("[WfdiagPerfWindow]::GetForegroundWindow() -eq $window", loop)
        self.assertIn("[WfdiagPerfWindow]::IsIconic($window)", loop)
        self.assertIn("$phase -eq 'foreground' -and -not $foreground", loop)
        self.assertIn("$minimized -ne ($phase -eq 'minimized')", loop)
        self.assertNotIn("SetForegroundWindow", loop)
        self.assertNotIn("SendKeys", script)

    def test_guided_layouts_are_checked_and_required_by_the_hosted_summary(self):
        runner = _source("validate-reactor.ps1")
        helpers = _source("lib/ReactorEvidence.psm1")
        workflow = (SCRIPTS.parent / ".github/workflows/reactor-validation.yml").read_text()
        self.assertIn('if ($Suite -contains "roadmap")', runner)
        self.assertIn('Assert-WfdiagRoadmapEvidence -Path $path', runner)
        self.assertIn('$summary.failures.Add("$name failed.', runner)
        self.assertIn('width = 1360; height = 950; allProfiles = $true', helpers)
        self.assertIn('width = 780; height = 720; allProfiles = $false', helpers)
        self.assertIn("id: roadmap", workflow)
        self.assertIn("-Suite roadmap -Executable", workflow)
        self.assertIn("steps.roadmap.outcome", workflow)
        self.assertIn("roadmap = $env:ROADMAP", workflow)
        self.assertIn('$selected -and $check.Value -ne "success"', workflow)
        keyboard = _source("test-reactor-ui-regressions.ps1")
        self.assertIn('keyboardValidation = "unverified"', keyboard)
        self.assertLess(keyboard.index("[WfdiagInputOwner]::ForegroundProcess()"),
                        keyboard.index("[Windows.Forms.SendKeys]::SendWait("))
        self.assertIn('$focused.Current.ProcessId -ne $Process.Id', keyboard)

    def test_roadmap_allows_the_slowest_collector_to_finish(self):
        deadlines = (SCRIPTS.parent / "crates/wfdiag-native-diagnostics/src/deadlines.rs").read_text()
        scan = _source("test-reactor-roadmap.ps1")
        slowest = max(int(seconds) for seconds in re.findall(r'\("[a-z_]+", (\d+)\)', deadlines))
        full = re.search(r'if \(\$ChoiceName -eq "Check everything"\) \{ (\d+) \}', scan)
        meter = (SCRIPTS.parent / "crates/wfdiag-native-core/src/security/image_scan.rs").read_text()
        minutes = int(re.search(r"IMAGE_SCAN_LIMIT: Duration = Duration::from_mins\((\d+)\)", meter).group(1))
        slack = int(re.search(r"IMAGE_SCAN_LIMIT\.as_secs\(\) \+ (\d+)", deadlines).group(1))
        self.assertGreater(int(full.group(1)), minutes * 60 + slack)
        self.assertGreater(int(full.group(1)), slowest)
        self.assertIn('Find-RoadmapButton "Recheck" 10', scan)
        self.assertIn('Wait-RoadmapAssessment $label', scan)
        self.assertIn('$report.profileRuns', _source("lib/ReactorEvidence.psm1"))

    def test_visual_validation_uses_only_report_local_manifest(self):
        source = _source("validate-reactor.ps1")
        self.assertIn(
            '$visualManifest = Join-Path $reportDirectory "visual-variants.json"',
            source,
        )
        self.assertEqual(source.count("-VariantsJson $visualManifest"), 2)
        self.assertRegex(
            source,
            r'Invoke-ReactorPython\s+-Script\s+\(Join-Path \$PSScriptRoot "check-variants\.py"\)'
            r'\s*`?\s*-ScriptArguments\s+@\("--manifest",\s*\$visualManifest,\s*"--json"\)',
        )
        self.assertIn("& $python.Source $Script @ScriptArguments", source)

    def test_capture_records_candidate_dpi_and_scopes_images_to_the_window(self):
        source = _source("capture-reactor-variants.ps1")
        self.assertIn("GetDpiForWindow($session.process.MainWindowHandle)", source)
        self.assertRegex(source, r"if \(\$dpi -eq 0\) \{ throw")
        self.assertIn("scale = $dpi / 96.0", source)
        self.assertLess(source.index("-ResizeOnly"), source.index("$observed = Wait-VariantState"))
        self.assertIn("$image.Width -ne", source)
        self.assertIn("$dpi -ne $ExpectedDpi", source)
        self.assertIn("$motionReduced = -not (Get-ClientAreaAnimation)", source)
        self.assertIn("[Windows.Forms.SystemInformation]::HighContrast", source)
        self.assertIn('if ($highContrast) { $captureName += "-high-contrast" }', source)
        self.assertIn("-WindowOnly", source)
        capture = _source("capture-window.ps1")
        self.assertRegex(capture, r"if \(-not \$captured\) \{\s*if \(\$WindowOnly\) \{\s*throw")

    def test_reduced_motion_snapshots_and_always_restores(self):
        source = _source("capture-reactor-variants.ps1")
        self.assertIn("IntPtr pvParam", source)
        self.assertIn(
            "$value = if ($Enabled) { [IntPtr]1 } else { [IntPtr]0 }",
            source,
        )
        self.assertIn("$originalMotionValue = Get-ClientAreaAnimation", source)
        self.assertIn("$motionMutationAttempted = $true", source)
        self.assertIn("$SPIF_UPDATEINIFILE -bor $SPIF_SENDCHANGE", source)
        self.assertRegex(
            source,
            r"finally \{\s*if \(\$motionSnapshotTaken -and "
            r"\$motionMutationAttempted\) \{\s*"
            r"Set-ClientAreaAnimation -Enabled \$originalMotionValue",
        )

    def test_absolute_evidence_paths_are_supported(self):
        for name in (
            "capture-reactor-variants.ps1",
            "test-reactor-process-refresh-parity.ps1",
        ):
            with self.subTest(script=name):
                source = _source(name)
                self.assertIn("[IO.Path]::IsPathRooted($Path)", source)
                self.assertIn("Get-AbsolutePath -Path $VariantsJson", source)

    def test_all_tools_input_paths_cannot_send_action_commands(self):
        # The renderer is Windows-only. Keep its boundary under test in the
        # portable lane as well as exercising the typed directory in Rust.
        app = SCRIPTS.parent / "apps" / "wfdiag" / "src"
        directory = app / "dialogs" / "palette"
        source = "\n".join(path.read_text(encoding="utf-8") for path in sorted(directory.glob("*.rs")))
        for action in ("AppCommand::", ".dispatch(", "begin_diagnostic_scan(", "begin_targeted_checks(",
                       "request_export_to_file(", "request_diagnostic_cancel(", "persist_shell_settings(",
                       "Ui::Submit", "SettingsMsg::ChatGptUsage", "ReviewAiRequest"):
            self.assertNotIn(action, source)
        lifecycle = (app / "app" / "orchestration" / "lifecycle.rs").read_text(encoding="utf-8")
        keyboard = lifecycle.split("GlobalShortcutCommand::PaletteExecute =>", 1)[1].split(
            "GlobalShortcutCommand::PaletteClose", 1)[0]
        self.assertIn("self.select_tool(&row.choice, context)", keyboard)
        self.assertIn("self.select_tool(&choice, context)", source)
        self.assertIn("target.unavailable(self.tool_availability())", source)
        self.assertIn("self.begin_diagnostic_scan(ScanKind::Quick)", lifecycle)
        self.assertIn("self.begin_diagnostic_scan(ScanKind::Full)", lifecycle)

    def test_all_tools_discloses_each_group_and_requires_an_explicit_save(self):
        palette = _source("test-reactor-ui-regressions.ps1")
        for group in ("check", "fix", "explore", "activity", "review", "settings"):
            self.assertIn(f'palette-item-group-{group}', palette)
        self.assertIn("palette-item-slowdown", palette)
        self.assertIn("postArrowFocus", palette)
        actions = _source("test-reactor-action-regressions.ps1")
        start = actions.index('-AutomationName "Search tools"')
        stage = actions.index('-Name "Share report"', start)
        self.assertLess(stage, actions.index('Invoke-UiaButtonElement -Element $save.element', stage))
        self.assertIn("before the explicit save action", actions)
        for name in ("ai-flows", "readouts", "remediation", "roadmap"):
            self.assertIn('Expand-ReactorSection $root "Scan details"', _source(f"test-reactor-{name}.ps1"))
        self.assertIn('Expand-ReactorSection $root "Checks and session tools"', _source("test-reactor-roadmap.ps1"))

    def test_simplified_navigation_uses_the_actual_paths_without_skipping_review(self):
        roadmap = _source("test-reactor-roadmap.ps1")
        self.assertIn('Invoke-RoadmapButton "Troubleshoot"', roadmap)
        self.assertIn('Invoke-RoadmapButton "All problems"', roadmap)
        self.assertIn('Invoke-RoadmapButton "Scan options"', roadmap)
        self.assertIn('Invoke-RoadmapButton "Assessment details"', roadmap)
        self.assertIn('Expand-ReactorSection $root "History tools"', roadmap)
        self.assertIn('Expand-ReactorSection $root "Session options"', roadmap)
        self.assertIn('Invoke-ReactorMenuChoice $root "Share to WindowsForum"', roadmap)
        self.assertIn('Invoke-RoadmapButton "Cancel report"', roadmap)
        self.assertIn('Save this scan to History', roadmap)
        self.assertIn('Private scan unexpectedly selected', roadmap)
        self.assertIn('Saving is still enabled for this private scan', roadmap)
        self.assertIn('The private scan or its recheck was saved', roadmap)
        self.assertIn('The report leaked an excluded section or local note', roadmap)
        self.assertIn('Invoke-RoadmapButton "Cancel review"', roadmap)
        readouts = _source("test-reactor-readouts.ps1")
        for group in ["More graph options", "View included and skipped checks"]:
            self.assertIn(f"Expand-ReactorSection $root '{group}'", readouts)
        # The live disk graph is shown open on the Storage page.
        self.assertNotIn("Expand-ReactorSection $root 'Live disk activity'", readouts)
        self.assertIn("Invoke-ReadoutButton 'Return to live'", readouts)
        helpers = _source("lib/ReactorUia.psm1")
        section = helpers.split("function Expand-ReactorSection", 1)[1].split("Export-ModuleMember", 1)[0]
        self.assertEqual(section.count("Current.ProcessId -eq $Root.Current.ProcessId"), 2)
        self.assertIn("$controls.Count -eq 1", section)
        self.assertIn("$items.Count -eq 1", section)

    def test_ai_flow_uses_the_wire_exact_provider_key_and_scan_free_prompts(self):
        source = _source("test-reactor-ai-flows.ps1")
        self.assertIn('WFDIAG_REACTOR_PAGE = "diagnostics"', source)
        self.assertIn('-Name "Ask the assistant"', source)
        self.assertIn('-Name "PC health"', source)
        self.assertIn('-Name "Check my PC"', source)
        self.assertIn('-Name "Assessment details"', source)
        self.assertNotIn('-Name "AI Analysis"', source)
        self.assertIn('-Prefix "AI provider: Custom endpoint" -RequiredSubstring "mock-model"', source)
        self.assertIn('-Prefix "Generating AI report"', source)
        self.assertIn("autoSave = $false", source)
        self.assertIn("networkTestsEnabled = $false", source)
        self.assertNotIn("lastUiText", source)
        self.assertIn('preferredAIProvider = "custom_openai"', source)
        self.assertNotIn('preferredAiProvider = "custom_openai"', source)
        self.assertIn('-Value "hello"', source)
        self.assertNotIn('-Value "hello there"', source)
        self.assertIn('-Value "Write a slow greeting."', source)
        self.assertIn(
            '-Value "Write a tool-contract reply that lists vetted remediations."',
            source,
        )

    def test_report_mock_does_not_echo_scan_data_or_treat_it_as_a_command(self):
        spec = importlib.util.spec_from_file_location("mock_provider", SCRIPTS / "lib/mock-provider.py")
        mock = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(mock)
        contents = "Slow startup, tool results, computer TEST-PRIVATE"
        reply = mock.report_reply("Scan data:\n\n" + contents)
        self.assertEqual(reply, f"MOCK_REPORT: Scan data: {hashlib.sha256(contents.encode()).hexdigest()} end")
        self.assertNotIn("TEST-PRIVATE", reply)
        self.assertNotEqual(reply, mock.report_reply("Scan data:\n\nother"))
        self.assertIn("ERROR", mock.report_reply("Scan data:\n\n  "))
        self.assertIsNone(mock.report_reply("Write a slow greeting."))

    def test_action_regression_gate_is_isolated_closed_and_non_destructive(self):
        source = _source("test-reactor-action-regressions.ps1")
        self.assertIn("$probe.settings_test_path -ne $true", source)
        self.assertIn(
            'WFDIAG_REACTOR_VISUAL_STATE = "remediation-partial"', source
        )
        self.assertIn(
            'WFDIAG_REACTOR_LIVE_TEST_FIXTURE = "export-fallback"', source
        )
        self.assertIn(
            'WFDIAG_REACTOR_LIVE_TEST_FIXTURE = "device-manager"', source
        )
        self.assertIn("GUID-scoped temporary files", source)
        self.assertIn("Close-ExactTopLevelWindow", source)
        self.assertIn("-IncludeAdminRelaunch", source)
        self.assertIn("never drives the secure desktop", source)
        self.assertNotRegex(source, r"Stop-Process[^\n]+\$deviceWindow")
        self.assertNotRegex(source, r"Stop-Process[^\n]+\$elevatedChild")


if __name__ == "__main__":
    unittest.main()
