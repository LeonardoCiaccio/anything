//! Matching query terms against document text.
//!
//! The content index answers "which documents match"; this module answers
//! "where in this document" — used for snippets, preview highlighting and
//! for verifying case-sensitive and regular-expression searches against the
//! stored text.

use regex::Regex;

use crate::text::{fold, is_cjk, is_word_char};
use crate::tokenizer::TokenCursor;

/// A sequence of adjacent tokens.
#[derive(Clone, Debug)]
pub struct PhrasePattern {
    /// Folded tokens, as stored in the index.
    pub tokens: Vec<String>,
    /// The tokens as typed; compared instead of `tokens` when `exact_case`.
    pub originals: Vec<String>,
    /// The last token matches as a prefix (`repo` finds `report`).
    pub prefix_last: bool,
    pub exact_case: bool,
}

impl PhrasePattern {
    /// Build a pattern from user text. `None` when the text contains nothing
    /// indexable (punctuation only).
    pub fn new(text: &str, prefix_last: bool, exact_case: bool) -> Option<PhrasePattern> {
        let mut cursor = TokenCursor::new(text);
        let mut buf = String::new();
        let mut tokens = Vec::new();
        let mut originals = Vec::new();
        while let Some((start, end)) = cursor.next_into(&mut buf) {
            tokens.push(buf.clone());
            originals.push(text[start..end].to_string());
        }
        let last = originals.last()?;
        // Prefix matching makes no sense for ideographs (one token each) and
        // is uselessly broad for a single letter.
        let last_is_cjk = last.chars().next().is_some_and(is_cjk);
        let prefix_last = prefix_last && !last_is_cjk && last.chars().count() >= 2;
        Some(PhrasePattern {
            tokens,
            originals,
            prefix_last,
            exact_case,
        })
    }
}

/// A `*`/`?` wildcard matched against single words.
#[derive(Clone, Debug)]
pub struct TokenGlob {
    /// Anchored regex over folded tokens.
    pub folded: Regex,
    /// Anchored regex over the original token text (case-sensitive search).
    pub exact: Option<Regex>,
    /// The same pattern in the syntax of the index's term dictionary regex.
    pub index_pattern: String,
}

impl TokenGlob {
    /// True when a wildcard pattern can be applied to single words: it must
    /// consist of word characters and wildcards only.
    pub fn applies_to(pattern: &str) -> bool {
        pattern
            .chars()
            .all(|c| c == '*' || c == '?' || is_word_char(c))
            && pattern.chars().any(is_word_char)
    }

    pub fn new(pattern: &str, exact_case: bool) -> Option<TokenGlob> {
        if !Self::applies_to(pattern) {
            return None;
        }
        let translate = |fold_literals: bool, anchored: bool| {
            let mut re = String::new();
            if anchored {
                re.push('^');
            }
            let mut literal = String::new();
            let flush = |literal: &mut String, re: &mut String| {
                if !literal.is_empty() {
                    let text = if fold_literals {
                        fold(literal)
                    } else {
                        literal.clone()
                    };
                    re.push_str(&regex::escape(&text));
                    literal.clear();
                }
            };
            for c in pattern.chars() {
                match c {
                    '*' => {
                        flush(&mut literal, &mut re);
                        re.push_str(".*");
                    }
                    '?' => {
                        flush(&mut literal, &mut re);
                        re.push('.');
                    }
                    c => literal.push(c),
                }
            }
            flush(&mut literal, &mut re);
            if anchored {
                re.push('$');
            }
            re
        };
        Some(TokenGlob {
            folded: Regex::new(&translate(true, true)).ok()?,
            exact: if exact_case {
                Some(Regex::new(&translate(false, true)).ok()?)
            } else {
                None
            },
            index_pattern: translate(true, false),
        })
    }

    /// Does one word match? `folded` is the word as the tokenizer gives it,
    /// `original` the same word as it is written.
    #[inline]
    pub fn matches(&self, folded: &str, original: &str) -> bool {
        match &self.exact {
            Some(exact) => exact.is_match(original),
            None => self.folded.is_match(folded),
        }
    }

    /// Byte ranges of the words of `text` that match, in order.
    pub fn find_words(&self, text: &str) -> Vec<(usize, usize)> {
        let mut found = Vec::new();
        let mut cursor = TokenCursor::new(text);
        let mut word = String::new();
        while let Some((start, end)) = cursor.next_into(&mut word) {
            if self.matches(&word, &text[start..end]) {
                found.push((start, end));
            }
        }
        found
    }

    /// Does any word of `text` match?
    pub fn matches_word_of(&self, text: &str) -> bool {
        let mut cursor = TokenCursor::new(text);
        let mut word = String::new();
        while let Some((start, end)) = cursor.next_into(&mut word) {
            if self.matches(&word, &text[start..end]) {
                return true;
            }
        }
        false
    }
}

#[derive(Clone, Debug)]
pub enum TextPattern {
    Phrase(PhrasePattern),
    Glob(TokenGlob),
    /// Regular expression over the whole text.
    Regex(Regex),
}

impl TextPattern {
    /// Does matching this pattern exactly require looking at the text (as
    /// opposed to the index alone)?
    pub fn needs_text(&self) -> bool {
        match self {
            TextPattern::Phrase(p) => p.exact_case,
            TextPattern::Glob(g) => g.exact.is_some(),
            TextPattern::Regex(_) => true,
        }
    }
}

/// One occurrence of a pattern: a byte range of the text.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct TextMatch {
    pub start: usize,
    pub end: usize,
    /// Index of the pattern in the matcher.
    pub pattern: u32,
}

/// Finds occurrences of a set of patterns in text.
#[derive(Clone, Debug, Default)]
pub struct TextMatcher {
    patterns: Vec<TextPattern>,
    /// Longest phrase, in tokens.
    window: usize,
    has_token_patterns: bool,
}

impl TextMatcher {
    pub fn new(patterns: Vec<TextPattern>) -> TextMatcher {
        let window = patterns
            .iter()
            .map(|p| match p {
                TextPattern::Phrase(p) => p.tokens.len(),
                _ => 1,
            })
            .max()
            .unwrap_or(1)
            .max(1);
        let has_token_patterns = patterns.iter().any(|p| !matches!(p, TextPattern::Regex(_)));
        TextMatcher {
            patterns,
            window,
            has_token_patterns,
        }
    }

    pub fn patterns(&self) -> &[TextPattern] {
        &self.patterns
    }

    pub fn is_empty(&self) -> bool {
        self.patterns.is_empty()
    }

    /// Report token-level matches in text order until `on_match` returns
    /// `false`.
    fn scan_tokens(&self, text: &str, mut on_match: impl FnMut(TextMatch) -> bool) {
        if !self.has_token_patterns {
            return;
        }
        let k = self.window;
        // Ring buffer of the last `k` tokens: (folded text, start, end).
        let mut ring: Vec<(String, usize, usize)> = (0..k).map(|_| (String::new(), 0, 0)).collect();
        let mut cursor = TokenCursor::new(text);
        let mut count = 0usize;
        loop {
            {
                let slot = &mut ring[count % k];
                match cursor.next_into(&mut slot.0) {
                    Some((start, end)) => {
                        slot.1 = start;
                        slot.2 = end;
                    }
                    None => return,
                }
            }
            count += 1;
            let current = &ring[(count - 1) % k];
            for (pi, pattern) in self.patterns.iter().enumerate() {
                let range = match pattern {
                    TextPattern::Phrase(p) => {
                        let n = p.tokens.len();
                        if n > count {
                            continue;
                        }
                        let matched = (0..n).rev().all(|j| {
                            let (token, start, end) = &ring[(count - n + j) % k];
                            let last = j + 1 == n;
                            if p.exact_case {
                                let original = &text[*start..*end];
                                if last && p.prefix_last {
                                    original.starts_with(p.originals[j].as_str())
                                } else {
                                    original == p.originals[j]
                                }
                            } else if last && p.prefix_last {
                                token.starts_with(p.tokens[j].as_str())
                            } else {
                                *token == p.tokens[j]
                            }
                        });
                        if !matched {
                            continue;
                        }
                        (ring[(count - n) % k].1, current.2)
                    }
                    TextPattern::Glob(g) => {
                        if !g.matches(&current.0, &text[current.1..current.2]) {
                            continue;
                        }
                        (current.1, current.2)
                    }
                    TextPattern::Regex(_) => continue,
                };
                let keep_going = on_match(TextMatch {
                    start: range.0,
                    end: range.1,
                    pattern: pi as u32,
                });
                if !keep_going {
                    return;
                }
            }
        }
    }

    /// The first `limit` matches, ordered by position.
    pub fn find(&self, text: &str, limit: usize) -> Vec<TextMatch> {
        let mut out = Vec::new();
        if limit == 0 {
            return out;
        }
        self.scan_tokens(text, |m| {
            out.push(m);
            out.len() < limit
        });
        let mut has_regex = false;
        for (pi, pattern) in self.patterns.iter().enumerate() {
            if let TextPattern::Regex(re) = pattern {
                has_regex = true;
                out.extend(
                    re.find_iter(text)
                        .filter(|m| !m.is_empty())
                        .take(limit)
                        .map(|m| TextMatch {
                            start: m.start(),
                            end: m.end(),
                            pattern: pi as u32,
                        }),
                );
            }
        }
        if has_regex {
            out.sort_by_key(|m| (m.start, m.end));
            out.truncate(limit);
        }
        out
    }

    /// Which patterns occur in `text`? `wanted` limits the work: scanning
    /// stops as soon as `done(&seen)` returns true.
    pub fn presence(&self, text: &str, done: impl Fn(&[bool]) -> bool) -> Vec<bool> {
        let mut seen = vec![false; self.patterns.len()];
        // Regexes first: `is_match` is cheap compared with a token scan.
        for (pi, pattern) in self.patterns.iter().enumerate() {
            if let TextPattern::Regex(re) = pattern {
                seen[pi] = re.is_match(text);
            }
        }
        if done(&seen) {
            return seen;
        }
        self.scan_tokens(text, |m| {
            let slot = &mut seen[m.pattern as usize];
            if !*slot {
                *slot = true;
                if done(&seen) {
                    return false;
                }
            }
            true
        });
        seen
    }
}

/// Merge overlapping or touching ranges; the result is sorted and disjoint.
pub fn merge_ranges(matches: &[TextMatch]) -> Vec<(usize, usize)> {
    let mut ranges: Vec<(usize, usize)> = matches.iter().map(|m| (m.start, m.end)).collect();
    ranges.sort_unstable();
    let mut out: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        match out.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => out.push((start, end)),
        }
    }
    out
}

/// A short excerpt of a document with the matched parts marked.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snippet {
    pub text: String,
    /// Byte ranges of `text` to highlight; sorted and disjoint.
    pub highlights: Vec<(usize, usize)>,
}

fn floor_char_boundary(text: &str, mut pos: usize) -> usize {
    pos = pos.min(text.len());
    while !text.is_char_boundary(pos) {
        pos -= 1;
    }
    pos
}

fn ceil_char_boundary(text: &str, mut pos: usize) -> usize {
    pos = pos.min(text.len());
    while !text.is_char_boundary(pos) {
        pos += 1;
    }
    pos
}

/// Build a single-line excerpt of roughly `max_bytes` bytes around the most
/// interesting matches. Whitespace runs are collapsed. Without matches the
/// beginning of the text is returned.
pub fn make_snippet(text: &str, matches: &[TextMatch], max_bytes: usize) -> Snippet {
    let max_bytes = max_bytes.max(16);
    // Choose the window start: the match after which the densest set of
    // distinct patterns follows.
    let lead = max_bytes / 4;
    let anchor = {
        let mut best: Option<(usize, usize)> = None; // (distinct patterns, match index)
        for (i, m) in matches.iter().enumerate() {
            let limit = m.start + max_bytes - lead;
            let mut seen: Vec<u32> = Vec::new();
            for other in &matches[i..] {
                if other.start >= limit {
                    break;
                }
                if !seen.contains(&other.pattern) {
                    seen.push(other.pattern);
                }
            }
            if best.is_none_or(|(count, _)| seen.len() > count) {
                best = Some((seen.len(), i));
            }
        }
        best.map(|(_, i)| matches[i].start)
    };

    let mut start = match anchor {
        Some(pos) => floor_char_boundary(text, pos.saturating_sub(lead)),
        None => 0,
    };
    if start > 0 {
        // Begin at a word boundary when one is near.
        let anchor = anchor.unwrap_or(0);
        if let Some(offset) = text[start..anchor].find(char::is_whitespace) {
            start += offset;
        }
    }
    let end = ceil_char_boundary(text, start.saturating_add(max_bytes));
    let window = &text[start..end];

    let ranges: Vec<(usize, usize)> = merge_ranges(matches)
        .into_iter()
        .filter(|&(s, e)| e > start && s < end)
        .map(|(s, e)| (s.max(start) - start, e.min(end) - start))
        .collect();

    let mut out = String::with_capacity(window.len() + 8);
    let mut highlights = Vec::with_capacity(ranges.len());
    if start > 0 {
        out.push('…');
    }
    let mut next = 0usize; // index into ranges
    let mut open: Option<usize> = None;
    let mut pending_space = false;
    let mut wrote_any = false;
    for (pos, c) in window.char_indices() {
        if let Some(open_at) = open {
            if next < ranges.len() && pos >= ranges[next].1 {
                if out.len() > open_at {
                    highlights.push((open_at, out.len()));
                }
                open = None;
                next += 1;
            }
        }
        if c.is_whitespace() || c.is_control() {
            pending_space = wrote_any;
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        if open.is_none() && next < ranges.len() && pos >= ranges[next].0 {
            open = Some(out.len());
        }
        out.push(c);
        wrote_any = true;
    }
    if let Some(open_at) = open {
        if out.len() > open_at {
            highlights.push((open_at, out.len()));
        }
    }
    if end < text.len() {
        out.push('…');
    }
    Snippet {
        text: out,
        highlights,
    }
}

/// A line of text containing matches (for line-oriented output).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchLine {
    /// 1-based line number.
    pub number: usize,
    /// Where `text` begins in the document, in bytes.
    pub start: usize,
    pub text: String,
    /// Byte ranges of `text` to highlight.
    pub highlights: Vec<(usize, usize)>,
}

/// Group match ranges (sorted and disjoint, see [`merge_ranges`]) by line.
/// Lines longer than `max_line_bytes` are cut around their first match. At
/// most `max_lines` lines are returned.
pub fn match_lines(
    text: &str,
    ranges: &[(usize, usize)],
    max_lines: usize,
    max_line_bytes: usize,
) -> Vec<MatchLine> {
    let mut out: Vec<MatchLine> = Vec::new();
    let mut line_start = 0usize;
    let mut line_number = 1usize;
    let mut i = 0usize;
    while i < ranges.len() && out.len() < max_lines {
        let (start, _) = ranges[i];
        // Advance to the line containing `start`.
        while let Some(offset) = memchr::memchr(b'\n', &text.as_bytes()[line_start..]) {
            let line_end = line_start + offset;
            if line_end >= start {
                break;
            }
            line_start = line_end + 1;
            line_number += 1;
        }
        let line_end = memchr::memchr(b'\n', &text.as_bytes()[line_start..])
            .map(|o| line_start + o)
            .unwrap_or(text.len());
        // All ranges starting on this line.
        let mut line_ranges = Vec::new();
        while i < ranges.len() && ranges[i].0 < line_end.max(line_start + 1) {
            let (s, e) = ranges[i];
            line_ranges.push((s, e.min(line_end)));
            i += 1;
        }
        if line_ranges.is_empty() {
            // A match starting exactly at a line break; skip it.
            i += 1;
            continue;
        }
        // Cut very long lines around the first match.
        let (mut cut_start, mut cut_end) = (line_start, line_end);
        if line_end - line_start > max_line_bytes {
            let first = line_ranges[0].0;
            cut_start = floor_char_boundary(
                text,
                first.saturating_sub(max_line_bytes / 4).max(line_start),
            );
            cut_end = ceil_char_boundary(text, (cut_start + max_line_bytes).min(line_end));
        }
        let line_text = text[cut_start..cut_end].trim_end_matches('\r');
        let highlights = line_ranges
            .into_iter()
            .filter(|&(s, e)| e > cut_start && s < cut_start + line_text.len())
            .map(|(s, e)| {
                (
                    s.max(cut_start) - cut_start,
                    e.min(cut_start + line_text.len()) - cut_start,
                )
            })
            .collect();
        out.push(MatchLine {
            number: line_number,
            start: cut_start,
            text: line_text.to_string(),
            highlights,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phrase(text: &str, prefix: bool) -> TextPattern {
        TextPattern::Phrase(PhrasePattern::new(text, prefix, false).unwrap())
    }

    fn exact(text: &str, prefix: bool) -> TextPattern {
        TextPattern::Phrase(PhrasePattern::new(text, prefix, true).unwrap())
    }

    fn found(matcher: &TextMatcher, text: &str) -> Vec<String> {
        matcher
            .find(text, 100)
            .iter()
            .map(|m| text[m.start..m.end].to_string())
            .collect()
    }

    #[test]
    fn single_tokens_and_prefixes() {
        let m = TextMatcher::new(vec![phrase("report", true)]);
        assert_eq!(
            found(
                &m,
                "The Report was reported; no reports, a REPORTING tool. Unreported."
            ),
            ["Report", "reported", "reports", "REPORTING"]
        );
        let m = TextMatcher::new(vec![phrase("report", false)]);
        assert_eq!(found(&m, "The Report was reported."), ["Report"]);
    }

    #[test]
    fn folding() {
        let m = TextMatcher::new(vec![phrase("resume", true)]);
        assert_eq!(found(&m, "My résumé and RÉSUMÉS"), ["résumé", "RÉSUMÉS"]);
        let m = TextMatcher::new(vec![phrase("strasse", false)]);
        assert_eq!(found(&m, "Hauptstraße, Straße 5"), ["Straße"]);
    }

    #[test]
    fn phrases() {
        let m = TextMatcher::new(vec![phrase("quick brown", false)]);
        assert_eq!(
            found(
                &m,
                "The quick brown fox. Quick, brown! quick red brown. quick\nbrown"
            ),
            ["quick brown", "Quick, brown", "quick\nbrown"]
        );
        let m = TextMatcher::new(vec![phrase("quick bro", true)]);
        assert_eq!(
            found(&m, "a quick brown fox, quick brother"),
            ["quick brown", "quick brother"]
        );
        // Punctuation in the query separates tokens just like in the text.
        let m = TextMatcher::new(vec![phrase("user@example.com", false)]);
        assert_eq!(found(&m, "mail user@example.com now"), ["user@example.com"]);
    }

    #[test]
    fn overlapping_phrase_occurrences() {
        let m = TextMatcher::new(vec![phrase("a a", false)]);
        assert_eq!(m.find("a a a", 10).len(), 2);
    }

    #[test]
    fn case_sensitive() {
        let m = TextMatcher::new(vec![exact("Apple", true)]);
        assert_eq!(found(&m, "apple Apple APPLE Apples"), ["Apple", "Apples"]);
        let m = TextMatcher::new(vec![exact("New York", false)]);
        assert_eq!(found(&m, "new york, New York, New york"), ["New York"]);
    }

    #[test]
    fn cjk() {
        let m = TextMatcher::new(vec![phrase("東京", true)]);
        assert_eq!(
            found(&m, "私は東京都に住んでいます。京都と東京。"),
            ["東京", "東京"]
        );
    }

    #[test]
    fn short_and_empty_patterns() {
        assert!(PhrasePattern::new("---", true, false).is_none());
        let p = PhrasePattern::new("a", true, false).unwrap();
        assert!(!p.prefix_last);
        let p = PhrasePattern::new("ab", true, false).unwrap();
        assert!(p.prefix_last);
    }

    #[test]
    fn token_globs() {
        assert!(TokenGlob::applies_to("rep*t"));
        assert!(!TokenGlob::applies_to("*.pdf"));
        assert!(!TokenGlob::applies_to("*"));
        let glob = TokenGlob::new("rép*t", false).unwrap();
        assert_eq!(glob.index_pattern, "rep.*t");
        let m = TextMatcher::new(vec![TextPattern::Glob(glob)]);
        assert_eq!(
            found(&m, "report repeat reports Repaint"),
            ["report", "repeat", "Repaint"]
        );
        let m = TextMatcher::new(vec![TextPattern::Glob(
            TokenGlob::new("R?d", true).unwrap(),
        )]);
        assert_eq!(found(&m, "red Red ROD Rod"), ["Red", "Rod"]);
    }

    #[test]
    fn regex_patterns_and_ordering() {
        let re = Regex::new(r"(?i)\d{3}-\d{4}").unwrap();
        let m = TextMatcher::new(vec![phrase("call", true), TextPattern::Regex(re)]);
        let text = "Call 555-1234 or call 555-9876.";
        assert_eq!(found(&m, text), ["Call", "555-1234", "call", "555-9876"]);
        assert_eq!(m.find(text, 2).len(), 2);
    }

    #[test]
    fn presence_with_early_exit() {
        let m = TextMatcher::new(vec![phrase("alpha", true), phrase("omega", true)]);
        assert_eq!(m.presence("alpha beta", |_| false), [true, false]);
        assert_eq!(m.presence("omega alpha", |_| false), [true, true]);
        // Stops once the first pattern has been seen.
        assert_eq!(m.presence("alpha omega", |seen| seen[0]), [true, false]);
    }

    #[test]
    fn snippets() {
        let text =
            "Lorem ipsum dolor sit amet,\n\n   consectetur   adipiscing elit. The quick brown \
                    fox jumps over the lazy dog. Sed do eiusmod tempor incididunt ut labore.";
        let m = TextMatcher::new(vec![phrase("fox", true), phrase("lazy", true)]);
        let matches = m.find(text, 64);
        let s = make_snippet(text, &matches, 60);
        assert!(s.text.starts_with('…'));
        assert!(s.text.ends_with('…'));
        let marked: Vec<&str> = s.highlights.iter().map(|&(a, b)| &s.text[a..b]).collect();
        assert_eq!(marked, ["fox", "lazy"]);
        assert!(!s.text.contains('\n'));
        assert!(!s.text.contains("  "));

        // Without matches: the beginning of the text, whitespace collapsed.
        let s = make_snippet(text, &[], 60);
        assert!(s
            .text
            .starts_with("Lorem ipsum dolor sit amet, consectetur"));
        assert!(s.highlights.is_empty());

        // Short text: no ellipses.
        let s = make_snippet("just a fox", &m.find("just a fox", 8), 80);
        assert_eq!(s.text, "just a fox");
        assert_eq!(s.highlights, [(7, 10)]);
    }

    #[test]
    fn snippet_prefers_window_with_more_terms() {
        let filler = "x ".repeat(400);
        let text = format!("alpha {filler} alpha and beta together {filler}");
        let m = TextMatcher::new(vec![phrase("alpha", false), phrase("beta", false)]);
        let s = make_snippet(&text, &m.find(&text, 64), 80);
        assert!(s.text.contains("alpha and beta"), "{}", s.text);
    }

    #[test]
    fn snippet_handles_multibyte_boundaries() {
        let text = "é".repeat(500) + " cible " + &"ü".repeat(500);
        let m = TextMatcher::new(vec![phrase("cible", false)]);
        for size in 16..80 {
            let s = make_snippet(&text, &m.find(&text, 4), size);
            let marked: Vec<&str> = s.highlights.iter().map(|&(a, b)| &s.text[a..b]).collect();
            assert_eq!(marked, ["cible"], "size {size}");
        }
    }

    #[test]
    fn lines() {
        let text = "first line\nsecond has fox\r\nthird\nfox again and fox\n";
        let m = TextMatcher::new(vec![phrase("fox", false)]);
        let lines = match_lines(text, &merge_ranges(&m.find(text, 100)), 10, 200);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].number, 2);
        assert_eq!(lines[0].text, "second has fox");
        assert_eq!(lines[0].highlights, [(11, 14)]);
        assert_eq!(lines[1].number, 4);
        assert_eq!(lines[1].highlights, [(0, 3), (14, 17)]);
        assert_eq!(
            match_lines(text, &merge_ranges(&m.find(text, 100)), 1, 200).len(),
            1
        );
    }

    #[test]
    fn long_lines_are_cut() {
        let text = format!("{} needle {}", "a".repeat(1000), "b".repeat(1000));
        let m = TextMatcher::new(vec![phrase("needle", false)]);
        let lines = match_lines(&text, &merge_ranges(&m.find(&text, 10)), 10, 100);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].text.len() <= 104);
        let (a, b) = lines[0].highlights[0];
        assert_eq!(&lines[0].text[a..b], "needle");
    }
}
