fn main() {
    // sqlx::migrate! 只跟踪已有的迁移文件；新增迁移文件时也要重新编译。
    println!("cargo:rerun-if-changed=migrations");

    // 仅 Windows 本地包使用随包构建的扩展，正式发布仍使用独立分发的版本。
    println!("cargo:rustc-check-cfg=cfg(kwikpaste_local_extensions)");
    println!("cargo:rerun-if-env-changed=KWIKPASTE_LOCAL_EXTENSIONS");
    println!("cargo:rerun-if-env-changed=KWIKPASTE_OFFICIAL_BUILD");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var_os("KWIKPASTE_OFFICIAL_BUILD").is_none()
        && std::env::var("KWIKPASTE_LOCAL_EXTENSIONS").as_deref() == Ok("1")
    {
        println!("cargo:rustc-cfg=kwikpaste_local_extensions");
    }
}
