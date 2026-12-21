use std::env;
use std::path::PathBuf;
use std::process::Command;

/// Native sources compiled into `libmacos_bridge.a` (macOS only).
const C_SOURCES: &[&str] = &["src/machvm.c"];
const OBJC_SOURCES: &[&str] = &[
    "src/menubar.m",
    "src/menubar_i18n.m",
    "src/menubar_overlay.m",
    "src/menubar_clears.m",
    "src/clear_history.m",
    "src/menubar_chat.m",
    "src/menubar_login.m",
    "src/menubar_guard.m",
];

fn main() {
    println!("cargo:rerun-if-changed=src/menubar_internal.h");
    println!("cargo:rerun-if-changed=src/clear_history.h");
    for src in C_SOURCES.iter().chain(OBJC_SOURCES) {
        println!("cargo:rerun-if-changed={}", src);
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    // Single source of truth for the version shown in the UI: Cargo.toml.
    let version_define = format!(
        "-DORDR_VERSION=\"{}\"",
        env::var("CARGO_PKG_VERSION").expect("CARGO_PKG_VERSION not set")
    );

    // clang defaults to the build host even when Cargo is cross-compiling.
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").unwrap().as_str() {
        "aarch64" => "arm64",
        "x86_64" => "x86_64",
        other => panic!("unsupported macOS architecture: {other}"),
    };
    let mut objects = Vec::new();
    for (src, is_objc) in C_SOURCES
        .iter()
        .map(|s| (*s, false))
        .chain(OBJC_SOURCES.iter().map(|s| (*s, true)))
    {
        let stem = PathBuf::from(src)
            .file_stem()
            .expect("source has no file name")
            .to_string_lossy()
            .into_owned();
        let obj = out_dir.join(format!("{}.o", stem));
        let mut cmd = Command::new("clang");
        cmd.args([
            "-arch",
            arch,
            "-O2",
            "-Wall",
            "-Werror",
            "-mmacosx-version-min=14.0",
        ]);
        if is_objc {
            cmd.arg("-fobjc-arc");
            cmd.arg(&version_define);
        }
        cmd.args(["-c", src, "-o"]).arg(&obj);
        let status = cmd
            .status()
            .unwrap_or_else(|e| panic!("failed to invoke clang on {}: {}", src, e));
        assert!(status.success(), "clang failed on {}", src);
        objects.push(obj);
    }

    let lib_path = out_dir.join("libmacos_bridge.a");
    let _ = std::fs::remove_file(&lib_path);
    let st = Command::new("ar")
        .arg("rcs")
        .arg(&lib_path)
        .args(&objects)
        .status()
        .expect("failed to invoke ar");
    assert!(st.success(), "ar failed");

    println!("cargo:rustc-link-search=native={}", out_dir.display());
    // Overlay and Clears only define Objective-C categories. No C symbol pulls them in.
    println!("cargo:rustc-link-lib=static:+whole-archive=macos_bridge");
    println!("cargo:rustc-link-lib=framework=Cocoa");
    println!("cargo:rustc-link-lib=framework=UniformTypeIdentifiers");
    println!("cargo:rustc-link-lib=framework=ApplicationServices");
    println!("cargo:rustc-link-lib=framework=WebKit");
    println!("cargo:rustc-link-lib=framework=Carbon");
    println!("cargo:rustc-link-lib=framework=ServiceManagement");
    println!("cargo:rustc-link-lib=framework=IOKit");
    // System compression libraries shipped in the macOS SDK (0 external crates).
    println!("cargo:rustc-link-lib=z");
    println!("cargo:rustc-link-lib=bz2");
}
