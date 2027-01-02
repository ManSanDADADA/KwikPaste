//! MiSans VF 只安装到快贴的本机数据目录，注册到当前进程的 GPUI 文本系统。

use std::borrow::Cow;

use gpui::{App, Global};
use kwikpaste_updater::misans::{self, FAMILY};
use serde_json::json;

use crate::core_host;

/// 任务属于应用，关掉偏好窗口不会中断下载或再次发起请求。
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Missing,
    Restoring,
    Downloading(Option<u8>),
    Ready,
    Failed,
    SaveFailed,
}

impl Global for State {}

impl State {
    pub fn current(cx: &App) -> Self {
        cx.try_global::<Self>().copied().unwrap_or_default()
    }

    pub fn busy(self) -> bool {
        matches!(self, Self::Restoring | Self::Downloading(_))
    }

    pub fn installed(self) -> bool {
        matches!(self, Self::Ready | Self::SaveFailed)
    }
}

/// 设置恢复、跨设备同步都只能使用已有字体，不能触发下载。
pub fn set_ui_family(family: &str, cx: &mut App) {
    if family == FAMILY {
        restore(cx);
    }
    kwikpaste_ui::theme::set_ui_family(family, cx);
}

/// 选用了该字体或首次进入偏好设置时，在后台读取并校验本地副本。
pub fn restore(cx: &mut App) {
    if State::current(cx) != State::Missing {
        return;
    }
    let Some(core) = core_host::core(cx).cloned() else {
        return;
    };
    if !misans::is_installed(core.paths()) {
        return;
    }
    cx.set_global(State::Restoring);
    let paths = core.paths().clone();
    let load = cx
        .background_executor()
        .spawn(async move { misans::load(&paths) });
    cx.spawn(async move |cx| {
        let result = load.await;
        cx.update(|cx| {
            if let Err(error) = result.and_then(|bytes| register(bytes, cx)) {
                log::warn!("could not load local MiSans VF: {error:#}");
                cx.set_global(State::Missing);
                return;
            }
            if core.settings().appearance.font_family == FAMILY {
                kwikpaste_ui::theme::set_ui_family(FAMILY, cx);
            }
            cx.set_global(State::Ready);
        });
    })
    .detach();
}

fn register(bytes: Vec<u8>, cx: &App) -> anyhow::Result<()> {
    cx.text_system().add_fonts(vec![Cow::Owned(bytes)])
}

/// 安装后可离线读许可，未安装也可以先查看官网原件。
pub fn open_license(cx: &App) {
    if let Some(path) = core_host::core(cx).and_then(|core| misans::license_path(core.paths())) {
        cx.open_with_system(&path);
    } else {
        cx.open_url(misans::LICENSE_URL);
    }
}

/// 先可靠保存默认字体，再清理应用下载目录。关闭偏好窗口不会中断清理。
pub fn remove(handle: gpui::AnyWindowHandle, cx: &mut App) {
    let previous = State::current(cx);
    if !previous.installed() {
        return;
    }
    let Some(core) = core_host::core(cx).cloned() else {
        return;
    };
    cx.set_global(State::Restoring);
    cx.spawn(async move |cx| {
        let result: anyhow::Result<()> = async {
            if core.settings().appearance.font_family == FAMILY {
                core.update_settings(json!({"appearance":{"fontFamily":""}}))
                    .await?;
                cx.update(|cx| kwikpaste_ui::theme::set_ui_family("", cx));
            }
            let paths = core.paths().clone();
            cx.background_executor()
                .spawn(async move { misans::remove(&paths) })
                .await
        }
        .await;
        cx.update(|cx| {
            use kwikpaste_ui::toast::{self, Toast};
            let message = match result {
                Ok(()) => {
                    cx.set_global(State::Missing);
                    Toast::success(crate::i18n::t("preferences:design.fontRemoved"))
                }
                Err(error) => {
                    log::warn!("could not remove MiSans: {error:#}");
                    cx.set_global(previous);
                    Toast::error(crate::i18n::t("preferences:design.fontFailure"))
                }
            };
            handle
                .update(cx, |_, window, cx| toast::show(message, window, cx))
                .ok();
        });
    })
    .detach();
}

/// 仅响应用户点击。安装完成前保留当前字体，下载期间若设置被同步改动则尊重新选择。
pub fn install(cx: &mut App) {
    if !matches!(State::current(cx), State::Missing | State::Failed) {
        return;
    }
    let Some(core) = core_host::core(cx).cloned() else {
        return;
    };
    let previous = core.settings().appearance.font_family;
    cx.set_global(State::Downloading(None));
    let (sender, receiver) = async_channel::bounded(1);
    cx.spawn(async move |cx| {
        while let Ok(percent) = receiver.recv().await {
            cx.update(|cx| {
                if let State::Downloading(last) = State::current(cx)
                    && last != Some(percent)
                {
                    cx.set_global(State::Downloading(Some(percent)));
                }
            });
        }
    })
    .detach();
    cx.spawn(async move |cx| {
        let result = misans::install(&core, move |step| {
            if let Some(fraction) = step.progress {
                let _ = sender.force_send((fraction * 100.).min(100.) as u8);
            }
        })
        .await
        .map_err(anyhow::Error::from)
        .and_then(|bytes| cx.update(|cx| register(bytes, cx)));
        if let Err(error) = result {
            log::warn!("could not install MiSans VF: {error:#}");
            cx.update(|cx| cx.set_global(State::Failed));
            return;
        }

        let current = core.settings().appearance.font_family;
        if current == FAMILY {
            cx.update(|cx| kwikpaste_ui::theme::set_ui_family(FAMILY, cx));
        } else if current == previous
            && let Err(error) = core
                .update_settings(json!({ "appearance": { "fontFamily": FAMILY } }))
                .await
        {
            log::warn!("could not save MiSans VF selection: {error}");
            cx.update(|cx| cx.set_global(State::SaveFailed));
            return;
        }
        cx.update(|cx| cx.set_global(State::Ready));
    })
    .detach();
}
