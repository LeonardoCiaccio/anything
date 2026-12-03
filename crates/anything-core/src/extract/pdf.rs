//! PDF text extraction (pure Rust, via `pdf_oxide`).

use std::path::Path;

use pdf_oxide::converters::ConversionOptions;
use pdf_oxide::extractors::auto::{text_quality_gate, PageKind};
use pdf_oxide::PdfDocument;

use super::{ExtractError, Extracted, PAGE_BREAK};

/// A page with at least this many letters and digits is taken to have a
/// text layer without a closer look.
const PLENTY_OF_TEXT: usize = 200;

pub(crate) fn open(path: &Path) -> Result<PdfDocument, ExtractError> {
    PdfDocument::open(path).map_err(|e| ExtractError::Parse(e.to_string()))
}

/// The text of every page, pages separated by [`PAGE_BREAK`], and the pages
/// that are pictures of text rather than text.
pub fn extract_pdf(path: &Path, limit: usize) -> Result<Extracted, ExtractError> {
    let doc = open(path)?;
    let pages = doc
        .page_count()
        .map_err(|e| ExtractError::Parse(e.to_string()))?;
    let options = ConversionOptions::default();
    let mut out = String::new();
    let mut scanned_pages = Vec::new();
    let mut failed_pages = 0usize;
    let mut any_text = false;
    for page in 0..pages {
        if page > 0 {
            out.push(PAGE_BREAK);
        }
        // The reading-order pipeline copes best with multi-column layouts;
        // fall back to the simpler glyph walk if it rejects a page.
        let text = doc
            .to_plain_text(page, &options)
            .or_else(|_| doc.extract_text(page));
        let text = match text {
            Ok(text) => text,
            Err(_) => {
                failed_pages += 1;
                String::new()
            }
        };
        if looks_scanned(&doc, page, &text) {
            scanned_pages.push(page as u32);
        }
        let start = out.len();
        out.push_str(text.trim_end());
        any_text |= out[start..].chars().any(|c| !c.is_whitespace());
        if out[start..].contains(PAGE_BREAK) {
            // A page break inside a page would shift every page after it.
            let cleaned = out[start..].replace(PAGE_BREAK, "\n");
            out.truncate(start);
            out.push_str(&cleaned);
        }
        if out.len() >= limit {
            break;
        }
    }
    if !any_text && scanned_pages.is_empty() {
        if doc.is_encrypted() {
            return Err(ExtractError::Encrypted);
        }
        if pages > 0 && failed_pages == pages {
            return Err(ExtractError::Parse("no page could be read".into()));
        }
    }
    Ok(Extracted {
        text: out,
        scanned_pages,
    })
}

/// Is the page a picture of text: a scan, a fax, text drawn as outlines, or
/// a text layer that is garbage?
fn looks_scanned(doc: &PdfDocument, page: usize, text: &str) -> bool {
    let letters = text.chars().filter(|c| c.is_alphanumeric()).count();
    if letters >= PLENTY_OF_TEXT {
        // Plenty of text; only worth recognising when it is unreadable
        // (fonts without a usable character map).
        return text_quality_gate(text).is_some();
    }
    // Little or no text: a stamp or a page number over a scan, or nothing
    // at all. The library looks at what else is on the page.
    doc.classify_page(page)
        .is_ok_and(|verdict| verdict.kind == PageKind::Scanned)
}
