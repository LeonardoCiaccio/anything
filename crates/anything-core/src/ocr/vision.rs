//! Recognition with the recogniser that is part of macOS (the Vision
//! framework, which is also what reads the text in Photos and Preview). It
//! needs nothing installed and reads a good number of languages.

use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::NSObjectProtocol;
use objc2::{sel, AnyThread};
use objc2_core_foundation::CFData;
use objc2_core_graphics::{
    CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage, CGImageAlphaInfo,
};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSLocale, NSRange, NSString};
use objc2_vision::{
    VNImageRequestHandler, VNRecognizeTextRequest, VNRequest, VNRequestTextRecognitionLevel,
};

use super::picture::Gray;
use super::{page_from_raw, PageText, RawWord, Recognizer};
use crate::extract::ExtractError;

/// Lines the recogniser is less sure of than this (0–1) are noise more
/// often than not: texture, picture detail, ruled lines.
const MIN_CONFIDENCE: f32 = 0.25;
/// Pictures narrower and lower than this are enlarged before reading:
/// print on a screen is small, and the recogniser does better with more
/// dots to a letter.
const ENLARGE_BELOW: u32 = 1200;

fn error(what: &str, e: &NSError) -> ExtractError {
    ExtractError::Parse(format!(
        "macOS text recognition: {what}: {}",
        e.localizedDescription()
    ))
}

fn request() -> Retained<VNRecognizeTextRequest> {
    let request = VNRecognizeTextRequest::new();
    request.setRecognitionLevel(VNRequestTextRecognitionLevel::Accurate);
    request
}

/// The system's recogniser, if it can read at least one language.
pub fn detect() -> Option<Recognizer> {
    let tags = supported_languages();
    if tags.is_empty() {
        log::info!("macOS offers no language for text recognition");
        return None;
    }
    Some(Recognizer::macos(tags))
}

/// The languages the recogniser reads, as it names them (`en-US`,
/// `zh-Hans`).
fn supported_languages() -> Vec<String> {
    autoreleasepool(|_| {
        let request = request();
        // SAFETY: both are plain calls that return an array or an error.
        // The first one came with macOS 12; before that the question was
        // put to the class.
        let asked = if request
            .respondsToSelector(sel!(supportedRecognitionLanguagesAndReturnError:))
        {
            unsafe { request.supportedRecognitionLanguagesAndReturnError() }
        } else {
            #[allow(deprecated)]
            unsafe {
                VNRecognizeTextRequest::supportedRecognitionLanguagesForTextRecognitionLevel_revision_error(
                    VNRequestTextRecognitionLevel::Accurate,
                    request.revision(),
                )
            }
        };
        match asked {
            Ok(languages) => languages
                .iter()
                .map(|language| language.to_string())
                .filter(|language| !language.is_empty())
                .collect(),
            Err(e) => {
                log::info!(
                    "macOS text recognition does not say what it reads: {}",
                    e.localizedDescription()
                );
                Vec::new()
            }
        }
    })
}

/// The languages this person has set up the computer for, most important
/// first (`en-GB`, `de-DE`). Programs started from the Finder are not told
/// through the environment.
pub fn preferred_languages() -> Vec<String> {
    autoreleasepool(|_| {
        NSLocale::preferredLanguages()
            .iter()
            .map(|language| language.to_string())
            .filter(|language| !language.is_empty())
            .collect()
    })
}

/// The words of a line and where each is in it: start and length counted
/// the way the system counts (in UTF-16 units).
fn words(line: &str) -> Vec<(usize, usize, &str)> {
    let mut found = Vec::new();
    let mut units = 0;
    let mut begun: Option<(usize, usize)> = None;
    for (byte, c) in line.char_indices() {
        if c.is_whitespace() {
            if let Some((start, start_byte)) = begun.take() {
                found.push((start, units - start, &line[start_byte..byte]));
            }
        } else if begun.is_none() {
            begun = Some((units, byte));
        }
        units += c.len_utf16();
    }
    if let Some((start, start_byte)) = begun {
        found.push((start, units - start, &line[start_byte..]));
    }
    found
}

pub fn recognize(picture: &Gray, languages: &[String]) -> Result<PageText, ExtractError> {
    let prepared;
    let picture = if picture.width.max(picture.height) < ENLARGE_BELOW {
        prepared = picture.enlarged(2);
        &prepared
    } else {
        picture
    };
    let (width, height) = (picture.width as usize, picture.height as usize);
    if width == 0 || height == 0 || picture.pixels.len() < width * height {
        return Ok(PageText::default());
    }
    autoreleasepool(|_| {
        let failed = |what: &str| ExtractError::Parse(format!("macOS text recognition: {what}"));
        // One byte of grey for every dot, row after row.
        let data = CFData::from_bytes(&picture.pixels[..width * height]);
        let provider = CGDataProvider::with_cf_data(Some(&data))
            .ok_or_else(|| failed("the picture could not be handed over"))?;
        let grey = CGColorSpace::new_device_gray()
            .ok_or_else(|| failed("there is no grey colour space"))?;
        // SAFETY: the provider holds `width * height` bytes, which is what
        // these numbers describe; there is no decode array.
        let image = unsafe {
            CGImage::new(
                width,
                height,
                8,
                8,
                width,
                Some(&grey),
                CGBitmapInfo(CGImageAlphaInfo::None.0),
                Some(&provider),
                std::ptr::null(),
                false,
                CGColorRenderingIntent::RenderingIntentDefault,
            )
        }
        .ok_or_else(|| failed("the picture could not be made"))?;

        let request = request();
        request.setUsesLanguageCorrection(true);
        if !languages.is_empty() {
            let tags: Vec<Retained<NSString>> = languages
                .iter()
                .take(super::MAX_TAGS)
                .map(|tag| NSString::from_str(tag))
                .collect();
            request.setRecognitionLanguages(&NSArray::from_retained_slice(&tags));
        }
        // SAFETY: no options are passed, so there is nothing in the
        // dictionary that could be of a wrong type.
        let handler = unsafe {
            VNImageRequestHandler::initWithCGImage_options(
                VNImageRequestHandler::alloc(),
                &image,
                &NSDictionary::new(),
            )
        };
        let as_request: Retained<VNRequest> =
            Retained::into_super(Retained::into_super(request.clone()));
        handler
            .performRequests_error(&NSArray::from_retained_slice(&[as_request]))
            .map_err(|e| error("the picture could not be read", &e))?;

        let mut lines = Vec::new();
        for observation in request.results().iter().flat_map(|found| found.iter()) {
            let Some(best) = observation.topCandidates(1).firstObject() else {
                continue;
            };
            if best.confidence() < MIN_CONFIDENCE {
                continue;
            }
            let text = best.string().to_string();
            let mut line = Vec::new();
            for (start, length, word) in words(&text) {
                // SAFETY: the range lies inside the string it was counted
                // in.
                let Ok(place) =
                    (unsafe { best.boundingBoxForRange_error(NSRange::new(start, length)) })
                else {
                    continue;
                };
                // Parts of the picture's width and height, measured from
                // the lower left corner.
                // SAFETY: a plain property.
                let rect = unsafe { place.boundingBox() };
                let (w, h) = (picture.width as f64, picture.height as f64);
                line.push(RawWord {
                    text: word.to_string(),
                    left: (rect.origin.x * w) as f32,
                    top: ((1.0 - rect.origin.y - rect.size.height) * h) as f32,
                    width: (rect.size.width * w) as f32,
                    height: (rect.size.height * h) as f32,
                });
            }
            lines.push(line);
        }
        Ok(page_from_raw(lines, picture.width, picture.height))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_counted_the_way_the_system_counts() {
        assert_eq!(
            words("Walrus  exhibition"),
            [(0, 6, "Walrus"), (8, 10, "exhibition")]
        );
        assert_eq!(words("  x "), [(2, 1, "x")]);
        assert!(words(" \t").is_empty());
        // Outside the basic plane a character counts twice.
        assert_eq!(words("a 😀b c"), [(0, 1, "a"), (2, 3, "😀b"), (6, 1, "c")]);
        assert_eq!(words("é ü"), [(0, 1, "é"), (2, 1, "ü")]);
    }

    #[test]
    fn the_system_names_languages_and_reads_nothing_from_nothing() {
        let languages = supported_languages();
        assert!(
            languages.iter().any(|tag| tag.starts_with("en")),
            "{languages:?}"
        );
        assert!(!preferred_languages().is_empty());
        // A white page.
        let blank = Gray {
            width: 1400,
            height: 900,
            pixels: vec![255; 1400 * 900],
        };
        let page = recognize(&blank, &["en-US".to_string()]).unwrap();
        assert!(page.is_empty(), "{page:?}");
    }
}
