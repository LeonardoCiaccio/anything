//! Recognition with the recogniser that is part of Windows
//! (`Windows.Media.Ocr`). It reads the languages whose "optical character
//! recognition" feature is installed, which includes the display language
//! on nearly every computer.

use windows::core::HSTRING;
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;

use super::picture::Gray;
use super::{page_from_raw, PageText, RawWord, Recognizer};
use crate::extract::ExtractError;

/// Pictures smaller than this are enlarged before reading.
const ENLARGE_BELOW: u32 = 1800;

fn error(e: windows::core::Error) -> ExtractError {
    ExtractError::Parse(format!("Windows text recognition: {}", e.message()))
}

/// The system's recogniser, if it can read at least one language.
pub fn detect() -> Option<Recognizer> {
    let languages = OcrEngine::AvailableRecognizerLanguages().ok()?;
    let tags: Vec<String> = languages
        .into_iter()
        .filter_map(|language| language.LanguageTag().ok())
        .map(|tag| tag.to_string())
        .filter(|tag| !tag.is_empty())
        .collect();
    if tags.is_empty() {
        log::info!("Windows has no text recognition language installed");
        return None;
    }
    Some(Recognizer::windows(tags))
}

/// The language Windows itself would read with for this person.
pub fn default_language() -> Option<String> {
    let engine = OcrEngine::TryCreateFromUserProfileLanguages().ok()?;
    let tag = engine.RecognizerLanguage().ok()?.LanguageTag().ok()?;
    Some(tag.to_string()).filter(|tag| !tag.is_empty())
}

fn engine_for(languages: &[String]) -> Result<OcrEngine, ExtractError> {
    for tag in languages {
        let made = Language::CreateLanguage(&HSTRING::from(tag.as_str()))
            .and_then(|language| OcrEngine::TryCreateFromLanguage(&language));
        if let Ok(engine) = made {
            return Ok(engine);
        }
    }
    OcrEngine::TryCreateFromUserProfileLanguages()
        .map_err(|e| ExtractError::Unavailable(format!("Windows: {}", e.message())))
}

pub fn recognize(picture: &Gray, languages: &[String]) -> Result<PageText, ExtractError> {
    let engine = engine_for(languages)?;
    // Windows reads pictures up to a size of its own (2600 pixels a side
    // where this was written). Larger ones are reduced to it; small ones,
    // which are mostly text off a screen, are doubled, as for Tesseract.
    let limit = OcrEngine::MaxImageDimension().unwrap_or(2600).max(64);
    let longer = picture.width.max(picture.height);
    let prepared;
    let picture = if longer > limit {
        prepared = picture.clone().fitted(limit);
        &prepared
    } else if longer < ENLARGE_BELOW && longer * 2 <= limit {
        prepared = picture.enlarged(2);
        &prepared
    } else {
        picture
    };
    // Blue, green, red, opaque: the format every Windows version accepts.
    let mut bgra = Vec::with_capacity(picture.pixels.len() * 4);
    for &value in &picture.pixels {
        bgra.extend_from_slice(&[value, value, value, 255]);
    }
    let writer = DataWriter::new().map_err(error)?;
    writer.WriteBytes(&bgra).map_err(error)?;
    drop(bgra);
    let buffer = writer.DetachBuffer().map_err(error)?;
    let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &buffer,
        BitmapPixelFormat::Bgra8,
        picture.width as i32,
        picture.height as i32,
        BitmapAlphaMode::Premultiplied,
    )
    .map_err(error)?;
    let result = engine
        .RecognizeAsync(&bitmap)
        .and_then(|operation| operation.join())
        .map_err(error)?;
    let mut lines = Vec::new();
    for line in result.Lines().map_err(error)? {
        let mut words = Vec::new();
        for word in line.Words().map_err(error)? {
            let (Ok(text), Ok(rect)) = (word.Text(), word.BoundingRect()) else {
                continue;
            };
            words.push(RawWord {
                text: text.to_string(),
                left: rect.X,
                top: rect.Y,
                width: rect.Width,
                height: rect.Height,
            });
        }
        lines.push(words);
    }
    Ok(page_from_raw(lines, picture.width, picture.height))
}
