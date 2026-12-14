# Reactor visual baseline contract

## Reviewed fixture variants

`variants.json` records the independent light/dark fixture checks. The reviewed
2.6.3 set includes the first Monitor and Processes frames, the completed scan,
General settings and two scan review layouts. The example machine shown in a
fixture is synthetic. The executable architecture comes from its PE header.

Run `scripts/capture-reactor-variants.ps1` against a `validation` build. Include
`scan-review` and `scan-review-compact` in `-States` when refreshing the full
set. Default output stays under `validation-reports/variants/`. Inspect each
pair and its UI Automation text before moving the unmodified PNGs to a new
versioned directory under `reactor-baselines/captures/`. Record the tested
revision, build and review, use repository-relative paths, and retain the
existing defect history. Check `python3 scripts/check-variants.py` on a clean
checkout. CI runs the same check. These images do not establish Store provenance.

[Capture Windows fixture variants](../.github/workflows/visual-variants.yml)
runs on disposable x64 and ARM64 desktops. It collects all six states in dark,
light and system themes with normal and reduced motion. Download and review the
original files before promoting a set. Preserve the capture revision and the
SHA-256 of the measured executable on each record.

With no motion switch the script observes the Windows animation preference.
`-NormalMotion` and `-IncludeReducedMotion` temporarily change that preference
if necessary, then restore and verify the original value. Use these overrides
on a disposable test desktop. High contrast is detected and receives a separate
image ID. `-ExpectedDpi 144` checks for 150% scaling, without changing it.
Use a new output and report directory per architecture, DPI and executable.

## Store reference set

`manifest.json` is the machine-readable visual oracle for the browserless
native UI **and the single source of truth for the release pins**. It maps every
currently available audit screenshot to a screen, state, theme, viewport, and
checksum; protects the reusable brand assets; records the acceptance dimensions
that require human review; and carries the Reactor revision and Windows App
Runtime floor. It is read by `scripts/check-reactor-readiness.py`,
`scripts/check-external-gates.py`, and `scripts/bump-version.py`.

The baseline contains 18 durable dark-theme captures from the installed,
Store-signed WFDiag 2.5.8 application in
`reactor-baselines/captures/store-2.5.8`. This complete core state set covers
empty, populated, comparison, settings, issue handoff, and desktop/compact AI
states without relying on the older ignored `.playwright-mcp` artifacts.

Every screenshot records its own `source_application_version`. The validator
compares that field with `version.json` and reports a blocker if even one
state came from an older application version. Replacing a capture therefore
requires updating its path, dimensions, checksum, and source version. The
top-level `baseline.application_version` must also match the shipping version;
it does not override or hide stale per-screenshot provenance.

The `current_baseline_capture` gate remains blocked because production parity
sign-off still requires the planned light, high-contrast, DPI, and
reduced-motion coverage plus attached review evidence. Completing the 18
core dark-theme captures is necessary evidence, but is not by itself the
entire gate.

Schema 2 also protects the chosen architecture. `ui_architecture` fixes the kind to
`native_winui3_reactor`, the inspected `source_root` to `apps/wfdiag/src` (the
native shell package `wfdiag` / `wfdiag.exe`; it was `reactor-spike/src` before
the 2026-09-01 rename), and `webview_ui_allowed` to `false`. The candidate must
use native Reactor/WinUI controls from that source root; WebView-hosted parity is
not allowed. The validator rejects direct browser-shell dependencies, WebView API
markers, and HTML/CSS/JavaScript/TypeScript frontend assets in that source
tree. An unused WebView2 projection DLL staged by the upstream self-contained
Windows App Runtime is a packaging artifact and does not satisfy or violate
this UI rule by itself.

## Updating the signed references

Run `python3 scripts/import_store_baselines.py <capture-directory>` to check
the 18 PNGs and 18 metadata files. This compares the package identity, executable
hashes, image hashes and viewport geometry in a temporary directory. The
original Windows capture helper verifies the actual Store signature. Retain
its run evidence and inspect the images for the right state and sensitive data.
After review, repeat with `--apply` to add a new versioned folder and replace
the baseline records. The historical set and all gate decisions stay intact.
Keep both architectures' results, using one coherent package as the core set.

## Pins carried here

`reactor_pin` records the official crates.io release, reviewed upstream
revision, Windows App Runtime framework and minimum version. The Store tool,
version script and external watcher read these values. A pin update must
keep the Cargo dependencies, lockfile, runtime dependency and readiness
expectations together in one reviewed change. The owner decision remains in
[the migration record](../docs/REACTOR_MIGRATION.md#cutover-decision-2026-09-01).

## Running the validator

Read-only, from the repository root:

```bash
python3 scripts/check-reactor-readiness.py
python3 scripts/check-reactor-readiness.py --json
```

A non-zero exit is expected: the cutover to the native shell is decided, but the
five hardware gates (`current_baseline_capture`, `native_control_parity`,
`aion_store_validation`, `store_packaging_validation`,
`direct_distribution_validation`) and the 19-surface `backend_parity` matrix
still need real x64/ARM64 device evidence. Do not weaken or bypass a gate to
make the command green; resolve the prerequisite and record its evidence
instead.
