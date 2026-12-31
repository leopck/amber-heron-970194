//! Embeds the app icon in Windows builds: gpui gives windows and the taskbar the exe's icon resource 1.

use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_icon();
    }
}

fn embed_icon() {
    let manifest_dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    let icon = manifest_dir.join("../../packaging/windows/agenthub.ico");
    println!("cargo:rerun-if-changed={}", icon.display());
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    let rc_file = out_dir.join("agenthub.rc");
    std::fs::write(&rc_file, resource_script(&icon)).unwrap_or_else(|e| panic!("writing {}: {e}", rc_file.display()));
    embed_resource::compile(&rc_file, embed_resource::NONE)
        .manifest_optional()
        .unwrap_or_else(|e| panic!("embedding the app icon: {e}"));
}

/// The resource script naming the icon by its full path, with forward slashes, which both rc.exe and
/// packaging/windows/rc.py read.
fn resource_script(icon: &Path) -> String {
    let path = icon.display().to_string().replace('\\', "/");
    format!("1 ICON \"{path}\"\n")
}
