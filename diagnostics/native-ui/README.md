# Native widget and localisation checks

The former WinUI recording tests have been replaced by native fixtures. Pure
language state tests and table/gesture model tests remain in the ordinary test
suite. A passing unit suite is not evidence of native pointer capture.

## UI Automation on a private desktop

Build `cargo build -p guinea-plugin-l10n --example native_shortcut --locked`.
Set `GUINEA_WINUI_TEST_TOOLS` to the matching Guinea checkout's
`tools/winui-tests` directory. Run its shared launcher:

```powershell
powershell.exe -NoProfile -Mta -File "$env:GUINEA_WINUI_TEST_TOOLS/desktop.ps1" -Executable target/debug/examples/native_shortcut.exe -Scenario diagnostics/native-ui/l10n.ps1
```

The scenario checks initial English text, invokes the marked Russian button and
waits for Russian text in the real native tree. It does not use physical input.
Run this suite explicitly on Windows with Windows App Runtime 2 installed.

## Explicit manual native-input suite

Build `cargo build -p guinea-widgets --examples --locked`. Run only the desired
fixture explicitly on the interactive desktop, serially. These fixtures are not
started by ordinary `cargo test`; no synthetic recording input remains.

- `native_painted`: drag inside the surface and inspect the status text. Check
  press, movement and release coordinates in DIPs. Move outside while captured;
  release must still arrive. Interrupt capture by switching windows and verify
  loss is reported and the next drag works. Do not assume recording-only event
  ordering between ordinary capture loss and release.
- `native_table`: drag Size past half of Kind; order becomes Name,Kind,Size,Date.
  Continue across Date and back, verifying each midpoint. Name must remain first.
  Click Kind to sort, then drag it: a drag must not also sort. Interrupt a drag,
  then click: sorting must still work. Drag the Size resize boundary by +40 DIPs
  (100 -> 140), then far left (minimum 24). Interrupt resize and verify the latest
  reported width remains. The live status line reports order, width and sorting.

UIA Invoke does not exercise Border pointer handlers or hardware capture. These
manual checks are deliberately distinguished from automated UIA/model checks.
