fn main() {
    println!("cargo:rerun-if-changed=icons/icon.ico");
    println!("cargo:rerun-if-changed=icons/icon.png");
    #[cfg(target_os = "macos")]
    compile_macos_widget_bridge();
    #[cfg(target_os = "macos")]
    compile_smapp_bridge();
    #[cfg(target_os = "macos")]
    compile_folder_icon_bridge();
    tauri_build::build()
}

/// Compiles the SMAppService Objective-C bridge (login items with proper
/// app icon/name in System Settings) and links it into the binary.
#[cfg(target_os = "macos")]
fn compile_smapp_bridge() {
    use std::path::PathBuf;
    use std::process::Command;

    let m_src = PathBuf::from("macos-native/smapp.m");
    println!("cargo:rerun-if-changed={}", m_src.display());

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let obj_path = out_dir.join("smapp.o");
    let lib_path = out_dir.join("libsmapp.a");

    let target_arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_else(|_| "arm64".into());
    let clang_arch = match target_arch.as_str() {
        "aarch64" => "arm64",
        "x86_64" => "x86_64",
        other => other,
    };
    let clang_target = format!("{clang_arch}-apple-macos13.0");

    let status = Command::new("clang")
        .args([
            "-c",
            "-O",
            "-fobjc-arc",
            "-fmodules",
            "-target",
            &clang_target,
            "-mmacosx-version-min=13.0",
            "-o",
            obj_path.to_str().unwrap(),
            m_src.to_str().unwrap(),
        ])
        .status()
        .expect("failed to invoke clang");
    assert!(status.success(), "clang failed compiling smapp.m");

    let ar_status = Command::new("ar")
        .args(["rcs", lib_path.to_str().unwrap(), obj_path.to_str().unwrap()])
        .status()
        .expect("failed to invoke ar");
    assert!(ar_status.success(), "ar failed creating libsmapp.a");

    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=smapp");
    println!("cargo:rustc-link-lib=framework=ServiceManagement");
    println!("cargo:rustc-link-lib=framework=Foundation");
}

#[cfg(target_os = "macos")]
fn compile_folder_icon_bridge() {
    use std::path::PathBuf;
    use std::process::Command;

    let m_src = PathBuf::from("macos-native/folder_icon.m");
    println!("cargo:rerun-if-changed={}", m_src.display());

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let obj_path = out_dir.join("folder_icon.o");
    let lib_path = out_dir.join("libfolder_icon.a");

    let target_arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_else(|_| "arm64".into());
    let clang_arch = match target_arch.as_str() {
        "aarch64" => "arm64",
        "x86_64" => "x86_64",
        other => other,
    };
    let clang_target = format!("{clang_arch}-apple-macos13.0");

    let status = Command::new("clang")
        .args([
            "-c",
            "-O",
            "-fobjc-arc",
            "-fmodules",
            "-target",
            &clang_target,
            "-mmacosx-version-min=13.0",
            "-o",
            obj_path.to_str().unwrap(),
            m_src.to_str().unwrap(),
        ])
        .status()
        .expect("failed to invoke clang");
    assert!(status.success(), "clang failed compiling folder_icon.m");

    let ar_status = Command::new("ar")
        .args(["rcs", lib_path.to_str().unwrap(), obj_path.to_str().unwrap()])
        .status()
        .expect("failed to invoke ar");
    assert!(ar_status.success(), "ar failed creating libfolder_icon.a");

    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=folder_icon");
    println!("cargo:rustc-link-lib=framework=AppKit");
    println!("cargo:rustc-link-lib=framework=UniformTypeIdentifiers");
    println!("cargo:rustc-link-lib=framework=Foundation");
}

#[cfg(target_os = "macos")]
fn compile_macos_widget_bridge() {
    use std::path::PathBuf;
    use std::process::Command;

    let swift_src = PathBuf::from("macos-widget/widget_bridge.swift");
    println!("cargo:rerun-if-changed={}", swift_src.display());

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let obj_path = out_dir.join("widget_bridge.o");
    let lib_path = out_dir.join("libwidget_bridge.a");

    let target_arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_else(|_| "arm64".into());
    let swift_arch = match target_arch.as_str() {
        "aarch64" => "arm64",
        "x86_64" => "x86_64",
        other => other,
    };
    let target_triple = format!("{swift_arch}-apple-macosx13.0");

    let status = Command::new("swiftc")
        .args([
            "-c",
            "-parse-as-library",
            "-O",
            "-target",
            &target_triple,
            "-o",
            obj_path.to_str().unwrap(),
            swift_src.to_str().unwrap(),
        ])
        .status()
        .expect("failed to invoke swiftc");
    assert!(
        status.success(),
        "swiftc failed compiling widget_bridge.swift"
    );

    let ar_status = Command::new("ar")
        .args([
            "rcs",
            lib_path.to_str().unwrap(),
            obj_path.to_str().unwrap(),
        ])
        .status()
        .expect("failed to invoke ar");
    assert!(ar_status.success(), "ar failed creating libwidget_bridge.a");

    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=widget_bridge");
    println!("cargo:rustc-link-lib=framework=Foundation");
    println!("cargo:rustc-link-lib=framework=WidgetKit");
    println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
}
