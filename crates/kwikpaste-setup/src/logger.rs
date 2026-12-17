//! 安装和卸载共用的日志：`%LOCALAPPDATA%\<identifier>\logs\setup.log`，超过 1 MB 先截断。
//! 每条日志单独打开、追加、关闭：卸载删数据目录时没有句柄挡着。

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::PathBuf;

use windows::Win32::System::SystemInformation::GetLocalTime;

const MAX_LEN: u64 = 1 << 20;

struct FileLogger {
    path: PathBuf,
}

impl log::Log for FileLogger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::Level::Info
    }

    fn log(&self, record: &log::Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        // SAFETY: 无参数，返回本地时间。
        let now = unsafe { GetLocalTime() };
        let line = format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03} [{}] {} {}: {}\r\n",
            now.wYear,
            now.wMonth,
            now.wDay,
            now.wHour,
            now.wMinute,
            now.wSecond,
            now.wMilliseconds,
            std::process::id(),
            record.level(),
            record.target(),
            record.args()
        );
        if let Some(parent) = self.path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(mut file) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        {
            let _ = file.write_all(line.as_bytes());
        }
    }

    fn flush(&self) {}
}

/// 日志文件路径。
pub fn path(identifier: &str) -> Option<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA")?;
    Some(
        PathBuf::from(local)
            .join(identifier)
            .join("logs")
            .join("setup.log"),
    )
}

/// 装上日志。重复调用或拿不到路径时什么都不做。
pub fn init(identifier: &str) {
    let Some(path) = path(identifier) else {
        return;
    };
    if fs::metadata(&path).is_ok_and(|meta| meta.len() > MAX_LEN) {
        let _ = fs::write(&path, b"");
    }
    if log::set_boxed_logger(Box::new(FileLogger { path })).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
}
