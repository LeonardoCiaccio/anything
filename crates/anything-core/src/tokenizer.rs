//! The tokenizer used for document contents.
//!
//! * A token is a run of letters/digits. Everything else separates tokens, so
//!   `foo_bar`, `foo-bar` and `foo.bar` all index as `foo`, `bar`.
//! * Tokens are folded (lower-cased, accents stripped — see [`crate::text`]).
//! * CJK characters are indexed one per token, which turns a CJK query into a
//!   phrase query and gives exact substring semantics for those scripts.
//! * Tokens longer than [`MAX_TOKEN_BYTES`] are truncated so that pathological
//!   input (base64 blobs, hashes) cannot bloat the term dictionary while still
//!   being findable by prefix.

use tantivy::tokenizer::{Token, TokenStream, Tokenizer};

use crate::text::{fold_char, is_cjk, is_word_char};

/// Name under which the tokenizer is registered with tantivy.
pub const TOKENIZER_NAME: &str = "anything";

/// Maximum length, in bytes, of an indexed token.
pub const MAX_TOKEN_BYTES: usize = 64;

/// Low-level cursor producing folded tokens with their byte offsets in the
/// original text. Shared by the tantivy integration and snippet highlighting.
pub struct TokenCursor<'a> {
    text: &'a str,
    chars: std::str::CharIndices<'a>,
    /// A character read ahead while finishing the previous token.
    pending: Option<(usize, char)>,
}

impl<'a> TokenCursor<'a> {
    pub fn new(text: &'a str) -> Self {
        TokenCursor {
            text,
            chars: text.char_indices(),
            pending: None,
        }
    }

    /// Advance to the next token, writing its folded text into `buf`.
    /// Returns the byte range of the token in the original text.
    pub fn next_into(&mut self, buf: &mut String) -> Option<(usize, usize)> {
        buf.clear();
        // Skip separators.
        let (start, first) = loop {
            let (idx, c) = match self.pending.take() {
                Some(p) => p,
                None => self.chars.next()?,
            };
            if is_cjk(c) {
                fold_char(c, buf);
                return Some((idx, idx + c.len_utf8()));
            }
            if is_word_char(c) {
                break (idx, c);
            }
        };
        fold_char(first, buf);
        let mut end = start + first.len_utf8();
        for (idx, c) in self.chars.by_ref() {
            if is_cjk(c) || !is_word_char(c) {
                self.pending = Some((idx, c));
                break;
            }
            end = idx + c.len_utf8();
            if buf.len() < MAX_TOKEN_BYTES {
                fold_char(c, buf);
            }
        }
        if buf.len() > MAX_TOKEN_BYTES {
            let mut cut = MAX_TOKEN_BYTES;
            while !buf.is_char_boundary(cut) {
                cut -= 1;
            }
            buf.truncate(cut);
        }
        if buf.is_empty() {
            // A run made only of combining marks: skip it.
            return self.next_into(buf);
        }
        debug_assert!(end <= self.text.len());
        Some((start, end))
    }
}

/// Tokenize `text` into folded tokens (convenience for queries and tests).
pub fn tokenize(text: &str) -> Vec<String> {
    let mut cursor = TokenCursor::new(text);
    let mut out = Vec::new();
    let mut buf = String::new();
    while cursor.next_into(&mut buf).is_some() {
        out.push(buf.clone());
    }
    out
}

/// tantivy tokenizer wrapping [`TokenCursor`].
#[derive(Clone, Default)]
pub struct AnythingTokenizer {
    token: Token,
}

pub struct AnythingTokenStream<'a> {
    cursor: TokenCursor<'a>,
    token: &'a mut Token,
}

impl Tokenizer for AnythingTokenizer {
    type TokenStream<'a> = AnythingTokenStream<'a>;

    fn token_stream<'a>(&'a mut self, text: &'a str) -> AnythingTokenStream<'a> {
        self.token.reset();
        AnythingTokenStream {
            cursor: TokenCursor::new(text),
            token: &mut self.token,
        }
    }
}

impl TokenStream for AnythingTokenStream<'_> {
    fn advance(&mut self) -> bool {
        match self.cursor.next_into(&mut self.token.text) {
            Some((from, to)) => {
                self.token.offset_from = from;
                self.token.offset_to = to;
                self.token.position = self.token.position.wrapping_add(1);
                true
            }
            None => false,
        }
    }

    fn token(&self) -> &Token {
        self.token
    }

    fn token_mut(&mut self) -> &mut Token {
        self.token
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_on_punctuation_and_folds() {
        assert_eq!(
            tokenize("Hello, World! foo_bar-baz.qux"),
            ["hello", "world", "foo", "bar", "baz", "qux"]
        );
        assert_eq!(tokenize("Crème brûlée"), ["creme", "brulee"]);
        assert_eq!(tokenize("v1.2.3 x86_64"), ["v1", "2", "3", "x86", "64"]);
    }

    #[test]
    fn cjk_is_unigram() {
        assert_eq!(tokenize("日本語text"), ["日", "本", "語", "text"]);
        assert_eq!(tokenize("abc漢字def"), ["abc", "漢", "字", "def"]);
    }

    #[test]
    fn offsets_point_into_original_text() {
        let text = "  Zürich-Ost  日本 ";
        let mut cursor = TokenCursor::new(text);
        let mut buf = String::new();
        let mut got = Vec::new();
        while let Some((a, b)) = cursor.next_into(&mut buf) {
            got.push((text[a..b].to_string(), buf.clone()));
        }
        assert_eq!(
            got,
            [
                ("Zürich".to_string(), "zurich".to_string()),
                ("Ost".to_string(), "ost".to_string()),
                ("日".to_string(), "日".to_string()),
                ("本".to_string(), "本".to_string()),
            ]
        );
    }

    #[test]
    fn long_tokens_are_truncated() {
        let long = "a".repeat(500);
        let toks = tokenize(&format!("x {long} y"));
        assert_eq!(toks.len(), 3);
        assert_eq!(toks[1].len(), MAX_TOKEN_BYTES);
    }

    #[test]
    fn tantivy_stream_positions() {
        let mut tk = AnythingTokenizer::default();
        let mut stream = tk.token_stream("one two  three");
        let mut seen = Vec::new();
        while stream.advance() {
            let t = stream.token();
            seen.push((t.text.clone(), t.position, t.offset_from, t.offset_to));
        }
        assert_eq!(
            seen,
            [
                ("one".to_string(), 0, 0, 3),
                ("two".to_string(), 1, 4, 7),
                ("three".to_string(), 2, 9, 14),
            ]
        );
    }
}
