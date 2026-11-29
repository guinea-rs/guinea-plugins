fn main() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    windows_bindgen::builder()
        .input_default()
        .full()
        .filter_file(root.join("widgets/src/chart/d2d.txt"))
        .output(root.join("widgets/src/chart/d2d.rs"))
        .write();
    let metadata =
        std::env::var_os("GUINEA_WINUI_WINMD").expect("upstream reactor metadata winmd directory");
    windows_bindgen::builder()
        .input_default()
        .input(&metadata)
        .filter_file(root.join("widgets/src/painted/frame.txt"))
        .output(root.join("widgets/src/painted/frame_bindings.rs"))
        .write();
    windows_bindgen::builder()
        .input_default()
        .input(&metadata)
        .dead_code()
        .implement("Windows.Win32.IClassFactory")
        .implement("Windows.Win32.IObjectWithSite")
        .filter_file(root.join("tools/devtools/xaml-tap/src/generated/bindings.txt"))
        .output(root.join("tools/devtools/xaml-tap/src/generated/bindings.rs"))
        .write();
}
