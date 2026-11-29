# Regenerate native bindings

Set `GUINEA_WINUI_WINMD` to `crates/tools/reactor-metadata/winmd` in the official
Windows App Runtime 2 metadata checkout, then run:

```powershell
cargo run --manifest-path tools/bindings-gen/Cargo.toml --locked
```

This uses the published windows-bindgen 0.100.0, no fork or vendor. It writes the
chart Direct2D, CompositionTarget and XAML-tap bindings from their filters.
The bindings test regenerates and compares the chart output. Hand-transcribed
XAML diagnostics interfaces stay separate; no metadata describes those.
