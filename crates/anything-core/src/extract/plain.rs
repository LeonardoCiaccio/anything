//! Plain-text decoding with encoding detection and binary sniffing.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use encoding_rs::{Encoding, UTF_16BE, UTF_16LE};

use super::ExtractError;

/// Read at most `max_bytes` of the file and decode it as text.
pub fn extract_text_file(path: &Path, max_bytes: usize) -> Result<String, ExtractError> {
    let bytes = read_prefix(path, max_bytes)?;
    decode_text(&bytes).ok_or(ExtractError::Binary)
}

/// Read up to `max_bytes` from the start of a file.
pub fn read_prefix(path: &Path, max_bytes: usize) -> Result<Vec<u8>, ExtractError> {
    let file = File::open(path)?;
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let cap = (len as usize).min(max_bytes);
    let mut bytes = Vec::with_capacity(cap + 1);
    file.take(max_bytes as u64).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Decode bytes as text, detecting the encoding. Returns `None` when the data
/// looks binary.
pub fn decode_text(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() {
        return Some(String::new());
    }
    // 1. Byte order marks are authoritative.
    if let Some((encoding, bom_len)) = Encoding::for_bom(bytes) {
        return Some(decode_with(encoding, &bytes[bom_len..]));
    }
    let sample = &bytes[..bytes.len().min(16 * 1024)];
    // 2. BOM-less UTF-16 (common for Windows-generated logs and .reg files).
    if let Some(encoding) = sniff_utf16(sample) {
        return Some(decode_with(encoding, bytes));
    }
    if looks_binary(sample) {
        return None;
    }
    // 3. Valid UTF-8 (which includes ASCII) needs no transcoding.
    match std::str::from_utf8(bytes) {
        Ok(s) => return Some(s.to_owned()),
        Err(e) => {
            // The read may have cut a multi-byte sequence at the very end.
            if e.error_len().is_none() && bytes.len() - e.valid_up_to() < 4 {
                let valid = &bytes[..e.valid_up_to()];
                // SAFETY: `valid_up_to` is the length of the valid UTF-8 prefix.
                return Some(unsafe { std::str::from_utf8_unchecked(valid) }.to_owned());
            }
        }
    }
    // 4. A legacy encoding: let chardetng guess.
    let mut detector = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Deny);
    detector.feed(&bytes[..bytes.len().min(256 * 1024)], true);
    let encoding = detector.guess(None, chardetng::Utf8Detection::Allow);
    Some(decode_with(encoding, bytes))
}

fn decode_with(encoding: &'static Encoding, bytes: &[u8]) -> String {
    let (text, _had_errors) = encoding.decode_without_bom_handling(bytes);
    text.into_owned()
}

/// Detect UTF-16 without a BOM by looking for the NUL pattern of ASCII-range
/// characters.
fn sniff_utf16(sample: &[u8]) -> Option<&'static Encoding> {
    if sample.len() < 4 {
        return None;
    }
    let pairs = sample.len() / 2;
    let mut even_nul = 0usize;
    let mut odd_nul = 0usize;
    for chunk in sample.chunks_exact(2) {
        if chunk[0] == 0 {
            even_nul += 1;
        }
        if chunk[1] == 0 {
            odd_nul += 1;
        }
    }
    // Mostly-ASCII UTF-16LE has NULs in the odd positions and almost none in
    // the even ones (and vice versa for BE).
    if odd_nul * 10 >= pairs * 7 && even_nul * 20 <= pairs {
        Some(UTF_16LE)
    } else if even_nul * 10 >= pairs * 7 && odd_nul * 20 <= pairs {
        Some(UTF_16BE)
    } else {
        None
    }
}

/// Heuristic binary check: NUL bytes or a high share of control characters.
pub fn looks_binary(sample: &[u8]) -> bool {
    if sample.is_empty() {
        return false;
    }
    let mut control = 0usize;
    for &b in sample {
        if b == 0 {
            return true;
        }
        if b < 0x20 && !matches!(b, b'\t' | b'\n' | b'\r' | 0x0c | 0x1b) {
            control += 1;
        }
    }
    control * 20 > sample.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_and_ascii() {
        assert_eq!(decode_text(b"hello").unwrap(), "hello");
        assert_eq!(decode_text("naïve café".as_bytes()).unwrap(), "naïve café");
        assert_eq!(decode_text(b"").unwrap(), "");
    }

    #[test]
    fn boms() {
        assert_eq!(decode_text(b"\xef\xbb\xbfbom").unwrap(), "bom");
        let mut le = vec![0xff, 0xfe];
        le.extend("héllo".encode_utf16().flat_map(|u| u.to_le_bytes()));
        assert_eq!(decode_text(&le).unwrap(), "héllo");
        let mut be = vec![0xfe, 0xff];
        be.extend("héllo".encode_utf16().flat_map(|u| u.to_be_bytes()));
        assert_eq!(decode_text(&be).unwrap(), "héllo");
    }

    #[test]
    fn utf16_without_bom() {
        let le: Vec<u8> = "plain ascii text in utf-16"
            .encode_utf16()
            .flat_map(|u| u.to_le_bytes())
            .collect();
        assert_eq!(decode_text(&le).unwrap(), "plain ascii text in utf-16");
        let be: Vec<u8> = "plain ascii text in utf-16"
            .encode_utf16()
            .flat_map(|u| u.to_be_bytes())
            .collect();
        assert_eq!(decode_text(&be).unwrap(), "plain ascii text in utf-16");
    }

    #[test]
    fn legacy_encodings() {
        // Windows-1252 / Latin-1
        let latin1: Vec<u8> =
            "Les élèves étaient très contents de leur séjour à l'étranger, déjà vu, garçon."
                .chars()
                .map(|c| c as u32 as u8)
                .collect();
        let text = decode_text(&latin1).unwrap();
        assert!(text.contains("élèves"), "{text}");
        assert!(text.contains("garçon"), "{text}");
    }

    #[test]
    fn binary_is_rejected() {
        assert!(decode_text(&[0x7f, b'E', b'L', b'F', 0, 0, 0, 1, 2, 3]).is_none());
        let noise: Vec<u8> = (0..=255u8).cycle().take(4096).collect();
        assert!(decode_text(&noise).is_none());
    }

    #[test]
    fn truncated_utf8_tail_is_dropped() {
        let mut bytes = "héllo wörld".as_bytes().to_vec();
        bytes.extend_from_slice(&[0xe2, 0x82]); // first two bytes of '€'
        assert_eq!(decode_text(&bytes).unwrap(), "héllo wörld");
    }
}
