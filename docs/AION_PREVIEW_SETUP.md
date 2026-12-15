# Aion Instruct developer validation

Microsoft restricts the [standalone release](https://github.com/microsoft/Aion-Instruct-Preview-Sample/releases/tag/v1.1.0.2)
to developer validation. Never ship its SDK, runtime, model, or the WFDiag validation
binary to customers. Use the retail Windows AI path in production.

## Reviewed profiles

Use SDK 1.1.1 and a matching framework from Microsoft's release. The framework
provides WinML and ONNX Runtime and can acquire the execution provider during
model creation. WFDiag does not install the preview or its prerequisites.

| Native Windows host | Minimum framework | Catalog provider |
| --- | --- | --- |
| ARM64 Snapdragon Copilot+ | 1.1.0.0 | QNN 2.2480.49+ |
| x64 Intel Lunar Lake Copilot+ | 1.1.0.0 | OpenVINO 1.8.95+ |
| x64 AMD Ryzen AI Copilot+ | 1.1.0.2 | VitisAI 1.8.80+ |

The platform and provider matrix follows the [official sample](https://github.com/microsoft/Aion-Instruct-Preview-Sample/blob/34912e760da049103b44dfa84d99f5f63036867f/README.md).
Use the standard WFDiag Windows App Runtime 2 dependency. The preview no longer
requires a Runtime 1.8 attachment. A processor vendor alone does not establish
NPU compatibility.

1. On a designated development machine, follow Microsoft's sample instructions
   and review the preview license. Obtain approval for any installations or downloads.
2. Run `scripts/check-aion-prerequisites.ps1` as the tester. This only checks
   inventory. Verify a new answer using Microsoft's matching sample first.
3. Build with `cargo build --locked -p wfdiag --features validation` on
   native Windows. Use an isolated development packaging project with its own
   test identity, `runFullTrust`, `systemAIModels` and the Runtime 2 dependency.
   Have the lab owner register the development build under that identity.
   Keep it separate from the Store app. The release packager rejects validation
   binaries. A loose executable must remain unavailable.
4. Open **Settings → Providers → Windows AI** and choose **Prepare developer preview**. Discovery alone must not start
   model creation or count as ready. Choose the preview explicitly. Auto never
   selects the preview.
5. Disable grounding and cloud fallback. After provisioning, test offline with
   fresh synthetic prompts. Exercise streaming and final text, cold and warm
   model loads, cancellation during preparation and inference, oversized input,
   reset, chat, report, per-task analysis, prioritization and fix plans. Check
   that blocked requests stop and that no repair runs. Record the device,
   drivers, framework, app revision, timings and actual attribution.
6. Test missing framework, failed model creation, unsupported hardware and
   missing identity. Only claim success for an actual local generation.
   Keep preview evidence separate from [signed retail validation](validation/clean-machine-protocol.md).

For projections see [metadata inputs](../crates/wfdiag-native-phi/metadata/README.md).
