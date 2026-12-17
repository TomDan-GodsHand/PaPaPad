//! WallpaperContrast：通过 `awww query` 读取当前背景（纯色或图片），计算顶栏应使用
//! 浅色还是深色文字。纯色直接按亮度判断；图片采样顶部条带的平均亮度。

use std::path::Path;
use std::time::Duration;

use async_channel::Sender;
use tokio::process::Command;
use tracing::{info, warn};

use crate::protocol::AppEvent;

const POLL_INTERVAL: Duration = Duration::from_secs(5);
const DARK_BG_THRESHOLD: f64 = 0.55;

pub fn spawn(events: Sender<AppEvent>) {
    tokio::spawn(async move {
        let mut last: Option<bool> = None;
        let mut warned = false;
        let mut ticker = tokio::time::interval(POLL_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            match probe_light_text().await {
                Ok(light_text) => {
                    warned = false;
                    if last != Some(light_text) {
                        last = Some(light_text);
                        info!(light_text, "壁纸对比度更新");
                        if events
                            .send(AppEvent::WallpaperContrastChanged { light_text })
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                }
                Err(error) => {
                    if !warned {
                        warned = true;
                        warn!(%error, "读取壁纸对比度失败，保留上一结果");
                    }
                }
            }
        }
    });
}

async fn probe_light_text() -> Result<bool, String> {
    let output = Command::new("awww")
        .arg("query")
        .output()
        .await
        .map_err(|error| format!("执行 awww query 失败：{error}"))?;
    if !output.status.success() {
        return Err(format!(
            "awww query 失败：{}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    parse_query_output(&text)
}

fn parse_query_output(text: &str) -> Result<bool, String> {
    for line in text.lines() {
        let Some((_, displaying)) = line.split_once("currently displaying:") else {
            continue;
        };
        let displaying = displaying.trim();
        if let Some(hex) = displaying.strip_prefix("color:") {
            return parse_hex_color(hex.trim()).map(luminance_to_light_text);
        }
        if let Some(path) = displaying.strip_prefix("image:") {
            return image_light_text(Path::new(path.trim()));
        }
    }
    Err(format!("未找到 currently displaying：{text}"))
}

fn parse_hex_color(hex: &str) -> Result<f64, String> {
    let hex = hex.trim_start_matches('#');
    if hex.len() < 6 {
        return Err(format!("无法解析颜色：{hex}"));
    }
    let r = u8::from_str_radix(&hex[0..2], 16).map_err(|error| error.to_string())?;
    let g = u8::from_str_radix(&hex[2..4], 16).map_err(|error| error.to_string())?;
    let b = u8::from_str_radix(&hex[4..6], 16).map_err(|error| error.to_string())?;
    Ok(relative_luminance(r, g, b))
}

fn relative_luminance(r: u8, g: u8, b: u8) -> f64 {
    (0.2126 * f64::from(r) + 0.7152 * f64::from(g) + 0.0722 * f64::from(b)) / 255.0
}

fn luminance_to_light_text(luminance: f64) -> bool {
    luminance < DARK_BG_THRESHOLD
}

fn image_light_text(path: &Path) -> Result<bool, String> {
    let image =
        image::open(path).map_err(|error| format!("读取壁纸 {} 失败：{error}", path.display()))?;
    let rgba = image.to_rgba8();
    let width = rgba.width();
    let height = rgba.height();
    if width == 0 || height == 0 {
        return Err("壁纸尺寸为 0".into());
    }
    // 顶栏只压在屏幕最上方：采样顶部 12% 的条带。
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
            let raw = rgba.as_raw();
            sum += relative_luminance(raw[offset], raw[offset + 1], raw[offset + 2]);
            count += 1;
            x += step_x;
        }
        y += step_y;
    }
    if count == 0 {
        return Err("壁纸采样点为空".into());
    }
    Ok(luminance_to_light_text(sum / count as f64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_color_query() {
        let text = ": eDP-1: 1563x1042, scale: 1.75, currently displaying: color: 000000\n";
        assert!(parse_query_output(text).unwrap());
    }

    #[test]
    fn rejects_unknown_output() {
        assert!(parse_query_output("nothing here").is_err());
    }
}
