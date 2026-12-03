//! Regenerates the icon files under `assets/` from the procedural artwork:
//!
//! ```text
//! cargo run -p anything --example make_icons
//! ```
//!
//! The files are committed so that building and packaging need no extra step.

#[path = "../src/icon_art.rs"]
mod icon_art;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Sizes stored in the Windows icon; 256 is stored as PNG, the others as
/// bitmaps, which is what Windows expects.
const ICO_SIZES: [u32; 8] = [16, 20, 24, 32, 40, 48, 64, 256];
/// Sizes installed into the Linux icon theme.
const PNG_SIZES: [u32; 7] = [16, 32, 48, 64, 128, 256, 512];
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

fn png(size: u32) -> io::Result<Vec<u8>> {
    encode(size, &icon_art::render(size))
}

fn encode(size: u32, rgba: &[u8]) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, size, size);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(io::Error::other)?;
    writer.write_image_data(rgba).map_err(io::Error::other)?;
    writer.finish().map_err(io::Error::other)?;
    Ok(out)
}

/// A 32-bit device independent bitmap as stored inside an `.ico` file.
fn dib(size: u32) -> Vec<u8> {
    let rgba = icon_art::render(size);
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

fn ico() -> io::Result<Vec<u8>> {
    let images: Vec<(u32, Vec<u8>)> = ICO_SIZES
        .iter()
        .map(|&size| Ok((size, if size >= 256 { png(size)? } else { dib(size) })))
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
fn icns() -> io::Result<Vec<u8>> {
    let mut body = Vec::new();
    for (name, size) in ICNS_ENTRIES {
        let rgba = icon_art::render_for_mac(size);
        let data = if matches!(name, b"ic04" | b"ic05") {
            argb(&rgba)
        } else {
            encode(size, &rgba)?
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

fn write(path: &Path, data: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, data)?;
    println!("{} ({} bytes)", path.display(), data.len());
    Ok(())
}

fn main() -> io::Result<()> {
    let assets = match std::env::args_os().nth(1) {
        Some(dir) => PathBuf::from(dir),
        None => Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets"),
    };
    write(&assets.join("anything.ico"), &ico()?)?;
    write(&assets.join("anything.icns"), &icns()?)?;
    for size in PNG_SIZES {
        write(
            &assets.join(format!("icons/anything-{size}.png")),
            &png(size)?,
        )?;
    }
    Ok(())
}
