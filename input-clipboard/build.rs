fn main() {
    // `cfg!(unix)` / `cfg!(target_os)` describe the host the build script runs on,
    // not the compilation target, so read Cargo's target cfg env vars instead.
    let unix =
        std::env::var("CARGO_CFG_TARGET_FAMILY").is_ok_and(|f| f.split(',').any(|f| f == "unix"));
    let macos = std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "macos");
    let wayland = cfg!(feature = "wayland");

    let wayland = unix && !macos && wayland;

    println!("cargo::rustc-check-cfg=cfg(wayland)");

    if wayland {
        println!("cargo::rustc-cfg=wayland");
    }
}
