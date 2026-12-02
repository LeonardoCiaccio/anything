//! Small vector icons painted directly, so they stay crisp at any scale and
//! no image assets are needed.

use anything_core::filetypes::Category;
use eframe::egui::{self, pos2, vec2, Color32, Painter, Pos2, Rect, Shape, Stroke};

/// Signature colour of a file category.
pub fn category_color(category: Category) -> Color32 {
    match category {
        Category::Folder => Color32::from_rgb(232, 174, 60),
        Category::Document => Color32::from_rgb(43, 124, 211),
        Category::Pdf => Color32::from_rgb(217, 69, 59),
        Category::Spreadsheet => Color32::from_rgb(46, 158, 91),
        Category::Presentation => Color32::from_rgb(224, 123, 57),
        Category::Text => Color32::from_rgb(128, 136, 148),
        Category::Code => Color32::from_rgb(139, 111, 214),
        Category::Image => Color32::from_rgb(36, 163, 163),
        Category::Audio => Color32::from_rgb(214, 91, 160),
        Category::Video => Color32::from_rgb(91, 107, 214),
        Category::Archive => Color32::from_rgb(162, 123, 79),
        Category::Executable => Color32::from_rgb(95, 107, 122),
        Category::Ebook => Color32::from_rgb(150, 130, 40),
        Category::Other => Color32::from_rgb(160, 164, 171),
    }
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let lerp = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(lerp(a.r(), b.r()), lerp(a.g(), b.g()), lerp(a.b(), b.b()))
}

/// Paint the icon for a file category inside `rect` (roughly square).
pub fn paint_category(painter: &Painter, rect: Rect, category: Category) {
    let color = category_color(category);
    let size = rect.width().min(rect.height());
    let rect = Rect::from_center_size(rect.center(), vec2(size, size));
    if category == Category::Folder {
        paint_folder(painter, rect, color);
    } else {
        paint_page(painter, rect, color);
    }
}

fn paint_folder(painter: &Painter, rect: Rect, color: Color32) {
    let w = rect.width();
    let h = rect.height();
    let left = rect.left() + w * 0.06;
    let right = rect.right() - w * 0.06;
    let top = rect.top() + h * 0.18;
    let bottom = rect.bottom() - h * 0.14;
    let radius = w * 0.09;
    // Tab behind the body.
    let tab = Rect::from_min_max(pos2(left, top), pos2(left + w * 0.42, top + h * 0.3));
    painter.rect_filled(tab, radius, mix(color, Color32::BLACK, 0.18));
    let body = Rect::from_min_max(pos2(left, top + h * 0.14), pos2(right, bottom));
    painter.rect_filled(body, radius, color);
}

fn paint_page(painter: &Painter, rect: Rect, color: Color32) {
    let w = rect.width();
    let h = rect.height();
    let left = rect.left() + w * 0.17;
    let right = rect.right() - w * 0.17;
    let top = rect.top() + h * 0.06;
    let bottom = rect.bottom() - h * 0.06;
    let fold = w * 0.26;
    let outline: Vec<Pos2> = vec![
        pos2(left, top),
        pos2(right - fold, top),
        pos2(right, top + fold),
        pos2(right, bottom),
        pos2(left, bottom),
    ];
    painter.add(Shape::convex_polygon(outline, color, Stroke::NONE));
    // Folded corner.
    let corner: Vec<Pos2> = vec![
        pos2(right - fold, top),
        pos2(right, top + fold),
        pos2(right - fold, top + fold),
    ];
    painter.add(Shape::convex_polygon(
        corner,
        mix(color, Color32::WHITE, 0.55),
        Stroke::NONE,
    ));
    // Two "text" lines.
    let line = mix(color, Color32::WHITE, 0.75);
    let stroke = Stroke::new((h * 0.07).max(1.0), line);
    let inset = w * 0.12;
    for fraction in [0.58, 0.76] {
        let y = top + (bottom - top) * fraction;
        painter.line_segment([pos2(left + inset, y), pos2(right - inset, y)], stroke);
    }
}

/// The application icon: a magnifier over a rounded blue tile, rendered
/// procedurally (anti-aliased by supersampling).
pub fn app_icon(size: u32) -> egui::IconData {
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
                    let c = icon_sample(px, py);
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
    egui::IconData {
        rgba,
        width: size,
        height: size,
    }
}

/// Colour (premultiplied RGBA, 0..1) of the icon at normalised position.
fn icon_sample(x: f32, y: f32) -> [f32; 4] {
    // Rounded square tile.
    let half = 0.5 - 0.04;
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
    let thickness = 0.055;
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
    let on_handle = ((x - hx).powi(2) + (y - hy).powi(2)).sqrt() <= 0.045;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_has_transparent_corners_and_an_opaque_centre() {
        let icon = app_icon(64);
        assert_eq!(icon.rgba.len(), 64 * 64 * 4);
        assert_eq!(icon.rgba[3], 0, "corner must be transparent");
        let centre = (32 * 64 + 32) * 4;
        assert_eq!(icon.rgba[centre + 3], 255);
    }
}
