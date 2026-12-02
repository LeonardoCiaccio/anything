//! Zip-based document formats that we parse ourselves: OpenDocument and EPUB.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use zip::ZipArchive;

use super::markup::{markup_to_text, MarkupMode};
use super::plain::decode_text;
use super::ExtractError;

/// Upper bound for a single decompressed archive member we are willing to
/// hold in memory (guards against zip bombs).
const MAX_MEMBER_BYTES: u64 = 256 << 20;

fn open_zip(path: &Path) -> Result<ZipArchive<BufReader<File>>, ExtractError> {
    let file = File::open(path)?;
    ZipArchive::new(BufReader::new(file)).map_err(|e| ExtractError::Parse(e.to_string()))
}

fn read_member(
    zip: &mut ZipArchive<BufReader<File>>,
    name: &str,
) -> Result<Option<String>, ExtractError> {
    let member = match zip.by_name(name) {
        Ok(m) => m,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(e) => return Err(ExtractError::Parse(e.to_string())),
    };
    let mut bytes = Vec::new();
    member
        .take(MAX_MEMBER_BYTES)
        .read_to_end(&mut bytes)
        .map_err(|e| ExtractError::Parse(e.to_string()))?;
    Ok(Some(bytes_to_string(bytes)))
}

fn bytes_to_string(bytes: Vec<u8>) -> String {
    match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) => decode_text(e.as_bytes()).unwrap_or_default(),
    }
}

/// OpenDocument text, spreadsheet, presentation and drawing files.
pub fn extract_odf(path: &Path, limit: usize) -> Result<String, ExtractError> {
    let mut zip = open_zip(path)?;
    let content = read_member(&mut zip, "content.xml")?
        .ok_or_else(|| ExtractError::Parse("content.xml missing".into()))?;
    let mut text = markup_to_text(&content, MarkupMode::Odf, limit);
    drop(content);
    // Headers and footers live in styles.xml (inside master styles).
    if text.len() < limit {
        if let Some(styles) = read_member(&mut zip, "styles.xml")? {
            if let Some(start) = styles.find("<office:master-styles") {
                let end = styles[start..]
                    .find("</office:master-styles>")
                    .map_or(styles.len(), |e| start + e);
                // The element itself is in the skip list for content.xml, so
                // convert only its children.
                let inner_start = styles[start..end].find('>').map_or(end, |p| start + p + 1);
                let extra = markup_to_text(
                    &styles[inner_start..end],
                    MarkupMode::Odf,
                    limit - text.len(),
                );
                text.push_str(&extra);
            }
        }
    }
    Ok(text)
}

/// Flat (single XML file) OpenDocument: .fodt / .fods / .fodp.
pub fn extract_flat_odf(path: &Path, limit: usize) -> Result<String, ExtractError> {
    let bytes = super::plain::read_prefix(path, MAX_MEMBER_BYTES as usize)?;
    let content = bytes_to_string(bytes);
    Ok(markup_to_text(&content, MarkupMode::Odf, limit))
}

/// EPUB: concatenate the text of every (X)HTML member, in spine order when
/// the package document can be read and in archive order otherwise.
pub fn extract_epub(path: &Path, limit: usize) -> Result<String, ExtractError> {
    let mut zip = open_zip(path)?;
    let mut names: Vec<String> = Vec::new();
    for i in 0..zip.len() {
        if let Ok(member) = zip.by_index(i) {
            let Ok(name) = member.name().map(|n| n.into_owned()) else {
                continue;
            };
            let lower = name.to_ascii_lowercase();
            if lower.ends_with(".xhtml") || lower.ends_with(".html") || lower.ends_with(".htm") {
                names.push(name);
            }
        }
    }
    if let Some(order) = epub_spine_order(&mut zip) {
        // Stable sort: members listed in the spine first, in spine order.
        names.sort_by_key(|n| {
            order
                .iter()
                .position(|o| n == o || n.ends_with(&format!("/{o}")))
                .unwrap_or(usize::MAX)
        });
    }
    let mut out = String::new();
    for name in names {
        if out.len() >= limit {
            break;
        }
        if let Some(html) = read_member(&mut zip, &name)? {
            out.push_str(&markup_to_text(&html, MarkupMode::Html, limit - out.len()));
        }
    }
    Ok(out)
}

/// Read the spine (reading order) from the OPF package document. Returns the
/// hrefs of the content documents in order.
fn epub_spine_order(zip: &mut ZipArchive<BufReader<File>>) -> Option<Vec<String>> {
    let container = read_member(zip, "META-INF/container.xml").ok()??;
    let opf_path = attr_value(&container, "full-path")?;
    let opf = read_member(zip, &opf_path).ok()??;
    // manifest: id -> href
    let mut manifest: Vec<(String, String)> = Vec::new();
    for item in opf.split("<item ").skip(1) {
        let tag = &item[..item.find('>').unwrap_or(item.len())];
        if let (Some(id), Some(href)) = (attr_value(tag, "id"), attr_value(tag, "href")) {
            manifest.push((id, href));
        }
    }
    let mut order = Vec::new();
    for itemref in opf.split("<itemref ").skip(1) {
        let tag = &itemref[..itemref.find('>').unwrap_or(itemref.len())];
        if let Some(idref) = attr_value(tag, "idref") {
            if let Some((_, href)) = manifest.iter().find(|(id, _)| *id == idref) {
                order.push(href.clone());
            }
        }
    }
    (!order.is_empty()).then_some(order)
}

/// Value of the first `name="…"` attribute found in `xml`.
fn attr_value(xml: &str, name: &str) -> Option<String> {
    let mut search = 0;
    while let Some(rel) = xml[search..].find(name) {
        let at = search + rel;
        let after = &xml[at + name.len()..];
        let preceded_ok = at == 0 || xml.as_bytes()[at - 1].is_ascii_whitespace();
        let trimmed = after.trim_start();
        if preceded_ok && trimmed.starts_with('=') {
            let value = trimmed[1..].trim_start();
            let quote = value.chars().next()?;
            if quote == '"' || quote == '\'' {
                let end = value[1..].find(quote)?;
                return Some(value[1..1 + end].to_string());
            }
        }
        search = at + name.len();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attr_values() {
        assert_eq!(
            attr_value(
                r#"<rootfile full-path="OEBPS/content.opf" media-type="x"/>"#,
                "full-path"
            ),
            Some("OEBPS/content.opf".to_string())
        );
        assert_eq!(
            attr_value(r#"<item id='a' href = 'b.xhtml'/>"#, "href"),
            Some("b.xhtml".into())
        );
        assert_eq!(attr_value(r#"<item idref="x"/>"#, "id"), None);
        assert_eq!(attr_value("nothing here", "id"), None);
    }
}
