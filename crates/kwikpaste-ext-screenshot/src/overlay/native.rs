//! 覆盖窗口的原生部分：GPUI 的 `PopUp` 建成隐藏窗口，这里把它铺满一块屏、不激活地显示。
//! 长截图的边框窗口也这样建，只是铺在选区外沿。

use gpui::{
    Bounds, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, point, px, size,
};

#[cfg(target_os = "macos")]
pub use self::macos::{Native, set_accessory};
#[cfg(target_os = "windows")]
pub use self::windows::{Native, trim_working_set};

/// 不激活的置顶窗口的创建参数，`display` 同 [`crate::capture::Monitor::display`]。
/// 位置和大小由 [`Native::show`] 原生地设，这里只给个占位。
pub fn options(display: u64) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(0.), px(0.)),
            size(px(320.), px(240.)),
        ))),
        titlebar: None,
        focus: false,
        show: false,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        display_id: (display != 0).then(|| gpui::DisplayId::new(display)),
        window_background: WindowBackgroundAppearance::Opaque,
        // 默认不活动的窗口降到 30 fps；覆盖窗口从不激活，拖选要跟手。
        inactive_frame_interval: None,
        ..Default::default()
    }
}

#[cfg(target_os = "windows")]
mod windows {
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::Duration;

    use anyhow::{anyhow, bail};
    use gpui::{App, Window};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::Foundation::{HWND, POINT, RECT};
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute};
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
    use windows::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetClientRect, GetWindowLongPtrW, GetWindowRect, HWND_TOPMOST,
        SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowLongPtrW,
        SetWindowPos, ShowWindow, WS_EX_NOACTIVATE,
    };
    use windows::core::BOOL;

    use crate::geometry::Rect;

    /// 首帧没来时最多 cloak 这么久。
    const REVEAL_TIMEOUT: Duration = Duration::from_millis(500);

    pub struct Native {
        hwnd: HWND,
        bounds: Rect,
    }

    impl Native {
        /// 取原生句柄，设成点击也不激活，cloak 到第二帧画好再露出（`revealed` 此时调用）。
        pub fn attach(
            window: &mut Window,
            cx: &App,
            bounds: Rect,
            _key: bool,
            revealed: impl FnOnce() + 'static,
        ) -> anyhow::Result<Self> {
            let handle = HasWindowHandle::window_handle(window)
                .map_err(|err| anyhow!("overlay window handle: {err:?}"))?;
            let RawWindowHandle::Win32(handle) = handle.as_raw() else {
                bail!("the overlay window is not a Win32 window");
            };
            let hwnd = HWND(handle.hwnd.get() as _);
            unsafe {
                let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex_style | WS_EX_NOACTIVATE.0 as isize);
            }
            set_cloaked(hwnd, true);

            let revealed = Rc::new(Cell::new(Some(revealed)));
            let reveal = move || {
                if let Some(revealed) = revealed.take() {
                    set_cloaked(hwnd, false);
                    revealed();
                }
            };
            let on_frame = reveal.clone();
            window.on_next_frame(move |window, _| {
                window.on_next_frame(move |_, _| on_frame());
            });
            window
                .spawn(cx, async move |cx| {
                    cx.background_executor().timer(REVEAL_TIMEOUT).await;
                    reveal();
                })
                .detach();
            Ok(Self { hwnd, bounds })
        }

        pub fn hwnd(&self) -> HWND {
            self.hwnd
        }

        /// 铺满这块屏并置顶显示。
        pub fn show(&self) {
            if let Err(err) = self.place() {
                log::error!("the overlay window could not be placed: {err}");
            }
            self.show_window();
        }

        /// 不激活地显示（位置已经定好）。
        pub fn show_window(&self) {
            let _ = unsafe { ShowWindow(self.hwnd, SW_SHOWNOACTIVATE) };
        }

        /// 客户区对齐到 `bounds` 并置顶。先挪到目标屏（跨 DPI 时 GPUI 按 `WM_DPICHANGED` 改尺寸），
        /// 再按那时的边框定大小。
        pub fn place(&self) -> windows::core::Result<()> {
            let target = self.bounds;
            let insets = self.insets()?;
            unsafe {
                SetWindowPos(
                    self.hwnd,
                    None,
                    target.left - insets.left,
                    target.top - insets.top,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOZORDER,
                )?;
            }
            let insets = self.insets()?;
            unsafe {
                SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    target.left - insets.left,
                    target.top - insets.top,
                    target.width() + insets.left + insets.right,
                    target.height() + insets.top + insets.bottom,
                    SWP_NOACTIVATE,
                )
            }
        }

        /// 窗口矩形比客户区多出的四边。
        fn insets(&self) -> windows::core::Result<RECT> {
            let mut outer = RECT::default();
            let mut client = RECT::default();
            let mut origin = POINT::default();
            unsafe {
                GetWindowRect(self.hwnd, &mut outer)?;
                GetClientRect(self.hwnd, &mut client)?;
                let _ = ClientToScreen(self.hwnd, &mut origin);
            }
            Ok(RECT {
                left: origin.x - outer.left,
                top: origin.y - outer.top,
                right: outer.right - (origin.x + client.right),
                bottom: outer.bottom - (origin.y + client.bottom),
            })
        }
    }

    fn set_cloaked(hwnd: HWND, cloaked: bool) {
        let value = BOOL::from(cloaked);
        let result = unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_CLOAK,
                (&raw const value).cast(),
                size_of::<BOOL>() as u32,
            )
        };
        if let Err(err) = result {
            log::warn!("the overlay window could not be cloaked: {err}");
        }
    }

    /// 截图和纹理释放后把工作集还给系统。
    pub fn trim_working_set() {
        if let Err(err) =
            unsafe { SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX) }
        {
            log::warn!("the working set could not be trimmed: {err}");
        }
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use anyhow::{anyhow, bail};
    use gpui::{App, Window};
    use objc2::MainThreadMarker;
    use objc2::rc::Retained;
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSScreen, NSView, NSWindow,
        NSWindowCollectionBehavior, NSWindowStyleMask,
    };
    use objc2_foundation::{NSPoint, NSRect, NSSize};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    use crate::geometry::Rect;

    /// 不出现在 Dock 和 Cmd+Tab 里的辅助应用。
    pub fn set_accessory() {
        if let Some(main_thread) = MainThreadMarker::new() {
            NSApplication::sharedApplication(main_thread)
                .setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        }
    }

    pub struct Native {
        window: Retained<NSWindow>,
        /// 屏幕矩形：主屏左上角为原点、y 向下的 point（`CGDisplayBounds`）。
        bounds: Rect,
        /// 成为 key window 接收按键（GPUI 的 `PopUp` 是能成为 key 的不激活 NSPanel）。
        key: bool,
    }

    impl Native {
        pub fn attach(
            window: &mut Window,
            _: &App,
            bounds: Rect,
            key: bool,
            revealed: impl FnOnce() + 'static,
        ) -> anyhow::Result<Self> {
            let handle = HasWindowHandle::window_handle(window)
                .map_err(|err| anyhow!("overlay window handle: {err:?}"))?;
            let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
                bail!("the overlay window is not an AppKit window");
            };
            let view = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
            let window = view
                .window()
                .ok_or_else(|| anyhow!("the overlay view has no window"))?;
            revealed();
            Ok(Self {
                window,
                bounds,
                key,
            })
        }

        pub fn window(&self) -> &NSWindow {
            &self.window
        }

        /// 去掉标题栏样式（有标题栏的窗口会被挤到菜单栏下面），铺满屏幕，不激活应用地显示。
        pub fn show(&self) {
            let Some(main_thread) = MainThreadMarker::new() else {
                return;
            };
            let Some(primary_height) = NSScreen::screens(main_thread)
                .iter()
                .next()
                .map(|screen| screen.frame().size.height)
            else {
                return;
            };
            let bounds = self.bounds;
            let frame = NSRect::new(
                NSPoint::new(
                    f64::from(bounds.left),
                    primary_height - f64::from(bounds.bottom),
                ),
                NSSize::new(f64::from(bounds.width()), f64::from(bounds.height())),
            );
            let window = &self.window;
            window.setStyleMask(
                NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
            );
            window.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::FullScreenAuxiliary
                    | NSWindowCollectionBehavior::Stationary,
            );
            window.setFrame_display(frame, true);
            window.orderFrontRegardless();
            if self.key {
                window.makeKeyWindow();
            }
        }
    }
}
