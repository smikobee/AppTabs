// Embed a manifest so Windows draws the Settings window with modern controls,
// and the AppTabs icon so the exe shows it in Explorer.
fn main() {
    let target = std::env::var("TARGET").unwrap_or_default();
    if target.contains("windows") && target.contains("msvc") {
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg-bins=/MANIFESTDEPENDENCY:type='win32' name='Microsoft.Windows.Common-Controls' version='6.0.0.0' processorArchitecture='*' publicKeyToken='6595b64144ccf1df' language='*'"
        );
    }
    println!("cargo:rerun-if-changed=apptabs.rc");
    println!("cargo:rerun-if-changed=assets/apptabs.ico");
    // The icon is a nice-to-have: if the resource compiler can't be found,
    // build anyway (the tray and windows still get their icon at runtime).
    if let embed_resource::CompilationResult::Failed(e) = embed_resource::compile("apptabs.rc", embed_resource::NONE) {
        println!("cargo:warning=AppTabs icon not embedded in the exe: {e}");
    }
}
