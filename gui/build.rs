//! Embeds the program icon (Explorer, taskbar) into rustreesize-gui.exe.
fn main() {
    println!("cargo:rerun-if-changed=assets/rustreesize.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/rustreesize.ico");
        res.set("FileDescription", "rustreesize – disk usage map");
        res.set("ProductName", "RusTreeSize");
        res.compile().expect("icon resource");
    }
}
