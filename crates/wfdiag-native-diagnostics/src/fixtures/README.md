# Event fixtures

Each `.xml` file is one record as `EvtRender` returns it.

| File | Channel | Origin |
| --- | --- | --- |
| `update_check_failed_25.xml` | `Microsoft-Windows-WindowsUpdateClient/Operational` | captured |
| `update_install_failed_20.xml` | `System` | captured |
| `update_installed_19.xml` | `System` | captured |
| `boot_started_12.xml` | `System` | captured |
| `app_error_1000.xml` | `Application` | rebuilt |
| `app_hang_1002.xml` | `Application` | rebuilt |
| `wer_appcrash_1001.xml` | `Application` | rebuilt |
| `wer_apphang_1001.xml` | `Application` | rebuilt |
| `wer_packaged_hang_1001.xml` | `Application` | rebuilt |
| `app_error_1000_classic.xml` | `Application` | public post |
| `wer_appcrash_1001_classic.xml` | `Application` | public post |
| `display_recovery_4101.xml` | `System` | **synthetic** |

- **Captured** — read with `wevtutil qe <channel> /q:<xpath> /f:xml` on Windows 11 Pro build
  26300 (x64) on 2026-12-18. The computer name and the record, process and thread numbers
  were replaced. In `update_install_failed_20.xml` the package title and update ID were
  replaced too, and the failed check was moved from October into the same 30-day window.
- **Rebuilt** — written from records captured on the same PC. Element order, field names,
  levels, tasks, keywords and value shapes follow those records. Every value that could
  identify the PC, an account, an application or a report was replaced with a placeholder,
  so no captured value other than Windows component names and versions remains.
- **Public post** — the two records a user pasted in WindowsForum thread 110273 (Windows 8,
  build 9200). They show the older shape: no provider GUID and an unnamed `Data` list. The
  computer and account names, the record numbers, the report and bucket identifiers and the
  temporary file names were replaced.
- **Synthetic** — `display_recovery_4101.xml` is written from the documented shape of the
  classic `Display` source (message file `dxgwdi.dll`). The capture PC had no such record.
  Its Warning level matches how users quote the event from Event Viewer (WindowsForum
  threads 215385 and 48921). The collector matches it by provider and event ID and does not
  depend on the level.
