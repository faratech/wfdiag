# Aion Instruct readiness for 2.6.3

[Engineering review](docs/AION_INTEGRATION_REVIEW.md) · [Developer preview](docs/AION_PREVIEW_SETUP.md) · [Signed retail protocol](docs/validation/clean-machine-protocol.md#3-on-device-ai)

## Source checks

- [x] [#570](https://github.com/faratech/wfdiag/issues/570) keeps the standalone preview out of customer builds and Auto. Old explicit choices require a new selection.
- [x] [#571](https://github.com/faratech/wfdiag/issues/571) pins SDK 1.1.1 and distinguishes an available preview factory from a verified model.
- [x] [#572](https://github.com/faratech/wfdiag/issues/572) uses token-free retail Windows AI and optional live name and version.
- [x] [#573](https://github.com/faratech/wfdiag/issues/573) ends moderation and policy refusals without retrying another provider.
- [x] [#574](https://github.com/faratech/wfdiag/issues/574) adds reviewed preparation, progress, cancellation and retry.
- [x] [#575](https://github.com/faratech/wfdiag/issues/575) sizes evidence from the measured model, verifies prompt fit and separates caches by model revision.
- [x] [#576](https://github.com/faratech/wfdiag/issues/576) checks package contents and the completeness of signed-device observations.

## Evidence still needed

- [ ] Run Microsoft's matching sample first on designated development hardware. Keep standalone preview findings in the developer record.
- [ ] Collect [#520](https://github.com/faratech/wfdiag/issues/520) evidence on both native x64 and ARM64 Copilot+ PCs using the signed retail candidate. Record actual model attribution, all five offline workloads, cancellation, errors and migration behavior.
- [ ] Complete the independent [Store packaging and certification checks](https://github.com/faratech/wfdiag/issues/519).

Keep both release gates open pending real results. A simulated test, hosted build, cached response or alternate provider cannot establish local Aion inference.
