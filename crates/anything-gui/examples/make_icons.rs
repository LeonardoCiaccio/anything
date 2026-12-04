//! Makes the icon files under `assets/` from the two drawings there,
//! `logo.svg` and (for the smallest sizes) `logo-small.svg`:
//!
//! ```text
//! cargo run -p anything --example make_icons
//! ```
//!
//! The files are committed so that building and packaging need no extra
//! step. A test in this file says when they are not those of the drawings
//! any more.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ExtendedColorType, ImageEncoder};
use resvg::{tiny_skia, usvg};

/// Sizes stored in the Windows icon; 256 is stored as PNG, the others as
/// bitmaps, which is what Windows expects.
const ICO_SIZES: [u32; 8] = [16, 20, 24, 32, 40, 48, 64, 256];
/// Sizes installed into the Linux icon theme.
const PNG_SIZES: [u32; 7] = [16, 32, 48, 64, 128, 256, 512];
/// A size that the program carries in itself besides some of those, for the
/// tray, where a file cannot be named.
const APP_SIZES: [u32; 1] = [22];
/// The size of the picture that the program on a Mac carries, for the Dock.
const APP_SIZE_ON_A_MAC: u32 = 512;
/// The pictures in the macOS icon, by the names the format gives them:
/// each size in points once as it is and once for screens with twice the
/// dots. This is the list that the system's own `iconutil` writes: the two
/// smallest as plain colour values, the others as PNG.
const ICNS_ENTRIES: [(&[u8; 4], u32); 10] = [
    (b"ic04", 16),
    (b"ic11", 32),
    (b"ic05", 32),
    (b"ic12", 64),
    (b"ic07", 128),
    (b"ic13", 256),
    (b"ic08", 256),
    (b"ic14", 512),
    (b"ic09", 512),
    (b"ic10", 1024),
];

/// Up to this many dots the drawing for small sizes is used: the lines of
/// the other one would be thinner than a dot.
const SMALL_UP_TO: u32 = 40;
/// The side of both drawings, in their own units.
const SIDE: f32 = 1024.0;

/// The two drawings, as the text of their files.
struct Drawings {
    large: String,
    small: String,
}

impl Drawings {
    fn read(assets: &Path) -> io::Result<Self> {
        Ok(Self {
            large: fs::read_to_string(assets.join("logo.svg"))?,
            small: fs::read_to_string(assets.join("logo-small.svg"))?,
        })
    }

    fn of(&self, size: u32) -> &str {
        if size <= SMALL_UP_TO {
            &self.small
        } else {
            &self.large
        }
    }

    /// The icon for Linux and Windows, as `size` x `size` straight-alpha
    /// RGBA. The tile fills small pictures and leaves a little room around
    /// itself in larger ones.
    fn plain(&self, size: u32) -> io::Result<Vec<u8>> {
        if size <= SMALL_UP_TO {
            rasterize(self.of(size), size)
        } else {
            rasterize(&placed(self.of(size), 0.92, ""), size)
        }
    }

    /// The icon as macOS shows programs: the tile takes up the part of the
    /// picture that the tiles of other programs take up (824 of 1024
    /// points), and has a soft shadow below it.
    fn for_mac(&self, size: u32) -> io::Result<Vec<u8>> {
        const SHADOW: &str = r##"<defs><filter id="soft" x="-20%" y="-20%" width="140%" height="140%">
<feGaussianBlur stdDeviation="11"/></filter></defs>
<rect x="100" y="112" width="824" height="824" rx="185" fill="#000" fill-opacity="0.3" filter="url(#soft)"/>"##;
        rasterize(&placed(self.of(size), 824.0 / SIDE, SHADOW), size)
    }
}

/// A drawing made smaller, to `part` of the side, in the middle of a
/// picture of the same size, on top of `under`.
fn placed(drawing: &str, part: f32, under: &str) -> String {
    let edge = SIDE * (1.0 - part) / 2.0;
    // (A drawing starts with its own <svg>, which may stand inside another.)
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {SIDE} {SIDE}">{under}
<g transform="translate({edge} {edge}) scale({part})">{drawing}</g></svg>"#
    )
}

/// A drawing as `size` x `size` straight-alpha RGBA.
fn rasterize(svg: &str, size: u32) -> io::Result<Vec<u8>> {
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default()).map_err(io::Error::other)?;
    let mut pixmap = tiny_skia::Pixmap::new(size, size)
        .ok_or_else(|| io::Error::other("a picture without a size"))?;
    let scale = size as f32 / tree.size().width();
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    Ok(pixmap
        .pixels()
        .iter()
        .flat_map(|pixel| {
            let color = pixel.demultiply();
            [color.red(), color.green(), color.blue(), color.alpha()]
        })
        .collect())
}

fn png(size: u32, rgba: &[u8]) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    PngEncoder::new_with_quality(&mut out, CompressionType::Best, FilterType::Adaptive)
        .write_image(rgba, size, size, ExtendedColorType::Rgba8)
        .map_err(io::Error::other)?;
    Ok(out)
}

/// A 32-bit device independent bitmap as stored inside an `.ico` file.
fn dib(size: u32, rgba: &[u8]) -> Vec<u8> {
    let n = size as usize;
    let mask_stride = n.div_ceil(32) * 4;
    let mut out = Vec::with_capacity(40 + n * n * 4 + mask_stride * n);
    out.extend(40u32.to_le_bytes()); // header size
    out.extend((size as i32).to_le_bytes());
    out.extend((size as i32 * 2).to_le_bytes()); // colour rows + mask rows
    out.extend(1u16.to_le_bytes()); // planes
    out.extend(32u16.to_le_bytes()); // bits per pixel
    out.extend(0u32.to_le_bytes()); // uncompressed
    out.extend(((n * n * 4 + mask_stride * n) as u32).to_le_bytes());
    out.extend([0u8; 16]); // resolution and palette: unused
    for y in (0..n).rev() {
        for x in 0..n {
            let p = &rgba[(y * n + x) * 4..][..4];
            out.extend([p[2], p[1], p[0], p[3]]);
        }
    }
    for y in (0..n).rev() {
        let mut row = vec![0u8; mask_stride];
        for x in 0..n {
            if rgba[(y * n + x) * 4 + 3] == 0 {
                row[x / 8] |= 0x80 >> (x % 8);
            }
        }
        out.extend(row);
    }
    out
}

fn ico(drawings: &Drawings) -> io::Result<Vec<u8>> {
    let images: Vec<(u32, Vec<u8>)> = ICO_SIZES
        .iter()
        .map(|&size| {
            let rgba = drawings.plain(size)?;
            let data = if size >= 256 {
                png(size, &rgba)?
            } else {
                dib(size, &rgba)
            };
            Ok((size, data))
        })
        .collect::<io::Result<_>>()?;
    let mut out = Vec::new();
    out.extend(0u16.to_le_bytes());
    out.extend(1u16.to_le_bytes()); // type: icon
    out.extend((images.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * images.len();
    for (size, data) in &images {
        let side = if *size >= 256 { 0 } else { *size as u8 };
        out.extend([side, side, 0, 0]);
        out.extend(1u16.to_le_bytes()); // planes
        out.extend(32u16.to_le_bytes()); // bits per pixel
        out.extend((data.len() as u32).to_le_bytes());
        out.extend((offset as u32).to_le_bytes());
        offset += data.len();
    }
    for (_, data) in &images {
        out.extend(data);
    }
    Ok(out)
}

/// A small picture of the macOS icon: after the word `ARGB`, all alpha
/// values, then all red ones, and so on. Each of the four is a sequence of
/// runs; a run that starts with a byte below 128 holds that many bytes
/// plus one as they are. (The other kind, for repeated bytes, is not
/// needed to write a valid picture.)
fn argb(rgba: &[u8]) -> Vec<u8> {
    let mut out = b"ARGB".to_vec();
    for channel in [3, 0, 1, 2] {
        let values: Vec<u8> = rgba.chunks_exact(4).map(|pixel| pixel[channel]).collect();
        for run in values.chunks(128) {
            out.push(run.len() as u8 - 1);
            out.extend(run);
        }
    }
    out
}

/// The macOS icon: a list of pictures, each under a name that says its
/// size.
fn icns(drawings: &Drawings) -> io::Result<Vec<u8>> {
    let mut body = Vec::new();
    for (name, size) in ICNS_ENTRIES {
        let rgba = drawings.for_mac(size)?;
        let data = if matches!(name, b"ic04" | b"ic05") {
            argb(&rgba)
        } else {
            png(size, &rgba)?
        };
        body.extend(name);
        body.extend((data.len() as u32 + 8).to_be_bytes());
        body.extend(data);
    }
    let mut out = Vec::with_capacity(body.len() + 8);
    out.extend(b"icns");
    out.extend((body.len() as u32 + 8).to_be_bytes());
    out.extend(body);
    Ok(out)
}

/// The PNG files, by their names under `assets/`, each as its size and its
/// dots (straight-alpha RGBA).
fn pictures(drawings: &Drawings) -> io::Result<Vec<(String, u32, Vec<u8>)>> {
    let mut all = Vec::new();
    for size in PNG_SIZES {
        let name = format!("icons/anything-{size}.png");
        all.push((name, size, drawings.plain(size)?));
    }
    for size in APP_SIZES {
        all.push((format!("app/icon-{size}.png"), size, drawings.plain(size)?));
    }
    all.push((
        format!("app/icon-mac-{APP_SIZE_ON_A_MAC}.png"),
        APP_SIZE_ON_A_MAC,
        drawings.for_mac(APP_SIZE_ON_A_MAC)?,
    ));
    Ok(all)
}

fn write(path: &Path, data: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, data)?;
    println!("{} ({} bytes)", path.display(), data.len());
    Ok(())
}

fn assets() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets")
}

fn main() -> io::Result<()> {
    let drawings = Drawings::read(&assets())?;
    // Somewhere else if asked, for looking at what would be written.
    let into = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(assets);
    write(&into.join("anything.ico"), &ico(&drawings)?)?;
    write(&into.join("anything.icns"), &icns(&drawings)?)?;
    for (name, size, rgba) in pictures(&drawings)? {
        write(&into.join(name), &png(size, &rgba)?)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How far two pictures are apart: the largest and the average
    /// difference of a colour value, with transparency taken into account
    /// (what is behind a transparent dot does not matter).
    fn apart(a: &[u8], b: &[u8]) -> (u32, f64) {
        assert_eq!(a.len(), b.len());
        let seen = |pixel: &[u8]| {
            let alpha = pixel[3] as u32;
            [
                pixel[0] as u32 * alpha / 255,
                pixel[1] as u32 * alpha / 255,
                pixel[2] as u32 * alpha / 255,
                alpha,
            ]
        };
        let (mut largest, mut sum) = (0, 0u64);
        for (p, q) in a.chunks_exact(4).zip(b.chunks_exact(4)) {
            for (x, y) in seen(p).into_iter().zip(seen(q)) {
                let difference = x.abs_diff(y);
                largest = largest.max(difference);
                sum += difference as u64;
            }
        }
        (largest, sum as f64 / a.len() as f64)
    }

    /// The files under `assets/` are those that the drawings give. (Drawn
    /// on another kind of computer, a dot may come out a shade different,
    /// which is why they are not compared byte by byte.)
    #[test]
    fn the_icon_files_are_those_of_the_drawings() {
        let drawings = Drawings::read(&assets()).unwrap();
        for (name, size, rgba) in pictures(&drawings).unwrap() {
            let file = assets().join(&name);
            let kept = image::open(&file)
                .unwrap_or_else(|e| panic!("{}: {e}", file.display()))
                .into_rgba8();
            assert_eq!((kept.width(), kept.height()), (size, size), "{name}");
            let (largest, average) = apart(kept.as_raw(), &rgba);
            assert!(
                largest <= 24 && average < 0.5,
                "{name} is not what the drawing gives any more (apart by up to {largest}, \
                 {average:.2} on average): cargo run -p anything --example make_icons"
            );
        }
        // The two files of several pictures are written in the same run;
        // that they are there and of the right kind is all that is looked at.
        let ico = fs::read(assets().join("anything.ico")).unwrap();
        assert_eq!(ico[..6], [0, 0, 1, 0, ICO_SIZES.len() as u8, 0]);
        let icns = fs::read(assets().join("anything.icns")).unwrap();
        assert_eq!(&icns[..4], b"icns");
        assert_eq!(
            u32::from_be_bytes(icns[4..8].try_into().unwrap()) as usize,
            icns.len()
        );
    }

    #[test]
    fn a_changed_drawing_is_noticed() {
        let drawings = Drawings::read(&assets()).unwrap();
        let other = Drawings {
            large: drawings.large.replace("#FFA41C", "#1CA4FF"),
            small: drawings.small.clone(),
        };
        assert_ne!(other.large, drawings.large);
        let (largest, _) = apart(&drawings.plain(64).unwrap(), &other.plain(64).unwrap());
        assert!(largest > 24, "{largest}");
    }

    #[test]
    fn small_pictures_fill_their_square_and_large_ones_leave_room() {
        let drawings = Drawings::read(&assets()).unwrap();
        let alpha =
            |rgba: &[u8], size: u32, x: u32, y: u32| rgba[((y * size + x) * 4 + 3) as usize];
        // The middle of the top row: on the tile in a small picture, above
        // it in a large one and in one for a Mac.
        let small = drawings.plain(32).unwrap();
        assert_eq!(alpha(&small, 32, 16, 0), 255);
        assert_eq!(alpha(&small, 32, 0, 0), 0);
        let large = drawings.plain(256).unwrap();
        assert_eq!(alpha(&large, 256, 128, 0), 0);
        assert_eq!(alpha(&large, 256, 128, 128), 255);
        let mac = drawings.for_mac(256).unwrap();
        assert_eq!(alpha(&mac, 256, 128, 0), 0);
        assert_eq!(alpha(&mac, 256, 128, 128), 255);
        // The shadow: below the tile there is something, and it is not
        // solid.
        let below = alpha(&mac, 256, 128, 233);
        assert!(below > 0 && below < 128, "{below}");
    }
}
