# Upstream migration validation — 2026-11-29

Pinned Guinea: `0de96b79d59fe15d3169a8856455f5d5fe1c7159`.
Pinned official windows-rs: `bba0bd33e5e89bcd21ff896cf936fa13de7a3896`.
No fork, vendor or local dependency patch is used.

- Root workspace all-feature tests: 170 passed, 4 ignored (including manual
  binding writers/diagnostics). Widgets include 87 passing model/WARP tests.
- Strict Clippy for all root targets/features passed. Default-feature Clippy
  also passed before the final runner-only Guinea pin update.
- DevTools workspace all-target checks and strict Clippy passed at the final pin.
- DevTools workspace tests at the final pin: 150 passed, 3 ignored (including
  the separately opt-in symbol sampling tests).
- Both workspace dependency audits passed before that final pin update.
- Bindings were regenerated with the pinned upstream bindgen; the Direct2D
  regeneration comparison is part of ordinary root tests.
- Native l10n fixture passed initial English text, Russian-button UIA Invoke and
  updated native Russian text on a private desktop. The launcher reported input
  desktop `Default -> Default`. Passed again after the final Guinea pin update.
- Hardware pointer/capture checks were NOT run. They have separate native
  fixtures and the explicit checklist in README; no recording assertions are
  presented as native input evidence.

All directly type-connected Reactor/Canvas/WinUI Windows dependencies use the
same upstream revision. `windows-core 0.100` remains transitively inside
oguRPChik 0.7.2's private Win32 bindings, not as a shared UI/COM boundary. That
separate repository was not modified. No preview Reactor/Canvas remains in the
workspace locks.

Public Chart/Scatter/Table and plugin installation APIs remain unchanged.
Consumers must select the same Guinea and windows-rs revisions. Old WinUI
recording Mounted tests are replaced by a private-desktop localisation scenario
and explicit native pointer fixtures; the domain TestApp/Harness still works.
