//! A small, forgiving markup-to-text converter used for HTML, XHTML (EPUB)
//! and OpenDocument XML.
//!
//! This is deliberately not a real HTML/XML parser: indexing only needs the
//! visible text, and real-world files are frequently malformed. The scanner
//! never fails — it extracts whatever text it can find.

use memchr::{memchr, memchr2};

#[derive(Copy, Clone, PartialEq, Eq)]
pub enum MarkupMode {
    /// HTML / XHTML: drop scripts and styles, break lines at block elements.
    Html,
    /// OpenDocument `content.xml` (or a flat ODF file).
    Odf,
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum TagAction {
    None,
    Newline,
    Tab,
    Space,
    /// Ignore everything up to the matching end tag.
    Skip,
}

fn html_action(name: &str, closing: bool) -> TagAction {
    match name {
        "script" | "style" | "template" | "svg" | "noembed" | "iframe" | "object" | "select" => {
            if closing {
                TagAction::None
            } else {
                TagAction::Skip
            }
        }
        "br" | "p" | "div" | "li" | "tr" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "table"
        | "section" | "article" | "header" | "footer" | "ul" | "ol" | "pre" | "blockquote"
        | "hr" | "dd" | "dt" | "dl" | "title" | "option" | "figcaption" | "address" | "nav"
        | "aside" | "main" | "form" | "fieldset" | "caption" | "thead" | "tbody" | "body"
        | "head" | "html" => TagAction::Newline,
        "td" | "th" => {
            if closing {
                TagAction::Tab
            } else {
                TagAction::None
            }
        }
        "img" | "input" | "button" | "label" => TagAction::Space,
        _ => TagAction::None,
    }
}

fn odf_action(name: &str, closing: bool) -> TagAction {
    match name {
        "office:binary-data"
        | "office:scripts"
        | "office:font-face-decls"
        | "office:automatic-styles"
        | "office:styles"
        | "office:master-styles"
        | "office:settings"
        | "office:meta"
        | "text:tracked-changes"
        | "draw:image"
        | "svg:desc"
        | "office:event-listeners" => {
            if closing {
                TagAction::None
            } else {
                TagAction::Skip
            }
        }
        "text:p" | "text:h" | "table:table-row" | "text:list-item" | "draw:page"
        | "table:table" => {
            if closing {
                TagAction::Newline
            } else {
                TagAction::None
            }
        }
        "text:line-break" => TagAction::Newline,
        "text:tab" => TagAction::Tab,
        "text:s" => TagAction::Space,
        "table:table-cell" | "table:covered-table-cell" => {
            if closing {
                TagAction::Tab
            } else {
                TagAction::None
            }
        }
        "text:note" | "office:annotation" | "draw:frame" | "draw:text-box" => TagAction::Space,
        _ => TagAction::None,
    }
}

/// Convert markup to plain text, stopping once `limit` bytes were produced.
pub fn markup_to_text(src: &str, mode: MarkupMode, limit: usize) -> String {
    let mut out = Writer::new(src.len().min(limit) / 2);
    let bytes = src.as_bytes();
    let mut pos = 0;
    // Whitespace is significant in ODF text nodes only inside paragraphs, and
    // HTML collapses it everywhere; collapsing in both modes is right for
    // search purposes.
    while pos < bytes.len() && out.len() < limit {
        let Some(rel) = memchr2(b'<', b'&', &bytes[pos..]) else {
            out.push_text(&src[pos..]);
            break;
        };
        let at = pos + rel;
        out.push_text(&src[pos..at]);
        if bytes[at] == b'&' {
            pos = at + decode_entity(&src[at..], &mut out);
            continue;
        }
        // A tag, comment, CDATA section, doctype or processing instruction.
        let rest = &src[at..];
        if rest.starts_with("<!--") {
            pos = match rest.find("-->") {
                Some(end) => at + end + 3,
                None => bytes.len(),
            };
            continue;
        }
        if rest.starts_with("<![CDATA[") {
            let body_start = at + 9;
            let end = src[body_start..].find("]]>").map(|e| body_start + e);
            out.push_text(&src[body_start..end.unwrap_or(bytes.len())]);
            pos = end.map_or(bytes.len(), |e| e + 3);
            continue;
        }
        let next = bytes.get(at + 1).copied().unwrap_or(b' ');
        if !(next.is_ascii_alphabetic() || next == b'/' || next == b'!' || next == b'?') {
            // A literal '<' in text (e.g. "a < b").
            out.push_text("<");
            pos = at + 1;
            continue;
        }
        let Some(close_rel) = find_tag_end(&bytes[at..]) else {
            break; // Unterminated tag: nothing more to extract.
        };
        let tag = &src[at + 1..at + close_rel];
        pos = at + close_rel + 1;
        if next == b'!' || next == b'?' {
            continue;
        }
        let closing = tag.starts_with('/');
        let self_closing = tag.ends_with('/');
        let name_part = tag.trim_start_matches('/');
        let name_end = name_part
            .find(|c: char| c.is_ascii_whitespace() || c == '/')
            .unwrap_or(name_part.len());
        let raw_name = &name_part[..name_end];
        let mut name_buf = [0u8; 32];
        let name: &str = if mode == MarkupMode::Html {
            // HTML tag names are case-insensitive; strip any namespace prefix
            // so that XHTML with prefixes behaves the same.
            let local = raw_name.rsplit(':').next().unwrap_or(raw_name);
            let n = local.len().min(name_buf.len());
            name_buf[..n].copy_from_slice(&local.as_bytes()[..n]);
            name_buf[..n].make_ascii_lowercase();
            std::str::from_utf8(&name_buf[..n]).unwrap_or("")
        } else {
            raw_name
        };
        let action = match mode {
            MarkupMode::Html => html_action(name, closing),
            MarkupMode::Odf => odf_action(name, closing),
        };
        match action {
            TagAction::None => {}
            TagAction::Newline => out.newline(),
            TagAction::Tab => out.tab(),
            TagAction::Space => out.space(),
            TagAction::Skip => {
                if !self_closing {
                    pos = skip_element(src, pos, raw_name, mode);
                }
            }
        }
    }
    out.finish()
}

/// Find the `>` that ends the tag starting at `bytes[0] == b'<'`, honouring
/// quoted attribute values.
fn find_tag_end(bytes: &[u8]) -> Option<usize> {
    let mut i = 1;
    let mut quote = 0u8;
    while i < bytes.len() {
        let b = bytes[i];
        if quote != 0 {
            if b == quote {
                quote = 0;
            }
        } else if b == b'"' || b == b'\'' {
            quote = b;
        } else if b == b'>' {
            return Some(i);
        }
        i += 1;
    }
    // Unbalanced quotes are common in broken HTML: fall back to the first '>'.
    memchr(b'>', bytes)
}

/// Return the position just past the end tag matching `name`, starting the
/// search at `from`.
fn skip_element(src: &str, from: usize, name: &str, mode: MarkupMode) -> usize {
    let bytes = src.as_bytes();
    let mut pos = from;
    let mut depth = 1usize;
    while let Some(rel) = memchr(b'<', &bytes[pos..]) {
        let at = pos + rel;
        let rest = &bytes[at + 1..];
        let (closing, candidate) = match rest.first() {
            Some(b'/') => (true, &rest[1..]),
            _ => (false, rest),
        };
        let matches = candidate.len() >= name.len()
            && candidate[..name.len()].eq_ignore_ascii_case(name.as_bytes())
            && candidate
                .get(name.len())
                .is_none_or(|b| b.is_ascii_whitespace() || *b == b'>' || *b == b'/');
        if !matches {
            pos = at + 1;
            continue;
        }
        let end = memchr(b'>', &bytes[at..]).map_or(bytes.len(), |e| at + e + 1);
        if closing {
            depth -= 1;
            if depth == 0 {
                return end;
            }
        } else if mode == MarkupMode::Odf && !src[at..end].ends_with("/>") {
            // XML elements nest; HTML raw-text elements (script/style) do not.
            depth += 1;
        }
        pos = end;
    }
    bytes.len()
}

/// Decode the entity at the start of `s` (which begins with `&`), appending
/// the result to `out`. Returns the number of bytes consumed.
fn decode_entity(s: &str, out: &mut Writer) -> usize {
    let bytes = s.as_bytes();
    let end = bytes
        .iter()
        .take(34)
        .skip(1)
        .position(|&b| !(b.is_ascii_alphanumeric() || b == b'#'))
        .map(|p| p + 1);
    let Some(end) = end else {
        out.push_text("&");
        return 1;
    };
    if bytes[end] != b';' || end == 1 {
        out.push_text("&");
        return 1;
    }
    let name = &s[1..end];
    let decoded: Option<char> = if let Some(num) = name.strip_prefix('#') {
        let code = if let Some(hex) = num.strip_prefix(['x', 'X']) {
            u32::from_str_radix(hex, 16).ok()
        } else {
            num.parse::<u32>().ok()
        };
        code.and_then(char::from_u32)
    } else {
        named_entity(name)
    };
    match decoded {
        Some(c) => {
            let mut buf = [0u8; 4];
            out.push_text(c.encode_utf8(&mut buf));
            end + 1
        }
        None => {
            out.push_text("&");
            1
        }
    }
}

fn named_entity(name: &str) -> Option<char> {
    // Sorted by name for binary search (byte-wise order).
    const ENTITIES: &[(&str, char)] = &[
        ("AElig", 'Æ'),
        ("Aacute", 'Á'),
        ("Acirc", 'Â'),
        ("Agrave", 'À'),
        ("Aring", 'Å'),
        ("Atilde", 'Ã'),
        ("Auml", 'Ä'),
        ("Ccedil", 'Ç'),
        ("ETH", 'Ð'),
        ("Eacute", 'É'),
        ("Ecirc", 'Ê'),
        ("Egrave", 'È'),
        ("Euml", 'Ë'),
        ("Iacute", 'Í'),
        ("Icirc", 'Î'),
        ("Igrave", 'Ì'),
        ("Iuml", 'Ï'),
        ("Ntilde", 'Ñ'),
        ("OElig", 'Œ'),
        ("Oacute", 'Ó'),
        ("Ocirc", 'Ô'),
        ("Ograve", 'Ò'),
        ("Oslash", 'Ø'),
        ("Otilde", 'Õ'),
        ("Ouml", 'Ö'),
        ("Scaron", 'Š'),
        ("THORN", 'Þ'),
        ("Uacute", 'Ú'),
        ("Ucirc", 'Û'),
        ("Ugrave", 'Ù'),
        ("Uuml", 'Ü'),
        ("Yacute", 'Ý'),
        ("Yuml", 'Ÿ'),
        ("aacute", 'á'),
        ("acirc", 'â'),
        ("acute", '´'),
        ("aelig", 'æ'),
        ("agrave", 'à'),
        ("amp", '&'),
        ("apos", '\''),
        ("aring", 'å'),
        ("atilde", 'ã'),
        ("auml", 'ä'),
        ("bdquo", '„'),
        ("brvbar", '¦'),
        ("bull", '•'),
        ("ccedil", 'ç'),
        ("cedil", '¸'),
        ("cent", '¢'),
        ("copy", '©'),
        ("curren", '¤'),
        ("dagger", '†'),
        ("deg", '°'),
        ("divide", '÷'),
        ("eacute", 'é'),
        ("ecirc", 'ê'),
        ("egrave", 'è'),
        ("emsp", ' '),
        ("ensp", ' '),
        ("eth", 'ð'),
        ("euml", 'ë'),
        ("euro", '€'),
        ("frac12", '½'),
        ("frac14", '¼'),
        ("frac34", '¾'),
        ("gt", '>'),
        ("hellip", '…'),
        ("iacute", 'í'),
        ("icirc", 'î'),
        ("iexcl", '¡'),
        ("igrave", 'ì'),
        ("iquest", '¿'),
        ("iuml", 'ï'),
        ("laquo", '«'),
        ("ldquo", '“'),
        ("lsaquo", '‹'),
        ("lsquo", '‘'),
        ("lt", '<'),
        ("macr", '¯'),
        ("mdash", '—'),
        ("micro", 'µ'),
        ("middot", '·'),
        ("minus", '−'),
        ("nbsp", ' '),
        ("ndash", '–'),
        ("not", '¬'),
        ("ntilde", 'ñ'),
        ("oacute", 'ó'),
        ("ocirc", 'ô'),
        ("oelig", 'œ'),
        ("ograve", 'ò'),
        ("ordf", 'ª'),
        ("ordm", 'º'),
        ("oslash", 'ø'),
        ("otilde", 'õ'),
        ("ouml", 'ö'),
        ("para", '¶'),
        ("permil", '‰'),
        ("plusmn", '±'),
        ("pound", '£'),
        ("quot", '"'),
        ("raquo", '»'),
        ("rdquo", '”'),
        ("reg", '®'),
        ("rsaquo", '›'),
        ("rsquo", '’'),
        ("sbquo", '‚'),
        ("scaron", 'š'),
        ("sect", '§'),
        ("shy", ' '),
        ("sup1", '¹'),
        ("sup2", '²'),
        ("sup3", '³'),
        ("szlig", 'ß'),
        ("thinsp", ' '),
        ("thorn", 'þ'),
        ("tilde", '˜'),
        ("times", '×'),
        ("trade", '™'),
        ("uacute", 'ú'),
        ("ucirc", 'û'),
        ("ugrave", 'ù'),
        ("uml", '¨'),
        ("uuml", 'ü'),
        ("yacute", 'ý'),
        ("yen", '¥'),
        ("yuml", 'ÿ'),
        ("zwj", ' '),
        ("zwnj", ' '),
    ];
    ENTITIES
        .binary_search_by(|(n, _)| n.as_bytes().cmp(name.as_bytes()))
        .ok()
        .map(|i| ENTITIES[i].1)
}

/// Output buffer that collapses whitespace as it goes.
struct Writer {
    out: String,
    /// Pending separator to emit before the next visible character.
    pending: Pending,
}

#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Pending {
    Nothing,
    Space,
    Tab,
    Newline,
}

impl Writer {
    fn new(capacity: usize) -> Self {
        Writer {
            out: String::with_capacity(capacity),
            pending: Pending::Nothing,
        }
    }

    fn len(&self) -> usize {
        self.out.len()
    }

    fn request(&mut self, p: Pending) {
        if p > self.pending {
            self.pending = p;
        }
    }

    fn newline(&mut self) {
        self.request(Pending::Newline);
    }

    fn tab(&mut self) {
        self.request(Pending::Tab);
    }

    fn space(&mut self) {
        self.request(Pending::Space);
    }

    fn push_text(&mut self, text: &str) {
        for c in text.chars() {
            if c.is_whitespace() || c == '\u{a0}' {
                self.request(Pending::Space);
                continue;
            }
            if !self.out.is_empty() {
                match self.pending {
                    Pending::Nothing => {}
                    Pending::Space => self.out.push(' '),
                    Pending::Tab => self.out.push('\t'),
                    Pending::Newline => self.out.push('\n'),
                }
            }
            self.pending = Pending::Nothing;
            self.out.push(c);
        }
    }

    fn finish(mut self) -> String {
        if !self.out.is_empty() {
            self.out.push('\n');
        }
        self.out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn html(s: &str) -> String {
        markup_to_text(s, MarkupMode::Html, usize::MAX)
    }

    #[test]
    fn strips_tags_and_scripts() {
        let t = html(
            "<html><head><title>My Title</title><style>.x{color:red}</style>\
             <script>var hidden = '<p>nope</p>';</script></head>\
             <body><h1>Heading</h1><p>Para one.</p><p>Para <b>two</b>!</p></body></html>",
        );
        assert_eq!(t, "My Title\nHeading\nPara one.\nPara two!\n");
    }

    #[test]
    fn inline_tags_do_not_split_words() {
        assert_eq!(html("extra<b>ordin</b>ary"), "extraordinary\n");
        assert_eq!(html("a<br>b"), "a\nb\n");
    }

    #[test]
    fn decodes_entities() {
        assert_eq!(
            html("caf&eacute; &amp; cr&#232;me &#x263A; a&nbsp;b &unknown; R&D"),
            "café & crème ☺ a b &unknown; R&D\n"
        );
    }

    #[test]
    fn tolerates_garbage() {
        assert_eq!(html("a < b and c > d"), "a < b and c > d\n");
        assert_eq!(html("text <unterminated"), "text\n");
        assert_eq!(html("<!-- comment --><p>x</p><!-- open"), "x\n");
        assert_eq!(html("<![CDATA[raw <data>]]> after"), "raw <data> after\n");
        assert_eq!(html(""), "");
        assert_eq!(html("<a title=\"x > y\">link</a>"), "link\n");
    }

    #[test]
    fn table_cells_are_separated() {
        assert_eq!(
            html("<table><tr><td>a</td><td>b</td></tr><tr><td>c</td></tr></table>"),
            "a\tb\nc\n"
        );
    }

    #[test]
    fn respects_limit() {
        let big = "<p>word</p>".repeat(10_000);
        let t = markup_to_text(&big, MarkupMode::Html, 100);
        assert!(t.len() < 200, "{}", t.len());
    }

    #[test]
    fn odf_content() {
        let xml = r#"<?xml version="1.0"?><office:document-content>
            <office:automatic-styles><style:style style:name="P1">ignored</style:style></office:automatic-styles>
            <office:body><office:text>
            <text:h>Title</text:h>
            <text:p>Hello<text:s/>world<text:tab/>tabbed<text:line-break/>next</text:p>
            <table:table><table:table-row><table:table-cell><text:p>a1</text:p></table:table-cell>
            <table:table-cell><text:p>b1</text:p></table:table-cell></table:table-row></table:table>
            </office:text></office:body></office:document-content>"#;
        let t = markup_to_text(xml, MarkupMode::Odf, usize::MAX);
        assert_eq!(t, "Title\nHello world\ttabbed\nnext\na1\nb1\n");
    }

    #[test]
    fn entity_table_is_sorted() {
        // named_entity relies on binary search.
        assert_eq!(named_entity("amp"), Some('&'));
        assert_eq!(named_entity("yuml"), Some('ÿ'));
        assert_eq!(named_entity("AElig"), Some('Æ'));
        assert_eq!(named_entity("zwnj"), Some(' '));
        assert_eq!(named_entity("nope"), None);
    }
}
