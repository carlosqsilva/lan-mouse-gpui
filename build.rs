use shadow_rs::ShadowBuilder;

fn main() {
    ShadowBuilder::builder()
        .deny_const(Default::default())
        .build()
        .expect("shadow build");

    // `cfg!(unix)` / `cfg!(target_os)` describe the host the build script runs on,
    // not the compilation target, so read Cargo's target cfg env vars instead.
    let unix =
        std::env::var("CARGO_CFG_TARGET_FAMILY").is_ok_and(|f| f.split(',').any(|f| f == "unix"));
    let macos = std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "macos");

    let libei_capture = cfg!(feature = "libei_capture");

    let libei_emulation = cfg!(feature = "libei_emulation");

    let libei_capture = unix && !macos && libei_capture;

    let libei_emulation = unix && !macos && libei_emulation;

    println!("cargo::rustc-check-cfg=cfg(libei_capture)");

    println!("cargo::rustc-check-cfg=cfg(libei_emulation)");

    if libei_capture {
        println!("cargo::rustc-cfg=libei_capture");
    }

    if libei_emulation {
        println!("cargo::rustc-cfg=libei_emulation");
    }
}
