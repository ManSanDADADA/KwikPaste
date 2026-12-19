//! 托盘的自定义图标：用户选的图片缩进透明方块，存成配置目录里的 PNG，托盘样式为「自定义」时读取。

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Context;
use image::imageops::{self, FilterType};
use image::{DynamicImage, ImageFormat, RgbaImage};

use crate::error::Result;
use crate::root::Core;

const FILENAME: &str = "tray-icon.png";
/// 边长：Windows 200% 缩放的托盘用 32 px、macOS 菜单栏 @2x 用 36 px，留出余量。
const SIZE: u32 = 64;

impl Core {
    /// 导入的托盘图标所在位置（还没导入过时文件不存在）。
    pub fn custom_tray_icon_path(&self) -> Result<PathBuf> {
        Ok(self.0.paths.config_dir()?.join(FILENAME))
    }

    /// 读取 `source`，等比缩进 64×64 的透明方块后替换之前导入的托盘图标。
    pub fn import_tray_icon(&self, source: &Path) -> Result<()> {
        let image = crate::imaging::open(source)
            .and_then(|reader| reader.decode())
            .with_context(|| format!("could not read tray icon image {source:?}"))?;
        let path = self.custom_tray_icon_path()?;
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).with_context(|| format!("failed to create {dir:?}"))?;
        }
        square(&image)
            .save_with_format(&path, ImageFormat::Png)
            .with_context(|| format!("failed to write tray icon {path:?}"))?;
        Ok(())
    }
}

/// 等比缩放到边长 [`SIZE`] 以内，居中放进透明方块。
fn square(image: &DynamicImage) -> RgbaImage {
    let fitted = image.resize(SIZE, SIZE, FilterType::Lanczos3).into_rgba8();
    let mut canvas = RgbaImage::new(SIZE, SIZE);
    let x = (SIZE - fitted.width()) / 2;
    let y = (SIZE - fitted.height()) / 2;
    imageops::overlay(&mut canvas, &fitted, x.into(), y.into());
    canvas
}

#[cfg(test)]
mod tests {
    use image::Rgba;

    use super::*;

    #[test]
    fn wide_images_are_centered_in_a_transparent_square() {
        let red = Rgba([255, 0, 0, 255]);
        let icon = square(&DynamicImage::ImageRgba8(RgbaImage::from_pixel(
            100, 50, red,
        )));

        assert_eq!(icon.dimensions(), (SIZE, SIZE));
        assert_eq!(icon.get_pixel(32, 0)[3], 0);
        assert_eq!(*icon.get_pixel(32, 32), red);
    }
}
