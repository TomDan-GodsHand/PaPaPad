//! 自研启动画面原型：`papapad --boot-splash` 直接向 /dev/fb0 绘制品牌启动图。
//!
//! 依赖内核 fbdev（Surface 上 /dev/fb0 = 2736x1824 32bpp，stride 10944）；
//! 由 systemd 早期 service 在 greetd 前执行（见 config/papapad-splash.service 与
//! scripts/install-splash.sh）。后续可走 initramfs 阶段实现更早显示。
//! `PAPAPAD_FB_DEVICE` 可覆盖设备路径用于离线测试。

use std::env;
use std::fs;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::raw::c_void;
use std::time::{Duration, Instant};

use tracing::info;

const SPLASH_PNG: &[u8] = include_bytes!("../assets/boot-splash.png");
const SHUTDOWN_PNG: &[u8] = include_bytes!("../assets/shutdown-splash.png");

pub fn run() -> i32 {
    match draw(SPLASH_PNG, true) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("boot-splash: {error}");
            1
        }
    }
}

pub fn run_shutdown() -> i32 {
    match draw(SHUTDOWN_PNG, false) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("boot-splash: {error}");
            1
        }
    }
}

fn read_u32(path: &str) -> Result<u32, String> {
    fs::read_to_string(path)
        .map_err(|error| format!("读取 {path} 失败：{error}"))?
        .trim()
        .parse::<u32>()
        .map_err(|error| format!("解析 {path} 失败：{error}"))
}

fn draw(png: &[u8], wait_for_fb: bool) -> Result<(), String> {
    let sys = "/sys/class/graphics/fb0";
    if wait_for_fb {
        // 服务不再等 systemd-udev-settle：fb0 可能刚出现，短暂等一下（最多 4s）。
        let deadline = Instant::now() + Duration::from_secs(4);
        while !std::path::Path::new(&format!("{sys}/virtual_size")).exists() {
            if Instant::now() >= deadline {
                return Err("等待 /dev/fb0 超时".to_string());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    let virtual_size = fs::read_to_string(format!("{sys}/virtual_size"))
        .map_err(|error| format!("读取 fb virtual_size 失败：{error}"))?;
    let mut dims = virtual_size.trim().split(',');
    let width = dims
        .next()
        .and_then(|v| v.parse::<u32>().ok())
        .ok_or_else(|| "无法解析 fb 宽度".to_string())?;
    let height = dims
        .next()
        .and_then(|v| v.parse::<u32>().ok())
        .ok_or_else(|| "无法解析 fb 高度".to_string())?;
    let bpp = read_u32(&format!("{sys}/bits_per_pixel"))?;
    if bpp != 32 {
        return Err(format!("仅支持 32bpp framebuffer（当前 {bpp}）"));
    }
    let stride = read_u32(&format!("{sys}/stride")).unwrap_or(width * 4);
    if (stride as usize) < (width as usize * 4) {
        return Err(format!("fb stride 异常：{stride}"));
    }

    let asset = image::load_from_memory(png)
        .map_err(|error| format!("解码启动画面失败：{error}"))?
        .to_rgb8();
    let image = if asset.dimensions() == (width, height) {
        asset
    } else {
        image::imageops::resize(&asset, width, height, image::imageops::FilterType::Triangle)
    };

    let device = env::var("PAPAPAD_FB_DEVICE").unwrap_or_else(|_| "/dev/fb0".to_string());
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&device)
        .map_err(|error| format!("打开 {device} 失败：{error}"))?;
    let length = stride as usize * height as usize;
    let mapped = unsafe {
        libc::mmap(
            std::ptr::null_mut::<c_void>(),
            length,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            file.as_raw_fd(),
            0,
        )
    };
    if mapped == libc::MAP_FAILED {
        return Err(format!(
            "mmap {device} 失败：{}",
            std::io::Error::last_os_error()
        ));
    }
    let stride_words = (stride / 4) as usize;
    // 先在内存里把整张图转换成 u32 像素，再一次性按行拷贝进 framebuffer；
    // 避免慢速逐像素写 mmap 时屏幕从上到下“刷出来”。
    let raw = image.into_raw();
    let staged: Vec<u32> = raw
        .chunks_exact(3)
        .map(|pixel| ((pixel[0] as u32) << 16) | ((pixel[1] as u32) << 8) | pixel[2] as u32)
        .collect();
    if wait_for_fb {
        // 清掉 VT1 的早期内核/用户态日志缓冲：cage 退出时 fbcon 不会再闪回满屏文字。
        if let Ok(mut tty) = fs::OpenOptions::new().write(true).open("/dev/tty1") {
            let _ = tty.write_all(b"\x1b[2J\x1b[H\x1b[3J");
        }
    }
    let pixels = unsafe {
        std::slice::from_raw_parts_mut(mapped as *mut u32, stride_words * height as usize)
    };
    for y in 0..height as usize {
        let src_start = y * width as usize;
        let dst_start = y * stride_words;
        unsafe {
            std::ptr::copy_nonoverlapping(
                staged.as_ptr().add(src_start),
                pixels.as_mut_ptr().add(dst_start),
                width as usize,
            );
        }
    }
    unsafe {
        libc::msync(mapped, length, libc::MS_SYNC);
        libc::munmap(mapped, length);
    }
    info!(device = %device, width, height, bpp, stride, "PaPaPad 启动画面已绘制到 framebuffer");
    Ok(())
}
