// Windows: puts the icon (and name) into sift-app.exe. Elsewhere, nothing.
fn main() {
    println!("cargo:rerun-if-changed=../../packaging/icons/sift.ico");
    println!("cargo:rerun-if-env-changed=SIFT_READ_ONLY");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../packaging/icons/sift.ico");
        res.set("ProductName", "sift");
        res.set("FileDescription", "sift: see what fills your disk");
        res.compile().expect("embedding the Windows icon");
    }
}
