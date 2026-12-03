//! Pictures for the recogniser: a page of a PDF drawn at a readable size,
//! or an image file brought into the same shape.

use std::cell::RefCell;
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use image::imageops::FilterType;
use image::{DynamicImage, GrayImage, ImageDecoder, ImageReader};
use pdf_oxide::rendering::{render_page, RenderOptions};
use pdf_oxide::PdfDocument;

use crate::extract::{pdf, ExtractError};

/// Pages are drawn at this resolution: small print stays readable, and a
/// page is read in a few seconds.
const PAGE_DPI: u32 = 200;
/// A drawn page has at most this many pixels (A3 at [`PAGE_DPI`]); bigger
/// sheets are drawn smaller.
const PAGE_MAX_PIXELS: u64 = 8_500_000;
/// Pictures are reduced to this many pixels on their longer side: more
/// detail than that does not help reading and costs time.
const MAX_SIDE: u32 = 3200;
/// Nothing readable fits in less.
const MIN_WIDTH: u32 = 40;
const MIN_HEIGHT: u32 = 12;
/// Bounds for decoding image files: a picture that claims to be bigger is
/// not decoded at all.
const MAX_IMAGE_SIDE: u32 = 30_000;
const MAX_DECODE_BYTES: u64 = 1 << 30;

/// A grey picture, one byte per pixel, rows from the top.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gray {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl Gray {
    fn from_image(image: GrayImage) -> Gray {
        Gray {
            width: image.width(),
            height: image.height(),
            pixels: image.into_raw(),
        }
    }

    fn into_image(self) -> GrayImage {
        GrayImage::from_raw(self.width, self.height, self.pixels).expect("a whole picture")
    }

    /// The picture as a binary PGM file, which every image library reads.
    pub fn to_pgm(&self) -> Vec<u8> {
        let mut out = format!("P5\n{} {}\n255\n", self.width, self.height).into_bytes();
        out.extend_from_slice(&self.pixels);
        out
    }

    /// The picture `factor` times as wide and as high.
    pub fn enlarged(&self, factor: u32) -> Gray {
        let image = self.clone().into_image();
        Gray::from_image(image::imageops::resize(
            &image,
            self.width * factor,
            self.height * factor,
            FilterType::CatmullRom,
        ))
    }

    /// The picture with its longer side reduced to `max_side`.
    pub(crate) fn fitted(self, max_side: u32) -> Gray {
        let longer = self.width.max(self.height);
        if longer <= max_side {
            return self;
        }
        let scale = max_side as f64 / longer as f64;
        let width = ((self.width as f64 * scale).round() as u32).max(1);
        let height = ((self.height as f64 * scale).round() as u32).max(1);
        Gray::from_image(image::imageops::resize(
            &self.into_image(),
            width,
            height,
            FilterType::Triangle,
        ))
    }
}

/// Page `page` (counted from 0) of the file as a picture, and the number of
/// pages the file has. `None` for a picture too small to hold text.
pub fn load(path: &Path, page: u32) -> Result<(u32, Option<Gray>), ExtractError> {
    if is_pdf(path)? {
        let (pages, picture) = with_pdf(path, |open| {
            if page >= open.pages {
                return Err(ExtractError::Parse(format!(
                    "there is no page {}",
                    page + 1
                )));
            }
            Ok((open.pages, draw_page(&open.document, page)?))
        })?;
        Ok((pages, Some(picture)))
    } else {
        forget_pdf();
        load_image(path, page)
    }
}

pub(crate) fn is_pdf(path: &Path) -> io::Result<bool> {
    // The marker is allowed to sit a little way into the file.
    let mut head = [0u8; 1024];
    let mut file = File::open(path)?;
    let mut filled = 0;
    while filled < head.len() {
        match file.read(&mut head[filled..])? {
            0 => break,
            n => filled += n,
        }
    }
    Ok(memchr::memmem::find(&head[..filled], b"%PDF-").is_some())
}

// ---------------------------------------------------------------------------
// PDF pages
// ---------------------------------------------------------------------------

/// The document most recently asked for. Its pages are read one request at
/// a time, and opening a large scan anew for each of them would cost more
/// than reading it.
pub(crate) struct OpenPdf {
    path: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
    pub(crate) document: PdfDocument,
    pub(crate) pages: u32,
}

thread_local! {
    static OPEN: RefCell<Option<OpenPdf>> = const { RefCell::new(None) };
}

/// Let go of the open document (and the memory it holds).
pub fn forget_pdf() {
    OPEN.with(|open| open.borrow_mut().take());
}

pub(crate) fn with_pdf<T>(
    path: &Path,
    run: impl FnOnce(&OpenPdf) -> Result<T, ExtractError>,
) -> Result<T, ExtractError> {
    let metadata = std::fs::metadata(path)?;
    let (len, modified) = (metadata.len(), metadata.modified().ok());
    OPEN.with(|open| {
        let mut open = open.borrow_mut();
        let same = open
            .as_ref()
            .is_some_and(|o| o.path == path && o.len == len && o.modified == modified);
        if !same {
            // Out with the old one first: two large documents at once is
            // one too many.
            open.take();
            let document = pdf::open(path)?;
            let pages = document
                .page_count()
                .map_err(|e| ExtractError::Parse(e.to_string()))? as u32;
            *open = Some(OpenPdf {
                path: path.to_path_buf(),
                len,
                modified,
                document,
                pages,
            });
        }
        run(open.as_ref().expect("just opened"))
    })
}

fn draw_page(document: &PdfDocument, page: u32) -> Result<Gray, ExtractError> {
    let mut options = RenderOptions::with_dpi(PAGE_DPI).as_raw();
    options.max_output_pixels = PAGE_MAX_PIXELS;
    let drawn = render_page(document, page as usize, &options)
        .map_err(|e| ExtractError::Parse(format!("cannot draw page {}: {e}", page + 1)))?;
    let pixels = drawn.width as usize * drawn.height as usize;
    if drawn.data.len() < pixels * 4 || pixels == 0 {
        return Err(ExtractError::Parse(format!(
            "page {} was not drawn completely",
            page + 1
        )));
    }
    // Colour with the transparency already applied, on white paper.
    let grey = drawn.data[..pixels * 4]
        .chunks_exact(4)
        .map(|p| {
            let alpha = p[3] as u32;
            let value = (p[0] as u32 * 299 + p[1] as u32 * 587 + p[2] as u32 * 114) / 1000;
            (value + (255 - alpha)).min(255) as u8
        })
        .collect();
    Ok(Gray {
        width: drawn.width,
        height: drawn.height,
        pixels: grey,
    }
    .fitted(MAX_SIDE))
}

// ---------------------------------------------------------------------------
// Image files
// ---------------------------------------------------------------------------

fn image_error(e: image::ImageError) -> ExtractError {
    match e {
        image::ImageError::IoError(e) => ExtractError::Io(e),
        other => ExtractError::Parse(other.to_string()),
    }
}

fn load_image(path: &Path, page: u32) -> Result<(u32, Option<Gray>), ExtractError> {
    let (pages, image) = decode_image(path, page, (MIN_WIDTH, MIN_HEIGHT))?;
    Ok((pages, image.map(|image| on_white(image).fitted(MAX_SIDE))))
}

/// Page `page` (counted from 0) of an image file, the way up it is meant
/// to be looked at, and the number of pages in the file. `None` for a
/// picture narrower or lower than `least`.
pub(crate) fn decode_image(
    path: &Path,
    page: u32,
    least: (u32, u32),
) -> Result<(u32, Option<DynamicImage>), ExtractError> {
    let mut file = BufReader::new(File::open(path)?);
    // A TIFF can hold many pages: a fax, a scan of a whole letter.
    let tiff = tiff_pages(&mut file);
    let pages = tiff.directories.len().max(1) as u32;
    if page >= pages {
        return Err(ExtractError::Parse(format!(
            "there is no page {}",
            page + 1
        )));
    }
    file.seek(SeekFrom::Start(0))?;
    let source = BufReader::new(Retargeted {
        inner: file,
        position: 0,
        // The file's own first page needs no pointing at.
        first_directory: (page > 0).then(|| tiff.pointer(page as usize)),
    });
    let mut reader = ImageReader::new(source).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_SIDE);
    limits.max_image_height = Some(MAX_IMAGE_SIDE);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(image_error)?;
    let (width, height) = decoder.dimensions();
    if width < least.0 || height < least.1 {
        return Ok((pages, None));
    }
    // Photos say which way up the camera was held.
    let orientation = decoder.orientation().ok();
    let mut image = DynamicImage::from_decoder(decoder).map_err(image_error)?;
    if let Some(orientation) = orientation {
        image.apply_orientation(orientation);
    }
    Ok((pages, Some(image)))
}

/// The picture in grey; see-through parts become white paper (they are
/// often stored as black, which would hide dark text).
fn on_white(image: DynamicImage) -> Gray {
    if !image.color().has_alpha() {
        return Gray::from_image(image.into_luma8());
    }
    let image = image.into_luma_alpha8();
    let (width, height) = image.dimensions();
    let pixels = image
        .as_raw()
        .chunks_exact(2)
        .map(|p| {
            let (value, alpha) = (p[0] as u32, p[1] as u32);
            ((value * alpha + 255 * (255 - alpha)) / 255) as u8
        })
        .collect();
    Gray {
        width,
        height,
        pixels,
    }
}

/// The pages of a TIFF file.
#[derive(Default)]
struct TiffPages {
    little_endian: bool,
    /// Where each page's directory starts. Empty for other kinds of file
    /// (and for the rare "big" TIFF, whose first page is still read).
    directories: Vec<u32>,
}

impl TiffPages {
    /// The bytes that point at a page, as the file itself would write them.
    fn pointer(&self, page: usize) -> [u8; 4] {
        if self.little_endian {
            self.directories[page].to_le_bytes()
        } else {
            self.directories[page].to_be_bytes()
        }
    }
}

fn tiff_pages(file: &mut (impl Read + Seek)) -> TiffPages {
    const MAX_PAGES: usize = 4096;
    const SUBFILE_TYPE: u16 = 254;
    let mut pages = TiffPages::default();
    let mut visited = Vec::new();
    let mut header = [0u8; 8];
    if file.seek(SeekFrom::Start(0)).is_err() || file.read_exact(&mut header).is_err() {
        return pages;
    }
    let little = match &header[..2] {
        b"II" => true,
        b"MM" => false,
        _ => return pages,
    };
    pages.little_endian = little;
    let u16_of = |b: &[u8]| {
        let b = [b[0], b[1]];
        if little {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        }
    };
    let u32_of = |b: &[u8]| {
        let b = [b[0], b[1], b[2], b[3]];
        if little {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        }
    };
    if u16_of(&header[2..4]) != 42 {
        return pages;
    }
    let mut offset = u32_of(&header[4..8]);
    while offset != 0 && visited.len() < MAX_PAGES && !visited.contains(&offset) {
        visited.push(offset);
        let mut count = [0u8; 2];
        if file.seek(SeekFrom::Start(offset as u64)).is_err()
            || file.read_exact(&mut count).is_err()
        {
            break;
        }
        let mut entries = vec![0u8; u16_of(&count) as usize * 12 + 4];
        if file.read_exact(&mut entries).is_err() {
            break;
        }
        let (entries, next) = entries.split_at(entries.len() - 4);
        // Thumbnails and masks are stored like pages, but are not pages.
        let extra = entries.chunks_exact(12).any(|entry| {
            u16_of(&entry[0..2]) == SUBFILE_TYPE && {
                let value = if u16_of(&entry[2..4]) == 3 {
                    u16_of(&entry[8..10]) as u32
                } else {
                    u32_of(&entry[8..12])
                };
                value & 0b101 != 0
            }
        });
        if !extra {
            pages.directories.push(offset);
        }
        offset = u32_of(next);
    }
    pages
}

/// A TIFF file that starts at another of its pages: the pointer to the
/// first page, in bytes 4 to 7 of the file, is replaced on the way through.
struct Retargeted<R> {
    inner: R,
    position: u64,
    first_directory: Option<[u8; 4]>,
}

impl<R: Read> Read for Retargeted<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        if let Some(pointer) = self.first_directory {
            for (i, byte) in buf[..n].iter_mut().enumerate() {
                let at = self.position + i as u64;
                if (4..8).contains(&at) {
                    *byte = pointer[(at - 4) as usize];
                }
            }
        }
        self.position += n as u64;
        Ok(n)
    }
}

impl<R: Seek> Seek for Retargeted<R> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.position = self.inner.seek(to)?;
        Ok(self.position)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/ocr")
            .join(name)
    }

    /// Share of dark pixels: how much ink there is.
    fn ink(picture: &Gray) -> f64 {
        picture.pixels.iter().filter(|&&p| p < 128).count() as f64 / picture.pixels.len() as f64
    }

    #[test]
    fn pictures_are_loaded() {
        let (pages, note) = load(&fixture("note.png"), 0).unwrap();
        let note = note.unwrap();
        assert_eq!((pages, note.width, note.height), (1, 1000, 420));
        assert!((0.01..0.2).contains(&ink(&note)), "{}", ink(&note));
        assert!(load(&fixture("note.png"), 1).is_err());

        // Colour becomes grey.
        let (_, photo) = load(&fixture("photo.jpg"), 0).unwrap();
        let photo = photo.unwrap();
        assert_eq!(photo.pixels.len(), 640 * 480);

        // Too small to hold anything readable.
        assert_eq!(load(&fixture("icon.png"), 0).unwrap(), (1, None));
    }

    #[test]
    fn every_page_of_a_fax_is_found() {
        let (pages, first) = load(&fixture("fax.tif"), 0).unwrap();
        let (_, second) = load(&fixture("fax.tif"), 1).unwrap();
        let (first, second) = (first.unwrap(), second.unwrap());
        assert_eq!(pages, 2);
        assert_eq!((first.width, first.height), (1000, 500));
        assert_eq!((second.width, second.height), (1000, 500));
        assert_ne!(first.pixels, second.pixels);
        // Paper is white and ink is black, not the other way round.
        assert!(ink(&first) < 0.2 && ink(&second) < 0.2);
        assert!(load(&fixture("fax.tif"), 2).is_err());
    }

    #[test]
    fn pages_of_a_pdf_are_drawn() {
        let path = fixture("scan.pdf");
        let (pages, first) = load(&path, 0).unwrap();
        let first = first.unwrap();
        assert_eq!(pages, 2);
        // 1240 x 874 pixels at 150 dpi, drawn at 200.
        assert!((1640..=1660).contains(&first.width), "{}", first.width);
        assert!((1155..=1175).contains(&first.height), "{}", first.height);
        assert!((0.005..0.2).contains(&ink(&first)), "{}", ink(&first));
        let (_, second) = load(&path, 1).unwrap();
        assert_ne!(first.pixels, second.unwrap().pixels);
        assert!(load(&path, 2).is_err());
        // The typed page of the other document is drawn as well.
        let (pages, typed) = load(&fixture("mixed.pdf"), 0).unwrap();
        assert_eq!(pages, 2);
        assert!(ink(&typed.unwrap()) > 0.001);
        forget_pdf();
    }

    #[test]
    fn what_is_not_a_picture_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let text = tmp.path().join("words.png");
        std::fs::write(&text, "only pretending to be a picture").unwrap();
        assert!(matches!(load(&text, 0), Err(ExtractError::Parse(_))));
        let broken = tmp.path().join("broken.pdf");
        std::fs::write(&broken, "%PDF-1.4 and then nothing").unwrap();
        assert!(load(&broken, 0).is_err());
        assert!(matches!(
            load(&tmp.path().join("missing.png"), 0),
            Err(ExtractError::Io(_))
        ));
    }

    #[test]
    fn transparent_parts_become_paper() {
        let mut image = image::RgbaImage::new(2, 1);
        image.put_pixel(0, 0, image::Rgba([0, 0, 0, 0]));
        image.put_pixel(1, 0, image::Rgba([0, 0, 0, 255]));
        let grey = on_white(DynamicImage::ImageRgba8(image));
        assert_eq!(grey.pixels, [255, 0]);
    }

    #[test]
    fn sizes() {
        let picture = Gray {
            width: 4,
            height: 2,
            pixels: vec![0, 50, 100, 150, 200, 250, 255, 0],
        };
        let pgm = picture.to_pgm();
        assert!(pgm.starts_with(b"P5\n4 2\n255\n"));
        assert_eq!(pgm.len(), 11 + 8);
        let large = picture.enlarged(2);
        assert_eq!((large.width, large.height, large.pixels.len()), (8, 4, 32));
        let small = picture.clone().fitted(2);
        assert_eq!((small.width, small.height), (2, 1));
        assert_eq!(picture.clone().fitted(4), picture);
    }
}
