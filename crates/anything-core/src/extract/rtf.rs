//! Minimal RTF to plain-text conversion.
//!
//! Handles groups, control words, `\'hh` code-page escapes, `\uN` Unicode
//! escapes and skips non-text destinations (font tables, pictures, …).

use encoding_rs::Encoding;

/// Destinations whose content is never document text.
const SKIPPED_DESTINATIONS: &[&str] = &[
    "fonttbl",
    "colortbl",
    "stylesheet",
    "info",
    "pict",
    "object",
    "objdata",
    "datastore",
    "themedata",
    "colorschememapping",
    "latentstyles",
    "datafield",
    "generator",
    "listtable",
    "listoverridetable",
    "rsidtbl",
    "xmlnstbl",
    "mmathPr",
    "filetbl",
    "revtbl",
    "fldinst",
    "bkmkstart",
    "bkmkend",
    "panose",
    "falt",
    "wgrffmtfilter",
    "pgdsctbl",
    "template",
    "operator",
    "userprops",
    "xe",
    "tc",
    "nonshppict",
    "shpinst",
    "blipuid",
    "themedata",
    "passwordhash",
    "protusertbl",
    "listpicture",
    "olddata",
    "macpict",
];

fn codepage_encoding(cp: i32) -> &'static Encoding {
    let label = match cp {
        437 | 850 | 1252 | 0 => "windows-1252",
        1250 => "windows-1250",
        1251 => "windows-1251",
        1253 => "windows-1253",
        1254 => "windows-1254",
        1255 => "windows-1255",
        1256 => "windows-1256",
        1257 => "windows-1257",
        1258 => "windows-1258",
        874 => "windows-874",
        932 => "shift_jis",
        936 => "gbk",
        949 => "euc-kr",
        950 => "big5",
        866 => "ibm866",
        10000 => "macintosh",
        65001 => "utf-8",
        _ => "windows-1252",
    };
    Encoding::for_label(label.as_bytes()).unwrap_or(encoding_rs::WINDOWS_1252)
}

#[derive(Clone, Copy)]
struct GroupState {
    skip: bool,
    /// Number of fallback characters to skip after a `\uN` escape.
    uc: u32,
}

pub fn rtf_to_text(src: &[u8], limit: usize) -> String {
    let mut out = String::with_capacity(src.len().min(limit) / 2);
    let mut stack: Vec<GroupState> = Vec::new();
    let mut state = GroupState { skip: false, uc: 1 };
    let mut encoding = encoding_rs::WINDOWS_1252;
    // Pending bytes from consecutive `\'hh` escapes (may form multi-byte chars).
    let mut pending: Vec<u8> = Vec::new();
    // Fallback characters still to be skipped after `\uN`.
    let mut skip_chars = 0u32;
    // First half of a UTF-16 surrogate pair written as two `\uN` escapes.
    let mut high_surrogate: Option<u32> = None;
    let mut i = 0;

    fn flush(pending: &mut Vec<u8>, encoding: &'static Encoding, out: &mut String) {
        if !pending.is_empty() {
            let (text, _, _) = encoding.decode(pending);
            out.push_str(&text);
            pending.clear();
        }
    }

    while i < src.len() && out.len() < limit {
        let b = src[i];
        match b {
            b'{' => {
                flush(&mut pending, encoding, &mut out);
                stack.push(state);
                if stack.len() > 512 {
                    break; // Pathological nesting.
                }
                i += 1;
            }
            b'}' => {
                flush(&mut pending, encoding, &mut out);
                if let Some(prev) = stack.pop() {
                    state = prev;
                }
                skip_chars = 0;
                i += 1;
            }
            b'\\' => {
                i += 1;
                let Some(&next) = src.get(i) else { break };
                if next == b'\'' {
                    // \'hh
                    let hex = src
                        .get(i + 1..i + 3)
                        .and_then(|h| std::str::from_utf8(h).ok());
                    let byte = hex.and_then(|h| u8::from_str_radix(h, 16).ok());
                    i += 3;
                    if skip_chars > 0 {
                        skip_chars -= 1;
                    } else if let (Some(byte), false) = (byte, state.skip) {
                        pending.push(byte);
                    }
                    continue;
                }
                flush(&mut pending, encoding, &mut out);
                if !next.is_ascii_alphabetic() {
                    // Control symbol.
                    i += 1;
                    match next {
                        b'\\' | b'{' | b'}' => {
                            if skip_chars > 0 {
                                skip_chars -= 1;
                            } else if !state.skip {
                                out.push(next as char);
                            }
                        }
                        b'~' if !state.skip => out.push(' '),
                        b'_' if !state.skip => out.push('-'),
                        b'*' => {
                            // {\*\destination ...}: optional destination, skip
                            // unless it is one we know to contain text.
                            state.skip = true;
                        }
                        b'\n' | b'\r' if !state.skip => out.push('\n'),
                        _ => {}
                    }
                    continue;
                }
                // Control word: letters, optional signed number, optional space.
                let word_start = i;
                while i < src.len() && src[i].is_ascii_alphabetic() {
                    i += 1;
                }
                let word = std::str::from_utf8(&src[word_start..i]).unwrap_or("");
                let num_start = i;
                if i < src.len() && src[i] == b'-' {
                    i += 1;
                }
                while i < src.len() && src[i].is_ascii_digit() {
                    i += 1;
                }
                let param: Option<i32> = std::str::from_utf8(&src[num_start..i])
                    .ok()
                    .and_then(|s| s.parse().ok());
                if i < src.len() && src[i] == b' ' {
                    i += 1;
                }
                match word {
                    "par" | "line" | "sect" | "page" | "row" => {
                        if !state.skip {
                            out.push('\n');
                        }
                    }
                    "tab" | "cell" => {
                        if !state.skip {
                            out.push('\t');
                        }
                    }
                    "emdash" if !state.skip => out.push('—'),
                    "endash" if !state.skip => out.push('–'),
                    "lquote" if !state.skip => out.push('‘'),
                    "rquote" if !state.skip => out.push('’'),
                    "ldblquote" if !state.skip => out.push('“'),
                    "rdblquote" if !state.skip => out.push('”'),
                    "bullet" if !state.skip => out.push('•'),
                    "u" => {
                        if let Some(code) = param {
                            // Negative values are 16-bit two's complement.
                            let code = if code < 0 { code + 65536 } else { code } as u32;
                            if !state.skip {
                                match (high_surrogate.take(), code) {
                                    (_, 0xD800..=0xDBFF) => high_surrogate = Some(code),
                                    (Some(high), 0xDC00..=0xDFFF) => {
                                        let scalar =
                                            0x10000 + ((high - 0xD800) << 10) + (code - 0xDC00);
                                        out.extend(char::from_u32(scalar));
                                    }
                                    _ => out.extend(char::from_u32(code)),
                                }
                            }
                            skip_chars = state.uc;
                        }
                    }
                    "uc" => state.uc = param.unwrap_or(1).max(0) as u32,
                    "ansicpg" => encoding = codepage_encoding(param.unwrap_or(1252)),
                    "bin" => {
                        // Raw binary data follows; skip it.
                        i = i.saturating_add(param.unwrap_or(0).max(0) as usize);
                    }
                    _ if SKIPPED_DESTINATIONS.contains(&word) => state.skip = true,
                    _ => {}
                }
            }
            b'\r' | b'\n' => {
                // Line breaks in the RTF source are not significant.
                i += 1;
            }
            _ => {
                if skip_chars > 0 {
                    skip_chars -= 1;
                } else if !state.skip {
                    flush(&mut pending, encoding, &mut out);
                    if b < 0x80 {
                        out.push(b as char);
                    } else {
                        // Raw 8-bit text (non-conforming but seen in the wild).
                        pending.push(b);
                    }
                }
                i += 1;
            }
        }
    }
    flush(&mut pending, encoding, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rtf(s: &str) -> String {
        rtf_to_text(s.as_bytes(), usize::MAX)
    }

    #[test]
    fn basic_document() {
        let t = rtf(
            r"{\rtf1\ansi\deff0{\fonttbl{\f0 Arial;}}{\colortbl;\red0\green0\blue0;}\f0\fs24 Hello \b bold\b0  world.\par Second line.\par}",
        );
        assert_eq!(t, "Hello bold world.\nSecond line.\n");
    }

    #[test]
    fn escapes() {
        assert_eq!(
            rtf(r"{\rtf1\ansi caf\'e9 \{braces\} back\\slash}"),
            "café {braces} back\\slash"
        );
        // Built with format! so that the source never contains a literal
        // backslash-u escape followed by four hex digits.
        let u = r"\u";
        assert_eq!(
            rtf(&format!(
                r"{{\rtf1 {u}8364? euro {u}-10179?{u}-8704? done}}"
            )),
            "€ euro 😀 done"
        );
    }

    #[test]
    fn unicode_with_uc_skip() {
        assert_eq!(rtf(r"{\rtf1\uc1 \u233?e ok}"), "ée ok");
        assert_eq!(rtf(r"{\rtf1\uc2 \u233?? ok}"), "é ok");
        assert_eq!(rtf(r"{\rtf1\uc0 \u233 ok}"), "éok");
    }

    #[test]
    fn skips_destinations() {
        let t = rtf(
            r"{\rtf1{\*\generator Riched20;}{\info{\title Secret}}{\pict\wmetafile8 0102030405}visible}",
        );
        assert_eq!(t, "visible");
    }

    #[test]
    fn code_pages() {
        // Cyrillic "Привет" in windows-1251.
        let t = rtf(r"{\rtf1\ansi\ansicpg1251 \'cf\'f0\'e8\'e2\'e5\'f2}");
        assert_eq!(t, "Привет");
    }

    #[test]
    fn garbage_does_not_panic() {
        let _ = rtf(r"{\rtf1 \'zz \u \bin999999 {{{{");
        let _ = rtf("\\");
        let _ = rtf("}}}}{{{{");
        let _ = rtf_to_text(&[b'{', b'\\', 0xff, 0xfe, b'}'], 10);
    }
}
