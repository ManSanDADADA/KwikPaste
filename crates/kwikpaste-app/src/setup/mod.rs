//! `KwikPaste.exe --setup`：安装器的界面（设计稿 `rewrite-plan/installer.md` 第 4 节）。
//!
//! 外壳把安装包解压到临时目录后运行这里的主程序：`setup.json`、外壳本体都在 exe 旁边。
//! 这里不碰日志、单实例、数据库、托盘和热键，只建平台、主题和语言，画窗口，调用
//! `kwikpaste_setup` 的引擎安装；结果经退出码交回外壳，快贴由外壳以普通权限启动。
//! 后台静默更新（`/S /UPDATE`）不开安装窗口，只在右下角接着画更新进度条（见 [`silent`]）。

mod silent;
mod view;

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};

use kwikpaste_setup::cli::{self, Options};
use kwikpaste_setup::detect::{self, Installed, Relation};
use kwikpaste_setup::install::Source;
use kwikpaste_setup::manifest::{FORMAT, Identity, Manifest, PLAN_FILE};
use kwikpaste_setup::plan::Plan;
use kwikpaste_setup::registry::SystemRegistry;
use kwikpaste_setup::{EXIT_FAILED, logger};

use crate::i18n;

/// GPUI 循环结束后交回外壳的退出码。
static EXIT_CODE: AtomicI32 = AtomicI32::new(EXIT_FAILED);

fn finish(code: i32, cx: &mut gpui::App) {
    EXIT_CODE.store(code, Ordering::Relaxed);
    cx.quit();
}

/// 窗口里要展示的情况。
#[derive(Clone, Debug, PartialEq, Eq)]
enum Kind {
    Fresh,
    Update { installed: String },
    Reinstall,
    Downgrade { installed: String },
}

/// 一次安装的上下文，界面只读。
struct Setup {
    options: Options,
    manifest: Manifest,
    /// 自测时为 `None`：只演示，不安装。
    source: Option<Arc<Source>>,
    installed: Option<Installed>,
    kind: Kind,
    /// 外壳提权后带来的计划：直接开始安装。
    plan: Option<Plan>,
    selftest_state: Option<String>,
}

impl Setup {
    fn identity(&self) -> &Identity {
        &self.manifest.identity
    }

    /// 进度页说「更新」还是「安装」。
    fn updating(&self) -> bool {
        self.options.update || self.installed.is_some()
    }

    fn load(options: Options) -> anyhow::Result<Self> {
        let exe = std::env::current_exe()?;
        let dir = exe
            .parent()
            .ok_or_else(|| anyhow::anyhow!("{exe:?} has no parent directory"))?;
        let source = Source::load(dir)?;
        let manifest = source.manifest.clone();
        logger::init(&manifest.identity.identifier);
        let installed = detect::detect(&manifest.identity, &SystemRegistry);
        let plan = match &options.plan {
            Some(path) => Some(serde_json::from_slice(&std::fs::read(path)?)?),
            None => None,
        };
        let kind = kind_of(installed.as_ref(), &manifest.version);
        log::info!(
            "setup window for {} ({kind:?}), plan {plan:?}",
            manifest.version
        );
        Ok(Self {
            options,
            manifest,
            source: Some(Arc::new(source)),
            installed,
            kind,
            plan,
            selftest_state: None,
        })
    }

    /// `--selftest-setup-window <状态>`：用假数据演示各个状态，供截图。
    fn selftest(options: Options, state: String) -> Self {
        let version = env!("CARGO_PKG_VERSION").to_owned();
        let installed = |version: &str| Installed {
            scope: kwikpaste_setup::registry::Scope::CurrentUser,
            dir: PathBuf::from(r"C:\Users\me\AppData\Local\KwikPaste"),
            version: Some(version.to_owned()),
        };
        let (installed, kind) = match state.as_str() {
            "update" | "updating" => (
                Some(installed("2.0.13")),
                Kind::Update {
                    installed: "2.0.13".to_owned(),
                },
            ),
            "reinstall" => (Some(installed(&version)), Kind::Reinstall),
            "downgrade" => (
                Some(installed("9.0.0")),
                Kind::Downgrade {
                    installed: "9.0.0".to_owned(),
                },
            ),
            _ => (None, Kind::Fresh),
        };
        Self {
            options,
            manifest: Manifest {
                format: FORMAT,
                version,
                min_build: 0,
                identity: Identity::production(),
                files: Vec::new(),
            },
            source: None,
            installed,
            kind,
            plan: None,
            selftest_state: Some(state),
        }
    }

    /// 写下安装计划，外壳提权后带 `--plan` 重新打开安装界面。
    fn write_plan(&self, plan: &Plan) -> anyhow::Result<()> {
        let source = self
            .source
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("no setup source"))?;
        std::fs::write(source.dir.join(PLAN_FILE), serde_json::to_vec(plan)?)?;
        Ok(())
    }
}

fn kind_of(installed: Option<&Installed>, version: &str) -> Kind {
    let Some(installed) = installed else {
        return Kind::Fresh;
    };
    let text = installed.version.clone().unwrap_or_default();
    match detect::relation(installed.version.as_deref(), version) {
        Relation::Older => Kind::Update { installed: text },
        Relation::Same => Kind::Reinstall,
        Relation::Newer => Kind::Downgrade { installed: text },
    }
}

/// 带 `--setup`（或自测参数加 `KWIKPASTE_SELFTEST=1`）时运行安装界面并返回退出码，否则返回 `None`。
pub fn run_if_requested() -> Option<i32> {
    let first = std::env::args_os().nth(1)?;
    let selftest = first == "--selftest-setup-window"
        && std::env::var_os("KWIKPASTE_SELFTEST").is_some_and(|value| value == "1");
    if first != "--setup" && !selftest {
        return None;
    }

    // SAFETY: 返回进程自己的命令行缓冲区，只读。
    let line = unsafe { windows_sys::Win32::System::Environment::GetCommandLineW() };
    let line = wide_to_string(line);
    let options = cli::parse_command_line(&line);
    if options.silent && !selftest {
        return Some(silent::run(options));
    }
    let setup = match options.selftest_state.clone().filter(|_| selftest) {
        Some(state) => Setup::selftest(options, state),
        None => match Setup::load(options) {
            Ok(setup) => setup,
            Err(error) => {
                log::error!("the setup window could not start: {error:#}");
                return Some(EXIT_FAILED);
            }
        },
    };
    Some(run(setup))
}

fn wide_to_string(pointer: *const u16) -> String {
    if pointer.is_null() {
        return String::new();
    }
    // SAFETY: GetCommandLineW 返回以 0 结尾的 UTF-16 字符串，进程存活期间有效。
    unsafe {
        let mut len = 0;
        while *pointer.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(pointer, len))
    }
}

fn run(setup: Setup) -> i32 {
    let setup = Rc::new(setup);
    let code = match run_app(move |cx| view::open(setup, cx)) {
        Ok(code) => code,
        Err(error) => {
            log::error!("platform init failed: {error:#}");
            return EXIT_FAILED;
        }
    };
    log::info!("setup window exited with {code}");
    code
}

/// 建平台、主题和系统语言，跑 GPUI 循环到 [`finish`]，返回它记下的退出码。
fn run_app(start: impl FnOnce(&mut gpui::App) + 'static) -> anyhow::Result<i32> {
    let platform = crate::platform::create()?;
    let language = if kwikpaste_os::locale::system_locale()
        .is_some_and(|tag| tag.to_ascii_lowercase().starts_with("zh"))
    {
        i18n::Language::ZhCn
    } else {
        i18n::Language::EnUs
    };
    gpui::Application::with_platform(platform)
        .with_assets(kwikpaste_ui::Assets)
        .run(move |cx| {
            kwikpaste_ui::init(cx);
            i18n::set_language(language, cx);
            start(cx);
        });
    Ok(EXIT_CODE.load(Ordering::Relaxed))
}
