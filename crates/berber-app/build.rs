fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let icon = "../../assets/icons/berber.ico";
        println!("cargo:rerun-if-changed={icon}");
        // GPUI loads the window and taskbar icon from resource id 1, which set_icon uses.
        winresource::WindowsResource::new()
            .set_icon(icon)
            .compile()
            .expect("could not embed the Windows icon");
    }
}
