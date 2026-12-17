//! 外壳兼卸载程序：尾部带安装数据时是安装包，带清单时是 uninstall.exe（见 crate 文档）。

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

#[cfg(target_os = "windows")]
mod stub;

fn main() {
    #[cfg(target_os = "windows")]
    std::process::exit(stub::run());
}
