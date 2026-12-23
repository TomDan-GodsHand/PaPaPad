//! 壁纸对比度计算：采样图片顶部 12% 条带的平均相对亮度，判断顶栏是否应使用浅色文字。
//!
//! 以前通过外部 `awww query` 轮询实现；现在由内置 GTK4 Layer Shell 壁纸引擎
//! (`src/ui/wallpaper.rs`) 在解码壁纸时直接调用本模块计算。

const DARK_BG_THRESHOLD: f64 = 0.55;

pub fn relative_luminance(r: u8, g: u8, b: u8) -> f64 {
    (0.2126 * f64::from(r) + 0.7152 * f64::from(g) + 0.0722 * f64::from(b)) / 255.0
}

pub fn luminance_to_light_text(luminance: f64) -> bool {
    luminance < DARK_BG_THRESHOLD
}

/// 采样 RGBA8 图像顶部 12% 条带的平均亮度，返回 `true` 表示背景偏暗、顶栏应用浅色文字。
pub fn compute_top_band_light_text(rgba: &[u8], width: u32, height: u32) -> bool {
    if width == 0 || height == 0 {
        return true;
    }
    let expected = (width as usize).saturating_mul(height as usize).saturating_mul(4);
    if rgba.len() < expected {
        return true;
    }
    let band = ((height * 12) / 100).max(1);
    let step_x = (width / 64).max(1);
    let step_y = (band / 16).max(1);
    let mut sum = 0.0f64;
    let mut count = 0u64;
    let mut y = 0;
    while y < band {
        let mut x = 0;
        while x < width {
            let offset = ((y * width + x) * 4) as usize;
            sum += relative_luminance(rgba[offset], rgba[offset + 1], rgba[offset + 2]);
            count += 1;
            x += step_x;
        }
        y += step_y;
    }
    if count == 0 {
        return true;
    }
    luminance_to_light_text(sum / count as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dark_top_band_requests_light_text() {
        let rgba = vec![16u8, 20, 28, 255].repeat(32 * 32);
        assert!(compute_top_band_light_text(&rgba, 32, 32));
    }

    #[test]
    fn bright_top_band_requests_dark_text() {
        let rgba = vec![240u8, 242, 245, 255].repeat(32 * 32);
        assert!(!compute_top_band_light_text(&rgba, 32, 32));
    }

    #[test]
    fn empty_image_defaults_to_light_text() {
        assert!(compute_top_band_light_text(&[], 0, 0));
    }
}
