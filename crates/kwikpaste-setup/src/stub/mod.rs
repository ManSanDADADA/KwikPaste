//! 外壳的流程（设计稿第 1 节「进程关系与权限」、第 5 节「卸载」）。
//!
//! 安装：最初启动的外壳始终是父进程并以普通权限收尾——解压、按需提权运行安装界面或静默安装、
//! 成功后以普通权限启动快贴、删临时目录。卸载：拷到临时目录再运行，确认后调用引擎。

mod dialogs;
mod strings;

use std::fs;
use std::os::windows::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use kwikpaste_setup::cli::{self, Options};
use kwikpaste_setup::detect::{self, Installed};
use kwikpaste_setup::install::{self, Source};
use kwikpaste_setup::manifest::{Identity, Manifest, PLAN_FILE, STUB_FILE};
use kwikpaste_setup::payload::{self, Corrupt, Embedded};
use kwikpaste_setup::plan::Plan;
use kwikpaste_setup::registry::{Scope, SystemRegistry};
use kwikpaste_setup::{
    Cancelled, EXIT_CANCELLED, EXIT_ELEVATION_REQUIRED, EXIT_FAILED, EXIT_OLD_WINDOWS,
    StillRunning, logger, process, uninstall,
};
use windows::Win32::System::Environment::GetCommandLineW;

use strings::Text;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn run() -> i32 {
    // SAFETY: 返回进程自己的命令行缓冲区，只读。
    let line = unsafe { GetCommandLineW().to_string() }.unwrap_or_default();
    let options = cli::parse_command_line(&line);
    let text = Text::new(kwikpaste_setup::system_is_chinese());
    let Ok(me) = std::env::current_exe() else {
        return EXIT_FAILED;
    };

    // 提权重跑的静默安装：临时目录里的光外壳，文件已经解压好。
    if let Some(dir) = options.extracted.clone() {
        return elevated_silent(&dir, &options);
    }
    match payload::inspect(&me) {
        Ok(Embedded::Setup { stub_len, data_len }) => {
            setup(&me, stub_len, data_len, &options, &text)
        }
        Ok(Embedded::Uninstall { manifest }) => uninstall_entry(&me, &manifest, &options, &text),
        Ok(Embedded::Bare) | Err(_) => {
            if !options.silent {
                dialogs::error(text.setup_title(), text.corrupt());
            }
            EXIT_FAILED
        }
    }
}

fn reason(error: &anyhow::Error, text: &Text) -> String {
    if error.is::<StillRunning>() {
        return text.still_running().to_owned();
    }
    if error.is::<Corrupt>() {
        return text.corrupt().to_owned();
    }
    error.root_cause().to_string()
}

fn windows_build() -> u32 {
    windows_registry::LOCAL_MACHINE
        .open(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion")
        .and_then(|key| key.get_string("CurrentBuildNumber"))
        .ok()
        .and_then(|build| build.trim().parse().ok())
        .unwrap_or(u32::MAX)
}

fn temp_dir(prefix: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.subsec_nanos());
    std::env::temp_dir().join(format!("{prefix}-{}-{nanos:x}", std::process::id()))
}

/// 子进程刚退出时文件可能还被占着，重试几次。
fn remove_dir_retry(dir: &Path) {
    for _ in 0..10 {
        if fs::remove_dir_all(dir).is_ok() || !dir.exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    log::warn!("could not delete {dir:?}");
}

fn setup(me: &Path, stub_len: u64, data_len: u64, options: &Options, text: &Text) -> i32 {
    let manifest = match payload::read_manifest(me, stub_len, data_len) {
        Ok(manifest) => manifest,
        Err(_) => {
            if !options.silent {
                dialogs::error(text.setup_title(), text.corrupt());
            }
            return EXIT_FAILED;
        }
    };
    logger::init(&manifest.identity.identifier);
    log::info!(
        "setup {} started from {me:?}: {}",
        manifest.version,
        cli::passthrough(options)
    );
    if !options.unknown.is_empty() {
        log::info!("ignored arguments: {:?}", options.unknown);
    }
    if windows_build() < manifest.min_build {
        log::error!(
            "Windows build {} is older than {}",
            windows_build(),
            manifest.min_build
        );
        if !options.silent {
            dialogs::error(text.setup_title(), text.old_windows());
        }
        return EXIT_OLD_WINDOWS;
    }

    let temp = temp_dir("kwikpaste-setup");
    let code = match payload::extract(me, stub_len, data_len, &temp) {
        Ok(manifest) => install_from(&temp, &manifest, options),
        Err(error) => {
            log::error!("extracting failed: {error:#}");
            if !options.silent {
                dialogs::error(
                    text.setup_title(),
                    &text.setup_failed(&reason(&error, text)),
                );
            }
            EXIT_FAILED
        }
    };
    remove_dir_retry(&temp);
    log::info!("setup finished with {code}");
    code
}

fn install_from(temp: &Path, manifest: &Manifest, options: &Options) -> i32 {
    let identity = &manifest.identity;
    let installed = detect::detect(identity, &SystemRegistry);
    let target = Plan::unattended(identity, options, installed.as_ref());
    let needs_admin = !process::is_elevated()
        && (target.scope == Scope::AllUsers || !process::dir_writable(&target.dir));
    log::info!(
        "installed: {installed:?}; target {:?} ({:?}); needs admin: {needs_admin}",
        target.dir,
        target.scope
    );

    let code = if options.silent {
        if needs_admin {
            let parameters = format!(
                "{} --extracted {}",
                cli::passthrough(options),
                cli::quote(&temp.display().to_string())
            );
            run_elevated(&temp.join(STUB_FILE), &parameters)
        } else {
            install_silently(temp, options)
        }
    } else {
        let child = temp.join(identity.exe_name());
        let parameters = format!("--setup {}", cli::passthrough(options));
        let mut code = if needs_admin {
            run_elevated(&child, &parameters)
        } else {
            process::run_and_wait(&child, &parameters).unwrap_or_else(|error| {
                log::error!("{error:#}");
                EXIT_FAILED
            })
        };
        if code == EXIT_ELEVATION_REQUIRED {
            let parameters = format!(
                "--setup --plan {} {}",
                cli::quote(&temp.join(PLAN_FILE).display().to_string()),
                cli::passthrough(options)
            );
            code = run_elevated(&child, &parameters);
        }
        code
    };
    if code == 0 {
        launch_installed(identity, options);
    }
    code
}

fn run_elevated(program: &Path, parameters: &str) -> i32 {
    match process::run_elevated(program, parameters, true) {
        Ok(code) => code.unwrap_or(EXIT_FAILED),
        Err(error) if error.is::<Cancelled>() => {
            log::info!("the elevation prompt was cancelled");
            EXIT_CANCELLED
        }
        Err(error) => {
            log::error!("{error:#}");
            EXIT_FAILED
        }
    }
}

fn install_silently(dir: &Path, options: &Options) -> i32 {
    let source = match Source::load(dir) {
        Ok(source) => source,
        Err(error) => {
            log::error!("{error:#}");
            return EXIT_FAILED;
        }
    };
    let installed: Option<Installed> = detect::detect(&source.manifest.identity, &SystemRegistry);
    let plan = Plan::unattended(&source.manifest.identity, options, installed.as_ref());
    match install::install(
        &source,
        &plan,
        &SystemRegistry,
        installed.as_ref(),
        &mut |_| {},
    ) {
        Ok(()) => 0,
        Err(error) => {
            log::error!("installing failed: {error:#}");
            EXIT_FAILED
        }
    }
}

fn elevated_silent(dir: &Path, options: &Options) -> i32 {
    if let Ok(manifest) = Manifest::load(&dir.join(kwikpaste_setup::manifest::MANIFEST_FILE)) {
        logger::init(&manifest.identity.identifier);
    }
    log::info!("elevated silent install from {dir:?}");
    install_silently(dir, options)
}

/// 以普通权限启动装好的快贴：`/S`、`/P` 只在带 `/R` 时启动（带上 `/ARGS`），交互安装完成总会启动。
fn launch_installed(identity: &Identity, options: &Options) {
    if !options.interactive() && !options.restart {
        return;
    }
    let Some(installed) = detect::detect(identity, &SystemRegistry) else {
        log::warn!("the new installation was not found; not starting it");
        return;
    };
    let exe = installed.dir.join(identity.exe_name());
    let parameters = options.args.clone().unwrap_or_default();
    log::info!("starting {exe:?} {parameters}");
    if let Err(error) = process::spawn(&exe, &parameters) {
        log::error!("{error:#}");
    }
}

fn uninstall_entry(me: &Path, manifest: &Manifest, options: &Options, text: &Text) -> i32 {
    let identity = &manifest.identity;
    logger::init(&identity.identifier);
    log::info!(
        "uninstaller started from {me:?}: {}",
        cli::passthrough(options)
    );

    if let Some(dir) = options.in_place.as_deref().or(options.from_temp.as_deref()) {
        let code = uninstall_here(identity, dir, options, text);
        if options.from_temp.is_some() {
            delete_later(me);
        }
        return code;
    }

    let Some(dir) = me.parent() else {
        return EXIT_FAILED;
    };
    let scope = uninstall::scope_of(identity, &SystemRegistry, dir);
    let copy = std::env::temp_dir().join(format!("kwikpaste-uninstall-{}.exe", std::process::id()));
    if let Err(error) = fs::copy(me, &copy) {
        log::error!("copying the uninstaller failed: {error}");
        if !options.silent {
            dialogs::error(
                text.uninstall_title(),
                &text.uninstall_failed(&error.to_string()),
            );
        }
        return EXIT_FAILED;
    }
    let parameters = format!(
        "--from-temp {} {}",
        cli::quote(&dir.display().to_string()),
        cli::passthrough(options)
    );
    let started = if scope == Scope::AllUsers && !process::is_elevated() {
        process::run_elevated(&copy, &parameters, false).map(|_| ())
    } else {
        process::spawn(&copy, &parameters)
    };
    match started {
        Ok(()) => 0,
        Err(error) => {
            let _ = fs::remove_file(&copy);
            if error.is::<Cancelled>() {
                return EXIT_CANCELLED;
            }
            log::error!("{error:#}");
            if !options.silent {
                dialogs::error(
                    text.uninstall_title(),
                    &text.uninstall_failed(&reason(&error, text)),
                );
            }
            EXIT_FAILED
        }
    }
}

fn uninstall_here(identity: &Identity, dir: &Path, options: &Options, text: &Text) -> i32 {
    let delete_data = if options.interactive() {
        match dialogs::confirm_uninstall(text) {
            Some(delete_data) => delete_data,
            None => return EXIT_CANCELLED,
        }
    } else {
        false
    };
    let scope = uninstall::scope_of(identity, &SystemRegistry, dir);
    let result = uninstall::uninstall(
        identity,
        dir,
        scope,
        uninstall::Options {
            delete_data,
            update: options.update,
        },
        &SystemRegistry,
    );
    match result {
        Ok(()) => 0,
        Err(error) => {
            log::error!("uninstalling failed: {error:#}");
            if !options.silent {
                dialogs::error(
                    text.uninstall_title(),
                    &text.uninstall_failed(&reason(&error, text)),
                );
            }
            EXIT_FAILED
        }
    }
}

/// 临时副本在自己退出后删掉。
fn delete_later(me: &Path) {
    let command = format!(
        "/c ping -n 3 127.0.0.1 >nul & del /f /q \"{}\"",
        me.display()
    );
    let started = std::process::Command::new("cmd.exe")
        .raw_arg(command)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
    if let Err(error) = started {
        log::warn!("could not schedule deleting {me:?}: {error}");
    }
}
