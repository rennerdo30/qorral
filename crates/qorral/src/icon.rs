//! Renders Qorral's mark (the rounded `#7B93FF` square holding a `#0B0E1A`
//! ring with a tail) at any square size as straight-alpha RGBA, for both the
//! runtime window icon and the `.ico` / installer artwork (`--icon-png`).

use crate::theme as th;

/// Renders a crisp anti-aliased `size x size` RGBA icon (4x supersampled).
pub fn render_rgba(size: u32) -> Vec<u8> {
    let s = size.clamp(16, 1024) as usize;
    let mut out = vec![0u8; s * s * 4];
    let ss = 4usize;
    let inv_s = 1.0 / (s * ss) as f32;

    let bg_top = ((th::ACCENT >> 16) & 0xff) as f32;
    let bg_top_g = ((th::ACCENT >> 8) & 0xff) as f32;
    let bg_top_b = (th::ACCENT & 0xff) as f32;
    // Slightly deeper indigo at the bottom edge for depth.
    let bg_bot_r = (bg_top * 0.80).clamp(0.0, 255.0);
    let bg_bot_g = (bg_top_g * 0.82).clamp(0.0, 255.0);
    let bg_bot_b = (bg_top_b * 0.96).clamp(0.0, 255.0);

    let fg_r = ((th::ACCENT_TEXT >> 16) & 0xff) as f32;
    let fg_g = ((th::ACCENT_TEXT >> 8) & 0xff) as f32;
    let fg_b = (th::ACCENT_TEXT & 0xff) as f32;

    let pad = 0.04f32;
    let half = 0.5 - pad;
    let corner_r = 0.27f32;
    let ring_r = 0.245f32;
    let ring_half_w = 0.056f32;

    // Tail segment from (0.5 + 0.115, 0.5 + 0.115) to (0.5 + 0.275, 0.5 + 0.275).
    let ax = 0.115f32;
    let ay = 0.115f32;
    let bx = 0.275f32;
    let by = 0.275f32;
    let abx = bx - ax;
    let aby = by - ay;
    let ab_len2 = abx * abx + aby * aby;

    for y in 0..s {
        for x in 0..s {
            let mut acc_r = 0.0f32;
            let mut acc_g = 0.0f32;
            let mut acc_b = 0.0f32;
            let mut acc_a = 0.0f32;

            for sy in 0..ss {
                let ny = ((y * ss + sy) as f32 + 0.5) * inv_s;
                let dy = ny - 0.5;
                let t = ny.clamp(0.0, 1.0);
                let br = bg_top + (bg_bot_r - bg_top) * t;
                let bg = bg_top_g + (bg_bot_g - bg_top_g) * t;
                let bb = bg_top_b + (bg_bot_b - bg_top_b) * t;

                for sx in 0..ss {
                    let nx = ((x * ss + sx) as f32 + 0.5) * inv_s;
                    let dx = nx - 0.5;

                    // Signed distance to rounded square.
                    let qx = dx.abs() - (half - corner_r);
                    let qy = dy.abs() - (half - corner_r);
                    let dist_sq = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - corner_r;
                    if dist_sq > 0.0 {
                        continue;
                    }

                    // Distance to Q ring and diagonal tail.
                    let d_ring = (dx.hypot(dy) - ring_r).abs() - ring_half_w;
                    let proj = (((dx - ax) * abx + (dy - ay) * aby) / ab_len2).clamp(0.0, 1.0);
                    let px = ax + abx * proj;
                    let py = ay + aby * proj;
                    let d_tail = (dx - px).hypot(dy - py) - ring_half_w;

                    let (r, g, b) = if d_ring <= 0.0 || d_tail <= 0.0 { (fg_r, fg_g, fg_b) } else { (br, bg, bb) };
                    acc_r += r;
                    acc_g += g;
                    acc_b += b;
                    acc_a += 1.0;
                }
            }

            let samples = (ss * ss) as f32;
            let i = (y * s + x) * 4;
            if acc_a > 0.0 {
                out[i] = (acc_r / acc_a).round().clamp(0.0, 255.0) as u8;
                out[i + 1] = (acc_g / acc_a).round().clamp(0.0, 255.0) as u8;
                out[i + 2] = (acc_b / acc_a).round().clamp(0.0, 255.0) as u8;
                out[i + 3] = (acc_a / samples * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

pub fn write_icon_png(path: &std::path::Path, size: u32) -> Result<(), String> {
    let s = size.clamp(16, 1024);
    let rgba = render_rgba(s);
    crate::snapshot::write_png(path, &rgba, s as usize, s as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_has_transparent_corners_and_opaque_mark() {
        let px = render_rgba(64);
        assert_eq!(px.len(), 64 * 64 * 4);
        assert_eq!(px[3], 0, "top-left corner is transparent");
        let center = (32 * 64 + 32) * 4;
        assert_eq!(px[center + 3], 255, "center of icon is opaque");
    }
}
