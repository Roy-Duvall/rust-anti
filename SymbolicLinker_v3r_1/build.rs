//! Embeds the application manifest and icon into the GUI binary *only*.
//!
//! This matters more than it looks. The previous build script used `winres`, which emits
//! `cargo:rustc-link-lib`, applying the `requireAdministrator` manifest to every target in
//! the package -- including the test harness. Cargo launches test binaries unelevated, so
//! `cargo test` died with `os error 740: The requested operation requires elevation` and no
//! automated test could ever run.
//!
//! `embed_resource::compile_for` emits `cargo:rustc-link-arg-bin=<name>=...` instead, which
//! cargo applies to that one binary target and not to `--lib`/`--test` harnesses.

use std::path::{Path, PathBuf};

const BIN_NAME: &str = "SymbolicLinker_v3r_1";

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest_dir = PathBuf::from(
        std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is always set by cargo"),
    );
    let out_dir =
        PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR is always set by cargo"));

    let manifest = manifest_dir.join("resources").join("app.manifest");
    let icon = manifest_dir.join("..").join("symlnk1.ico");

    assert!(
        manifest.exists(),
        "missing {}; the binary would silently ship without elevation",
        manifest.display()
    );

    // Resource script generated with absolute paths so it does not depend on rc.exe's
    // working directory. `1 24` is CREATEPROCESS_MANIFEST_RESOURCE_ID / RT_MANIFEST.
    let mut script = format!("1 24 \"{}\"\n", rc_escape(&manifest));
    if icon.exists() {
        script.push_str(&format!("1 ICON \"{}\"\n", rc_escape(&icon)));
    } else {
        println!("cargo:warning=icon not found at {}", icon.display());
    }

    let script_path = out_dir.join("app.rc");
    std::fs::write(&script_path, script).expect("failed to write generated app.rc");

    // `manifest_required` turns a missing resource compiler into a hard error rather than
    // letting a non-elevating executable ship, which the old `let _ = res.compile()` allowed.
    embed_resource::compile_for(&script_path, [BIN_NAME], embed_resource::NONE)
        .manifest_required()
        .expect("failed to embed the Windows application manifest");

    println!("cargo:rerun-if-changed={}", manifest.display());
    println!("cargo:rerun-if-changed={}", icon.display());
}

/// `rc.exe` treats `\` inside a quoted string as an escape character.
fn rc_escape(path: &Path) -> String {
    path.display().to_string().replace('\\', "\\\\")
}
