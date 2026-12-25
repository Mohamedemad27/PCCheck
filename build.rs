// Links the icon, version info and manifest (admin rights, DPI awareness).
// res/*.o are compiled from the .rc files with: windres app.rc -O coff -o app.o
fn main() {
    let name = if std::env::var("CARGO_FEATURE_DEV").is_ok() { "dev" } else { "app" };
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    println!("cargo:rustc-link-arg-bins={dir}/res/{name}.o");
    println!("cargo:rerun-if-changed=res");
}
