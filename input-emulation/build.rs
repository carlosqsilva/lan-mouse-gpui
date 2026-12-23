fn main() {
    // `cfg!(unix)` / `cfg!(target_os)` describe the host the build script runs on,
    // not the compilation target, so read Cargo's target cfg env vars instead.
    let unix =
        std::env::var("CARGO_CFG_TARGET_FAMILY").is_ok_and(|f| f.split(',').any(|f| f == "unix"));
    let macos = std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "macos");
    let libei = cfg!(feature = "libei");

    let libei = unix && !macos && libei;

    println!("cargo::rustc-check-cfg=cfg(libei)");

    if libei {
        println!("cargo::rustc-cfg=libei");
    }
}
