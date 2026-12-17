//! `--setup /S /UPDATE`：外壳把后台静默更新交给这里装，只为在右下角接着画应用退出前画到 70% 的
//! 进度条。前台全屏时不建窗口直接装；平台建不起来也照样装，进度条只是附带的。

use std::sync::Arc;

use kwikpaste_setup::cli::Options;
use kwikpaste_setup::install::{self, Source};
use kwikpaste_setup::{EXIT_FAILED, logger};
use kwikpaste_updater::{SILENT_DONE_HOLD, SILENT_DOWNLOAD_SHARE};

use crate::update_toast;

enum Event {
    Progress(f32),
    Done(i32),
}

pub fn run(options: Options) -> i32 {
    let source = match std::env::current_exe()
        .map_err(anyhow::Error::from)
        .and_then(|exe| {
            let dir = exe
                .parent()
                .ok_or_else(|| anyhow::anyhow!("{exe:?} has no parent directory"))?;
            Source::load(dir)
        }) {
        Ok(source) => source,
        Err(error) => {
            log::error!("the silent update could not start: {error:#}");
            return EXIT_FAILED;
        }
    };
    logger::init(&source.manifest.identity.identifier);
    log::info!("silent update to {}", source.manifest.version);

    if kwikpaste_os::win::trigger_pause::foreground_is_fullscreen() {
        log::info!("the foreground app is fullscreen; updating without the progress window");
        return install(&source, &options, &mut |_| {});
    }

    let source = Arc::new(source);
    let (sender, receiver) = async_channel::unbounded();
    let (shared, passed) = (source.clone(), options.clone());
    let started = super::run_app(move |cx| {
        let (source, options) = (shared, passed);
        // 进度条中途因全屏收起时窗口归零，不能让 GPUI 随之退出、把安装截在半路。
        cx.set_quit_mode(gpui::QuitMode::Explicit);
        let version = source.manifest.version.clone();
        update_toast::set(&version, Some(SILENT_DOWNLOAD_SHARE), cx);
        let progress = sender.clone();
        let spawned = std::thread::Builder::new()
            .name("setup-silent-update".into())
            .spawn(move || {
                let code = install(&source, &options, &mut |value| {
                    let _ = progress.try_send(Event::Progress(value));
                });
                let _ = sender.try_send(Event::Done(code));
            });
        if let Err(error) = spawned {
            log::error!("the install thread could not start: {error}");
            super::finish(EXIT_FAILED, cx);
            return;
        }
        cx.spawn(async move |cx| {
            while let Ok(event) = receiver.recv().await {
                match event {
                    Event::Progress(value) => cx.update(|cx| {
                        let share = SILENT_DOWNLOAD_SHARE;
                        update_toast::set(&version, Some(share + (1. - share) * value), cx);
                    }),
                    Event::Done(code) => {
                        if code == 0 {
                            cx.update(|cx| update_toast::set(&version, Some(1.), cx));
                            cx.background_executor().timer(SILENT_DONE_HOLD).await;
                        }
                        cx.update(|cx| super::finish(code, cx));
                        break;
                    }
                }
            }
        })
        .detach();
    });
    match started {
        Ok(code) => code,
        Err(error) => {
            log::error!("platform init failed, updating without the progress window: {error:#}");
            install(&source, &options, &mut |_| {})
        }
    }
}

fn install(source: &Source, options: &Options, progress: &mut dyn FnMut(f32)) -> i32 {
    match install::unattended(source, options, progress) {
        Ok(()) => 0,
        Err(error) => {
            log::error!("installing failed: {error:#}");
            EXIT_FAILED
        }
    }
}
