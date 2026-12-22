//! Embeds the program icon (terminal) into rustreesize.exe.
fn main() {
    println!("cargo:rerun-if-changed=assets/rustreesize-cli.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/rustreesize-cli.ico");
        res.set("FileDescription", "rustreesize – disk snapshots (CLI)");
        res.set("ProductName", "RusTreeSize");
        res.compile().expect("icon resource");
    }
}
