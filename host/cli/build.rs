// SPDX-License-Identifier: GPL-3.0-only

//! Gives `cyd-host.exe` its manifest, so a hook never opens a console window.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=cyd-host.exe.manifest");
    let target = |name| std::env::var(name).unwrap_or_default();
    // Only the Microsoft linker takes these.
    if target("CARGO_CFG_TARGET_OS") == "windows" && target("CARGO_CFG_TARGET_ENV") == "msvc" {
        let dir = target("CARGO_MANIFEST_DIR");
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{dir}/cyd-host.exe.manifest");
    }
}
