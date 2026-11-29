# Registry-stack candidate — 2026-11-29

Windows packages: reactor/canvas-pre 0.108.0, window-pre 0.104.0,
core/numerics/bindgen/link 0.100.0 and windows-sys 0.61.2.
No Windows Git dependency remains. Guinea/mark temporarily use registry-stack
candidate bb619b7b442b818b7ed7b7f4c960b4afb77f9410 until 0.37 is published.

All chart policies (including gradient axes and stroke width), source filtering,
and native UIA/manual fixtures are retained. Bindings are regenerated with
published bindgen 0.100.0. Canvas text/raw APIs match the published preview.

Root tests: 170 passed/4 ignored; DevTools tests: 150 passed/3 ignored.
Strict all-target Clippy passed in both workspaces. Native l10n private-desktop
UIA passed en -> Invoke Russian -> ru, input desktop Default -> Default.
Hardware pointer/capture checks were not run.

The upstream bba0bd3 variant remains on codex/chart-selection-gutter at80efe2a.
Distribution remains GitHub tags/releases; oguRPChik's existing Git dependency
is intentional. No crates.io migration of the plugin packages is part of this.
