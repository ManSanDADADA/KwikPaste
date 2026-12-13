//! 截图扩展的宿主桥接：快捷键入口与贴图写回。进程监督与请求分派在这里实现。
pub use kwikpaste_ext_protocol::ScreenshotMode;

use crate::{Core, Result};

impl Core {
    /// 截图快捷键按下：扩展进程在跑时让它开始截图。
    pub fn screenshot_start(&self, mode: ScreenshotMode) {
        log::info!("screenshot hotkey pressed: {mode:?}");
    }

    /// 把贴图上当前显示的 PNG 写回剪贴板；监听会把它记成一条新的图片记录。
    pub async fn copy_png(&self, png: Vec<u8>) -> Result<()> {
        let core = self.clone();
        self.hop(async move { core.0.clipboard()?.set_png(png) })
            .await
    }
}
