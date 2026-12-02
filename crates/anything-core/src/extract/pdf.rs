//! PDF text extraction (pure Rust, via `pdf_oxide`).

use std::path::Path;

use pdf_oxide::converters::ConversionOptions;
use pdf_oxide::PdfDocument;

use super::ExtractError;

pub fn extract_pdf(path: &Path, limit: usize) -> Result<String, ExtractError> {
    let doc = PdfDocument::open(path).map_err(|e| ExtractError::Parse(e.to_string()))?;
    let pages = doc
        .page_count()
        .map_err(|e| ExtractError::Parse(e.to_string()))?;
    let options = ConversionOptions::default();
    let mut out = String::new();
    let mut failed_pages = 0usize;
    for page in 0..pages {
        // The reading-order pipeline copes best with multi-column layouts;
        // fall back to the simpler glyph walk if it rejects a page.
        let text = doc
            .to_plain_text(page, &options)
            .or_else(|_| doc.extract_text(page));
        match text {
            Ok(text) => {
                out.push_str(&text);
                out.push('\n');
            }
            Err(_) => failed_pages += 1,
        }
        if out.len() >= limit {
            break;
        }
    }
    if out.trim().is_empty() {
        if doc.is_encrypted() {
            return Err(ExtractError::Encrypted);
        }
        if pages > 0 && failed_pages == pages {
            return Err(ExtractError::Parse("no page could be read".into()));
        }
    }
    Ok(out)
}
