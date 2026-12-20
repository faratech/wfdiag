# WFDiag scripts

Build, version, packaging, and validation tooling. Everything here is run from the repository
root unless stated otherwise.

## Version management

The version is defined once in `/version.json`:

```json
{
  "version": "2.5.9",
  "name": "WF Diagnostics",
  "description": "WindowsForum Diagnostic Tool"
}
```

`bump-version.py` is the implementation; `update-version.js` (the `npm run update-version`
entry point) delegates to it. There is no PowerShell entry point.

```bash
python3 scripts/bump-version.py 2.5.9            # apply
python3 scripts/bump-version.py 2.5.9 --dry-run  # preview
node scripts/update-version.js 2.5.9             # equivalent
```

### Files updated (5)

| # | File | What changes |
| --- | --- | --- |
| 1 | `version.json` | the source of truth |
| 2 | `apps/wfdiag/Cargo.toml` | **native shell** `[package].version` |
| 3 | `AppxManifest.xml` | MSIX `Identity` version only (gets the `.0` suffix) |
| 4 | `README.md` | version badges and headings |
| — | `Cargo.lock` | counted write: refreshed via `cargo update --offline -p wfdiag` |

If `cargo` is not on `PATH` the script warns and you must run
`cargo update --offline -p wfdiag` yourself before committing.

`bump-version.py` also reads `reactor-baselines/manifest.json` → `reactor_pin` for the
Windows App Runtime framework name and minimum version, so the Store manifest cannot drift
from the pinned Reactor runtime. Never hand-edit those values in `AppxManifest.xml`.

`check-version-sync.py` verifies every one of those files plus the `wfdiag` `Cargo.lock`
entry and the native shell's version source (`apps/wfdiag/build.rs` → `main.rs`). It also
fails when a workflow installs a toolchain (`dtolnay/rust-toolchain@…`) other than the one
`rust-toolchain.toml` pins: cargo builds with the pinned one anyway, so a stale workflow
pin only costs a download and puts the requested components and targets on the wrong
toolchain. Move the pin in `rust-toolchain.toml` and every workflow in the same change. CI and release builds run it before packaging, and Rust
build commands use `--locked` so a release cannot silently resolve a different dependency
graph.

## Packaging

### Native Store package (the product)

`build-reactor-msix-probe.py` renders the Store manifest and stages/packs/bundles the native
shell. It is the *same* renderer used by `.github/workflows/build-and-publish-store.yml`, so
the shipped package and the local probe cannot diverge.

| Subcommand | Purpose |
| --- | --- |
| `stage --target {x64,arm64} --executable <exe> --output <dir>` | build the per-arch layout from a prebuilt `wfdiag.exe` |
| `pack --target <arch> --layout <dir> --package <file.msix>` | pack one staged layout into an unsigned MSIX |
| `bundle --packages-dir <dir> --bundle <file.msixbundle>` | bundle the packed per-arch MSIX files |
| `validate-layout --target <arch> <layout>` | check a staged layout |
| `validate-msix --target <arch> <package>` | check an unsigned MSIX |
| *(no subcommand)* | build a standalone framework-dependent probe end-to-end into `--output` (default `/mnt/c/code/wfdiag-reactor-store-probe`) |

The canonical `AppxManifest.xml` and `reactor-baselines/manifest.json` determine
the application identity and the shared runtime dependency. Both layout and
archive checks reject app-local DLLs, validation binaries and self-contained
executables. See [the Store probe](../docs/REACTOR_STORE_PROBE.md).

### Direct packages

[Rehearse direct Windows packaging](../.github/workflows/direct-packages.yml)
is a manual GitHub workflow with read-only repository permissions. It builds both architectures and
uploads unsigned artifacts. It never creates a release or submits to the Store.

For a local run use **native Windows** with the repository Rust toolchain,
the x64 and ARM64 MSVC build tools, Python 3.12+, [WiX 5](https://docs.firegiant.com/wix/schema/wxs/files/),
[NSIS 3.13](https://nsis.sourceforge.io/Download) and 7-Zip.
The workflow pins the compiler versions and NSIS ZIP checksum. The tools
can be on PATH or specified via `--wix`, `--makensis` and `--sevenzip`.

```powershell
foreach ($arch in 'x64', 'arm64') {
    python scripts/build_direct.py --target $arch --output validation-reports/direct --unsigned
    if ($LASTEXITCODE) { throw "Direct build failed for $arch" }
}
```

Use a new output directory for each run. The default Cargo target directory
is `target/direct`. The script selects only `self-contained`, checks the PE
architecture of each native binary and reads the runtime inventory from
the locked `windows-reactor-setup` crate. It stages the same application for
the machine-wide MSI, per-user NSIS installer and portable ZIP. WiX and
7-Zip extract the installers for a file-by-file SHA-256 comparison. Each
output directory contains all three artifacts and `manifest.json`.
In a staged source copy without Git metadata, pass the exact application
source commit with `--revision`.

On a provisioned signing host replace `--unsigned` with `--thumbprint`
and `--timestamp-url`. Use the certificate identifier in the current user's
certificate store and an HTTPS RFC 3161 server. Specify `--signtool` if
[SignTool](https://learn.microsoft.com/en-us/windows/desktop/SecCrypto/signtool) is outside PATH. Keep the private key on the signing host. The
builder signs the app before packaging, signs both installers and the
uninstaller, and checks Authenticode signatures and timestamps. The ZIP
contains the signed app and has its own recorded SHA-256.

Complete [clean-machine acceptance](../docs/validation/clean-machine-protocol.md)
before distributing. A self-contained runtime alone does not establish where
the app stores user data.

`python3 -m unittest discover -s scripts -p 'test_*.py'` runs in CI (`store-identity`).

## On-device AI checks

- Run `python3 scripts/check-aion-bindings.py` for offline hash and ABI checks on the generated retail and preview projections. The [input record](../crates/wfdiag-native-phi/metadata/README.md) describes exact reproduction with local Microsoft metadata.
- Use `scripts/check-windows-ai-device.ps1` to inspect a running, signed Store candidate. The [device protocol](../docs/validation/clean-machine-protocol.md#3-on-device-ai) covers observation files, offline workloads, model identity and the limits of automated checks.
- `scripts/test-reactor-evidence.ps1` uses simulated x64 and ARM64 inputs, with no model or package installation.
- Use `scripts/check-aion-prerequisites.ps1` only for the [standalone developer preview](../docs/AION_PREVIEW_SETUP.md). It cannot qualify a retail device.

## Readiness and external-gate checkers

```bash
python3 scripts/check-reactor-readiness.py [--json]   # exit 1 while any gate is blocked
python3 scripts/check-external-gates.py [--json]      # exit 1 when an external change is actionable
python3 scripts/check-store-identity.py
python3 scripts/check-variants.py
python3 -m unittest scripts/test_check_reactor_readiness.py
python3 -m unittest scripts/test_check_variants.py
python3 -m unittest scripts/test_validation_harness.py
```

`check-reactor-readiness.py` is read-only and reports NOT READY on purpose while the five
hardware-gated cutover gates and the `backend_parity` matrix lack device evidence. Do not
weaken or bypass a gate to make it green. `check-external-gates.py` watches crates.io for a
real `windows-reactor` release, checks Store-manifest vs Reactor-runtime drift, and runs the
packaging pre-flight for `docs/validation/clean-machine-protocol.md`.

## Validation lanes (Windows only)

`test-reactor-scan-review.ps1 -Executable <validation-exe>` runs the synthetic
scan and issue review in wide light and compact dark windows. The `flows`
suite includes it. It uses the validation-only `scan-review` fixture with no
live collection, AI, clipboard, or repair execution.

`validate-reactor.ps1` writes timestamped reports under `validation-reports/`.
Use separate target directories for validation binaries and release packages.
For native ARM64 replace the target triple with `aarch64-pc-windows-msvc`.

```powershell
$target = 'x86_64-pc-windows-msvc'
cargo build --locked --release -p wfdiag --target $target --target-dir target/validation --features self-contained,validation
$exe = (Resolve-Path "target\validation\$target\release\wfdiag.exe").ProviderPath
.\scripts\validate-reactor.ps1 -Executable $exe -Suite startup,flows
.\scripts\validate-reactor.ps1 -Executable $exe -Suite all
```

The `all` run includes the current Store comparison and the readiness check.
Expect a nonzero result until all prerequisites and reviews are complete.
For the separate installed-package run use `.\scripts\validate-reactor.ps1 -Store`
on a clean test profile. See [the preparation steps](../docs/validation/clean-machine-protocol.md)
before running live-provider tests.

| Lane | Script(s) | Covers |
| --- | --- | --- |
| `startup` | `test-reactor-startup.ps1`, `test-reactor-exit.ps1` | normal + direct-to-Settings startup, Settings open/close via UIA, PE-machine alignment, local XAML, no new Application Error/WER; then the exit gate |
| `live-system` | `test-reactor-live-system.ps1` | fixture-free live Diagnostics at 1440x1000; machine/OS/elevation/architecture UIA projection, footer version, browserless module state |
| `about` | `test-reactor-about-parity.ps1` | Current Store build and matching x64 or ARM64 validation build, identity, UI Automation, pixel and focus checks |
| `flows` | `test-reactor-ai-flows.ps1`, `test-reactor-chat.ps1`, `test-reactor-report.ps1`, `test-reactor-remediation.ps1` | hermetic AI lane (isolated settings + mock provider: streaming chat, mid-stream Stop, the exact-ten tool contract, a real `list_remediations` returning `open_disk_cleanup`, streamed report, forced Regenerate) plus the supplemental live-provider suites |
| `roadmap` | `test-reactor-roadmap.ps1` | wide light and compact dark guided flows, with separate evidence tied to the executable, architecture and version |
| `readouts` | `test-reactor-readouts.ps1` | volume selection, simulated action outcomes, chart controls, process identity, display preferences and foreground system readings at both sizes |
| `visual` | `capture-reactor-variants.ps1` + `check-variants.py` (run-local manifest), `test-reactor-process-refresh-parity.ps1` | theme and reduced-motion variants over deterministic fixtures, the open rendering-defect list, and the Processes refresh triptych |
| `x64` | `test-reactor-x64.ps1` | Native x64 checks or explicitly identified emulation on ARM64 |
| `readiness` | `check-reactor-readiness.py` | the manifest gates |
| `gates` | `check-external-gates.py` | crates.io / runtime drift / packaging pre-flight |

Only a validation build can answer `--wfdiag-version-probe` or load the deterministic
fixtures. `-Store` resolves the registered app from the current manifest. It verifies
the signature, architecture, package identity, runtime and executable hash. It runs the
live-system, chat, report and remediation tests and checks that all four observed the
same installed app and runtime. The repair smoke test cancels at the initial review.

The Windows workflow records the requested tests and their outcomes in
`validation-reports/summary.json` for each architecture. A failed or skipped requested
suite fails that job after the results are collected. The external dependency watcher
remains informational. On a clean runner without configured accounts, use
`run-ui-suites=true` and `run-live-providers=false` for the UI checks that do
not need a live AI account. The live-provider suites stay enabled by default.
The mock binds an available loopback port by default. The harness checks the listener owner and a new per-run identifier before configuring the endpoint and rechecks the identifier before each review. Use `-MockProviderPort` to request a specific free port. The mock checks the ten-tool contract and returns a fingerprint of the scan evidence for report comparison.

## Guided troubleshooting and sharing checks

Run these on an interactive Windows desktop with the self-contained validation build. Use a fresh output directory. The first command covers all symptom choices. The compact run checks Internet or Wi-Fi and Audio or Bluetooth. Both layouts also exercise a deterministic timeout, cancellation, recovery, sharing, AI review and unreadable History.

```powershell
.\scripts\validate-reactor.ps1 -Suite roadmap -Executable $exe
# The two underlying passes can also be run individually.
.\scripts\test-reactor-roadmap.ps1 -Executable $exe -AllProfiles -Theme light -Width 1360 -Height 950
.\scripts\test-reactor-roadmap.ps1 -Executable $exe -Theme dark -Width 780 -Height 720
.\scripts\test-reactor-ai-flows.ps1 -Executable $exe
```

The **roadmap** suite also runs in **all** and the hosted validation workflow when UI suites are selected. Both layouts must complete against the same executable. The runner checks the binary identity, viewports, profile completion times, the seven health areas, required interactions and clean shutdown. The full inventory allows 1,260 seconds for the queue, collectors and UI. The deep image check stops after five minutes without advancing Windows progress and has a 15-minute hard limit. The worker deadline adds 30 seconds for cleanup. The clock reports elapsed time, never a prediction. A missing report fails the run. The keyboard regression suite separately records unavailable foreground focus as unverified and refuses to send input without checking ownership. The process step needs the window in front; see the foreground note under readouts for the hosted ARM64 runner.

The accessibility pass uses only validation builds with a fresh test directory. It substitutes in-memory diagnostic and AI ports and exercises the encrypted History worker in this directory. It checks the visible clock and keyboard focus through cancellation, restores an unavailable test record and verifies file hashes. The simulated provider never receives a real request. Live desktop tests then run in a separate profile. Their reports record only catalog task IDs, queue and execution times, outcome categories, elevation and numeric progress. Skips must have zero duration. A timed-out collector stays visible even if the assessment itself completes.

The roadmap suite disables history, automatic fixes, AI and external connectivity tests in a temporary settings file. It checks 13 starting choices on the full profile pass, health navigation, both diagnostic views, recheck feedback, private notes, incident filters, forum replies, sharing exclusions, offline assistance, recorded marks and pressure alerts. It cancels before delivery. The AI suite additionally declines one disclosure, then checks a summary-only conversation with a local mock server. Never approve a real installation, external provider transmission or repair during this test.

## Graphs, storage and repair readouts

Use an interactive Windows desktop with a validation build. Close existing WFDiag instances first. The **readouts** suite is included in **all** and in manual CI when UI suites are requested. It checks a wide light window and a compact dark window against the same binary. Each case has its own settings directory.

~~~powershell
.\scripts\validate-reactor.ps1 -Suite readouts -Executable $exe
.\scripts\test-reactor-readouts.ps1 -Executable $exe -Scenario clear -CaptureFixtures -CheckMeterColors -OutputDirectory .\validation-reports\storage-clear
.\scripts\test-reactor-readouts.ps1 -Executable $exe -Scenario replay -CaptureFixtures -OutputDirectory .\validation-reports\chart-replay
.\scripts\test-reactor-readouts.ps1 -Executable $exe -Scenario replay -MeasureCursor -OutputDirectory .\validation-reports\chart-timing
.\scripts\test-reactor-readouts.ps1 -Executable $exe -Scenario live -OutputDirectory .\validation-reports\live-graphs
~~~

- **clear**, **low**, **unchanged**, **otherlow**, **timeout**, **replaced**, **risk** and **denied** use in-memory services and an isolated History directory. The executor only records the approved request. The control that accepts the simulated repair exists only in that fixture. A first-stage cancellation and both approval decisions are exercised.
- **clear** can also run `-CheckMeterColors` under the standard light and dark themes at normal text size. It locates the meter by the displayed value and checks its rendered fill before and after selecting another drive and returning. The temporary captures are discarded unless you specify `-CaptureFixtures`. Use the accessible labels and contrast protocol for Windows contrast themes and the large-text bar layout.
- **replay** uses a fixed, labeled chart with a deliberate gap. UI Automation selects times through the native range control, switches resource and range, visits the measured peak and checks the underlying numbers. Optional `-MeasureCursor` also records the time to set the slider and read the matching accessible label for 54 changes.
- **local** inspects only the validation process, pins its graph and verifies display preferences in the temporary settings store. Neither this case nor **live** saves a screenshot.
- **live** needs the foreground window to observe normal sampling. It starts no repair or active connection test. Keep the desktop unlocked and the candidate active. A paused or missing sample cannot satisfy this test. The capture switch never saves a live screen.
- The combined evidence requires every scenario, correct binary identity, viewport and theme, and clean shutdown. Individual runs help debug a failure. They cannot substitute for a complete suite.
- **local**, **live** and the roadmap's process step need the window in front: WFDiag reads processes and live graphs only then. `Set-ReactorForeground` raises the owned window without sending input. On a runner a refusal stops the suite; on a developer PC it is a warning. The hosted `windows-11-arm` runner keeps another window in front against every method, a simulated key press included (2026-12-20), so these steps cannot pass there: the ARM64 readouts and roadmap jobs stay red on hosted runs and need an ARM64 device with an interactive desktop. This is a known runner limit, not a passed check.
- When a step cannot find its control, the suite saves the window's own fixed status texts and process counts into the evidence folder: no screenshot, row, filter, owner or other app's name.

Use the [readout validation guide](../docs/validation/readouts.md) for the workload replay, system counter check, keyboard and contrast pass, and return-visit study.

## Native Reactor visual capture

The [fixture review](../reactor-baselines/README.md) and the signed Store set are
independent. Follow the [clean-machine protocol](../docs/validation/clean-machine-protocol.md)
to collect Store images. Import only reviewed captures. Use the first command below
to verify the set without writing to the repository.

```powershell
python scripts/import_store_baselines.py C:\Evidence\current-store
python scripts/import_store_baselines.py C:\Evidence\current-store --apply
.\scripts\capture-reactor-baselines.ps1 -Executable $exe
.\scripts\test-reactor-about-parity.ps1 -Executable $exe -Dpi 144
```

The comparator checks the full current set against `version.json` before running.
The About test requires the same architecture on each side and accepts `-Dpi` 96, 144
or 192. It checks the 1440×1000 logical frame, dialog contents, rendered pixels, keyboard
focus, Escape and Close behavior, runtime origin and crash events. Keep a fresh output
directory per run. Historical Processes comparisons carry their original version.

`test-reactor-exit.ps1` is the exit gate. Closing the window must stop the engine
through its orderly shutdown and wait for the History worker, which it reads from the
engine's validation-only exit record (`WFDIAG_REACTOR_EXIT_RECORD=1`, written beside the
isolated settings file). It then launches a second copy while the first is closing, held
hidden by `WFDIAG_REACTOR_CLOSE_HOLD_MS`: the second must wait and end with a window,
and the two must have run at once for at least a second. `clean` (every worker inside
its budget) is recorded, not required. It needs a `validation` build.

`test-reactor-action-regressions.ps1` is the focused live UIA gate for the
partial-remediation disclosure, export-format fallback, Device Manager, and
administrator-relaunch regressions. It requires a validation candidate built
with `self-contained,validation`; the version probe rejects production
builds before launching a window. Empty/unsupported export values are loaded
from GUID-scoped temporary settings files, the native Text save picker is
cancelled, and Device Manager cleanup targets only the newly observed HWND.
No user setting or report is written.

The UAC phase is opt-in because automation must not drive the secure desktop.
With `-IncludeAdminRelaunch`, approve the Windows prompt manually; the script
then verifies old-process exit, one new elevated candidate, and its visible
window. If Windows integrity isolation prevents the non-elevated harness from
closing that child, the evidence identifies the exact PID for manual cleanup.

```powershell
.\scripts\test-reactor-action-regressions.ps1 `
  -Executable C:\path\to\validation-build\wfdiag.exe `
  -OutputDirectory C:\Temp\wfdiag-reactor-action-regressions

# Interactive UAC handoff coverage:
.\scripts\test-reactor-action-regressions.ps1 `
  -Executable C:\path\to\validation-build\wfdiag.exe `
  -IncludeAdminRelaunch
```

## Release workflow

Use `python3 scripts/bump-version.py X.Y.Z` and `python3 scripts/check-version-sync.py`.
Review the five version files and commit them with explicit paths. During testing,
use the [build-only procedure](../docs/STORE-PUBLISHING.md#build-only-rehearsal).
**Version tags trigger publication.** Wait for the signed candidate, device review
and certification evidence before general release.

## Store baseline and submission helpers

Use these tools during the separate Store acceptance process.

- `capture-store-baselines.ps1` — captures repeatable visual baselines from the installed
  Microsoft Store build (the oracle the Reactor parity/visual scripts compare against).
- `migrate_store_draft.py` — safely migrates a Partner Center draft into an API-owned
  Store submission.
