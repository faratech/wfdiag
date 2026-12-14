# Design QA — native Reactor

## Authority and method

For release approval, use the Store-signed package matching `version.json`.
The 18 historical references from 2.5.8 have their original provenance and
checksums in [the manifest](../../reactor-baselines/manifest.json).
[Fixture comparisons](../../reactor-baselines/README.md) are useful for
reproducing a UI change. They cannot establish a Store or live-device result.

`apps/wfdiag` is a manually composed native WinUI 3 shell through Windows Reactor at the pinned
`windows-rs` revision. It does not host WebView2, HTML, CSS, JavaScript, the React bundle, or a
web/native UI bridge.

For each architecture, capture the self-contained validation build with
`scripts/capture-window.ps1`. That helper enters a per-monitor-v2 DPI context, sizes the DWM-visible
frame to the requested logical viewport, captures the native window, and density-normalizes only
when necessary. Every review puts the Store image on the left and the native image on the right in
one combined input; screenshots viewed independently are not treated as QA.

## Historical paired evidence

The original ARM64 validation host held matching-viewport native captures and source-left/native-right pairs
for all 18 Store 2.5.8 states under `captures-2.5.8/final`. The complete contact sheet is
`captures-2.5.8/final/all-18-comparisons-contact.png`. The primary-state paths retained below are:

| State | Viewport | Native capture | Combined review |
| --- | --- | --- | --- |
| Diagnostics empty | 1440×1000 | `captures-2.5.8/diagnostics-empty-desktop-dark-reactor-current.png` | `captures-2.5.8/diagnostics-empty-desktop-dark-comparison-current.png` |
| Diagnostics live system (native ARM64) | 1440×1000 | `captures-2.5.8/live-system-validation/diagnostics-live-system-20260830-114311.png` | `captures-2.5.8/live-system-validation/diagnostics-empty-desktop-dark-live-system-store-left-reactor-right.png` |
| Diagnostics populated | 1440×900 | `captures-2.5.8/diagnostics-populated-desktop-dark-reactor-current.png` | `captures-2.5.8/diagnostics-populated-desktop-dark-comparison-current.png` |
| Live Monitor populated | 1440×900 | `captures-2.5.8/monitor-populated-desktop-dark-reactor-current.png` | `captures-2.5.8/monitor-populated-desktop-dark-comparison-current.png` |
| Processes populated | 1440×900 | `captures-2.5.8/live-process-validation/deterministic-processes-populated-1440x900.png` | `captures-2.5.8/live-process-validation/processes-populated-store-left-reactor-right.png` |
| AI empty | 1440×1000 | `captures-2.5.8/ai-empty-desktop-dark-reactor-current.png` | `captures-2.5.8/ai-empty-desktop-dark-comparison-current.png` |
| Issues empty | 1440×1000 | `captures-2.5.8/issues-empty-desktop-dark-reactor-current.png` | `captures-2.5.8/issues-empty-desktop-dark-comparison-current.png` |
| Issues populated | 1440×900 | `captures-2.5.8/issues-populated-desktop-dark-reactor-current.png` | `captures-2.5.8/issues-populated-desktop-dark-comparison-current.png` |
| History comparison | 1440×900 | `captures-2.5.8/history-comparison-desktop-dark-reactor-current.png` | `captures-2.5.8/history-comparison-desktop-dark-comparison-current.png` |
| Settings top | 1440×900 | `captures-2.5.8/settings-top-desktop-dark-reactor-current.png` | `captures-2.5.8/settings-top-desktop-dark-comparison-current.png` |

The exact Store wallpaper treatment uses CSS blur, saturation, scaling, dimming, and per-element
backdrop blur. Reactor does not expose the same per-element backdrop surface at the pinned
revision. The native shell therefore embeds deterministic derivatives of the protected light and
OLED wallpaper assets behind native tint and borders. The current dark derivative was aligned by
cross-correlation; in control-free regions its normalized correlation with the Store capture is
about 0.996 and its mean absolute RGB error is below one channel value.

## What now matches closely

- The 230 px information architecture, title area, six destinations, Tools section, Settings,
  About, Collapse, machine card, floating panel, status footer, content gutters, and dark hierarchy.
- The empty Diagnostics hero geometry, real Font Awesome stethoscope asset, two-line leading,
  primary CTA color, and current 2.5.8 footer content.
- Populated Diagnostics statistics and all 17 task labels/durations, plus the visible raw Computer
  System key/value output from the Store reference.
- Processes table density and columns, Issues card hierarchy, History comparison structure, AI
  workspace structure, and the Settings top modal are represented with native controls.
- Native title/navigation/buttons/inputs/settings, pane collapse, theme switching, process
  filtering, monitor pause/resume/refresh, keyboard refresh, and accessibility names exist without
  a browser host. The isolated window subclass also supplies the shipping Ctrl+K, main-row
  Ctrl+1..6, Ctrl+/, and Ctrl+Shift+Q/F chords with component-level editable/overlay/scan guards;
  this does not close the official Reactor accelerator gate.
- `NativeMonitorRuntime` now delivers live CPU, memory, storage, network, GPU, and NPU samples into
  Reactor through `wfdiag-ui-core`; the Tauri emitter is not used by the native shell.
- The live Processes page now passes ARM64 expanded-desktop load, pause/resume, refresh, filtering,
  PID sorting, selection/details, scroll and page-2 testing. Its native virtualized rows align with
  the fixed header in the paired 2.5.8 comparison, with no WebView modules or WER reports.
- A fixture-free ARM64 Diagnostics run now matches the installed Store 2.5.8 machine card visibly
  at the same 1440×1000 / 150% viewport. UI Automation additionally proves the non-visible native
  architecture contract, exact 2.5.8 footer, local XAML load, graceful close, and no WebView/WER
  evidence. The combined review retains the Store frame on the left and this live frame on the
  right.

## Source-level parity completed after the captured candidate

- Targeted diagnostic reruns are overlay transactions: they preserve the committed scan and append
  or replace only the completed task, refresh issues from the merged evidence, skip rerun auto-save,
  and roll back unchanged on failure or cancellation.
- History task details render bounded structured JSON leaf changes above the raw side-by-side
  documents, and comparison rows render recurring-failure trend badges.
- Settings seeds the provider setup pane from configured fields, follows explicit Active AI choices,
  blocks unusable or unknown Phi selections at selection/Save time, and keeps the Phi setup pane
  reachable. The Anthropic default remains `claude-sonnet-5`.
- Codex and Claude Code installation is an explicit Settings flow. The allowlisted winget path
  cannot silently fall back to the mutable vendor bootstrap, which requires a distinct second
  confirmation; a Windows Job Object contains the complete installer process tree for cancellation
  and teardown.

These are implemented and covered by focused source tests, but they are not visual, accessibility,
performance, packaging, or live-device approvals. Their matching Store states and success/error/
cancellation interactions still require the matrices below.

## Remaining parity work

- Complete acceptance review and any final pixel corrections for the newly paired empty,
  compact-AI, conversation, issue-handoff, and Settings-bottom states.
- Complete same-state evidence for light/system/high-contrast themes, reduced motion, keyboard
  focus, and 100%/150%/200% DPI on native x64 and ARM64 Windows.
- Complete compact/collapsed and x64 runtime coverage for Processes. Replace the remaining
  fixture-only issue and AI evidence and complete live success/error/cancellation validation for
  History, Settings (including provider auth/install and Phi readiness), export, remediation,
  targeted reruns, scan persistence, shortcuts, tray, notification, clipboard, packaged updates,
  and single-instance behavior.
- Validate UI Automation roles, names, keyboard traversal, text scaling, high contrast, and screen
  reader output on the candidate runtime.
- Finish clean-machine framework-dependent Store/MSIX and self-contained direct-installer matrices.
- Exercise window lifecycle and keyboard shortcuts on each architecture. The
  [cutover decision](../../docs/REACTOR_MIGRATION.md#cutover-decision-2026-09-01)
  accepted the current native integration. Device behavior still requires review.

Native WinUI and the CSS implementation do not use the same font rasterizer, focus visuals, input
chrome, or backdrop pipeline. Small raster-level differences can remain even after all measured
layout, content, color, and behavior requirements match. They must be recorded explicitly; missing
information, changed behavior, incorrect state, or lost brand hierarchy are not acceptable as
native-fidelity exceptions.

Follow the [clean-machine protocol](../../docs/validation/clean-machine-protocol.md)
and attach the current comparisons, accessibility findings and service results
to the relevant manifest entries. Sign off only after reviewing both architectures.
