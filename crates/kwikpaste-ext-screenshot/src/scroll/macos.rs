//! 长截图的 macOS 部分。屏幕坐标是 point（主屏左上角为原点、y 向下），GPUI 的逻辑像素也是 point。
//!
//! 和 Windows 的差别：
//! - 边框窗口透明、不接收鼠标，点击和滚轮都落到下面的窗口，不用窗口区域。
//! - 截帧是一个持续的 `SCStream`，整个排除本进程的窗口，不用每个窗口设截屏排除。
//! - 没有键盘钩子：`Esc`、`Enter`（自动滚动时再加空格）在长截图期间注册成全局快捷键，不用额外的权限。
//!
//! 只在 CI 编译过；注释里写「实机确认」的地方要在 Mac 上看。

use std::cell::RefCell;

use global_hotkey::hotkey::{Code, HotKey};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use gpui::{App, AsyncApp, Entity};
use objc2_core_foundation::CGPoint;
use objc2_core_graphics::{
    CGError, CGEvent, CGEventTapLocation, CGPreflightPostEventAccess, CGRequestPostEventAccess,
    CGScrollEventUnit, CGWarpMouseCursorPosition,
};

use super::view::BorderView;
use super::{Area, Layout};
use crate::capture::macos::Stream;
use crate::geometry::{Point, Rect};
use crate::keys::Key;
use crate::overlay::native::Native;

/// 自动滚动一次滚的行数（Windows 滚轮一格默认滚 3 行）。
const WHEEL_LINES: i32 = 3;

/// 屏幕坐标每逻辑像素：都是 point。
pub fn scale(_selection: Rect) -> f32 {
    1.
}

/// 边框窗口：不接收鼠标、不要投影（透明窗口的投影沿着画出来的边框环），再显示。
pub fn show_border(native: &Native, _layout: &Layout) -> anyhow::Result<()> {
    let window = native.window();
    window.setIgnoresMouseEvents(true);
    window.setHasShadow(false);
    native.show();
    Ok(())
}

pub fn show_control(native: &Native) -> anyhow::Result<()> {
    native.show();
    Ok(())
}

/// 边框窗口是透明的，状态条不用并进窗口区域。
pub fn follow_chip(
    _view: &Entity<BorderView>,
    _native: &Native,
    _layout: &Layout,
    _cx: &mut AsyncApp,
) {
}

/// 截帧：第一次截帧时才开流。那时两个窗口已经显示，本进程在可共享内容的应用列表里，才能被排除。
pub struct Grabber {
    display: u64,
    /// 选区在这块屏里的 point。
    source: Rect,
    width: usize,
    height: usize,
    stream: Option<Stream>,
}

impl Grabber {
    pub fn new(area: &Area) -> Self {
        let selection = area.screen_selection();
        Self {
            display: area.display,
            source: Rect {
                left: selection.left - area.bounds.left,
                top: selection.top - area.bounds.top,
                right: selection.right - area.bounds.left,
                bottom: selection.bottom - area.bounds.top,
            },
            width: area.selection.width() as usize,
            height: area.selection.height() as usize,
            stream: None,
        }
    }

    pub fn grab(&mut self) -> anyhow::Result<Vec<u8>> {
        let stream = match self.stream.take() {
            Some(stream) => stream,
            None => Stream::start(self.display, self.source, self.width, self.height)?,
        };
        let frame = stream.latest();
        self.stream = Some(stream);
        frame
    }
}

thread_local! {
    /// 长截图期间注册的快捷键，丢掉就全部注销。
    static HOTKEYS: RefCell<Option<GlobalHotKeyManager>> = const { RefCell::new(None) };
}

fn hotkey(code: Code) -> HotKey {
    HotKey::new(None, code)
}

/// 启动时调用一次：把长截图的快捷键交给 [`super::key`]。
pub fn forward_hotkeys(cx: &mut App) {
    let keys = [
        (hotkey(Code::Escape).id(), Key::Escape),
        (hotkey(Code::Enter).id(), Key::Enter),
        (hotkey(Code::NumpadEnter).id(), Key::Enter),
        (hotkey(Code::Space).id(), Key::Space),
    ];
    let (sender, receiver) = async_channel::unbounded();
    GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
        if event.state == HotKeyState::Pressed
            && let Some((_, key)) = keys.iter().find(|(id, _)| *id == event.id)
        {
            let _ = sender.try_send(*key);
        }
    }));
    cx.spawn(async move |cx| {
        while let Ok(key) = receiver.recv().await {
            cx.update(|cx| super::key(key, cx));
        }
    })
    .detach();
}

/// 长截图期间只占 `Esc`、`Enter`，自动滚动时再占空格。
pub fn hook(auto: bool) {
    unhook();
    let codes = [Code::Escape, Code::Enter, Code::NumpadEnter]
        .into_iter()
        .chain(auto.then_some(Code::Space));
    let registered = GlobalHotKeyManager::new().and_then(|manager| {
        for code in codes {
            manager.register(hotkey(code))?;
        }
        Ok(manager)
    });
    match registered {
        Ok(manager) => HOTKEYS.with(|slot| *slot.borrow_mut() = Some(manager)),
        Err(err) => log::error!("the scrolling capture keys could not be registered: {err}"),
    }
}

pub fn unhook() {
    HOTKEYS.with(|slot| slot.borrow_mut().take());
}

/// 自动滚动开始：指针移到 `rect` 中央。没有投递事件的权限（辅助功能）时滚轮事件会被系统丢掉，
/// 这里请求一次（系统弹授权提示）。实机确认：扩展进程是不是沿用主程序的辅助功能权限。
pub fn center_cursor(rect: Rect) {
    if !CGPreflightPostEventAccess() {
        log::warn!("auto-scroll needs the Accessibility permission to post wheel events");
        CGRequestPostEventAccess();
    }
    let point = CGPoint::new(
        f64::from(rect.left + rect.right) / 2.,
        f64::from(rect.top + rect.bottom) / 2.,
    );
    let error = CGWarpMouseCursorPosition(point);
    if error != CGError::Success {
        log::warn!("the pointer could not be moved: {error:?}");
    }
}

pub fn cursor_in(rect: Rect) -> bool {
    let Some(event) = CGEvent::new(None) else {
        return false;
    };
    let point = CGEvent::location(Some(&event));
    rect.contains(Point {
        x: point.x.round() as i32,
        y: point.y.round() as i32,
    })
}

/// 在指针处向下滚 [`WHEEL_LINES`] 行（负值向下）。实机确认：方向不受「自然滚动」设置影响。
pub fn wheel_down() {
    let Some(event) =
        CGEvent::new_scroll_wheel_event2(None, CGScrollEventUnit::Line, 1, -WHEEL_LINES, 0, 0)
    else {
        log::warn!("the wheel event could not be created");
        return;
    };
    CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
}
