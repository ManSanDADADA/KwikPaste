//! 截图扩展：常驻的 GPUI 子进程。主程序经 stdin / stdout 的长度前缀帧发命令、收请求，stdin 关闭时退出；
//! 日志写到 stderr，由主程序转进它的日志。空闲时没有窗口。
//!
//! 自测：`--selftest-*` 参数加环境变量 `KWIKPASTE_SELFTEST=1`，见 `selftest.rs`。

mod annotate;
mod capture;
mod editing;
mod geometry;
mod host;
mod keys;
mod layout;
mod overlay;
mod paragraphs;
mod scroll;
mod selftest;
mod stitch;
mod strings;
mod text_layer;

use std::io::Write as _;
use std::rc::Rc;

use gpui::{App, Application, Platform, QuitMode};

fn main() -> anyhow::Result<()> {
    log::set_logger(&LOGGER)?;
    log::set_max_level(log::LevelFilter::Info);
    let selftest = selftest::requested();
    let platform = create_platform()?;

    Application::with_platform(platform)
        .with_assets(kwikpaste_ui::Assets)
        .run(move |cx: &mut App| {
            // 空闲时没有窗口，不能随最后一个窗口关闭而退出。
            cx.set_quit_mode(QuitMode::Explicit);
            kwikpaste_ui::init(cx);
            #[cfg(target_os = "windows")]
            overlay::forward_hook_keys(cx);
            #[cfg(target_os = "macos")]
            {
                overlay::set_accessory();
                scroll::forward_hotkeys(cx);
            }
            host::serve(selftest.is_some(), cx);
            if let Some(request) = selftest {
                selftest::run(request, cx);
            }
        });
    Ok(())
}

#[cfg(target_os = "windows")]
fn create_platform() -> anyhow::Result<Rc<dyn Platform>> {
    Ok(Rc::new(gpui_windows::WindowsPlatform::new(false)?))
}

#[cfg(target_os = "macos")]
fn create_platform() -> anyhow::Result<Rc<dyn Platform>> {
    Ok(gpui_platform::current_platform(false))
}

/// 一行一条写到 stderr：本扩展的 info 及以上，依赖库只留警告和错误。
struct Logger;

static LOGGER: Logger = Logger;

impl log::Log for Logger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Warn || metadata.target().starts_with("kwikpaste")
    }

    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            // 写不进 stderr（主程序已退出）也不能 panic。
            let _ = writeln!(
                std::io::stderr().lock(),
                "{} {}: {}",
                record.level(),
                record.target(),
                record.args()
            );
        }
    }

    fn flush(&self) {}
}
