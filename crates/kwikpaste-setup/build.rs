//! 外壳（`kwikpaste-setup.exe`，也就是安装包和 uninstall.exe 的本体）的 Windows 资源：
//! 图标、VERSIONINFO 和 manifest（asInvoker + comctl32 v6）。`pack` 不需要资源。
//!
//! release 构建必须带 `+crt-static`：外壳在没装 VC++ 运行库的电脑上也要能跑。

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;

const ICON: &str = "../kwikpaste-app/assets/icons/icon.ico";
const MANIFEST: &str = "setup.manifest";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={ICON}");
    println!("cargo:rerun-if-changed={MANIFEST}");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    require_static_crt();

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let version = env::var("CARGO_PKG_VERSION").expect("CARGO_PKG_VERSION");
    let rc = resource_script(
        &manifest_dir.join(ICON).display().to_string(),
        &manifest_dir.join(MANIFEST).display().to_string(),
        &version,
    );
    let rc_path = out_dir.join("setup.rc");
    fs::write(&rc_path, rc).expect("failed to write setup.rc");

    embed_resource::compile_for(&rc_path, ["kwikpaste-setup"], embed_resource::NONE)
        .manifest_required()
        .expect("failed to compile the Windows resources");
}

fn require_static_crt() {
    if env::var("PROFILE").as_deref() != Ok("release") {
        return;
    }
    let features = env::var("CARGO_CFG_TARGET_FEATURE").unwrap_or_default();
    if features.split(',').any(|feature| feature == "crt-static") {
        return;
    }

    panic!(
        "Windows release builds of kwikpaste-setup must link the C runtime statically. Set \
         CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS / CARGO_TARGET_AARCH64_PC_WINDOWS_MSVC_RUSTFLAGS \
         to `-C target-feature=+crt-static`."
    );
}

fn resource_script(icon: &str, manifest: &str, version: &str) -> String {
    let core = version.split(['-', '+']).next().unwrap_or(version);
    let mut parts: Vec<u16> = core
        .split('.')
        .map(|part| part.parse().expect("CARGO_PKG_VERSION is not semver"))
        .collect();
    parts.resize(4, 0);
    let numeric = parts
        .iter()
        .map(u16::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let dotted = parts
        .iter()
        .map(u16::to_string)
        .collect::<Vec<_>>()
        .join(".");
    let strings = [
        ("CompanyName", "fastthree"),
        ("FileDescription", "KwikPaste Setup"),
        ("FileVersion", dotted.as_str()),
        ("InternalName", "kwikpaste-setup"),
        ("LegalCopyright", "Copyright 2026 FastThree"),
        ("OriginalFilename", "kwikpaste-setup.exe"),
        ("ProductName", "KwikPaste"),
        ("ProductVersion", version),
    ];

    let mut rc = String::new();
    let _ = writeln!(rc, "1 ICON \"{}\"", rc_escape(icon));
    let _ = writeln!(rc, "1 24 \"{}\"", rc_escape(manifest));
    let _ = writeln!(rc);
    let _ = writeln!(rc, "1 VERSIONINFO");
    let _ = writeln!(rc, "FILEVERSION {numeric}");
    let _ = writeln!(rc, "PRODUCTVERSION {numeric}");
    let _ = writeln!(rc, "FILEFLAGSMASK 0x3fL");
    let _ = writeln!(rc, "FILEFLAGS 0x0L");
    let _ = writeln!(rc, "FILEOS 0x40004L");
    let _ = writeln!(rc, "FILETYPE 0x1L");
    let _ = writeln!(rc, "FILESUBTYPE 0x0L");
    let _ = writeln!(rc, "BEGIN");
    let _ = writeln!(rc, "  BLOCK \"StringFileInfo\"");
    let _ = writeln!(rc, "  BEGIN");
    let _ = writeln!(rc, "    BLOCK \"040904b0\"");
    let _ = writeln!(rc, "    BEGIN");
    for (key, value) in strings {
        let _ = writeln!(rc, "      VALUE \"{key}\", \"{}\"", rc_escape(value));
    }
    let _ = writeln!(rc, "    END");
    let _ = writeln!(rc, "  END");
    let _ = writeln!(rc, "  BLOCK \"VarFileInfo\"");
    let _ = writeln!(rc, "  BEGIN");
    let _ = writeln!(rc, "    VALUE \"Translation\", 0x409, 1200");
    let _ = writeln!(rc, "  END");
    let _ = writeln!(rc, "END");
    rc
}

/// rc.exe 的字符串字面量：反斜杠要写两次，双引号写成两个双引号。
fn rc_escape(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\"\"")
}
