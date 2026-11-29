# Regenerate native bindings

Set `GUINEA_WINUI_WINMD` to `crates/tools/reactor-metadata/winmd` in the official
windows-rs checkout at bba0bd33e5e89bcd21ff896cf936fa13de7a3896, then run:

```powershell
cargo run --manifest-path tools/bindings-gen/Cargo.toml --locked
```

This uses the same pinned upstream bindgen, no fork or vendor. It writes the
chart Direct2D, CompositionTarget and XAML-tap bindings from their filters.
The bindings test regenerates and compares the chart output. Hand-transcribed
XAML diagnostics interfaces stay separate; no metadata describes those.
