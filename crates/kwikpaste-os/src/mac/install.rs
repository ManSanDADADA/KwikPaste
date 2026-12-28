//! 从磁盘映像里直接打开快贴时，把它装进「应用程序」（界面见 kwikpaste-app 的 `setup_mac`）；
//! 卸载时把它移到废纸篓。

use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use std::{fs, io, thread};

use objc2::rc::autoreleasepool;
use objc2_app_kit::NSRunningApplication;
use objc2_foundation::{NSFileManager, NSString, NSURL};

/// 请正在运行的快贴退出后等这么久。
const QUIT_TIMEOUT: Duration = Duration::from_secs(5);

/// 一个应用包。
pub struct Bundle {
    pub path: PathBuf,
    pub id: String,
    pub version: String,
}

impl Bundle {
    fn read(path: PathBuf) -> Option<Self> {
        let info = plist::Value::from_file(path.join("Contents/Info.plist")).ok()?;
        let text = |key: &str| {
            info.as_dictionary()?
                .get(key)?
                .as_string()
                .map(str::to_owned)
        };
        Some(Self {
            id: text("CFBundleIdentifier")?,
            version: text("CFBundleShortVersionString")?,
            path,
        })
    }
}

/// 正在只读的卷上运行时返回自己的应用包：打开的磁盘映像，或系统给带隔离标记的应用另挂的随机路径
/// （App Translocation）。这两种地方不能更新，路径下次也不一样。
pub fn needs_installing() -> Option<Bundle> {
    let bundle = running_bundle()?;
    if !on_read_only_volume(&bundle) {
        return None;
    }
    Bundle::read(bundle)
}

/// 正在运行的应用包；直接运行可执行文件（开发构建）时没有。
pub fn running_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let bundle = exe.ancestors().nth(3)?;
    (bundle.extension()? == "app").then(|| bundle.to_path_buf())
}

/// 把应用包移到废纸篓；正在运行的应用也可以移。错误是系统给的、已本地化的说明。
pub fn move_to_trash(bundle: &Path) -> io::Result<()> {
    let path = NSString::from_str(&bundle.to_string_lossy());
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&NSURL::fileURLWithPath(&path), None)
        .map_err(|err| io::Error::other(err.localizedDescription().to_string()))
}

fn on_read_only_volume(path: &Path) -> bool {
    let Ok(path) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: statfs 是纯数据，全零有效；路径以 0 结尾。
    unsafe {
        let mut volume: libc::statfs = std::mem::zeroed();
        libc::statfs(path.as_ptr(), &mut volume) == 0
            && volume.f_flags & libc::MNT_RDONLY as u32 != 0
    }
}

/// 装到哪里：`/Applications`；写不进去，或者已经装在自己的 `~/Applications` 里时用后者。
pub fn destination(bundle: &Bundle) -> io::Result<PathBuf> {
    let name = bundle
        .path
        .file_name()
        .ok_or_else(|| io::Error::other("the app bundle has no name"))?;
    let shared = Path::new("/Applications");
    let own = std::env::home_dir().map(|home| home.join("Applications").join(name));
    match own {
        Some(own) if own.exists() || !writable(shared) => Ok(own),
        _ => Ok(shared.join(name)),
    }
}

fn writable(dir: &Path) -> bool {
    CString::new(dir.as_os_str().as_bytes())
        // SAFETY: 路径以 0 结尾。
        .is_ok_and(|dir| unsafe { libc::access(dir.as_ptr(), libc::W_OK) } == 0)
}

/// 已经装在 `path` 的那一份。
pub fn installed(path: &Path) -> Option<Bundle> {
    Bundle::read(path.to_path_buf())
}

/// 请正在运行的快贴退出，再把 `bundle` 装到 `destination`。快贴没有退出时返回 `ResourceBusy`。
/// 在后台线程调用。
pub fn install(bundle: &Bundle, destination: &Path) -> io::Result<()> {
    quit_running(&bundle.id)?;
    replace(&bundle.path, destination)
}

fn quit_running(id: &str) -> io::Result<()> {
    let own = std::process::id() as libc::pid_t;
    let running: Vec<libc::pid_t> = autoreleasepool(|_| {
        NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(id))
            .iter()
            .filter(|app| app.processIdentifier() != own)
            .map(|app| {
                app.terminate();
                app.processIdentifier()
            })
            .collect()
    });
    let deadline = Instant::now() + QUIT_TIMEOUT;
    // SAFETY: 信号 0 只查进程还在不在。
    while running
        .iter()
        .any(|&pid| unsafe { libc::kill(pid, 0) } == 0)
    {
        if Instant::now() > deadline {
            return Err(io::ErrorKind::ResourceBusy.into());
        }
        thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// 先复制到旁边再改名换上，中途失败时原来的版本还在。隔离标记不带过去：用户已经同意打开这个应用，
/// 带着它装好后还会再问一次。
fn replace(source: &Path, destination: &Path) -> io::Result<()> {
    let beside = |suffix: &str| {
        let mut name = destination.as_os_str().to_owned();
        name.push(suffix);
        PathBuf::from(name)
    };
    let (staged, previous) = (beside(".new"), beside(".previous"));
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)?;
    }
    for leftover in [&staged, &previous] {
        if leftover.exists() {
            fs::remove_dir_all(leftover)?;
        }
    }

    run(Command::new("/usr/bin/ditto").args([source, &staged]))?;
    // `ditto --noqtn` 仍会把标记当扩展属性复制过去。
    run(Command::new("/usr/bin/xattr")
        .args(["-dr", "com.apple.quarantine"])
        .arg(&staged))?;
    let replacing = destination.exists();
    if replacing {
        fs::rename(destination, &previous)?;
    }
    if let Err(err) = fs::rename(&staged, destination) {
        if replacing {
            fs::rename(&previous, destination)?;
        }
        return Err(err);
    }
    if replacing && let Err(err) = fs::remove_dir_all(&previous) {
        log::warn!("the previous app {previous:?} could not be removed: {err}");
    }
    Ok(())
}

/// 打开装好的那一份。安装界面和它是同一个应用，不加 `-n` 只会切回安装界面。
pub fn launch(path: &Path) -> io::Result<()> {
    run(Command::new("/usr/bin/open").arg("-n").arg(path))
}

fn run(command: &mut Command) -> io::Result<()> {
    let output = command.output()?;
    if output.status.success() {
        return Ok(());
    }
    Err(io::Error::other(
        String::from_utf8_lossy(&output.stderr).trim().to_owned(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacing_leaves_one_app_without_the_quarantine_mark() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("image/KwikPaste.app");
        let destination = dir.path().join("Applications/KwikPaste.app");
        let write = |version: &str| {
            fs::create_dir_all(source.join("Contents")).unwrap();
            let info = source.join("Contents/Info.plist");
            fs::write(
                &info,
                format!(
                    "<plist version=\"1.0\"><dict><key>CFBundleIdentifier</key><string>test</string>\
                     <key>CFBundleShortVersionString</key><string>{version}</string></dict></plist>"
                ),
            )
            .unwrap();
            for path in [&source, &info] {
                run(Command::new("/usr/bin/xattr")
                    .args(["-w", "com.apple.quarantine", "0081;0;test;"])
                    .arg(path))
                .unwrap();
            }
        };

        for version in ["2.0.0", "2.1.0"] {
            write(version);
            replace(&source, &destination).unwrap();

            assert_eq!(installed(&destination).unwrap().version, version);
            let marks = Command::new("/usr/bin/xattr")
                .arg("-r")
                .arg(&destination)
                .output()
                .unwrap();
            let marks = String::from_utf8_lossy(&marks.stdout);
            assert!(!marks.contains("quarantine"), "{marks}");
        }
        assert_eq!(
            fs::read_dir(destination.parent().unwrap()).unwrap().count(),
            1
        );
    }
}
