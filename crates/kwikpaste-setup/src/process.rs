//! 进程：提权判断、以管理员身份运行、关掉正在运行的快贴、目录写入探测。

use std::fs::{self, OpenOptions};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, HANDLE};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, GetCurrentProcess, GetExitCodeProcess, INFINITE, OpenProcess,
    OpenProcessToken, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    PROCESS_TERMINATE, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
};
use windows::Win32::UI::Shell::{
    SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNORMAL};
use windows::core::{PCWSTR, PWSTR, w};

use crate::{Cancelled, StillRunning};

/// 当前进程是否已提权。
pub fn is_elevated() -> bool {
    let mut token = HANDLE::default();
    // SAFETY: 当前进程的伪句柄；成功时 token 由下面关闭。
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }.is_err() {
        return false;
    }
    let mut elevation = TOKEN_ELEVATION::default();
    let mut length = 0u32;
    // SAFETY: 缓冲区是一个 TOKEN_ELEVATION，大小如实传入。
    let queried = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            Some((&raw mut elevation).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut length,
        )
    };
    // SAFETY: token 来自上面成功的 OpenProcessToken。
    let _ = unsafe { CloseHandle(token) };
    queried.is_ok() && elevation.TokenIsElevated != 0
}

fn wide(text: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    text.as_ref()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// 以管理员身份运行（弹 UAC）。`wait` 时是没有界面的后台步骤：隐藏窗口，等它结束并返回退出码。
/// 拒绝 UAC 返回 [`Cancelled`]。
pub fn run_elevated(program: &Path, parameters: &str, wait: bool) -> anyhow::Result<Option<i32>> {
    let file = wide(program);
    let parameters = wide(parameters);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(parameters.as_ptr()),
        nShow: if wait { SW_HIDE } else { SW_SHOWNORMAL }.0,
        ..Default::default()
    };
    // SAFETY: 字符串缓冲区在调用期间有效，info 大小如实填写。
    if let Err(error) = unsafe { ShellExecuteExW(&mut info) } {
        if error.code() == ERROR_CANCELLED.to_hresult() {
            return Err(Cancelled.into());
        }
        return Err(
            anyhow::Error::from(error).context(format!("failed to start {program:?} elevated"))
        );
    }
    let process = info.hProcess;
    if process.is_invalid() {
        return Ok(None);
    }
    let mut code = None;
    if wait {
        let mut exit = 0u32;
        // SAFETY: process 是 ShellExecuteExW 返回的进程句柄，等待后读退出码。
        unsafe {
            WaitForSingleObject(process, INFINITE);
            GetExitCodeProcess(process, &mut exit)?;
        }
        code = Some(exit as i32);
    }
    // SAFETY: 句柄来自 SEE_MASK_NOCLOSEPROCESS，由调用方关闭。
    let _ = unsafe { CloseHandle(process) };
    Ok(code)
}

/// 以当前权限运行并等待，返回退出码。`parameters` 原样拼在程序名之后。
pub fn run_and_wait(program: &Path, parameters: &str) -> anyhow::Result<i32> {
    let status = Command::new(program)
        .raw_arg(parameters)
        .status()
        .with_context(|| format!("failed to start {program:?}"))?;
    Ok(status.code().unwrap_or(crate::EXIT_FAILED))
}

/// 以当前权限启动，不等，返回进程号。
pub fn spawn(program: &Path, parameters: &str) -> anyhow::Result<u32> {
    let mut command = Command::new(program);
    command.raw_arg(parameters);
    if let Some(dir) = program.parent() {
        command.current_dir(dir);
    }
    let child = command
        .spawn()
        .with_context(|| format!("failed to start {program:?}"))?;
    Ok(child.id())
}

fn normalize(path: &Path) -> String {
    let text = path.to_string_lossy().replace('/', "\\");
    text.strip_prefix(r"\\?\").unwrap_or(&text).to_lowercase()
}

/// 两个路径是否指同一个文件（不分大小写，忽略 `\\?\` 前缀）。
pub fn same_path(a: &Path, b: &Path) -> bool {
    normalize(a) == normalize(b)
}

fn image_path(pid: u32) -> Option<PathBuf> {
    // SAFETY: 只查询映像路径；句柄在本函数内关闭。
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buffer = vec![0u16; 32_768];
        let mut len = buffer.len() as u32;
        let queried = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(process);
        queried.ok()?;
        Some(PathBuf::from(String::from_utf16_lossy(
            &buffer[..len as usize],
        )))
    }
}

/// 映像路径正好是 `exe` 的进程。
pub fn processes_at(exe: &Path) -> Vec<u32> {
    let Some(name) = exe
        .file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
    else {
        return Vec::new();
    };
    let mut found = Vec::new();
    // SAFETY: 快照句柄在本函数内关闭；PROCESSENTRY32W 的 dwSize 如实填写。
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return found;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            let len = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let entry_name = String::from_utf16_lossy(&entry.szExeFile[..len]).to_lowercase();
            if entry_name == name
                && image_path(entry.th32ProcessID).is_some_and(|path| same_path(&path, exe))
            {
                found.push(entry.th32ProcessID);
            }
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
    found
}

fn wait_until_gone(exe: &Path, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if processes_at(exe).is_empty() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn terminate(pid: u32) {
    // SAFETY: 句柄在本函数内关闭。
    unsafe {
        match OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, false, pid) {
            Ok(process) => {
                if let Err(error) = TerminateProcess(process, 1) {
                    log::warn!("could not end process {pid}: {error}");
                }
                WaitForSingleObject(process, 2000);
                let _ = CloseHandle(process);
            }
            Err(error) => log::warn!("could not open process {pid}: {error}"),
        }
    }
}

/// 关掉安装目录里正在运行的快贴：`ask_first` 时先发 `--quit` 走有序退出（1.x 不认，传 `false`），
/// 最多等 3 秒；还在就结束进程。结束不了返回 [`StillRunning`]。
pub fn quit_running(exe: &Path, ask_first: bool) -> anyhow::Result<()> {
    if processes_at(exe).is_empty() {
        return Ok(());
    }
    if ask_first {
        log::info!("asking the running instance to quit");
        match Command::new(exe).arg("--quit").spawn() {
            Ok(mut child) => {
                let deadline = Instant::now() + Duration::from_secs(3);
                while Instant::now() < deadline && matches!(child.try_wait(), Ok(None)) {
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
            Err(error) => log::warn!("could not ask {exe:?} to quit: {error}"),
        }
    }
    if wait_until_gone(exe, Duration::from_secs(3)) {
        return Ok(());
    }
    log::warn!("{exe:?} is still running; ending it");
    for pid in processes_at(exe) {
        terminate(pid);
    }
    if wait_until_gone(exe, Duration::from_secs(2)) {
        return Ok(());
    }
    Err(StillRunning.into())
}

/// 删掉计划任务 `name`；本来就没有也算成功。应用提权后建的任务普通权限删不掉，`may_prompt` 时为这一步
/// 弹一次 UAC。
pub fn delete_task(name: &str, may_prompt: bool) -> anyhow::Result<()> {
    let mut buffer = [0u16; 260];
    // SAFETY: 缓冲区在调用期间有效；返回写入的长度。
    let len = unsafe { GetSystemDirectoryW(Some(&mut buffer)) } as usize;
    // 卸载程序在临时目录里运行，只认系统目录里的 schtasks。
    let schtasks = PathBuf::from(String::from_utf16_lossy(&buffer[..len.min(buffer.len())]))
        .join("schtasks.exe");
    let run = |parameters: &str| {
        Command::new(&schtasks)
            .raw_arg(parameters)
            .creation_flags(CREATE_NO_WINDOW.0)
            .output()
    };
    if !run(&format!("/Query /TN \"{name}\""))?.status.success() {
        return Ok(());
    }
    let delete = format!("/Delete /TN \"{name}\" /F");
    if run(&delete)?.status.success()
        || (may_prompt && run_elevated(&schtasks, &delete, true)? == Some(0))
    {
        log::info!("deleted the scheduled task {name}");
        return Ok(());
    }
    anyhow::bail!("the scheduled task {name} needs administrator rights to delete")
}

/// 不提权能不能写这个目录：目录还不存在时探测最近的已有上级目录。
pub fn dir_writable(dir: &Path) -> bool {
    let mut existing = dir;
    while !existing.is_dir() {
        match existing.parent() {
            Some(parent) => existing = parent,
            None => return false,
        }
    }
    let probe = existing.join(format!(".kwikpaste-setup-probe-{}", std::process::id()));
    let writable = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&probe)
        .is_ok();
    if writable {
        let _ = fs::remove_file(&probe);
    }
    writable
}
