//! Gives the Windows executable its icon and version info, so Explorer, the
//! taskbar and Alt-Tab show the app's icon. The .ico comes from
//! scripts/build-app-icon.py.

fn main() {
    println!("cargo:rerun-if-changed=../../packaging/windows/neovim-gpui.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../packaging/windows/neovim-gpui.ico");
        res.set("ProductName", "Neovim GPUI");
        res.set("FileDescription", "Neovim GPUI");
        res.compile()
            .expect("embed the Windows icon (needs the Windows SDK's rc.exe)");
    }
}
