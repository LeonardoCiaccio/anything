//! Microsoft Office formats (OOXML and the legacy binary formats), via
//! `office_oxide`.

use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::sync::Once;

use office_oxide::{Document, DocumentFormat, OfficeError};

use super::ExtractError;

static INIT_LIMITS: Once = Once::new();

pub fn extract_office(
    path: &Path,
    format: DocumentFormat,
    limit: usize,
) -> Result<String, ExtractError> {
    INIT_LIMITS.call_once(|| {
        // Bound what a single hostile or corrupt package may make us allocate.
        office_oxide::limits::set_max_part_bytes(256 << 20);
        office_oxide::limits::set_max_package_bytes(1 << 30);
    });
    let file = File::open(path)?;
    let doc = Document::from_reader(BufReader::new(file), format).map_err(map_err)?;
    let mut text = doc.plain_text();
    drop(doc);
    if text.len() > limit {
        super::truncate_at_char_boundary(&mut text, limit);
    }
    Ok(text)
}

fn map_err(e: OfficeError) -> ExtractError {
    let msg = e.to_string();
    let lower = msg.to_ascii_lowercase();
    if lower.contains("password") || lower.contains("encrypt") {
        ExtractError::Encrypted
    } else {
        ExtractError::Parse(msg)
    }
}
