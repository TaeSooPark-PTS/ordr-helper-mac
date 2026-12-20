use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=src/machvm.c");
    println!("cargo:rerun-if-changed=src/menubar.m");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    let machvm_obj = out_dir.join("machvm.o");
    let menubar_obj = out_dir.join("menubar.o");
    let lib_path = out_dir.join("libmacos_bridge.a");

    let st1 = Command::new("clang")
        .args([
            "-O2",
            "-Wall",
            "-Werror",
            "-mmacosx-version-min=14.0",
            "-c",
            "src/machvm.c",
            "-o",
            machvm_obj.to_str().unwrap(),
        ])
        .status()
        .expect("failed to invoke clang on machvm.c");
    assert!(st1.success(), "clang failed on src/machvm.c");

    let st2 = Command::new("clang")
        .args([
            "-O2",
            "-fobjc-arc",
            "-Wall",
            "-Werror",
            "-mmacosx-version-min=14.0",
            "-c",
            "src/menubar.m",
            "-o",
            menubar_obj.to_str().unwrap(),
        ])
        .status()
        .expect("failed to invoke clang on menubar.m");
    assert!(st2.success(), "clang failed on src/menubar.m");

    let st3 = Command::new("ar")
        .args([
            "rcs",
            lib_path.to_str().unwrap(),
            machvm_obj.to_str().unwrap(),
            menubar_obj.to_str().unwrap(),
        ])
        .status()
        .expect("failed to invoke ar");
    assert!(st3.success(), "ar failed");

    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=macos_bridge");
    println!("cargo:rustc-link-lib=framework=Cocoa");
    println!("cargo:rustc-link-lib=framework=ApplicationServices");
    println!("cargo:rustc-link-lib=framework=WebKit");
    println!("cargo:rustc-link-lib=framework=Carbon");
}
