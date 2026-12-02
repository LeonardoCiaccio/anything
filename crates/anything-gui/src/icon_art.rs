//! The application icon, drawn procedurally: a magnifier over a rounded blue
//! tile. This file has no dependencies because the icon generator
//! (`examples/make_icons.rs`) includes it as well.

/// Render the icon as `size` x `size` straight-alpha RGBA, anti-aliased by
/// supersampling.
pub fn render(size: u32) -> Vec<u8> {
    let n = size as usize;
    let mut rgba = vec![0u8; n * n * 4];
    const SAMPLES: usize = 4;
    let s = size as f32;
    for y in 0..n {
        for x in 0..n {
            let mut acc = [0f32; 4];
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let px = (x as f32 + (sx as f32 + 0.5) / SAMPLES as f32) / s;
                    let py = (y as f32 + (sy as f32 + 0.5) / SAMPLES as f32) / s;
                    let c = icon_sample(px, py, size <= 32);
                    for (a, v) in acc.iter_mut().zip(c) {
                        *a += v;
                    }
                }
            }
            let count = (SAMPLES * SAMPLES) as f32;
            let i = (y * n + x) * 4;
            let alpha = acc[3] / count;
            for channel in 0..3 {
                // Samples are premultiplied; store straight alpha.
                let value = if alpha > 0.0 {
                    acc[channel] / count / alpha
                } else {
                    0.0
                };
                rgba[i + channel] = (value.clamp(0.0, 1.0) * 255.0).round() as u8;
            }
            rgba[i + 3] = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }
    rgba
}

/// Colour (premultiplied RGBA, 0..1) of the icon at normalised position.
/// `bold` draws heavier strokes and a larger tile, for sizes where the
/// regular ones would be thinner than a pixel.
fn icon_sample(x: f32, y: f32, bold: bool) -> [f32; 4] {
    // Rounded square tile.
    let half = if bold { 0.5 } else { 0.5 - 0.04 };
    let radius = 0.22;
    let dx = (x - 0.5).abs() - (half - radius);
    let dy = (y - 0.5).abs() - (half - radius);
    let outside = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt() + dx.max(dy).min(0.0) - radius;
    if outside > 0.0 {
        return [0.0; 4];
    }
    // Vertical gradient, blue to indigo.
    let top = [0.20, 0.55, 0.98];
    let bottom = [0.25, 0.30, 0.85];
    let mut color = [0.0f32; 3];
    for i in 0..3 {
        color[i] = top[i] + (bottom[i] - top[i]) * y;
    }
    // Magnifier: ring plus handle, in white.
    let (cx, cy, r) = (0.44, 0.44, 0.2);
    let thickness = if bold { 0.095 } else { 0.055 };
    let handle = if bold { 0.07 } else { 0.045 };
    let distance = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt();
    let on_ring = (distance - r).abs() <= thickness / 2.0;
    // Handle: a capsule from the ring towards the lower right.
    let dir = std::f32::consts::FRAC_1_SQRT_2;
    let (ax, ay) = (cx + dir * (r + 0.02), cy + dir * (r + 0.02));
    let (bx, by) = (cx + dir * (r + 0.27), cy + dir * (r + 0.27));
    let t = (((x - ax) * (bx - ax) + (y - ay) * (by - ay))
        / ((bx - ax).powi(2) + (by - ay).powi(2)))
    .clamp(0.0, 1.0);
    let hx = ax + (bx - ax) * t;
    let hy = ay + (by - ay) * t;
    let on_handle = ((x - hx).powi(2) + (y - hy).powi(2)).sqrt() <= handle;
    // Faint lens tint.
    if on_ring || on_handle {
        return [1.0, 1.0, 1.0, 1.0];
    }
    if distance < r {
        for c in &mut color {
            *c += (1.0 - *c) * 0.22;
        }
    }
    [color[0], color[1], color[2], 1.0]
}
