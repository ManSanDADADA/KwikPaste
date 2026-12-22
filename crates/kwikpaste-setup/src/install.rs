//! 引擎的安装：关旧进程 → 写文件 → 写注册表 → 快捷方式。
//! 文件先于注册表；每个文件先写 `.new` 再原子替换，哪一步失败安装目录里都有一个完整的 exe。

use std::fs::{self, File};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use anyhow::Context as _;

use crate::cli::{self, Options};
use crate::detect::{self, Installed};
use crate::manifest::{
    ERROR_FILE, Identity, MANIFEST_FILE, Manifest, PLAN_FILE, STUB_FILE, UNINSTALLER, relative_path,
};
use crate::plan::{Plan, registry_entries};
use crate::registry::{Registry, SystemRegistry};
use crate::{payload, process, shortcut};

/// 解压好的安装数据（外壳解压到临时目录的内容）。
pub struct Source {
    pub dir: PathBuf,
    pub manifest: Manifest,
}

impl Source {
    pub fn load(dir: &Path) -> anyhow::Result<Self> {
        Ok(Self {
            dir: dir.to_path_buf(),
            manifest: Manifest::load(&dir.join(MANIFEST_FILE))?,
        })
    }
}

/// 无人值守安装（`/S`）：按命令行和已装位置定计划，装 `source` 里解压好的文件。
pub fn unattended(
    source: &Source,
    options: &Options,
    progress: &mut dyn FnMut(f32),
) -> anyhow::Result<()> {
    let identity = &source.manifest.identity;
    let installed = detect::detect(identity, &SystemRegistry);
    let plan = Plan::unattended(identity, options, installed.as_ref());
    install(source, &plan, &SystemRegistry, installed.as_ref(), progress)
}

/// 弹 UAC，让解压目录里的外壳提权后照 `plan` 安装，等它结束。用户拒绝 UAC 返回 [`crate::Cancelled`]，
/// 没装成返回外壳写下的原因。
pub fn elevated(source: &Source, plan: &Plan) -> anyhow::Result<()> {
    let plan_file = source.dir.join(PLAN_FILE);
    let error_file = source.dir.join(ERROR_FILE);
    fs::write(&plan_file, serde_json::to_vec(plan)?)?;
    let _ = fs::remove_file(&error_file);

    let parameters = format!(
        "--extracted {} --plan {}",
        cli::quote(&source.dir.display().to_string()),
        cli::quote(&plan_file.display().to_string())
    );
    let code = process::run_elevated(&source.dir.join(STUB_FILE), &parameters, true)?;
    if code == Some(0) {
        return Ok(());
    }
    match fs::read_to_string(&error_file) {
        Ok(reason) => anyhow::bail!(reason),
        Err(_) => anyhow::bail!("exit code {}", code.unwrap_or(crate::EXIT_FAILED)),
    }
}

/// 启动装好的快贴，返回进程号。`parameters` 是 `/ARGS` 之后的原文。
pub fn launch(identity: &Identity, parameters: &str) -> anyhow::Result<u32> {
    let installed =
        detect::detect(identity, &SystemRegistry).context("the new installation was not found")?;
    let exe = installed.dir.join(identity.exe_name());
    log::info!("starting {exe:?} {parameters}");
    process::spawn(&exe, parameters)
}

/// 按计划安装。`progress` 收到 0–1 的进度。
pub fn install(
    source: &Source,
    plan: &Plan,
    registry: &dyn Registry,
    installed: Option<&Installed>,
    progress: &mut dyn FnMut(f32),
) -> anyhow::Result<()> {
    let manifest = &source.manifest;
    let identity = &manifest.identity;
    log::info!(
        "installing {} {} to {:?} ({:?}), over {:?}",
        identity.product_name,
        manifest.version,
        plan.dir,
        plan.scope,
        installed.and_then(|installed| installed.version.as_deref())
    );
    fs::create_dir_all(&plan.dir).with_context(|| format!("failed to create {:?}", plan.dir))?;

    let exe = plan.exe(identity);
    // 1.x 不认 `--quit`，没有实例时还会被拉起来，直接结束进程。
    let ask_first = installed
        .and_then(|installed| installed.version.as_deref())
        .and_then(|version| version.split('.').next()?.parse::<u32>().ok())
        .is_none_or(|major| major >= 2);
    process::quit_running(&exe, ask_first)?;

    let total = manifest.total_size().max(1) as f64;
    let mut done = 0u64;
    for entry in &manifest.files {
        let relative =
            relative_path(&entry.path).with_context(|| format!("unsafe path {}", entry.path))?;
        copy_replace(
            &source.dir.join(&relative),
            &plan.dir.join(&relative),
            &mut |bytes| {
                done += bytes;
                progress((done as f64 / total).min(1.) as f32 * 0.95);
            },
        )?;
    }

    let uninstaller = plan.dir.join(UNINSTALLER);
    let staged = staged_path(&uninstaller);
    payload::write_uninstaller(&source.dir.join(STUB_FILE), manifest, &staged)?;
    replace(&staged, &uninstaller)?;

    // 1.2.0 / 1.3.0 在安装目录里放过托盘图标。
    let _ = fs::remove_file(plan.dir.join("assets").join("tray.ico"));
    let _ = fs::remove_dir(plan.dir.join("assets"));

    let uninstaller_size = fs::metadata(&uninstaller).map_or(0, |meta| meta.len());
    let estimated_kb =
        u32::try_from((manifest.total_size() + uninstaller_size) / 1024).unwrap_or(u32::MAX);
    for entry in registry_entries(
        identity,
        &manifest.version,
        &plan.dir,
        plan.scope,
        estimated_kb,
    ) {
        registry.set(plan.scope, &entry.key, &entry.name, &entry.value)?;
    }
    if identity.file_association.is_some() {
        shortcut::notify_association_changed();
    }

    let link_name = format!("{}.lnk", identity.product_name);
    let links = [
        (plan.start_menu_shortcut, shortcut::start_menu(plan.scope)),
        (plan.desktop_shortcut, shortcut::desktop(plan.scope)),
    ];
    for (wanted, folder) in links {
        let Some(folder) = folder.filter(|_| wanted) else {
            continue;
        };
        let link = folder.join(&link_name);
        // 快捷方式建不了不影响使用，记日志继续。
        if let Err(error) = shortcut::create(&link, &exe, &identity.identifier) {
            log::warn!("shortcut {link:?} could not be created: {error:#}");
        }
    }

    progress(1.);
    log::info!("installed {}", manifest.version);
    Ok(())
}

fn staged_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".new");
    path.with_file_name(name)
}

fn replace(staged: &Path, target: &Path) -> anyhow::Result<()> {
    // std 的 rename 在 Windows 上是 MoveFileExW(MOVEFILE_REPLACE_EXISTING)。
    fs::rename(staged, target).map_err(|error| {
        let _ = fs::remove_file(staged);
        anyhow::Error::from(error).context(format!("failed to replace {target:?}"))
    })
}

fn copy_replace(from: &Path, to: &Path, on_bytes: &mut dyn FnMut(u64)) -> anyhow::Result<()> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent).with_context(|| format!("failed to create {parent:?}"))?;
    }
    let staged = staged_path(to);
    let mut input = File::open(from).with_context(|| format!("failed to open {from:?}"))?;
    let mut output =
        File::create(&staged).with_context(|| format!("failed to create {staged:?}"))?;
    let mut buffer = vec![0u8; 1 << 16];
    loop {
        let read = input
            .read(&mut buffer)
            .with_context(|| format!("failed to read {from:?}"))?;
        if read == 0 {
            break;
        }
        output
            .write_all(&buffer[..read])
            .with_context(|| format!("failed to write {staged:?}"))?;
        on_bytes(read as u64);
    }
    output
        .sync_all()
        .with_context(|| format!("failed to write {staged:?}"))?;
    drop(output);
    replace(&staged, to)
}
