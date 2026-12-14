//! 长截图的边框窗口：贴着选区外沿一圈 [`WIDTH`] 物理像素的强调色边框。窗口只保留这圈环形区域，
//! 选区里的点击和滚轮落到下面的窗口。

use anyhow::anyhow;
use gpui::{
    AnyWindowHandle, App, AppContext as _, AsyncApp, Context, IntoElement, Render, Styled as _,
    Window, div,
};
use kwikpaste_ui::theme;

use super::windows as platform;
use crate::geometry::Rect;
use crate::overlay::native::{self, Native};

/// 边框宽度（物理像素）。
pub const WIDTH: i32 = 2;

pub struct Border {
    window: AnyWindowHandle,
}

impl Border {
    /// 在选区（屏幕坐标）外沿打开边框窗口，不激活地置顶显示；`display` 同 [`super::Area::display`]。
    /// 原生定位会同步触发 GPUI 的窗口过程，所以要在 App 借用之外调用。
    pub fn open(selection: Rect, display: u64, cx: &mut AsyncApp) -> anyhow::Result<Self> {
        let outer = Rect {
            left: selection.left - WIDTH,
            top: selection.top - WIDTH,
            right: selection.right + WIDTH,
            bottom: selection.bottom + WIDTH,
        };
        let (border, attached) = cx.update(|cx| {
            let mut attached = None;
            let (window, _) =
                kwikpaste_ui::open_window(native::options(display), cx, |window, cx| {
                    attached = Some(Native::attach(window, cx, outer, false, || {
                        log::info!("the scrolling capture border is shown");
                    }));
                    cx.new(|_| BorderView)
                })?;
            let border = Self { window };
            match attached.unwrap_or_else(|| Err(anyhow!("the border view was not built"))) {
                Ok(attached) => Ok((border, attached)),
                Err(err) => {
                    border.close(cx);
                    Err(err)
                }
            }
        })?;
        attached.show();
        // 没有环形区域的边框窗口会盖住整个选区、挡住滚轮，不能留着。
        if let Err(err) = platform::set_ring(attached.hwnd(), outer, selection) {
            cx.update(|cx| border.close(cx));
            return Err(err);
        }
        if let Err(err) = platform::exclude_from_capture(attached.hwnd()) {
            log::warn!("the border window is not excluded from capture: {err}");
        }
        Ok(border)
    }

    pub fn close(self, cx: &mut App) {
        let _ = self
            .window
            .update(cx, |_, window, _| window.remove_window());
    }
}

struct BorderView;

impl Render for BorderView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().bg(theme::semantic(cx).accent.solid)
    }
}
