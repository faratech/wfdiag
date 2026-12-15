# wfdiag-native-phi

WFDiag uses this crate for Windows AI status, preparation, generation and
on-device attribution. See [the engineering record](../../docs/PHI_SILICA.md).

- Retail `phi_silica` requires registered identity before any Windows AI
  activation. It uses the OS-selected model and optional live name/version.
- Status discovery does not provision components. `OnDeviceSetupBackend` is
  used after review. Requests against installed models use `prepare_ondevice`.
- Request-scoped model metadata binds the evidence budget, cache identity
  and displayed attribution. Unidentified revisions bypass answer caching.
- Only validation builds include the separate Aion SDK adapter. The preview
  must be explicitly prepared and selected. Its ABI and device evidence are
  independent of retail Windows AI.

Use `python3 scripts/check-aion-bindings.py` from the repository root. See
[metadata inputs](metadata/README.md) for reproducible generation. Never
hand-edit the two projections or commit SDK binaries.
