//! Puts the icon and the version into the Windows executable; does nothing for other systems.

use std::env;
use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let var = |name: &str| env::var(name).unwrap();
    let dir = Path::new(&var("CARGO_MANIFEST_DIR")).join("../../packaging/windows");
    let rc = dir.join("openidea-gpui.rc");
    println!("cargo:rerun-if-changed={}", rc.display());
    println!("cargo:rerun-if-changed={}", dir.join("AppIcon.ico").display());
    let numbers = ["MAJOR", "MINOR", "PATCH"].map(|part| var(&format!("CARGO_PKG_VERSION_{part}"))).join(",");
    // A header, as the resource compilers disagree on the quotes of a macro given on the command line.
    let header = format!("#define VERSION \"{}\"\n#define VERSION_NUMBERS {numbers},0\n", var("CARGO_PKG_VERSION"));
    std::fs::write(Path::new(&var("OUT_DIR")).join("version.h"), header).unwrap();
    embed_resource::compile_for(&rc, ["openidea-gpui"], embed_resource::ParamsIncludeDirs([&dir]))
        .manifest_required()
        .unwrap();
}
