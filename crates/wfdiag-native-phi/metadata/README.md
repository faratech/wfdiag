# Windows AI projection inputs

The standalone [Microsoft Aion Instruct developer preview](https://github.com/microsoft/Aion-Instruct-Preview-Sample/releases/tag/v1.1.0.2)
is isolated behind the validation feature. Only the generated Rust declarations are
tracked. Never distribute the preview package, model, or WinMD in product artifacts.

Generation uses the locked windows-bindgen 0.101.0 tool under
`scripts/aion-bindings`. The verifier pins the official SDK 1.1.1 NuGet archive,
its embedded Text WinMD, the referenced Windows App Runtime 2.7.2 x64 metadata
and the resulting Rust source by SHA-256. Runtime metadata is a build input only.
It does not change the framework floor.

Run the source check on every host.

```sh
python3 scripts/check-aion-bindings.py
```

On a developer machine, supply the directory containing the Microsoft.Windows.AI
WinMD files and the downloaded, unmodified SDK package to check reproduction.

```sh
python3 scripts/check-aion-bindings.py --runtime "$RUNTIME" --preview "$NUPKG"
```

Pass `--write` only when regenerating the approved projections. When updating
contracts, review the new SDK sources, method layouts and status values before
changing the pinned hashes and tests. No model activation takes place.
