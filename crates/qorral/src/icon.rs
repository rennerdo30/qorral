//! Qorral's SVG-derived app icon (`assets/logo/qorral-icon.svg` → `assets/qorral-64.png`
//! and `assets/qorral.ico`). Used for the runtime window icon and the title-bar mark,
//! so Explorer, Start menu, taskbar, installer, and app window all share one logo.

const ICON_64_PNG: &[u8] = include_bytes!("../assets/qorral-64.png");

/// Decodes the embedded 64×64 straight-alpha RGBA logo.
pub fn icon_64() -> (u32, u32, Vec<u8>) {
    let mut dec = png::Decoder::new(std::io::Cursor::new(ICON_64_PNG));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA);
    let Ok(mut reader) = dec.read_info() else {
        return (64, 64, vec![0; 64 * 64 * 4]);
    };
    let mut buf = vec![0u8; reader.output_buffer_size().unwrap_or(64 * 64 * 4)];
    let Ok(info) = reader.next_frame(&mut buf) else {
        return (64, 64, vec![0; 64 * 64 * 4]);
    };
    buf.truncate(info.buffer_size());
    (info.width, info.height, buf)
}

/// Returns the logo scaled with premultiplied bilinear filtering to `size x size` RGBA.
pub fn render_rgba(size: u32) -> Vec<u8> {
    let (sw, sh, src) = icon_64();
    let dst_s = size.clamp(16, 256) as usize;
    if sw as usize == dst_s && sh as usize == dst_s {
        return src;
    }
    let (sw, sh) = (sw as usize, sh as usize);
    let mut out = vec![0u8; dst_s * dst_s * 4];
    for dy in 0..dst_s {
        let y0 = (dy as f32) * sh as f32 / dst_s as f32;
        let y1 = ((dy + 1) as f32) * sh as f32 / dst_s as f32;
        let sy0 = (y0.floor() as usize).min(sh - 1);
        let sy1 = (y1.ceil() as usize).clamp(sy0 + 1, sh);
        for dx in 0..dst_s {
            let x0 = (dx as f32) * sw as f32 / dst_s as f32;
            let x1 = ((dx + 1) as f32) * sw as f32 / dst_s as f32;
            let sx0 = (x0.floor() as usize).min(sw - 1);
            let sx1 = (x1.ceil() as usize).clamp(sx0 + 1, sw);
            let (mut r, mut g, mut b, mut a, mut wsum) = (0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32);
            for sy in sy0..sy1 {
                let wy = ((sy as f32 + 1.0).min(y1) - (sy as f32).max(y0)).max(0.0);
                for sx in sx0..sx1 {
                    let wx = ((sx as f32 + 1.0).min(x1) - (sx as f32).max(x0)).max(0.0);
                    let w = wx * wy;
                    let i = (sy * sw + sx) * 4;
                    let alpha = src[i + 3] as f32 / 255.0;
                    r += src[i] as f32 * alpha * w;
                    g += src[i + 1] as f32 * alpha * w;
                    b += src[i + 2] as f32 * alpha * w;
                    a += alpha * w;
                    wsum += w;
                }
            }
            let o = (dy * dst_s + dx) * 4;
            if a > 1e-6 && wsum > 0.0 {
                out[o] = (r / a).round().clamp(0.0, 255.0) as u8;
                out[o + 1] = (g / a).round().clamp(0.0, 255.0) as u8;
                out[o + 2] = (b / a).round().clamp(0.0, 255.0) as u8;
                out[o + 3] = (a / wsum * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

pub fn write_icon_png(path: &std::path::Path, size: u32) -> Result<(), String> {
    let s = size.clamp(16, 256);
    let rgba = render_rgba(s);
    crate::snapshot::write_png(path, &rgba, s as usize, s as usize)
}

/// Small (title bar) and big (taskbar / Alt+Tab) icon pixel sizes for `scale`.
pub fn sizes(scale: f64) -> (u32, u32) {
    let s = if scale.is_finite() { scale.clamp(1.0, 4.0) } else { 1.0 };
    ((16.0 * s).round() as u32, (32.0 * s).round() as u32)
}

fn winit_icon(size: u32) -> Option<winit::window::Icon> {
    let s = size.clamp(16, 256);
    winit::window::Icon::from_rgba(render_rgba(s), s, s).ok()
}

/// Applies both the small window icon and the Windows taskbar / Alt+Tab big icon
/// (`WM_SETICON` `ICON_BIG`) at the monitor's exact DPI scale.
pub fn apply(window: &winit::window::Window, scale: f64) {
    let (small, big) = sizes(scale);
    window.set_window_icon(winit_icon(small));
    #[cfg(windows)]
    {
        use winit::platform::windows::WindowExtWindows;
        window.set_taskbar_icon(winit_icon(big));
    }
    #[cfg(not(windows))]
    let _ = big;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_svg_icon_decodes_and_scales_cleanly() {
        let (w, h, px) = icon_64();
        assert_eq!((w, h), (64, 64));
        assert_eq!(px.len(), 64 * 64 * 4);
        assert_eq!(px[3], 0, "top-left corner is transparent");
        let center = (32 * 64 + 32) * 4;
        assert_eq!(px[center + 3], 255, "center of icon is opaque");
        let small = render_rgba(26);
        assert_eq!(small.len(), 26 * 26 * 4);
        assert_eq!(small[3], 0);
        assert_eq!(sizes(1.0), (16, 32));
        assert_eq!(sizes(1.5), (24, 48));
        assert_eq!(sizes(2.0), (32, 64));
        assert_eq!(sizes(f64::NAN), (16, 32));
    }
}
